import { invoke } from "../lib/invoker";
import type { StickerElement, TextElement } from "./cover-elements";

// #[derive(serde::Deserialize, serde::Serialize, Clone, Debug, Default)]
// pub struct RoomInfo {
//     pub platform: String,
//     pub room_id: String,
//     pub room_title: String,
//     pub room_cover: String,
//     /// Whether the room is live
//     pub status: bool,
// }

// #[derive(serde::Deserialize, serde::Serialize, Clone, Debug, Default)]
// pub struct UserInfo {
//     pub user_id: String,
//     pub user_name: String,
//     pub user_avatar: String,
// }

export interface RoomInfo {
  platform: string;
  room_id: string;
  room_title: string;
  room_cover: string;
  status: boolean;
}

export interface UserInfo {
  user_id: string;
  user_name: string;
  user_avatar: string;
}

export interface RecorderInfo {
  audio_only: boolean;
  room_info: RoomInfo;
  user_info: UserInfo;
  platform_live_id: string;
  live_id: string;
  recording: boolean;
  enabled: boolean;
  /** Resolved backend used by this recorder. */
  storage_id?: string;
}

export interface RecorderRow {
  audio_only: boolean;
  platform: string;
  room_id: string;
  created_at: string;
  auto_start: boolean;
  extra: string;
  storage_backend_id: string | null;
}

export interface RoomCheckSample {
  checked_at: number;
  duration_ms: number;
  error: string | null;
}

export interface RecorderStatus {
  recorder: RecorderInfo;
  audio_only: boolean;
  /** Configured override; null means inherit the application default. */
  storage_backend_id: string | null;
  active: boolean;
  check: {
    checked_at: number | null;
    last_success_at: number | null;
    duration_ms: number | null;
    error: string | null;
    checking: boolean;
    history: RoomCheckSample[];
  };
  check_interval_secs: number;
  current_record: import("./db").RecordItem | null;
}

export interface RecorderList {
  count: number;
  recorders: RecorderInfo[];
}

export interface Subtitle {
  open: 0 | 1;
  lan: string;
}

export interface Video {
  title: string;
  filename: string;
  desc: string;
  cid: number;
}

export interface VideoItem {
  id: number;
  room_id: string;
  cover: string;
  file: string;
  length: number;
  size: number;
  status: number;
  bvid: string;
  title: string;
  note: string;
  desc: string;
  tags: string;
  area: number;
  created_at: string;
  platform?: string;
  /** Source recording of a material; empty for imported videos. */
  live_id?: string;
  /** JSON `{ ranges, local_offset }` describing where the material was cut from. */
  source?: string;
  /** Exact length in seconds; 0 for old rows that were never probed. */
  duration?: number;
  /** Danmaku was burned in when the material was made; it keeps none of its own. */
  danmu_embedded?: boolean;
}

/** A material is one video file; `VideoItem` keeps its historical name. */
export type MaterialItem = VideoItem;

export interface TimelineClip {
  id: string;
  material_id: number;
  /** In point within the material, in seconds. */
  start: number;
  /** Out point within the material, in seconds. */
  end: number;
  /** Of the material's own sound, 0 to 1.5; full when absent. */
  volume?: number;
}

export interface SubtitleEmphasis {
  phrase: string;
  color: string;
}

/** A subtitle anchored to a clip, timed in that clip's material time. */
export interface TimelineSubtitle {
  id: string;
  clip_id: string;
  start: number;
  end: number;
  text: string;
  emphasis?: SubtitleEmphasis;
  /** Offline recognizer evidence, not verification of the spoken words. */
  local_asr?: "unscored" | "token_filtered";
}

/**
 * Something drawn over the main track. Like a subtitle it is anchored to the
 * clip it starts over, in that clip's material time, so it follows the
 * picture when clips move or are trimmed; its length is free and may run on
 * over later clips.
 */
interface OverlayBase {
  id: string;
  clip_id: string;
  /** Where it starts, in the anchor clip's material time. */
  start: number;
  /** Length in project time. */
  duration: number;
}

