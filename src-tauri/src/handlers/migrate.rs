//! Copy output assets before publishing a directory change. A filename in the
//! output root alone is never evidence that BSR owns a video.

use std::collections::{BTreeSet, HashSet};
use std::fs;
use std::io::{self, ErrorKind, Read};
use std::path::{Path, PathBuf};

use super::{screenshot, sticker};
use crate::database::Database;

#[derive(Default)]
struct OutputManifest {
    // Relative keys, including absent sidecars: a new clip must not inherit
    // another file's subtitles, thumbnail, danmaku or waveform.
    files: BTreeSet<PathBuf>,
    sidecars: HashSet<PathBuf>,
}

impl OutputManifest {
    fn add(&mut self, key: &str) -> io::Result<()> {
        if !key.is_empty() {
            recording_storage::validate_key(key)?;
            self.files.insert(PathBuf::from(key));
        }
        Ok(())
    }

    fn video(&mut self, file: &str, cover: &str) -> io::Result<()> {
        self.add(cover)?;
        if !file.is_empty() {
            self.add(file)?;
            self.sidecars
                .extend(crate::material::migration_sidecar_paths(Path::new(file)));
        }
        Ok(())
    }

    async fn load(db: &Database, upload_covers: &[String]) -> Result<Self, String> {
        let mut manifest = Self::default();
        for video in db.get_all_videos().await? {
            manifest
                .video(&video.file, &video.cover)
                .map_err(|e| e.to_string())?;
        }
        for project in db.get_projects().await? {
            manifest.add(&project.cover).map_err(|e| e.to_string())?;
        }
        for audio in db.get_audio_files().await? {
            manifest.add(&audio.file).map_err(|e| e.to_string())?;
            if !audio.file.is_empty() {
                manifest
                    .files
                    .insert(crate::material::peaks_path(Path::new(&audio.file)));
            }
        }
        for cover in upload_covers {
            manifest.add(cover).map_err(|e| e.to_string())?;
        }
        Ok(manifest)
    }

    fn collect_files(&mut self, root: &Path) -> io::Result<Vec<PathBuf>> {
        // Preserve legacy uppercase extensions, but only for the exact stems
        // and compound suffixes derived from database materials.
        if !self.sidecars.is_empty() && root.try_exists()? {
            for entry in fs::read_dir(root)? {
                let name = PathBuf::from(entry?.file_name());
                if let Some(ext) = name.extension() {
                    let key = name.with_extension(ext.to_ascii_lowercase());
                    if name == key || !self.sidecars.contains(&key) {
                        continue;
                    }
                    // Don't plan the recorded thumbnail twice on a
                    // case-insensitive volume. On Linux both may exist.
                    let conventional = root.join(&key);
                    let actual = root.join(&name);
                    if is_regular_file(&conventional)?
                        && is_regular_file(&actual)?
                        && conventional.canonicalize()? == actual.canonicalize()?
                    {
                        if self.files.contains(&name) {
                            self.sidecars.remove(&key);
                        }
                    } else {
                        self.files.insert(name);
                    }
                }
            }
        }
        self.files.extend(self.sidecars.drain());
        self.files.extend(gallery_files(
            root,
            sticker::STICKER_DIR,
            sticker::is_sticker_name,
        )?);
        gallery_files(root, screenshot::SCREENSHOTS, screenshot::gallery_name)
    }
}

fn gallery_files(root: &Path, dir: &str, valid: fn(&str) -> bool) -> io::Result<Vec<PathBuf>> {
    let path = root.join(dir);
    match path.symlink_metadata() {
        Ok(meta) if meta.is_dir() => (),
        Ok(_) => return Ok(Vec::new()),
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    }
    let mut files = Vec::new();
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        if entry.file_name().to_str().is_some_and(valid) && entry.file_type()?.is_file() {
            files.push(Path::new(dir).join(entry.file_name()));
        }
    }
    files.sort();
    Ok(files)
}

