use std::env;
use std::io::{Read, Write};
use std::os::windows::process::CommandExt;
use std::path::{Component, Path, PathBuf, Prefix};
use std::process::{self, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use anyhow::{ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use tempfile::TempDir;

const SCRIPT: &str = concat!(
    include_str!("../../../scripts/windows-delta-install.ps1"),
    "\nInvoke-DeltaInstall\n"
);
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn helper(root: &Path, current: &str) -> Result<Command> {
    ensure!(
        matches!(
            root.components().next(),
            Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_))
        ) && root.parent().is_some()
            && tauri_utils::platform::current_exe()?
                == root.join("bili-shadowreplay.exe").canonicalize()?,
        "unsupported Windows install path"
    );

    // Do not search the app directory or PATH for PowerShell. Only the fixed
    // script is code; neither paths nor version strings enter its command line.
    let system =
        PathBuf::from(env::var_os("SystemRoot").context("missing SystemRoot")?).join("System32");
    ensure!(system.is_absolute(), "invalid SystemRoot");
    let utf16: Vec<_> = SCRIPT.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let mut cmd = Command::new(system.join(r"WindowsPowerShell\v1.0\powershell.exe"));
    cmd.current_dir(system)
        .creation_flags(CREATE_NO_WINDOW)
        .args(["-NoLogo", "-NoProfile", "-NonInteractive"])
        .arg("-EncodedCommand")
        .arg(STANDARD.encode(utf16))
        .env("BSR_DELTA_ROOT", root)
        .env("BSR_DELTA_CURRENT", current)
        .env(
            "BSR_DELTA_PRODUCT",
            if cfg!(feature = "cuda") {
                "bili-shadowreplay-cuda"
            } else {
                "bili-shadowreplay-cpu"
            },
        )
        .env_remove("BSR_DELTA_NEW")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    Ok(cmd)
}

pub(super) fn check(root: &Path, current: &str) -> Result<()> {
    ensure!(
        helper(root, current)?.status()?.success(),
        "requires a non-elevated, current-user NSIS installation"
    );
    Ok(())
}

pub(super) fn install(root: &Path, staging: TempDir, new: &Path, version: &str) -> Result<()> {
    ensure!(
        staging.path().parent() == root.parent()
            && staging.path() != root
            && new.parent() == Some(staging.path())
            && new.file_name().is_some(),
        "invalid Windows staging layout"
    );
    let mut child = helper(root, env!("CARGO_PKG_VERSION"))?
        .env("BSR_DELTA_NEW", new)
        .env("BSR_DELTA_VERSION", version)
        .env("BSR_DELTA_PID", process::id().to_string())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;

    // Wait for a preflight acknowledgement, not just successful CreateProcess.
    // EOF without our commit byte must never apply a delta after a fallback.
    let mut output = child.stdout.take().context("missing helper output")?;
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new().spawn(move || {
        let mut ready = [0];
        let _ = tx.send(output.read_exact(&mut ready).is_ok() && ready == [1]);
    })?;
    if rx.recv_timeout(Duration::from_secs(30)) != Ok(true) {
        let _ = child.kill();
        let _ = child.wait();
        anyhow::bail!("Windows delta helper failed preflight");
    }
    child
        .stdin
        .take()
        .context("missing helper input")?
        .write_all(&[1])?;
    let _ = staging.keep(); // The helper now owns both cleanup and relaunch.
    Ok(())
}