export type ArtworkAnimation = "none" | "pop" | "rise" | "reveal";
export interface ArtworkKeyframe {
  /** Project frames from the original item start, before any clip trim. */
  frame: number;
  dx?: number;
  dy?: number;
  scale?: number;
  opacity?: number;
  /** Interpolation to the next frame, linear by default. */
  easing?: "linear" | "ease";
  /** Retained interval of the original smoothstep; omitted for a full ease. */
  ease_range?: [number, number];
}
export type GraphicTemplate = "live" | "story" | "punch";
export type GraphicTextRole = "title" | "kicker" | "heading" | "note" | "card";
export type GraphicRole = GraphicTextRole | "sticker";

export interface TextOverlay extends OverlayBase {
  kind: "text";
  graphic_role?: GraphicTextRole;
  animation?: ArtworkAnimation;
  keyframes?: ArtworkKeyframe[];
  /** Drawn as on a cover, on the 1920×1080 picture; its `id` is unused. */
  element: TextElement;
}

export interface BackdropEffect {
  fill: string;
  opacity: number;
}

export interface StickerOverlay extends OverlayBase {
  kind: "sticker";
  graphic_role?: "sticker";
  animation?: ArtworkAnimation;
  keyframes?: ArtworkKeyframe[];
  /** Project-only `effect:` references: a full-frame fill or a spotlight aperture in editor units. */
  element: StickerElement & { effect?: BackdropEffect | { width: number; height: number; opacity: number } };
}

/** Where a video overlay sits on the 1920×1080 picture. */
export interface VideoPlacement {
  /** Center. */
  x: number;
  y: number;
  /** The height follows the material's aspect ratio. */
  width: number;
  /** Degrees, clockwise. */
  rotation: number;
}

export interface VideoOverlay extends OverlayBase {
  kind: "video";
  material_id: number;
  /** Material time shown at the overlay's start. */
  source_start: number;
  /** Only present for silent replay layers. Zero holds the source picture. */
  playback_rate?: number;
  /** Normalized source bounds before sizing and rotation. */
  crop?: { left: number; top: number; right: number; bottom: number };
  /** 0 to 1.5. */
  volume: number;
  /** 0 to 1; opaque when absent. */
  opacity?: number;
  element: VideoPlacement;
  /** Interpolate from this placement to element and back; rotation stays fixed. */
  motion?: {
    from_x: number;
    from_y: number;
    from_width: number;
    ease_in_frames: number;
    ease_out_frames: number;
  };
}

export type OverlayItem = TextOverlay | StickerOverlay | VideoOverlay;

/** What a track above the main one holds: video overlays, or texts and stickers. */
export type TrackKind = "video" | "sticker";

/** A track above the main one; items on a track do not overlap in time. */
export interface OverlayTrack {
  id: string;
  kind: TrackKind;
  items: OverlayItem[];
}

/**
 * Sound heard with the main track, anchored like an overlay to the clip it
 * starts over.
 */
interface AudioBase extends OverlayBase {
  /** Time in the source heard at the item's start. */
  source_start: number;
  /** 0 to 1.5. */
  volume: number;
  /**
   * Seconds it fades in over from where it is first heard, and out over
   * until where it is last heard; none when absent.
   */
  fade_in?: number;
  fade_out?: number;
  /** Positive attenuation during subtitled dialogue, in dB; 0 or absent disables. */
  duck_db?: number;
}

/** A file of the audio library. */
export interface FileAudio extends AudioBase {
  kind: "file";
  audio_id: number;
}

/** The sound of a material, without its picture. */
export interface MaterialAudio extends AudioBase {
  kind: "material";
  material_id: number;
}

export type AudioItem = FileAudio | MaterialAudio;

/** A track below the main one; items on a track do not overlap in time. */
export interface AudioTrack {
  id: string;
  items: AudioItem[];
}

/** A file of the audio library, shared by every project. */
export interface AudioFile {
  id: number;
  name: string;
  /** Relative to the output directory. */
  file: string;
  /** Seconds. */
  duration: number;
  size: number;
  created_at: string;
}

export type RenderResolution = "original" | "4k" | "2k" | "1080p" | "portrait" | "square";

