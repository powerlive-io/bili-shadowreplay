import { validGroup, type MotionGroup, type MotionLayer } from "./motion-group";
import type { Chart } from "./motion-chart";
import type { Sequence } from "./motion-sequence";

export const chartStyles = { bars: "柱状图", rank: "排名", line: "折线图", progress: "进度", metrics: "指标" };
export const sequenceStyles = { compare: "对比", timeline: "时间线", steps: "步骤", profile: "人物", replay: "回放" };

export function itemLimits(style: Chart["style"] | Sequence["style"]) {
  switch (style) {
    case "progress":
    case "profile": return [1, 1];
    case "compare": return [2, 2];
    case "metrics": return [1, 4];
    case "timeline":
    case "steps":
    case "replay": return [2, 4];
    default: return [2, 6];
  }
}

// Stories and timeline elements can be Svelte proxies. Round-trip their JSON
// data so even repeated layers become independent, plain objects.
export function copyData<T>(data: T): T {
  return JSON.parse(JSON.stringify(data));
}

export function routeLayer(): MotionLayer {
  return { route: {
    curve: "smooth", marker: "packet", trail: true,
    points: [{ x: 130, y: 720, label: "采集" }, { x: 500, y: 300, label: "转发" }, { x: 870, y: 580, label: "播放" }],
  } };
}

export function chartLayer(): MotionLayer {
  return { chart: { style: "bars", unit: "ms", items: [
    { label: "编码", value: 35 }, { label: "传输", value: 80 }, { label: "解码", value: 20 },
  ] } };
}

export function sequenceLayer(): MotionLayer {
  return { sequence: { style: "steps", items: [
    { label: "采集", detail: "捕获画面" }, { label: "编码", detail: "压缩视频" }, { label: "播放", detail: "还原图像" },
  ] } };
}

export function newMotionGroup(): MotionGroup {
  return { layers: [
    { ...routeLayer(), size: 600, end: 0.65 },
    { ...chartLayer(), x: 440, y: 440, size: 560, start: 0.35 },
  ] };
}

export const presets = [
  { name: "传输路径与耗时", create: newMotionGroup },
  { name: "路径演示", create: () => ({ layers: [routeLayer()] }) },
  { name: "耗时分布", create: () => ({ layers: [chartLayer()] }) },
  { name: "播放流程", create: () => ({ layers: [sequenceLayer()] }) },
];

export function layerOptions(group: MotionGroup, prefix = "") {
  const options: { key: string; index: number; layers: MotionLayer[]; label: string }[] = [];
  const { layers } = group;
  layers.forEach((layer, index) => {
    const key = prefix + (index + 1);
    const label = layer.route ? "路径" : layer.chart ? chartStyles[layer.chart.style]
      : layer.sequence ? sequenceStyles[layer.sequence.style] : "子组";
    options.push({ key, index, layers, label });
    if (layer.group) options.push(...layerOptions(layer.group, `${key}.`));
  });
  return options;
}

const storageKey = "bsr-motion-groups-v1";
export const groupLimit = 24;
export type SavedGroup = { name: string; group: MotionGroup };

export function loadGroups(): SavedGroup[] {
  try {
    const entries = JSON.parse(localStorage.getItem(storageKey) ?? "[]");
    if (!Array.isArray(entries)) return [];
    return entries.slice(0, groupLimit).filter(entry =>
      typeof entry?.name === "string" && entry.name.trim() && entry.name.length <= 32 && validGroup(entry.group));
  } catch {
    return [];
  }
}

export function storeGroups(entries: SavedGroup[]) {
  if (entries.length > groupLimit || !entries.every(entry => validGroup(entry.group))) return false;
  try {
    localStorage.setItem(storageKey, JSON.stringify(entries));
    return true;
  } catch {
    return false;
  }
}
