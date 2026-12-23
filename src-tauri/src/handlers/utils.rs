use std::path::{Path, PathBuf};

use base64::Engine;

use crate::state::State;
use crate::state_type;

#[cfg(feature = "gui")]
use {
    recorder::platforms::PlatformType, std::process::Command, tauri::Manager,
    tauri::State as TauriState, tauri_utils::config::WindowEffectsConfig, tokio::fs::OpenOptions,
    tokio::io::AsyncWriteExt,
};

/// Bring the main window to the front, from a preview window that asked it to
/// continue something there.
pub(crate) fn focus_main_window(_state: &State) {
    #[cfg(feature = "gui")]
    crate::tray::show_main_window(&_state.app_handle);
}

/// The bytes of the base64 data URL `data`.
pub(crate) fn decode_data_url(data: &str) -> Result<Vec<u8>, String> {
    let base64 = data
        .split("base64,")
        .nth(1)
        .ok_or_else(|| "Image is not a base64 data URL".to_string())?;
    base64::engine::general_purpose::STANDARD
        .decode(base64)
        .map_err(|e| format!("Failed to decode image: {e}"))
}

/// An omitted cover can use a fallback; an explicitly supplied image needs bytes.
pub(super) fn decode_cover(data: &str) -> Result<Vec<u8>, String> {
    let bytes = decode_data_url(data)?;
    if bytes.is_empty() {
        return Err("封面图片不能为空".into());
    }
    Ok(bytes)
}

/// The configured root may itself be a link. Below it, never follow links
/// through a shared projects/ or uploads/ tree to create or delete assets.
pub(super) fn output_subdir(
    output: &Path,
    relative: &Path,
    create: bool,
) -> std::io::Result<PathBuf> {
    if create {
        std::fs::create_dir_all(output)?;
    }
    let mut directory = output.to_path_buf();
    for component in relative.components() {
        let std::path::Component::Normal(name) = component else {
            return Err(std::io::Error::other("无效的素材子目录"));
        };
        directory.push(name);
        if create {
            match std::fs::create_dir(&directory) {
                Ok(()) => continue,
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => (),
                Err(e) => return Err(e),
            }
        }
        if !std::fs::symlink_metadata(&directory)?.is_dir() {
            return Err(std::io::Error::other("素材子目录不是普通目录"));
        }
    }
    Ok(directory)
}

pub(super) async fn remove_regular_file(path: &Path) {
    if tokio::fs::symlink_metadata(path)
        .await
        .is_ok_and(|metadata| metadata.is_file())
    {
        if let Err(e) = tokio::fs::remove_file(path).await {
            log::warn!("删除文件失败: {} - {e}", path.display());
        }
    }
}

pub(super) async fn write_new_asset(
    path: &Path,
    bytes: &[u8],
) -> Result<crate::ffmpeg::runner::TempArtifact, String> {
    use tokio::io::AsyncWriteExt;
    let mut file =
        tokio::fs::File::from_std(std::fs::File::create_new(path).map_err(|e| e.to_string())?);
    let guard = crate::ffmpeg::runner::TempArtifact::new(path);
    file.write_all(bytes).await.map_err(|e| e.to_string())?;
    file.flush().await.map_err(|e| e.to_string())?;
    Ok(guard)
}

/// Parse an LLM response into `T`, tolerating Markdown code fences and prose
/// around the JSON object.
pub(crate) fn parse_json_response<T: for<'de> serde::de::Deserialize<'de>>(
    raw: &str,
) -> Result<T, String> {
    let trimmed = raw
        .trim()
        .trim_start_matches("```json")
        .trim_start_matches("```");
    let trimmed = trimmed.trim_end_matches("```").trim();
    if let Ok(value) = serde_json::from_str(trimmed) {
        return Ok(value);
    }
    let start = trimmed
        .find('{')
        .ok_or_else(|| "LLM response does not contain JSON".to_string())?;
    let end = trimmed
        .rfind('}')
        .ok_or_else(|| "LLM response does not contain complete JSON".to_string())?;
    serde_json::from_str(&trimmed[start..=end]).map_err(|e| e.to_string())
}

#[allow(dead_code)]
pub fn copy_dir_all(
    src: impl AsRef<std::path::Path>,
    dst: impl AsRef<std::path::Path>,
) -> std::io::Result<()> {
    std::fs::create_dir_all(&dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let ty = entry.file_type()?;
        if ty.is_dir() {
            copy_dir_all(entry.path(), dst.as_ref().join(entry.file_name()))?;
        } else {
            std::fs::copy(entry.path(), dst.as_ref().join(entry.file_name()))?;
        }
    }
    Ok(())
}