export interface RenderSettings {
  codec: "h264" | "hevc";
  priority: "quality" | "speed";
  /** Target video bitrate in Kbps, independent of encoding priority. */
  bitrate_kbps: number;
  /** Presets use fixed canvases; original preserves source dimensions. */
  resolution: RenderResolution;
}

export interface ProjectTimeline {
  version: number;
  /** The main track: clips play back to back. */
  clips: TimelineClip[];
  subtitles: TimelineSubtitle[];
  /**
   * Drawn over the main track, the bottom one first; a higher track covers
   * lower ones. Video and sticker tracks come in any order.
   */
  tracks: OverlayTrack[];
  /** Reflow only artwork explicitly linked by graphic_role. */
  graphic_template?: GraphicTemplate;
  subtitle_style?: SubtitleStyle | null;
  /** Burn the materials' danmaku when exporting. */
  danmu: boolean;
  render_settings?: RenderSettings;
  /** Heard with the main track, the top one, nearest it, first. */
  audio_tracks: AudioTrack[];
}

/** A text or sticker overlay drawn by the editor, which the export burns in. */
export interface OverlayImage {
  id: string;
  /** PNG data URL. */
  image: string;
  /** Top left on the 1920×1080 picture. */
  x: number;
  y: number;
}

/** A project (切片) as listed by the backend. */
export interface ProjectItem {
  id: number;
  room_id: string;
  platform: string;
  title: string;
  note: string;
  /** Relative to the output directory; empty to use the first material's thumbnail. */
  cover: string;
  /** `ProjectTimeline` JSON. */
  timeline: string;
  /** Upload `Profile` JSON carried over from before uploads existed. */
  profile: string;
  status: number;
  bvid: string;
  created_at: string;
  updated_at: string;
  duration: number;
  clip_count: number;
  /** Cover to show, relative to the output directory. */
  display_cover: string;
  /** False when the project is one untouched material, exported and uploaded as is. */
  needs_render: boolean;
}

export interface GeneratedMaterials {
  materials: VideoItem[];
  project: ProjectItem | null;
}

export interface ExportStarted {
  task: { id: string };
  /** The file being written. */
  path: string;
  /** Session-temporary download path beneath the compatible /cache URL. */
  download: string | null;
}

export type UploadSource = "material" | "project" | "file";
export type UploadStatus = "draft" | "exporting" | "posting" | "submitting" | "unconfirmed" | "posted" | "failed";

/** A file the static server serves under `base`. */
export interface StaticFile {
  base: "output" | "cache";
  path: string;
}

/** An upload (投稿) as listed by the backend. */
export interface UploadItem {
  id: number;
  source: UploadSource;
  /** Material or project id; 0 for files. */
  source_id: number;
  /** Absolute path of a `file` source. */
  file: string;
  room_id: string;
  /** Bilibili account that posts it. */
  uid: string;
  /** Relative to output; empty to use the source's cover. */
  cover: string;
  /** 4:3 homepage cover, relative to output; empty to let Bilibili crop `cover`. */
  cover43: string;
  /** Relative path to the editable source, absent on legacy drafts. */
  cover_project?: string;
  /** Profile JSON; may be partial for uploads from before this page. */
  profile: string;
  status: UploadStatus;
  /** Why the last attempt failed. */
  message: string;
  bvid: string;
  created_at: string;
  updated_at: string;
  /** Name of the source; empty when it no longer exists. */
  source_title: string;
  /**
   * `material` when the material is uploaded as is (also a project of one
   * untouched material), `render` when the video is rendered when posting (a
   * project, or a material burning its danmaku), `file`, or `missing` when the
   * source is gone.
   */
  source_state: "material" | "render" | "file" | "missing";
  /** Burn danmaku into the posted video; a project's setting is its own. */
  danmu: boolean;
  /** The material, or one of the project's materials, has saved danmaku. */
  danmu_available: boolean;
  /** Shared project settings, or this material upload's burn-in settings. */
  render_settings: RenderSettings;
  /**
   * The material already shows its danmaku in the picture; for a project, some
   * of its materials do and none has danmaku left to burn.
   */
  danmu_embedded: boolean;
  /** Relative to output. */
  display_cover: string;
  /** Video to pick cover frames from, when it can be served. */
  video: StaticFile | null;
}

