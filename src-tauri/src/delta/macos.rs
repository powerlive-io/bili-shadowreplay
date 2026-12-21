use anyhow::{ensure, Context, Result};
use std::{
    ffi::CString,
    io,
    os::unix::{ffi::OsStrExt, fs::PermissionsExt},
    path::Path,
    process::Command,
};

pub(super) fn bundle(exe: &Path) -> Result<&Path> {
    ensure!(
        exe.ends_with("Contents/MacOS/bili-shadowreplay"),
        "not a bundled app"
    );
    let root = exe.ancestors().nth(3).context("missing app bundle")?;
    ensure!(root.extension().is_some_and(|e| e == "app"), "not an app");
    Ok(root)
}

pub(super) fn install(root: &Path, new: &Path) -> Result<()> {
    // Neither the content digest nor a valid code signature guarantees +x.
    for name in ["bili-shadowreplay", "hpatchz"] {
        let file = new.join("Contents/MacOS").join(name);
        ensure!(
            file.metadata()?.permissions().mode() & 0o100 != 0,
            "restored {name} is not executable"
        );
    }
    let info = Command::new("/usr/bin/codesign")
        .arg("-dv")
        .arg(root)
        .output()?;
    ensure!(info.status.success(), "could not read installed signature");
    let details = String::from_utf8(info.stderr)?;
    let team = details
        .lines()
        .find_map(|line| line.strip_prefix("TeamIdentifier="))
        .context("missing team identifier")?;
    ensure!(
        team.len() == 10 && team.bytes().all(|b| b.is_ascii_alphanumeric()),
        "invalid team"
    );
    let requirement = format!(
        r#"-R=anchor apple generic and certificate leaf[field.1.2.840.113635.100.6.1.13] exists and certificate leaf[subject.OU] = "{team}" and identifier "cn.vjoi.bilishadowreplay" and ! (entitlement["com.apple.security.cs.disable-library-validation"] exists)"#
    );
    let status = Command::new("/usr/bin/codesign")
        .args(["--verify", "--strict", "--deep", &requirement])
        .arg(new)
        .status()?;
    ensure!(status.success(), "invalid application signature");
    swap(root, new)
}

// The staging directory lives beside the current bundle. A failed swap leaves
// the live path untouched; after success TempDir owns the old bundle instead.
fn swap(root: &Path, new: &Path) -> Result<()> {
    let root = CString::new(root.as_os_str().as_bytes())?;
    let new = CString::new(new.as_os_str().as_bytes())?;
    // SAFETY: both NUL-terminated paths live for the duration of renamex_np.
    if unsafe { libc::renamex_np(root.as_ptr(), new.as_ptr(), libc::RENAME_SWAP) } != 0 {
        return Err(io::Error::last_os_error().into());
    }
    Ok(())
}

#[test]
fn swap_is_all_or_nothing() -> Result<()> {
    use std::fs;
    let dir = tempfile::tempdir()?;
    let live = dir.path().join("live.app");
    let staged = dir.path().join("new.app");
    fs::create_dir_all(live.join("old"))?;
    assert!(swap(&live, &staged).is_err());
    assert!(live.join("old").exists());
    fs::create_dir_all(staged.join("new"))?;
    swap(&live, &staged)?;
    assert!(live.join("new").exists());
    assert!(staged.join("old").exists());
    Ok(())
}
