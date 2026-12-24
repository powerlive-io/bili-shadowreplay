// Draws a project's text and sticker overlays, on the editor's preview and as
// the pictures an export burns in, with the cover editor's drawing so all of
// them look the same.
import {
  ELEMENT_SPACE,
  elementSize,
  isMotionSticker,
  isShapeSticker,
  motionPreset,
  validMotion,
  validShape,
  type CoverElement,
  type StickerElement,
  type TextElement,
} from "../../cover-elements";
import type { OverlayImage, ProjectTimeline, StickerOverlay, TextOverlay } from "../../interface";
import { backdropEffect, frameEffect, placeOverlays, spotlightAperture, type ArtworkPose } from "../../project-timeline";
import { drawElements, drawSticker, drawText, loadSticker, measure } from "../cover/render";
import { drawMotion } from "./motion";

export type DrawnOverlay = (TextOverlay | StickerOverlay) & { pose?: ArtworkPose; elapsed?: number };

/** A sticker overlay whose picture did not load. */
export class StickerLoadError extends Error {
  constructor(readonly overlayId: string) {
    super("贴纸加载失败");
  }
}

/** What the element covers once turned, with room for a text's shadow. */
function drawnBounds(element: CoverElement) {
  const { width, height } = elementSize(element, measure);
  const margin = element.kind === "text" ? element.fontSize * (element.shadow ? 0.3 : 0.08) : 2;
  const angle = (element.rotation * Math.PI) / 180;
  const cos = Math.abs(Math.cos(angle));
  const sin = Math.abs(Math.sin(angle));
  const halfWidth = (width * cos + height * sin) / 2 + margin;
  const halfHeight = (width * sin + height * cos) / 2 + margin;
  return {
    left: element.x - halfWidth,
    top: element.y - halfHeight,
    right: element.x + halfWidth,
    bottom: element.y + halfHeight,
  };
}

/**
 * The picture of each visible text and sticker overlay of `timeline`, cut to
 * symmetric bounds around its saved center. The output canvas clips the
 * composition after scaling. Throws `StickerLoadError` for a sticker that does not
 * load, rather than leaving it out.
 */
export async function renderOverlayImages(
  timeline: ProjectTimeline,
  stickerUrl: (ref: string) => Promise<string>,
): Promise<OverlayImage[]> {
  const images: OverlayImage[] = [];
  for (const { item } of placeOverlays(timeline)) {
    // Native export synthesizes frame effects and motion without editor images.
    if (item.kind === "video") continue;
    const effect = frameEffect(item);
    if (effect === "backdrop" && !backdropEffect(item)) throw new Error("无效的全屏底色或不透明度");
    if (effect) continue;
    if (item.kind === "sticker" && isMotionSticker(item.element)) {
      if (!validMotion(item.element) || item.graphic_role || item.animation || item.keyframes?.length || item.element.effect) {
        throw new Error("无效的动态贴纸参数");
      }
      continue;
    }
    let element: TextElement | StickerElement = item.element;
    let picture: HTMLImageElement | null = null;
    if (item.kind === "sticker" && isShapeSticker(item.element)) {
      if (!validShape(item.element)) throw new Error("无效的图形类型、尺寸或颜色");
    } else if (item.kind === "sticker") {
      try {
        const src = await stickerUrl(item.element.src);
        picture = await loadSticker(src);
        element = { ...item.element, src };
      } catch {
        throw new StickerLoadError(item.id);
      }
    }
    const bounds = drawnBounds(element);
    // Keep the PNG centered on the element even when it crosses the frame.
    // Its center is mapped to output coordinates while its dimensions scale
    // uniformly; clipping before this step would move an offscreen element.
    const radiusX = Math.ceil((bounds.right - bounds.left) / 2);
    const radiusY = Math.ceil((bounds.bottom - bounds.top) / 2);
    if (radiusX * 2 > 4096 || radiusY * 2 > 4096) {
      throw new Error("文字或贴纸画面超过 4096 × 4096，请缩小元素后重试");
    }
    const left = element.x - radiusX;
    const top = element.y - radiusY;
    const canvas = document.createElement("canvas");
    canvas.width = Math.max(1, radiusX * 2);
    canvas.height = Math.max(1, radiusY * 2);
    const ctx = canvas.getContext("2d");
    ctx.translate(-left, -top);
    if (element.kind === "text") drawText(ctx, element);
    else drawSticker(ctx, element, picture);
    images.push({ id: item.id, image: canvas.toDataURL("image/png"), x: left, y: top });
  }
  return images;
}

