//! Headless entry point; the desktop executable can also analyze files in CI.
use signal_replay_core::AnalysisOptions;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};
const HELP: &str = r#"铁路信号进路分析器（Rust）

界面: signal-route-analyzer
分析: signal-route-analyzer --log FILE [--log FILE] --raw-signal-config Digit.ini --map STATION.map --station-code CODE --output-dir DIR

--signal-source auto|record|whole_pack_hex|tdcs|yd
--raw-signal-full-only              只应用全量快照（仍导出变化记录）
--code-map FILE                     TDCS/YD 离线码位缓存（兼容 --code-map-json）
--route-window SECONDS              占用匹配窗口，默认 300
--max-route-depth N                 拓扑最大深度，默认 128
--max-candidates N                  每次开放最多候选数，默认 500
--signal-open-timeout SECONDS       默认 300
--switch-transition-timeout SECONDS 默认 10
--track-occupied-timeout SECONDS    默认 600
--map-dir DIR                       按站码选择 <CODE>.map
--endpoint NAME --start 'YYYY-MM-DD HH:MM:SS' --end 'YYYY-MM-DD HH:MM:SS'
                                   使用 config.ini 局点接口；可用 --config-file 指定
--version                          输出版本

无参数时打开图形界面。所有时间为 UTC+08:00。"#;

fn value(args: &[String], i: &mut usize) -> Result<String, String> {
    *i += 1;
    args.get(*i)
        .filter(|s| !s.starts_with("--"))
        .cloned()
        .ok_or_else(|| format!("{} 缺少参数", args[*i - 1]))
}
fn positive_number(
    values: &BTreeMap<String, String>,
    key: &str,
    default: u64,
) -> Result<u64, String> {
    let number = match values.get(key) {
        Some(raw) => raw
            .parse::<u64>()
            .map_err(|_| format!("{key} 必须是正整数"))?,
        None => default,
    };
    if number == 0 {
        return Err(format!("{key} 必须大于0"));
    }
    Ok(number)
}
fn tuning_options(
    values: &BTreeMap<String, String>,
) -> Result<signal_replay_core::AnalysisTuning, String> {
    fn seconds(values: &BTreeMap<String, String>, key: &str, default: u64) -> Result<i64, String> {
        positive_number(values, key, default)?
            .try_into()
            .map_err(|_| format!("{key} 数值过大"))
    }
    fn count(values: &BTreeMap<String, String>, key: &str, default: u64) -> Result<usize, String> {
        positive_number(values, key, default)?
            .try_into()
            .map_err(|_| format!("{key} 数值过大"))
    }
    Ok(signal_replay_core::AnalysisTuning {
        route_window: seconds(values, "--route-window", 300)?,
        max_route_depth: count(values, "--max-route-depth", 128)?,
        max_candidates: count(values, "--max-candidates", 500)?,
        signal_open_timeout: seconds(values, "--signal-open-timeout", 300)?,
        switch_transition_timeout: seconds(values, "--switch-transition-timeout", 10)?,
    })
}