export interface MaterialPeaks {
  rate: number;
  peaks: number[];
}

export interface UploadArchive {
  aid: number;
  bvid: string;
  title: string;
}

export interface NamedId {
  id: number;
  title: string;
}

export type UploadTarget =
  | { kind: "append"; archive?: UploadArchive }
  | { kind: "season"; season?: NamedId; section?: NamedId };

export interface Profile {
  target?: UploadTarget;
  videos: Video[];
  cover: string;
  cover43: string | null;
  title: string;
  copyright: 1 | 2;
  tid: number;
  tag: string;
  desc_format_id: number;
  desc: string;
  recreate: number;
  dynamic: string;
  interactive: 0 | 1;
  act_reserve_create: 0 | 1;
  no_disturbance: 0 | 1;
  no_reprint: 0 | 1;
  subtitle: Subtitle;
  dolby: 0 | 1;
  lossless_music: 0 | 1;
  up_selection_reply: boolean;
  up_close_reply: boolean;
  up_close_danmu: boolean;
  web_os: 0 | 1;
}

export function default_profile(): Profile {
  return {
    videos: [],
    cover: "",
    cover43: null,
    title: "",
    copyright: 1,
    tid: 27,
    tag: "",
    desc_format_id: 9999,
    desc: "",
    recreate: -1,
    dynamic: "",
    interactive: 0,
    act_reserve_create: 0,
    no_disturbance: 0,
    no_reprint: 0,
    subtitle: {
      open: 0,
      lan: "",
    },
    dolby: 0,
    lossless_music: 0,
    up_selection_reply: false,
    up_close_danmu: false,
    up_close_reply: false,
    web_os: 0,
  };
}

export interface S3StorageConfig {
  endpoint: string;
  bucket: string;
  region: string;
  prefix: string;
  path_style: boolean;
}

export interface S3Credentials {
  access_key_id: string;
  secret_access_key: string;
  session_token: string;
}

export interface WebDavStorageConfig {
  endpoint: string;
  prefix: string;
}

export interface WebDavCredentials {
  username: string;
  password: string;
}

export interface RecordingBackendConfig {
  type: string;
  root: string;
  s3?: S3StorageConfig;
  webdav?: WebDavStorageConfig;
}

export interface StorageConfig {
  default_backend: string;
  backends: Record<string, RecordingBackendConfig>;
  credential_revisions?: Record<string, string>;
}

export interface Config {
  storage: StorageConfig;
  output: string;
  primary_uid: number;
  live_start_notify: boolean;
  live_end_notify: boolean;
  clip_notify: boolean;
  post_notify: boolean;
  auto_cleanup: boolean;
  auto_subtitle: boolean;
  mcp_enabled: boolean;
  mcp_port: number;
  subtitle_generator_type: string;
  // Only presence is public: a configured service returns {}, never its secrets.
  transcribe: Partial<Record<"moss" | "tencent", Record<string, never>>>;
  whisper_model: string;
  whisper_prompt: string;
  powerlive_hotwords: string[];
  powerlive_room_hotwords: import("./powerlive-subtitle").RoomHotwords;
  powerlive_sentence_max_length: number;
  openai_api_endpoint: string;
  openai_api_key: string;
  clip_name_format: string;
  auto_generate: AutoGenerateConfig;
  status_check_interval: number;
  stream_ipv4_only: boolean;
  whisper_language: string;
  webhook_url: string;
  danmu_ass_options: Danmu2AssOptions;
  llm: LlmConfig;
}

export interface McpServerStatus {
  enabled: boolean;
  running: boolean;
  port: number;
  url: string;
  error: string | null;
}

export type LlmProvider = "glm" | "kimi" | "deepseek" | "openrouter" | "openai" | "ollama" | "custom";

export interface LlmConfig {
  provider: LlmProvider;
  endpoint: string;
  api_key_configured: boolean;
  model: string;
}

export const DANMU_DISPLAY_AREAS = [10, 25, 50, 75, 100] as const;
export type DanmuDisplayArea = (typeof DANMU_DISPLAY_AREAS)[number];

