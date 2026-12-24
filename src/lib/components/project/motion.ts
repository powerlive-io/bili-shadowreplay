import { themes } from "../../../../src-tauri/crates/native-overlay/src/graphic-stories.json";
import { drawIllustration } from "./motion-illustration";
import { drawGroup, validGroup, type MotionGroup } from "./motion-group";

export type MotionPreset = "orbit" | "flight" | "prism" | "counter" | "group";
export type MotionSpec = {
  theme: keyof typeof themes;
  panel?: "soft" | "solid";
  seconds: number;
  delay: number;
  from?: number;
  to?: number;
  decimals?: number;
  suffix?: string;
  group?: MotionGroup;
};

export function counterText(motion: MotionSpec, progress: number) {
  const digits = motion.decimals ?? 0;
  const factor = 10 ** digits;
  const from = motion.from ?? 0;
  const value = from + (motion.to - from) * progress;
  return (Math.sign(value) * Math.round(Math.abs(value) * factor) / factor).toFixed(digits);
}

/** The editor and the story preview share the same local clock and viewport.
 * The caller maps 1000×1000 (1000×250 for numbers) into the artwork bounds. */
export function drawMotion(ctx: CanvasRenderingContext2D, preset: MotionPreset, motion: MotionSpec, elapsed: number) {
  const progress = Math.max(0, Math.min(1, (elapsed - motion.delay) / motion.seconds));
  if (!motion.panel) return drawContent(ctx, preset, motion, progress);

  // Keep the backing in the original sticker bounds. A single inset also
  // leaves clipped or blurred group layers clear of the rounded corners.
  const height = preset === "counter" ? 250 : 1000;
  const panel = new Path2D();
  panel.roundRect(0, 0, 1000, height, preset === "counter" ? 40 : 60);
  ctx.save();
  ctx.fillStyle = themes[motion.theme].background;
  if (motion.panel === "soft") ctx.globalAlpha *= 0.84;
  ctx.fill(panel);
  ctx.restore();
  ctx.save();
  ctx.translate(50, height * 0.05);
  ctx.scale(0.9, 0.9);
  drawContent(ctx, preset, motion, progress);
  ctx.restore();
}

function drawContent(ctx: CanvasRenderingContext2D, preset: MotionPreset, motion: MotionSpec, progress: number) {
  if (preset === "group") {
    if (validGroup(motion.group)) drawGroup(ctx, motion.group, progress, motion.theme, !!motion.panel);
    return;
  }
  if (preset !== "counter") {
    drawIllustration(ctx, preset, motion.theme, progress);
    return;
  }
  const palette = themes[motion.theme];
  const number = counterText(motion, progress);
  const suffix = motion.suffix?.trim() ?? "";
  const font = (size: number) => `bold ${size}px "PingFang SC","Microsoft YaHei","Noto Sans CJK SC",sans-serif`;
  ctx.save();
  ctx.textBaseline = "middle";
  ctx.textAlign = "left";
  ctx.font = font(205);
  const measured = ctx.measureText(number).width;
  const width = Math.max(measured, ...[0, 1].map(t => ctx.measureText(counterText(motion, t).replace(/\d/g, "8")).width));
  ctx.font = font(106);
  const extra = suffix ? ctx.measureText(suffix).width + 24 : 0;
  const scale = Math.min(1, 960 / (width + extra));
  const right = (width - extra) / 2;
  ctx.translate(500, 125);
  ctx.scale(scale, scale);
  ctx.fillStyle = palette.accent;
  if (suffix) ctx.fillText(suffix, right + 24, 36);
  ctx.font = font(205);
  ctx.fillStyle = palette.ink;
  ctx.fillText(number, right - measured, 0);
  ctx.restore();
}
