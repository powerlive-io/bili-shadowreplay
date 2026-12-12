//! Selective migration of BSR-owned files when the cache or output directory
//! changes.
//!
//! Users may point the cache / output setting at a directory that already holds
//! their own files, so migration must not move everything it finds. These
//! helpers build a list of entries BSR itself created and leave the rest alone.

#[cfg(test)]
use recorder::platforms::PlatformType;
use std::collections::HashSet;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

use super::screenshot;

/// What a migration walk found in the source directory.
#[derive(Debug, Default)]
pub struct MigrationPlan {
    /// Entries BSR owns. Each is migrated as a unit (a file, or a whole folder).
    pub entries: Vec<PathBuf>,
    /// Gallery images merge individually, never as a whole directory.
    screenshots: Vec<PathBuf>,
    /// Entries left behind because they are not BSR's.
    pub skipped: Vec<PathBuf>,
}

/// Outcome of migrating a single entry.
#[derive(Debug, PartialEq, Eq)]
pub enum MigrateOutcome {
    /// Same filesystem: renamed in place, no bytes copied.
    Renamed,
    /// Across filesystems: copied then removed from the source.
    Copied,
    /// Destination already had this name; source left untouched.
    SkippedExists,
}

/// Plan a cache directory migration.
///
/// The cache layout is `<cache>/<platform>/<room_id>/<live_id>/...`, so only
/// top-level directories named after a known platform belong to BSR.
#[cfg(test)]
pub fn plan_cache_migration(src_root: &Path, dst_root: &Path) -> MigrationPlan {
    let platforms: HashSet<&str> = PlatformType::ALL.iter().map(|p| p.as_str()).collect();
    let mut plan = MigrationPlan::default();

    let Ok(entries) = std::fs::read_dir(src_root) else {
        return plan;
    };

    for entry in entries.flatten() {
        let path = entry.path();
        if path == dst_root {
            continue;
        }

        let is_platform_dir = path.is_dir()
            && path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| platforms.contains(name));

        if is_platform_dir {
            plan.entries.push(path);
        } else {
            plan.skipped.push(path);
        }
    }

    plan
}

/// Only clips claim sidecars. The screenshot gallery is independent of clips
/// and is the only subdirectory scanned here.
pub fn plan_output_migration(src_root: &Path, dst_root: &Path) -> io::Result<MigrationPlan> {
    let mut plan = MigrationPlan::default();
    let entries = match std::fs::read_dir(src_root) {
        Ok(entries) => entries,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(plan),
        Err(e) => return Err(e),
    };
    // An alias for the same root must not rename every screenshot as a collision.
    if dst_root.is_dir() && src_root.canonicalize()? == dst_root.canonicalize()? {
        return Ok(plan);
    }

    let mut sidecars = HashSet::new();
    let mut candidates = Vec::new();
    for entry in entries {
        let entry = entry?;
        let path = entry.path();
        if path == dst_root {
            continue;
        }
        let kind = entry.file_type()?;
        if kind.is_dir() && entry.file_name() == screenshot::SCREENSHOTS {
            for image in std::fs::read_dir(path)? {
                let image = image?;
                if image
                    .file_name()
                    .to_str()
                    .is_some_and(screenshot::gallery_name)
                    && image.file_type()?.is_file()
                {
                    plan.screenshots.push(image.path());
                } else {
                    plan.skipped.push(image.path());
                }
            }
        } else if !kind.is_file() {
            plan.skipped.push(path);
        } else if has_extension(&path, "mp4") {
            sidecars.extend(crate::material::migration_sidecar_paths(&path));
            plan.entries.push(path);
        } else {
            candidates.push(path);
        }
    }

    // Compare complete names (including compound suffixes like .danmu.json)
    // while preserving case-insensitive extension matching for legacy files.
    for path in candidates {
        if path
            .extension()
            .is_some_and(|ext| sidecars.contains(&path.with_extension(ext.to_ascii_lowercase())))
        {
            plan.entries.push(path);
        } else {
            plan.skipped.push(path);
        }
    }

    Ok(plan)
}

/// Case-insensitive extension check, so `.MP4` counts too.
fn has_extension(path: &Path, expected: &str) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case(expected))
}