fn log_files(path: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    if path.is_dir() {
        let mut entries = std::fs::read_dir(path)
            .map_err(|e| e.to_string())?
            .map(|e| e.map(|v| v.path()))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;
        entries.sort();
        for file in entries {
            if file.is_file() {
                out.push(file)
            }
        }
    } else if path.is_file() {
        out.push(path.into())
    } else {
        return Err(format!("日志路径不存在：{}", path.display()));
    }
    Ok(())
}
/// None means no CLI action was requested. Errors are printed by main and exit 1.
pub fn run(args: &[String]) -> Option<Result<(), String>> {
    if args.is_empty() {
        return None;
    }
    if args == ["--help"] || args == ["-h"] {
        println!("{HELP}");
        return Some(Ok(()));
    }
    Some(analyze(args))
}
fn analyze(args: &[String]) -> Result<(), String> {
    let mut values = BTreeMap::new();
    let mut logs = vec![];
    let mut full_only = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--analyze" => {}
            "--raw-signal-full-only" => full_only = true,
            "--log" => log_files(Path::new(&value(args, &mut i)?), &mut logs)?,
            "--raw-signal-config"
            | "--code-map"
            | "--code-map-json"
            | "--output-dir"
            | "--signal-source"
            | "--station-code"
            | "--map"
            | "--map-dir"
            | "--endpoint"
            | "--config-file"
            | "--start"
            | "--end"
            | "--track-occupied-timeout"
            | "--route-window"
            | "--max-route-depth"
            | "--max-candidates"
            | "--signal-open-timeout"
            | "--switch-transition-timeout" => {
                let key = if args[i] == "--code-map-json" {
                    "--code-map".into()
                } else {
                    args[i].clone()
                };
                values.insert(key, value(args, &mut i)?);
            }
            other => return Err(format!("未知参数 {other}；使用 --help 查看用法")),
        }
        i += 1;
    }
    let get = |key: &str| values.get(key).cloned().unwrap_or_default();
    let station = get("--station-code");
    if !station.is_empty()
        && (!matches!(station.len(), 7 | 9) || !station.bytes().all(|b| b.is_ascii_digit()))
    {
        return Err("站码必须为7位站码或9位场码".into());
    }
    if station.is_empty() && (!get("--map").is_empty() || !get("--map-dir").is_empty()) {
        return Err("指定地图时必须同时指定 --station-code".into());
    }
    let map = if !get("--map").is_empty() {
        Some(
            signal_replay_core::resolve_map_path(Path::new(&get("--map")), &station)
                .map_err(|error| error.to_string())?,
        )
    } else if !get("--map-dir").is_empty() {
        Some(
            signal_replay_core::resolve_map_path(Path::new(&get("--map-dir")), &station)
                .map_err(|error| error.to_string())?,
        )
    } else {
        None
    };
    let devices = match &map {
        Some(path) => crate::station_map::device_metadata(path, &station)?,
        None => vec![],
    };
    let config = if !get("--raw-signal-config").is_empty() {
        get("--raw-signal-config")
    } else {
        get("--code-map")
    };
    let output = get("--output-dir");
    let source = get("--signal-source");
    let options = AnalysisOptions {
        tuning: tuning_options(&values)?,
        track_occupied_timeout: positive_number(&values, "--track-occupied-timeout", 600)?
            .try_into()
            .map_err(|_| "--track-occupied-timeout 数值过大")?,
        logs,
        config: config.into(),
        output_dir: if output.is_empty() {
            "signal_route_output".into()
        } else {
            output.into()
        },
        full_only,
        source_format: if source.is_empty() {
            "auto".into()
        } else {
            source
        },
        map_devices: devices,
        map_path: map,
        station_code: station.clone(),
    };
    let result = if !get("--endpoint").is_empty() {
        let config_path = get("--config-file");
        let endpoints = signal_replay_core::history::load_endpoints(if config_path.is_empty() {
            None
        } else {
            Some(Path::new(&config_path))
        })
        .map_err(|e| e.to_string())?;
        let mut endpoint = endpoints
            .into_iter()
            .find(|e| e.name == get("--endpoint"))
            .ok_or("找不到指定局点")?;
        if let Ok(password) = std::env::var("SIGNAL_API_PASSWORD") {
            endpoint.password = password;
        }
        let start = signal_replay_core::history::parse_local_time(&get("--start"))
            .map_err(|e| e.to_string())?;
        let end = signal_replay_core::history::parse_local_time(&get("--end"))
            .map_err(|e| e.to_string())?;
        signal_replay_core::clear_outputs(&options.output_dir).map_err(|e| e.to_string())?;
        let mut result = signal_replay_core::history::fetch(&endpoint, &station, start, end)
            .map_err(|e| e.to_string())?;
        signal_replay_core::routes::augment(&options, &mut result).map_err(|e| e.to_string())?;
        signal_replay_core::server_audit::augment(&options, &mut result)
            .map_err(|e| e.to_string())?;
        signal_replay_core::history::write_result(&result, &options.output_dir)
            .map_err(|e| e.to_string())?;
        result
    } else {
        signal_replay_core::analyze(&options).map_err(|e| format!("{e:#}"))?
    };
    println!(
        "{}",
        serde_json::to_string_pretty(&result.summary).map_err(|e| e.to_string())?
    );
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tuning_defaults_overrides_and_invalid_limits() {
        let mut values = BTreeMap::new();
        let defaults = tuning_options(&values).unwrap();
        assert_eq!(
            (
                defaults.route_window,
                defaults.max_route_depth,
                defaults.max_candidates,
                defaults.signal_open_timeout,
                defaults.switch_transition_timeout
            ),
            (300, 128, 500, 300, 10)
        );
        values.insert("--max-candidates".into(), "75".into());
        values.insert("--route-window".into(), "600".into());
        let tuning = tuning_options(&values).unwrap();
        assert_eq!((tuning.max_candidates, tuning.route_window), (75, 600));
        values.insert("--max-route-depth".into(), "0".into());
        assert!(tuning_options(&values)
            .unwrap_err()
            .contains("--max-route-depth"));
        values.insert("--max-route-depth".into(), "-1".into());
        assert!(tuning_options(&values).is_err());
    }
    #[test]
    fn rejects_unknown_and_missing_arguments() {
        assert!(analyze(&["--unknown".into()]).unwrap_err().contains("未知"));
        assert!(analyze(&["--log".into()]).unwrap_err().contains("缺少"));
    }
}
