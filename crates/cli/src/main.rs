//! Headless CLI entry point (`signal-route-cli`) with full parity to `signal_route_extractor.py`.
use signal_replay_core::{map_data, AnalysisOptions, AnalysisTuning};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

const HELP: &str = r#"铁路信号进路分析器（Rust CLI）

用法:
  signal-route-cli --log FILE [--log FILE] --raw-signal-config Digit.ini --map STATION.map --station-code CODE --output-dir DIR
  signal-route-cli --raw-signal-config Digit.ini --map-dir DIR --station-code CODE --output-dir DIR
  signal-route-cli --endpoint NAME --start 'YYYY-MM-DD HH:MM:SS' --end 'YYYY-MM-DD HH:MM:SS' --map-dir DIR --station-code CODE --output-dir DIR
  signal-route-cli --export-query-result SIGNAL.txt [--output-file OUT.txt] [--code-map CODE_MAP.json | --pg-host HOST --pg-password PWD]

选项:
  --export-query-result FILE          将下载的信号 JSON（*_信号数据.txt）结合码位导出为 query_result 格式
  --output-file FILE                  --export-query-result 的输出路径（默认 <输入目录>/<原文件名>_query_result.txt）
  --include-unmapped                  导出 query_result 时同时追加未在码位表中的设备
  --pg-host HOST                      PostgreSQL 主机（默认 10.0.1.187）
  --pg-port PORT                      PostgreSQL 端口（默认 5432）
  --pg-db DB                          PostgreSQL 数据库名（默认 teee_signal_dc）
  --pg-user USER                      PostgreSQL 用户名（默认 postgres）
  --pg-password PWD                   PostgreSQL 密码（或通过 SIGNAL_PG_PASSWORD 传入）
  --log PATH                          信号日志（可多次指定或传目录；Digit INI 仅生成映射时可省略）
  --record-source CODE                仅回放指定 Record 报文源站（如 DTZ）
  --raw-signal-config FILE            互通/Record 配置文件（JSON 或 Digit INI）
  --code-map / --code-map-json FILE   TDCS/YD 离线码位缓存
  --map FILE / --map-dir DIR          站场地图文件或目录
  --station-code CODE                 7位站码或9位场码
  --output-dir DIR                    结果输出目录（默认 signal_route_output）
  --mapcode-dir DIR                   Digit code<站码>.json 导出目录
  --signal-source auto|record|whole_pack_hex|tdcs|yd
  --raw-signal-full-only              只应用全量快照（仍导出变化记录）
  --route-window SECONDS              占用匹配窗口，默认 300
  --max-route-depth N                 拓扑最大深度，默认 128
  --max-candidates N                  每次开放最多候选数，默认 500
  --signal-open-timeout SECONDS       信号开放超时，默认 300
  --switch-transition-timeout SECONDS 道岔转换超时，默认 10
  --track-occupied-timeout SECONDS    轨道占用超时，默认 600
  --endpoint NAME                     历史回放接口局点名称
  --config-file FILE                  局点配置文件（默认查找 config.ini）
  --start 'YYYY-MM-DD HH:MM:SS'       接口开始时间（UTC+08:00）
  --end 'YYYY-MM-DD HH:MM:SS'         接口结束时间（UTC+08:00）
  --version                           输出版本号
  -h, --help                          显示帮助"#;

fn next_val(args: &[String], i: &mut usize) -> Result<String, String> {
    *i += 1;
    args.get(*i)
        .filter(|s| !s.starts_with("--"))
        .cloned()
        .ok_or_else(|| format!("{} 缺少参数", args[*i - 1]))
}

fn positive_u64(values: &BTreeMap<String, String>, key: &str, default: u64) -> Result<u64, String> {
    let val = match values.get(key) {
        Some(raw) => raw.parse::<u64>().map_err(|_| format!("{key} 必须是正整数"))?,
        None => default,
    };
    if val == 0 {
        return Err(format!("{key} 必须大于 0"));
    }
    Ok(val)
}

fn collect_logs(path: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    if path.is_dir() {
        let mut entries: Vec<PathBuf> = std::fs::read_dir(path)
            .map_err(|e| e.to_string())?
            .filter_map(|e| e.ok().map(|v| v.path()))
            .filter(|p| p.is_file())
            .collect();
        entries.sort();
        out.extend(entries);
    } else if path.is_file() {
        out.push(path.to_path_buf());
    } else {
        return Err(format!("日志路径不存在：{}", path.display()));
    }
    Ok(())
}

