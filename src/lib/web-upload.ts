import { ENDPOINT } from "./web-endpoint";

type Progress = (percent: number, fraction: number) => void;

// The caller owns the request so a dialog can abort it and ignore stale results.
async function postUpload(
  xhr: XMLHttpRequest,
  endpoint: "upload_file" | "upload_and_import_files",
  form: FormData,
  progress: Progress,
) {
  xhr.upload.addEventListener("progress", (event) => {
    if (!event.lengthComputable || event.total === 0) return;
    const fraction = event.loaded / event.total;
    progress(Math.round(fraction * 100), fraction);
  });
  await new Promise<void>((resolve, reject) => {
    xhr.onload = () => resolve();
    xhr.onerror = () => reject(new Error("网络错误"));
    xhr.ontimeout = () => reject(new Error("上传超时"));
    xhr.onabort = () => reject(new Error("上传已取消"));
    xhr.open("POST", `${ENDPOINT}/api/${endpoint}`);
    xhr.responseType = "json";
    xhr.send(form);
  });

  if (xhr.status === 413) {
    throw new Error("上传内容过大，请检查服务器或反向代理的上传大小限制");
  }
  const response = xhr.response;
  if (xhr.status !== 200 || response?.code !== 0) {
    const fallback = xhr.status === 200 ? "服务器响应无效" : `HTTP ${xhr.status}`;
    throw new Error(response?.message || fallback);
  }
  return response.data;
}

/** Stage one file for a later import or submission. */
export async function uploadFile(
  xhr: XMLHttpRequest,
  file: File,
  progress: Progress,
  roomId?: string,
): Promise<string> {
  const form = new FormData();
  if (roomId !== undefined) form.append("roomId", roomId);
  form.append("file", file);
  const data = await postUpload(xhr, "upload_file", form, progress);
  const path = data?.filePath;
  if (typeof path !== "string" || !path) throw new Error("服务器未返回文件路径");
  return path;
}

/** The batch endpoint starts the import itself and returns no staged path. */
export async function uploadAndImportFiles(
  xhr: XMLHttpRequest,
  files: File[],
  roomId: string,
  progress: Progress,
): Promise<void> {
  const form = new FormData();
  form.append("room_id", roomId);
  for (const file of files) form.append("files", file);
  await postUpload(xhr, "upload_and_import_files", form, progress);
}
