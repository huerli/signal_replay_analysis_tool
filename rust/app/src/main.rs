#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]
mod cli;
mod field_titles;
mod fonts;
mod side_ui;
mod station_map;
mod table_ui;
mod theme;
mod update_ui;
use eframe::egui::{self, Color32, RichText};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc, Arc,
    },
    time::{Duration, Instant},
};
const TABS: &[(&str, &str)] = &[
    ("进路分析", "route_events.csv"),
    ("站场平面图", ""),
    ("要素反查", "route_element_index.csv"),
    ("信号事件", "signal_events.csv"),
    ("道岔事件", "switch_events.csv"),
    ("轨道事件", "track_events.csv"),
    ("要素映射", "element_mapping.csv"),
    ("异常检测", "anomalies.csv"),
    ("丢弃消息", "discarded_messages.csv"),
    ("变化包状态", "change_events.csv"),
    ("全量信号状态", "full_signal_by_time.csv"),
    ("运行记录", ""),
];
#[derive(Serialize, Deserialize)]
#[serde(default)]
struct Settings {
    sidebar_width: f32,
    source: usize,
    format: usize,
    logs: String,
    map: String,
    station: String,
    output: String,
    config: String,
    full_only: bool,
    repo: String,
    auto_check_updates: bool,
    offline: bool,
    occupied_timeout: i64,
    tuning: signal_replay_core::AnalysisTuning,
    endpoint: usize,
    start_time: String,
    api_minutes: i64,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            sidebar_width: 454.,
            source: 0,
            format: 0,
            logs: String::new(),
            map: String::new(),
            station: String::new(),
            output: "signal_route_output".into(),
            config: String::new(),
            full_only: false,
            repo: "huerli/signal_replay_analysis_tool".into(),
            auto_check_updates: false,
            offline: true,
            occupied_timeout: 600,
            tuning: signal_replay_core::AnalysisTuning::default(),
            endpoint: 0,
            start_time: current_api_time(),
            api_minutes: 30,
        }
    }
}
enum Event {
    LoadWarning(String),
    ConfigStations(
        (String, String, usize, usize),
        String,
        Result<Vec<signal_replay_core::ConfigStation>, String>,
    ),
    Search(usize, u64, SearchKey, Vec<usize>),
    Stations(
        u64,
        Result<Vec<signal_replay_core::stations::Station>, String>,
    ),
    Loaded(Box<LoadedResults>),
    Csv(usize, Result<Table, String>),
    AnalysisProgress(String),
    Analysis(Result<Box<signal_replay_core::AnalysisResult>, String>),
    Update(Result<Option<signal_updater::UpdateInfo>, String>),
    Download(Result<PathBuf, String>),
}
// Build the full-history navigation index on the loader thread. Installing a
// result in egui must only move ownership, regardless of the number of frames.
struct LoadedResults {
    tables: Vec<Table>,
    replay: ReplayData,
    index: ReplayIndex,
    map: Result<Box<station_map::StationMap>, String>,
}
#[derive(Default, Deserialize)]
#[serde(default)]
struct ReplayData {
    frames: Vec<Value>,
    devices: Vec<Value>,
    summary: Value,
}
impl ReplayData {
    fn read(path: &Path) -> Option<Self> {
        std::fs::read(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
    }
}
impl From<signal_replay_core::AnalysisResult> for ReplayData {
    fn from(result: signal_replay_core::AnalysisResult) -> Self {
        Self {
            frames: result.frames,
            devices: result.devices,
            summary: result.summary,
        }
    }
}
#[derive(Default)]
struct ReplayIndex {
    nodes: Vec<usize>,
    signal_nodes: Vec<usize>,
    changes: Vec<[usize; 3]>,
}
impl ReplayIndex {
    fn build(frames: &[Value]) -> Self {
        let mut index = Self {
            changes: Vec::with_capacity(frames.len()),
            ..Default::default()
        };
        for (i, frame) in frames.iter().enumerate() {
            let changes = frame_changes(frames, i);
            if changes[0] > 0 {
                index.signal_nodes.push(i);
            }
            if i == 0
                || changes.iter().any(|&count| count > 0)
                || frame["anomalies"]
                    .as_array()
                    .is_some_and(|items| !items.is_empty())
            {
                index.nodes.push(i);
            }
            index.changes.push(changes);
        }
        index
    }
}
// Presentation is immutable while dragging or zooming the same replay frame.
// Keep only the current frame so cache memory does not grow with the dataset.
#[derive(Default)]
struct ReplayDetailsCache {
    prepared: Option<PreparedReplayDetails>,
}
impl ReplayDetailsCache {
    fn prepare(&mut self, frame: usize, build: impl FnOnce() -> PreparedReplayDetails) {
        if self
            .prepared
            .as_ref()
            .is_none_or(|details| details.frame != frame)
        {
            self.prepared = Some(build());
        }
    }
    fn invalidate(&mut self) {
        self.prepared = None;
    }
}
struct PreparedReplayDetails {
    frame: usize,
    title: String,
    heading: String,
    time: String,
    node_index: String,
    signal_index: String,
    changed_signals: String,
    snapshots: [String; 4],
    // Station/route mode and playing/end status can change without a frame change.
    statuses: [String; 4],
}
impl PreparedReplayDetails {
    fn build(
        frames: &[Value],
        frame_index: usize,
        nodes: &[usize],
        signal_nodes: &[usize],
        changes: &[[usize; 3]],
        map: &station_map::StationMap,
    ) -> Self {
        let title = map.station_title();
        let node_index = nodes
            .partition_point(|&i| i <= frame_index)
            .saturating_sub(1);
        let current = frames.get(frame_index);
        let signal_changes = changed_devices(frames, frame_index, "signal");
        let changed_signals = format!(
            "本帧变化信号：{}",
            if signal_changes.is_empty() {
                "无信号变化".into()
            } else {
                signal_changes
                    .iter()
                    .map(|id| map.display_name(id))
                    .collect::<Vec<_>>()
                    .join("、")
            }
        );
        let snapshots = [
            ("signal", "signalValueMap"),
            ("switch", "switchValueMap"),
            ("track", "railValueMap"),
            ("occupy", "switchOccupyMap"),
        ]
        .map(|(kind, label)| {
            let mut display_values = std::collections::BTreeMap::<String, String>::new();
            if let Some(frame) = current {
                for (identity, value) in snapshot_entries(frame, kind) {
                    let name = map.display_name(&identity);
                    let name = if display_values
                        .get(&name)
                        .is_some_and(|previous| previous != &value)
                    {
                        format!("{}({})", name, identity.chars().take(9).collect::<String>())
                    } else {
                        name
                    };
                    display_values.insert(name, value);
                }
            }
            let values = display_values
                .into_iter()
                .map(|(name, value)| format!("{name}={value}"))
                .collect::<Vec<_>>();
            format!("{label}: {{{}}}", values.join(", "))
        });
        let mut labels = Vec::new();
        let mut total = 0;
        for (kind, label) in [("signal", "信号"), ("track", "光带"), ("switch", "道岔")] {
            let changes = if kind == "signal" {
                signal_changes.clone()
            } else {
                changed_devices(frames, frame_index, kind)
            };
            for identity in changes {
                total += 1;
                if labels.len() < 8 {
                    let value = current
                        .map(|frame| &frame["states"][format!("{kind}:{identity}")]["code"])
                        .and_then(Value::as_i64);
                    let state = match (kind, value) {
                        ("track", Some(0)) => "空闲".into(),
                        ("track", Some(1)) => "占用".into(),
                        ("track", Some(2)) => "锁闭".into(),
                        ("switch", Some(2)) => "定位".into(),
                        ("switch", Some(3)) => "反位".into(),
                        ("switch", Some(4)) => "转换中".into(),
                        ("signal", Some(1)) => "红灯".into(),
                        ("signal", Some(2)) => "绿灯".into(),
                        ("signal", Some(3)) => "白灯".into(),
                        ("signal", Some(4)) => "蓝灯".into(),
                        (_, Some(value)) => value.to_string(),
                        _ => "未知".into(),
                    };
                    labels.push(format!("{label}{}={state}", map.display_name(&identity)));
                }
            }
        }
        let detail = if labels.is_empty() {
            "无可识别设备".into()
        } else {
            labels.join("、")
        };
        let more = if total > labels.len() {
            format!(" 等{total}项")
        } else {
            String::new()
        };
        let anomalies = current
            .and_then(|frame| frame["anomalies"].as_array())
            .map_or(0, Vec::len);
        let anomaly_text = if anomalies > 0 {
            format!("；异常记录 {anomalies}")
        } else {
            String::new()
        };
        let changes = changes.get(frame_index).copied().unwrap_or([0; 3]);
        let statuses = std::array::from_fn(|variant| {
            let ended = if variant % 2 == 1 {
                "　全站设备回放已结束"
            } else {
                ""
            };
            format!("{}　状态时刻 {}　本帧变化：信号{}、光带{}、道岔{}；{detail}{more}{anomaly_text}　下一帧直接跳至下一次设备变化或异常{ended}",
                if variant < 2 { "全站设备回放" } else { "进路回放" }, current.and_then(|frame| frame["time"].as_str()).unwrap_or("尚无变化时间点"), changes[0], changes[2], changes[1])
        });
        Self {
            frame: frame_index,
            heading: format!(
                "{} · 回放帧 {}/{} · 原始设备状态快照",
                title,
                usize::from(!nodes.is_empty()) + node_index,
                nodes.len()
            ),
            time: format!(
                "状态时刻：{}",
                current
                    .and_then(|frame| frame["time"].as_str())
                    .unwrap_or("")
            ),
            node_index: format!("回放帧索引：{}/{}", node_index + 1, nodes.len()),
            signal_index: format!(
                "信号变化时间点索引：{}/{}",
                signal_nodes.partition_point(|&i| i <= frame_index),
                signal_nodes.len()
            ),
            title,
            changed_signals,
            snapshots,
            statuses,
        }
    }
}
#[derive(Clone, Default, PartialEq, Eq)]
struct SearchKey {
    query: String,
    exact: bool,
    filters: Vec<(usize, String)>,
}
#[derive(Default)]
struct ColumnFilter {
    column: usize,
    selected: String,
    options: Vec<String>,
}
#[derive(Default)]
struct Table {
    headers: Vec<String>,
    rows: Arc<Vec<Vec<String>>>,
    search_cells: Arc<Vec<Vec<String>>>,
    id: u64,
    search_key: Option<SearchKey>,
    filtered: Vec<usize>,
    searching: bool,
    search_token: Arc<AtomicU64>,
    filters: Vec<ColumnFilter>,
    selected: Option<usize>,
}
struct App {
    settings: Settings,
    tx: mpsc::Sender<Event>,
    rx: mpsc::Receiver<Event>,
    busy: bool,
    status: String,
    tab: usize,
    tables: Vec<Table>,
    query: String,
    exact_search: bool,
    matrix_column_page: usize,
    page: usize,
    summary: Value,
    frames: Vec<Value>,
    frame: usize,
    playback_nodes: Vec<usize>,
    signal_playback_nodes: Vec<usize>,
    playback_changes: Vec<[usize; 3]>,
    replay_details_cache: ReplayDetailsCache,
    route_reference_frame: Option<usize>,
    playing: bool,
    tick: Instant,
    map: station_map::StationMap,
    fullscreen: bool,
    history: Vec<String>,
    update: Option<signal_updater::UpdateInfo>,
    update_message: String,
    update_error: bool,
    update_last_check: Option<Instant>,
    update_checked_at: Option<String>,
    downloaded: Option<PathBuf>,
    update_busy: bool,
    show_update: bool,
    map_details: Option<bool>,
    endpoints: Vec<signal_replay_core::history::Endpoint>,
    api_user: String,
    api_password: String,
    pg: signal_replay_core::code_map::PgOptions,
    screenshot_path: Option<PathBuf>,
    screenshot_requested: bool,
    update_ready_file: Option<PathBuf>,
    update_ready_requested: bool,
    station_keyword: String,
    station_query: Option<Instant>,
    station_query_id: u64,
    station_candidates: Vec<signal_replay_core::stations::Station>,
    station_highlight: usize,
    station_ime_active: bool,
    config_station_key: Option<(String, String, usize, usize)>,
}
impl App {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        cc.egui_ctx.set_fonts(fonts::definitions());
        theme::apply(&cc.egui_ctx);
        let mut settings: Settings = cc
            .storage
            .and_then(|s| eframe::get_value(s, "settings"))
            .unwrap_or_default();
        settings.source = settings.source.min(2);
        settings.format = settings.format.min(3);
        settings.api_minutes = settings.api_minutes.clamp(1, 10080);
        if signal_replay_core::history::parse_local_time(&settings.start_time).is_err() {
            settings.start_time = current_api_time();
        }
        let (tx, rx) = mpsc::channel();
        Self {
            settings,
            tx,
            rx,
            busy: false,
            status: std::env::var("SIGNAL_UPDATE_ERROR")
                .map(|e| format!("更新未完成：{e}"))
                .unwrap_or_else(|_| "等待配置".into()),
            tab: 0,
            tables: (0..TABS.len()).map(|_| Table::default()).collect(),
            query: String::new(),
            exact_search: false,
            matrix_column_page: 0,
            page: 0,
            summary: Value::Null,
            frames: vec![],
            frame: 0,
            playback_nodes: Vec::new(),
            signal_playback_nodes: Vec::new(),
            playback_changes: Vec::new(),
            replay_details_cache: ReplayDetailsCache::default(),
            route_reference_frame: None,
            playing: false,
            tick: Instant::now(),
            map: Default::default(),
            fullscreen: false,
            history: vec![std::env::var("SIGNAL_UPDATE_ERROR")
                .map(|e| format!("更新未完成：{e}"))
                .unwrap_or_else(|_| "Rust 原生版本已启动".into())],
            update: None,
            update_message: "点击“检查更新”获取最新正式版本。".into(),
            update_error: false,
            update_last_check: None,
            update_checked_at: None,
            downloaded: None,
            update_busy: false,
            show_update: false,
            map_details: None,
            endpoints: signal_replay_core::history::load_endpoints(None).unwrap_or_default(),
            api_user: String::new(),
            api_password: String::new(),
            pg: signal_replay_core::code_map::PgOptions::default(),
            screenshot_path: std::env::var_os("SIGNAL_REPLAY_SCREENSHOT").map(PathBuf::from),
            screenshot_requested: false,
            update_ready_file: std::env::var_os("SIGNAL_UPDATE_READY_FILE").map(PathBuf::from),
            update_ready_requested: false,
            station_keyword: String::new(),
            station_query: None,
            station_query_id: 0,
            station_candidates: vec![],
            station_highlight: 0,
            station_ime_active: false,
            config_station_key: None,
        }
    }
    fn log(&mut self, s: String) {
        self.status = s.clone();
        self.history.push(s);
    }
    fn check_update(&mut self) {
        if self.update_busy {
            return;
        }
        self.update_last_check = Some(Instant::now());
        self.update_checked_at = Some(current_api_time());
        self.update_message = "正在检查更新…".into();
        self.update_error = false;
        if let Some((owner, repo)) = self.settings.repo.trim().split_once('/') {
            let (owner, repo) = (owner.to_owned(), repo.to_owned());
            self.update = None;
            self.downloaded = None;
            let tx = self.tx.clone();
            self.update_busy = true;
            std::thread::spawn(move || {
                let _ = tx.send(Event::Update(signal_updater::check_latest(
                    &owner,
                    &repo,
                    env!("CARGO_PKG_VERSION"),
                )));
            });
        } else {
            self.update_message = "仓库格式应为 owner/repository".into();
            self.update_error = true;
        }
    }
    fn analyze(&mut self) {
        if self.settings.station.len() != 7
            || !self.settings.station.chars().all(|c| c.is_ascii_digit())
        {
            self.log("请输入7位数字站码，以便匹配地图和接口站场".into());
            return;
        }
        if self.settings.source == 0 {
            let Some(mut endpoint) = self.endpoints.get(self.settings.endpoint).cloned() else {
                self.log("config.ini 中没有可用局点，请配置 [Endpoint:局点名]".into());
                return;
            };
            if !self.api_user.is_empty() {
                endpoint.username = self.api_user.clone();
            }
            if !self.api_password.is_empty() {
                endpoint.password = self.api_password.clone();
            }
            if self.settings.start_time.trim().is_empty() {
                self.settings.start_time = current_api_time();
            }
            let (start, end) = match centered_query_interval(
                &self.settings.start_time,
                self.settings.api_minutes,
                chrono::Utc::now().timestamp(),
            ) {
                Ok(interval) => interval,
                Err(error) => {
                    self.log(error.to_string());
                    return;
                }
            };
            let station = self.settings.station.clone();
            let output = PathBuf::from(&self.settings.output);
            let map_path = PathBuf::from(&self.settings.map);
            let timeout = self.settings.occupied_timeout;
            let tuning = self.settings.tuning.clone();
            let tx = self.tx.clone();
            self.busy = true;
            self.log(format!("正在查询历史信号接口：{}…", endpoint.name));
            std::thread::spawn(move || {
                let result = (|| {
                    let map_path = signal_replay_core::resolve_map_path(&map_path, &station)?;
                    signal_replay_core::clear_outputs(&output)?;
                    let started = Instant::now();
                    let mut result = signal_replay_core::history::fetch_with_progress(
                        &endpoint,
                        &station,
                        start,
                        end,
                        |message| {
                            let _ = tx.send(Event::AnalysisProgress(message));
                        },
                    )?;
                    let options = signal_replay_core::AnalysisOptions {
                        tuning,
                        track_occupied_timeout: timeout,
                        logs: vec![],
                        config: PathBuf::new(),
                        output_dir: output.clone(),
                        full_only: false,
                        source_format: "signal_api".into(),
                        map_devices: vec![],
                        map_path: Some(map_path),
                        station_code: station,
                    };
                    let _ = tx.send(Event::AnalysisProgress("正在分析拓扑进路…".into()));
                    let phase = Instant::now();
                    signal_replay_core::routes::augment(&options, &mut result)?;
                    let _ = tx.send(Event::AnalysisProgress(format!(
                        "拓扑进路分析完成，耗时 {:.1} 秒；正在检测异常…",
                        phase.elapsed().as_secs_f64()
                    )));
                    let phase = Instant::now();
                    signal_replay_core::server_audit::augment(&options, &mut result)?;
                    let _ = tx.send(Event::AnalysisProgress(format!(
                        "异常检测完成，耗时 {:.1} 秒",
                        phase.elapsed().as_secs_f64()
                    )));
                    let _ = tx.send(Event::AnalysisProgress("正在写入分析结果…".into()));
                    signal_replay_core::history::write_result(&result, &output)?;
                    let _ = tx.send(Event::AnalysisProgress(format!(
                        "查询及分析完成，总耗时 {:.1} 秒",
                        started.elapsed().as_secs_f64()
                    )));
                    Ok::<_, anyhow::Error>(Box::new(result))
                })();
                let _ = tx.send(Event::Analysis(result.map_err(|e| format!("{e:#}"))));
            });
            return;
        }
        if self.settings.logs.trim().is_empty() {
            self.log("请选择日志文件和 Digit INI / JSON 配置".into());
            return;
        }
        let mut opts = signal_replay_core::AnalysisOptions {
            tuning: self.settings.tuning.clone(),
            track_occupied_timeout: self.settings.occupied_timeout,
            map_devices: vec![],
            map_path: None,
            station_code: self.settings.station.clone(),
            logs: self
                .settings
                .logs
                .split(';')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(PathBuf::from)
                .collect(),
            config: self.settings.config.clone().into(),
            output_dir: self.settings.output.clone().into(),
            full_only: self.settings.full_only,
            source_format: if self.settings.source == 1 {
                "yd".into()
            } else {
                ["auto", "tdcs", "whole_pack_hex", "record"][self.settings.format].into()
            },
        };
        let map_path = PathBuf::from(&self.settings.map);
        let station = self.settings.station.clone();
        let use_pg = (self.settings.source == 1
            || (self.settings.source == 2 && self.settings.format == 1))
            && !self.settings.offline;
        let pg = self.pg.clone();
        let tx = self.tx.clone();
        self.busy = true;
        self.log("正在后台解码日志并建立回放状态…".into());
        std::thread::spawn(move || {
            if use_pg {
                let result = (|| {
                    let cache =
                        signal_replay_core::code_map::load_pg(&pg, std::slice::from_ref(&station))?;
                    std::fs::create_dir_all(&opts.output_dir)?;
                    let path = opts.output_dir.join("code_map_cache.json");
                    signal_replay_core::code_map::save_cache(&path, &cache)?;
                    Ok::<_, anyhow::Error>(path)
                })();
                match result {
                    Ok(path) => opts.config = path,
                    Err(e) => {
                        let _ = tx.send(Event::Analysis(Err(format!("数据库码位读取失败：{e:#}"))));
                        return;
                    }
                }
            }
            let map_path = match signal_replay_core::resolve_map_path(&map_path, &station) {
                Ok(path) => path,
                Err(error) => {
                    let _ = tx.send(Event::Analysis(Err(error.to_string())));
                    return;
                }
            };
            opts.map_path = Some(map_path.clone());
            opts.map_devices =
                station_map::device_metadata(&map_path, &station).unwrap_or_default();
            let result = signal_replay_core::analyze(&opts)
                .map(Box::new)
                .map_err(|e| format!("{e:#}"));
            let _ = tx.send(Event::Analysis(result));
        });
    }
    fn load_results(&mut self) {
        self.load_results_from(None);
    }
    fn load_results_from(&mut self, analyzed: Option<Box<signal_replay_core::AnalysisResult>>) {
        let root = PathBuf::from(&self.settings.output);
        let map_path = PathBuf::from(&self.settings.map);
        let station = self.settings.station.clone();
        let tx = self.tx.clone();
        self.busy = true;
        self.log("正在后台载入结果与地图…".into());
        std::thread::spawn(move || {
            let tables: Vec<Table> = TABS
                .iter()
                .map(|(_, file)| {
                    if file.is_empty() {
                        Table::default()
                    } else {
                        load_csv(&root.join(file), *file == "full_signal_by_time.csv")
                            .unwrap_or_default()
                    }
                })
                .collect();
            // Analysis already owns the snapshots. Pass them directly to the
            // loader instead of dropping them, rereading replay.json and cloning
            // its entire frames array. Standalone loads deserialize into the same
            // owned payload without a second JSON tree.
            let mut replay = analyzed
                .map(|result| ReplayData::from(*result))
                .or_else(|| ReplayData::read(&root.join("replay.json")))
                .unwrap_or_default();
            if replay.summary.is_null() {
                replay.summary = std::fs::read(root.join("summary.json"))
                    .ok()
                    .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
                    .unwrap_or_default();
            }
            let station = replay.summary["station_prefix"]
                .as_str()
                .filter(|code| !code.is_empty())
                .map(str::to_owned)
                .unwrap_or(station);
            if replay.frames.is_empty() && root.join("frame_state_maps.csv").is_file() {
                match signal_replay_core::history::load_frame_state_maps(
                    &root.join("frame_state_maps.csv"),
                    &station,
                ) {
                    Ok(frames) => replay.frames = frames,
                    Err(error) => {
                        let _ = tx.send(Event::LoadWarning(format!("设备状态载入失败：{error}")));
                    }
                }
            }
            if replay.frames.is_empty() {
                replay.frames = replay_from_events(&tables, &station);
            }
            attach_replay_anomalies(&mut replay.frames, &tables[7], &station);
            let index = ReplayIndex::build(&replay.frames);
            let map_path = if map_path.as_os_str().is_empty() {
                PathBuf::from(replay.summary["map"].as_str().unwrap_or(""))
            } else {
                map_path
            };
            let map = signal_replay_core::resolve_map_path(&map_path, &station)
                .map_err(|error| error.to_string())
                .and_then(|path| station_map::StationMap::load(&path, &station))
                .map(|mut map| {
                    let mut devices = std::mem::take(&mut replay.devices);
                    if let Some(cache) = std::fs::read(root.join("code_map_cache.json"))
                        .ok()
                        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
                    {
                        for (yard, values) in cache.as_object().into_iter().flatten() {
                            if yard.starts_with(&station) {
                                for name in values["12"]
                                    .as_array()
                                    .into_iter()
                                    .flatten()
                                    .filter_map(Value::as_str)
                                {
                                    devices.push(serde_json::json!({"kind":"track", "name":name}));
                                }
                            }
                        }
                    }
                    map.set_configured_devices(&devices);
                    map
                });
            let _ = tx.send(Event::Loaded(Box::new(LoadedResults {
                tables,
                replay,
                index,
                map: map.map(Box::new),
            })));
        });
    }
    fn prepare_replay_details(&mut self) {
        self.replay_details_cache.prepare(self.frame, || {
            PreparedReplayDetails::build(
                &self.frames,
                self.frame,
                &self.playback_nodes,
                &self.signal_playback_nodes,
                &self.playback_changes,
                &self.map,
            )
        });
    }
    fn replay_details(&self, ui: &mut egui::Ui, height: f32) {
        let details = self.replay_details_cache.prepared.as_ref().unwrap();
        ui.heading("信号详情");
        ui.label(RichText::new(&details.heading).color(Color32::from_rgb(105, 127, 151)));
        egui::Frame::group(ui.style())
            .fill(Color32::from_rgb(247, 249, 252))
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("signal_snapshot")
                    .max_height((height - 100.).max(40.))
                    .show(ui, |ui| {
                        if let Some(frame) = self.frames.get(self.frame) {
                            ui.label(&details.time);
                            if let Some(selected) = self.map.selected_details(Some(frame)) {
                                ui.label(format!("选中设备：{}", selected));
                                ui.separator();
                            }
                            ui.label(&details.node_index);
                            ui.label(&details.signal_index);
                            ui.label(&details.changed_signals);
                            ui.add_space(8.);
                            for snapshot in &details.snapshots {
                                ui.add(egui::Label::new(snapshot).wrap().selectable(true));
                                ui.add_space(12.);
                            }
                        } else {
                            ui.label("等待全站回放");
                        }
                    });
            });
    }
    fn replay(&mut self, ui: &mut egui::Ui) {
        self.map.set_text_options(8., 1500.);
        if self.playing && self.tick.elapsed() > Duration::from_millis(800) {
            self.frame = self
                .playback_nodes
                .get(
                    self.playback_nodes
                        .partition_point(|&index| index <= self.frame),
                )
                .copied()
                .unwrap_or_else(|| {
                    self.playing = false;
                    self.frame
                });
            self.tick = Instant::now();
        }
        self.prepare_replay_details();
        let node_index = self
            .playback_nodes
            .partition_point(|&index| index <= self.frame)
            .saturating_sub(1);
        let station_mode = self.route_reference_frame.is_none();
        let narrow = ui.available_width() < 1100.;
        let mut details = self.map_details.unwrap_or(!narrow);
        ui.scope(|ui| {
            ui.spacing_mut().button_padding = egui::vec2(8., 4.);
            ui.spacing_mut().interact_size.y = 28.;
            ui.horizontal_wrapped(|ui| {
                ui.strong(&self.replay_details_cache.prepared.as_ref().unwrap().title)
                    .on_hover_text("红色：占用；紫色：YD进路；绿色：其他信号源进路；灰色：出清");
                ui.label(format!("缩放 {:.0}%", self.map.zoom_percent()));
                if ui.checkbox(&mut details, "信号详情").changed() {
                    self.map_details = Some(details);
                }

                if ui
                    .add_enabled(self.frame > 0, egui::Button::new("前一帧"))
                    .clicked()
                {
                    self.playing = false;
                    self.frame = self
                        .playback_nodes
                        .iter()
                        .copied()
                        .rev()
                        .find(|&index| index < self.frame)
                        .unwrap_or(0);
                }
                if ui
                    .add_enabled(!self.frames.is_empty(), egui::Button::new("当前帧"))
                    .clicked()
                {
                    self.playing = false;
                    if let Some(reference) = self.route_reference_frame {
                        self.frame = reference.min(self.frames.len().saturating_sub(1));
                    }
                }
                if ui
                    .add_enabled(
                        self.frame + 1 < self.frames.len(),
                        egui::Button::new("后一帧"),
                    )
                    .clicked()
                {
                    self.playing = false;
                    if let Some(next) = self
                        .playback_nodes
                        .get(
                            self.playback_nodes
                                .partition_point(|&index| index <= self.frame),
                        )
                        .copied()
                    {
                        self.frame = next;
                    }
                }
                if ui
                    .add_enabled(
                        !self.frames.is_empty() && !station_mode,
                        egui::Button::new(if self.playing && !station_mode {
                            "Ⅱ 暂停播放"
                        } else {
                            "▶ 自动播放"
                        }),
                    )
                    .clicked()
                {
                    self.playing = !self.playing;
                    self.tick = Instant::now();
                }
                if ui
                    .add_enabled(
                        !self.playback_nodes.is_empty(),
                        egui::Button::new(if self.playing && station_mode {
                            "Ⅱ 暂停全站回放"
                        } else {
                            "▶ 全站设备回放"
                        }),
                    )
                    .clicked()
                {
                    if station_mode && self.playing {
                        self.playing = false;
                    } else {
                        self.map.clear_route();
                        self.route_reference_frame = None;
                        if self
                            .playback_nodes
                            .get(
                                self.playback_nodes
                                    .partition_point(|&index| index <= self.frame),
                            )
                            .copied()
                            .is_none()
                        {
                            self.frame = self.playback_nodes.first().copied().unwrap_or(0);
                        }
                        self.playing = true;
                    }
                    self.tick = Instant::now();
                }
                if ui
                    .add_enabled(!station_mode, egui::Button::new("适配进路"))
                    .clicked()
                {
                    self.map.fit_route();
                }
                if ui.button("全站视图").clicked() {
                    self.map.reset();
                }
            });
        });
        self.prepare_replay_details();
        let height = (ui.available_height() - 64.).max(80.);
        let detail_width = if details && !narrow { 300. } else { 0. };
        ui.horizontal_top(|ui| {
            let map_width =
                (ui.available_width() - detail_width - if detail_width > 0. { 10. } else { 0. })
                    .max(100.);
            ui.allocate_ui(egui::vec2(map_width, height), |ui| {
                self.map.show(ui, self.frames.get(self.frame), self.frame);
            });
            if detail_width > 0. {
                egui::Frame::group(ui.style())
                    .fill(Color32::WHITE)
                    .corner_radius(10)
                    .inner_margin(10.)
                    .show(ui, |ui| {
                        ui.vertical(|ui| {
                            ui.set_width(detail_width - 22.);
                            ui.set_max_width(detail_width - 22.);
                            ui.set_min_height(height - 22.);
                            self.replay_details(ui, height);
                        });
                    });
            }
        });
        if details && narrow {
            let mut open = true;
            egui::Window::new("信号详情")
                .open(&mut open)
                .default_width(300.)
                .show(ui.ctx(), |ui| {
                    self.replay_details(ui, 360.);
                });
            if !open {
                self.map_details = Some(false);
            }
        }
        ui.horizontal(|ui| {
            ui.spacing_mut().interact_size.y = 18.;
            ui.visuals_mut().widgets.inactive.corner_radius = egui::CornerRadius::same(2);
            ui.visuals_mut().widgets.inactive.bg_fill = Color32::from_rgb(250, 251, 252);
            ui.visuals_mut().widgets.inactive.fg_stroke =
                egui::Stroke::new(1.0_f32, Color32::from_rgb(159, 170, 182));
            ui.visuals_mut().widgets.hovered.corner_radius = egui::CornerRadius::same(2);
            ui.visuals_mut().widgets.hovered.expansion = 0.;
            ui.visuals_mut().widgets.active.corner_radius = egui::CornerRadius::same(2);
            ui.visuals_mut().widgets.active.expansion = 0.;
            ui.label(RichText::new("变化时间点").color(Color32::from_rgb(105, 127, 151)));
            ui.spacing_mut().slider_width = (ui.available_width() - 310.).max(60.);
            if !self.frames.is_empty() {
                let mut position = node_index;
                if ui
                    .add(
                        egui::Slider::new(
                            &mut position,
                            0..=self.playback_nodes.len().saturating_sub(1),
                        )
                        .show_value(false)
                        .handle_shape(egui::style::HandleShape::Rect { aspect_ratio: 0.7 }),
                    )
                    .on_hover_text("拖动或使用方向键选择一个设备变化时间点")
                    .changed()
                {
                    self.playing = false;
                    if let Some(&index) = self.playback_nodes.get(position) {
                        self.frame = index;
                    }
                }
                ui.label(format!("{}/{}", position + 1, self.playback_nodes.len()));
                ui.label(self.frames[self.frame]["time"].as_str().unwrap_or(""));
            } else {
                let mut empty_position = 0.;
                ui.add_enabled(
                    false,
                    egui::Slider::new(&mut empty_position, 0.0..=1.0)
                        .show_value(false)
                        .handle_shape(egui::style::HandleShape::Rect { aspect_ratio: 0.7 }),
                );
                ui.label("0/0");
                ui.label("尚无变化时间点");
            }
        });
        self.prepare_replay_details();
        let ended = !self.frames.is_empty()
            && self
                .playback_nodes
                .partition_point(|&index| index <= self.frame)
                == self.playback_nodes.len()
            && !self.playing;
        let status = &self
            .replay_details_cache
            .prepared
            .as_ref()
            .unwrap()
            .statuses[usize::from(!station_mode) * 2 + usize::from(ended)];
        ui.add(
            egui::Label::new(RichText::new(status).color(Color32::from_rgb(105, 127, 151)))
                .truncate(),
        )
        .on_hover_text(status);
    }
}
impl eframe::App for App {
    fn clear_color(&self, _: &egui::Visuals) -> [f32; 4] {
        // Panel rounding and content overflow can leave narrow uncovered gaps.
        // Keep the native framebuffer consistent with the desktop surface.
        Color32::from_rgb(243, 246, 250).to_normalized_gamma_f32()
    }
    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, "settings", &self.settings);
    }
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        while let Ok(event) = self.rx.try_recv() {
            match event {
                Event::AnalysisProgress(message) => self.log(message),
                Event::LoadWarning(message) => self.log(message),
                Event::ConfigStations(key, previous_station, result) => {
                    let current = (
                        self.settings.config.clone(),
                        self.settings.map.clone(),
                        self.settings.source,
                        self.settings.format,
                    );
                    if key == current && self.settings.station == previous_station {
                        if let Ok(stations) = result {
                            if stations.len() == 1 {
                                let station = &stations[0];
                                self.settings.station = station.station_code.clone();
                                self.station_keyword = station.name.clone();
                                self.station_query_id += 1;
                                self.station_query = None;
                                self.station_candidates.clear();
                                self.log(format!(
                                    "已按信号配置匹配站场：{}（{}）",
                                    station.name, station.station_code
                                ));
                            }
                        }
                    }
                }
                Event::Search(tab, id, key, indices) => {
                    let table = &mut self.tables[tab];
                    if table.id == id && table.search_key.as_ref() == Some(&key) {
                        table.filtered = indices;
                        table.searching = false;
                    }
                }
                Event::Stations(id, result) => {
                    if id == self.station_query_id {
                        match result {
                            Ok(stations) => {
                                self.station_candidates = stations;
                                self.station_highlight = 0;
                                if !self.station_ime_active
                                    && !self.station_candidates.is_empty()
                                    && ctx.memory(|memory| {
                                        memory.has_focus(egui::Id::new("station_search_edit"))
                                    })
                                {
                                    ctx.memory_mut(|memory| {
                                        memory.open_popup(egui::Id::new("station_suggestions"))
                                    });
                                }
                            }
                            Err(e) => self.history.push(format!("站场查询失败：{e}")),
                        }
                    }
                }
                Event::Csv(tab, result) => {
                    self.busy = false;
                    match result {
                        Ok(t) => self.tables[tab] = t,
                        Err(e) => self.log(e),
                    }
                }
                Event::Loaded(loaded) => {
                    let LoadedResults {
                        tables,
                        replay,
                        index,
                        map,
                    } = *loaded;
                    self.busy = false;
                    // Releasing millions of JSON allocations also takes time.
                    // Retire the previous dataset off the UI thread.
                    let retired = (
                        std::mem::replace(&mut self.tables, tables),
                        std::mem::replace(&mut self.frames, replay.frames),
                        std::mem::take(&mut self.map),
                    );
                    std::thread::spawn(move || drop(retired));
                    self.replay_details_cache.invalidate();
                    self.summary = replay.summary;
                    self.playing = false;
                    self.route_reference_frame = None;
                    self.playback_nodes = index.nodes;
                    self.signal_playback_nodes = index.signal_nodes;
                    self.playback_changes = index.changes;
                    self.frame = std::env::args()
                        .collect::<Vec<_>>()
                        .windows(2)
                        .find(|pair| pair[0] == "--frame")
                        .and_then(|pair| pair[1].parse::<usize>().ok())
                        .unwrap_or(0)
                        .min(self.frames.len().saturating_sub(1));
                    self.tab = std::env::args()
                        .collect::<Vec<_>>()
                        .windows(2)
                        .find(|pair| pair[0] == "--tab")
                        .and_then(|pair| pair[1].parse::<usize>().ok())
                        .unwrap_or_else(|| {
                            if !self.summary["raw_signal_summary"].is_null()
                                || self.frames.first().is_some_and(|frame| {
                                    matches!(
                                        frame["sourceFormat"].as_str(),
                                        Some("record" | "whole_pack_hex")
                                    )
                                })
                            {
                                1
                            } else {
                                0
                            }
                        })
                        .min(TABS.len() - 1);
                    let map_status = match map {
                        Ok(map) => {
                            self.map = *map;
                            "结果加载完成".to_owned()
                        }
                        Err(e) => {
                            self.map = Default::default();
                            format!("结果已加载，平面图载入失败：{e}")
                        }
                    };
                    self.log(map_status);
                }
                Event::Analysis(result) => {
                    self.busy = false;
                    match result {
                        Ok(result) => {
                            self.log("分析完成，结果已写入输出目录".into());
                            self.load_results_from(Some(result));
                        }
                        Err(e) => self.log(format!("分析失败：{e}")),
                    }
                }
                Event::Update(result) => {
                    self.update_busy = false;
                    self.update_checked_at = Some(current_api_time());
                    match result {
                        Ok(info) => {
                            self.update_message = match &info {
                                Some(info) if info.newer => info
                                    .download_issue
                                    .clone()
                                    .unwrap_or_else(|| "发现新版本，可下载并安装。".into()),
                                Some(_) => "当前已是最新版本".into(),
                                None => "暂未找到公开的正式版本。".into(),
                            };
                            if info.as_ref().is_some_and(|info| info.newer)
                                && self.settings.auto_check_updates
                            {
                                self.show_update = true;
                            }
                            self.update = info;
                        }
                        Err(error) => {
                            self.update_message = error;
                            self.update_error = true;
                        }
                    }
                }
                Event::Download(r) => {
                    self.update_busy = false;
                    match r {
                        Ok(p) => {
                            self.downloaded = Some(p);
                            self.update_message = "更新包已校验，点击安装并重启完成升级。".into();
                        }
                        Err(e) => {
                            self.update_message = format!("下载更新失败：{e}");
                            self.update_error = true;
                        }
                    }
                }
            }
        }
        if let Some(path) = &self.screenshot_path {
            for event in ctx.input(|i| i.events.clone()) {
                if let egui::Event::Screenshot { image, .. } = event {
                    let bytes: Vec<u8> = image.pixels.iter().flat_map(|p| p.to_array()).collect();
                    if let Some(image) = image::RgbaImage::from_raw(
                        image.size[0] as u32,
                        image.size[1] as u32,
                        bytes,
                    ) {
                        let _ = image.save(path);
                    }
                }
            }
        }
        if self.screenshot_path.is_some() && !self.screenshot_requested && !self.busy {
            if let Some(size) = screenshot_viewport_size().filter(|size| {
                (ctx.screen_rect().width() - size[0]).abs() > 2.
                    || (ctx.screen_rect().height() - size[1]).abs() > 2.
            }) {
                ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(egui::vec2(
                    size[0], size[1],
                )));
                ctx.request_repaint();
            } else {
                self.screenshot_requested = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(Default::default()));
            }
        }
        if self.settings.auto_check_updates
            && !self.update_busy
            && self
                .update_last_check
                .is_none_or(|at| at.elapsed() >= Duration::from_secs(6 * 60 * 60))
        {
            self.check_update();
        }
        if self
            .station_query
            .is_some_and(|t| t.elapsed() > Duration::from_millis(300))
        {
            self.station_query = None;
            let id = self.station_query_id;
            let keyword = self.station_keyword.clone();
            let tx = self.tx.clone();
            std::thread::spawn(move || {
                let result =
                    signal_replay_core::stations::lookup(&keyword).map_err(|e| e.to_string());
                let _ = tx.send(Event::Stations(id, result));
            });
        }
        if self.playing || self.busy || self.update_busy || self.tables.iter().any(|t| t.searching)
        {
            ctx.request_repaint_after(Duration::from_millis(100));
        } else {
            ctx.request_repaint_after(Duration::from_millis(500));
        }
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.fullscreen = false;
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(false));
        }
        let compact = ctx.screen_rect().height() < 850. || ctx.screen_rect().width() < 1280.;
        if !self.fullscreen {
            egui::TopBottomPanel::top("brand")
                .exact_height(if compact { 36. } else { 64. })
                .frame(
                    egui::Frame::NONE
                        .fill(Color32::from_rgb(15, 39, 68))
                        .inner_margin(egui::Margin {
                            left: 24,
                            right: 16,
                            top: if compact { 4 } else { 8 },
                            bottom: if compact { 4 } else { 8 },
                        }),
                )
                .show(ctx, |ui| {
                    ui.spacing_mut().item_spacing.x = 8.;
                    ui.spacing_mut().interact_size.y = if compact { 24. } else { 30. };
                    ui.spacing_mut().button_padding = egui::vec2(10., 3.);
                    ui.horizontal_centered(|ui| {
                        let icon_size = if compact { 26. } else { 36. };
                        let (icon, _) = ui.allocate_exact_size(
                            egui::vec2(icon_size, icon_size),
                            egui::Sense::hover(),
                        );
                        ui.painter()
                            .rect_filled(icon, 7., Color32::from_rgb(17, 165, 169));
                        ui.painter().text(
                            icon.center(),
                            egui::Align2::CENTER_CENTER,
                            "路",
                            egui::FontId::proportional(if compact { 16. } else { 20. }),
                            Color32::WHITE,
                        );
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 2.;
                            ui.label(
                                RichText::new("铁路信号进路分析器")
                                    .size(if compact { 16. } else { 20. })
                                    .strong()
                                    .color(Color32::WHITE),
                            );
                            if !compact {
                                ui.label(
                                    RichText::new("日志状态检测 · 站场拓扑求解 · 轨道占用验证")
                                        .size(11.)
                                        .color(Color32::from_rgb(171, 193, 213)),
                                );
                            }
                        });
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let ready = !self.frames.is_empty();
                            let label = if self.busy {
                                "正在分析"
                            } else if ready {
                                "分析完成"
                            } else {
                                "等待配置"
                            };
                            egui::Frame::NONE
                                .fill(if ready && !self.busy {
                                    Color32::from_rgb(22, 96, 69)
                                } else {
                                    Color32::from_rgb(26, 61, 89)
                                })
                                .stroke(egui::Stroke::new(1.0_f32, Color32::from_rgb(47, 87, 117)))
                                .corner_radius(12)
                                .inner_margin(egui::Margin::symmetric(10, 3))
                                .show(ui, |ui| {
                                    ui.add_sized(
                                        [56., if compact { 20. } else { 24. }],
                                        egui::Label::new(
                                            RichText::new(label).size(12.).color(Color32::WHITE),
                                        )
                                        .sense(egui::Sense::hover()),
                                    );
                                });
                            if ui
                                .add_enabled(
                                    !self.update_busy,
                                    egui::Button::new(
                                        RichText::new("检查更新").size(12.).color(Color32::WHITE),
                                    )
                                    .fill(Color32::from_rgb(26, 61, 89))
                                    .stroke(egui::Stroke::new(
                                        1.0_f32,
                                        Color32::from_rgb(47, 87, 117),
                                    ))
                                    .corner_radius(12)
                                    .min_size(egui::vec2(76., if compact { 26. } else { 30. })),
                                )
                                .on_hover_text("检查最新正式版")
                                .clicked()
                            {
                                self.show_update = true;
                                self.check_update();
                            }
                        });
                    });
                });
        }
        if !self.fullscreen {
            self.side(ctx);
        }
        egui::CentralPanel::default()
            .frame(
                egui::Frame::NONE
                    .fill(Color32::from_rgb(243, 246, 250))
                    .inner_margin(egui::Margin {
                        left: if self.fullscreen { 16 } else { 0 },
                        right: 16,
                        top: 8,
                        bottom: 12,
                    }),
            )
            .show(ctx, |ui| {
                if !self.fullscreen {
                    ui.columns(4, |cols| {
                        for (i, title) in
                            ["有效日志帧", "信号开放进路", "有轨道占用证据", "检测异常"]
                                .iter()
                                .enumerate()
                        {
                            egui::Frame::group(cols[i].style())
                                .fill(Color32::WHITE)
                                .corner_radius(10)
                                .inner_margin(egui::Margin::symmetric(10, 5))
                                .stroke(egui::Stroke::new(
                                    1.0_f32,
                                    Color32::from_rgb(220, 230, 241),
                                ))
                                .show(&mut cols[i], |ui| {
                                    let (rect, _) = ui.allocate_exact_size(
                                        egui::vec2(ui.available_width(), 20.),
                                        egui::Sense::hover(),
                                    );
                                    let n = if i == 0 {
                                        self.frames.len()
                                    } else if i == 3 {
                                        self.tables[7].rows.len()
                                    } else {
                                        if i == 2 {
                                            self.summary["actualRoutes"]
                                                .as_u64()
                                                .or_else(|| self.summary["actual_routes"].as_u64())
                                                .unwrap_or_else(|| {
                                                    self.summary["stations"]
                                                        .as_object()
                                                        .into_iter()
                                                        .flatten()
                                                        .filter_map(|(_, station)| {
                                                            station["actual_routes"].as_u64()
                                                        })
                                                        .sum()
                                                })
                                                as usize
                                        } else {
                                            self.tables[0].rows.len()
                                        }
                                    };
                                    let value = if self.frames.is_empty() {
                                        "—".to_owned()
                                    } else {
                                        n.to_string()
                                    };
                                    let value_galley = ui.painter().layout_no_wrap(
                                        value.clone(),
                                        egui::FontId::proportional(17.),
                                        Color32::from_rgb(8, 42, 68),
                                    );
                                    let value_pos = egui::pos2(
                                        rect.right() - 14. - value_galley.size().x,
                                        rect.center().y - value_galley.size().y / 2.,
                                    );
                                    let title_rect = egui::Rect::from_min_max(
                                        rect.min,
                                        egui::pos2(
                                            (value_pos.x - 8.).max(rect.left()),
                                            rect.bottom(),
                                        ),
                                    );
                                    ui.allocate_new_ui(
                                        egui::UiBuilder::new().max_rect(title_rect),
                                        |ui| {
                                            ui.add_sized(
                                                title_rect.size(),
                                                egui::Label::new(
                                                    RichText::new(*title)
                                                        .size(12.)
                                                        .color(Color32::from_rgb(101, 124, 151)),
                                                )
                                                .truncate(),
                                            );
                                        },
                                    );
                                    ui.painter().galley(
                                        value_pos,
                                        value_galley,
                                        Color32::from_rgb(8, 42, 68),
                                    );
                                    let colors = [
                                        Color32::from_rgb(20, 144, 174),
                                        Color32::from_rgb(14, 166, 168),
                                        Color32::from_rgb(36, 151, 68),
                                        Color32::from_rgb(233, 117, 95),
                                    ];
                                    ui.painter().circle_filled(
                                        egui::pos2(rect.right() - 3., rect.center().y),
                                        3.,
                                        colors[i],
                                    );
                                    ui.interact(
                                        rect,
                                        ui.id().with(("metric", i)),
                                        egui::Sense::hover(),
                                    )
                                    .on_hover_text(format!("{title}：{value}"));
                                });
                        }
                    });
                }
                ui.add_space(0.);
                egui::Frame::NONE
                    .fill(Color32::WHITE)
                    .corner_radius(10)
                    .inner_margin(egui::Margin::symmetric(16, 12))
                    .stroke(egui::Stroke::new(1.0_f32, Color32::from_rgb(220, 230, 241)))
                    .show(ui, |ui| {
                        ui.set_min_height(ui.available_height() - 2.);
                        ui.horizontal_wrapped(|ui| {
                            ui.label(RichText::new("分析结果").size(16.).strong());
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui
                                        .add_enabled(
                                            !self.summary.is_null(),
                                            egui::Button::new("打开输出目录")
                                                .min_size(egui::vec2(128., 36.)),
                                        )
                                        .clicked()
                                    {
                                        open_folder(&self.settings.output);
                                    }
                                    if ui
                                        .add_sized([102., 36.], egui::Button::new("全屏展示"))
                                        .clicked()
                                    {
                                        self.fullscreen = !self.fullscreen;
                                        ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(
                                            self.fullscreen,
                                        ));
                                    }
                                },
                            );
                        });
                        ui.scope(|ui| {
                            // Keep the scrollbar quiet without changing the tab text or other controls.
                            ui.spacing_mut().scroll.bar_width = 4.;
                            ui.spacing_mut().scroll.bar_inner_margin = 2.;
                            ui.spacing_mut().scroll.bar_outer_margin = 0.;
                            egui::ScrollArea::horizontal()
                                .id_salt("result_tabs")
                                .scroll_bar_visibility(
                                    egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded,
                                )
                                .auto_shrink([false, true])
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 0.;
                                        for (i, (name, _)) in TABS.iter().enumerate() {
                                            let selected = self.tab == i;
                                            let response = ui.add_sized(
                                                [112., 39.],
                                                egui::Button::new(RichText::new(*name).color(
                                                    if selected {
                                                        Color32::from_rgb(8, 127, 128)
                                                    } else {
                                                        Color32::from_rgb(100, 116, 139)
                                                    },
                                                ))
                                                .fill(Color32::TRANSPARENT)
                                                .stroke(egui::Stroke::NONE)
                                                .corner_radius(0),
                                            );
                                            if selected {
                                                ui.painter().line_segment(
                                                    [
                                                        response.rect.left_bottom(),
                                                        response.rect.right_bottom(),
                                                    ],
                                                    egui::Stroke::new(
                                                        3.0_f32,
                                                        Color32::from_rgb(19, 166, 166),
                                                    ),
                                                );
                                            }
                                            if response.clicked() {
                                                self.tab = i;
                                                self.page = 0;
                                                self.query.clear();
                                            }
                                            if selected
                                                && ui.input(|input| {
                                                    input.key_pressed(egui::Key::Tab)
                                                })
                                            {
                                                response.scroll_to_me(Some(egui::Align::Center));
                                            }
                                        }
                                    });
                                });
                        });
                        ui.add_space(6.);
                        if self.tab == 1 {
                            self.replay(ui);
                        } else if self.tab == 11 {
                            egui::ScrollArea::vertical().show(ui, |ui| {
                                for line in &self.history {
                                    ui.label(line);
                                }
                            });
                        } else {
                            self.table(ui);
                        }
                    });
            });
        self.update_window(ctx);
        let key = (
            self.settings.config.clone(),
            self.settings.map.clone(),
            self.settings.source,
            self.settings.format,
        );
        if self.config_station_key.as_ref() != Some(&key) {
            self.config_station_key = Some(key.clone());
            if self.settings.source == 2
                && matches!(self.settings.format, 0 | 2 | 3)
                && Path::new(&self.settings.config).is_file()
            {
                let previous_station = self.settings.station.clone();
                let tx = self.tx.clone();
                std::thread::spawn(move || {
                    let result =
                        signal_replay_core::config_stations(Path::new(&key.0), Path::new(&key.1))
                            .map_err(|error| error.to_string());
                    let _ = tx.send(Event::ConfigStations(key, previous_station, result));
                });
            }
        }
        anchor_input_method(ctx);
        if self.update_ready_file.is_some() {
            if !self.update_ready_requested {
                self.update_ready_requested = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(Default::default()));
                ctx.request_repaint();
            } else if ctx.input(|input| {
                input
                    .events
                    .iter()
                    .any(|event| matches!(event, egui::Event::Screenshot { .. }))
            }) {
                // The screenshot event is delivered only after the renderer has
                // completed a frame; initializing the window alone is insufficient.
                if let Some(path) = self.update_ready_file.take() {
                    if let Err(error) = std::fs::write(path, b"ready") {
                        self.log(format!("无法确认更新启动状态：{error}"));
                    }
                }
            }
        }
    }
}
fn current_api_time() -> String {
    chrono::Utc::now()
        .with_timezone(&chrono::FixedOffset::east_opt(28800).unwrap())
        .format("%Y-%m-%d %H:%M:%S")
        .to_string()
}