fn run(args: &[String]) -> Result<(), String> {
    if args.is_empty() || args.iter().any(|a| a == "-h" || a == "--help") {
        println!("{HELP}");
        return Ok(());
    }
    if args.iter().any(|a| a == "--version") {
        println!("signal-route-cli {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    let mut values = BTreeMap::new();
    let mut logs = Vec::new();
    let mut full_only = false;
    let mut include_unmapped = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--analyze" => {}
            "--raw-signal-full-only" => full_only = true,
            "--include-unmapped" => include_unmapped = true,
            "--log" => collect_logs(Path::new(&next_val(args, &mut i)?), &mut logs)?,
            "--export-query-result"
            | "--output-file"
            | "--pg-host"
            | "--pg-port"
            | "--pg-db"
            | "--pg-user"
            | "--pg-password"
            | "--record-source"
            | "--raw-signal-config"
            | "--code-map"
            | "--code-map-json"
            | "--output-dir"
            | "--mapcode-dir"
            | "--signal-source"
            | "--station-code"
            | "--map"
            | "--map-dir"
            | "--endpoint"
            | "--config-file"
            | "--start"
            | "--end"
            | "--route-window"
            | "--max-route-depth"
            | "--max-candidates"
            | "--signal-open-timeout"
            | "--switch-transition-timeout"
            | "--track-occupied-timeout" => {
                let k = args[i].clone();
                let v = next_val(args, &mut i)?;
                values.insert(k, v);
            }
            other => return Err(format!("未知参数：{other}")),
        }
        i += 1;
    }

    let get = |k: &str| values.get(k).cloned().unwrap_or_default();
    if !get("--export-query-result").is_empty() {
        let input_path = PathBuf::from(get("--export-query-result"));
        let output_path = if !get("--output-file").is_empty() {
            PathBuf::from(get("--output-file"))
        } else {
            let stem = input_path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("signal");
            input_path
                .parent()
                .unwrap_or_else(|| Path::new("."))
                .join(format!("{stem}_query_result.txt"))
        };
        let station_filter = {
            let s = get("--station-code");
            if s.is_empty() { None } else { Some(s) }
        };
        let stations = if let Some(ref s) = station_filter {
            vec![s.clone()]
        } else {
            signal_replay_core::query_result::inspect_signal_json_stations(&input_path)
                .map_err(|e| format!("{e:#}"))?
        };
        let code_map_file = if !get("--code-map").is_empty() {
            get("--code-map")
        } else {
            get("--code-map-json")
        };
        let code_maps = if !code_map_file.is_empty() {
            signal_replay_core::code_map::load_cache(Path::new(&code_map_file), &stations)
                .map_err(|e| format!("{e:#}"))?
        } else {
            let mut pg = signal_replay_core::code_map::PgOptions::default();
            if !get("--pg-host").is_empty() {
                pg.host = get("--pg-host");
            }
            if !get("--pg-port").is_empty() {
                pg.port = get("--pg-port")
                    .parse::<u16>()
                    .map_err(|_| "--pg-port 必须是有效端口号".to_owned())?;
            }
            if !get("--pg-db").is_empty() {
                pg.database = get("--pg-db");
            }
            if !get("--pg-user").is_empty() {
                pg.user = get("--pg-user");
            }
            if !get("--pg-password").is_empty() {
                pg.password = get("--pg-password");
            }
            signal_replay_core::code_map::load_pg(&pg, &stations)
                .map_err(|e| format!("{e:#}"))?
        };
        let stats = signal_replay_core::query_result::export_signal_json_to_query_result(
            &input_path,
            &output_path,
            &code_maps,
            &signal_replay_core::query_result::QueryResultExportOptions {
                station_code: station_filter,
                include_unmapped,
            },
        )
        .map_err(|e| format!("{e:#}"))?;
        println!(
            "{}",
            serde_json::to_string_pretty(&stats).map_err(|e| e.to_string())?
        );
        return Ok(());
    }
    let station = get("--station-code");
    if !station.is_empty()
        && (!matches!(station.len(), 7 | 9) || !station.bytes().all(|b| b.is_ascii_digit()))
    {
        return Err("站码必须为7位站码或9位场码".into());
    }
    if let Some(mc) = values.get("--mapcode-dir") {
        std::env::set_var("SIGNAL_MAPCODE_DIR", mc);
    }
    let endpoint = if !get("--endpoint").is_empty() {
        let cfg = get("--config-file");
        let endpoints = signal_replay_core::history::load_endpoints(if cfg.is_empty() {
            None
        } else {
            Some(Path::new(&cfg))
        })
        .map_err(|e| e.to_string())?;
        let mut ep = endpoints
            .into_iter()
            .find(|e| e.name == get("--endpoint") || e.key == get("--endpoint"))
            .ok_or_else(|| "找不到指定局点".to_owned())?;
        if let Ok(pw) = std::env::var("SIGNAL_API_PASSWORD") {
            ep.password = pw;
        }
        Some(ep)
    } else {
        None
    };
    let map = if !get("--map").is_empty() {
        Some(
            signal_replay_core::resolve_map_path(Path::new(&get("--map")), &station)
                .map_err(|e| e.to_string())?,
        )
    } else if !get("--map-dir").is_empty() {
        Some(
            signal_replay_core::resolve_endpoint_map(
                Path::new(&get("--map-dir")),
                endpoint.as_ref().map_or("", |ep| ep.map_folder()),
                &station,
            )
            .map_err(|e| format!("{e:#}"))?,
        )
    } else {
        None
    };
    let map_devices = match &map {
        Some(path) => map_data::device_metadata(path, &station).map_err(|e| e.to_string())?,
        None => vec![],
    };
    let config = if !get("--raw-signal-config").is_empty() {
        get("--raw-signal-config")
    } else if !get("--code-map").is_empty() {
        get("--code-map")
    } else {
        get("--code-map-json")
    };
    let output_dir = if get("--output-dir").is_empty() {
        PathBuf::from("signal_route_output")
    } else {
        PathBuf::from(get("--output-dir"))
    };
    let tuning = AnalysisTuning {
        route_window: positive_u64(&values, "--route-window", 300)? as i64,
        max_route_depth: positive_u64(&values, "--max-route-depth", 128)? as usize,
        max_candidates: positive_u64(&values, "--max-candidates", 500)? as usize,
        signal_open_timeout: positive_u64(&values, "--signal-open-timeout", 300)? as i64,
        switch_transition_timeout: positive_u64(&values, "--switch-transition-timeout", 10)? as i64,
    };
    let options = AnalysisOptions {
        logs,
        config: PathBuf::from(config),
        output_dir: output_dir.clone(),
        full_only,
        source_format: if get("--signal-source").is_empty() {
            "auto".into()
        } else {
            get("--signal-source")
        },
        record_source_filter: values.get("--record-source").map(|s| s.trim().to_owned()),
        map_devices,
        map_path: map,
        station_code: station.clone(),
        track_occupied_timeout: positive_u64(&values, "--track-occupied-timeout", 600)? as i64,
        tuning,
    };

    let result = if let Some(ep) = endpoint {
        let start = signal_replay_core::history::parse_local_time(&get("--start"))
            .map_err(|e| e.to_string())?;
        let end = signal_replay_core::history::parse_local_time(&get("--end"))
            .map_err(|e| e.to_string())?;
        signal_replay_core::clear_outputs(&options.output_dir).map_err(|e| e.to_string())?;
        let mut res = signal_replay_core::history::fetch(&ep, &station, start, end)
            .map_err(|e| e.to_string())?;
        signal_replay_core::routes::augment(&options, &mut res).map_err(|e| e.to_string())?;
        signal_replay_core::server_audit::augment(&options, &mut res).map_err(|e| e.to_string())?;
        signal_replay_core::history::write_result(&res, &options.output_dir)
            .map_err(|e| e.to_string())?;
        res
    } else {
        signal_replay_core::analyze(&options).map_err(|e| format!("{e:#}"))?
    };

    println!(
        "{}",
        serde_json::to_string_pretty(&result.summary).map_err(|e| e.to_string())?
    );
    Ok(())
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Err(err) = run(&args) {
        eprintln!("错误：{err}");
        std::process::exit(1);
    }
}
