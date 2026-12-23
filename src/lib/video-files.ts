/** Video sources accepted by material import and the upload file picker. */
const formats = [
  { label: "MP4", mime: "video/mp4" },
  { label: "MKV", mime: "video/x-matroska" },
  { label: "AVI", mime: "video/x-msvideo" },
  { label: "MOV", mime: "video/quicktime" },
  { label: "WMV", mime: "video/x-ms-wmv" },
  { label: "FLV", mime: "video/x-flv" },
  { label: "M4V", mime: "video/x-m4v" },
  { label: "WebM", mime: "video/webm" },
];

export const VIDEO_EXTENSIONS = formats.map(({ label }) => label.toLowerCase());
export const VIDEO_ACCEPT = [...VIDEO_EXTENSIONS.map((ext) => `.${ext}`), "video/*"].join(",");
export const VIDEO_FORMAT_LABELS = formats.map(({ label }) => label).join(", ");
const videoExtension = new RegExp(`\\.(${VIDEO_EXTENSIONS.join("|")})$`, "i");

export function isVideoFile(file: Pick<File, "name" | "type">): boolean {
  return formats.some(({ mime }) => mime === file.type) || videoExtension.test(file.name);
}

/** The batch endpoint checks Path::extension, not MIME. A lone ".mp4" has no extension. */
export function hasBatchVideoExtension(name: string): boolean {
  return name.lastIndexOf(".") > 0 && videoExtension.test(name);
}
