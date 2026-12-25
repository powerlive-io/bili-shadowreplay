import type { ProjectTimeline } from "./interface";
import { parseSrt, setClipSubtitles, type Cue } from "./project-timeline";

/** Which clips want recognized subtitles: all of them, or only those without. */
function wanted(timeline: ProjectTimeline, clipId: string, overwrite: boolean) {
  return overwrite || !timeline.subtitles.some((subtitle) => subtitle.clip_id === clipId);
}

export interface SubtitleRecognition {
  overwrite: boolean;
  /** Ignore SRTs already on disk and recognize every needed material again. */
  regenerate: boolean;
  /** Read on every check, so edits made while recognizing are respected. */
  getTimeline: () => ProjectTimeline;
  loadSubtitle: (materialId: number) => Promise<string>;
  recognize: (materialId: number) => Promise<string>;
}

/** Recognize each needed material once and return its parsed cues. */
export async function recognizeMaterialSubtitles({
  overwrite,
  regenerate,
  getTimeline,
  loadSubtitle,
  recognize,
}: SubtitleRecognition) {
  const cuesByMaterial = new Map<number, Cue[]>();
  // The materials to ask about are fixed up front; later edits only affect what
  // is filled once recognition is done.
  const materialIds = new Set(getTimeline().clips.map((clip) => clip.material_id));
  for (const materialId of materialIds) {
    const timeline = getTimeline();
    if (!timeline.clips.some((clip) => clip.material_id === materialId && wanted(timeline, clip.id, overwrite))) continue;
    const srt = (regenerate ? "" : await loadSubtitle(materialId)) || (await recognize(materialId));
    cuesByMaterial.set(materialId, parseSrt(srt));
  }
  return cuesByMaterial;
}

/** Give the timeline's clips the cues that fall inside each clip's range. */
export function mergeMaterialSubtitles(
  timeline: ProjectTimeline,
  cuesByMaterial: ReadonlyMap<number, Cue[]>,
  overwrite: boolean,
): ProjectTimeline {
  let next = timeline;
  for (const clip of timeline.clips) {
    const cues = cuesByMaterial.get(clip.material_id);
    if (!cues || !wanted(timeline, clip.id, overwrite)) continue;
    next = setClipSubtitles(
      next,
      clip.id,
      cues.filter((cue) => cue.end > clip.start && cue.start < clip.end),
    );
  }
  return next;
}
