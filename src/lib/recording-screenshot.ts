import { save } from "@tauri-apps/plugin-dialog";
import { writeFile } from "@tauri-apps/plugin-fs";
import { formatTimecode } from "./time-format";
import { invoke } from "./invoker";
import { TAURI_ENV } from "./web-endpoint";

interface ScreenshotWindow extends Window {
  showSaveFilePicker?(options: {
    id: string;
    suggestedName: string;
    types: { description: string; accept: Record<string, string[]> }[];
  }): Promise<FileSystemFileHandle>;
}

/** Show the frame time rather than truncating identical room and archive prefixes. */
export function screenshotLabel(name: string): string {
  const match = /^录播截图_.+_(\d+-(?:\d{2}-)?\d{2}\.\d{3})(?:_(\d+))?\.png$/i.exec(name);
  if (!match) return name;
  const time = match[1].replaceAll("-", ":");
  return match[2] ? `${time} (${match[2]})` : time;
}

export async function saveRecordingScreenshot(video: HTMLVideoElement, roomId: string, liveId: string, quickSave = false) {
  if (!video || video.seeking || video.readyState < HTMLMediaElement.HAVE_CURRENT_DATA
      || !video.videoWidth || !video.videoHeight) {
    throw new Error("当前没有可截取的视频画面，请等画面加载后重试");
  }

  // Freeze only the decoded frame, at its own resolution, before a save dialog
  // can advance playback. The floating danmaku and controls are separate DOM.
  const canvas = document.createElement("canvas");
  canvas.width = video.videoWidth;
  canvas.height = video.videoHeight;
  const ctx = canvas.getContext("2d");
  if (!ctx) throw new Error("无法读取视频画面");
  ctx.drawImage(video, 0, 0);
  const source = `${roomId}_${liveId}`.replace(/[^\p{L}\p{N}_-]/gu, "_").slice(0, 120);
  const time = formatTimecode(video.currentTime, 3).replaceAll(":", "-");
  const name = `录播截图_${source}_${time}.png`;
  const encode = () => new Promise<Blob>((resolve, reject) =>
    canvas.toBlob(blob => blob ? resolve(blob) : reject(new Error("无法生成 PNG 图片")), "image/png"));

  if (quickSave) {
    const png = await encode();
    const image = await new Promise<string>((resolve, reject) => {
      const reader = new FileReader();
      reader.onload = () => resolve(reader.result as string);
      reader.onerror = () => reject(reader.error);
      reader.readAsDataURL(png);
    });
    await invoke("save_recording_screenshot", { name, image });
    return;
  }

  // Ask before awaiting PNG encoding: the browser picker needs the original click.
  const browser = window as ScreenshotWindow;
  let path: string | null = null;
  let handle: FileSystemFileHandle | undefined;
  if (TAURI_ENV) {
    path = await save({
      title: "保存录播截图", defaultPath: name,
      filters: [{ name: "PNG 图片", extensions: ["png"] }],
    });
    if (!path) return;
  } else if (browser.showSaveFilePicker) {
    try {
      handle = await browser.showSaveFilePicker({
        id: "recording-screenshots", suggestedName: name,
        types: [{ description: "PNG 图片", accept: { "image/png": [".png"] } }],
      });
    } catch (error) {
      if (error instanceof DOMException && error.name === "AbortError") return;
      throw error;
    }
  }

  const png = await encode();
  if (path) {
    await writeFile(path, new Uint8Array(await png.arrayBuffer()));
  } else if (handle) {
    await png.stream().pipeTo(await handle.createWritable());
  } else {
    const url = URL.createObjectURL(png);
    const link = document.createElement("a");
    link.href = url;
    link.download = name;
    link.click();
    // Give the browser time to start reading the download.
    setTimeout(() => URL.revokeObjectURL(url), 10_000);
  }
}
