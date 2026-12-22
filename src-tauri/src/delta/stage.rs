use super::chain::{Patch, Plan};
use anyhow::{ensure, Context, Result};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};
use tauri::ipc::Channel;
use walkdir::WalkDir;

// Match scripts/delta-update.mjs. Verify *all* files, including unchanged DLLs
// and the patch helper, before using the installation as a source of bytes.
fn tree_hash(root: &Path, installed: bool) -> Result<String> {
    let mut files = Vec::new();
    for item in WalkDir::new(root).follow_root_links(false) {
        let item = item?;
        if item.file_type().is_dir() {
            continue;
        }
        ensure!(
            item.file_type().is_file(),
            "unsupported link or special file"
        );
        let relative = item.path().strip_prefix(root)?;
        if cfg!(windows) && installed && relative == Path::new("uninstall.exe") {
            continue;
        }
        let name = relative
            .to_str()
            .context("non-UTF8 path")?
            .replace(std::path::MAIN_SEPARATOR, "/");
        ensure!(!name.contains(['\r', '\n']), "invalid name");
        files.push((name, item.into_path()));
    }
    files.sort_unstable();
    let mut tree = Sha256::new();
    for (name, file) in files {
        let mut hash = Sha256::new();
        io::copy(&mut File::open(file)?, &mut hash)?;
        writeln!(tree, "{:x}  {name}", hash.finalize())?;
    }
    Ok(format!("{:x}", tree.finalize()))
}

fn receive(
    mut source: impl Read,
    path: &Path,
    patch: &Patch,
    mut progress: impl FnMut(u64),
) -> Result<()> {
    let mut output = File::create_new(path)?;
    let mut hash = Sha256::new();
    let mut size = 0;
    let mut buffer = [0; 65536];
    loop {
        let count = source.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        size += count as u64;
        ensure!(size <= patch.size, "oversized patch");
        output.write_all(&buffer[..count])?;
        hash.update(&buffer[..count]);
        progress(size);
    }
    ensure!(
        size == patch.size && format!("{:x}", hash.finalize()) == patch.sha256,
        "patch size or digest mismatch"
    );
    Ok(())
}

// Keep only two adjacent versions on disk. All patches run through the
// installed, verified helper, never through an intermediate executable.
fn rebuild(
    plan: &Plan,
    root: &Path,
    helper: &Path,
    staging: &Path,
    mut download: impl FnMut(&Patch, &Path) -> Result<()>,
) -> Result<PathBuf> {
    let mut source = root.to_owned();
    let patch_file = staging.join("update.hdiff");
    for (i, patch) in plan.patches.iter().enumerate() {
        if i == 0 {
            ensure!(
                tree_hash(root, true)? == patch.base,
                "installation differs from release"
            );
        }
        let required = patch.unpacked_size.saturating_add(patch.size);
        ensure!(
            fs2::available_space(staging)? > required,
            "insufficient staging space"
        );
        download(patch, &patch_file)?;
        let next = staging.join(format!("step-{i}.app"));
        let mut command = Command::new(helper);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x08000000); // CREATE_NO_WINDOW
        }
        let output = command.arg(&source).arg(&patch_file).arg(&next).output()?;
        ensure!(output.status.success(), "hpatchz failed: {}", output.status);
        ensure!(
            tree_hash(&next, false)? == patch.result,
            "restored tree mismatch"
        );
        fs::remove_file(&patch_file)?;
        if i > 0 {
            fs::remove_dir_all(source)?;
        }
        source = next;
    }
    Ok(source)
}

pub(super) async fn install(plan: Plan, progress: Channel<(u64, u64)>) -> Result<()> {
    // Hashing the CUDA runtime and applying the patches are blocking operations.
    tokio::task::spawn_blocking(move || {
        #[cfg(target_os = "macos")]
        let executable = tauri_utils::platform::current_exe()?;
        // Tauri canonicalizes Windows paths to \\?\C:\..., which does not
        // match the DOS path registered by NSIS or accepted by PowerShell 5.
        #[cfg(windows)]
        let executable = std::env::current_exe()?;
        let bin = executable.parent().context("no executable directory")?;
        #[cfg(target_os = "macos")]
        let root = super::macos::bundle(&executable)?;
        #[cfg(windows)]
        let root = {
            super::windows::check(bin, &plan.patches[0].from)?;
            bin
        };
        let helper = bin.join(if cfg!(windows) { "hpatchz.exe" } else { "hpatchz" });
        ensure!(helper.is_file(), "patch helper missing");
        let mut builder = tempfile::Builder::new();
        builder.prefix(".bsr-update-");
        #[cfg(target_os = "macos")]
        {
            use std::os::unix::fs::PermissionsExt;
            builder.permissions(fs::Permissions::from_mode(0o700));
        }
        let staging = builder.tempdir_in(root.parent().context("no installation parent")?)?;
        let client = reqwest::blocking::Client::builder()
            .connect_timeout(Duration::from_secs(20))
            .timeout(Duration::from_secs(300))
            .https_only(true)
            .build()?;
        let mut done = 0;
        let _ = progress.send((0, plan.total));
        let new = rebuild(&plan, root, &helper, staging.path(), |patch, file| {
            let url = format!(
                "https://github.com/powerlive-io/bili-shadowreplay/releases/download/v{to}/{target}_{from}_to_{to}.hdiff",
                target = super::target(), from = patch.from, to = patch.to,
            );
            let response = client.get(url).send()?.error_for_status()?;
            receive(response, file, patch, |size| {
                let _ = progress.send((done + size, plan.total));
            })?;
            done += patch.size;
            Ok(())
        })?;
        #[cfg(target_os = "macos")]
        {
            super::macos::install(root, &new)
        }
        #[cfg(windows)]
        {
            super::windows::install(root, staging, &new, &plan.patches.last().unwrap().to)
        }
    }).await?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_matches_release_script() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir(root.join("foo")).unwrap();
        fs::write(root.join("foo/é"), "hello").unwrap();
        fs::write(root.join("b"), "world").unwrap();
        assert_eq!(
            tree_hash(root, false).unwrap(),
            "5f7812fb35c9e3b58e79044b83dbb27382eef9d15571382d538d1cb60d2595d0"
        );
    }

    #[test]
    fn rejects_corrupt_truncated_and_oversize_downloads() {
        let patch: Patch = serde_json::from_value(serde_json::json!({
            "target":"cpu", "from":"1.0.0", "to":"1.1.0", "size": 3,
            "base":"old", "result":"new", "unpackedSize": 50, "fullSize": 30,
            "sha256": format!("{:x}", Sha256::digest(b"abc")),
        }))
        .unwrap();
        let dir = tempfile::tempdir().unwrap();
        for data in ["abc", "ab", "abd", "abcd"] {
            let file = dir.path().join(data);
            assert_eq!(
                receive(data.as_bytes(), &file, &patch, |_| {}).is_ok(),
                data == "abc"
            );
        }
    }
}