#[cfg(feature = "gui")]
#[cfg_attr(feature = "gui", tauri::command)]
pub fn show_in_folder(path: String) {
    #[cfg(target_os = "windows")]
    {
        // The comma after select is not a typo
        if let Err(e) = Command::new("explorer").args(["/select,", &path]).spawn() {
            log::error!("Failed to open folder {path}: {e}");
        }
    }

    #[cfg(target_os = "linux")]
    {
        use std::fs::metadata;
        use std::path::PathBuf;
        if path.contains(",") {
            // see https://gitlab.freedesktop.org/dbus/dbus/-/issues/76
            let is_dir = metadata(&path).map(|m| m.is_dir()).unwrap_or(false);
            let new_path = if is_dir {
                path
            } else {
                let mut path2 = PathBuf::from(path);
                path2.pop();
                path2.to_string_lossy().into_owned()
            };
            if let Err(e) = Command::new("xdg-open").arg(&new_path).spawn() {
                log::error!("Failed to open folder {new_path}: {e}");
            }
        } else if let Err(e) = Command::new("dbus-send")
            .args([
                "--session",
                "--dest=org.freedesktop.FileManager1",
                "--type=method_call",
                "/org/freedesktop/FileManager1",
                "org.freedesktop.FileManager1.ShowItems",
                format!("array:string:\"file://{path}\"").as_str(),
                "string:\"\"",
            ])
            .spawn()
        {
            log::error!("Failed to reveal {path}: {e}");
        }
    }

    #[cfg(target_os = "macos")]
    {
        if let Err(e) = Command::new("open").args(["-R", &path]).spawn() {
            log::error!("Failed to reveal {path}: {e}");
        }
    }
}

#[derive(Debug, PartialEq, Eq, serde::Serialize)]
pub struct DiskInfo {
    pub(crate) disk: String,
    total: u64,
    pub free: u64,
}

impl DiskInfo {
    /// Keep one GiB free after all planned writes to this filesystem.
    pub(super) fn can_fit_write(&self, bytes: u64) -> bool {
        self.free.saturating_sub(bytes) >= 1024 * 1024 * 1024
    }
}

mod disk_info;
pub use disk_info::StoragePoolInfo;

#[cfg_attr(feature = "gui", tauri::command)]
pub async fn get_disk_info() -> Result<Vec<StoragePoolInfo>, ()> {
    disk_info::local_storage_pools().await
}

#[cfg_attr(feature = "gui", tauri::command)]
pub async fn console_log(_state: state_type!(), level: &str, message: &str) -> Result<(), ()> {
    match level {
        "error" => log::error!("[frontend] {message}"),
        "warn" => log::warn!("[frontend] {message}"),
        "info" => log::info!("[frontend] {message}"),
        _ => log::debug!("[frontend] {message}"),
    }
    Ok(())
}

/// Linux `df` needs an existing path even when the output directory is new.
async fn output_probe_path(directory: &Path) -> Result<PathBuf, String> {
    let mut target = directory.to_path_buf();
    if target.is_relative() {
        let cwd =
            std::env::current_dir().map_err(|e| format!("Failed to get current directory: {e}"))?;
        target = cwd.join(target);
    }
    while !tokio::fs::try_exists(&target).await.unwrap_or(false) {
        if !target.pop() {
            break;
        }
    }
    Ok(target)
}

/// A failed capacity probe does not block writing, but resolving a relative
/// output path still requires a working directory.
pub(super) async fn output_disk_info(directory: &Path) -> Result<Option<DiskInfo>, String> {
    let target = output_probe_path(directory).await?;
    Ok(get_disk_info_inner(target).await.ok())
}

