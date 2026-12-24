import templates from "../../../../src-tauri/crates/native-overlay/src/graphic-templates.json";
import { clearStaleEmphasis, isMotionSticker, isShapeSticker, styleOf, TEXT_STYLES, type ElementChanges } from "../../cover-elements";
import type {
  ArtworkAnimation,
  GraphicRole,
  GraphicTemplate,
  GraphicTextRole,
  OverlayItem,
  OverlayTrack,
  ProjectTimeline,
  VideoPlacement,
} from "../../interface";
import { frameEffect, overlaps, placeOverlays, type PlacedOverlay } from "../../project-timeline";
import { calloutName } from "../cover/custom-stickers";

export { templates };
export const textLabels: Record<GraphicTextRole, string> = {
  title: "主标题", kicker: "栏目名", heading: "小标题", note: "说明", card: "信息卡",
};

export function graphicStyle(id: string) {
  return styleOf(TEXT_STYLES.find((style) => style.id === id));
}

function fits(content: string, limit: number) {
  return !/[\r\n\u2028\u2029]/.test(content) && [...content].length <= limit;
}

/** Only changes to the artwork unlink it; moving its time uses the timeline operations directly. */
export function changeElement(
  item: OverlayItem,
  changes: ElementChanges | Partial<VideoPlacement>,
  template: GraphicTemplate,
): OverlayItem {
  const next = { ...item, element: { ...item.element, ...changes } } as OverlayItem;
  if (next.kind === "text") clearStaleEmphasis(next.element);
  if (next.kind === "video" || !next.graphic_role) return next;
  const restyled = Object.entries(changes).some(([key, value]) =>
    key !== "content" && !(next.graphic_role === "card" && key === "card") &&
    !(item.kind === "sticker" && key === "flip") && item.element[key] !== value);
  if (restyled || (next.kind === "text" && !fits(next.element.content, templates[template][next.graphic_role]?.limit))) {
    delete next.graphic_role;
  }
  return next;
}

type Target = { id: string; role: GraphicRole };

function roleOf(item: OverlayItem, target?: Target): GraphicRole | undefined {
  if (item.kind === "video" || frameEffect(item)) return;
  const role = target?.id === item.id ? target.role : item.graphic_role;
  if (item.kind === "sticker") {
    return role === "sticker" && !isMotionSticker(item.element) && !isShapeSticker(item.element)
      && !calloutName(item.element.src) ? role : undefined;
  }
  return role && Object.prototype.hasOwnProperty.call(textLabels, role) ? role : undefined;
}

function slots(role: GraphicRole): GraphicRole[] {
  return role === "card" ? ["heading", "note", "sticker"] : [role];
}

/** Compare visible project spans across tracks, not source times or just the playhead. */
function conflict(timeline: ProjectTimeline, target?: Target): GraphicRole | undefined {
  const placed = placeOverlays(timeline);
  if (target) {
    const current = placed.find(({ item }) => item.id === target.id);
    if (!current) return;
    for (const p of placed) {
      if (p === current || !overlaps(p, current)) continue;
      const other = roleOf(p.item);
      if (!other) continue;
      if (slots(target.role).some(slot => slots(other).includes(slot))) {
        return other === "card" ? other : target.role;
      }
    }
    return;
  }
  const last = new Map<GraphicRole, PlacedOverlay>();
  for (const p of placed.sort((a, b) => a.start - b.start)) {
    const role = roleOf(p.item);
    if (!role) continue;
    for (const slot of slots(role)) {
      const previous = last.get(slot);
      if (previous && overlaps(previous, p)) return role === "card" || roleOf(previous.item) === "card" ? "card" : slot;
      last.set(slot, p);
    }
  }
}

/** One immutable edit, or an explanation without applying even part of the layout. */
export function applyGraphicTemplate(
  timeline: ProjectTimeline,
  template: GraphicTemplate,
  target?: Target,
): ProjectTimeline | string {
  const occupied = conflict(timeline, target);
  if (occupied) {
    if (occupied === "card") return "信息卡同时占用小标题、说明和装饰贴纸的位置。请错开时间。";
    const label = occupied === "sticker" ? "装饰贴纸" : textLabels[occupied];
    return `同一时间只能有一个「${label}」。请错开时间或选择其他位置。`;
  }
  const layout = templates[template];
  const tracks: OverlayTrack[] = [];
  let applied = false;
  for (const track of timeline.tracks) {
    let items = track.items;
    for (const [index, item] of track.items.entries()) {
      if (target && item.id !== target.id) continue;
      const role = roleOf(item, target);
      if (!role) continue;
      if (items === track.items) items = [...items];
      const { x, y, size } = layout[role];
      const animation = layout[role].animation as ArtworkAnimation;
      const position = { x, y, rotation: 0 };
      if (role === "sticker" && item.kind === "sticker") {
        items[index] = {
          ...item, graphic_role: role, animation, keyframes: undefined,
          element: { ...item.element, ...position, size },
        };
      } else if (role !== "sticker" && item.kind === "text") {
        const { style, limit } = layout[role];
        if (!fits(item.element.content, limit)) {
          return `「${textLabels[role]}」仅支持单行，最多 ${limit} 字。请调整文案后再套版：\n${item.element.content}`;
        }
        const card = role === "card" ? {
          design: template, accent: layout.card.accent,
          icon: item.element.card?.icon ?? "none", detail: item.element.card?.detail ?? "",
        } as const : undefined;
        items[index] = {
          ...item, graphic_role: role, animation, keyframes: undefined,
          element: {
            ...item.element, ...position, ...graphicStyle(style),
            tracking: undefined, emphasis: undefined,
            card, fontSize: size, font: "", align: card ? "left" : "center", bold: true,
          },
        };
      }
      applied = true;
    }
    tracks.push(items === track.items ? track : { ...track, items });
  }
  if (target && !applied) return timeline;
  return { ...timeline, graphic_template: template, tracks };
}