// A dangling symlink also occupies the name.
fn occupied(target: &Path) -> io::Result<bool> {
    match std::fs::symlink_metadata(target) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

fn material_conflict(target: &Path) -> io::Error {
    io::Error::new(
        ErrorKind::AlreadyExists,
        format!("目标目录已有同名素材或伴随文件：{}", target.display()),
    )
}

/// Move one entry to an exact path, including when restoring a renamed image.
///
/// Tries `rename` first so a same-filesystem directory change costs nothing,
/// and falls back to copy + delete when the two paths live on different
/// filesystems. An existing destination is never overwritten.
fn migrate_entry(entry: &Path, target: &Path) -> io::Result<MigrateOutcome> {
    if occupied(target)? {
        return Ok(MigrateOutcome::SkippedExists);
    }

    let dst_root = target.parent().expect("planned target parent");
    std::fs::create_dir_all(dst_root)?;

    if std::fs::rename(entry, target).is_ok() {
        return Ok(MigrateOutcome::Renamed);
    }

    // rename fails across filesystems (EXDEV); fall back to a real copy.
    if entry.is_dir() {
        crate::handlers::utils::copy_dir_all(entry, target)?;
        std::fs::remove_dir_all(entry)?;
    } else {
        // A failed cross-device copy must not leave a partial destination that
        // a later retry would mistake for an already migrated clip.
        let temporary = tempfile::NamedTempFile::new_in(dst_root)?;
        std::fs::copy(entry, temporary.path())?;
        temporary.as_file().sync_all()?;
        temporary
            .persist_noclobber(target)
            .map_err(|error| error.error)?;
        std::fs::remove_file(entry)?;
    }

    Ok(MigrateOutcome::Copied)
}

/// Keep moves provisional until the caller has published the new output path.
/// Rollback never moves entries that were skipped because a target existed.
pub struct PendingMigration {
    moved: Vec<(PathBuf, PathBuf)>,
}

impl PendingMigration {
    fn apply(&mut self, plan: &MigrationPlan, dst_root: &Path) -> io::Result<()> {
        // Material references use filenames. Even an orphaned destination
        // sidecar would be picked up by the incoming clip, so check the full
        // set before moving anything, not only the files present at source.
        for clip in plan.entries.iter().filter(|p| has_extension(p, "mp4")) {
            let target = dst_root.join(clip.file_name().expect("planned clip name"));
            for path in crate::material::migration_sidecar_paths(&target).chain([target]) {
                if occupied(&path)? {
                    return Err(material_conflict(&path));
                }
            }
        }

        for entry in &plan.entries {
            let target = dst_root.join(entry.file_name().expect("planned file name"));
            if migrate_entry(entry, &target)? == MigrateOutcome::SkippedExists {
                return Err(material_conflict(&target));
            }
            self.moved.push((entry.clone(), target));
        }

        if !plan.screenshots.is_empty() {
            let gallery = screenshot::ensure_gallery(dst_root)?;
            for image in &plan.screenshots {
                let name = image
                    .file_name()
                    .and_then(|n| n.to_str())
                    .expect("validated gallery name");
                for target in screenshot::image_paths(&gallery, name) {
                    if migrate_entry(image, &target)? != MigrateOutcome::SkippedExists {
                        self.moved.push((image.clone(), target));
                        break;
                    }
                }
            }
        }
        Ok(())
    }

    pub fn commit(mut self) -> usize {
        let count = self.moved.len();
        self.moved.clear();
        count
    }

    pub fn rollback(mut self) -> std::io::Result<()> {
        self.restore()
    }

    fn restore(&mut self) -> std::io::Result<()> {
        let mut errors = Vec::new();
        for (original, current) in std::mem::take(&mut self.moved).into_iter().rev() {
            let result = migrate_entry(&current, &original);
            match result {
                Ok(MigrateOutcome::Renamed | MigrateOutcome::Copied) => {}
                Ok(MigrateOutcome::SkippedExists) => errors.push(format!(
                    "{} already exists; preserved {}",
                    original.display(),
                    current.display()
                )),
                Err(error) => errors.push(format!(
                    "{} -> {}: {error}",
                    current.display(),
                    original.display()
                )),
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(std::io::Error::other(format!(
                "Output migration rollback failed: {}",
                errors.join("; ")
            )))
        }
    }
}

impl Drop for PendingMigration {
    fn drop(&mut self) {
        if let Err(error) = self.restore() {
            log::error!("{error}");
        }
    }
}

/// Move every planned entry provisionally; explicitly commit only after path
/// publication succeeds. Failure restores earlier moves instead of stranding
/// filename-based material references under an unpublished output root.
pub fn run_plan(plan: &MigrationPlan, dst_root: &Path) -> std::io::Result<PendingMigration> {
    if !plan.skipped.is_empty() {
        log::info!(
            "Leaving {} non-BSR entries in place: {:?}",
            plan.skipped.len(),
            plan.skipped
                .iter()
                .take(10)
                .map(|p| p.display().to_string())
                .collect::<Vec<_>>()
        );
    }

    let mut pending = PendingMigration { moved: Vec::new() };
    if let Err(e) = pending.apply(plan, dst_root) {
        if let Err(rollback) = pending.rollback() {
            return Err(io::Error::other(format!("{e}; {rollback}")));
        }
        return Err(e);
    }

    Ok(pending)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Isolated scratch directory, removed on drop.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "bsr_migrate_{tag}_{}",
                uuid::Uuid::new_v4().simple()
            ));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn dir(&self, rel: &str) -> PathBuf {
            let path = self.0.join(rel);
            std::fs::create_dir_all(&path).unwrap();
            path
        }

        fn file(&self, rel: &str) -> PathBuf {
            let path = self.0.join(rel);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            std::fs::write(&path, b"x").unwrap();
            path
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn names(paths: &[PathBuf]) -> Vec<String> {
        let mut names = paths
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().to_string())
            .collect::<Vec<_>>();
        names.sort();
        names
    }

    #[test]
    fn cache_plan_picks_platform_dirs_only() {
        let src = TempDir::new("cache_src");
        let dst = TempDir::new("cache_dst");

        src.file("bilibili/1713546334/live_001/playlist.m3u8");
        src.file("douyin/123/live_002/danmu.txt");
        src.dir("我的电影收藏");
        src.file("家庭录像.mp4");
        src.file("notes.txt");

        let plan = plan_cache_migration(&src.0, &dst.0);

        assert_eq!(names(&plan.entries), vec!["bilibili", "douyin"]);
        assert_eq!(
            names(&plan.skipped),
            vec!["notes.txt", "家庭录像.mp4", "我的电影收藏"]
        );
    }

    #[test]
    fn cache_plan_skips_destination_nested_in_source() {
        let src = TempDir::new("cache_nested");
        src.file("bilibili/1/live/playlist.m3u8");
        let dst = src.dir("bilibili_new");

        let plan = plan_cache_migration(&src.0, &dst);

        assert_eq!(names(&plan.entries), vec!["bilibili"]);
        assert!(plan.skipped.is_empty());
    }

    #[test]
    fn output_plan_takes_clips_and_their_sidecars() {
        let src = TempDir::new("out_src");
        let dst = TempDir::new("out_dst");

        src.file("[1713546334][note][live_001][title][2026-08-14].mp4");
        src.file("[1713546334][note][live_001][title][2026-08-14].jpg");
        src.file("[1713546334][note][live_001][title][2026-08-14].srt");
        src.file("[1713546334][note][live_001][title][2026-08-14].opus");
        src.file("旅行vlog.mp4");
        src.file("旅行vlog.jpg");

        let plan = plan_output_migration(&src.0, &dst.0).unwrap();

        assert_eq!(
            names(&plan.entries),
            vec![
                "[1713546334][note][live_001][title][2026-08-14].jpg",
                "[1713546334][note][live_001][title][2026-08-14].mp4",
                "[1713546334][note][live_001][title][2026-08-14].opus",
                "[1713546334][note][live_001][title][2026-08-14].srt",
                "旅行vlog.jpg",
                "旅行vlog.mp4",
            ]
        );
        assert!(plan.skipped.is_empty());
    }

    #[test]
    fn output_moves_compound_sidecars_only_for_their_exact_clip() {
        let src = TempDir::new("compound_src");
        let dst = TempDir::new("compound_dst");
        let video = src.file("直播.01.MP4");
        for path in crate::material::sidecar_paths(&video) {
            std::fs::write(path, b"sidecar").unwrap();
        }
        src.file("直播.01.JPG");
        let unrelated = [
            src.file("直播.01.json"),
            src.file("直播.danmu.json"),
            src.file("直播.02.peaks.json"),
        ];

        let plan = plan_output_migration(&src.0, &dst.0).unwrap();
        run_plan(&plan, &dst.0).unwrap().commit();
        assert!(dst.0.join("直播.01.MP4").is_file());
        assert!(dst.0.join("直播.01.JPG").is_file());
        for name in ["直播.01.danmu.json", "直播.01.peaks.json"] {
            assert_eq!(std::fs::read(dst.0.join(name)).unwrap(), b"sidecar");
            assert!(!src.0.join(name).exists());
        }
        assert!(unrelated.iter().all(|file| file.is_file()));
    }

    #[cfg(feature = "headless")]
    #[tokio::test]
    async fn switching_output_keeps_danmaku_and_quick_saves_readable() {
        let root = TempDir::new("switch");
        let state = crate::state::test_state(&root.0).await;
        let name = "录播截图_17_0-00.000.png";
        screenshot::save_recording_screenshot(
            state.clone(),
            name.into(),
            "data:image/png;base64,iVBORw0KGgo=".into(),
        )
        .await
        .unwrap();

        // A switch requested after video creation but before the sidecar
        // write must wait for both files before scanning the directory.
        let operation = crate::material::output_operation().await;
        root.file("output/live.mp4");
        let next = root.0.join("next");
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
        std::fs::write(
            root.0.join("output/live.danmu.json"),
            r#"[{"ts":123,"type":"danmu","content":"hello"}]"#,
        )
        .unwrap();
        drop(operation);
        switch.await.unwrap();
        let danmus = crate::material::load_danmus(&next.join("live.mp4")).await;
        assert_eq!(danmus[0].content, "hello");
        assert_eq!(
            screenshot::list_recording_screenshots(state).await.unwrap(),
            [name]
        );
        assert!(!root.0.join("output/screenshots").join(name).exists());
    }

    #[test]
    fn gallery_merges_visible_png_files_and_rolls_back_to_original_names() {
        let src = TempDir::new("gallery_src");
        let dst = TempDir::new("gallery_dst");
        let image = src.file("screenshots/frame.01.png");
        let renamed = src.file("screenshots/改名.PNG");
        let unrelated = [
            src.file("screenshots/.hidden.png"),
            src.file("screenshots/notes.txt"),
            src.file("screenshots/subdir.png/nested.png"),
            src.file("other/frame.png"),
            src.file("frame.png"),
        ];
        let existing = dst.file("screenshots/frame.01.png");
        std::fs::write(&existing, b"keep").unwrap();
        let second = dst.file("screenshots/frame.01_2.png");
        let third = dst.0.join("screenshots/frame.01_3.png");
        let plan = plan_output_migration(&src.0, &dst.0).unwrap();
        let pending = run_plan(&plan, &dst.0).unwrap();
        assert!(!image.exists() && !renamed.exists());
        assert_eq!(std::fs::read(&third).unwrap(), b"x");
        assert!(dst.0.join("screenshots/改名.PNG").is_file());
        pending.rollback().unwrap();
        assert!(image.is_file() && renamed.is_file());
        assert!(!third.exists() && !dst.0.join("screenshots/改名.PNG").exists());

        assert_eq!(run_plan(&plan, &dst.0).unwrap().commit(), 2);
        assert_eq!(std::fs::read(existing).unwrap(), b"keep");
        assert!(second.is_file() && third.is_file());
        assert!(unrelated.iter().all(|file| file.is_file()));
    }

    #[test]
    fn unusable_gallery_rolls_back_clips_and_sidecars() {
        let src = TempDir::new("blocked_src");
        let dst = TempDir::new("blocked_dst");
        let clip = src.file("clip.mp4");
        let danmu = src.file("clip.danmu.json");
        let image = src.file("screenshots/frame.png");
        let blocked = dst.file("screenshots");

        let plan = plan_output_migration(&src.0, &dst.0).unwrap();
        assert!(run_plan(&plan, &dst.0).is_err());
        assert!(clip.is_file() && danmu.is_file() && image.is_file());
        assert!(blocked.is_file());
        assert!(!dst.0.join("clip.mp4").exists());
        assert!(!dst.0.join("clip.danmu.json").exists());
    }

    #[cfg(unix)]
    #[test]
    fn gallery_does_not_follow_links() {
        use std::os::unix::fs::symlink;
        let src = TempDir::new("links_src");
        let dst = TempDir::new("links_dst");
        let outside = src.file("outside/private.png");
        let image = src.file("screenshots/frame.png");
        symlink(&outside, src.0.join("screenshots/link.png")).unwrap();
        symlink(outside.parent().unwrap(), dst.0.join("screenshots")).unwrap();
        let plan = plan_output_migration(&src.0, &dst.0).unwrap();
        assert_eq!(plan.screenshots, std::slice::from_ref(&image));
        assert!(run_plan(&plan, &dst.0).is_err());
        assert!(image.is_file() && outside.is_file());
        assert!(!src.0.join("outside/frame.png").exists());
        assert!(plan_output_migration(&dst.0, &src.0)
            .unwrap()
            .screenshots
            .is_empty());
    }

    #[test]
    fn output_plan_leaves_scratch_orphans_and_dirs() {
        let src = TempDir::new("out_misc");
        let dst = TempDir::new("out_misc_dst");

        src.file("clip.mp4");
        src.file("filelist_aa08ca7df6f1319d.txt");
        src.file("孤立字幕.srt");
        src.file("readme.txt");
        src.dir("素材");

        let plan = plan_output_migration(&src.0, &dst.0).unwrap();

        assert_eq!(names(&plan.entries), vec!["clip.mp4"]);
        assert_eq!(
            names(&plan.skipped),
            vec![
                "filelist_aa08ca7df6f1319d.txt",
                "readme.txt",
                "孤立字幕.srt",
                "素材",
            ]
        );
    }

    #[test]
    fn output_plan_keeps_temp_clip_as_its_own_entry() {
        let src = TempDir::new("out_tmp");
        let dst = TempDir::new("out_tmp_dst");

        src.file("clip.mp4");
        src.file("clip.tmp.mp4");
        src.file("clip.0.mp4");
        src.file("clip.ass");

        let plan = plan_output_migration(&src.0, &dst.0).unwrap();

        assert_eq!(
            names(&plan.entries),
            vec!["clip.0.mp4", "clip.ass", "clip.mp4", "clip.tmp.mp4"]
        );
        assert!(plan.skipped.is_empty());
    }

    #[test]
    fn material_collisions_never_pair_a_clip_with_unrelated_sidecars() {
        for conflict in ["clip.mp4", "clip.danmu.json", "clip.peaks.json"] {
            let src = TempDir::new("collision_src");
            let dst = TempDir::new("collision_dst");
            let clip = src.file("clip.mp4");
            let danmu = src.file("clip.danmu.json");
            // No source waveform: the new clip must not inherit a stale cache.
            let target = dst.file(conflict);
            std::fs::write(&target, b"unrelated").unwrap();
            let plan = plan_output_migration(&src.0, &dst.0).unwrap();
            let error = run_plan(&plan, &dst.0).err().expect("expected conflict");
            assert_eq!(error.kind(), ErrorKind::AlreadyExists);
            assert!(clip.is_file() && danmu.is_file());
            assert_eq!(std::fs::read(target).unwrap(), b"unrelated");
            assert_eq!(std::fs::read_dir(&dst.0).unwrap().count(), 1);
        }
    }

    #[test]
    fn uncommitted_output_moves_are_restored_without_touching_existing_targets() {
        let src = TempDir::new("rollback_src");
        let dst = TempDir::new("rollback_dst");
        src.file("clip.mp4");
        src.file("clip.srt");
        let target = dst.file("existing.mp4");
        std::fs::write(&target, b"unrelated target").unwrap();
        let plan = plan_output_migration(&src.0, &dst.0).unwrap();
        let pending = run_plan(&plan, &dst.0).unwrap();
        assert!(!src.0.join("clip.mp4").exists());
        pending.rollback().unwrap();
        assert!(src.0.join("clip.mp4").is_file());
        assert!(src.0.join("clip.srt").is_file());
        assert!(!src.0.join("existing.mp4").exists());
        assert!(!dst.0.join("clip.mp4").exists());
        assert_eq!(std::fs::read(target).unwrap(), b"unrelated target");
    }

    #[test]
    fn migrate_entry_moves_file_and_skips_existing() {
        let src = TempDir::new("move_src");
        let dst = TempDir::new("move_dst");

        let clip = src.file("clip.mp4");
        let outcome = migrate_entry(&clip, &dst.0.join("clip.mp4")).unwrap();

        assert_eq!(outcome, MigrateOutcome::Renamed);
        assert!(!clip.exists());
        assert!(dst.0.join("clip.mp4").exists());

        // A second clip with the same name must not clobber the destination.
        let again = src.file("clip.mp4");
        std::fs::write(&again, b"different").unwrap();
        let outcome = migrate_entry(&again, &dst.0.join("clip.mp4")).unwrap();

        assert_eq!(outcome, MigrateOutcome::SkippedExists);
        assert!(again.exists(), "source must survive a skipped migration");
        assert_eq!(std::fs::read(dst.0.join("clip.mp4")).unwrap(), b"x");
    }

    #[test]
    fn run_plan_moves_platform_dir_contents() {
        let src = TempDir::new("run_src");
        let dst = TempDir::new("run_dst");

        src.file("bilibili/1713546334/live_001/playlist.m3u8");
        src.file("我的视频.mp4");

        let plan = plan_cache_migration(&src.0, &dst.0);
        let moved = run_plan(&plan, &dst.0).unwrap().commit();

        assert_eq!(moved, 1);
        assert!(dst
            .0
            .join("bilibili/1713546334/live_001/playlist.m3u8")
            .exists());
        assert!(!src.0.join("bilibili").exists());
        assert!(
            src.0.join("我的视频.mp4").exists(),
            "user files must stay in the old directory"
        );
    }
}