/**
 * Draws `items` over the whole canvas, which shows the 1920×1080 frame,
 * leaving out item `skip` and stickers whose URL `stickerSrc` does not know
 * yet. Returns stickers still loading; draw again once they have.
 */
export function drawOverlays(
  ctx: CanvasRenderingContext2D,
  items: DrawnOverlay[],
  stickerSrc: (ref: string) => string | undefined,
  skip: string | null = null,
) {
  const { width, height } = ctx.canvas;
  ctx.setTransform(1, 0, 0, 1, 0, 0);
  ctx.clearRect(0, 0, width, height);
  const sx = width / ELEMENT_SPACE.width;
  const sy = height / ELEMENT_SPACE.height;
  const unit = Math.min(sx, sy);
  const pending: Promise<HTMLImageElement>[] = [];
  for (const item of items) {
    if (item.id === skip) continue;
    let element: CoverElement = item.element;
    if (item.kind === "sticker") {
      if (isMotionSticker(item.element)) {
        if (!validMotion(item.element)) continue;
        const { x, y, rotation, size, aspect, motion } = item.element;
        const scale = unit * size / 1000;
        ctx.save();
        ctx.setTransform(scale, 0, 0, scale, x * sx, y * sy);
        ctx.rotate(rotation * Math.PI / 180);
        ctx.translate(-500, -500 / aspect);
        drawMotion(ctx, motionPreset(item.element).preset, motion, item.elapsed ?? 0);
        ctx.restore();
        continue;
      }
      const effect = frameEffect(item);
      if (effect) {
        // The track canvas supplies the transition's frame opacity. Even-odd
        // leaves the original scene intact, including at a clipped edge.
        ctx.setTransform(sx, 0, 0, sy, 0, 0);
        ctx.beginPath();
        ctx.rect(0, 0, ELEMENT_SPACE.width, ELEMENT_SPACE.height);
        if (effect === "backdrop") {
          const backdrop = backdropEffect(item);
          if (!backdrop) continue;
          const alpha = Math.round(backdrop.opacity * 255).toString(16).padStart(2, "0");
          ctx.fillStyle = backdrop.fill + alpha;
        } else if (effect === "spotlight") {
          const { x, y } = item.element;
          const hole = spotlightAperture(item);
          if (!hole || !(hole.width > 0 && hole.height > 0)) continue;
          ctx.moveTo(x + hole.width / 2, y);
          ctx.ellipse(x, y, hole.width / 2, hole.height / 2, 0, 0, Math.PI * 2);
          ctx.fillStyle = `rgba(0,0,0,${hole.opacity})`;
        } else if (effect === "flash" || effect === "fade-to-black") {
          ctx.fillStyle = effect === "flash" ? "#fff" : "#000";
        } else continue;
        ctx.fill("evenodd");
        continue;
      }
      if (!isShapeSticker(item.element)) {
        const src = stickerSrc(item.element.src);
        if (!src) continue;
        element = { ...item.element, src };
      }
    }
    const scale = unit * (item.pose?.scale ?? 1);
    const dx = unit * (item.pose?.dx ?? 0);
    const dy = unit * (item.pose?.dy ?? 0);
    ctx.setTransform(scale, 0, 0, scale, element.x * (sx - scale) + dx, element.y * (sy - scale) + dy);
    const reveal = item.pose?.reveal ?? 1;
    if (reveal < 1) {
      const bounds = drawnBounds(element);
      ctx.save();
      ctx.beginPath();
      ctx.rect(bounds.left, bounds.top, (bounds.right - bounds.left) * reveal, bounds.bottom - bounds.top);
      ctx.clip();
    }
    pending.push(...drawElements(ctx, [element]));
    if (reveal < 1) ctx.restore();
  }
  return pending;
}