async fn get_disk_info_inner(target: PathBuf) -> Result<DiskInfo, ()> {
    #[cfg(target_os = "linux")]
    {
        // get disk info from df command
        let output = tokio::process::Command::new("df")
            .arg(target)
            .output()
            .await
            .map_err(|e| log::error!("Failed to run df: {e}"))?;
        let output_str =
            String::from_utf8(output.stdout).map_err(|e| log::error!("Invalid df output: {e}"))?;
        // Filesystem     1K-blocks     Used Available Use% Mounted on
        // /dev/nvme0n1p2 959218776 43826092 866593352   5% /app/cache
        let lines = output_str.lines().collect::<Vec<&str>>();
        if lines.len() < 2 {
            log::error!("df command output is too short: {}", output_str);
            return Err(());
        }
        let parts = lines[1].split_whitespace().collect::<Vec<&str>>();
        if parts.len() < 4 {
            log::error!("Unexpected df output: {}", lines[1]);
            return Err(());
        }
        let disk = parts[0].to_string();
        let total = parts[1]
            .parse::<u64>()
            .map_err(|e| log::error!("Failed to parse total blocks: {e}"))?
            * 1024;
        let free = parts[3]
            .parse::<u64>()
            .map_err(|e| log::error!("Failed to parse free blocks: {e}"))?
            * 1024;

        Ok(DiskInfo { disk, total, free })
    }

    // Off the async runtime: these are blocking calls.
    #[cfg(target_os = "macos")]
    {
        tokio::task::spawn_blocking(move || file_system_info(&target))
            .await
            .map_err(|e| log::error!("Disk info task failed: {e}"))?
    }

    #[cfg(target_os = "windows")]
    {
        tokio::task::spawn_blocking(move || disk_info_of(&target))
            .await
            .map_err(|e| log::error!("Disk info task failed: {e}"))
    }
}

/// Query only the target filesystem: listing every volume can block on a
/// network share that does not answer.
#[cfg(target_os = "macos")]
fn file_system_info(target: &std::path::Path) -> Result<DiskInfo, ()> {
    use std::ffi::{CStr, CString};
    use std::os::unix::ffi::OsStrExt;

    let path = CString::new(target.as_os_str().as_bytes())
        .map_err(|e| log::error!("Invalid path for disk info: {e}"))?;
    let mut stats = std::mem::MaybeUninit::<libc::statfs>::uninit();
    // SAFETY: `path` is a valid C string, and `stats` is written in full when
    // the call succeeds.
    if unsafe { libc::statfs(path.as_ptr(), stats.as_mut_ptr()) } != 0 {
        log::error!(
            "Failed to read disk info of {}: {}",
            target.display(),
            std::io::Error::last_os_error()
        );
        return Err(());
    }
    // SAFETY: the call succeeded.
    let stats = unsafe { stats.assume_init() };
    let block = u64::from(stats.f_bsize);
    // SAFETY: the kernel writes the mount point as a NUL-terminated string.
    let mount_point = unsafe { CStr::from_ptr(stats.f_mntonname.as_ptr()) };
    Ok(DiskInfo {
        disk: mount_point.to_string_lossy().into_owned(),
        total: stats.f_blocks * block,
        free: stats.f_bavail * block,
    })
}

/// The disk with the longest mount point holding `target`.
#[cfg(target_os = "windows")]
fn disk_info_of(target: &std::path::Path) -> DiskInfo {
    let disks = sysinfo::Disks::new_with_refreshed_list();
    let mut disk_info = DiskInfo {
        disk: String::new(),
        total: 0,
        free: 0,
    };
    let mut longest_match = 0;
    for disk in disks.list() {
        let mount_point = disk.mount_point().to_string_lossy();
        if target.starts_with(&*mount_point) && mount_point.split('/').count() > longest_match {
            disk_info.disk = mount_point.to_string();
            disk_info.total = disk.total_space();
            disk_info.free = disk.available_space();
            longest_match = mount_point.split('/').count();
        }
    }
    disk_info
}

#[cfg(feature = "gui")]
#[tauri::command]
pub async fn export_to_file(
    _state: state_type!(),
    file_name: &str,
    content: &str,
) -> Result<(), String> {
    let mut file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(file_name)
        .await
        .map_err(|e| format!("Open file failed: {e}"))?;
    if let Err(e) = file.write_all(content.as_bytes()).await {
        return Err(format!("Write file failed: {e}"));
    }
    if let Err(e) = file.flush().await {
        return Err(format!("Flush file failed: {e}"));
    }
    Ok(())
}

#[cfg(feature = "gui")]
#[tauri::command]
pub async fn open_log_folder(state: state_type!()) -> Result<(), String> {
    #[cfg(feature = "gui")]
    {
        let log_dir = state
            .app_handle
            .path()
            .app_log_dir()
            .map_err(|e| format!("Failed to get log dir: {e}"))?;
        show_in_folder(log_dir.to_string_lossy().into_owned());
    }
    Ok(())
}

