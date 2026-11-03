#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]
mod cli;
mod field_titles;
mod side_ui;
mod station_map;
mod table_ui;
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
    source: usize,
    format: usize,
    logs: String,
    map: String,
    station: String,
    output: String,
    config: String,
    full_only: bool,
    repo: String,
    offline: bool,
    occupied_timeout: i64,
    tuning: signal_replay_core::AnalysisTuning,
    endpoint: usize,
    start_time: String,
    end_time: String,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            source: 0,
            format: 0,
            logs: String::new(),
            map: String::new(),
            station: String::new(),
            output: "signal_route_output".into(),
            config: String::new(),
            full_only: false,
            repo: "huerli/signal_replay_analysis_tool".into(),
            offline: true,
            occupied_timeout: 600,
            tuning: signal_replay_core::AnalysisTuning::default(),
            endpoint: 0,
            start_time: (chrono::Utc::now() - chrono::Duration::minutes(360))
                .with_timezone(&chrono::FixedOffset::east_opt(28800).unwrap())
                .format("%Y-%m-%d %H:%M:%S")
                .to_string(),
            end_time: chrono::Utc::now()
                .with_timezone(&chrono::FixedOffset::east_opt(28800).unwrap())
                .format("%Y-%m-%d %H:%M:%S")
                .to_string(),
        }
    }
}
enum Event {
    Search(usize, u64, SearchKey, Vec<usize>),
    Stations(
        u64,
        Result<Vec<signal_replay_core::stations::Station>, String>,
    ),
    Loaded(
        Vec<Table>,
        Vec<Value>,
        Value,
        Result<station_map::StationMap, String>,
    ),
    Csv(usize, Result<Table, String>),
    Analysis(Result<Value, String>),
    Update(Result<Option<signal_updater::Release>, String>),
    Download(Result<PathBuf, String>),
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
    route_reference_frame: Option<usize>,
    playing: bool,
    tick: Instant,
    map: station_map::StationMap,
    side: bool,
    fullscreen: bool,
    history: Vec<String>,
    update: Option<signal_updater::Release>,
    downloaded: Option<PathBuf>,
    update_busy: bool,
    show_update: bool,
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
}
impl App {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let mut fonts = egui::FontDefinitions::default();
        // Prefer a user supplied font; Linux distributions usually provide Noto CJK.
        let exe = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(Path::to_path_buf))
            .unwrap_or_default();
        let paths = [
            exe.join("assets/chinese.ttf"),
            PathBuf::from("assets/chinese.ttf"),
            PathBuf::from("/usr/share/fonts/truetype/wqy/wqy-microhei.ttc"),
            PathBuf::from("/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc"),
            PathBuf::from("C:/Windows/Fonts/msyh.ttc"),
            PathBuf::from("/System/Library/Fonts/PingFang.ttc"),
        ];
        for path in paths {
            if let Ok(data) = std::fs::read(path) {
                fonts
                    .font_data
                    .insert("chinese".into(), egui::FontData::from_owned(data).into());
                for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
                    fonts
                        .families
                        .entry(family)
                        .or_default()
                        .insert(0, "chinese".into());
                }
                break;
            }
        }
        if let Ok(data) = std::fs::read("/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf") {
            fonts
                .font_data
                .insert("ui-latin".into(), egui::FontData::from_owned(data).into());
            fonts
                .families
                .entry(egui::FontFamily::Proportional)
                .or_default()
                .insert(0, "ui-latin".into());
        }
        cc.egui_ctx.set_fonts(fonts);
        cc.egui_ctx.set_visuals(egui::Visuals::light());
        let mut style = (*cc.egui_ctx.style()).clone();
        style.animation_time = 0.0;
        style.spacing.item_spacing = egui::vec2(8., 8.);
        style.spacing.button_padding = egui::vec2(10., 6.);
        style.spacing.interact_size.y = 34.;
        style.spacing.text_edit_width = 260.;
        style
            .text_styles
            .insert(egui::TextStyle::Body, egui::FontId::proportional(13.));
        style
            .text_styles
            .insert(egui::TextStyle::Button, egui::FontId::proportional(13.));
        style
            .text_styles
            .insert(egui::TextStyle::Heading, egui::FontId::proportional(16.));
        style.visuals.widgets.inactive.corner_radius = egui::CornerRadius::same(5);
        style.visuals.widgets.inactive.bg_fill = Color32::WHITE;
        style.visuals.widgets.inactive.weak_bg_fill = Color32::WHITE;
        style.visuals.widgets.inactive.bg_stroke =
            egui::Stroke::new(1.0_f32, Color32::from_rgb(205, 220, 237));
        style.visuals.widgets.noninteractive.bg_stroke =
            egui::Stroke::new(1.0_f32, Color32::from_rgb(220, 230, 241));
        style.visuals.override_text_color = Some(Color32::from_rgb(30, 49, 72));
        style.visuals.panel_fill = Color32::from_rgb(244, 246, 249);
        style.visuals.extreme_bg_color = Color32::from_rgb(251, 253, 255);
        style.spacing.scroll.bar_width = 9.;
        style.visuals.selection.bg_fill = Color32::from_rgb(20, 138, 173);
        cc.egui_ctx.set_style(style);
        let mut settings: Settings = cc
            .storage
            .and_then(|s| eframe::get_value(s, "settings"))
            .unwrap_or_default();
        settings.source = settings.source.min(2);
        settings.format = settings.format.min(3);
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
            route_reference_frame: None,
            playing: false,
            tick: Instant::now(),
            map: Default::default(),
            side: true,
            fullscreen: false,
            history: vec![std::env::var("SIGNAL_UPDATE_ERROR")
                .map(|e| format!("更新未完成：{e}"))
                .unwrap_or_else(|_| "Rust 原生版本已启动".into())],
            update: None,
            downloaded: None,
            update_busy: false,
            show_update: false,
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
        }
    }
    fn log(&mut self, s: String) {
        self.status = s.clone();
        self.history.push(s);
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
            let start = signal_replay_core::history::parse_local_time(&self.settings.start_time);
            let end = signal_replay_core::history::parse_local_time(&self.settings.end_time);
            let (start, end) = match (start, end) {
                (Ok(s), Ok(e)) if e > s => (s, e),
                _ => {
                    self.log("请输入有效的开始/结束时间：YYYY-MM-DD HH:MM:SS".into());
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
            self.log("正在查询历史信号接口…".into());
            std::thread::spawn(move || {
                let result = (|| {
                    signal_replay_core::clear_outputs(&output)?;
                    let mut result =
                        signal_replay_core::history::fetch(&endpoint, &station, start, end)?;

                    let map_path = if map_path.is_dir() {
                        map_path.join(format!("{station}.map"))
                    } else {
                        map_path
                    };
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
                    signal_replay_core::routes::augment(&options, &mut result)?;
                    signal_replay_core::server_audit::augment(&options, &mut result)?;
                    signal_replay_core::history::write_result(&result, &output)?;
                    Ok::<_, anyhow::Error>(result.summary)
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
            let map_path = if map_path.is_dir() {
                map_path.join(format!("{station}.map"))
            } else {
                map_path
            };
            opts.map_path = Some(map_path.clone());
            opts.map_devices =
                station_map::device_metadata(&map_path, &station).unwrap_or_default();
            let result = signal_replay_core::analyze(&opts)
                .map(|r| r.summary)
                .map_err(|e| format!("{e:#}"));
            let _ = tx.send(Event::Analysis(result));
        });
    }
    fn load_results(&mut self) {
        let root = PathBuf::from(&self.settings.output);
        let map_path = PathBuf::from(&self.settings.map);
        let station = self.settings.station.clone();
        let tx = self.tx.clone();
        self.busy = true;
        self.log("正在后台载入结果与地图…".into());
        std::thread::spawn(move || {
            let tables = TABS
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
            let payload = std::fs::read(root.join("replay.json"))
                .ok()
                .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
                .unwrap_or_default();
            let frames = payload
                .get("frames")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let path = if map_path.is_dir() {
                map_path.join(format!("{station}.map"))
            } else {
                map_path
            };
            let map = station_map::StationMap::load(&path, &station);
            let _ = tx.send(Event::Loaded(
                tables,
                frames,
                payload["summary"].clone(),
                map,
            ));
        });
    }
    fn replay(&mut self, ui: &mut egui::Ui) {
        self.map.set_text_options(8., 1500.);
        if self.playing && self.tick.elapsed() > Duration::from_millis(800) {
            self.frame = next_changed_frame(&self.frames, self.frame).unwrap_or_else(|| {
                self.playing = false;
                self.frame
            });
            self.tick = Instant::now();
        }
        let title = self.map.station_title();
        egui::ScrollArea::horizontal()
            .id_salt("map_toolbar")
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.strong(format!("{}（全站设备回放）", title));
                    for (color, label) in [
                        (Color32::RED, "红光带/占用"),
                        (Color32::from_rgb(155, 107, 223), "YD进路（紫色）"),
                        (Color32::from_rgb(32, 199, 96), "其他信号源进路（绿色）"),
                        (Color32::GRAY, "出清"),
                    ] {
                        ui.colored_label(color, "●");
                        ui.label(RichText::new(label).color(Color32::from_rgb(105, 127, 151)));
                    }
                    ui.label(format!("缩放 {:.0}%", self.map.zoom_percent()));
                    if ui
                        .add_enabled(self.frame > 0, egui::Button::new("前一帧"))
                        .clicked()
                    {
                        self.frame = self.frame.saturating_sub(1);
                    }
                    if ui.button("当前帧").clicked() {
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
                        self.frame = (self.frame + 1).min(self.frames.len() - 1);
                    }
                    if ui
                        .add_enabled(
                            !self.frames.is_empty(),
                            egui::Button::new(if self.playing {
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
                    if ui.button("▶ 全站设备回放").clicked() {
                        self.map.clear_route();
                        self.route_reference_frame = None;
                        self.playing = !self.playing;
                        self.tick = Instant::now();
                    }
                    if ui.button("适配进路").clicked() {
                        self.map.fit_route();
                    }
                    if ui.button("全站视图").clicked() {
                        self.map.reset();
                    }
                });
            });
        let height = (ui.available_height() - 76.).max(160.);
        let detail_width = (ui.available_width() * 0.25).clamp(260., 360.);
        ui.horizontal_top(|ui| {
            let map_width = (ui.available_width() - detail_width - 10.).max(180.);
            ui.allocate_ui(egui::vec2(map_width, height), |ui| {
                self.map.show(ui, self.frames.get(self.frame));
            });
            egui::Frame::group(ui.style())
                .fill(Color32::WHITE)
                .corner_radius(10)
                .inner_margin(10.)
                .show(ui, |ui| {
                    ui.vertical(|ui| {
                        ui.set_width(detail_width - 22.);
                        ui.set_max_width(detail_width - 22.);
                        ui.set_min_height(height - 22.);
                        ui.heading("信号详情");
                        ui.label(
                            RichText::new(format!(
                                "{} · 回放帧 {}/{} · 原始设备状态快照",
                                title,
                                self.frame + usize::from(!self.frames.is_empty()),
                                self.frames.len()
                            ))
                            .color(Color32::from_rgb(105, 127, 151)),
                        );
                        egui::Frame::group(ui.style())
                            .fill(Color32::from_rgb(247, 249, 252))
                            .show(ui, |ui| {
                                egui::ScrollArea::vertical()
                                    .id_salt("signal_snapshot")
                                    .max_height(height - 100.)
                                    .show(ui, |ui| {
                                        if let Some(frame) = self.frames.get(self.frame) {
                                            ui.label(format!(
                                                "状态时刻：{}",
                                                frame["time"].as_str().unwrap_or("")
                                            ));
                                            if let Some(selected) =
                                                self.map.selected_details(Some(frame))
                                            {
                                                ui.label(format!("选中设备：{}", selected));
                                                ui.separator();
                                            }
                                            for (kind, label) in [
                                                ("signal", "signalValueMap"),
                                                ("switch", "switchValueMap"),
                                                ("track", "railValueMap"),
                                            ] {
                                                let values = snapshot_values(frame, kind);
                                                ui.add(
                                                    egui::Label::new(format!(
                                                        "{label}: {{{}}}",
                                                        values.join(", ")
                                                    ))
                                                    .wrap()
                                                    .selectable(true),
                                                );
                                                ui.add_space(12.);
                                            }
                                            if let Some(items) = frame["anomalies"]
                                                .as_array()
                                                .filter(|a| !a.is_empty())
                                            {
                                                ui.strong(format!("⚠ 本帧异常：{}", items.len()));
                                                for item in items {
                                                    ui.add(
                                                        egui::Label::new(item.to_string())
                                                            .wrap()
                                                            .selectable(true),
                                                    );
                                                }
                                            }
                                        } else {
                                            ui.label("等待全站回放");
                                        }
                                    });
                            });
                    });
                });
        });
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
            ui.spacing_mut().slider_width = (ui.available_width() - 310.).max(120.);
            if !self.frames.is_empty() {
                ui.add(
                    egui::Slider::new(&mut self.frame, 0..=self.frames.len() - 1)
                        .show_value(false)
                        .handle_shape(egui::style::HandleShape::Rect { aspect_ratio: 0.7 }),
                );
                ui.label(format!("{}/{}", self.frame + 1, self.frames.len()));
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
            }
        });
        let changes = frame_changes(&self.frames, self.frame);
        ui.label(RichText::new(format!("全站设备回放　状态时刻 {}　本帧变化：信号{}、光带{}、道岔{}　下一帧直接跳至下一次设备变化或异常",self.frames.get(self.frame).and_then(|f|f["time"].as_str()).unwrap_or("尚无变化时间点"),changes[0],changes[2],changes[1])).color(Color32::from_rgb(105,127,151)));
    }
}
impl eframe::App for App {
    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, "settings", &self.settings);
    }
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        while let Ok(event) = self.rx.try_recv() {
            match event {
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
                                if !self.station_candidates.is_empty()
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
                Event::Loaded(tables, frames, summary, map) => {
                    self.busy = false;
                    self.tables = tables;
                    self.summary = summary;
                    self.frames = frames;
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
                        .unwrap_or(1)
                        .min(TABS.len() - 1);
                    match map {
                        Ok(map) => self.map = map,
                        Err(e) => {
                            self.map = Default::default();
                            self.history.push(format!("地图：{e}"))
                        }
                    };
                    self.log("结果加载完成".into());
                }
                Event::Analysis(result) => {
                    self.busy = false;
                    match result {
                        Ok(summary) => {
                            self.summary = summary;
                            self.log("分析完成，结果已写入输出目录".into());
                            self.load_results();
                        }
                        Err(e) => self.log(format!("分析失败：{e}")),
                    }
                }
                Event::Update(result) => {
                    self.update_busy = false;
                    match result {
                        Ok(r) => {
                            self.update = r;
                            if self.update.is_none() {
                                self.log("当前已是最新版本".into());
                            }
                        }
                        Err(e) => self.log(format!("检查更新失败：{e}")),
                    }
                }
                Event::Download(r) => {
                    self.update_busy = false;
                    match r {
                        Ok(p) => {
                            self.downloaded = Some(p);
                            self.log("更新包已校验，点击安装并重启完成升级".into());
                        }
                        Err(e) => self.log(format!("下载更新失败：{e}")),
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
            self.screenshot_requested = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(Default::default()));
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
        if !self.fullscreen {
            egui::TopBottomPanel::top("brand")
                .exact_height(64.)
                .frame(
                    egui::Frame::NONE
                        .fill(Color32::from_rgb(15, 39, 65))
                        .inner_margin(egui::Margin {
                            left: 24,
                            right: 24,
                            top: 10,
                            bottom: 10,
                        }),
                )
                .show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        egui::Frame::NONE
                            .fill(Color32::from_rgb(17, 165, 169))
                            .corner_radius(10)
                            .show(ui, |ui| {
                                ui.allocate_ui_with_layout(
                                    egui::vec2(36., 36.),
                                    egui::Layout::centered_and_justified(
                                        egui::Direction::LeftToRight,
                                    ),
                                    |ui| {
                                        ui.label(
                                            RichText::new("路")
                                                .size(18.)
                                                .strong()
                                                .color(Color32::WHITE),
                                        );
                                    },
                                );
                            });
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 2.;
                            ui.label(
                                RichText::new("铁路信号进路分析器")
                                    .size(20.)
                                    .strong()
                                    .color(Color32::WHITE),
                            );
                            ui.label(
                                RichText::new("日志状态检测 · 站场拓扑求解 · 轨道占用验证")
                                    .size(12.)
                                    .color(Color32::from_rgb(171, 193, 213)),
                            );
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
                            let badge = egui::Frame::NONE
                                .fill(if ready {
                                    Color32::from_rgb(22, 96, 69)
                                } else {
                                    Color32::from_rgb(26, 61, 89)
                                })
                                .stroke(egui::Stroke::new(1.0_f32, Color32::from_rgb(47, 87, 117)))
                                .corner_radius(14)
                                .inner_margin(egui::Margin::symmetric(14, 4));
                            badge.show(ui, |ui| {
                                if ui
                                    .add(
                                        egui::Button::new(
                                            RichText::new(label).color(Color32::WHITE),
                                        )
                                        .frame(false),
                                    )
                                    .on_hover_text("软件更新")
                                    .clicked()
                                {
                                    self.show_update = true;
                                }
                            });
                        });
                    });
                });
        }
        if self.side && !self.fullscreen {
            self.side(ctx);
        }
        egui::CentralPanel::default()
            .frame(
                egui::Frame::NONE
                    .fill(Color32::from_rgb(244, 246, 249))
                    .inner_margin(egui::Margin {
                        left: 0,
                        right: 16,
                        top: 16,
                        bottom: 16,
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
                                .inner_margin(12.)
                                .stroke(egui::Stroke::new(
                                    1.0_f32,
                                    Color32::from_rgb(220, 230, 241),
                                ))
                                .show(&mut cols[i], |ui| {
                                    let (rect, _) = ui.allocate_exact_size(
                                        egui::vec2(ui.available_width(), 48.),
                                        egui::Sense::hover(),
                                    );
                                    let origin = rect.min;
                                    ui.painter().text(
                                        origin,
                                        egui::Align2::LEFT_TOP,
                                        *title,
                                        egui::FontId::proportional(13.),
                                        Color32::from_rgb(101, 124, 151),
                                    );
                                    let colors = [
                                        Color32::from_rgb(20, 144, 174),
                                        Color32::from_rgb(14, 166, 168),
                                        Color32::from_rgb(36, 151, 68),
                                        Color32::from_rgb(233, 117, 95),
                                    ];
                                    ui.painter().circle_filled(
                                        egui::pos2(rect.right() - 5., origin.y + 6.),
                                        4.5,
                                        colors[i],
                                    );
                                    let n = if i == 0 {
                                        self.frames.len()
                                    } else if i == 3 {
                                        self.tables[7].rows.len()
                                    } else {
                                        if i == 2 {
                                            self.summary["actualRoutes"].as_u64().unwrap_or(0)
                                                as usize
                                        } else {
                                            self.tables[0].rows.len()
                                        }
                                    };
                                    ui.painter().text(
                                        origin + egui::vec2(0., 22.),
                                        egui::Align2::LEFT_TOP,
                                        if self.frames.is_empty() {
                                            "—".into()
                                        } else {
                                            n.to_string()
                                        },
                                        egui::FontId::proportional(24.),
                                        Color32::from_rgb(8, 42, 68),
                                    );
                                });
                        }
                    });
                }
                ui.add_space(4.);
                egui::Frame::NONE
                    .fill(Color32::WHITE)
                    .corner_radius(10)
                    .inner_margin(16.)
                    .stroke(egui::Stroke::new(1.0_f32, Color32::from_rgb(220, 230, 241)))
                    .show(ui, |ui| {
                        ui.set_min_height(ui.available_height() - 2.);
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("分析结果").size(16.).strong());
                            ui.checkbox(&mut self.side, "显示分析配置")
                                .on_hover_text("显示或隐藏左侧的信号来源、站场与分析参数");
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui
                                        .add_sized([128., 36.], egui::Button::new("打开输出目录"))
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
                        {
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing = egui::vec2(4., 4.);
                                for (i, (name, _)) in TABS.iter().enumerate() {
                                    let selected = self.tab == i;
                                    let response = ui.add_sized(
                                        egui::vec2(100., 34.),
                                        egui::Button::new(RichText::new(*name).color(
                                            if selected {
                                                Color32::from_rgb(0, 142, 145)
                                            } else {
                                                Color32::from_rgb(101, 124, 150)
                                            },
                                        ))
                                        .fill(if selected {
                                            Color32::from_rgb(231, 247, 247)
                                        } else {
                                            Color32::TRANSPARENT
                                        })
                                        .stroke(egui::Stroke::NONE),
                                    );
                                    if selected {
                                        let rect = response.rect;
                                        ui.painter().line_segment(
                                            [rect.left_bottom(), rect.right_bottom()],
                                            egui::Stroke::new(
                                                3.0_f32,
                                                Color32::from_rgb(0, 171, 171),
                                            ),
                                        );
                                    }
                                    if response.clicked() {
                                        self.tab = i;
                                        self.page = 0;
                                        self.query.clear();
                                    }
                                }
                            });
                        }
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
        if self.show_update {
            let mut open = true;
            egui::Window::new("软件更新")
                .open(&mut open)
                .resizable(false)
                .show(ctx, |ui| {
                    ui.label(format!("当前版本 {}", env!("CARGO_PKG_VERSION")));
                    ui.label("GitHub 仓库（owner/repository）");
                    ui.text_edit_singleline(&mut self.settings.repo);
                    if ui
                        .add_enabled(!self.update_busy, egui::Button::new("检查最新正式版"))
                        .clicked()
                    {
                        if let Some((owner, repo)) = self.settings.repo.split_once('/') {
                            let (owner, repo) = (owner.to_owned(), repo.to_owned());
                            self.update = None;
                            self.downloaded = None;
                            let tx = self.tx.clone();
                            self.update_busy = true;
                            std::thread::spawn(move || {
                                let _ = tx.send(Event::Update(signal_updater::check(
                                    &owner,
                                    &repo,
                                    env!("CARGO_PKG_VERSION"),
                                )));
                            });
                        } else {
                            self.status = "仓库格式应为 owner/repository".into();
                        }
                    }
                    if let Some(release) = &self.update {
                        ui.heading(format!("发现 {}", release.version));
                        egui::ScrollArea::vertical()
                            .max_height(180.)
                            .show(ui, |ui| {
                                ui.label(&release.notes);
                            });
                        if ui
                            .add_enabled(!self.update_busy, egui::Button::new("下载并校验更新"))
                            .clicked()
                        {
                            let release = release.clone();
                            let tx = self.tx.clone();
                            self.update_busy = true;
                            std::thread::spawn(move || {
                                let _ =
                                    tx.send(Event::Download(signal_updater::download(&release)));
                            });
                        }
                    }
                    if let Some(path) = &self.downloaded {
                        ui.label("更新包已就绪。请先完成当前分析。");
                        if ui
                            .add_enabled(!self.busy, egui::Button::new("安装并重启"))
                            .clicked()
                        {
                            match signal_updater::install_and_restart(path) {
                                Ok(()) => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
                                Err(e) => self.status = e,
                            }
                        }
                    }
                    if self.update_busy {
                        ui.spinner();
                    }
                    ui.label(&self.status);
                });
            self.show_update = open;
        }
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
fn snapshot_values(frame: &Value, kind: &str) -> Vec<String> {
    frame["states"]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(id, state)| {
            let name = id.strip_prefix(&format!("{kind}:"))?;
            Some(format!(
                "{name}={}",
                state["code"]
                    .as_i64()
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| "未知".into())
            ))
        })
        .collect()
}
fn frame_changes(frames: &[Value], index: usize) -> [usize; 3] {
    let mut counts = [0; 3];
    let Some(current) = frames.get(index) else {
        return counts;
    };
    for (id, state) in current["states"].as_object().into_iter().flatten() {
        if index == 0 || frames[index - 1]["states"][id]["code"] != state["code"] {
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
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1460., 900.])
            .with_min_inner_size([1120., 720.])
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
                app.side = false;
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
    fn playback_skips_identical_snapshots_and_keeps_anomalies() {
        let frames = vec![
            serde_json::json!({"states":{"switch:5":{"code":2}}}),
            serde_json::json!({"states":{"switch:5":{"code":2}}}),
            serde_json::json!({"states":{"switch:5":{"code":3}}}),
            serde_json::json!({"states":{"switch:5":{"code":3}},"anomalies":[{"category":"test"}]}),
        ];
        assert_eq!(next_changed_frame(&frames, 0), Some(2));
        assert_eq!(next_changed_frame(&frames, 2), Some(3));
        assert_eq!(snapshot_values(&frames[2], "switch"), vec!["5=3"]);
        assert_eq!(frame_changes(&frames, 2), [0, 1, 0]);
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
