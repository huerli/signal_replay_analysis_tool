//! In-memory replay session and route playback state evaluator.
//! Keeps full frame snapshots in Rust so the frontend only receives the active frame
//! (< 0.5 ms per frame switch) while WebGL2 pans/zooms at 60-120fps.
use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use signal_replay_core::map_data::{MapFeature, StationMapData};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnomalyItem {
    pub category: String,
    pub object_name: String,
    pub source_ip: String,
    pub source_port: String,
    pub detail: String,
}

#[derive(Debug, Clone, Default)]
pub struct EventEntry {
    pub time: String,
    pub value: i64,
    pub old_value: Option<i64>,
}

#[derive(Debug, Clone, Default)]
pub struct SnapshotMaps {
    pub signal: HashMap<String, i64>,
    pub switch: HashMap<String, i64>,
    pub rail: HashMap<String, i64>,
    pub switch_occupy: HashMap<String, i64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct TimelineMeta {
    pub frame_count: usize,
    pub times: Vec<String>,
    pub initial_index: usize,
    pub configured_tracks: Vec<String>,
    pub configured_track_count: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct StationFramePayload {
    pub index: usize,
    pub total: usize,
    pub time: String,
    pub title: String,
    pub info_text: String,
    pub detail_header: String,
    pub detail_text: String,
    pub has_anomaly: bool,
    pub signals: HashMap<String, i64>,
    pub tracks: HashMap<String, i64>,
    pub switches: HashMap<String, i64>,
    pub switch_occupy: HashMap<String, i64>,
    pub raw_signal_values: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct RouteTrackOverlay {
    pub code: String,
    pub color: String,
    pub width: f32,
    pub z: i32,
    pub tooltip: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct RoutePointOverlay {
    pub code: String,
    pub feature_type: String,
    pub color: String,
    pub radius_factor: f32,
    pub switch_state: Option<i64>,
    pub tooltip: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct RouteFramePayload {
    pub boundary_alert: Option<String>,
    pub title: String,
    pub info_text: String,
    pub display_time: String,
    pub reference_time: String,
    pub phase: String,
    pub has_prev: bool,
    pub has_next: bool,
    pub can_autoplay: bool,
    pub active_signals: HashMap<String, i64>,
    pub shunting_signal_codes: Vec<String>,
    pub raw_signal_values: bool,
    pub track_overlays: Vec<RouteTrackOverlay>,
    pub point_overlays: Vec<RoutePointOverlay>,
    pub route_bounds: Option<[f64; 4]>,
}

#[derive(Default)]
pub struct ReplaySession {
    pub station_code: String,
    pub station_name: String,
    pub map_data: Option<StationMapData>,
    pub feature_by_code: HashMap<String, MapFeature>,
    pub codes_by_station_type_name: HashMap<(String, String, String), Vec<String>>,
    pub codes_by_prefix_type_name: HashMap<(String, String, String), Vec<String>>,
    pub configured_tracks_by_station: HashMap<String, HashSet<String>>,
    pub no_white_band_stations: HashSet<String>,
    pub snapshots: BTreeMap<String, SnapshotMaps>,
    pub signal_events: HashMap<String, Vec<EventEntry>>,
    pub track_events: HashMap<String, Vec<EventEntry>>,
    pub switch_events: HashMap<String, Vec<EventEntry>>,
    pub anomalies_by_time: HashMap<String, Vec<AnomalyItem>>,
    pub frame_times_by_station: HashMap<String, Vec<String>>,
    pub change_times: Vec<String>,
    pub signal_change_times: Vec<String>,
}

fn aspect_label(code: i64) -> &'static str {
    match code {
        -1 => "未知/数据不完整",
        0 => "无信号",
        1 => "红灯",
        2 => "绿灯",
        3 => "白灯",
        4 => "蓝灯",
        5 => "黄灯",
        6 => "双黄",
        7 => "黄闪黄",
        8 => "红闪/蓝闪",
        9 => "白闪",
        10 => "绿闪",
        11 => "黄闪",
        12 => "绿黄",
        13 => "红白",
        _ => "未知",
    }
}

impl ReplaySession {
    pub fn build(
        map_data: StationMapData,
        output_dir: &Path,
        analyzed_frames: Vec<Value>,
        first_full_time: Option<&str>,
    ) -> Result<(Self, TimelineMeta)> {
        let mut session = Self {
            station_code: map_data.station_code.clone(),
            station_name: map_data.station_name.clone(),
            ..Default::default()
        };

        for f in &map_data.features {
            if f.feature_type == "标签" {
                continue;
            }
            session.feature_by_code.insert(f.code.clone(), f.clone());
            let st9 = f.code.get(..9).unwrap_or(&f.code).to_owned();
            let st7 = f.code.get(..7).unwrap_or(&f.code).to_owned();
            session
                .codes_by_station_type_name
                .entry((st9, f.feature_type.clone(), f.name.clone()))
                .or_default()
                .push(f.code.clone());
            session
                .codes_by_prefix_type_name
                .entry((st7, f.feature_type.clone(), f.name.clone()))
                .or_default()
                .push(f.code.clone());
        }
        session.map_data = Some(map_data);

        // Load code_map_cache.json if present
        let cache_path = output_dir.join("code_map_cache.json");
        if cache_path.is_file() {
            if let Ok(bytes) = std::fs::read(&cache_path) {
                if let Ok(Value::Object(obj)) = serde_json::from_slice::<Value>(&bytes) {
                    for (st, val) in obj {
                        if let Some(arr) = val.get("12").and_then(Value::as_array) {
                            let set: HashSet<String> = arr
                                .iter()
                                .filter_map(Value::as_str)
                                .map(|s| s.trim().to_owned())
                                .filter(|s| !s.is_empty())
                                .collect();
                            session.configured_tracks_by_station.insert(st, set);
                        }
                    }
                }
            }
        }

        // Load events
        session.load_events(&output_dir.join("signal_events.csv"), 0);
        session.load_events(&output_dir.join("track_events.csv"), 1);
        session.load_events(&output_dir.join("switch_events.csv"), 2);
        session.load_anomalies(&output_dir.join("anomalies.csv"));
        session.load_frame_times(&output_dir.join("frame_times.csv"));

        // Load frame snapshots: prefer in-memory analyzed frames, else CSV
        session.ingest_analyzed_frames(analyzed_frames);
        if session.snapshots.is_empty() {
            session.load_frame_state_maps_csv(&output_dir.join("frame_state_maps.csv"));
        }
        session.bind_datong_wg_track();
        session.rebuild_change_timelines();

        let mut configured_tracks = Vec::new();
        if let Some(map) = &session.map_data {
            for f in &map.features {
                if f.feature_type == "轨道电路" {
                    let st9 = f.code.get(..9).unwrap_or(&f.code);
                    if session
                        .configured_tracks_by_station
                        .get(st9)
                        .is_some_and(|set| set.contains(&f.name))
                    {
                        configured_tracks.push(f.code.clone());
                    }
                }
            }
        }
        let configured_track_count = configured_tracks.len();

        let initial_index = first_full_time
            .and_then(|t| session.change_times.iter().position(|x| x == t))
            .unwrap_or(0);

        let meta = TimelineMeta {
            frame_count: session.change_times.len(),
            times: session.change_times.clone(),
            initial_index,
            configured_tracks,
            configured_track_count,
        };
        Ok((session, meta))
    }

    // The DTZ main-yard bit table calls the D18–D32 circuit 14/32WG.
    // Map revisions use 14/34WG or 14-34WG and can reuse the same code for a different circuit.
    fn bind_datong_wg_track(&mut self) {
        const YARD: &str = "161239201";
        const SOURCE: &str = "14/32WG";
        const IDENTITY: &str = "161239201|14/32WG";
        let Some(map) = &self.map_data else { return };
        let codes = |kind: &str, name: &str| {
            self.codes_by_station_type_name.get(&(YARD.into(), kind.into(), name.into()))
        };
        if codes("轨道电路", SOURCE).is_some() {
            return;
        }
        let adjacent = |name: &str| {
            let [signal] = codes("信号机", name)?.as_slice() else { return None };
            map.signal_adjacent_tracks.get(signal)
        };
        let (Some(left), Some(right)) = (adjacent("D18"), adjacent("D32")) else { return };
        let mut matches = ["14/34WG", "14-34WG"].iter()
            .filter_map(|name| codes("轨道电路", name))
            .flatten()
            .filter(|code| left.contains(code) && right.contains(code));
        let Some(target) = matches.next() else { return };
        if matches.next().is_some() {
            return;
        }
        for snapshot in self.snapshots.values_mut() {
            if !snapshot.rail.contains_key(target) {
                if let Some(value) = snapshot.rail.remove(IDENTITY) {
                    snapshot.rail.insert(target.clone(), value);
                }
            }
        }
    }

    fn ingest_analyzed_frames(&mut self, frames: Vec<Value>) {
        let prefix = self.station_code.clone();
        for frame in frames {
            let Some(time) = frame.get("time").and_then(Value::as_str) else {
                continue;
            };
            if time.is_empty() {
                continue;
            }
            if let Some(st_name) = frame.get("stationName").and_then(Value::as_str) {
                if st_name.contains("机务段")
                    && frame.get("sourceKind").and_then(Value::as_str) != Some("raw_interop")
                {
                    if let Some(st_code) = frame.get("stationCode").and_then(Value::as_str) {
                        self.no_white_band_stations.insert(st_code.to_owned());
                    }
                }
            }
            let Some(states) = frame.get("states").and_then(Value::as_object) else {
                continue;
            };
            let mut entry = self.snapshots.remove(time).unwrap_or_default();
            for (id, st_val) in states {
                let Some((kind, ident)) = id.split_once(':') else {
                    continue;
                };
                if let Some(code_val) = st_val.get("code").and_then(Value::as_i64) {
                    let ftype = match kind {
                        "signal" => "信号机",
                        "switch" => "道岔",
                        _ => "轨道电路",
                    };
                    let resolved = self.resolve_identity(ident, ftype, &prefix);
                    let map = match kind {
                        "signal" => &mut entry.signal,
                        "switch" => &mut entry.switch,
                        _ => &mut entry.rail,
                    };
                    for c in resolved {
                        map.insert(c, code_val);
                    }
                }
                if kind == "switch" {
                    if let Some(occ) = st_val.get("occupy").and_then(Value::as_i64) {
                        let resolved = self.resolve_identity(ident, "道岔", &prefix);
                        for c in resolved {
                            entry.switch_occupy.insert(c, occ);
                        }
                    }
                }
            }
            self.snapshots.insert(time.to_owned(), entry);
        }
    }

    fn resolve_identity(&self, ident: &str, ftype: &str, prefix: &str) -> Vec<String> {
        if let Some(f) = self.feature_by_code.get(ident) {
            if f.feature_type == ftype && ident.starts_with(prefix) {
                return vec![ident.to_owned()];
            }
        }
        let (st_part, name) = match ident.split_once('|') {
            Some((s, n)) => (Some(s), n),
            None => (None, ident),
        };
        if let Some(st9) = st_part {
            if let Some(codes) =
                self.codes_by_station_type_name
                    .get(&(st9.to_owned(), ftype.to_owned(), name.to_owned()))
            {
                return codes.clone();
            }
            if st9.len() == 9 && st9.bytes().all(|b| b.is_ascii_digit()) {
                return vec![ident.to_owned()];
            }
        }
        if let Some(codes) =
            self.codes_by_prefix_type_name
                .get(&(prefix.to_owned(), ftype.to_owned(), name.to_owned()))
        {
            return codes.clone();
        }
        vec![ident.to_owned()]
    }

    fn load_events(&mut self, path: &Path, kind: u8) {
        if !path.is_file() {
            return;
        }
        let Ok(mut rdr) = csv::ReaderBuilder::new().flexible(true).from_path(path) else {
            return;
        };
        let Ok(headers) = rdr.headers().cloned() else {
            return;
        };
        let col = |name: &str| {
            headers
                .iter()
                .position(|h| h.trim_start_matches('\u{feff}') == name)
        };
        let Some(c_code) = col("object_code") else {
            return;
        };
        let Some(c_time) = col("time") else {
            return;
        };
        let Some(c_new) = col("new_value") else {
            return;
        };
        let c_old = col("old_value");

        let target = match kind {
            0 => &mut self.signal_events,
            1 => &mut self.track_events,
            _ => &mut self.switch_events,
        };
        for rec in rdr.records().flatten() {
            let time = rec.get(c_time).unwrap_or("").trim().to_owned();
            let Ok(value) = rec.get(c_new).unwrap_or("").trim().parse::<i64>() else {
                continue;
            };
            let old_value = c_old
                .and_then(|i| rec.get(i))
                .and_then(|s| s.trim().parse::<i64>().ok());
            for code in rec.get(c_code).unwrap_or("").split(',') {
                let code = code.trim();
                if !code.is_empty() {
                    target.entry(code.to_owned()).or_default().push(EventEntry {
                        time: time.clone(),
                        value,
                        old_value,
                    });
                }
            }
        }
        for list in target.values_mut() {
            list.sort_by(|a, b| a.time.cmp(&b.time));
        }
    }

    fn load_anomalies(&mut self, path: &Path) {
        if !path.is_file() {
            return;
        }
        let Ok(mut rdr) = csv::ReaderBuilder::new().flexible(true).from_path(path) else {
            return;
        };
        let Ok(headers) = rdr.headers().cloned() else {
            return;
        };
        let col = |name: &str| {
            headers
                .iter()
                .position(|h| h.trim_start_matches('\u{feff}') == name)
        };
        let c_time = col("time");
        let c_station = col("station_code");
        let c_cat = col("category");
        let c_obj = col("object_name").or_else(|| col("device"));
        let c_ip = col("source_ip");
        let c_port = col("source_port");
        let c_detail = col("detail").or_else(|| col("message"));
        let prefix = self.station_code.get(..7).unwrap_or(&self.station_code).to_owned();

        for rec in rdr.records().flatten() {
            let time = c_time.and_then(|i| rec.get(i)).unwrap_or("").trim();
            if time.is_empty() {
                continue;
            }
            if let Some(st) = c_station.and_then(|i| rec.get(i)).map(str::trim) {
                if !st.is_empty() && !prefix.is_empty() && !st.starts_with(&prefix) {
                    continue;
                }
            }
            self.anomalies_by_time
                .entry(time.to_owned())
                .or_default()
                .push(AnomalyItem {
                    category: c_cat
                        .and_then(|i| rec.get(i))
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or("异常")
                        .to_owned(),
                    object_name: c_obj.and_then(|i| rec.get(i)).unwrap_or("").trim().to_owned(),
                    source_ip: c_ip.and_then(|i| rec.get(i)).unwrap_or("").trim().to_owned(),
                    source_port: c_port.and_then(|i| rec.get(i)).unwrap_or("").trim().to_owned(),
                    detail: c_detail.and_then(|i| rec.get(i)).unwrap_or("").trim().to_owned(),
                });
        }
    }

    fn load_frame_times(&mut self, path: &Path) {
        if path.is_file() {
            if let Ok(mut rdr) = csv::ReaderBuilder::new().flexible(true).from_path(path) {
                if let Ok(headers) = rdr.headers().cloned() {
                    let col = |name: &str| {
                        headers
                            .iter()
                            .position(|h| h.trim_start_matches('\u{feff}') == name)
                    };
                    if let (Some(cs), Some(ct)) = (col("station_code"), col("time")) {
                        let mut by_st: HashMap<String, BTreeSet<String>> = HashMap::new();
                        for rec in rdr.records().flatten() {
                            let s = rec.get(cs).unwrap_or("").trim();
                            let t = rec.get(ct).unwrap_or("").trim();
                            if !s.is_empty() && !t.is_empty() {
                                by_st.entry(s.to_owned()).or_default().insert(t.to_owned());
                            }
                        }
                        for (s, set) in by_st {
                            self.frame_times_by_station
                                .insert(s, set.into_iter().collect());
                        }
                    }
                }
            }
        }
        if self.frame_times_by_station.is_empty() {
            let mut by_st: HashMap<String, BTreeSet<String>> = HashMap::new();
            for map in [&self.signal_events, &self.track_events, &self.switch_events] {
                for (code, evs) in map {
                    let st = code.get(..9).unwrap_or(code).to_owned();
                    let entry = by_st.entry(st).or_default();
                    for ev in evs {
                        if !ev.time.is_empty() {
                            entry.insert(ev.time.clone());
                        }
                    }
                }
            }
            for (s, set) in by_st {
                self.frame_times_by_station
                    .insert(s, set.into_iter().collect());
            }
        }
    }

    fn load_frame_state_maps_csv(&mut self, path: &Path) {
        if !path.is_file() {
            return;
        }
        let Ok(mut rdr) = csv::ReaderBuilder::new().flexible(true).from_path(path) else {
            return;
        };
        let Ok(headers) = rdr.headers().cloned() else {
            return;
        };
        let col = |name: &str| {
            headers
                .iter()
                .position(|h| h.trim_start_matches('\u{feff}') == name)
        };
        let prefix = self.station_code.get(..7).unwrap_or(&self.station_code).to_owned();

        // Format A: Python wide 4-map JSON format
        if let (Some(c_st), Some(c_time), Some(c_sig)) =
            (col("station_code"), col("time"), col("signal_value_map"))
        {
            let c_st_name = col("station_name");
            let c_src = col("source_kind");
            let c_sw = col("switch_value_map");
            let c_rail = col("rail_value_map");
            let c_occ = col("switch_occupy_map");

            let mut raw_rows: Vec<(String, String, [HashMap<String, i64>; 4], bool)> = Vec::new();
            for rec in rdr.records().flatten() {
                let st = rec.get(c_st).unwrap_or("").trim().to_owned();
                let time = rec.get(c_time).unwrap_or("").trim().to_owned();
                if st.is_empty() || time.is_empty() || !st.starts_with(&prefix) {
                    continue;
                }
                let st_name = c_st_name.and_then(|i| rec.get(i)).unwrap_or("");
                let raw_interop = c_src.and_then(|i| rec.get(i)) == Some("raw_interop");
                if st_name.contains("机务段") && !raw_interop {
                    self.no_white_band_stations.insert(st.clone());
                }
                let parse_map = |idx: Option<usize>| -> HashMap<String, i64> {
                    let text = idx.and_then(|i| rec.get(i)).unwrap_or("{}");
                    let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(text) else {
                        return HashMap::new();
                    };
                    obj.into_iter()
                        .filter_map(|(k, v)| {
                            v.as_i64()
                                .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
                                .map(|n| (k, n))
                        })
                        .collect()
                };
                raw_rows.push((
                    time,
                    st,
                    [
                        parse_map(Some(c_sig)),
                        parse_map(c_sw),
                        parse_map(c_rail),
                        parse_map(c_occ),
                    ],
                    raw_interop,
                ));
            }
            raw_rows.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
            let mut composite = SnapshotMaps::default();
            for (time, st, maps, raw_interop) in raw_rows {
                for (slot, ftype) in [
                    (0usize, "信号机"),
                    (1, "道岔"),
                    (2, "轨道电路"),
                    (3, "道岔"),
                ] {
                    let target = match slot {
                        0 => &mut composite.signal,
                        1 => &mut composite.switch,
                        2 => &mut composite.rail,
                        _ => &mut composite.switch_occupy,
                    };
                    let st_pipe = format!("{st}|");
                    target.retain(|k, _| !k.starts_with(&st) && !k.starts_with(&st_pipe));
                    for (name, val) in &maps[slot] {
                        let mut codes = self
                            .codes_by_station_type_name
                            .get(&(st.clone(), ftype.to_owned(), name.clone()))
                            .cloned()
                            .unwrap_or_default();
                        if codes.is_empty() && raw_interop && st.ends_with("00") {
                            if let Some(cands) = self.codes_by_prefix_type_name.get(&(
                                prefix.clone(),
                                ftype.to_owned(),
                                name.clone(),
                            )) {
                                if cands.len() == 1 {
                                    codes = cands.clone();
                                }
                            }
                        }
                        if codes.is_empty() {
                            target.insert(format!("{st}|{name}"), *val);
                        } else {
                            for c in codes {
                                target.insert(c, *val);
                            }
                        }
                    }
                }
                self.snapshots.insert(time, composite.clone());
            }
            return;
        }

        // Format B: Rust long-table format (frame, time, device, kind, name, state)
        if let (Some(c_time), Some(c_dev), Some(c_kind), Some(c_state)) =
            (col("time"), col("device"), col("kind"), col("state"))
        {
            for rec in rdr.records().flatten() {
                let time = rec.get(c_time).unwrap_or("").trim();
                let dev = rec.get(c_dev).unwrap_or("").trim();
                let kind = rec.get(c_kind).unwrap_or("").trim();
                let Ok(val) = rec.get(c_state).unwrap_or("").trim().parse::<i64>() else {
                    continue;
                };
                if time.is_empty() {
                    continue;
                }
                let ident = dev.split_once(':').map(|(_, r)| r).unwrap_or(dev);
                let ftype = match kind {
                    "signal" => "信号机",
                    "switch" => "道岔",
                    _ => "轨道电路",
                };
                let resolved = self.resolve_identity(ident, ftype, &prefix);
                let snap = self.snapshots.entry(time.to_owned()).or_default();
                let target = match kind {
                    "signal" => &mut snap.signal,
                    "switch" => &mut snap.switch,
                    _ => &mut snap.rail,
                };
                for c in resolved {
                    target.insert(c, val);
                }
            }
        }
    }

    fn rebuild_change_timelines(&mut self) {
        let prefix = self.station_code.get(..7).unwrap_or(&self.station_code);
        let mut all_times: BTreeSet<String> = BTreeSet::new();
        let mut sig_times: BTreeSet<String> = BTreeSet::new();

        for (code, evs) in &self.signal_events {
            if code.starts_with(prefix) {
                for ev in evs {
                    if !ev.time.is_empty() {
                        all_times.insert(ev.time.clone());
                        sig_times.insert(ev.time.clone());
                    }
                }
            }
        }
        for map in [&self.track_events, &self.switch_events] {
            for (code, evs) in map {
                if code.starts_with(prefix) {
                    for ev in evs {
                        if !ev.time.is_empty() {
                            all_times.insert(ev.time.clone());
                        }
                    }
                }
            }
        }
        // Raw snapshot change times
        let mut prev: Option<(&HashMap<String, i64>, &HashMap<String, i64>, &HashMap<String, i64>)> =
            None;
        let mut prev_sig: Option<&HashMap<String, i64>> = None;
        for (t, snap) in &self.snapshots {
            if prev.is_none_or(|(ps, psw, pr)| {
                ps != &snap.signal || psw != &snap.switch || pr != &snap.rail
            }) {
                all_times.insert(t.clone());
            }
            if prev_sig.is_none_or(|ps| ps != &snap.signal) {
                sig_times.insert(t.clone());
            }
            prev = Some((&snap.signal, &snap.switch, &snap.rail));
            prev_sig = Some(&snap.signal);
        }
        for t in self.anomalies_by_time.keys() {
            all_times.insert(t.clone());
        }
        self.change_times = all_times.into_iter().collect();
        self.signal_change_times = sig_times.into_iter().collect();
    }

    fn event_value_at<'a>(events: &'a [EventEntry], time: &str) -> Option<(i64, &'a str, bool)> {
        let split = events.partition_point(|event| event.time.as_str() <= time);
        if split > 0 {
            let event = &events[split - 1];
            return Some((event.value, &event.time, false));
        }
        events.iter().find_map(|event| {
            event.old_value.map(|value| (value, event.time.as_str(), true))
        })
    }

    fn event_state_at(events: &[EventEntry], time: &str) -> (Option<i64>, String) {
        match Self::event_value_at(events, time) {
            Some((value, source, true)) => (Some(value), format!("后续变化前值反推 {source}")),
            Some((value, source, false)) => (Some(value), format!("日志保持值 {source}")),
            None => (None, "无直接状态".to_owned()),
        }
    }

    fn displayed_track_state(&self, code: &str, raw: Option<i64>) -> Option<i64> {
        let st9 = code.get(..9).unwrap_or(code);
        if raw == Some(2) && self.no_white_band_stations.contains(st9) {
            Some(0)
        } else {
            raw
        }
    }

    fn track_branch_active(
        &self,
        code: &str,
        time: &str,
        switch_states: Option<&HashMap<String, i64>>,
    ) -> bool {
        let Some(reqs) = self
            .map_data
            .as_ref()
            .and_then(|m| m.track_switch_requirements.get(code))
        else {
            return true;
        };
        for (sw_code, req_val) in reqs {
            let st = if let Some(sw_map) = switch_states {
                sw_map.get(sw_code).copied()
            } else {
                self.switch_events
                    .get(sw_code)
                    .and_then(|evs| Self::event_value_at(evs, time).map(|(value, _, _)| value))
            };
            if let Some(v) = st {
                if v != *req_val {
                    return false;
                }
            }
        }
        true
    }

    fn snapshot_at(&self, time: &str) -> Option<(&String, &SnapshotMaps)> {
        self.snapshots.range(..=time.to_owned()).next_back()
    }

    pub fn get_station_frame(&self, index: usize) -> Option<StationFramePayload> {
        if self.change_times.is_empty() {
            return None;
        }
        let idx = index.min(self.change_times.len() - 1);
        let time = &self.change_times[idx];
        let prefix = self.station_code.get(..7).unwrap_or(&self.station_code);
        let has_raw = !self.snapshots.is_empty();

        let (signals, mut switches, mut tracks, mut switch_occupy) = if has_raw {
            let snap = self
                .snapshot_at(time)
                .map(|(_, s)| s.clone())
                .unwrap_or_default();
            (snap.signal, snap.switch, snap.rail, snap.switch_occupy)
        } else {
            let mut sig = HashMap::new();
            for (c, evs) in &self.signal_events {
                if c.starts_with(prefix) {
                    if let Some((v, _, _)) = Self::event_value_at(evs, time) {
                        sig.insert(c.clone(), v);
                    }
                }
            }
            let mut sw = HashMap::new();
            for (c, evs) in &self.switch_events {
                if c.starts_with(prefix) {
                    if let Some((v, _, _)) = Self::event_value_at(evs, time) {
                        sw.insert(c.clone(), v);
                    }
                }
            }
            let mut tr = HashMap::new();
            for (c, evs) in &self.track_events {
                if c.starts_with(prefix) {
                    if let Some((v, _, _)) = Self::event_value_at(evs, time) {
                        tr.insert(c.clone(), v);
                    }
                }
            }
            (sig, sw, tr, HashMap::new())
        };

        // Apply turnout section occupancy to track circuits (exact Python _with_switch_section_states)
        if has_raw {
            if let Some(map) = &self.map_data {
                for (tc_code, reqs) in &map.track_switch_requirements {
                    if matches!(tracks.get(tc_code), Some(0 | 1 | 2 | 4)) {
                        continue;
                    }
                    let states: Vec<i64> = reqs
                        .keys()
                        .filter_map(|sw| switch_occupy.get(sw).copied())
                        .collect();
                    if states.contains(&1) {
                        tracks.insert(tc_code.clone(), 1);
                    } else if states.contains(&2) && tracks.get(tc_code) != Some(&1) {
                        tracks.insert(tc_code.clone(), 2);
                    }
                }
                // Derive switch occupancy from active track circuits when unknown
                let mut sec_occ: HashMap<String, i64> = HashMap::new();
                for (tc_code, reqs) in &map.track_switch_requirements {
                    if let Some(&ts) = tracks.get(tc_code) {
                        if matches!(ts, 0 | 1 | 2)
                            && self.track_branch_active(tc_code, time, Some(&switches))
                        {
                            for sw_code in reqs.keys() {
                                let prev = sec_occ.get(sw_code).copied();
                                if prev != Some(1) && (ts != 0 || prev.is_none()) {
                                    sec_occ.insert(sw_code.clone(), ts);
                                }
                            }
                        }
                    }
                }
                for (sw_code, ts) in sec_occ {
                    if switch_occupy.get(&sw_code).copied().unwrap_or(-1) == -1 {
                        switch_occupy.insert(sw_code, ts);
                    }
                }
            }
        }

        // Filter tracks by branch activity & locomotive depot rule
        let mut display_tracks = HashMap::new();
        for (code, raw_val) in &tracks {
            if !code.starts_with(prefix) {
                continue;
            }
            let Some(val) = self.displayed_track_state(code, Some(*raw_val)) else {
                continue;
            };
            if val == 0 {
                continue;
            }
            if !self.track_branch_active(code, time, if has_raw { Some(&switches) } else { None }) {
                continue;
            }
            display_tracks.insert(code.clone(), val);
        }
        switches.retain(|k, v| k.starts_with(prefix) && matches!(*v, 2 | 3 | 4 | -1));

        // Compute diff vs previous snapshot for info & detail panel
        let mut sig_changes = Vec::new();
        let mut track_changes = Vec::new();
        let mut sw_changes = Vec::new();
        if has_raw {
            if let Some(cur) = self.snapshots.get(time) {
                let prev = self.snapshots.range(..time.to_owned()).next_back().map(|(_, s)| s);
                for (c, &v) in &cur.signal {
                    if prev.and_then(|p| p.signal.get(c)) != Some(&v) {
                        sig_changes.push((c.clone(), v));
                    }
                }
                for (c, &v) in &cur.rail {
                    if prev.and_then(|p| p.rail.get(c)) != Some(&v) {
                        track_changes.push((c.clone(), v));
                    }
                }
                for (c, &v) in &cur.switch {
                    if prev.and_then(|p| p.switch.get(c)) != Some(&v) {
                        sw_changes.push((c.clone(), v));
                    }
                }
            }
        } else {
            for (c, evs) in &self.signal_events {
                if c.starts_with(prefix) {
                    for ev in evs {
                        if ev.time == *time {
                            sig_changes.push((c.clone(), ev.value));
                        }
                    }
                }
            }
            for (c, evs) in &self.track_events {
                if c.starts_with(prefix) {
                    for ev in evs {
                        if ev.time == *time {
                            track_changes.push((c.clone(), ev.value));
                        }
                    }
                }
            }
            for (c, evs) in &self.switch_events {
                if c.starts_with(prefix) {
                    for ev in evs {
                        if ev.time == *time {
                            sw_changes.push((c.clone(), ev.value));
                        }
                    }
                }
            }
        }
        sig_changes.sort_by(|a, b| a.0.cmp(&b.0));
        track_changes.sort_by(|a, b| a.0.cmp(&b.0));
        sw_changes.sort_by(|a, b| a.0.cmp(&b.0));

        let name_of = |code: &str| -> String {
            self.feature_by_code
                .get(code)
                .map(|f| if f.name.is_empty() { code.to_owned() } else { f.name.clone() })
                .unwrap_or_else(|| code.split_once('|').map(|(_, n)| n).unwrap_or(code).to_owned())
        };

        let mut labels = Vec::new();
        for (c, v) in &sig_changes {
            let st = if has_raw {
                aspect_label(*v)
            } else if *v == 3 {
                "开放"
            } else if *v == 4 {
                "关闭"
            } else {
                "未知"
            };
            labels.push(format!("信号{}={st}", name_of(c)));
        }
        for (c, v) in &track_changes {
            let st = match *v {
                0 => "空闲",
                1 => "占用",
                2 => "锁闭",
                4 => "未知",
                _ => "未知",
            };
            labels.push(format!("光带{}={st}", name_of(c)));
        }
        for (c, v) in &sw_changes {
            let st = match *v {
                2 => "定位",
                3 => "反位",
                4 => "转换中",
                -1 => "未知",
                _ => "未知",
            };
            labels.push(format!("道岔{}={st}", name_of(c)));
        }
        let total_changes = labels.len();
        let shown: Vec<String> = labels.into_iter().take(8).collect();
        let mut change_text = if shown.is_empty() {
            "无可识别设备".to_owned()
        } else {
            shown.join("、")
        };
        if total_changes > 8 {
            change_text.push_str(&format!(" 等{total_changes}项"));
        }

        let anomalies = self.anomalies_by_time.get(time).cloned().unwrap_or_default();
        let has_anomaly = !anomalies.is_empty();
        let anomaly_text = if has_anomaly {
            format!("；异常记录 {}", anomalies.len())
        } else {
            String::new()
        };
        let title_warn = if has_anomaly { " ⚠" } else { "" };
        let title = format!(
            "{}{}  ·  {}（全站设备回放）",
            self.station_name, title_warn, self.station_code
        );
        let info_text = format!(
            "全站设备回放　状态时刻 {time}　本帧变化：信号{}、光带{}、道岔{}；{change_text}{anomaly_text}　下一帧直接跳至下一次设备变化或异常",
            sig_changes.len(),
            track_changes.len(),
            sw_changes.len()
        );

        let sig_idx = self
            .signal_change_times
            .partition_point(|t| t.as_str() < time.as_str())
            + if self.signal_change_times.is_empty() { 0 } else { 1 };
        let changed_sig_text = if sig_changes.is_empty() {
            "无信号变化".to_owned()
        } else {
            sig_changes
                .iter()
                .map(|(c, _)| name_of(c))
                .collect::<Vec<_>>()
                .join("、")
        };
        let mut lines = vec![
            format!("状态时刻：{time}"),
            format!("回放帧索引：{}/{}", idx + 1, self.change_times.len()),
            format!(
                "信号变化时间点索引：{sig_idx}/{}",
                self.signal_change_times.len()
            ),
            format!("本帧变化信号：{changed_sig_text}"),
            format!("本帧异常记录：{}", anomalies.len()),
            String::new(),
        ];
        if has_anomaly {
            lines.push("异常记录：".to_owned());
            for item in &anomalies {
                lines.push(format!(
                    "- {}｜{}｜{}:{}｜{}",
                    item.category, item.object_name, item.source_ip, item.source_port, item.detail
                ));
            }
            lines.push(String::new());
        }
        let format_map = |label: &str, m: &HashMap<String, i64>| -> String {
            let mut display: BTreeMap<String, i64> = BTreeMap::new();
            for (k, &v) in m {
                let n = name_of(k);
                if display.get(&n).is_none_or(|&old| old == v) {
                    display.insert(n, v);
                } else {
                    let st9 = k.get(..9).unwrap_or(k);
                    display.insert(format!("{n}({st9})"), v);
                }
            }
            let entries: Vec<String> = display
                .into_iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect();
            format!("{label}: {{{}}}", entries.join(", "))
        };
        lines.push(format_map("signalValueMap", &signals));
        lines.push(String::new());
        lines.push(format_map("switchValueMap", &switches));
        lines.push(String::new());
        lines.push(format_map("railValueMap", &tracks));
        lines.push(String::new());
        lines.push(format_map("switchOccupyMap", &switch_occupy));

        let anomaly_suffix = if has_anomaly {
            format!(" · 异常 {}", anomalies.len())
        } else {
            String::new()
        };
        let detail_header = format!(
            "{} · 回放帧 {}/{} · 原始设备状态快照{anomaly_suffix}",
            self.station_name,
            idx + 1,
            self.change_times.len()
        );

        Some(StationFramePayload {
            index: idx,
            total: self.change_times.len(),
            time: time.clone(),
            title,
            info_text,
            detail_header,
            detail_text: lines.join("\n").trim_end().to_owned(),
            has_anomaly,
            signals,
            tracks: display_tracks,
            switches,
            switch_occupy,
            raw_signal_values: has_raw,
        })
    }

    fn split_codes(val: &str) -> Vec<String> {
        val.split(',')
            .map(|s| s.trim().split('=').next().unwrap_or("").trim())
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect()
    }

    fn device_cycle_end_time(
        events: &[EventEntry],
        anchor: &str,
        active_states: &[i64],
        end_state: i64,
    ) -> Option<String> {
        let mut st = None;
        for ev in events {
            if ev.time.as_str() > anchor {
                break;
            }
            st = Some(ev.value);
        }
        if st.is_none() {
            for ev in events {
                if ev.time.as_str() > anchor {
                    if let Some(old) = ev.old_value {
                        st = Some(old);
                        break;
                    }
                }
            }
        }
        if !st.is_some_and(|v| active_states.contains(&v)) {
            return None;
        }
        events
            .iter()
            .find(|ev| ev.time.as_str() > anchor && ev.value == end_state)
            .map(|ev| ev.time.clone())
    }

    fn route_reference_time(row: &HashMap<String, String>) -> String {
        for key in [
            "complete_route_full_open_time",
            "route_full_open_time",
            "open_time",
        ] {
            if let Some(v) = row.get(key).filter(|s| !s.is_empty()) {
                return v.clone();
            }
        }
        String::new()
    }

    pub fn route_change_times(&self, row: &HashMap<String, String>) -> Vec<String> {
        let get = |k: &str| row.get(k).map(String::as_str).unwrap_or("");
        let mut signal_codes: HashSet<String> = Self::split_codes(
            if !get("complete_signal_chain_codes").is_empty() {
                get("complete_signal_chain_codes")
            } else {
                get("signal_chain_codes")
            },
        )
        .into_iter()
        .collect();
        signal_codes.extend(Self::split_codes(get("open_signal_code")));
        signal_codes.extend(Self::split_codes(get("via_signal_codes")));
        signal_codes.extend(Self::split_codes(get("end_signal_codes")));
        let end_codes: HashSet<String> = Self::split_codes(
            if !get("complete_end_signal_codes").is_empty() {
                get("complete_end_signal_codes")
            } else {
                get("end_signal_codes")
            },
        )
        .into_iter()
        .collect();
        let mut track_codes: HashSet<String> = Self::split_codes(
            if !get("complete_track_circuit_codes").is_empty() {
                get("complete_track_circuit_codes")
            } else {
                get("track_circuit_codes")
            },
        )
        .into_iter()
        .collect();
        track_codes.extend(Self::split_codes(get("approach_track_circuit_codes")));

        let reference = Self::route_reference_time(row);
        let mut times = BTreeSet::new();
        for code in &signal_codes {
            if let Some(evs) = self.signal_events.get(code) {
                if end_codes.contains(code) {
                    for ev in evs {
                        if ev.time <= reference {
                            times.insert(ev.time.clone());
                        }
                    }
                    continue;
                }
                let cycle_end = Self::device_cycle_end_time(evs, &reference, &[3], 4);
                for ev in evs {
                    if cycle_end.as_ref().is_none_or(|ce| &ev.time <= ce) {
                        times.insert(ev.time.clone());
                    }
                }
            }
        }
        for code in &track_codes {
            if let Some(evs) = self.track_events.get(code) {
                let cycle_end = Self::device_cycle_end_time(evs, &reference, &[1, 2], 0);
                for ev in evs {
                    if cycle_end.as_ref().is_none_or(|ce| &ev.time <= ce) {
                        times.insert(ev.time.clone());
                    }
                }
            }
        }
        let start = [
            get("complete_route_set_start_time"),
            get("route_set_start_time"),
            get("open_time"),
        ]
        .into_iter()
        .find(|s| !s.is_empty())
        .unwrap_or("");
        let end = [
            get("complete_route_end_time"),
            get("route_end_time"),
            get("close_time"),
        ]
        .into_iter()
        .find(|s| !s.is_empty())
        .unwrap_or("");
        if !start.is_empty() {
            times.retain(|t| t.as_str() >= start);
            times.insert(start.to_owned());
        }
        if !end.is_empty() {
            times.retain(|t| t.as_str() <= end);
            times.insert(end.to_owned());
        }
        if times.len() < 2 {
            let anchor = [
                get("complete_route_full_open_time"),
                get("route_full_open_time"),
                get("route_set_start_time"),
                get("complete_route_set_start_time"),
                get("open_time"),
            ]
            .into_iter()
            .filter(|s| !s.is_empty())
            .max()
            .unwrap_or("");
            let prefix = get("station_code").get(..7).unwrap_or(get("station_code"));
            let mut st_end = "";
            for (c, ft) in &self.frame_times_by_station {
                if c.starts_with(prefix) {
                    if let Some(last) = ft.last() {
                        if last.as_str() > st_end {
                            st_end = last.as_str();
                        }
                    }
                }
            }
            if !anchor.is_empty() {
                times.insert(anchor.to_owned());
                if st_end >= anchor {
                    times.insert(st_end.to_owned());
                }
            }
        }
        times.into_iter().collect()
    }

    pub fn get_route_frame(
        &self,
        row: &HashMap<String, String>,
        phase: &str,
        current_time: &str,
    ) -> RouteFramePayload {
        let get = |k: &str| row.get(k).map(String::as_str).unwrap_or("");
        let reference = Self::route_reference_time(row);
        let mut frame_times = self.route_change_times(row);
        if frame_times.is_empty() {
            let prefix = get("station_code").get(..7).unwrap_or(get("station_code"));
            let mut set = BTreeSet::new();
            for (c, ft) in &self.frame_times_by_station {
                if c.starts_with(prefix) {
                    set.extend(ft.iter().cloned());
                }
            }
            frame_times = set.into_iter().collect();
        }
        let target_time = if phase == "full" || current_time.is_empty() {
            reference.clone()
        } else if phase == "before" {
            let idx = frame_times.partition_point(|t| t.as_str() < current_time);
            if idx == 0 {
                let start = [
                    get("complete_route_set_start_time"),
                    get("route_set_start_time"),
                    get("open_time"),
                ]
                .into_iter()
                .find(|s| !s.is_empty())
                .unwrap_or("");
                let detail = if start.is_empty() {
                    String::new()
                } else {
                    format!("\n起始时刻：{start}")
                };
                return RouteFramePayload {
                    boundary_alert: Some(format!(
                        "当前已是该进路允许查看的第一帧，不能继续查看前一帧。{detail}"
                    )),
                    title: String::new(),
                    info_text: String::new(),
                    display_time: current_time.to_owned(),
                    reference_time: reference,
                    phase: phase.to_owned(),
                    has_prev: false,
                    has_next: frame_times.len() > 1,
                    can_autoplay: frame_times.len() > 1,
                    active_signals: HashMap::new(),
                    shunting_signal_codes: vec![],
                    raw_signal_values: !self.snapshots.is_empty(),
                    track_overlays: vec![],
                    point_overlays: vec![],
                    route_bounds: None,
                };
            }
            frame_times[idx - 1].clone()
        } else {
            let idx = frame_times.partition_point(|t| t.as_str() <= current_time);
            if idx >= frame_times.len() {
                let end = [
                    get("complete_route_end_time"),
                    get("route_end_time"),
                    get("close_time"),
                ]
                .into_iter()
                .find(|s| !s.is_empty())
                .unwrap_or("");
                let detail = if end.is_empty() {
                    String::new()
                } else {
                    format!("\n截止时刻：{end}")
                };
                return RouteFramePayload {
                    boundary_alert: Some(format!(
                        "当前已是该进路允许查看的最后一帧，不能继续查看后一帧。{detail}"
                    )),
                    title: String::new(),
                    info_text: String::new(),
                    display_time: current_time.to_owned(),
                    reference_time: reference,
                    phase: phase.to_owned(),
                    has_prev: frame_times.len() > 1,
                    has_next: false,
                    can_autoplay: frame_times.len() > 1,
                    active_signals: HashMap::new(),
                    shunting_signal_codes: vec![],
                    raw_signal_values: !self.snapshots.is_empty(),
                    track_overlays: vec![],
                    point_overlays: vec![],
                    route_bounds: None,
                };
            }
            frame_times[idx].clone()
        };

        let render_phase = if target_time < reference {
            "before"
        } else if target_time == reference {
            "full"
        } else {
            "after"
        };

        let complete_signals = Self::split_codes(
            if !get("complete_signal_chain_codes").is_empty() {
                get("complete_signal_chain_codes")
            } else {
                get("signal_chain_codes")
            },
        );
        let end_signals: HashSet<String> = Self::split_codes(
            if !get("complete_end_signal_codes").is_empty() {
                get("complete_end_signal_codes")
            } else {
                get("end_signal_codes")
            },
        )
        .into_iter()
        .collect();
        let mut route_open: HashSet<String> = complete_signals
            .iter()
            .filter(|c| !end_signals.contains(*c))
            .cloned()
            .collect();
        if route_open.is_empty() {
            route_open.extend(Self::split_codes(get("open_signal_code")));
            route_open.extend(Self::split_codes(get("via_signal_codes")));
        }

        let start_codes = Self::split_codes(get("open_signal_code"));
        let is_shunting = get("route_mode") == "调车"
            || (get("route_mode").is_empty()
                && start_codes.iter().any(|c| {
                    self.feature_by_code.get(c).is_some_and(|f| {
                        f.function_type == 5
                            || (f.function_type == 2 && f.name.to_uppercase().starts_with('S'))
                    })
                }));
        let shunting_signal_codes: Vec<String> = if is_shunting {
            route_open
                .iter()
                .filter(|c| {
                    self.feature_by_code
                        .get(*c)
                        .is_some_and(|f| f.function_type == 2)
                })
                .cloned()
                .collect()
        } else {
            vec![]
        };

        let mut active_signal_set: HashSet<String> = end_signals.clone();
        active_signal_set.extend(route_open.iter().cloned());

        let has_raw = !self.snapshots.is_empty();
        let raw_sig_map = if has_raw {
            self.snapshot_at(&target_time)
                .map(|(_, s)| s.signal.clone())
                .unwrap_or_default()
        } else {
            HashMap::new()
        };

        let mut active_signals = HashMap::new();
        for code in &active_signal_set {
            let released = route_open.contains(code)
                && self
                    .signal_events
                    .get(code)
                    .and_then(|evs| Self::device_cycle_end_time(evs, &reference, &[3], 4))
                    .is_some_and(|ce| target_time >= ce);
            let closed_term = end_signals.contains(code)
                && self
                    .signal_events
                    .get(code)
                    .and_then(|evs| Self::event_state_at(evs, &reference).0)
                    == Some(4);
            if let Some(&v) = raw_sig_map.get(code) {
                active_signals.insert(code.clone(), v);
            } else {
                let mut val = self
                    .signal_events
                    .get(code)
                    .and_then(|evs| Self::event_state_at(evs, &target_time).0);
                if val.is_none() && render_phase != "before" && route_open.contains(code) {
                    val = Some(3);
                }
                if released || closed_term {
                    val = Some(4);
                }
                if let Some(v) = val {
                    active_signals.insert(code.clone(), v);
                }
            }
        }

        // Route tracks & approach tracks
        let path_codes = Self::split_codes(
            if !get("complete_track_circuit_codes").is_empty() {
                get("complete_track_circuit_codes")
            } else {
                get("track_circuit_codes")
            },
        );
        let mut approach_codes = Self::split_codes(get("approach_track_circuit_codes"));
        if approach_codes.is_empty() {
            if let Some(first_sig) = start_codes.first() {
                if let Some(adj) = self
                    .map_data
                    .as_ref()
                    .and_then(|m| m.signal_adjacent_tracks.get(first_sig))
                {
                    let path_set: HashSet<&str> = path_codes.iter().map(String::as_str).collect();
                    approach_codes = adj
                        .iter()
                        .filter(|c| !path_set.contains(c.as_str()))
                        .cloned()
                        .collect();
                }
            }
        }

        let open_time = if !get("complete_route_full_open_time").is_empty() {
            get("complete_route_full_open_time")
        } else {
            get("open_time")
        };
        let is_yd = get("signal_source").eq_ignore_ascii_case("yd");
        let route_color = if is_yd { "#9b6bdf" } else { "#20c760" };
        let route_color_name = if is_yd { "紫色" } else { "绿色" };
        let first_tc = path_codes.first().map(String::as_str).unwrap_or("");
        let last_tc = path_codes.last().map(String::as_str).unwrap_or("");

        let mut track_overlays = Vec::new();
        let mut bounds: Option<[f64; 4]> = None;
        let mut extend = |f: &MapFeature| {
            for part in &f.parts {
                for p in part {
                    bounds = Some(match bounds {
                        None => [p[0], p[1], p[0], p[1]],
                        Some(b) => [b[0].min(p[0]), b[1].min(p[1]), b[2].max(p[0]), b[3].max(p[1])],
                    });
                }
            }
        };

        for code in &path_codes {
            let Some(f) = self.feature_by_code.get(code) else {
                continue;
            };
            if !self.track_branch_active(code, &target_time, None) {
                continue;
            }
            let evs = self.track_events.get(code).map(Vec::as_slice).unwrap_or(&[]);
            if let Some(ce) = Self::device_cycle_end_time(evs, &reference, &[1, 2], 0) {
                if target_time >= ce {
                    extend(f);
                    continue;
                }
            }
            let (raw_st, mut src) = Self::event_state_at(evs, &target_time);
            let st = self.displayed_track_state(code, raw_st);
            let was_occ = evs
                .iter()
                .any(|e| e.value == 1 && e.time.as_str() >= open_time && e.time <= target_time);
            let st9 = code.get(..9).unwrap_or(code);
            let has_tc = self
                .configured_tracks_by_station
                .get(st9)
                .is_some_and(|set| set.contains(&f.name));
            if !has_tc && st != Some(1) && !was_occ {
                extend(f);
                continue;
            }
            let (color, width, z, state_name) = if st == Some(1) {
                let boundary = if code == first_tc {
                    "（首段允许占用）"
                } else if code == last_tc {
                    "（末段允许占用）"
                } else {
                    "（中间走行区段）"
                };
                ("#e03131", 6.2, 12, format!("红光带/占用{boundary}"))
            } else if st == Some(2) {
                (
                    route_color,
                    5.4,
                    11,
                    format!("白光带/锁闭且空闲（{route_color_name}显示）"),
                )
            } else if matches!(render_phase, "before" | "after") {
                extend(f);
                continue;
            } else if was_occ {
                ("#62666b", 4.6, 10, "已占用后出清".to_owned())
            } else {
                src = format!(
                    "由连续进路锁闭关系推断；原始轨道值={}",
                    st.map(|v| v.to_string()).unwrap_or_else(|| "无".to_owned())
                );
                (
                    route_color,
                    5.4,
                    10,
                    format!("进路已建立、尚未占用（{route_color_name}显示）"),
                )
            };
            extend(f);
            track_overlays.push(RouteTrackOverlay {
                code: code.clone(),
                color: color.to_owned(),
                width,
                z,
                tooltip: format!(
                    "进路轨道电路  {}\n{}\n状态：{state_name}\n显示时刻：{target_time}\n依据：{src}",
                    f.name, f.code
                ),
            });
        }

        let path_set: HashSet<&str> = path_codes.iter().map(String::as_str).collect();
        let mut approach_states = Vec::new();
        for code in &approach_codes {
            if path_set.contains(code.as_str()) {
                continue;
            }
            let Some(f) = self.feature_by_code.get(code) else {
                continue;
            };
            if !self.track_branch_active(code, &target_time, None) {
                continue;
            }
            let evs = self.track_events.get(code).map(Vec::as_slice).unwrap_or(&[]);
            let (raw_st, src) = Self::event_state_at(evs, &target_time);
            let st = self.displayed_track_state(code, raw_st);
            let was_occ = evs
                .iter()
                .any(|e| e.value == 1 && e.time.as_str() >= open_time && e.time <= target_time);
            let (color, width, z, st_name) = if st == Some(1) {
                ("#e03131", 6.2, 13, "接近区段占用")
            } else if st == Some(2) {
                ("#20c760", 5.4, 9, "接近区段锁闭且空闲")
            } else if was_occ {
                ("#62666b", 4.8, 9, "接近区段已出清")
            } else {
                ("#c7c9cc", 4.2, 9, "接近区段空闲")
            };
            extend(f);
            approach_states.push(format!("{}={}", f.name, st_name.replace("接近区段", "")));
            track_overlays.push(RouteTrackOverlay {
                code: code.clone(),
                color: color.to_owned(),
                width,
                z,
                tooltip: format!(
                    "始端信号外方接近区段  {}\n{}\n状态：{st_name}\n显示时刻：{target_time}\n依据：{src}",
                    f.name, f.code
                ),
            });
        }

        // Point highlights: start signal, via signals, end signals, required switches
        let mut point_overlays = Vec::new();
        let mut push_point = |code: &str, color: &str, factor: f32| {
            let Some(f) = self.feature_by_code.get(code) else {
                return;
            };
            extend(f);
            let (sw_state, tooltip) = if f.feature_type == "道岔" {
                let evs = self.switch_events.get(code).map(Vec::as_slice).unwrap_or(&[]);
                let (st, src) = Self::event_state_at(evs, &target_time);
                let label = match st {
                    Some(2) => "定位",
                    Some(3) => "反位",
                    Some(4) => "转换中/四开",
                    _ => "未知/数据不完整",
                };
                (
                    st,
                    format!("道岔  {}\n{}\n状态：{label}\n显示时刻：{target_time}\n依据：{src}", f.name, f.code),
                )
            } else {
                (None, format!("{}  {}\n{}", f.feature_type, f.name, f.code))
            };
            point_overlays.push(RoutePointOverlay {
                code: code.to_owned(),
                feature_type: f.feature_type.clone(),
                color: color.to_owned(),
                radius_factor: factor,
                switch_state: sw_state,
                tooltip,
            });
        };
        for c in &start_codes {
            push_point(c, "#1971c2", 4.0);
        }
        for c in Self::split_codes(get("via_signal_codes")) {
            push_point(&c, "#15aabf", 3.5);
        }
        for c in Self::split_codes(get("end_signal_codes")) {
            push_point(&c, "#7048e8", 4.0);
        }
        let sw_codes = Self::split_codes(
            if !get("complete_required_switch_codes").is_empty() {
                get("complete_required_switch_codes")
            } else {
                get("required_switch_codes")
            },
        );
        for c in sw_codes {
            push_point(&c, "#f59f00", 4.5);
        }

        let signal_chain = if !get("complete_signal_chain").is_empty() {
            get("complete_signal_chain").to_owned()
        } else if !get("signal_chain").is_empty() {
            get("signal_chain").to_owned()
        } else {
            let parts: Vec<String> = [
                get("open_signal").to_owned(),
                get("via_signals").replace(',', "→"),
                get("end_signals").replace(',', "→"),
            ]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect();
            parts.join("→")
        };
        let phase_name = if target_time == reference {
            "当前进路帧"
        } else if target_time < reference {
            "前一帧回放"
        } else {
            "后一帧回放"
        };
        let seg_count: i64 = get("complete_route_segment_count").parse().unwrap_or(1);
        let group_count = if !get("complete_route_group_signal_count").is_empty() {
            get("complete_route_group_signal_count")
        } else {
            get("route_group_signal_count")
        };
        let full_count = if seg_count > 1 {
            group_count
        } else {
            get("route_full_open_signal_count")
        };
        let count_text = if !full_count.is_empty() && !group_count.is_empty() {
            format!("  最全时信号 {full_count}/{group_count}")
        } else {
            String::new()
        };
        let seg_text = if seg_count > 1 {
            format!("  基本进路 {seg_count}段")
        } else {
            String::new()
        };
        let approach_text = if approach_states.is_empty() {
            String::new()
        } else {
            format!("  始端外方 {}", approach_states.join("、"))
        };
        let info_text = format!(
            "进路 {}　信号链 {}　{} / 可信度{}　{phase_name}{count_text}{seg_text}　状态时刻 {target_time}　首段/末段允许占用{approach_text}",
            get("route_id"),
            if signal_chain.is_empty() { "未确定" } else { &signal_chain },
            get("route_kind"),
            get("confidence"),
        );

        let cur_idx_left = frame_times.partition_point(|t| t.as_str() < target_time.as_str());
        let cur_idx_right = frame_times.partition_point(|t| t.as_str() <= target_time.as_str());

        RouteFramePayload {
            boundary_alert: None,
            title: format!("{}  ·  {}（进路回放）", self.station_name, self.station_code),
            info_text,
            display_time: target_time,
            reference_time: reference,
            phase: render_phase.to_owned(),
            has_prev: cur_idx_left > 0,
            has_next: cur_idx_right < frame_times.len(),
            can_autoplay: frame_times.len() > 1,
            active_signals,
            shunting_signal_codes,
            raw_signal_values: has_raw,
            track_overlays,
            point_overlays,
            route_bounds: bounds,
        }
    }
}