/// Open the configured material directory itself, rather than reveal it in its parent.
#[cfg(feature = "gui")]
#[tauri::command]
pub async fn open_material_folder(state: state_type!()) -> Result<(), String> {
    let output = state.config.read().await.output.clone();
    let path = std::path::absolute(output)
        .map_err(|e| format!("Failed to resolve material directory: {e}"))?;
    tokio::fs::create_dir_all(&path)
        .await
        .map_err(|e| format!("Failed to create material directory: {e}"))?;

    #[cfg(target_os = "windows")]
    let mut command = Command::new("explorer");
    #[cfg(target_os = "macos")]
    let mut command = Command::new("open");
    #[cfg(target_os = "linux")]
    let mut command = Command::new("xdg-open");

    command
        .arg(path)
        .spawn()
        .map_err(|e| format!("Failed to open material directory: {e}"))?;
    Ok(())
}

/// Preview windows draw their own title bar (`TitleBar.svelte`): on macOS it
/// sits under the native traffic lights, elsewhere it replaces the decorations.
/// Keep the traffic light position in sync with `tauri.macos.conf.json`.
#[cfg(feature = "gui")]
fn with_custom_titlebar<'a, R: tauri::Runtime, M: Manager<R>>(
    builder: tauri::WebviewWindowBuilder<'a, R, M>,
) -> tauri::WebviewWindowBuilder<'a, R, M> {
    #[cfg(target_os = "macos")]
    {
        builder
            .title_bar_style(tauri::TitleBarStyle::Overlay)
            .hidden_title(true)
            .traffic_light_position(tauri::LogicalPosition::new(16.0, 22.0))
    }
    #[cfg(not(target_os = "macos"))]
    {
        builder.decorations(false)
    }
}

/// Changes the calling window's title. On macOS, AppKit lays the title bar out
/// again on every title change, which moves the traffic lights back to their
/// default position. Marking the content view dirty in the same main-thread
/// turn makes wry re-apply the custom position when it redraws after that.
#[cfg(feature = "gui")]
#[tauri::command]
pub fn set_window_title(window: tauri::WebviewWindow, title: String) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        // Not `with_webview`: on macOS it hands out the WKWebView and NSWindow
        // with references that are never released, so a window whose title was
        // set kept its page running, and its media playing, after it closed.
        let target = window.clone();
        window
            .run_on_main_thread(move || {
                let Ok(ns_window) = target.ns_window() else {
                    return;
                };
                let ns_window = ns_window.cast::<objc2_app_kit::NSWindow>();
                if ns_window.is_null() {
                    return;
                }
                // SAFETY: an autoreleased pointer used on the main thread while
                // the window is still open.
                let ns_window = unsafe { &*ns_window };
                ns_window.setTitle(&objc2_foundation::NSString::from_str(&title));
                if let Some(view) = ns_window.contentView() {
                    unsafe { view.setNeedsDisplay(true) };
                }
            })
            .map_err(|e| e.to_string())
    }
    #[cfg(not(target_os = "macos"))]
    {
        window.set_title(&title).map_err(|e| e.to_string())
    }
}

#[cfg(feature = "gui")]
struct PreviewWindow {
    label: String,
    url: String,
    title: String,
    size: (f64, f64),
    min_size: Option<(f64, f64)>,
    html5_drag_drop: bool,
    error_name: &'static str,
}

#[cfg(feature = "gui")]
impl PreviewWindow {
    fn live(platform: PlatformType, room_id: &str, live_id: &str) -> Self {
        // Only the Tauri label strips @. The player needs the original room ID.
        Self {
            label: format!("Live:{}:{live_id}", room_id.trim_start_matches('@')),
            url: format!(
                "index_live.html?platform={}&room_id={room_id}&live_id={live_id}",
                platform.as_str()
            ),
            title: format!("Live[{room_id}] {live_id}"),
            size: (1200.0, 800.0),
            min_size: None,
            html5_drag_drop: false,
            error_name: "直播窗口",
        }
    }

    fn material(video_id: i64) -> Self {
        Self {
            label: format!("Clip:{video_id}"),
            url: format!("index_clip.html?material={video_id}"),
            title: format!("Material window:{video_id}"),
            size: (1000.0, 680.0),
            min_size: None,
            html5_drag_drop: false,
            error_name: "窗口",
        }
    }