fn centered_query_interval(time: &str, minutes: i64, now: i64) -> anyhow::Result<(i64, i64)> {
    anyhow::ensure!(
        (1..=10080).contains(&minutes),
        "时间范围应为 1–10080 分钟（中心时间前后各取）"
    );
    let center = if time.trim().is_empty() {
        now
    } else {
        signal_replay_core::history::parse_local_time(time)?
    };
    let radius = minutes * 60;
    Ok((center - radius, center + radius))
}

// Some native IME backends anchor candidates to the supplied input rectangle.
// Use the caret rather than the editor's layout extent (which can span a panel).
fn anchor_input_method(ctx: &egui::Context) {
    let caret = ctx.output_mut(|output| {
        let ime = output.ime.as_mut()?;
        ime.rect = ime.cursor_rect;
        Some(ime.cursor_rect)
    });
    if let Some(caret) = caret {
        ctx.send_viewport_cmd(egui::ViewportCommand::IMERect(caret));
    }
}

fn replay_from_events(tables: &[Table], station: &str) -> Vec<Value> {
    let mut events = std::collections::BTreeMap::<String, Vec<(String, Value)>>::new();
    for (tab, kind) in [(3, "signal"), (4, "switch"), (5, "track")] {
        let Some(table) = tables.get(tab) else {
            continue;
        };
        let column = |name: &str| table.headers.iter().position(|header| header == name);
        let (Some(time_column), Some(value_column)) = (column("time"), column("new_value")) else {
            continue;
        };
        for row in table.rows.iter() {
            let cell = |name: &str| {
                column(name)
                    .and_then(|column| row.get(column))
                    .map(String::as_str)
                    .unwrap_or("")
            };
            if !cell("station_code").is_empty() && !cell("station_code").starts_with(station) {
                continue;
            }
            let Some(time) = row.get(time_column).filter(|time| !time.is_empty()) else {
                continue;
            };
            let Some(value) = row
                .get(value_column)
                .and_then(|value| value.parse::<i64>().ok())
            else {
                continue;
            };
            let identity = if !cell("object_code").is_empty() {
                cell("object_code").to_owned()
            } else if !cell("object_name").is_empty() && !cell("station_code").is_empty() {
                format!("{}|{}", cell("station_code"), cell("object_name"))
            } else {
                cell("object_name").to_owned()
            };
            if !identity.is_empty() {
                events.entry(time.clone()).or_default().push((
                    format!("{kind}:{identity}"),
                    serde_json::json!({"code":value}),
                ));
            }
        }
    }
    let mut states = serde_json::Map::new();
    events.into_iter().map(|(time, changes)| {
        states.extend(changes);
        serde_json::json!({"time":time, "stationCode":station, "sourceFormat":"events", "states":states.clone()})
    }).collect()
}

