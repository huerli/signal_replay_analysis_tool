//! Tauri v2 desktop backend: settings persistence, file pickers, background analysis,
//! station lookup, CSV table loading, FullSignalStore, and ReplaySession commands.
mod endpoints;
mod full_signal;
mod replay_store;
mod updater;

use full_signal::{ColumnFilter, FullSignalPage, FullSignalStore};
use replay_store::{ReplaySession, RouteFramePayload, StationFramePayload, TimelineMeta};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use signal_replay_core::{
    code_map, history,
    map_data::{self, StationMapData},
    query_result::{self, QueryResultExportOptions, QueryResultExportStats},
    stations, AnalysisOptions, AnalysisTuning, ConfigStation,
};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, RwLock,
    },
};
use tauri::{AppHandle, Emitter, Manager, State};

#[derive(Default)]
pub struct AppState {
    pub replay: RwLock<Option<Arc<ReplaySession>>>,
    pub full_signal: RwLock<Arc<FullSignalStore>>,
    full_signal_load_id: AtomicU64,
    pub busy: RwLock<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppSettings {
    pub signal_source: String,
    pub log_format: String,
    pub log_path: String,
    pub map_path: String,
    pub station_code: String,
    pub output_path: String,
    pub filter_station_logs: bool,
    pub use_offline_code_map: bool,
    pub cache_path: String,
    pub raw_signal_full_only: bool,
    pub raw_signal_config: String,
    #[serde(default)]
    pub record_source: String,
    pub signal_api_endpoint_key: String,
    pub signal_api_time: String,
    pub signal_api_range_minutes: i64,
    pub signal_api_user: String,
    pub pg_host: String,
    pub pg_port: String,
    pub pg_db: String,
    pub pg_user: String,
    pub route_window: String,
    pub max_depth: String,
    pub signal_timeout: String,
    pub switch_timeout: String,
    pub track_timeout: String,
    pub map_text_size: String,
    pub map_text_visibility_zoom: String,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            signal_source: "signal_api".into(),
            log_format: "auto".into(),
            log_path: String::new(),
            map_path: String::new(),
            station_code: String::new(),
            output_path: "signal_route_output".into(),
            filter_station_logs: true,
            use_offline_code_map: false,
            cache_path: String::new(),
            raw_signal_full_only: false,
            raw_signal_config: String::new(),
            record_source: String::new(),
            signal_api_endpoint_key: "gt_gw".into(),
            signal_api_time: chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
            signal_api_range_minutes: 30,
            signal_api_user: String::new(),
            pg_host: "10.0.1.187".into(),
            pg_port: "5432".into(),
            pg_db: "teee_signal_dc".into(),
            pg_user: "postgres".into(),
            route_window: "300".into(),
            max_depth: "128".into(),
            signal_timeout: "300".into(),
            switch_timeout: "10".into(),
            track_timeout: "600".into(),
            map_text_size: "8".into(),
            map_text_visibility_zoom: "1500".into(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct StationLookupResult {
    pub stations: Vec<stations::Station>,
    pub notice: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct CsvTablePayload {
    pub headers: Vec<String>,
    pub rows: Vec<HashMap<String, String>>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct AnalysisRequest {
    pub signal_source: String,
    pub logs: Vec<String>,
    pub map_dir: String,
    #[serde(default)]
    pub map_subdir: String,
    pub station_code: String,
    pub output_dir: String,
    pub filter_station_logs: bool,
    pub use_offline_code_map: bool,
    pub cache_path: String,
    pub raw_signal_config: String,
    #[serde(default)]
    pub record_source: String,
    pub raw_signal_full_only: bool,
    pub signal_api_url: String,
    pub signal_api_name: String,
    pub signal_api_time: String,
    pub signal_api_range_minutes: i64,
    pub signal_api_user: String,
    pub signal_api_password: String,
    pub pg_host: String,
    pub pg_port: u16,
    pub pg_db: String,
    pub pg_user: String,
    pub pg_password: String,
    pub route_window: i64,
    pub max_route_depth: usize,
    pub signal_open_timeout: i64,
    pub switch_transition_timeout: i64,
    pub track_occupied_timeout: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct AnalysisResponse {
    pub summary: Value,
    pub output_dir: String,
    pub map_file: String,
    pub station_prefix: String,
    pub frames_metric: u64,
    pub routes_metric: u64,
    pub actual_metric: u64,
    pub anomalies_metric: u64,
    pub is_raw_replay: bool,
    pub mapping_only: bool,
    pub mapping_message: String,
    pub map_data: Option<StationMapData>,
    pub map_error: Option<String>,
    pub timeline: Option<TimelineMeta>,
    pub initial_frame: Option<StationFramePayload>,
    pub raw_signal_file: Option<String>,
}

fn settings_file_path() -> PathBuf {
    let base = dirs::config_dir().unwrap_or_else(|| PathBuf::from("."));
    base.join("TEEE")
        .join("SignalRouteAnalyzer")
        .join("settings.json")
}

#[tauri::command]
fn load_settings() -> AppSettings {
    let path = settings_file_path();
    std::fs::read(&path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

#[tauri::command]
fn save_settings(settings: AppSettings) -> Result<(), String> {
    let path = settings_file_path();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let bytes = serde_json::to_vec_pretty(&settings).map_err(|e| e.to_string())?;
    std::fs::write(&path, bytes).map_err(|e| e.to_string())
}

#[tauri::command]
fn detect_log_format(paths: Vec<String>) -> Result<String, String> {
    let path_bufs: Vec<PathBuf> = paths.into_iter().map(PathBuf::from).collect();
    signal_replay_core::detect_replay_log_source(&path_bufs).map_err(|e| e.to_string())
}

#[tauri::command]
fn match_config_stations(config_path: String, map_dir: String) -> Result<Vec<ConfigStation>, String> {
    if config_path.trim().is_empty() {
        return Ok(vec![]);
    }
    let cfg = Path::new(config_path.trim());
    let map = Path::new(map_dir.trim());
    signal_replay_core::config_stations(cfg, map).map_err(|e| e.to_string())
}

#[tauri::command]
async fn lookup_stations(keyword: String) -> Result<StationLookupResult, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let list = stations::lookup(&keyword).map_err(|e| e.to_string())?;
        let notice = if list.len() >= 300 {
            "查询结果过多，仅显示前 300 条".to_owned()
        } else {
            String::new()
        };
        Ok(StationLookupResult {
            stations: list,
            notice,
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn pick_path(
    mode: String,
    current: String,
    window: tauri::Window,
) -> Result<Option<String>, String> {
    let first = current.split(';').next().unwrap_or("").trim();
    let start_dir = if !first.is_empty() {
        let p = Path::new(first);
        if p.is_dir() {
            Some(p.to_path_buf())
        } else {
            p.parent().filter(|pp| pp.is_dir()).map(Path::to_path_buf)
        }
    } else {
        dirs::home_dir()
    };

    #[cfg(target_os = "linux")]
    {
        use gtk::prelude::*;
        let (tx, rx) = std::sync::mpsc::channel::<Option<String>>();
        let win_clone = window.clone();
        window
            .run_on_main_thread(move || {
                let (title, action, accept_label, multi) = match mode.as_str() {
                    "dir" => (
                        "选择输出目录",
                        gtk::FileChooserAction::SelectFolder,
                        "选择",
                        false,
                    ),
                    "map_dir" => (
                        "选择地图文件夹",
                        gtk::FileChooserAction::SelectFolder,
                        "选择",
                        false,
                    ),
                    "log" => (
                        "选择一份或多份信号/TDCS日志",
                        gtk::FileChooserAction::Open,
                        "打开",
                        true,
                    ),
                    "csv" => (
                        "打开全量信号结果",
                        gtk::FileChooserAction::Open,
                        "打开",
                        false,
                    ),
                    "signal_json" => (
                        "选择下载的信号数据文件（*_信号数据.txt / *.json）",
                        gtk::FileChooserAction::Open,
                        "打开",
                        false,
                    ),
                    _ => (
                        "选择码位缓存或 Digit INI",
                        gtk::FileChooserAction::Open,
                        "打开",
                        false,
                    ),
                };

                let parent = win_clone.gtk_window().ok();
                let dialog = gtk::FileChooserDialog::with_buttons(
                    Some(title),
                    parent.as_ref(),
                    action,
                    &[
                        ("取消", gtk::ResponseType::Cancel),
                        (accept_label, gtk::ResponseType::Accept),
                    ],
                );
                dialog.set_modal(true);
                dialog.set_local_only(true);
                dialog.set_select_multiple(multi);
                if let Some(dir) = start_dir {
                    let _ = dialog.set_current_folder(dir);
                }

                let add_filter = |dlg: &gtk::FileChooserDialog, name: &str, patterns: &[&str]| {
                    let filter = gtk::FileFilter::new();
                    filter.set_name(Some(name));
                    for pat in patterns {
                        filter.add_pattern(pat);
                    }
                    dlg.add_filter(filter);
                };
                match mode.as_str() {
                    "log" => {
                        add_filter(&dialog, "日志文件 (*.log, *.txt)", &["*.log", "*.txt", "*.LOG", "*.TXT"]);
                        add_filter(&dialog, "所有文件 (*)", &["*"]);
                    }
                    "csv" => {
                        add_filter(&dialog, "CSV 文件 (*.csv)", &["*.csv", "*.CSV"]);
                        add_filter(&dialog, "所有文件 (*)", &["*"]);
                    }
                    "signal_json" => {
                        add_filter(
                            &dialog,
                            "信号数据文件 (*.txt, *.json)",
                            &["*.txt", "*.json", "*.TXT", "*.JSON"],
                        );
                        add_filter(&dialog, "所有文件 (*)", &["*"]);
                    }
                    "dir" | "map_dir" => {}
                    _ => {
                        add_filter(&dialog, "配置文件 (*.json, *.ini)", &["*.json", "*.ini", "*.JSON", "*.INI"]);
                        add_filter(&dialog, "JSON (*.json)", &["*.json", "*.JSON"]);
                        add_filter(&dialog, "INI (*.ini)", &["*.ini", "*.INI"]);
                        add_filter(&dialog, "所有文件 (*)", &["*"]);
                    }
                }

                let tx_cell = std::cell::RefCell::new(Some(tx));
                dialog.connect_response(move |dlg, response| {
                    let selected = if response == gtk::ResponseType::Accept {
                        if multi {
                            let paths: Vec<String> = dlg
                                .filenames()
                                .into_iter()
                                .map(|p| p.display().to_string())
                                .collect();
                            if paths.is_empty() {
                                None
                            } else {
                                Some(paths.join("; "))
                            }
                        } else {
                            dlg.filename().map(|p| p.display().to_string())
                        }
                    } else {
                        None
                    };
                    dlg.close();
                    if let Some(sender) = tx_cell.borrow_mut().take() {
                        let _ = sender.send(selected);
                    }
                });
                dialog.show();
            })
            .map_err(|e| e.to_string())?;

        return tauri::async_runtime::spawn_blocking(move || rx.recv().ok().flatten())
            .await
            .map_err(|e| e.to_string());
    }

    #[cfg(not(target_os = "linux"))]
    {
        let _ = window;
        tauri::async_runtime::spawn_blocking(move || {
            let mut dialog = rfd::FileDialog::new();
            if let Some(dir) = start_dir {
                dialog = dialog.set_directory(dir);
            }
            match mode.as_str() {
                "dir" => Ok(dialog
                    .set_title("选择输出目录")
                    .pick_folder()
                    .map(|p| p.display().to_string())),
                "map_dir" => Ok(dialog
                    .set_title("选择地图文件夹")
                    .pick_folder()
                    .map(|p| p.display().to_string())),
                "log" => Ok(dialog
                    .set_title("选择一份或多份信号/TDCS日志")
                    .add_filter("日志文件", &["log", "txt"])
                    .add_filter("所有文件", &["*"])
                    .pick_files()
                    .map(|files| {
                        files
                            .into_iter()
                            .map(|p| p.display().to_string())
                            .collect::<Vec<_>>()
                            .join("; ")
                    })),
                "csv" => Ok(dialog
                    .set_title("打开全量信号结果")
                    .add_filter("CSV 文件", &["csv"])
                    .pick_file()
                    .map(|p| p.display().to_string())),
                "signal_json" => Ok(dialog
                    .set_title("选择下载的信号数据文件")
                    .add_filter("信号数据文件", &["txt", "json"])
                    .add_filter("所有文件", &["*"])
                    .pick_file()
                    .map(|p| p.display().to_string())),
                _ => Ok(dialog
                    .set_title("选择码位缓存或 Digit INI")
                    .add_filter("配置文件", &["json", "ini"])
                    .add_filter("JSON", &["json"])
                    .add_filter("INI", &["ini"])
                    .add_filter("所有文件", &["*"])
                    .pick_file()
                    .map(|p| p.display().to_string())),
            }
        })
        .await
        .map_err(|e| e.to_string())?
    }
}

#[tauri::command]
fn open_output_dir(path: String) -> Result<(), String> {
    if path.trim().is_empty() {
        return Ok(());
    }
    #[cfg(target_os = "linux")]
    let mut cmd = {
        let mut c = std::process::Command::new("xdg-open");
        c.arg(&path);
        c
    };
    #[cfg(target_os = "macos")]
    let mut cmd = {
        let mut c = std::process::Command::new("open");
        c.arg(&path);
        c
    };
    #[cfg(target_os = "windows")]
    let mut cmd = {
        let mut c = std::process::Command::new("explorer");
        c.arg(&path);
        c
    };
    cmd.spawn().map_err(|e| e.to_string())?;
    Ok(())
}

#[tauri::command]
async fn load_csv_table(path: String) -> Result<CsvTablePayload, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let p = Path::new(&path);
        if !p.is_file() {
            return Ok(CsvTablePayload {
                headers: vec![],
                rows: vec![],
            });
        }
        let mut rdr = csv::ReaderBuilder::new()
            .flexible(true)
            .from_path(p)
            .map_err(|e| e.to_string())?;
        let headers: Vec<String> = rdr
            .headers()
            .map_err(|e| e.to_string())?
            .iter()
            .enumerate()
            .map(|(i, h)| {
                if i == 0 {
                    h.trim_start_matches('\u{feff}').to_owned()
                } else {
                    h.to_owned()
                }
            })
            .collect();
        let mut rows = Vec::new();
        for rec in rdr.records().flatten() {
            let mut map = HashMap::with_capacity(headers.len());
            for (i, h) in headers.iter().enumerate() {
                map.insert(h.clone(), rec.get(i).unwrap_or("").to_owned());
            }
            rows.push(map);
        }
        Ok(CsvTablePayload { headers, rows })
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn full_signal_load(
    path: String,
    state: State<'_, AppState>,
) -> Result<FullSignalPage, String> {
    let load_id = state.full_signal_load_id.fetch_add(1, Ordering::Relaxed) + 1;
    let mut store = FullSignalStore::default();
    let p = PathBuf::from(&path);
    let loaded = tauri::async_runtime::spawn_blocking(move || {
        store.load_csv(&p).map_err(|e| e.to_string())?;
        let page = store.query("", false, &[], 0, 0);
        Ok::<_, String>((store, page))
    })
    .await
    .map_err(|e| e.to_string())??;
    let mut guard = state.full_signal.write().map_err(|e| e.to_string())?;
    if state.full_signal_load_id.load(Ordering::Relaxed) == load_id {
        *guard = Arc::new(loaded.0);
    }
    Ok(loaded.1)
}

#[tauri::command]
async fn full_signal_query(
    query: String,
    exact: bool,
    filters: Vec<ColumnFilter>,
    page: usize,
    column_page: Option<usize>,
    state: State<'_, AppState>,
) -> Result<FullSignalPage, String> {
    let store = state.full_signal.read().map_err(|e| e.to_string())?.clone();
    tauri::async_runtime::spawn_blocking(move || {
        store.query(&query, exact, &filters, page, column_page.unwrap_or(0))
    })
    .await
    .map_err(|e| e.to_string())
}

#[tauri::command]
async fn get_station_frame(
    index: usize,
    state: State<'_, AppState>,
) -> Result<Option<StationFramePayload>, String> {
    let replay = state.replay.read().map_err(|e| e.to_string())?.clone();
    tauri::async_runtime::spawn_blocking(move || {
        replay.and_then(|session| session.get_station_frame(index))
    })
    .await
    .map_err(|e| e.to_string())
}

#[tauri::command]
async fn get_route_frame(
    row: HashMap<String, String>,
    phase: String,
    current_time: String,
    state: State<'_, AppState>,
) -> Result<Option<RouteFramePayload>, String> {
    let replay = state.replay.read().map_err(|e| e.to_string())?.clone();
    tauri::async_runtime::spawn_blocking(move || {
        replay.map(|session| session.get_route_frame(&row, &phase, &current_time))
    })
    .await
    .map_err(|e| e.to_string())
}

#[tauri::command]
async fn start_analysis(
    req: AnalysisRequest,
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<AnalysisResponse, String> {
    {
        let mut busy = state.busy.write().map_err(|e| e.to_string())?;
        if *busy {
            return Err("分析任务正在运行中，请稍候".into());
        }
        *busy = true;
    }

    let app_handle = app.clone();
    let emit_stage = move |msg: &str| {
        let _ = app_handle.emit("analysis-stage", msg);
    };

    let result = tauri::async_runtime::spawn_blocking(move || -> Result<(AnalysisResponse, Option<ReplaySession>), String> {
        let station = req.station_code.trim().to_owned();
        if station.len() != 7 || !station.bytes().all(|b| b.is_ascii_digit()) {
            return Err("请输入7位数字站码，例如 0923483".into());
        }
        let map_dir = Path::new(req.map_dir.trim());
        if !map_dir.exists() {
            return Err("请选择有效的地图文件夹".into());
        }
        let api_mode = req.signal_source == "signal_api";
        let folder = if api_mode { req.map_subdir.as_str() } else { "" };
        let map_file = signal_replay_core::resolve_endpoint_map(map_dir, folder, &station)
            .map_err(|e| format!("{e:#}"))?;
        let output_dir = PathBuf::from(req.output_dir.trim());
        std::fs::create_dir_all(&output_dir).map_err(|e| e.to_string())?;

        let logs: Vec<PathBuf> = req.logs.iter().map(PathBuf::from).collect();
        let service_logs = matches!(req.signal_source.as_str(), "yd" | "tdcs");
        let record_sources = if service_logs {
            signal_replay_core::service_record_sources(&logs, &req.signal_source)
                .map_err(|e| format!("{e:#}"))?
        } else {
            None
        };
        let source = if record_sources.is_some() { "record" } else { req.signal_source.as_str() };
        let raw_mode = matches!(source, "whole_pack_hex" | "record");
        let local_states = matches!(source, "yd" | "tdcs");
        if let Some(codes) = &record_sources {
            emit_stage(&format!("日志包含 {} 个 Record 源站，正在匹配站码 {station} 的码位…", codes.len()));
        }

        let stage_text = if api_mode {
            "正在根据历史信号键值建立站场拓扑…"
        } else if raw_mode {
            "正在解码原始互通报文并映射站场…"
        } else {
            "正在读取码位表并建立站场拓扑…"
        };
        emit_stage(stage_text);

        let map_devices = map_data::device_metadata(&map_file, &station).unwrap_or_default();
        let tuning = AnalysisTuning {
            route_window: req.route_window.max(1),
            max_route_depth: req.max_route_depth.max(1),
            max_candidates: 500,
            signal_open_timeout: req.signal_open_timeout.max(1),
            switch_transition_timeout: req.switch_transition_timeout.max(1),
        };

        let mut config_path = if raw_mode && !service_logs {
            PathBuf::from(req.raw_signal_config.trim())
        } else {
            PathBuf::from(req.cache_path.trim())
        };

        let mut record_source_filter = if req.signal_source == "record" {
            Some(req.record_source.trim()).filter(|s| !s.is_empty()).map(str::to_owned)
        } else {
            None
        };
        if service_logs && !req.use_offline_code_map {
            emit_stage("正在连接 PostgreSQL 读取码位表…");
            let pg_password = if req.pg_password.is_empty() {
                std::env::var("SIGNAL_PG_PASSWORD").unwrap_or_default()
            } else {
                req.pg_password.clone()
            };
            if pg_password.is_empty() {
                return Err("请输入数据库密码，或设置 SIGNAL_PG_PASSWORD 环境变量".into());
            }
            let pg_cfg = code_map::PgOptions {
                host: req.pg_host.clone(),
                port: req.pg_port,
                database: req.pg_db.clone(),
                user: req.pg_user.clone(),
                password: pg_password,
                ..Default::default()
            };
            if let Some(codes) = &record_sources {
                config_path = output_dir.join("record_code_map.json");
                let previous: Option<Value> = std::fs::File::open(&config_path).ok()
                    .and_then(|file| serde_json::from_reader(file).ok());
                let config = code_map::load_record_pg(&pg_cfg, &station, codes, previous.as_ref())
                    .map_err(|e| format!("数据库原始码位读取失败：{e:#}"))?;
                record_source_filter = config["sourceStaCode"].as_str().map(str::to_owned);
                if let Some(copies) = config["copiedYards"].as_array() {
                    let yards = copies.iter().filter_map(|yard| yard["stationCode"].as_str()).collect::<Vec<_>>();
                    emit_stage(&format!("已加载复制场码位：{}", yards.join("、")));
                }
                let temp = tempfile::NamedTempFile::new_in(&output_dir).map_err(|e| e.to_string())?;
                serde_json::to_writer_pretty(temp.as_file(), &config).map_err(|e| e.to_string())?;
                temp.persist(&config_path).map_err(|e| e.to_string())?;
            } else {
                let cache = code_map::load_pg(&pg_cfg, std::slice::from_ref(&station))
                    .map_err(|e| format!("数据库码位读取失败：{e:#}"))?;
                let cache_out = output_dir.join("code_map_cache.json");
                code_map::save_cache(&cache_out, &cache).map_err(|e| e.to_string())?;
                config_path = cache_out;
            }
        } else if let Some(codes) = &record_sources {
            let bytes = std::fs::read(&config_path).map_err(|e| format!("读取离线码位失败：{e}"))?;
            let config = serde_json::from_slice(bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&bytes))
                .map_err(|e| format!("离线码位 JSON 无效：{e}"))?;
            record_source_filter = Some(code_map::validate_record_map(&config, &station, codes).map_err(|e| e.to_string())?);
        }

        if let Some(code) = &record_source_filter {
            emit_stage(&format!("站码 {station}，只回放源站 {code} 的 Record 报文…"));
        }
        let mut options = AnalysisOptions {
            record_source_filter,
            logs,
            config: config_path,
            output_dir: output_dir.clone(),
            full_only: source == "record" || (raw_mode && req.raw_signal_full_only),
            source_format: source.to_owned(),
            map_devices,
            map_path: Some(map_file.clone()),
            station_code: station.clone(),
            track_occupied_timeout: req.track_occupied_timeout.max(1),
            tuning,
        };

        let mut raw_signal_file: Option<String> = None;
        let analyzed = if api_mode {
            let center_ts = history::parse_local_time(&req.signal_api_time)
                .map_err(|e| format!("开始时间无效：{e}"))?;
            let half_secs = req.signal_api_range_minutes.max(1) * 60;
            let start_ts = center_ts - half_secs;
            let end_ts = center_ts + half_secs;
            let ep = history::Endpoint {
                key: "active".into(),
                map_subdir: Some(req.map_subdir.clone()),
                name: req.signal_api_name.clone(),
                url: req.signal_api_url.trim_end_matches('/').to_owned(),
                username: req.signal_api_user.clone(),
                password: req.signal_api_password.clone(),
            };
            signal_replay_core::clear_outputs(&output_dir).map_err(|e| e.to_string())?;
            emit_stage("正在拉取历史信号回放接口数据…");
            let (mut res, raw_json) = history::fetch_with_raw(&ep, &station, start_ts, end_ts, |_| {})
                .map_err(|e| format!("历史接口拉取失败：{e:#}"))?;
            let raw_path = output_dir.join("history_signal_raw.json");
            if let Ok(bytes) = serde_json::to_vec(&raw_json) {
                if std::fs::write(&raw_path, bytes).is_ok() {
                    raw_signal_file = Some(
                        std::fs::canonicalize(&raw_path)
                            .unwrap_or(raw_path)
                            .display()
                            .to_string(),
                    );
                }
            }
            emit_stage("正在进行站场拓扑与进路生命周期求解…");
            signal_replay_core::routes::augment(&options, &mut res)
                .map_err(|e| format!("进路求解失败：{e:#}"))?;
            signal_replay_core::server_audit::augment(&options, &mut res)
                .map_err(|e| format!("设备超时审计失败：{e:#}"))?;
            history::write_result(&res, &output_dir).map_err(|e| e.to_string())?;
            res
        } else {
            // Optional pre-filtering for large YD/TDCS logs if requested
            if local_states && req.filter_station_logs && !options.logs.is_empty() {
                emit_stage("正在按 7 位站码预筛日志…");
                let filter_dir = output_dir.join(".station_filtered_logs");
                let _ = std::fs::create_dir_all(&filter_dir);
                let mut filtered_logs = Vec::new();
                for (i, log_path) in options.logs.iter().enumerate() {
                    if let Ok(content) = std::fs::read(log_path) {
                        let text = match String::from_utf8(content) {
                            Ok(s) => s,
                            Err(e) => encoding_rs::GB18030.decode(e.as_bytes()).0.into_owned(),
                        };
                        let matched: Vec<&str> = text
                            .lines()
                            .filter(|l| l.contains(&station))
                            .collect();
                        if !matched.is_empty() {
                            let out_p = filter_dir.join(format!("filtered_{i}.log"));
                            if std::fs::write(&out_p, matched.join("\n")).is_ok() {
                                filtered_logs.push(out_p);
                            }
                        }
                    }
                }
                if !filtered_logs.is_empty() {
                    options.logs = filtered_logs;
                }
            }
            signal_replay_core::analyze(&options).map_err(|e| format!("{e:#}"))?
        };

        emit_stage("正在后台载入站场平面图与回放状态快照…");
        let summary = analyzed.summary.clone();
        let mapping_only = summary
            .get("mapping_only")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let mapping_message = summary
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();

        // Compute top 4 metric cards
        let frames_metric = summary
            .get("frames")
            .and_then(Value::as_u64)
            .unwrap_or(analyzed.frames.len() as u64);
        let routes_metric = summary
            .get("routes")
            .and_then(Value::as_u64)
            .or_else(|| summary.get("totals").and_then(|t| t.get("routes")).and_then(Value::as_u64))
            .unwrap_or(0);
        let actual_metric = summary
            .get("actualRoutes")
            .and_then(Value::as_u64)
            .or_else(|| summary.get("actual_routes").and_then(Value::as_u64))
            .unwrap_or(0);
        let anomalies_metric = summary
            .get("anomalies")
            .and_then(Value::as_u64)
            .or_else(|| summary.get("totals").and_then(|t| t.get("anomalies")).and_then(Value::as_u64))
            .unwrap_or(0);

        let first_full_time = analyzed
            .frames
            .iter()
            .find(|f| f.get("kind").and_then(Value::as_str) == Some("full"))
            .and_then(|f| f.get("time").and_then(Value::as_str))
            .map(str::to_owned);
        let frames = analyzed.frames;

        let (map_data_res, map_error, session_opt, timeline_opt, initial_frame) =
            match map_data::load_station_map(&map_file, &station) {
                Ok(md) => {
                    let md_clone = md.clone();
                    match ReplaySession::build(
                        md,
                        &output_dir,
                        frames,
                        first_full_time.as_deref(),
                    ) {
                        Ok((sess, meta)) => {
                            let init_frame = sess.get_station_frame(meta.initial_index);
                            (Some(md_clone), None, Some(sess), Some(meta), init_frame)
                        }
                        Err(e) => (Some(md_clone), Some(e.to_string()), None, None, None),
                    }
                }
                Err(e) => (None, Some(e.to_string()), None, None, None),
            };

        let abs_output = std::fs::canonicalize(&output_dir)
            .unwrap_or(output_dir)
            .display()
            .to_string();

        let response = AnalysisResponse {
            summary,
            output_dir: abs_output,
            map_file: map_file.display().to_string(),
            station_prefix: station,
            frames_metric,
            routes_metric,
            actual_metric,
            anomalies_metric,
            is_raw_replay: raw_mode && !mapping_only,
            mapping_only,
            mapping_message,
            map_data: map_data_res,
            map_error,
            timeline: timeline_opt,
            initial_frame,
            raw_signal_file,
        };
        Ok((response, session_opt))
    })
    .await
    .map_err(|e| e.to_string());

    if let Ok(mut busy) = state.busy.write() {
        *busy = false;
    }

    let (response, session_opt) = result??;
    let previous = {
        let mut replay = state.replay.write().map_err(|e| e.to_string())?;
        std::mem::replace(&mut *replay, session_opt.map(Arc::new))
    };
    if let Some(previous) = previous {
        tauri::async_runtime::spawn_blocking(move || drop(previous));
    }
    Ok(response)
}

#[derive(Debug, Clone, Deserialize)]
pub struct QueryResultExportRequest {
    pub input_path: String,
    pub output_path: String,
    pub station_code: String,
    pub use_offline_code_map: bool,
    pub cache_path: String,
    pub include_unmapped: bool,
    pub pg_host: String,
    pub pg_port: u16,
    pub pg_db: String,
    pub pg_user: String,
    pub pg_password: String,
}

#[tauri::command]
async fn export_query_result(req: QueryResultExportRequest) -> Result<QueryResultExportStats, String> {
    tauri::async_runtime::spawn_blocking(move || -> Result<QueryResultExportStats, String> {
        let input_path = PathBuf::from(req.input_path.trim());
        if !input_path.is_file() {
            return Err("请选择有效的下载信号数据文件".into());
        }
        let output_path = if req.output_path.trim().is_empty() {
            let stem = input_path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("signal");
            input_path
                .parent()
                .unwrap_or_else(|| Path::new("."))
                .join(format!("{stem}_query_result.txt"))
        } else {
            PathBuf::from(req.output_path.trim())
        };
        let station_filter = {
            let s = req.station_code.trim();
            if s.is_empty() {
                None
            } else {
                Some(s.to_owned())
            }
        };
        let stations = if let Some(ref s) = station_filter {
            vec![s.clone()]
        } else {
            query_result::inspect_signal_json_stations(&input_path).map_err(|e| format!("{e:#}"))?
        };
        let code_maps = if req.use_offline_code_map {
            let cache_path = Path::new(req.cache_path.trim());
            if !cache_path.is_file() {
                return Err("请选择有效的离线码位缓存 JSON 文件".into());
            }
            code_map::load_cache(cache_path, &stations).map_err(|e| format!("{e:#}"))?
        } else {
            let pg_password = if req.pg_password.is_empty() {
                std::env::var("SIGNAL_PG_PASSWORD").unwrap_or_default()
            } else {
                req.pg_password.clone()
            };
            if pg_password.is_empty() {
                return Err("请输入数据库密码，或勾选使用离线码位缓存".into());
            }
            let pg_cfg = code_map::PgOptions {
                host: req.pg_host.trim().to_owned(),
                port: req.pg_port,
                database: req.pg_db.trim().to_owned(),
                user: req.pg_user.trim().to_owned(),
                password: pg_password,
                ..Default::default()
            };
            code_map::load_pg(&pg_cfg, &stations).map_err(|e| format!("{e:#}"))?
        };
        query_result::export_signal_json_to_query_result(
            &input_path,
            &output_path,
            &code_maps,
            &QueryResultExportOptions {
                station_code: station_filter,
                include_unmapped: req.include_unmapped,
            },
        )
        .map_err(|e| format!("{e:#}"))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
fn get_app_info() -> Value {
    json!({
        "title": "铁路信号进路分析器",
        "version": env!("CARGO_PKG_VERSION"),
        "now": chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
        "software_rendering": cfg!(target_os = "linux")
            && std::env::var_os("WEBKIT_SKIA_ENABLE_CPU_RENDERING")
                .is_some_and(|value| !value.is_empty() && value != "0"),
    })
}

#[tauri::command]
fn set_window_fullscreen(window: tauri::Window, fullscreen: bool) -> Result<(), String> {
    window.set_fullscreen(fullscreen).map_err(|e| e.to_string())
}

pub fn run() {
    #[cfg(target_os = "linux")]
    if Path::new("/sys/module/nvidia").is_dir() {
        // Apply before WebKit starts. NVIDIA's EGL driver can crash Skia's GPU worker.
        for name in [
            "WEBKIT_SKIA_ENABLE_CPU_RENDERING",
            "WEBKIT_DISABLE_COMPOSITING_MODE",
        ] {
            if std::env::var_os(name).is_none() {
                std::env::set_var(name, "1");
            }
        }
    }
    toolbox_updater::ensure_linux_desktop_icon(
        "signal-route-analyzer",
        "铁路信号进路分析器",
        include_bytes!("../icons/128x128@2x.png"),
    );
    tauri::Builder::default()
        .manage(AppState::default())
        .invoke_handler(tauri::generate_handler![
            get_app_info,
            load_settings,
            save_settings,
            endpoints::get_endpoints,
            endpoints::save_endpoint,
            endpoints::delete_endpoint,
            detect_log_format,
            match_config_stations,
            lookup_stations,
            pick_path,
            open_output_dir,
            load_csv_table,
            full_signal_load,
            full_signal_query,
            get_station_frame,
            get_route_frame,
            start_analysis,
            export_query_result,
            set_window_fullscreen,
            updater::check_update,
            updater::download_update,
            updater::cancel_update,
            updater::install_update,
        ])
        .setup(|app| {
            if let Some(window) = app.get_webview_window("main") {
                if let Some(icon) = app.default_window_icon() {
                    let _ = window.set_icon(icon.clone());
                }
                let _ = window.set_title("铁路信号进路分析器");
            }
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("启动铁路信号进路分析器失败");
}