    fn project(project_id: i64) -> Self {
        Self {
            label: format!("Project:{project_id}"),
            url: format!("index_clip.html?project={project_id}"),
            title: format!("Project window:{project_id}"),
            size: (1360.0, 860.0),
            // Material library, preview and side panel stay side by side.
            min_size: Some((1100.0, 680.0)),
            html5_drag_drop: true,
            error_name: "窗口",
        }
    }
}

#[cfg(feature = "gui")]
fn open_or_focus_window(state: &State, preview: PreviewWindow) -> Result<(), String> {
    // 窗口已存在时 build 会直接失败，这里改为聚焦到已有窗口，
    // 否则用户重复点击时没有任何反应。
    if let Some(window) = state.app_handle.get_webview_window(&preview.label) {
        log::info!("Window already exists, focusing: {}", preview.label);
        let _ = window.unminimize();
        let _ = window.show();
        return window
            .set_focus()
            .map_err(|e| format!("聚焦已有{}失败：{e}", preview.error_name));
    }

    let mut builder = tauri::WebviewWindowBuilder::new(
        &state.app_handle,
        preview.label,
        tauri::WebviewUrl::App(preview.url.into()),
    )
    .title(preview.title)
    .inner_size(preview.size.0, preview.size.1)
    .effects(WindowEffectsConfig {
        effects: vec![
            tauri_utils::WindowEffect::Tabbed,
            tauri_utils::WindowEffect::Mica,
        ],
        state: None,
        radius: None,
        color: None,
    });
    if let Some((width, height)) = preview.min_size {
        builder = builder.min_inner_size(width, height);
    }
    if preview.html5_drag_drop {
        // Windows' native file-drop handler otherwise intercepts material-bin
        // drags before the editor's HTML5 drop targets receive them.
        builder = builder.disable_drag_drop_handler();
    }

    if let Err(e) = with_custom_titlebar(builder).build() {
        log::error!("window build failed: {e}");
        return Err(format!("打开{}失败：{e}", preview.error_name));
    }
    Ok(())
}

#[cfg(feature = "gui")]
#[tauri::command]
pub async fn open_live(
    state: state_type!(),
    platform: String,
    room_id: String,
    live_id: String,
) -> Result<(), String> {
    log::info!("Open player window: {room_id} {live_id}");
    let preview = PreviewWindow::live(platform.parse()?, &room_id, &live_id);
    open_or_focus_window(&state, preview)
}

/// Preview a material.
#[cfg(feature = "gui")]
#[tauri::command]
pub async fn open_clip(state: state_type!(), video_id: i64) -> Result<(), String> {
    log::info!("Open material window: {video_id}");
    open_or_focus_window(&state, PreviewWindow::material(video_id))
}

/// Edit a project.
#[cfg(feature = "gui")]
#[tauri::command]
pub async fn open_project(state: state_type!(), project_id: i64) -> Result<(), String> {
    log::info!("Open project window: {project_id}");
    open_or_focus_window(&state, PreviewWindow::project(project_id))
}

#[cfg_attr(feature = "gui", tauri::command)]
pub async fn list_folder(_state: state_type!(), path: String) -> Result<Vec<String>, String> {
    let path = PathBuf::from(path);
    let entries = std::fs::read_dir(path).map_err(|e| format!("Read directory failed: {e}"))?;
    let mut files = Vec::new();
    for entry in entries.flatten() {
        files.push(entry.path().to_string_lossy().into_owned());
    }
    Ok(files)
}

/// 高级文件名清理函数，全面处理各种危险字符和控制字符
///
/// 适用于需要严格文件名清理的场景，支持中文字符
///
/// # 参数
/// - `name`: 需要清理的文件名
/// - `max_length`: 最大长度限制（默认100字符）
///
/// # 返回
/// 经过全面清理的安全文件名
#[cfg(feature = "headless")]
pub fn sanitize_filename_advanced(name: &str, max_length: Option<usize>) -> String {
    let max_len = max_length.unwrap_or(100);

    // 每个输入字符恰好映射为一个字符，且点号不变。先选取要保留的部分，
    // 仅在扩展名含点号不超过 10 个字符且能留出主文件名空间时保留它。
    let (stem, extension) = name
        .char_indices()
        .rev()
        .take(10)
        .find(|&(_, c)| c == '.')
        .map(|(dot, _)| name.split_at(dot))
        .filter(|(_, ext)| ext.chars().count() < max_len)
        .unwrap_or((name, ""));

    stem.chars()
        .take(max_len - extension.chars().count())
        .chain(extension.chars())
        .map(|c| match c {
            // 文件系统危险字符
            '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            // 控制字符和不可见字符
            c if c.is_control() => '_',
            // 保留安全的字符（白名单）
            c if c.is_alphanumeric()
                || c == ' '
                || c == '.'
                || c == '-'
                || c == '_'
                || c == '('
                || c == ')'
                || c == '['
                || c == ']'
                || c == '《'
                || c == '》'
                || c == '（'
                || c == '）' =>
            {
                c
            }
            // 其他字符替换为下划线
            _ => '_',
        })
        .collect()
}