fn attach_replay_anomalies(frames: &mut Vec<Value>, table: &Table, station: &str) {
    let Some(time_column) = table.headers.iter().position(|header| header == "time") else {
        return;
    };
    let station_column = table
        .headers
        .iter()
        .position(|header| header == "station_code");
    frames.sort_by(|a, b| a["time"].as_str().cmp(&b["time"].as_str()));
    for row in table.rows.iter() {
        let Some(time) = row.get(time_column).filter(|time| !time.is_empty()) else {
            continue;
        };
        if station_column
            .and_then(|column| row.get(column))
            .is_some_and(|code| !code.is_empty() && !code.starts_with(station))
        {
            continue;
        }
        let index =
            match frames.binary_search_by(|frame| frame["time"].as_str().unwrap_or("").cmp(time)) {
                Ok(index) => index,
                Err(index) if index > 0 => {
                    let mut frame = frames[index - 1].clone();
                    frame["time"] = Value::String(time.clone());
                    frame["anomalies"] = serde_json::json!([]);
                    frames.insert(index, frame);
                    index
                }
                _ => continue,
            };
        // replay.json already contains richer anomaly objects; avoid duplicating exports.
        if frames[index]["anomalies"].as_array().is_some_and(|items| {
            items
                .iter()
                .any(|item| item.get("category").is_some() && item.get("object_name").is_none())
        }) {
            continue;
        }
        let item = Value::Object(
            table
                .headers
                .iter()
                .cloned()
                .zip(row.iter().cloned().map(Value::String))
                .collect(),
        );
        if !frames[index]["anomalies"].is_array() {
            frames[index]["anomalies"] = serde_json::json!([]);
        }
        let items = frames[index]["anomalies"].as_array_mut().unwrap();
        if !items.contains(&item) {
            items.push(item);
        }
    }
}

