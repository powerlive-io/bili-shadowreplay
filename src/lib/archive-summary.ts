import type { RecordItem, RecordSummary, SummaryHighlight, TaskRow } from "./db";
import type { LlmConfig } from "./interface";
import { invoke } from "./invoker";
import { llmMissingApiKey } from "./llm";

export const SUMMARY_POLL_MS = 2000;

export function summaryTarget(record: RecordItem) {
  return { platform: record.platform, roomId: record.room_id, liveId: record.live_id };
}

export type SummaryTarget = ReturnType<typeof summaryTarget>;

export function getArchiveSummary(target: SummaryTarget) {
  return invoke<RecordSummary | null>("get_archive_summary", target);
}

export function generateArchiveSummary(target: SummaryTarget, force: boolean) {
  return invoke<TaskRow>("generate_archive_summary", { ...target, force });
}

export function getSummaryLlmConfig() {
  return invoke<LlmConfig>("get_llm_config");
}

export function summaryStageText(stage: string, fallback = "正在准备总结") {
  switch (stage) {
    case "extracting_audio":
      return "正在提取完整音频";
    case "transcribing":
      return "正在生成字幕";
    case "summarizing":
      return "正在总结直播内容";
    default:
      return fallback;
  }
}

async function submitClipSummary(target: SummaryTarget, onProgress: (message: string) => void) {
  const config = await getSummaryLlmConfig();
  if (!(config.model || "").trim()) {
    throw new Error("请先在设置中配置 Summary 使用的 LLM 模型");
  }
  if (llmMissingApiKey(config)) {
    throw new Error("请先在设置中配置 LLM API Key");
  }

  onProgress("正在生成 Summary…");
  try {
    await generateArchiveSummary(target, false);
  } catch (error) {
    // 另一入口可能在读取与提交之间生成了 Summary。重读确认后仍走正常轮询。
    const reread = await getArchiveSummary(target);
    if (!reread || reread.status === "failed") throw error;
  }
}

/** 一键切片复用已有结果或后台任务，仅在需要提交时校验配置。 */
export async function ensureClipSummary(
  archive: RecordItem,
  onProgress: (message: string) => void,
  delay: (ms: number) => Promise<void>,
): Promise<RecordSummary> {
  const target = summaryTarget(archive);
  onProgress("正在读取 Summary…");
  const existing = await getArchiveSummary(target);
  if (existing?.status === "success") return existing;
  if (existing?.status !== "processing") await submitClipSummary(target, onProgress);

  for (let attempt = 0; attempt < 3600; attempt++) {
    await delay(SUMMARY_POLL_MS);
    const summary = await getArchiveSummary(target);
    if (!summary) continue;
    if (summary.status === "success") return summary;
    if (summary.status === "failed") {
      throw new Error(summary.error_message || "Summary 生成失败");
    }
    onProgress(`${summaryStageText(summary.stage, "正在生成 Summary")}…`);
  }
  throw new Error("Summary 生成超时");
}

/** The summary dialog and automatic clipping must agree on usable highlights. */
export function parseSummaryHighlights(value: string | null | undefined): SummaryHighlight[] {
  if (!value) return [];
  let parsed: unknown;
  try {
    parsed = JSON.parse(value);
  } catch {
    return [];
  }
  if (!Array.isArray(parsed)) return [];

  const highlights: SummaryHighlight[] = [];
  for (const item of parsed) {
    if (typeof item?.title !== "string") continue;
    const { title, start_seconds, end_seconds, reason, excerpt } = item;
    if (!Number.isFinite(start_seconds) || !Number.isFinite(end_seconds)) continue;
    if (start_seconds < 0 || end_seconds <= start_seconds) continue;
    highlights.push({
      title, start_seconds, end_seconds,
      reason: typeof reason === "string" ? reason : "",
      excerpt: typeof excerpt === "string" ? excerpt : "",
    });
  }
  return highlights;
}