#[cfg(test)]
mod tests {
    #[cfg(feature = "gui")]
    #[test]
    fn live_window_only_strips_at_signs_from_the_label() {
        use super::{PlatformType, PreviewWindow};

        let live = PreviewWindow::live(PlatformType::TikTok, "@creator", "42");
        assert_eq!(live.label, "Live:creator:42");
        assert_eq!(
            live.url,
            "index_live.html?platform=tiktok&room_id=@creator&live_id=42"
        );
        assert_eq!(live.title, "Live[@creator] 42");
        assert_eq!(live.size, (1200.0, 800.0));
        assert_eq!(live.min_size, None);
        assert!(!live.html5_drag_drop);
        assert_eq!(live.error_name, "直播窗口");
    }

    #[cfg(feature = "gui")]
    #[test]
    fn material_and_project_windows_keep_distinct_routes_and_drag_handling() {
        use super::PreviewWindow;

        let material = PreviewWindow::material(7);
        let project = PreviewWindow::project(7);
        assert_eq!(material.label, "Clip:7");
        assert_eq!(material.url, "index_clip.html?material=7");
        assert_eq!(material.size, (1000.0, 680.0));
        assert_eq!(material.min_size, None);
        assert!(!material.html5_drag_drop);
        assert_eq!(project.label, "Project:7");
        assert_eq!(project.url, "index_clip.html?project=7");
        assert_eq!(project.size, (1360.0, 860.0));
        assert_eq!(project.min_size, Some((1100.0, 680.0)));
        assert!(project.html5_drag_drop);
    }

    #[test]
    fn decode_data_url_reads_base64_payloads_only() {
        use super::decode_data_url;

        assert_eq!(
            decode_data_url("data:image/png;base64,aGVsbG8=").unwrap(),
            b"hello"
        );
        assert!(decode_data_url("data:image/png,hello").is_err());
        assert!(decode_data_url("data:image/png;base64,invalid!").is_err());
    }

    #[test]
    #[cfg(feature = "headless")]
    fn test_sanitize_filename_advanced() {
        use super::sanitize_filename_advanced;

        assert_eq!(
            sanitize_filename_advanced("test<>file.txt", None),
            "test__file.txt"
        );
        assert_eq!(sanitize_filename_advanced("文件名.txt", None), "文件名.txt");
        assert_eq!(
            sanitize_filename_advanced("《视频》（高清）.mp4", None),
            "《视频》（高清）.mp4"
        );
        assert_eq!(
            sanitize_filename_advanced("file\x00with\x01control.txt", None),
            "file_with_control.txt"
        );

        // 测试空白字符处理（函数不自动移除空白字符）
        assert_eq!(
            sanitize_filename_advanced("   .hidden_file.txt   ", None),
            "   .hidden_file.txt   "
        );
        assert_eq!(
            sanitize_filename_advanced("  normal_file.mp4  ", None),
            "  normal_file.mp4  "
        );

        // 测试特殊字符替换
        assert_eq!(
            sanitize_filename_advanced("file@#$%^&.txt", None),
            "file______.txt"
        );

        // 测试长度限制 - 无扩展名
        let long_name = "测试".repeat(60);
        let result = sanitize_filename_advanced(&long_name, Some(10));
        assert_eq!(result.chars().count(), 10);

        // 测试长度限制 - 有扩展名
        let long_name_with_ext = format!("{}.txt", "测试".repeat(60));
        let result = sanitize_filename_advanced(&long_name_with_ext, Some(10));
        assert!(result.ends_with(".txt"));
        assert_eq!(result.chars().count(), 10); // 6个测试字符 + .txt (4个字符)

        // 测试短文件名不被截断
        let short_name = "test.mp4";
        let result = sanitize_filename_advanced(short_name, Some(50));
        assert_eq!(result, "test.mp4");
    }