fn snapshot_entries(frame: &Value, kind: &str) -> Vec<(String, String)> {
    let prefix = if kind == "occupy" { "switch" } else { kind };
    frame["states"]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(id, state)| {
            let name = id.strip_prefix(&format!("{prefix}:"))?;
            let value = &state[if kind == "occupy" { "occupy" } else { "code" }];
            if kind == "occupy" && value.is_null() {
                return None;
            }
            Some((
                name.to_owned(),
                value
                    .as_i64()
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| "未知".into()),
            ))
        })
        .collect()
}
fn changed_devices(frames: &[Value], index: usize, kind: &str) -> Vec<String> {
    let Some(current) = frames.get(index) else {
        return vec![];
    };
    current["states"]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(id, state)| {
            let name = id.strip_prefix(&format!("{kind}:"))?;
            (index == 0 || frames[index - 1]["states"][id] != *state).then(|| name.to_owned())
        })
        .collect()
}
#[cfg(test)]
fn playback_nodes(frames: &[Value]) -> Vec<usize> {
    (0..frames.len())
        .filter(|&index| {
            index == 0
                || frame_changes(frames, index).iter().any(|&count| count > 0)
                || frames[index]["anomalies"]
                    .as_array()
                    .is_some_and(|items| !items.is_empty())
        })
        .collect()
}
fn frame_changes(frames: &[Value], index: usize) -> [usize; 3] {
    let mut counts = [0; 3];
    let Some(current) = frames.get(index) else {
        return counts;
    };
    for (id, state) in current["states"].as_object().into_iter().flatten() {
        if index == 0 || frames[index - 1]["states"][id] != *state {
            if let Some(i) = ["signal:", "switch:", "track:"]
                .iter()
                .position(|prefix| id.starts_with(prefix))
            {
                counts[i] += 1;
            }
        }
    }
    counts
}
#[cfg(test)]
fn next_changed_frame(frames: &[Value], index: usize) -> Option<usize> {
    ((index + 1)..frames.len()).find(|&i| {
        frame_changes(frames, i).iter().any(|n| *n > 0)
            || frames[i]["anomalies"]
                .as_array()
                .is_some_and(|a| !a.is_empty())
    })
}

