//! Locate station maps using the original application's direct-then-recursive rule.
use anyhow::{bail, Context, Result};
use std::path::{Path, PathBuf};

pub fn validate_map_subdir(folder: &str) -> Result<()> {
    if matches!(folder, "." | "..") || folder.contains(['/', '\\', ':']) {
        bail!("地图子目录只能填写单个文件夹名称，例如 gz");
    }
    Ok(())
}

pub fn resolve_endpoint_map(root: &Path, folder: &str, station: &str) -> Result<PathBuf> {
    validate_map_subdir(folder)?;
    if folder.is_empty() || root.is_file() {
        return resolve_map_path(root, station);
    }
    let dir = if root.file_name() == Some(folder.as_ref()) {
        root.to_owned()
    } else {
        root.join(folder)
    };
    if !dir.is_dir() {
        bail!("局点地图子目录不存在: {}", dir.display());
    }
    resolve_map_path(&dir, station)
        .with_context(|| format!("在局点地图目录 {} 查找站码 {station} 失败", dir.display()))
}

/// Resolve a map directory, or preserve an explicitly supplied map file.
/// Nine-digit yard codes select the map for their seven-digit station prefix.
pub fn resolve_map_path(root: &Path, station: &str) -> Result<PathBuf> {
    let station = station.trim();
    if !matches!(station.len(), 7 | 9) || !station.bytes().all(|byte| byte.is_ascii_digit()) {
        bail!("站码必须为7位站码或9位场码");
    }
    if root.is_file() {
        return Ok(root.to_path_buf());
    }
    if !root.is_dir() {
        bail!("地图文件夹或地图文件不存在: {}", root.display());
    }
    let name = format!("{}.map", &station[..7]);
    let direct = root.join(&name);
    if direct.is_file() {
        return Ok(direct);
    }
    let mut matches = Vec::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(directory) = pending.pop() {
        for entry in std::fs::read_dir(&directory)
            .with_context(|| format!("读取地图文件夹失败: {}", directory.display()))?
        {
            let entry = entry?;
            let kind = entry.file_type()?;
            if kind.is_dir() {
                pending.push(entry.path());
            } else if entry.file_name() == name.as_str() && entry.path().is_file() {
                matches.push(entry.path());
            }
        }
    }
    matches.sort();
    match matches.len() {
        0 => bail!("地图文件夹中未找到 {name}"),
        1 => Ok(matches.remove(0)),
        _ => bail!(
            "找到多个同名地图，请缩小地图文件夹范围: {}",
            matches
                .iter()
                .take(5)
                .map(|path| path.display().to_string())
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

/// A station inferred from a Digit export or JSON replay configuration.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ConfigStation {
    pub code: String,
    pub station_code: String,
    pub name: String,
    pub map: Option<PathBuf>,
}

/// Match configuration station identities without making an arbitrary choice.
/// A single candidate can be applied automatically; multiple candidates must be
/// left for the user to choose, as in the original GUI.
pub fn config_stations(config: &Path, map_location: &Path) -> Result<Vec<ConfigStation>> {
    if !config
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("ini"))
    {
        // Keep the same validation as the replay parser, not just a filename hint.
        crate::config(config, &[])?;
        let root: serde_json::Value = serde_json::from_str(&crate::text(config)?)?;
        let code = root["stationCode"]
            .as_str()
            .map(str::to_owned)
            .or_else(|| root["stationCode"].as_u64().map(|value| value.to_string()))
            .context("配置缺少 stationCode")?;
        if code.len() < 7 || !code.bytes().all(|byte| byte.is_ascii_digit()) {
            bail!("配置站码必须至少包含7位数字");
        }
        let station_code = code[..7].to_owned();
        let name = root["stationName"]
            .as_str()
            .context("配置缺少 stationName")?
            .to_owned();
        let map = resolve_map_path(map_location, &station_code).ok();
        return Ok(vec![ConfigStation {
            code,
            station_code,
            name,
            map,
        }]);
    }
    crate::load_digit(config)?;
    let stem = config
        .file_stem()
        .and_then(|value| value.to_str())
        .unwrap_or("");
    let prefix = regex::Regex::new("(?i)digit$")?.replace(stem, "");
    let parent = config.parent();
    let hints: std::collections::HashSet<String> = [
        Some(prefix.as_ref()),
        parent
            .and_then(Path::file_name)
            .and_then(|value| value.to_str()),
        parent
            .and_then(Path::parent)
            .and_then(Path::file_name)
            .and_then(|value| value.to_str()),
    ]
    .into_iter()
    .flatten()
    .filter(|value| !value.is_empty() && !value.eq_ignore_ascii_case("digit"))
    .map(crate::canonical)
    .collect();
    let mut paths = if map_location.is_file() {
        vec![map_location.to_path_buf()]
    } else if map_location.is_dir() {
        std::fs::read_dir(map_location)?
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.path())
            .filter(|path| {
                path.is_file() && path.extension().is_some_and(|extension| extension == "map")
            })
            .collect()
    } else {
        vec![]
    };
    paths.sort();
    let mut stations = std::collections::BTreeMap::new();
    for path in paths {
        let Ok(db) = rusqlite::Connection::open_with_flags(
            &path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        ) else {
            continue;
        };
        let Ok(mut statement) = db.prepare("SELECT code,name FROM t_station") else {
            continue;
        };
        let Ok(rows) = statement.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        }) else {
            continue;
        };
        for (code, name) in rows.flatten() {
            if hints.contains(&crate::canonical(&name))
                && code.len() >= 7
                && code.bytes().all(|byte| byte.is_ascii_digit())
            {
                stations.insert(
                    code.clone(),
                    ConfigStation {
                        station_code: code[..7].to_owned(),
                        code,
                        name,
                        map: Some(path.canonicalize().unwrap_or_else(|_| path.clone())),
                    },
                );
            }
        }
    }
    Ok(stations.into_values().collect())
}