    #[test]
    #[cfg(feature = "headless")]
    fn upload_filename_preserves_only_short_extensions_that_leave_stem_space() {
        use super::sanitize_filename_advanced;

        for (name, limit, expected) in [
            ("片段.mp4", 0, ""),
            ("片段.mp4", 4, "片段.m"),
            ("片段.mp4", 5, "片.mp4"),
            ("片段.旧.新?", 4, "片.新_"),
            ("片段.123456789", 11, "片.123456789"),
            ("片段.1234567890", 11, "片段.12345678"),
        ] {
            assert_eq!(sanitize_filename_advanced(name, Some(limit)), expected);
        }
    }
}

#[cfg(test)]
mod disk_info_tests {
    use super::*;
    #[cfg(target_os = "macos")]
    use std::ffi::{CStr, CString};
    #[cfg(target_os = "macos")]
    use std::os::unix::ffi::OsStrExt;

    #[test]
    fn output_writes_must_leave_one_gib_free() {
        let gib = 1024 * 1024 * 1024;
        let mut info = DiskInfo {
            disk: "output".into(),
            total: 2 * gib,
            free: gib - 1,
        };
        assert!(!info.can_fit_write(0));
        info.free = gib;
        assert!(info.can_fit_write(0));
        assert!(!info.can_fit_write(1));
        info.free += 42;
        assert!(info.can_fit_write(42));
        assert!(!info.can_fit_write(43));
        assert!(!info.can_fit_write(u64::MAX));
    }

    #[tokio::test]
    async fn output_disk_probe_uses_the_nearest_existing_directory() {
        let directory = tempfile::tempdir().unwrap();
        let missing = directory.path().join("export").join("project");
        assert_eq!(output_probe_path(&missing).await.unwrap(), directory.path());
        assert_eq!(
            output_probe_path(Path::new(".")).await.unwrap(),
            std::env::current_dir().unwrap()
        );
        let parent = output_disk_info(directory.path()).await.unwrap().unwrap();
        let child = output_disk_info(&missing).await.unwrap().unwrap();
        assert_eq!(child.disk, parent.disk);
        assert!(!missing.exists());
    }

    #[tokio::test]
    async fn host_disk_info_requires_no_storage_configuration() {
        let disks = get_disk_info().await.unwrap();
        assert!(disks
            .windows(2)
            .all(|pair| pair[0].mount_points[0] < pair[1].mount_points[0]));
        assert!(disks.iter().all(|disk| !disk.id.is_empty()
            && !disk.name.is_empty()
            && !disk.mount_points.is_empty()
            && disk.total > 0
            && disk.free <= disk.total));
        // Also verifies the same array shape returned by desktop and HTTP.
        let value = serde_json::to_value(&disks).unwrap();
        assert!(value.is_array());
        println!("Local disk snapshot: {value}");
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn disk_info_reads_the_file_system_of_a_folder_to_be() {
        let directory = tempfile::tempdir().unwrap();
        let target = directory.path().join("to/be");
        assert!(!target.exists());

        // Read the existing parent directly to verify that the missing child
        // resolves to its file system, not another volume selected by prefix.
        let path = CString::new(directory.path().as_os_str().as_bytes()).unwrap();
        let mut stats = std::mem::MaybeUninit::<libc::statfs>::uninit();
        // SAFETY: `path` is a valid C string and `stats` is writable.
        assert_eq!(
            unsafe { libc::statfs(path.as_ptr(), stats.as_mut_ptr()) },
            0
        );
        // SAFETY: the successful call initialized `stats`, including the
        // NUL-terminated mount point.
        let stats = unsafe { stats.assume_init() };
        let mount_point = unsafe { CStr::from_ptr(stats.f_mntonname.as_ptr()) };

        let info = output_disk_info(&target).await.unwrap().unwrap();
        assert!(
            !target.exists(),
            "querying disk info must not create the path"
        );
        assert_eq!(info.disk, mount_point.to_string_lossy());
        assert_eq!(info.total, stats.f_blocks * u64::from(stats.f_bsize));
        // Free space can change between reads or be zero on a full volume.
        // sysinfo's macOS estimate also includes reclaimable capacity, so it
        // is not an oracle for statfs's immediately available blocks.
        assert!(info.total > 0 && info.free <= info.total);
    }
}
