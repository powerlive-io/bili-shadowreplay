use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use sha2::{Digest, Sha256};

/// The overlay picture's file in the render's directory, a name of our own.
pub(super) fn overlay_image_name(index: usize) -> String {
    format!("overlay{index}.png")
}

pub(super) fn segment_video_name(key: &str) -> String {
    format!("{key}.mp4")
}

pub(super) fn segment_sound_name(key: &str) -> String {
    format!("{key}.wav")
}

/// A hex digest of `bytes`, long enough to tell any two apart.
pub(super) fn digest(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .take(16)
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// A file as it is now: its path, length and when it last changed.
pub(super) async fn file_identity(path: &Path) -> String {
    let changed = |metadata: &std::fs::Metadata| {
        metadata
            .modified()
            .ok()
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |since| since.as_secs())
    };
    match tokio::fs::metadata(path).await {
        Ok(metadata) => format!(
            "{} {} {}",
            path.display(),
            metadata.len(),
            changed(&metadata)
        ),
        Err(_) => path.display().to_string(),
    }
}

fn is_digest(text: &str) -> bool {
    text.len() == 32 && text.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// The key a segment's video or sound file is named by, `None` for any other
/// name.
fn segment_key(name: &std::ffi::OsStr) -> Option<&str> {
    name.to_str()
        .and_then(|name| {
            name.strip_suffix(".mp4")
                .or_else(|| name.strip_suffix(".wav"))
        })
        .filter(|key| is_digest(key))
}

/// Whether `name` is a segment's video or sound file, named by its key.
pub(super) fn is_segment_file(name: &std::ffi::OsStr) -> bool {
    segment_key(name).is_some()
}

/// Whether `name` is a decoded danmaku image, named by its URL.
fn is_image_file(name: &std::ffi::OsStr) -> bool {
    name.to_str()
        .and_then(|name| name.strip_prefix("image-")?.strip_suffix(".png"))
        .is_some_and(is_digest)
}

/// Shared by native workers and renderers until their input resources close.
/// Cleanup must not run merely because an awaiting render was cancelled.
pub(super) struct RenderWorkspace {
    pub(super) directory: PathBuf,
    pub(super) _temporary: Option<tempfile::TempDir>,
    pub(super) _resources: Vec<ffmpeg_utils::MediaResourceLease>,
}

impl Drop for RenderWorkspace {
    fn drop(&mut self) {
        let Ok(entries) = std::fs::read_dir(&self.directory) else {
            return;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            if !is_segment_file(&name) && !is_image_file(&name) {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
}

/// How much of the cache a cleanup keeps; `segments` are kept either way.
#[derive(Clone, Copy)]
pub(super) enum CacheKeep<'a> {
    /// Before rendering: only this render's segments stay, so the cache never
    /// needs room for other renders' segments and its own at once. Images and
    /// modification times are left alone.
    BeforeRender,
    /// After a render joined: the danmaku images the render used stay too, and
    /// everything kept is marked used.
    AfterRender(&'a HashSet<&'a std::ffi::OsStr>),
}

/// Bring `directory` in line with `segments` and `keep`: remove the cache
/// files it leaves out, and mark the ones it keeps as used when they are.
///
/// Files that are neither segments nor danmaku images are not the cache
/// cleanup's: the render workspace removes them when it is dropped.
pub(super) async fn clean_cache(directory: &Path, segments: &HashSet<&str>, keep: CacheKeep<'_>) {
    let Ok(mut entries) = tokio::fs::read_dir(directory).await else {
        return;
    };
    while let Ok(Some(entry)) = entries.next_entry().await {
        let name = entry.file_name();
        let (kept, mark) = match segment_key(&name) {
            Some(key) => (
                segments.contains(key),
                !matches!(keep, CacheKeep::BeforeRender),
            ),
            None => match keep {
                CacheKeep::AfterRender(images) if is_image_file(&name) => {
                    (images.contains(name.as_os_str()), true)
                }
                _ => continue,
            },
        };
        if !kept {
            let _ = tokio::fs::remove_file(entry.path()).await;
        } else if mark {
            // Used now, though maybe rendered long ago: the cache limit goes
            // by when segments were last used.
            mark_used(&entry.path());
        }
    }
}

/// Set the time `path` last changed to now.
pub(super) fn mark_used(path: &Path) {
    let marked = std::fs::File::options()
        .write(true)
        .open(path)
        .and_then(|file| file.set_modified(std::time::SystemTime::now()));
    if let Err(error) = marked {
        log::warn!("Cannot mark segment {} used: {error}", path.display());
    }
}

/// Remove the segment caches in `root` other than `current`, the least
/// recently used first, until all of them take at most `limit` bytes.
pub async fn limit_segment_caches(root: &Path, current: &Path, limit: u64) {
    let Ok(mut projects) = tokio::fs::read_dir(root).await else {
        return;
    };
    let mut caches = Vec::new();
    let mut total = 0;
    while let Ok(Some(project)) = projects.next_entry().await {
        let Ok(mut files) = tokio::fs::read_dir(project.path()).await else {
            continue;
        };
        let (mut size, mut latest) = (0, UNIX_EPOCH);
        while let Ok(Some(file)) = files.next_entry().await {
            if let Ok(metadata) = file.metadata().await {
                size += metadata.len();
                latest = latest.max(metadata.modified().unwrap_or(UNIX_EPOCH));
            }
        }
        total += size;
        if project.path() != current {
            caches.push((latest, size, project.path()));
        }
    }
    caches.sort();
    for (_, size, path) in caches {
        if total <= limit {
            break;
        }
        if tokio::fs::remove_dir_all(&path).await.is_ok() {
            total -= size;
        }
    }
}
