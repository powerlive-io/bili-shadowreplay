import { invoke } from "./invoker";

export interface SubtitleFontFamily {
  /** Name written to the ASS style. */
  family: string;
  /** Chinese family name, when the font provides one. */
  localized: string | null;
  /** Whether the font itself contains common Chinese characters. */
  chinese: boolean;
}

/** Keep the backend's order within each group and the original selection objects. */
export function chineseFontsFirst(fonts: SubtitleFontFamily[]): SubtitleFontFamily[] {
  return [...fonts.filter((font) => font.chinese), ...fonts.filter((font) => !font.chinese)];
}

export function filterFontFamilies(fonts: SubtitleFontFamily[], query: string): SubtitleFontFamily[] {
  const term = query.trim().toLowerCase();
  if (!term) return fonts;
  return fonts.filter(
    (font) => font.family.toLowerCase().includes(term) || font.localized?.toLowerCase().includes(term),
  );
}

let families: Promise<SubtitleFontFamily[]> | null = null;

/** Installed families on the machine doing the encoding, loaded once. */
export function loadSubtitleFontFamilies(): Promise<SubtitleFontFamily[]> {
  families ??= invoke<SubtitleFontFamily[]>("get_subtitle_font_families").catch((error) => {
    families = null;
    throw error;
  });
  return families;
}
