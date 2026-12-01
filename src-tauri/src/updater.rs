use serde_json::Value;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use tauri::Emitter;
use toolbox_updater::{InstallOutcome, UpdaterConfig};

static CANCEL_FLAG: AtomicBool = AtomicBool::new(false);

pub const UPDATER_CONFIG: UpdaterConfig = UpdaterConfig {
    slug: "signal-route-analyzer",
    asset_prefix: "signal-route-analyzer",
    release_api: "https://64.81.112.231:9443/signal-route-analyzer/latest.json",
    release_root: "https://64.81.112.231:9443/signal-route-analyzer/releases",
    repo_releases_url: "https://64.81.112.231:9443/signal-route-analyzer/releases",
    windows_ext: "msi",
    linux_ext: "deb",
    macos_ext: "dmg",
};

fn check_cancelled() -> Result<(), String> {
    if CANCEL_FLAG.load(Ordering::Relaxed) {
        Err("已取消下载。".into())
    } else {
        Ok(())
    }
}

fn update_root() -> PathBuf {
    dirs::data_local_dir()
        .or_else(dirs::home_dir)
        .unwrap_or_else(|| PathBuf::from("."))
        .join("signal-route-analyzer")
        .join("updates")
}

#[tauri::command]
pub fn cancel_update() {
    CANCEL_FLAG.store(true, Ordering::Relaxed);
}

#[tauri::command]
pub async fn check_update() -> Result<Value, String> {
    let current = env!("CARGO_PKG_VERSION").to_string();
    CANCEL_FLAG.store(false, Ordering::Relaxed);
    tauri::async_runtime::spawn_blocking(move || {
        toolbox_updater::check_update(&UPDATER_CONFIG, &current, &check_cancelled)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn download_update(app: tauri::AppHandle, version: String) -> Result<Value, String> {
    CANCEL_FLAG.store(false, Ordering::Relaxed);
    tauri::async_runtime::spawn_blocking(move || {
        let root = update_root();
        toolbox_updater::download_update(
            &UPDATER_CONFIG,
            &root,
            &version,
            &check_cancelled,
            &|progress| {
                let _ = app.emit("update-progress", progress);
            },
        )
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn install_update(
    app: tauri::AppHandle,
    version: String,
    installer_path: String,
) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        let root = update_root();
        let outcome = toolbox_updater::verify_and_launch_update(
            &UPDATER_CONFIG,
            &root,
            &version,
            &PathBuf::from(installer_path),
        )?;
        match outcome {
            InstallOutcome::RestartApp => app.request_restart(),
            InstallOutcome::ExitApp => app.exit(0),
        }
        Ok(())
    })
    .await
    .map_err(|e| e.to_string())?
}
