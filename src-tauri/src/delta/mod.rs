//! Tauri remains the source of release metadata and the full-install fallback.
//! Only a verified chain may reach the platform-specific commit step.

#[cfg(any(windows, target_os = "macos", test))]
mod chain;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(any(windows, target_os = "macos"))]
mod stage;
#[cfg(windows)]
mod windows;

#[cfg(any(windows, target_os = "macos"))]
pub(crate) fn target() -> String {
    let arch = std::env::consts::ARCH;
    #[cfg(windows)]
    {
        let variant = if cfg!(feature = "cuda") {
            "cuda"
        } else {
            "cpu"
        };
        format!("windows-{arch}-{variant}")
    }
    #[cfg(target_os = "macos")]
    format!("darwin-{arch}")
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Outcome {
    Full,
    #[cfg(target_os = "macos")]
    Installed,
    #[cfg(windows)]
    Exiting,
}

#[cfg(not(any(windows, target_os = "macos")))]
#[tauri::command]
pub(crate) fn install_delta() -> Outcome {
    Outcome::Full
}

#[cfg(any(windows, target_os = "macos"))]
#[tauri::command]
pub(crate) async fn install_delta(
    webview: tauri::Webview,
    rid: tauri::ResourceId,
    progress: tauri::ipc::Channel<(u64, u64)>,
) -> Result<Outcome, String> {
    use tauri::Manager;
    use tauri_plugin_updater::Update;

    // Don't take a URL, release descriptor, public key or filesystem path from JS.
    if webview.label() != "main" {
        return Err("Only the main webview can install updates".into());
    }
    // Windows can spend time draining active recorders after handing off the
    // installer. Don't let a webview reload start a second one during shutdown.
    static COMMITTED: tokio::sync::Mutex<bool> = tokio::sync::Mutex::const_new(false);
    let mut committed = COMMITTED.try_lock().map_err(|_| "Update in progress")?;
    if *committed {
        return Err("Restart required".into());
    }
    let update = webview
        .resources_table()
        .get::<Update>(rid)
        .map_err(|e| e.to_string())?;
    let platform = target();
    let Some(records) = update.raw_json["platforms"][&platform]["deltas"].as_array() else {
        return Ok(Outcome::Full);
    };
    let key = webview.config().plugins.0["updater"]["pubkey"]
        .as_str()
        .unwrap_or_default();
    let plan = match chain::plan(
        records,
        key,
        &platform,
        &update.current_version,
        &update.version,
    ) {
        Ok(plan) => plan,
        Err(err) => {
            log::info!("Using full update: {err:#}");
            return Ok(Outcome::Full);
        }
    };
    let result = stage::install(plan, progress).await;
    if let Err(err) = result {
        log::warn!("Delta update aborted before installation, using full update: {err:#}");
        return Ok(Outcome::Full);
    }
    *committed = true;
    #[cfg(windows)]
    {
        // The helper owns the verified staging directory and will restart the app.
        webview.app_handle().exit(0);
        Ok(Outcome::Exiting)
    }
    #[cfg(target_os = "macos")]
    Ok(Outcome::Installed)
}
