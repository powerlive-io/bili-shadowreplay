use std::{
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
};

use crate::{
    handlers::utils::decode_data_url, image_signature::has_png_signature, state::State, state_type,
};
#[cfg(feature = "gui")]
use tauri::State as TauriState;

pub(super) const SCREENSHOTS: &str = "screenshots";

pub(super) fn ensure_gallery(output: &Path) -> std::io::Result<PathBuf> {
    let dir = output.join(SCREENSHOTS);
    std::fs::create_dir_all(&dir)?;
    if !std::fs::symlink_metadata(&dir)?.is_dir() {
        return Err(std::io::Error::other("screenshots 不是普通目录"));
    }
    Ok(dir)
}

/// Quick saves and gallery merges keep both images when names collide.
pub(super) fn image_paths<'a>(dir: &'a Path, name: &'a str) -> impl Iterator<Item = PathBuf> + 'a {
    let (stem, ext) = name.rsplit_once('.').expect("validated PNG name");
    std::iter::once(dir.join(name)).chain((2..).map(move |n| dir.join(format!("{stem}_{n}.{ext}"))))
}

// Room ids and timecodes label the screenshot, but never select its directory.
fn store_png(output: &Path, name: &str, image: &str) -> Result<(), String> {
    let stem = name.strip_suffix(".png").ok_or("截图文件名无效")?;
    if !stem.starts_with("录播截图_")
        || name.len() > 240
        || !stem
            .chars()
            .all(|c| c.is_alphanumeric() || "._-".contains(c))
    {
        return Err("截图文件名无效".into());
    }
    if image.len() > 96 * 1024 * 1024 || !image.starts_with("data:image/png;base64,") {
        return Err("截图必须是 72 MiB 以内的 PNG 图片".into());
    }
    let bytes = decode_data_url(image)?;
    if !has_png_signature(&bytes) {
        return Err("截图不是 PNG 图片".into());
    }
    let dir = ensure_gallery(output).map_err(|e| e.to_string())?;
    let mut file = tempfile::NamedTempFile::new_in(&dir).map_err(|e| e.to_string())?;
    file.write_all(&bytes).map_err(|e| e.to_string())?;
    for path in image_paths(&dir, name) {
        match file.persist_noclobber(&path) {
            Ok(_) => return Ok(()),
            Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => {
                file = e.file;
            }
            Err(e) => return Err(e.error.to_string()),
        }
    }
    Err("截图文件名冲突".into())
}

#[cfg_attr(feature = "gui", tauri::command)]
pub async fn save_recording_screenshot(
    state: state_type!(),
    name: String,
    image: String,
) -> Result<(), String> {
    #[cfg(feature = "headless")]
    if state.readonly {
        return Err("只读模式下无法写入素材目录".into());
    }
    // Hold the directory-switch guard through the write, even if the caller
    // cancels while the blocking task is still saving the image.
    let operation = crate::material::output_operation().await;
    let output = state.config.read().await.output.clone();
    tokio::task::spawn_blocking(move || {
        let _operation = operation;
        store_png(Path::new(&output), &name, &image)
    })
    .await
    .map_err(|e| e.to_string())?
}

// A screenshot can be renamed in the material directory. Accept plain PNG
// filenames, not paths, and never follow links when listing or deleting.
pub(super) fn gallery_name(name: &str) -> bool {
    !name.starts_with('.')
        && !name.contains(['/', '\\', ':'])
        && !name.chars().any(char::is_control)
        && Path::new(name)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("png"))
}

async fn gallery_exists(dir: &Path) -> Result<bool, String> {
    match tokio::fs::symlink_metadata(dir).await {
        Ok(meta) if meta.is_dir() => Ok(true),
        Ok(_) => Err("screenshots 不是普通目录".into()),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.to_string()),
    }
}

async fn gallery_dir(state: &State) -> PathBuf {
    Path::new(&state.config.read().await.output).join(SCREENSHOTS)
}

