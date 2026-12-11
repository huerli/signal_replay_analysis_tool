use anyhow::{bail, Context, Result};
use signal_replay_core::history::{load_endpoints, Endpoint};
use std::{
    fs::{self, File},
    io::ErrorKind,
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;

fn config_path() -> Result<PathBuf> {
    Ok(dirs::config_dir()
        .context("无法定位用户配置目录")?
        .join("TEEE/SignalRouteAnalyzer/endpoints.json"))
}

fn load(path: &Path) -> Result<Vec<Endpoint>> {
    let mut entries: Vec<Endpoint> = match File::open(path) {
        Ok(file) => serde_json::from_reader(file).context("局点配置内容无效"),
        Err(error) if error.kind() == ErrorKind::NotFound => {
            load_endpoints(None).context("读取 config.ini 局点失败")
        }
        Err(error) => Err(error).context("读取局点配置失败"),
    }?;
    for entry in &mut entries {
        if entry.map_subdir.is_none() {
            entry.map_subdir = Some(entry.map_folder().to_owned());
        }
    }
    Ok(entries)
}

fn update(change: impl FnOnce(&mut Vec<Endpoint>) -> Result<()>) -> Result<Vec<Endpoint>> {
    let path = config_path()?;
    let dir = path.parent().context("局点配置目录无效")?;
    fs::create_dir_all(dir)?;
    // Keep the lock on a separate file so replacing the catalog remains atomic.
    let lock = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join("endpoints.lock"))?;
    lock.lock()?;
    let mut endpoints = load(&path)?;
    change(&mut endpoints)?;
    let mut temp = NamedTempFile::new_in(dir)?;
    serde_json::to_writer_pretty(&mut temp, &endpoints)?;
    temp.as_file().sync_all()?;
    temp.persist(&path).context("写入局点配置失败")?;
    Ok(endpoints)
}

#[tauri::command]
pub fn get_endpoints() -> Result<Vec<Endpoint>, String> {
    config_path()
        .and_then(|path| load(&path))
        .map_err(|e| format!("{e:#}"))
}

#[tauri::command]
pub fn save_endpoint(
    original_key: Option<String>,
    mut endpoint: Endpoint,
) -> Result<Vec<Endpoint>, String> {
    update(|endpoints| {
        endpoint.key = endpoint.key.trim().to_owned();
        endpoint.name = endpoint.name.trim().to_owned();
        endpoint.url = endpoint.url.trim().trim_end_matches('/').to_owned();
        endpoint.username = endpoint.username.trim().to_owned();
        if let Some(folder) = &mut endpoint.map_subdir {
            *folder = folder.trim().to_owned();
            signal_replay_core::validate_map_subdir(folder)?;
        }
        if endpoint.key.is_empty() || endpoint.name.is_empty() {
            bail!("请填写局点标识和显示名称")
        }
        let url = tauri::Url::parse(&endpoint.url).context("请填写有效的 API 地址")?;
        if !matches!(url.scheme(), "http" | "https")
            || url.host().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
        {
            bail!("API 地址应为 HTTP(S) 地址，账号和密码请单独填写，地址中请勿包含查询参数或片段")
        }
        if endpoints
            .iter()
            .any(|ep| ep.key == endpoint.key && Some(&ep.key) != original_key.as_ref())
        {
            bail!("局点标识已存在")
        }
        if let Some(key) = original_key {
            let previous = endpoints
                .iter_mut()
                .find(|ep| ep.key == key)
                .context("原局点已不存在，请重新选择")?;
            if endpoint.password.is_empty() {
                endpoint.password = std::mem::take(&mut previous.password);
            }
            *previous = endpoint;
        } else {
            endpoints.push(endpoint);
        }
        Ok(())
    })
    .map_err(|e| format!("{e:#}"))
}

#[tauri::command]
pub fn delete_endpoint(key: String) -> Result<Vec<Endpoint>, String> {
    update(|endpoints| {
        let index = endpoints
            .iter()
            .position(|ep| ep.key == key)
            .context("局点已不存在")?;
        endpoints.remove(index);
        Ok(())
    })
    .map_err(|e| format!("{e:#}"))
}
