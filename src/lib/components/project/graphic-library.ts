import { cardIcons, isCardDesign, MAX_TRACKING, styleOf, type TextElement } from "../../cover-elements";
import type { TextOverlay } from "../../interface";

// Store appearance, not project IDs, copy, media, cue times or frame grids.
// A newly inserted instance is free-standing and will not follow theme switches.
const storageKey = "bsr-graphic-library-v1";
export const LIBRARY_LIMIT = 24;
export type SavedGraphic = {
  name: string;
  layout: Omit<TextElement, "kind" | "id" | "content" | "emphasis">;
  animation?: TextOverlay["animation"];
};

export function savedGraphic(name: string, { element, animation }: Pick<TextOverlay, "element" | "animation">): SavedGraphic {
  const { x, y, rotation, font, fontSize, align, bold, card } = element;
  return {
    name: name.trim(),
    layout: {
      x, y, rotation, font, fontSize, align, bold, ...styleOf(element),
      tracking: card ? undefined : element.tracking,
      card: card ? { design: card.design, icon: card.icon, accent: card.accent, detail: "" } : undefined,
    },
    animation,
  };
}

function valid({ name, layout: e, animation }: SavedGraphic) {
  const color = (v: unknown) => typeof v === "string" && /^#[\da-f]{6}$/i.test(v);
  const bounded = (n: number, min: number, max: number) => Number.isFinite(n) && n >= min && n <= max;
  return typeof name === "string" && name.trim() && name.length <= 32 &&
    [undefined, "none", "rise", "pop", "reveal"].includes(animation) &&
    bounded(e.x, 0, 1920) && bounded(e.y, 0, 1080) && bounded(e.rotation, -180, 180) &&
    typeof e.font === "string" && e.font.length <= 256 && bounded(e.fontSize, 12, e.card ? 240 : 800) &&
    !("emphasis" in e) && (e.tracking === undefined || (!e.card && bounded(e.tracking, 0, MAX_TRACKING))) &&
    ["left", "right", "center"].includes(e.align) && typeof e.bold === "boolean" &&
    color(e.fill) && (e.stroke === null || color(e.stroke)) && bounded(e.strokeWidth, 0, 1) &&
    typeof e.shadow === "boolean" && (e.background === null || color(e.background)) &&
    (!e.card || (color(e.card.accent) && (e.card.design === undefined || isCardDesign(e.card.design)) &&
      (e.card.icon === "none" || Object.prototype.hasOwnProperty.call(cardIcons, e.card.icon))));
}

export function loadGraphics(): SavedGraphic[] {
  try {
    const stored = JSON.parse(localStorage.getItem(storageKey) ?? "[]");
    if (!Array.isArray(stored)) return [];
    return stored.slice(0, LIBRARY_LIMIT)
      .filter(item => item?.layout && valid(item))
      .map(({ name, layout, animation }) => savedGraphic(name, { element: layout, animation }));
  } catch {
    return [];
  }
}

export function storeGraphics(entries: SavedGraphic[]) {
  if (entries.length > LIBRARY_LIMIT || !entries.every(valid)) return false;
  try {
    localStorage.setItem(storageKey, JSON.stringify(entries));
    return true;
  } catch {
    return false;
  }
}