export interface Danmu2AssOptions {
  font_size: number;
  opacity: number;
  display_area: DanmuDisplayArea;
}

export interface AutoGenerateConfig {
  enabled: boolean;
  encode_danmu: boolean;
  render_settings: RenderSettings;
}

export interface DiskInfo {
  /** Proven shared-capacity identity, or a mount-scoped fallback. Not a backend ID. */
  id: string;
  name: string;
  mount_points: string[];
  total: number;
  free: number;
}

export interface VideoType {
  id: number;
  parent: number;
  parent_name: string;
  name: string;
  description: string;
  desc: string;
  intro_original: string;
  intro_copy: string;
  notice: string;
  copy_right: number;
  show: boolean;
  rank: number;
  children: Children[];
  max_video_count: number;
  request_id: string;
}

export interface Children {
  id: number;
  parent: number;
  parent_name: string;
  name: string;
  description: string;
  desc: string;
  intro_original: string;
  intro_copy: string;
  notice: string;
  copy_right: number;
  show: boolean;
  rank: number;
  max_video_count: number;
  request_id: string;
}

export interface Marker {
  offset: number;
  realtime: number;
  content: string;
}

/** Measurable progress of one processing stage; times are media seconds. */
export interface StageProgress {
  stage: string;
  processed: number;
  total?: number;
  /** Processing speed relative to realtime. */
  speed?: number;
}

export interface ProgressUpdate {
  id: string;
  /** Plain-text form, always present. */
  content: string;
  /** Present when the stage reports measurable progress. */
  progress?: StageProgress;
}

export interface ProgressFinished {
  id: string;
  success: boolean;
  message: string;
}

export interface SubtitleStyle {
  fontName: string;
  fontSize: number;
  fontColor: string;
  outlineColor: string;
  outlineWidth: number;
  alignment: number;
  marginV: number;
  marginL: number;
  marginR: number;
  /** Canonical V4+ Format/Style source, in the 1920 × 1080 script coordinate space. */
  assStyle?: string;
}

export interface Range {
  start: number;
  end: number;
  activated?: boolean;
}

export interface ClipRangeParams {
  title: string;
  note: string;
  /** Optional material filename without extension; otherwise use the configured naming rule. */
  output_stem?: string;
  cover: string;
  platform: string;
  room_id: string;
  live_id: string;
  ranges: Range[];
  danmu: boolean;
  /** Video bitrate in kbps for burning danmaku; null keeps the encoder default. */
  danmu_bitrate?: number | null;
  /** Omit to stream-copy; explicit settings re-encode with or without danmaku. */
  render_settings?: RenderSettings;
  local_offset: number;
  fix_encoding: boolean;
  transition?: string;
}

export function generateEventId() {
  return Math.random().toString(36).substring(2, 15);
}

export function generateVideoSubtitle(request: {
  eventId: string;
  id: number;
  powerlive?: { context?: string; hotwords?: string[]; sentenceMaxLength?: number };
}): Promise<string> {
  return invoke<string>("generate_video_subtitle", request);
}

/**
 * Cut each range into its own material, or with `merge` join them into one,
 * optionally in a new project.
 */
export async function generateMaterials(
  eventId: string,
  params: ClipRangeParams,
  createProject: boolean,
  merge: boolean,
): Promise<GeneratedMaterials> {
  return await invoke<GeneratedMaterials>("generate_materials", {
    eventId,
    params,
    createProject,
    merge,
  });
}

export interface DanmuEntry {
  ts: number;
  /**
   * Event type, aligned with the recorded LiveEvent "type" field, e.g.
   * "danmu" or "super_chat". Open set: more event types may be added.
   */
  type: string;
  content: string;
  /** Image replacing the text of an emoji danmaku; text remains searchable. */
  emoji_content?: {
    url: string;
    width?: number;
    height?: number;
    emoticon_unique?: string;
  } | null;
  user_name?: string;
  /** Super chat price in CNY. Present for super chats. */
  price?: number;
  /** Super chat pinned duration in seconds. */
  sc_duration?: number;
}

export interface RecorderList {
  count: number;
  recorders: RecorderInfo[];
}