fn search_rows(
    rows: &[Vec<String>],
    cells: &[Vec<String>],
    key: &SearchKey,
    cancel: &AtomicU64,
    token: u64,
) -> Option<Vec<usize>> {
    let mut matches = Vec::new();
    for (index, row) in rows.iter().enumerate() {
        if index % 256 == 0 && cancel.load(Ordering::Relaxed) != token {
            return None;
        }
        if !key
            .filters
            .iter()
            .all(|(column, value)| row.get(*column) == Some(value))
        {
            continue;
        }
        if key.query.is_empty()
            || cells.get(index).is_some_and(|values| {
                values.iter().any(|cell| {
                    if key.exact {
                        cell == &key.query
                    } else {
                        cell.contains(&key.query)
                    }
                })
            })
        {
            matches.push(index);
        }
    }
    if cancel.load(Ordering::Relaxed) != token {
        return None;
    }
    Some(matches)
}

fn load_csv(path: &Path, metadata_only: bool) -> Result<Table, String> {
    let mut reader = csv::ReaderBuilder::new()
        .flexible(true)
        .from_path(path)
        .map_err(|e| e.to_string())?;
    let headers: Vec<String> = reader
        .headers()
        .map_err(|e| e.to_string())?
        .iter()
        .map(|s| s.trim_start_matches('\u{feff}').to_string())
        .collect();
    let rows: Vec<Vec<String>> = reader
        .records()
        .map(|r| r.map(|r| r.iter().map(String::from).collect()))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    static NEXT_ID: AtomicU64 = AtomicU64::new(1);
    let search_cells = rows
        .iter()
        .map(|row| {
            row.iter()
                .take(if metadata_only { 6 } else { usize::MAX })
                .map(|cell| cell.to_lowercase())
                .collect()
        })
        .collect();
    let filters = headers
        .iter()
        .enumerate()
        .filter(|(_, field)| {
            matches!(
                field.as_str(),
                "category" | "mapping_status" | "route_kind" | "confidence" | "lifecycle_status"
            )
        })
        .map(|(column, _)| {
            let options = rows
                .iter()
                .filter_map(|r| r.get(column))
                .filter(|s| !s.is_empty())
                .cloned()
                .collect::<std::collections::BTreeSet<_>>()
                .into_iter()
                .collect();
            ColumnFilter {
                column,
                selected: String::new(),
                options,
            }
        })
        .collect();
    let filtered = (0..rows.len()).collect();
    Ok(Table {
        headers,
        rows: Arc::new(rows),
        selected: None,
        search_cells: Arc::new(search_cells),
        id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
        filtered,
        filters,
        ..Default::default()
    })
}
fn open_folder(path: &str) {
    #[cfg(target_os = "windows")]
    let cmd = "explorer";
    #[cfg(target_os = "macos")]
    let cmd = "open";
    #[cfg(all(unix, not(target_os = "macos")))]
    let cmd = "xdg-open";
    let _ = std::process::Command::new(cmd).arg(path).spawn();
}
fn screenshot_viewport_size() -> Option<[f32; 2]> {
    std::env::var_os("SIGNAL_REPLAY_SCREENSHOT")?;
    let size = std::env::var("SIGNAL_REPLAY_SCREENSHOT_SIZE").ok()?;
    let (width, height) = size.split_once('x')?;
    let width: f32 = width.parse().ok()?;
    let height: f32 = height.parse().ok()?;
    (width.is_finite() && height.is_finite() && width >= 800. && height >= 520.)
        .then_some([width, height])
}
fn main() -> eframe::Result {
    if std::env::args().any(|a| a == "--version") {
        println!("signal-route-analyzer {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    match signal_updater::handle_install_args() {
        Ok(true) => return Ok(()),
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
        Ok(false) => {}
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    if !args.iter().any(|a| a == "--open-output") {
        if let Some(result) = cli::run(&args) {
            match result {
                Ok(()) => return Ok(()),
                Err(e) => {
                    eprintln!("{e}");
                    std::process::exit(1);
                }
            }
        }
    }
    let screenshot_size = screenshot_viewport_size().unwrap_or([1460., 900.]);
    let options = eframe::NativeOptions {
        persist_window: std::env::var_os("SIGNAL_REPLAY_SCREENSHOT").is_none(),
        viewport: egui::ViewportBuilder::default()
            .with_inner_size(screenshot_size)
            .with_min_inner_size([800., 520.])
            .with_icon(
                eframe::icon_data::from_png_bytes(include_bytes!(
                    "../../../assets/signal_analyzer_icon.png"
                ))
                .expect("embedded application icon"),
            ),
        ..Default::default()
    };
    eframe::run_native(
        "铁路信号进路分析器",
        options,
        Box::new(|cc| {
            let mut app = App::new(cc);

            let args: Vec<String> = std::env::args().collect();
            for pair in args.windows(2) {
                match pair[0].as_str() {
                    "--open-output" => app.settings.output = pair[1].clone(),
                    "--map" => app.settings.map = pair[1].clone(),
                    "--station" => app.settings.station = pair[1].clone(),
                    _ => {}
                }
            }
            if args.iter().any(|a| a == "--hide-config") {
                app.settings.sidebar_width = 8.;
            }
            app.frame = args
                .windows(2)
                .find(|pair| pair[0] == "--frame")
                .and_then(|pair| pair[1].parse().ok())
                .unwrap_or(0);

            if args.iter().any(|a| a == "--open-output") {
                app.load_results();
            }
            Ok(Box::new(app))
        }),
    )
}

#[cfg(test)]
mod table_tests {
    use super::*;
    #[test]
    fn replay_presentation_cache_reuses_frame_and_invalidates_replaced_data() {
        let map = station_map::StationMap::default();
        let mut frames = vec![
            serde_json::json!({"time":"first", "states":{"signal:Y|S":{"code":1}, "switch:W":{"code":2,"occupy":0},"track:T":{"code":0}}}),
            serde_json::json!({"time":"second", "states":{"signal:Y|S":{"code":2}, "switch:W":{"code":2,"occupy":1},"track:T":{"code":1}},"anomalies":[{}]}),
        ];
        let mut index = ReplayIndex::build(&frames);
        let build = |frames: &[Value], frame, index: &ReplayIndex| {
            PreparedReplayDetails::build(
                frames,
                frame,
                &index.nodes,
                &index.signal_nodes,
                &index.changes,
                &map,
            )
        };
        let mut cache = ReplayDetailsCache::default();
        cache.prepare(0, || build(&frames, 0, &index));
        let first = cache.prepared.as_ref().unwrap();
        assert_eq!(
            first.snapshots,
            [
                "signalValueMap: {S=1}",
                "switchValueMap: {W=2}",
                "railValueMap: {T=0}",
                "switchOccupyMap: {W=0}"
            ]
        );
        assert_eq!(first.changed_signals, "本帧变化信号：S");
        assert!(first.statuses[0].contains("信号S=红灯、光带T=空闲、道岔W=定位"));
        cache.prepare(0, || {
            panic!("dragging the same frame must reuse presentation")
        });
        cache.prepare(1, || build(&frames, 1, &index));
        let second = cache.prepared.as_ref().unwrap();
        assert_eq!(second.time, "状态时刻：second");
        assert_eq!(second.node_index, "回放帧索引：2/2");
        assert_eq!(second.signal_index, "信号变化时间点索引：2/2");
        assert_eq!(second.snapshots[3], "switchOccupyMap: {W=1}");
        assert!(second.statuses[0].contains("；异常记录 1"));
        assert!(!second.statuses[0].contains("已结束"));
        assert!(second.statuses[1].ends_with("全站设备回放已结束"));
        assert!(second.statuses[2].starts_with("进路回放"));
        cache.prepare(1, || {
            panic!("playing/mode changes must reuse prepared variants")
        });
        // A newly loaded result may reuse the same numeric frame index.
        frames[1]["time"] = "replacement".into();
        frames[1]["states"]["signal:Y|S"]["code"] = 3.into();
        index = ReplayIndex::build(&frames);
        cache.invalidate();
        cache.prepare(1, || build(&frames, 1, &index));
        let replacement = cache.prepared.as_ref().unwrap();
        assert_eq!(replacement.time, "状态时刻：replacement");
        assert_eq!(replacement.snapshots[0], "signalValueMap: {S=3}");
        cache.prepare(0, || build(&frames, 0, &index));
        assert_eq!(cache.prepared.as_ref().unwrap().time, "状态时刻：first");
    }

    #[test]
    #[ignore = "offline benchmark; set SIGNAL_DRAG_MAP and SIGNAL_DRAG_FRAME"]
    fn benchmark_replay_drag() {
        let path = std::env::var("SIGNAL_DRAG_MAP").expect("SIGNAL_DRAG_MAP");
        let station = std::env::var("SIGNAL_DRAG_STATION").unwrap_or_else(|_| "1146036".into());
        let frame: Value = serde_json::from_slice(
            &std::fs::read(std::env::var("SIGNAL_DRAG_FRAME").expect("SIGNAL_DRAG_FRAME")).unwrap(),
        )
        .unwrap();
        let ctx = egui::Context::default();
        let cc = eframe::CreationContext::_new_kittest(ctx.clone());
        let mut app = App::new(&cc);
        app.map = station_map::StationMap::load(Path::new(&path), &station).unwrap();
        app.frames = vec![frame];
        let index = ReplayIndex::build(&app.frames);
        app.playback_nodes = index.nodes;
        app.signal_playback_nodes = index.signal_nodes;
        app.playback_changes = index.changes;
        for details in [false, true] {
            app.map_details = Some(details);
            let mut timings = Vec::new();
            let mut paints = Vec::new();
            let mut vertices = 0;
            for i in 0..130 {
                let position = egui::pos2(400. + (i % 30) as f32 * 2., 400. + (i % 17) as f32);
                let mut events = vec![egui::Event::PointerMoved(position)];
                if i == 0 {
                    events.push(egui::Event::PointerButton {
                        pos: position,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: Default::default(),
                    });
                }
                let started = Instant::now();
                let output = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(1280., 900.),
                        )),
                        time: Some(i as f64 / 120.),
                        events,
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| app.replay(ui));
                    },
                );
                let paint = started.elapsed();
                let primitives = ctx.tessellate(output.shapes, output.pixels_per_point);
                vertices = primitives
                    .iter()
                    .map(|p| match &p.primitive {
                        egui::epaint::Primitive::Mesh(mesh) => mesh.vertices.len(),
                        _ => 0,
                    })
                    .sum::<usize>();
                if i >= 10 {
                    paints.push(paint.as_secs_f64() * 1000.);
                    timings.push(started.elapsed().as_secs_f64() * 1000.);
                }
            }
            timings.sort_by(f64::total_cmp);
            println!("details={} states={} paint_mean_ms={:.3} total_mean_ms={:.3} p95_ms={:.3} vertices={}", details, app.frames[0]["states"].as_object().unwrap().len(), paints.iter().sum::<f64>() / paints.len() as f64, timings.iter().sum::<f64>() / timings.len() as f64, timings[timings.len() * 95 / 100], vertices);
        }
    }

    #[test]
    fn compact_replay_keeps_canvas_and_timeline_inside_viewport() {
        for (width, height) in [(800., 320.), (1024., 400.), (1280., 450.)] {
            let ctx = egui::Context::default();
            let cc = eframe::CreationContext::_new_kittest(ctx.clone());
            let mut app = App::new(&cc);
            for details in [None, Some(true), Some(false)] {
                app.map_details = details;
                let mut bounds = egui::Rect::NOTHING;
                let _ = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(width, height),
                        )),
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            app.replay(ui);
                            bounds = ui.min_rect();
                        });
                    },
                );
                assert!(
                    bounds.right() <= width && bounds.bottom() <= height,
                    "{width}x{height}, details={details:?}: {bounds:?}"
                );
            }
        }
    }
    #[test]
    fn prepared_replay_index_keeps_occupancy_changes_and_anomaly_only_frames() {
        let frames = vec![
            serde_json::json!({"states": {"signal:S": {"code": 1}, "switch:W": {"code": 2, "occupy": 0}}}),
            serde_json::json!({"states": {"signal:S": {"code": 1}, "switch:W": {"code": 2, "occupy": 0}}}),
            serde_json::json!({"states": {"signal:S": {"code": 1}, "switch:W": {"code": 2, "occupy": 1}}}),
            serde_json::json!({"states": {"signal:S": {"code": 1}, "switch:W": {"code": 2, "occupy": 1}}, "anomalies": [{"category": "持续占用"}]}),
            serde_json::json!({"states": {"signal:S": {"code": 2}, "switch:W": {"code": 2, "occupy": 1}}}),
        ];
        let index = ReplayIndex::build(&frames);
        assert_eq!(index.nodes, vec![0, 2, 3, 4]);
        assert_eq!(index.signal_nodes, vec![0, 4]);
        assert_eq!(
            index.changes,
            vec![[1, 1, 0], [0; 3], [0, 1, 0], [0; 3], [1, 0, 0]]
        );
        assert!(ReplayIndex::build(&[]).nodes.is_empty());
    }

    #[test]
    fn analyzed_snapshots_transfer_without_copying() {
        let result = signal_replay_core::AnalysisResult {
            frames: vec![serde_json::json!({"states": {"signal:S": {"code": 1}}})],
            devices: vec![serde_json::json!({"id": "signal:S"})],
            summary: serde_json::json!({"frames": 1}),
        };
        let frames = result.frames.as_ptr();
        let devices = result.devices.as_ptr();
        let replay = ReplayData::from(result);
        assert_eq!(replay.frames.as_ptr(), frames);
        assert_eq!(replay.devices.as_ptr(), devices);
        assert_eq!(replay.summary["frames"], 1);
    }

    #[test]
    #[ignore = "offline benchmark; set SIGNAL_REPLAY_BENCH_PATH to a saved replay.json"]
    fn benchmark_replay_loading() {
        let path = std::env::var("SIGNAL_REPLAY_BENCH_PATH").expect("SIGNAL_REPLAY_BENCH_PATH");
        let started = Instant::now();
        let (replay, legacy) = if std::env::var_os("SIGNAL_REPLAY_BENCH_LEGACY").is_some() {
            let payload: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            let replay = ReplayData {
                frames: payload["frames"].as_array().unwrap().clone(),
                devices: payload["devices"].as_array().cloned().unwrap_or_default(),
                summary: payload["summary"].clone(),
            };
            (replay, Some(payload))
        } else {
            (ReplayData::read(Path::new(&path)).unwrap(), None)
        };
        let load = started.elapsed();
        let phase = Instant::now();
        let index = ReplayIndex::build(&replay.frames);
        println!(
            "frames={} nodes={} load_seconds={:.3} index_seconds={:.3} legacy={}",
            replay.frames.len(),
            index.nodes.len(),
            load.as_secs_f64(),
            phase.elapsed().as_secs_f64(),
            legacy.is_some()
        );
    }

    #[test]
    fn legacy_event_exports_rebuild_snapshots_and_include_anomaly_nodes() {
        let mut tables: Vec<Table> = (0..TABS.len()).map(|_| Table::default()).collect();
        tables[3].headers = vec![
            "time".into(),
            "station_code".into(),
            "object_code".into(),
            "new_value".into(),
        ];
        tables[3].rows = Arc::new(vec![
            vec![
                "2026-11-03 12:00:00".into(),
                "123456701".into(),
                "123456701D1".into(),
                "3".into(),
            ],
            vec![
                "2026-11-03 12:01:00".into(),
                "999999901".into(),
                "999999901D1".into(),
                "4".into(),
            ],
        ]);
        let mut frames = replay_from_events(&tables, "1234567");
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0]["states"]["signal:123456701D1"]["code"], 3);
        tables[7].headers = vec!["time".into(), "station_code".into(), "category".into()];
        tables[7].rows = Arc::new(vec![vec![
            "2026-11-03 12:02:00".into(),
            "123456701".into(),
            "持续开放".into(),
        ]]);
        attach_replay_anomalies(&mut frames, &tables[7], "1234567");
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[1]["states"], frames[0]["states"]);
        assert_eq!(playback_nodes(&frames), vec![0, 1]);
    }
    #[test]
    fn query_interval_extends_both_sides_of_center() {
        let center = signal_replay_core::history::parse_local_time("2026-11-03 12:00:00").unwrap();
        let expected = (center - 360 * 60, center + 360 * 60);
        assert_eq!(
            centered_query_interval("2026-11-03 12:00:00", 360, 0).unwrap(),
            expected
        );
        assert_eq!(
            centered_query_interval("  ", 360, center).unwrap(),
            expected
        );
        assert!(centered_query_interval("invalid", 360, center).is_err());
        assert!(centered_query_interval("", 0, center).is_err());
    }
    #[test]
    fn input_method_candidates_anchor_to_caret() {
        let ctx = egui::Context::default();
        let caret = egui::Rect::from_min_size(egui::pos2(138., 420.), egui::vec2(1., 18.));
        let output = ctx.run(egui::RawInput::default(), |ctx| {
            ctx.output_mut(|output| {
                output.ime = Some(egui::output::IMEOutput {
                    rect: egui::Rect::from_min_max(egui::pos2(100., 400.), egui::pos2(380., 1200.)),
                    cursor_rect: caret,
                })
            });
            anchor_input_method(ctx);
        });
        assert_eq!(output.platform_output.ime.unwrap().rect, caret);
        assert!(output.viewport_output[&egui::ViewportId::ROOT]
            .commands
            .iter()
            .any(
                |command| matches!(command, egui::ViewportCommand::IMERect(rect) if *rect == caret)
            ));
    }
    #[test]
    fn playback_skips_identical_snapshots_and_keeps_anomalies() {
        let frames = vec![
            serde_json::json!({"states":{"switch:5":{"code":2}}}),
            serde_json::json!({"states":{"switch:5":{"code":2}}}),
            serde_json::json!({"states":{"switch:5":{"code":3}}}),
            serde_json::json!({"states":{"switch:5":{"code":3}},"anomalies":[{"category":"test"}]}),
        ];
        assert_eq!(next_changed_frame(&frames, 0), Some(2));
        assert_eq!(next_changed_frame(&frames, 2), Some(3));
        assert_eq!(
            snapshot_entries(&frames[2], "switch"),
            vec![("5".into(), "3".into())]
        );
        assert_eq!(frame_changes(&frames, 2), [0, 1, 0]);
        assert_eq!(playback_nodes(&frames), vec![0, 2, 3]);
        let occupy_only = vec![
            serde_json::json!({"states":{"switch:5":{"code":2,"occupy":0}}}),
            serde_json::json!({"states":{"switch:5":{"code":2,"occupy":1}}}),
        ];
        assert_eq!(next_changed_frame(&occupy_only, 0), Some(1));
        assert_eq!(
            snapshot_entries(&occupy_only[1], "occupy"),
            vec![("5".into(), "1".into())]
        );
    }
    #[test]
    fn matrix_search_only_uses_metadata_and_respects_match_mode() {
        let path = std::env::temp_dir().join(format!(
            "signal-table-{}-{}.csv",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::write(&path,"type,name,ad,unit,inverted,line,time1,time2\nsignal,Point 10,0,1,0,1,needle-only-in-time,1\nsignal,Point 20,1,1,0,2,0,1\n").unwrap();
        let table = load_csv(&path, true).unwrap();
        assert_eq!(table.search_cells[0].len(), 6);
        let cancel = AtomicU64::new(0);
        let mut key = SearchKey {
            query: "needle-only-in-time".into(),
            ..Default::default()
        };
        assert_eq!(
            search_rows(&table.rows, &table.search_cells, &key, &cancel, 0),
            Some(vec![])
        );
        key.query = "point".into();
        assert_eq!(
            search_rows(&table.rows, &table.search_cells, &key, &cancel, 0),
            Some(vec![0, 1])
        );
        key.exact = true;
        assert_eq!(
            search_rows(&table.rows, &table.search_cells, &key, &cancel, 0),
            Some(vec![])
        );
        key.query = "point 10".into();
        assert_eq!(
            search_rows(&table.rows, &table.search_cells, &key, &cancel, 0),
            Some(vec![0])
        );
        key.query.clear();
        key.filters = vec![(1, "Point 20".into())];
        assert_eq!(
            search_rows(&table.rows, &table.search_cells, &key, &cancel, 0),
            Some(vec![1])
        );
        cancel.store(1, Ordering::Relaxed);
        assert_eq!(
            search_rows(&table.rows, &table.search_cells, &key, &cancel, 0),
            None
        );
        std::fs::remove_file(path).unwrap();
    }
}