/// The configured root may itself be an alias. Below it, never follow links
/// when reading, creating directories, or cleaning up a file.
pub(crate) fn check_directory(root: &Path, relative: &Path) -> io::Result<()> {
    let mut path = root.to_owned();
    for part in relative {
        path.push(part);
        match path.symlink_metadata() {
            Ok(meta) if meta.is_dir() => (),
            Ok(_) => return Err(material_conflict(&path)),
            Err(e) if e.kind() == ErrorKind::NotFound => break,
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

fn material_conflict(target: &Path) -> io::Error {
    io::Error::new(
        ErrorKind::AlreadyExists,
        format!("素材路径冲突：{}", target.display()),
    )
}

fn is_regular_file(path: &Path) -> io::Result<bool> {
    match path.symlink_metadata() {
        Ok(meta) if meta.is_file() => Ok(true),
        Ok(_) => Err(material_conflict(path)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

/// An earlier attempt may have published the complete file and stopped before
/// saving the config. Size alone is not enough to distinguish a collision.
fn identical(source: &Path, target: &Path) -> io::Result<bool> {
    let mut a = fs::File::open(source)?;
    let mut b = fs::File::open(target)?;
    if a.metadata()?.len() != b.metadata()?.len() {
        return Ok(false);
    }
    let mut left = vec![0; 64 * 1024];
    let mut right = vec![0; left.len()];
    loop {
        let n = a.read(&mut left)?;
        if n == 0 {
            return Ok(b.read(&mut right)? == 0);
        }
        b.read_exact(&mut right[..n])?;
        if left[..n] != right[..n] {
            return Ok(false);
        }
    }
}

pub(crate) fn remove_if_identical(remove: &Path, keep: &Path) -> io::Result<()> {
    if !is_regular_file(remove)? || !is_regular_file(keep)? || !identical(remove, keep)? {
        return Err(io::Error::other("迁移文件已更改"));
    }
    fs::remove_file(remove)
}

struct StagedFile {
    source: PathBuf,
    target: PathBuf,
    created: bool,
}

pub(super) struct PendingMigration {
    source: PathBuf,
    target: PathBuf,
    copies: Vec<StagedFile>,
}

impl PendingMigration {
    fn stage(&mut self, source: PathBuf, target: PathBuf, reuse: bool) -> io::Result<()> {
        if !reuse {
            let parent = target.parent().expect("planned target parent");
            fs::create_dir_all(parent)?;
            let temporary = tempfile::NamedTempFile::new_in(parent)?;
            fs::copy(&source, temporary.path())?;
            temporary.as_file().sync_all()?;
            temporary
                .persist_noclobber(&target)
                .map_err(|error| error.error)?;
        }
        self.copies.push(StagedFile {
            source,
            target,
            created: !reuse,
        });
        Ok(())
    }

    pub(super) fn preserve_copies(&mut self) {
        self.copies.clear();
    }

    // On failure, clean up only copies this attempt actually created. On
    // success, remove originals only if the published bytes are still intact.
    fn cleanup(&mut self, published: bool) {
        for copy in self.copies.drain(..) {
            if !published && !copy.created {
                continue;
            }
            let (remove, keep) = if published {
                (&copy.source, &copy.target)
            } else {
                (&copy.target, &copy.source)
            };
            let result = (|| {
                for (root, file) in [(&self.source, &copy.source), (&self.target, &copy.target)] {
                    let relative = file.strip_prefix(root).expect("planned path");
                    check_directory(root, relative.parent().expect("planned parent"))?;
                }
                remove_if_identical(remove, keep)
            })();
            if let Err(error) = result {
                log::warn!("保留迁移文件 {}: {error}", remove.display());
            }
        }
    }

    pub(super) fn finish(mut self, published: bool) -> usize {
        let count = self.copies.len();
        self.cleanup(published);
        count
    }
}

impl Drop for PendingMigration {
    fn drop(&mut self) {
        self.cleanup(false);
    }
}

fn run_plan(
    mut manifest: OutputManifest,
    source: &Path,
    target: &Path,
) -> io::Result<PendingMigration> {
    let mut pending = PendingMigration {
        source: source.to_owned(),
        target: target.to_owned(),
        copies: Vec::new(),
    };
    let screenshots = manifest.collect_files(source)?;
    // Preflight the full namespace before copying potentially large files.
    let mut files = Vec::new();
    for key in manifest.files {
        let parent = key.parent().expect("validated relative file");
        check_directory(source, parent)?;
        check_directory(target, parent)?;
        let from = source.join(&key);
        let to = target.join(&key);
        let exists = is_regular_file(&from)?;
        let reuse = is_regular_file(&to)?;
        if reuse && (!exists || !identical(&from, &to)?) {
            return Err(material_conflict(&to));
        }
        if exists {
            files.push((from, to, reuse));
        }
    }
    for (from, to, reuse) in files {
        pending.stage(from, to, reuse)?;
    }

    if !screenshots.is_empty() {
        let gallery = screenshot::ensure_gallery(target)?;
        let mut claimed = HashSet::new();
        for key in screenshots {
            let from = source.join(&key);
            let name = key
                .file_name()
                .unwrap()
                .to_str()
                .expect("validated gallery name");
            for to in screenshot::image_paths(&gallery, name) {
                if claimed.contains(&to) {
                    continue;
                }
                let reuse = match is_regular_file(&to) {
                    Ok(true) if !identical(&from, &to)? => continue,
                    Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                    result => result?,
                };
                claimed.insert(to.clone());
                pending.stage(from, to, reuse)?;
                break;
            }
        }
    }
    Ok(pending)
}

pub(super) async fn prepare_output(
    db: &Database,
    upload_covers: &[String],
    source: &Path,
    target: &Path,
) -> Result<PendingMigration, String> {
    let manifest = OutputManifest::load(db, upload_covers).await?;
    let source = source.to_owned();
    let target = target.to_owned();
    tokio::task::spawn_blocking(move || run_plan(manifest, &source, &target))
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn write(root: &Path, key: &str, bytes: &[u8]) -> PathBuf {
        let path = root.join(key);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, bytes).unwrap();
        path
    }

    fn manifest() -> OutputManifest {
        let mut manifest = OutputManifest::default();
        manifest.video("直播.01.mkv", "thumbnail.png").unwrap();
        manifest
    }

    #[test]
    fn only_managed_files_and_their_exact_sidecars_move() {
        let src = tempdir().unwrap();
        let dst = tempdir().unwrap();
        let owned = [
            "直播.01.mkv",
            "直播.01.JPG",
            "直播.01.opus",
            "直播.01.ass",
            "直播.01.srt",
            "直播.01.danmu.json",
            "直播.01.peaks.json",
            "thumbnail.png",
            "cover_stickers/123-aa.png",
            "screenshots/改名.PNG",
        ];
        let unrelated = [
            "vacation.mp4",
            "vacation.jpg",
            "vacation.srt",
            "直播.01.tmp.mp4",
            "直播.01.json",
            "直播.danmu.json",
            "直播.02.peaks.json",
            "cover_stickers/notes.png",
            "screenshots/.hidden.png",
            "screenshots/subdir.png/nested.png",
            "screenshots/readme.txt",
            "other/frame.png",
        ];
        for key in owned.iter().chain(&unrelated) {
            write(src.path(), key, key.as_bytes());
        }
        let pending = run_plan(manifest(), src.path(), dst.path()).unwrap();
        for key in owned {
            assert_eq!(fs::read(src.path().join(key)).unwrap(), key.as_bytes());
            assert_eq!(fs::read(dst.path().join(key)).unwrap(), key.as_bytes());
        }
        assert_eq!(pending.finish(true), owned.len());
        for key in owned {
            assert!(!src.path().join(key).exists());
        }
        for key in unrelated {
            assert!(src.path().join(key).is_file());
            assert!(!dst.path().join(key).exists());
        }
    }

    #[test]
    fn rejects_different_bytes_and_orphan_sidecars_before_copying() {
        for key in [
            "直播.01.mkv",
            "直播.01.danmu.json",
            "直播.01.peaks.json",
            "cover_stickers/123-aa.png",
            "projects/7/cover.jpg",
        ] {
            let src = tempdir().unwrap();
            let dst = tempdir().unwrap();
            let mut plan = manifest();
            plan.add("projects/7/cover.jpg").unwrap();
            // No source waveform: the material must not inherit a stale cache.
            for name in [
                "直播.01.mkv",
                "直播.01.danmu.json",
                "cover_stickers/123-aa.png",
                "projects/7/cover.jpg",
            ] {
                write(src.path(), name, b"mine");
            }
            let existing = write(dst.path(), key, b"keep");
            let error = run_plan(plan, src.path(), dst.path()).err().unwrap();
            assert_eq!(error.kind(), ErrorKind::AlreadyExists);
            assert_eq!(fs::read(existing).unwrap(), b"keep");
            assert_eq!(fs::read_dir(dst.path()).unwrap().count(), 1);
            assert_eq!(fs::read(src.path().join("直播.01.mkv")).unwrap(), b"mine");
        }
    }

    #[test]
    fn blocked_gallery_rolls_back_only_new_copies_and_retry_reuses_complete_files() {
        let src = tempdir().unwrap();
        let dst = tempdir().unwrap();
        let clip = write(src.path(), "直播.01.mkv", b"video");
        let sidecar = write(src.path(), "直播.01.srt", b"subtitles");
        let image = write(src.path(), "screenshots/frame.png", b"frame");
        // A process stopped between publishing the video and its sidecar.
        let reused = write(dst.path(), "直播.01.mkv", b"video");
        let blocked = write(dst.path(), "screenshots", b"keep");
        assert!(run_plan(manifest(), src.path(), dst.path()).is_err());
        assert!(clip.is_file() && sidecar.is_file() && image.is_file());
        assert!(reused.is_file() && blocked.is_file());
        assert!(!dst.path().join("直播.01.srt").exists());

        fs::remove_file(blocked).unwrap();
        let existing = write(dst.path(), "screenshots/frame.png", b"another");
        let mut pending = run_plan(manifest(), src.path(), dst.path()).unwrap();
        // Simulate interruption immediately before config publication.
        pending.preserve_copies();
        drop(pending);
        let pending = run_plan(manifest(), src.path(), dst.path()).unwrap();
        assert!(clip.is_file() && sidecar.is_file() && image.is_file());
        assert_eq!(pending.finish(true), 3);
        assert!(!clip.exists() && !sidecar.exists() && !image.exists());
        assert_eq!(fs::read(existing).unwrap(), b"another");
        assert_eq!(
            fs::read(dst.path().join("screenshots/frame_2.png")).unwrap(),
            b"frame"
        );
        assert!(!dst.path().join("screenshots/frame_3.png").exists());
    }

    #[test]
    fn cleanup_preserves_changed_files_on_either_side() {
        let src = tempdir().unwrap();
        let dst = tempdir().unwrap();
        let clip = write(src.path(), "直播.01.mkv", b"video");
        let pending = run_plan(manifest(), src.path(), dst.path()).unwrap();
        let changed = write(dst.path(), "直播.01.mkv", b"other");
        drop(pending);
        assert_eq!(fs::read(&changed).unwrap(), b"other");
        fs::remove_file(changed).unwrap();
        let pending = run_plan(manifest(), src.path(), dst.path()).unwrap();
        fs::write(&clip, b"newer").unwrap();
        pending.finish(true);
        assert_eq!(fs::read(clip).unwrap(), b"newer");
    }

    #[test]
    fn manifest_rejects_unsafe_keys() {
        for path in [
            "../personal.mp4",
            "/personal.mp4",
            "audio/../../track.wav",
            "C:\\x",
        ] {
            assert!(manifest().add(path).is_err());
        }
    }

    #[cfg(unix)]
    #[test]
    fn never_follow_linked_assets_directories_or_gallery_entries() {
        use std::os::unix::fs::symlink;
        let src = tempdir().unwrap();
        let dst = tempdir().unwrap();
        let other = tempdir().unwrap();
        let private = write(other.path(), "track.wav", b"private");
        let mut plan = manifest();
        plan.add("audio/track.wav").unwrap();
        symlink(other.path(), src.path().join("audio")).unwrap();
        assert!(run_plan(plan, src.path(), dst.path()).is_err());
        symlink(&private, dst.path().join("直播.01.mkv")).unwrap();
        assert!(run_plan(manifest(), src.path(), dst.path()).is_err());
        fs::remove_file(dst.path().join("直播.01.mkv")).unwrap();
        let image = write(src.path(), "screenshots/frame.png", b"image");
        symlink(&private, src.path().join("screenshots/link.png")).unwrap();
        symlink(other.path(), dst.path().join("screenshots")).unwrap();
        assert!(run_plan(manifest(), src.path(), dst.path()).is_err());
        assert!(image.exists() && !other.path().join("frame.png").exists());
        fs::remove_file(dst.path().join("screenshots")).unwrap();
        run_plan(manifest(), src.path(), dst.path())
            .unwrap()
            .finish(true);
        assert!(!dst.path().join("screenshots/link.png").exists());
        assert_eq!(fs::read(private).unwrap(), b"private");
    }

    #[cfg(feature = "headless")]
    #[tokio::test]
    async fn switching_output_waits_for_material_publication() {
        let root = tempdir().unwrap();
        let state = crate::state::test_state(root.path()).await;
        let name = "录播截图_17_0-00.000.png";
        screenshot::save_recording_screenshot(
            state.clone(),
            name.into(),
            "data:image/png;base64,iVBORw0KGgo=".into(),
        )
        .await
        .unwrap();
        let operation = crate::material::output_operation().await;
        write(root.path(), "output/live.mp4", b"video");
        let next = root.path().join("next");
        let switch = crate::handlers::config::set_output_path(
            state.clone(),
            next.to_string_lossy().into_owned(),
        );
        tokio::pin!(switch);
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(30), &mut switch)
                .await
                .is_err()
        );
        write(
            root.path(),
            "output/live.danmu.json",
            br#"[{"ts":123,"type":"danmu","content":"hello"}]"#,
        );
        state
            .db
            .add_video(
                &serde_json::from_value(serde_json::json!({
                    "id": 0, "room_id": "17", "cover": "", "file": "live.mp4", "note": "",
                    "length": 1, "size": 5, "status": 0, "bvid": "", "title": "", "desc": "",
                    "tags": "", "area": 0, "created_at": "", "platform": "bilibili"
                }))
                .unwrap(),
            )
            .await
            .unwrap();
        drop(operation);
        switch.await.unwrap();
        let danmus = crate::material::load_danmus(&next.join("live.mp4")).await;
        assert_eq!(danmus[0].content, "hello");
        assert_eq!(
            screenshot::list_recording_screenshots(state).await.unwrap(),
            [name]
        );
        assert!(!root.path().join("output/screenshots").join(name).exists());
    }
}
