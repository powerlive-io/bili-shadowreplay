import type { GraphicTemplate } from "../interface";
import templates from "../../../src-tauri/crates/native-overlay/src/graphic-templates.json";

export const clipStyles = {
  original: ["原味切片", "保持完整语境，只修整必要的头尾"],
  highlight: ["高光精剪", "压缩过场，突出互动与反应"],
  playful: ["整活剪辑", "用反差花字、表情和回放衬托笑点"],
  story: ["叙事混剪", "围绕主线组织多段素材"],
  custom: ["自定义", "按你描述的节奏和包装偏好剪辑"],
} as const;

export interface ClipPreference {
  style: keyof typeof clipStyles;
  note: string;
  graphicTemplate?: GraphicTemplate;
}

const key = "bsr-agent-clip-style";

export function loadClipPreference(): ClipPreference {
  try {
    const saved = JSON.parse(localStorage.getItem(key) ?? "null");
    if (typeof saved?.style === "string" && Object.prototype.hasOwnProperty.call(clipStyles, saved.style)) {
      const note = typeof saved.note === "string" ? saved.note.slice(0, 300).trim() : "";
      const graphicTemplate = typeof saved.graphicTemplate === "string" &&
        Object.prototype.hasOwnProperty.call(templates, saved.graphicTemplate) ? saved.graphicTemplate : undefined;
      if (saved.style !== "custom" || note) return { style: saved.style, note, graphicTemplate };
    }
  } catch { /* Storage may be unavailable in a private WebView. */ }
  return { style: "highlight", note: "" };
}

export function saveClipPreference(value: ClipPreference) {
  localStorage.setItem(key, JSON.stringify(value));
}
