//! GitHub Release updater. Only verified HTTPS release assets are executable.
use reqwest::blocking::Client;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
    time::Duration,
};

#[derive(Clone, Debug)]
pub struct Release {
    pub version: String,
    pub notes: String,
    pub asset_url: String,
    pub checksum_url: String,
    pub asset_name: String,
}
#[derive(Deserialize)]
struct Asset {
    name: String,
    browser_download_url: String,
}
#[derive(Deserialize)]
struct GithubRelease {
    tag_name: String,
    body: Option<String>,
    draft: bool,
    prerelease: bool,
    assets: Vec<Asset>,
}
fn client() -> Result<Client, String> {
    Client::builder()
        .user_agent("signal-replay-analysis-tool")
        .https_only(true)
        .timeout(Duration::from_secs(120))
        .build()
        .map_err(|e| e.to_string())
}
pub fn target() -> &'static str {
    if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
        "windows-x64"
    } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        "linux-x64"
    } else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        "macos-arm64"
    } else {
        "unsupported"
    }
}
pub fn check(owner: &str, repo: &str, current: &str) -> Result<Option<Release>, String> {
    if ![owner, repo].iter().all(|s| {
        !s.is_empty()
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || "-_ .".contains(c))
            && !s.contains(' ')
    }) {
        return Err("无效仓库名称".into());
    }
    let r: GithubRelease = client()?
        .get(format!(
            "https://api.github.com/repos/{owner}/{repo}/releases/latest"
        ))
        .send()
        .map_err(|e| e.to_string())?
        .error_for_status()
        .map_err(|e| e.to_string())?
        .json()
        .map_err(|e| e.to_string())?;
    select_release(r, current)
}
fn select_release(r: GithubRelease, current: &str) -> Result<Option<Release>, String> {
    if r.draft || r.prerelease {
        return Ok(None);
    }
    let version = r.tag_name.trim_start_matches('v');
    if semver::Version::parse(version).map_err(|e| e.to_string())?
        <= semver::Version::parse(current).map_err(|e| e.to_string())?
    {
        return Ok(None);
    }
    let name = format!("signal-route-analyzer-{version}-{}.zip", target());
    let asset = r
        .assets
        .iter()
        .find(|a| a.name == name)
        .ok_or("新版本没有当前平台安装包")?;
    let checksum = r
        .assets
        .iter()
        .find(|a| a.name == format!("{name}.sha256"))
        .ok_or("发布包缺少校验文件")?;
    Ok(Some(Release {
        version: version.into(),
        notes: r.body.unwrap_or_default(),
        asset_url: asset.browser_download_url.clone(),
        checksum_url: checksum.browser_download_url.clone(),
        asset_name: name,
    }))
}
fn fetch(url: &str, limit: u64) -> Result<Vec<u8>, String> {
    if !url.starts_with("https://github.com/") {
        return Err("拒绝非 GitHub HTTPS 下载".into());
    }
    let mut bytes = Vec::new();
    client()?
        .get(url)
        .send()
        .map_err(|e| e.to_string())?
        .error_for_status()
        .map_err(|e| e.to_string())?
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > limit {
        return Err("下载文件超过大小限制".into());
    }
    Ok(bytes)
}
pub fn verify(bytes: &[u8], checksum: &str) -> Result<(), String> {
    let expected = checksum.split_whitespace().next().ok_or("校验文件为空")?;
    if expected.len() != 64 || !expected.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("无效 SHA256".into());
    }
    if format!("{:x}", Sha256::digest(bytes)) != expected.to_ascii_lowercase() {
        return Err("安装包 SHA256 校验失败".into());
    }
    Ok(())
}
pub fn download(release: &Release) -> Result<PathBuf, String> {
    let data = fetch(&release.asset_url, 512 * 1024 * 1024)?;
    let checksum =
        String::from_utf8(fetch(&release.checksum_url, 4096)?).map_err(|e| e.to_string())?;
    verify(&data, &checksum)?;
    let dir = std::env::temp_dir().join(format!(
        "signal-replay-update-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|e| e.to_string())?
            .as_nanos()
    ));
    fs::create_dir(&dir).map_err(|e| e.to_string())?;
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(data)).map_err(|e| e.to_string())?;
    let binary = if cfg!(windows) {
        "signal-route-analyzer.exe"
    } else {
        "signal-route-analyzer"
    };
    // Extract only the expected executable, never archive-controlled paths or symlinks.
    let mut entry = zip.by_name(binary).map_err(|e| e.to_string())?;
    if entry.size() > 512 * 1024 * 1024 {
        return Err("可执行文件过大".into());
    }
    let path = dir.join(binary);
    let mut output = fs::File::create(&path).map_err(|e| e.to_string())?;
    let size = std::io::copy(&mut entry.by_ref().take(512 * 1024 * 1024 + 1), &mut output)
        .map_err(|e| e.to_string())?;
    if size > 512 * 1024 * 1024 {
        drop(output);
        let _ = fs::remove_file(&path);
        return Err("解压后的可执行文件超过大小限制".into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).map_err(|e| e.to_string())?;
    }
    Ok(path)
}
/// Launch the verified replacement in installation-helper mode. The helper waits
/// for this process, backs up the old binary, installs, then launches the app.
pub fn install_and_restart(staged: &Path) -> Result<(), String> {
    let current = std::env::current_exe().map_err(|e| e.to_string())?;
    if current.with_extension("update-backup").exists()
        || current.with_extension("update-new").exists()
    {
        return Err("存在上次更新的备份，请先恢复或移除备份后重试".into());
    }
    let probe = current.with_extension(format!("update-probe-{}", std::process::id()));
    let file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
        .map_err(|e| format!("程序目录不可写，升级尚未开始：{e}"))?;
    drop(file);
    fs::remove_file(probe).map_err(|e| e.to_string())?;
    std::process::Command::new(staged)
        .arg("--install-update")
        .arg(&current)
        .arg(std::process::id().to_string())
        .spawn()
        .map_err(|e| e.to_string())?;
    Ok(())
}
/// Call before initializing the GUI. Returns true for helper invocations.
pub fn handle_install_args() -> Result<bool, String> {
    let args: Vec<_> = std::env::args_os().collect();
    if args.get(1).is_none_or(|v| v != "--install-update") {
        return Ok(false);
    }
    if args.len() != 4 {
        return Err("无效更新安装参数".into());
    }
    let destination = PathBuf::from(&args[2]);
    let staged = std::env::current_exe().map_err(|e| e.to_string())?;
    let pid = args[3]
        .to_string_lossy()
        .parse::<u32>()
        .map_err(|e| e.to_string())?;
    let mut system = sysinfo::System::new();
    for attempt in 0..120 {
        system.refresh_processes(
            sysinfo::ProcessesToUpdate::Some(&[sysinfo::Pid::from_u32(pid)]),
            true,
        );
        if system.process(sysinfo::Pid::from_u32(pid)).is_none() {
            break;
        }
        if attempt == 119 {
            return Err("旧程序仍在运行，安装已取消".into());
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    if let Err(error) = replace_and_launch(&staged, &destination, |path| {
        let ready = staged.with_extension("update-ready");
        let _ = fs::remove_file(&ready);
        let mut child = std::process::Command::new(path)
            .env("SIGNAL_UPDATE_READY_FILE", &ready)
            .env_remove("SIGNAL_UPDATE_ERROR")
            .spawn()
            .map_err(|e| e.to_string())?;
        wait_for_ready(&mut child, &ready, Duration::from_secs(20))
    }) {
        let _ = fs::write(staged.with_extension("update-error.txt"), &error);
        // Bring the restored application back with an actionable error message.
        let _ = std::process::Command::new(&destination)
            .env("SIGNAL_UPDATE_ERROR", &error)
            .env_remove("SIGNAL_UPDATE_READY_FILE")
            .spawn();
        return Err(error);
    }
    Ok(true)
}
fn wait_for_ready(
    child: &mut std::process::Child,
    ready: &Path,
    timeout: Duration,
) -> Result<(), String> {
    let started = std::time::Instant::now();
    loop {
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
            let _ = fs::remove_file(ready);
            return Err(format!(
                "新版本未完成界面初始化即退出（{status}），已恢复旧版本"
            ));
        }
        if ready.is_file() {
            fs::remove_file(ready).map_err(|e| e.to_string())?;
            return Ok(());
        }
        if started.elapsed() >= timeout {
            let _ = child.kill();
            let _ = child.wait();
            return Err("新版本启动超时，已恢复旧版本".into());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn replace_and_launch(
    staged: &Path,
    destination: &Path,
    launch: impl FnOnce(&Path) -> Result<(), String>,
) -> Result<(), String> {
    let backup = destination.with_extension("update-backup");
    let pending = destination.with_extension("update-new");
    if backup.exists() || pending.exists() {
        return Err("发现先前更新备份，请先恢复或移除 .update-backup / .update-new 文件".into());
    }
    // Copy before changing the installed binary; the final rename is atomic.
    fs::copy(staged, &pending).map_err(|e| e.to_string())?;
    if let Ok(metadata) = fs::metadata(destination) {
        if let Err(error) = fs::set_permissions(&pending, metadata.permissions()) {
            let _ = fs::remove_file(&pending);
            return Err(error.to_string());
        }
    }
    if let Err(e) = fs::rename(destination, &backup) {
        let _ = fs::remove_file(&pending);
        return Err(e.to_string());
    }
    if let Err(e) = fs::rename(&pending, destination) {
        let _ = fs::rename(&backup, destination);
        let _ = fs::remove_file(&pending);
        return Err(e.to_string());
    }
    if let Err(e) = launch(destination) {
        fs::remove_file(destination).map_err(|rollback| {
            format!(
                "启动失败: {e}; 无法移除新程序: {rollback}; 旧程序保存在 {}",
                backup.display()
            )
        })?;
        fs::rename(&backup, destination).map_err(|rollback| {
            format!(
                "启动失败: {e}; 回退失败: {rollback}; 旧程序保存在 {}",
                backup.display()
            )
        })?;
        return Err(e);
    }
    let _ = fs::remove_file(backup);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn checksum_rejects_tampering() {
        let digest = format!("{:x}", Sha256::digest(b"app"));
        assert!(verify(b"app", &format!("{digest}  app.zip")).is_ok());
        assert!(verify(b"bad", &digest).is_err());
        assert!(verify(b"app", "abc").is_err());
    }
}

#[cfg(test)]
mod release_tests {
    use super::*;
    fn release(tag: &str) -> GithubRelease {
        let name = format!(
            "signal-route-analyzer-{}-{}.zip",
            tag.trim_start_matches('v'),
            target()
        );
        GithubRelease {
            tag_name: tag.into(),
            body: Some("notes".into()),
            draft: false,
            prerelease: false,
            assets: vec![
                Asset {
                    name: name.clone(),
                    browser_download_url: format!(
                        "https://github.com/owner/repo/releases/download/{tag}/{name}"
                    ),
                },
                Asset {
                    name: format!("{name}.sha256"),
                    browser_download_url: format!(
                        "https://github.com/owner/repo/releases/download/{tag}/{name}.sha256"
                    ),
                },
            ],
        }
    }
    #[test]
    fn only_newer_stable_platform_release_is_selected() {
        assert!(select_release(release("v0.2.0"), "0.2.0")
            .unwrap()
            .is_none());
        assert!(select_release(release("v0.1.0"), "0.2.0")
            .unwrap()
            .is_none());
        assert_eq!(
            select_release(release("v0.3.0"), "0.2.0")
                .unwrap()
                .unwrap()
                .version,
            "0.3.0"
        );
        let mut r = release("v0.3.0");
        r.prerelease = true;
        assert!(select_release(r, "0.2.0").unwrap().is_none());
    }
    #[test]
    fn missing_checksum_prevents_update() {
        let mut r = release("v0.3.0");
        r.assets.pop();
        assert!(select_release(r, "0.2.0").is_err());
    }
    #[test]
    fn non_https_download_is_rejected_before_network() {
        assert!(fetch("http://github.com/owner/asset", 1024).is_err());
        assert!(fetch("https://other.example/asset", 1024).is_err());
    }
}

#[cfg(test)]
mod install_tests {
    use super::*;
    #[test]
    fn failed_launch_restores_original_binary() {
        let root =
            std::env::temp_dir().join(format!("signal-update-rollback-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir(&root).unwrap();
        let old = root.join("app");
        let new = root.join("new-app");
        fs::write(&old, b"old").unwrap();
        fs::write(&new, b"new").unwrap();
        assert!(replace_and_launch(&new, &old, |p| {
            assert_eq!(fs::read(p).unwrap(), b"new");
            Err("simulated launch failure".into())
        })
        .is_err());
        assert_eq!(fs::read(&old).unwrap(), b"old");
        replace_and_launch(&new, &old, |_| Ok(())).unwrap();
        assert_eq!(fs::read(&old).unwrap(), b"new");
        assert!(!old.with_extension("update-backup").exists());
        fs::remove_dir_all(root).unwrap();
    }
}

#[cfg(test)]
mod startup_tests {
    use super::*;
    #[test]
    fn spawned_process_without_gui_handshake_is_rejected() {
        let marker =
            std::env::temp_dir().join(format!("signal-update-health-{}", std::process::id()));
        let _ = fs::remove_file(&marker);
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("--list")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        assert!(wait_for_ready(&mut child, &marker, Duration::from_secs(5)).is_err());
    }
}