async fn list_gallery(dir: &Path) -> Result<Vec<String>, String> {
    if !gallery_exists(dir).await? {
        return Ok(Vec::new());
    }
    let mut files = tokio::fs::read_dir(dir).await.map_err(|e| e.to_string())?;
    let mut images = Vec::new();
    while let Some(file) = files.next_entry().await.map_err(|e| e.to_string())? {
        let Ok(name) = file.file_name().into_string() else {
            continue;
        };
        if !gallery_name(&name) {
            continue;
        }
        match tokio::fs::symlink_metadata(file.path()).await {
            Ok(meta) if meta.is_file() => images.push((meta.modified().ok(), name)),
            Ok(_) => (),
            Err(e) if e.kind() == ErrorKind::NotFound => (),
            Err(e) => return Err(e.to_string()),
        }
    }
    images.sort_unstable_by(|a, b| b.cmp(a));
    Ok(images.into_iter().map(|(_, name)| name).collect())
}

async fn remove_image(dir: &Path, name: &str) -> Result<(), String> {
    if !gallery_name(name) {
        return Err("截图文件名无效".into());
    }
    if !gallery_exists(dir).await? {
        return Ok(());
    }
    let path = dir.join(name);
    match tokio::fs::symlink_metadata(&path).await {
        Ok(meta) if meta.is_file() => (),
        Ok(_) => return Err("截图不是普通文件".into()),
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.to_string()),
    }
    tokio::fs::remove_file(path).await.or_else(|e| {
        if e.kind() == ErrorKind::NotFound {
            Ok(())
        } else {
            Err(e.to_string())
        }
    })
}

#[cfg_attr(feature = "gui", tauri::command)]
pub async fn list_recording_screenshots(state: state_type!()) -> Result<Vec<String>, String> {
    list_gallery(&gallery_dir(&state).await).await
}

#[cfg_attr(feature = "gui", tauri::command)]
pub async fn delete_recording_screenshot(state: state_type!(), name: String) -> Result<(), String> {
    #[cfg(feature = "headless")]
    if state.readonly {
        return Err("只读模式下无法删除截图".into());
    }
    let _operation = crate::material::output_operation().await;
    remove_image(&gallery_dir(&state).await, &name).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn gallery_lists_and_deletes_only_png_files_in_its_directory() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join(SCREENSHOTS);
        assert!(list_gallery(&dir).await.unwrap().is_empty());
        std::fs::create_dir_all(dir.join("folder.png")).unwrap();
        std::fs::write(dir.join("测试.PNG"), b"test").unwrap();
        std::fs::write(dir.join("notes.txt"), b"keep").unwrap();
        let outside = root.path().join("outside.png");
        std::fs::write(&outside, b"outside").unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&outside, dir.join("link.png")).unwrap();
            assert!(remove_image(&dir, "link.png").await.is_err());
            let linked_dir = root.path().join("linked_dir");
            std::os::unix::fs::symlink(&dir, &linked_dir).unwrap();
            assert!(list_gallery(&linked_dir).await.is_err());
            assert!(remove_image(&linked_dir, "测试.PNG").await.is_err());
        }
        assert_eq!(list_gallery(&dir).await.unwrap(), ["测试.PNG"]);
        for invalid in [
            "../outside.png",
            "..\\outside.png",
            "notes.txt",
            "folder.png",
        ] {
            assert!(remove_image(&dir, invalid).await.is_err());
        }
        remove_image(&dir, "测试.PNG").await.unwrap();
        assert!(list_gallery(&dir).await.unwrap().is_empty());
        assert!(outside.exists() && dir.join("notes.txt").exists());
    }

    #[test]
    fn quick_save_uses_screenshots_without_overwriting_the_same_frame() {
        let output = tempfile::tempdir().unwrap();
        let image = "data:image/png;base64,iVBORw0KGgo=";
        let name = "录播截图_17_1-02.345.png";
        assert!(store_png(output.path(), "录播截图_../unsafe.png", image).is_err());
        assert!(store_png(output.path(), name, "data:image/png;base64,AAAA").is_err());
        store_png(output.path(), name, image).unwrap();
        store_png(output.path(), name, image).unwrap();
        for name in [name, "录播截图_17_1-02.345_2.png"] {
            assert_eq!(
                std::fs::read(output.path().join("screenshots").join(name)).unwrap(),
                b"\x89PNG\r\n\x1a\n"
            );
        }
    }
}
