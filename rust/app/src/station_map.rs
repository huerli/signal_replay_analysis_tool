use eframe::egui::{self, Color32, Pos2, Stroke, Vec2};
use serde_json::{json, Value};
use std::{
    collections::{HashMap, HashSet},
    path::Path,
};
const BASE: Color32 = Color32::from_rgb(85, 120, 182);
const TRACK: Color32 = Color32::from_rgb(133, 160, 217);
#[derive(Default)]
pub struct StationMap {
    features: Vec<Feature>,
    bounds: [f64; 4],
    zoom: f32,
    pan: Vec2,
    selected: Option<usize>,
    focus: Option<[f64; 2]>,
    title: String,
    route: HashSet<String>,
    route_yd: bool,
    route_fit: Option<[f64; 4]>,
    text_size: f32,
    label_threshold: f32,
    track_requirements: HashMap<String, Vec<(String, i64)>>,
    configured_tracks: HashSet<String>,
    geometry: Vec<FeatureGeometry>,
    switches: HashMap<String, usize>,
    display_names: HashMap<String, String>,
    draw_order: Vec<usize>,
    frame_key: Option<Option<usize>>,
    frame_states: Vec<FeatureState>,
}
#[derive(Clone, Copy, Default, Debug, PartialEq)]
struct FeatureState {
    value: Option<i64>,
    active: bool,
}
#[derive(Default)]
struct FeatureGeometry {
    bounds: [f64; 4],
    switch_legs: Vec<usize>,
    switch_vectors: Vec<Vec2>,
}
#[derive(Default)]
struct Feature {
    kind: String,
    code: String,
    name: String,
    parts: Vec<Vec<[f64; 2]>>,
    location: String,
    source_code: String,
    function_type: i64,
    angle: f64,
    posi_side: i64,
    install_type: i64,
    attach: i64,
    category: i64,
    surveying: bool,
}
fn table_exists(db: &rusqlite::Connection, name: &str) -> Result<bool, String> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1)",
        [name],
        |row| row.get(0),
    )
    .map_err(|error| format!("读取地图表结构失败：{error}"))
}

fn fitted_bounds(bounds: [f64; 4], route: bool, station: [f64; 4]) -> [f64; 4] {
    let span = (bounds[2] - bounds[0])
        .max(bounds[3] - bounds[1])
        .max(0.001);
    let padding = if route {
        span.max((station[2] - station[0]).max(station[3] - station[1]) / 200.) * 0.25
    } else {
        span * 0.04
    };
    [
        bounds[0] - padding,
        bounds[1] - padding,
        bounds[2] + padding,
        bounds[3] + padding,
    ]
}

fn columns(db: &rusqlite::Connection, table: &str) -> HashSet<String> {
    db.prepare(&format!("PRAGMA table_info({table})"))
        .and_then(|mut s| {
            s.query_map([], |r| {
                r.get::<_, String>(1).map(|name| name.to_lowercase())
            })?
            .collect()
        })
        .unwrap_or_default()
}
fn col(cols: &HashSet<String>, alias: &str, name: &str) -> String {
    if cols.contains(name) {
        format!("COALESCE({alias}.{name},0)")
    } else {
        "0".into()
    }
}
impl StationMap {
    pub fn station_title(&self) -> String {
        if self.title.is_empty() {
            "尚未载入站场平面图".into()
        } else {
            self.title.clone()
        }
    }
    pub fn display_name(&self, identity: &str) -> String {
        if !self.display_names.is_empty() {
            return self
                .display_names
                .get(identity)
                .map(|name| {
                    if name.is_empty() {
                        identity.to_owned()
                    } else {
                        name.clone()
                    }
                })
                .unwrap_or_else(|| identity.rsplit('|').next().unwrap_or(identity).into());
        }
        self.features
            .iter()
            .find(|feature| {
                feature.kind != "标签"
                    && (feature.code == identity
                        || feature.name == identity
                        || identity.split_once('|').is_some_and(|(yard, name)| {
                            feature.code.starts_with(yard) && feature.name == name
                        }))
            })
            .map(|feature| {
                if feature.name.is_empty() {
                    identity.into()
                } else {
                    feature.name.clone()
                }
            })
            .unwrap_or_else(|| identity.rsplit('|').next().unwrap_or(identity).into())
    }
    pub fn set_configured_devices(&mut self, devices: &[Value]) {
        self.configured_tracks = devices
            .iter()
            .filter(|device| {
                matches!(
                    device["kind"].as_str(),
                    Some("track" | "railway" | "轨道电路")
                )
            })
            .flat_map(|device| {
                ["code", "name"]
                    .into_iter()
                    .filter_map(|field| device[field].as_str().map(str::to_owned))
            })
            .collect();
    }

    fn displayed_track_state(&self, feature: &Feature, frame: Option<&Value>) -> Option<i64> {
        let direct = device_state(frame, feature);
        if direct == Some(2)
            && frame
                .and_then(|frame| frame["noWhiteBandStations"].as_array())
                .is_some_and(|stations| {
                    stations
                        .iter()
                        .filter_map(Value::as_str)
                        .any(|station| feature.code.starts_with(station))
                })
        {
            return Some(0);
        }
        if matches!(direct, Some(0 | 1 | 2 | 4)) {
            return direct;
        }
        let mut locked = false;
        for (switch_code, _) in self
            .track_requirements
            .get(&feature.code)
            .into_iter()
            .flatten()
        {
            if let Some(switch) = self.switch_feature(switch_code) {
                match device_field(frame, switch, "occupy") {
                    Some(1) => return Some(1),
                    Some(2) => locked = true,
                    _ => {}
                }
            }
        }
        if locked {
            Some(2)
        } else {
            direct
        }
    }

    pub fn zoom_percent(&self) -> f32 {
        self.zoom.max(1e-3) * 100.
    }
    pub fn set_text_options(&mut self, base_size: f32, threshold_percent: f32) {
        self.text_size = base_size;
        self.label_threshold = threshold_percent;
    }
    pub fn selected_details(&self, frame: Option<&Value>) -> Option<Value> {
        let selected = self.features.get(self.selected?)?;
        let f = if selected.kind == "标签" {
            self.features
                .iter()
                .find(|feature| feature.kind != "标签" && feature.code == selected.code)
                .unwrap_or(selected)
        } else if selected.kind == "道岔股道" {
            self.features
                .iter()
                .find(|feature| feature.kind == "道岔" && feature.code == selected.source_code)
                .unwrap_or(selected)
        } else {
            selected
        };
        let state = device_state(frame, f);
        Some(
            json!({"kind":f.kind,"name":f.name,"code":f.code,"state":state,"stateLabel":state_label(&f.kind,state),"functionType":f.function_type,"installType":f.install_type,"angle":f.angle,"positionSide":f.posi_side,"attach":f.attach}),
        )
    }
    pub fn set_route(&mut self, codes: Vec<String>, yd: bool) {
        self.route = codes.into_iter().collect();
        self.route_yd = yd;
        self.route_fit = None;
    }
    pub fn clear_route(&mut self) {
        self.route.clear();
        self.route_fit = None;
    }
    pub fn fit_route(&mut self) {
        let mut b = [
            f64::INFINITY,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::NEG_INFINITY,
        ];
        for f in &self.features {
            if self.route.contains(&f.code) {
                extend_bounds(&mut b, &f.parts)
            }
        }
        if b[0].is_finite() {
            self.route_fit = Some(b);
            self.zoom = 1.;
            self.pan = Vec2::ZERO;
            self.focus = None;
        }
    }
    pub fn reset(&mut self) {
        self.zoom = 1.;
        self.pan = Vec2::ZERO;
        self.focus = None;
        self.route_fit = None;
    }
    pub fn highlight(&mut self, identity: &str) -> bool {
        if let Some(i) = self
            .features
            .iter()
            .position(|f| f.code == identity || f.name == identity)
        {
            self.selected = Some(i);
            self.focus = self.features[i]
                .parts
                .first()
                .and_then(|p| p.first())
                .copied();
            self.zoom = 4.;
            self.pan = Vec2::ZERO;
            self.route_fit = None;
            true
        } else {
            false
        }
    }
    pub fn load(path: &Path, station: &str) -> Result<Self, String> {
        let db =
            rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
                .map_err(|e| e.to_string())?;
        let pattern = format!("{}%", station.get(..7).unwrap_or(station));
        let station_name = if table_exists(&db, "t_station")? {
            db.prepare("SELECT name FROM t_station WHERE code LIKE ?1 ORDER BY CASE WHEN yard_code='00' THEN 0 ELSE 1 END,code LIMIT 1")
                .and_then(|mut statement| {
                    use rusqlite::OptionalExtension;
                    statement.query_row([&pattern], |row| row.get::<_, String>(0)).optional()
                })
                .map_err(|error| format!("加载 t_station 失败：{error}"))?
                .unwrap_or_else(|| station.get(..7).unwrap_or(station).into())
        } else {
            station.get(..7).unwrap_or(station).into()
        };
        let mut out = Self {
            zoom: 1.,
            text_size: 8.,
            label_threshold: 1500.,
            title: format!("{station_name} · {}", station.get(..7).unwrap_or(station)),
            ..Default::default()
        };
        for (kind, table) in [
            ("轨道", "track"),
            ("轨道电路", "track_circuit"),
            ("信号机", "signal"),
            ("道岔", "switch"),
            ("绝缘节", "insulation"),
            ("土挡", "bumper"),
        ] {
            let comm = columns(&db, &format!("t_{table}_comm"));
            let graph = columns(&db, &format!("t_{table}_graph"));
            let extras = [
                col(&comm, "c", "function_type"),
                col(&comm, "c", "posi_side"),
                col(&comm, "c", "install_type"),
                col(&comm, "c", "attach"),
                col(&comm, "c", "category"),
                col(&graph, "g", "angle"),
            ];
            let query=format!("SELECT c.code,COALESCE(c.name,''),g.geom,{} FROM t_{table}_graph g JOIN t_{table}_comm c ON c.code=g.code WHERE c.stcode LIKE ?1",extras.join(","));
            let comm_exists = table_exists(&db, &format!("t_{table}_comm"))?;
            let graph_exists = table_exists(&db, &format!("t_{table}_graph"))?;
            if !comm_exists && !graph_exists {
                continue;
            }
            {
                let mut stmt = db.prepare(&query).map_err(|error| {
                    format!("加载{kind}图元失败（t_{table}_comm / t_{table}_graph）：{error}")
                })?;
                let rows = stmt
                    .query_map([&pattern], |r| {
                        Ok(Feature {
                            kind: kind.into(),
                            code: r.get(0)?,
                            name: r.get(1)?,
                            parts: parse_wkb(&r.get::<_, Vec<u8>>(2)?),
                            function_type: r.get(3)?,
                            posi_side: r.get(4)?,
                            install_type: r.get(5)?,
                            attach: r.get(6)?,
                            category: r.get(7)?,
                            angle: r.get(8)?,
                            ..Default::default()
                        })
                    })
                    .map_err(|e| e.to_string())?;
                for row in rows {
                    let f = row.map_err(|e| e.to_string())?;
                    if !f.parts.is_empty() {
                        out.features.push(f)
                    }
                }
            }
        }
        if table_exists(&db, "t_switch_loc")? {
            let loc_columns = columns(&db, "t_switch_loc");
            let identity = if loc_columns.contains("id") {
                "CAST(id AS TEXT)"
            } else {
                "CAST(rowid AS TEXT)"
            };
            let mut stmt = db.prepare(&format!(
                "SELECT {identity},s_code,CAST(location AS TEXT),geom FROM t_switch_loc WHERE stcode LIKE ?1"
            )).map_err(|error| format!("加载道岔股道失败：{error}"))?;
            let rows = stmt
                .query_map([&pattern], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, Vec<u8>>(3)?,
                    ))
                })
                .map_err(|error| format!("读取道岔股道失败：{error}"))?;
            for row in rows {
                let (code, source_code, location, geom) = row.map_err(|error| error.to_string())?;
                let name = out
                    .features
                    .iter()
                    .find(|feature| feature.kind == "道岔" && feature.code == source_code)
                    .map(|feature| feature.name.clone())
                    .unwrap_or_default();
                let parts = parse_wkb(&geom);
                if !parts.is_empty() {
                    out.features.push(Feature {
                        kind: "道岔股道".into(),
                        code,
                        source_code,
                        name,
                        location,
                        parts,
                        ..Default::default()
                    });
                }
            }
        }
        if table_exists(&db, "t_label_graph")? {
            let label_columns = columns(&db, "t_label_graph");
            let linked_code = if label_columns.contains("lblcode") {
                "COALESCE(NULLIF(CAST(lblcode AS TEXT),''),CAST(code AS TEXT),'')"
            } else {
                "COALESCE(CAST(code AS TEXT),'')"
            };
            let angle = col(&label_columns, "g", "angle");
            let mut stmt = db.prepare(&format!(
                "SELECT {linked_code},COALESCE(name,''),COALESCE(category,0),{angle},geom FROM t_label_graph g WHERE stcode LIKE ?1 AND category != 2"
            )).map_err(|error| format!("加载站场标签失败：{error}"))?;
            let rows = stmt
                .query_map([&pattern], |row| {
                    Ok(Feature {
                        kind: "标签".into(),
                        code: row.get(0)?,
                        name: row.get(1)?,
                        category: row.get(2)?,
                        angle: row.get(3)?,
                        parts: parse_wkb(&row.get::<_, Vec<u8>>(4)?),
                        ..Default::default()
                    })
                })
                .map_err(|error| format!("读取站场标签失败：{error}"))?;
            for row in rows {
                let feature = row.map_err(|error| error.to_string())?;
                if !feature.parts.is_empty() {
                    out.features.push(feature);
                }
            }
        }
        if let Ok(mut stmt)=db.prepare("SELECT code,COALESCE(switches,''),COALESCE(positions,'') FROM t_track_circuit_comm WHERE stcode LIKE ?1"){
            if let Ok(rows)=stmt.query_map([&pattern],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?))){for(code,switches,positions)in rows.flatten(){let sw:Vec<_>=switches.split(',').filter(|v|!v.trim().is_empty()).collect();let pos:Vec<_>=positions.split(',').filter(|v|!v.trim().is_empty()).collect();if pos.len()==sw.len()*2{let req=sw.iter().enumerate().filter_map(|(i,c)|{let pair=[pos[i*2].trim(),pos[i*2+1].trim()];let state=if pair.contains(&"1")&&pair.contains(&"2"){2}else if pair.contains(&"1")&&pair.contains(&"3"){3}else{return None};Some((c.trim().into(),state))}).collect();out.track_requirements.insert(code,req);}}}
        }
        let surveyed = if table_exists(&db, "t_track_geom")? {
            Some(
                db.prepare("SELECT code FROM t_track_geom")
                    .and_then(|mut statement| {
                        statement
                            .query_map([], |row| row.get::<_, String>(0))?
                            .collect::<Result<HashSet<_>, _>>()
                    })
                    .map_err(|error| format!("加载实测轨道索引失败：{error}"))?,
            )
        } else {
            None
        };
        for feature in &mut out.features {
            if feature.kind == "轨道" {
                feature.surveying = surveyed
                    .as_ref()
                    .is_none_or(|codes| codes.contains(&feature.code));
            }
        }
        out.bounds = [
            f64::INFINITY,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::NEG_INFINITY,
        ];
        for f in &out.features {
            extend_bounds(&mut out.bounds, &f.parts)
        }
        if out.features.is_empty() {
            return Err("地图没有可显示的站场图元，请检查站码".into());
        }
        out.prepare_geometry();
        Ok(out)
    }
    fn prepare_geometry(&mut self) {
        self.frame_key = None;
        self.display_names.clear();
        self.switches.clear();
        self.draw_order = (0..self.features.len()).collect();
        self.draw_order
            .sort_by_key(|&index| feature_layer(&self.features[index]));
        for feature in self.features.iter().filter(|f| f.kind != "标签") {
            for identity in [&feature.code, &feature.name] {
                self.display_names
                    .entry(identity.clone())
                    .or_insert_with(|| feature.name.clone());
            }
            for end in (1..=feature.code.len()).filter(|&end| feature.code.is_char_boundary(end)) {
                self.display_names
                    .entry(format!("{}|{}", &feature.code[..end], feature.name))
                    .or_insert_with(|| feature.name.clone());
            }
        }
        for (index, feature) in self.features.iter().enumerate() {
            if feature.kind == "道岔" {
                self.switches.entry(feature.code.clone()).or_insert(index);
            }
        }
        self.geometry = self
            .features
            .iter()
            .map(|feature| {
                let mut bounds = [
                    f64::INFINITY,
                    f64::INFINITY,
                    f64::NEG_INFINITY,
                    f64::NEG_INFINITY,
                ];
                extend_bounds(&mut bounds, &feature.parts);
                let switch_legs: Vec<_> = if feature.kind == "道岔" {
                    self.features
                        .iter()
                        .enumerate()
                        .filter(|(_, leg)| {
                            leg.kind == "道岔股道" && leg.source_code == feature.code
                        })
                        .map(|(index, _)| index)
                        .collect()
                } else {
                    Vec::new()
                };
                // Include native legs: the switch anchor itself can be outside the viewport.
                for &index in &switch_legs {
                    extend_bounds(&mut bounds, &self.features[index].parts);
                }
                let switch_vectors = if feature.kind == "道岔" && switch_legs.is_empty() {
                    switch_vectors(feature, &self.features)
                } else {
                    Vec::new()
                };
                FeatureGeometry {
                    bounds,
                    switch_legs,
                    switch_vectors,
                }
            })
            .collect();
    }
    fn prepare_frame(&mut self, frame: Option<&Value>, frame_index: usize) {
        let key = frame.map(|_| frame_index);
        if self.frame_key == Some(key) {
            return;
        }
        // A drag only changes the view transform. Resolve raw device identities,
        // turnout requirements and track occupancy once per selected snapshot.
        self.frame_states = self
            .features
            .iter()
            .map(|feature| {
                if feature.kind == "轨道电路" {
                    FeatureState {
                        value: self.displayed_track_state(feature, frame),
                        active: self.track_active(feature, frame),
                    }
                } else {
                    FeatureState {
                        value: if matches!(feature.kind.as_str(), "道岔" | "信号机") {
                            device_state(frame, feature)
                        } else {
                            None
                        },
                        active: true,
                    }
                }
            })
            .collect();
        self.frame_key = Some(key);
    }
    fn switch_feature(&self, code: &str) -> Option<&Feature> {
        if let Some(&index) = self.switches.get(code) {
            self.features.get(index)
        } else {
            // Also support maps assembled directly by tests.
            self.features
                .iter()
                .find(|f| f.kind == "道岔" && f.code == code)
        }
    }
    fn track_active(&self, f: &Feature, frame: Option<&Value>) -> bool {
        self.track_requirements.get(&f.code).is_none_or(|req| {
            req.iter().all(|(code, want)| {
                self.switch_feature(code)
                    .and_then(|s| device_state(frame, s))
                    .is_none_or(|v| v == *want)
            })
        })
    }
    pub fn show(&mut self, ui: &mut egui::Ui, frame: Option<&Value>, frame_index: usize) {
        if self.geometry.len() != self.features.len() {
            self.prepare_geometry();
        }
        self.prepare_frame(frame, frame_index);
        let (rect, response) =
            ui.allocate_exact_size(ui.available_size(), egui::Sense::click_and_drag());
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 0., Color32::BLACK);
        if self.features.is_empty() {
            painter.text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                "选择站场地图和日志后显示全站回放",
                egui::FontId::proportional(14.),
                Color32::GRAY,
            );
            return;
        }
        if response.double_clicked() {
            self.reset()
        }
        if response.dragged() {
            self.pan += ui.input(|i| i.pointer.delta());
        }
        let bounds = fitted_bounds(
            self.route_fit.unwrap_or(self.bounds),
            self.route_fit.is_some(),
            self.bounds,
        );
        let w = (bounds[2] - bounds[0]).max(0.0001);
        let h = (bounds[3] - bounds[1]).max(0.0001);
        let fit = ((rect.width() - 32.) as f64 / w).min((rect.height() - 32.) as f64 / h) as f32;
        if response.hovered() {
            let delta = ui.input(|i| i.smooth_scroll_delta.y).clamp(-360., 360.);
            let old = self.zoom.max(0.01);
            self.zoom = (old * (delta * 0.00138).exp()).clamp(0.2, 100.);
            if let Some(mouse) = response.hover_pos() {
                self.pan = (self.pan + (rect.center() - mouse)) * (self.zoom / old)
                    + (mouse - rect.center());
            }
        }
        let scale = fit * self.zoom.max(0.01);
        let center = self
            .focus
            .unwrap_or([(bounds[0] + bounds[2]) / 2., (bounds[1] + bounds[3]) / 2.]);
        let screen = |p: [f64; 2]| {
            rect.center()
                + self.pan
                + egui::vec2(
                    (p[0] - center[0]) as f32 * scale,
                    (p[1] - center[1]) as f32 * scale,
                )
        };
        // Symbols are painted in screen points. Reduce them with the canvas,
        // otherwise a fitted small station view keeps oversized lamps/bands.
        let small_viewport =
            ui.ctx().screen_rect().height() < 850. || ui.ctx().screen_rect().width() < 1280.;
        let symbol_scale = if small_viewport {
            (rect.height() / 700.)
                .min(rect.width() / 1200.)
                .clamp(0.45, 1.)
        } else {
            1.
        };
        let mut nearest = None;
        let mut distance = 12.;
        for &index in &self.draw_order {
            let f = &self.features[index];
            let geometry = self.geometry.get(index);
            if let Some(geometry) = geometry {
                // Symbols and labels use screen points, so retain a conservative margin.
                let margin = 100. + f.name.chars().count() as f32 * self.text_size.max(8.) * 2.;
                let feature_rect = egui::Rect::from_two_pos(
                    screen([geometry.bounds[0], geometry.bounds[1]]),
                    screen([geometry.bounds[2], geometry.bounds[3]]),
                );
                if !rect.expand(margin).intersects(feature_rect) {
                    continue;
                }
            }
            let state = self.frame_states[index].value;
            let parts: Vec<Vec<Pos2>> = f
                .parts
                .iter()
                .map(|part| part.iter().map(|p| screen(*p)).collect())
                .collect();
            if f.kind == "轨道" {
                if f.surveying {
                    draw_parts(&painter, &parts, TRACK, 2.);
                } else {
                    for part in &parts {
                        if part.len() > 1 {
                            painter.add(egui::Shape::dashed_line(
                                part,
                                Stroke::new(2.0_f32, Color32::from_rgb(204, 204, 204)),
                                4.,
                                4.,
                            ));
                        }
                    }
                }
            } else if f.kind == "轨道电路" {
                // The Qt scene shows configured circuit baselines before replay,
                // then hides them and uses only state overlays during playback.
                if frame.is_none()
                    && (self.configured_tracks.contains(&f.code)
                        || self.configured_tracks.contains(&f.name))
                {
                    draw_parts(&painter, &parts, TRACK, 2.);
                }
                if self.frame_states[index].active {
                    let route = self.route.contains(&f.code);
                    let (color, width) = track_style(state, route, self.route_yd);
                    if let Some(color) = color {
                        draw_parts(&painter, &parts, color, (width * symbol_scale).max(1.));
                    }
                }
            } else if f.kind == "道岔股道" {
                draw_parts(&painter, &parts, Color32::BLACK, 5.);
            } else if f.kind == "绝缘节" {
                if f.category != 2 {
                    for p in parts.iter().filter_map(|p| p.first()) {
                        painter.circle_stroke(
                            *p,
                            1.05,
                            Stroke::new(1.2_f32, Color32::from_rgb(255, 187, 0)),
                        );
                    }
                }
            } else if f.kind == "道岔" {
                let native = geometry
                    .map(|g| g.switch_legs.as_slice())
                    .unwrap_or_default();
                let display = state.unwrap_or(-1);
                let color = switch_color(display);
                if !native.is_empty() {
                    for &leg_index in native {
                        let leg = &self.features[leg_index];
                        if switch_leg_visible(&leg.location, display) {
                            let p: Vec<_> = leg
                                .parts
                                .iter()
                                .map(|part| part.iter().map(|p| screen(*p)).collect())
                                .collect();
                            draw_parts(&painter, &p, color, 4.);
                        }
                    }
                } else if let Some(p) = parts.first().and_then(|p| p.first()) {
                    let vectors = geometry
                        .map(|g| g.switch_vectors.as_slice())
                        .unwrap_or_default();
                    let length = 7. * (self.zoom_percent() / 1200.).clamp(0.3, 1.);
                    let points = switch_points(vectors, display, length);
                    painter.add(egui::Shape::line(
                        points.into_iter().map(|v| *p + v).collect(),
                        Stroke::new(
                            (2.8 * (self.zoom_percent() / 1200.).clamp(0.3, 1.)).max(0.9),
                            color,
                        ),
                    ));
                }
            } else if f.kind == "信号机" {
                if let Some(p) = parts.first().and_then(|p| p.first()) {
                    draw_signal(
                        &painter,
                        *p,
                        f,
                        state,
                        self.zoom_percent(),
                        symbol_scale,
                        ui.input(|i| i.time) % 1. < 0.5,
                    );
                    if matches!(state, Some(7..=11)) {
                        ui.ctx()
                            .request_repaint_after(std::time::Duration::from_millis(100));
                    }
                }
            } else if f.kind == "土挡" {
                if let Some(p) = parts.first().and_then(|p| p.first()) {
                    for (a, b) in [
                        ([0., -18.], [13., -18.]),
                        ([2., -18.], [2., 16.]),
                        ([0., 16.], [13., 16.]),
                    ] {
                        let rot = |v: [f32; 2]| {
                            let r = f.angle.to_radians() as f32;
                            *p + egui::vec2(
                                v[0] * r.cos() - v[1] * r.sin(),
                                v[0] * r.sin() + v[1] * r.cos(),
                            ) * 0.5
                        };
                        painter.line_segment([rot(a), rot(b)], Stroke::new(2.0_f32, BASE));
                    }
                }
            } else if !f.name.is_empty()
                && (matches!(f.category, 50 | 96)
                    || self.zoom_percent() >= self.label_threshold.max(1.))
            {
                if let Some(p) = parts.first().and_then(|p| p.first()) {
                    let size = self.text_size.max(8.)
                        + match f.category {
                            50 => 3.,
                            96 => 1.,
                            _ => 0.,
                        };
                    painter.text(
                        *p + egui::vec2(0., size * 0.5),
                        if f.category == 3 {
                            egui::Align2::LEFT_TOP
                        } else {
                            egui::Align2::CENTER_BOTTOM
                        },
                        &f.name,
                        egui::FontId::proportional(size * 4. / 3.),
                        if f.category == 2 {
                            Color32::WHITE
                        } else {
                            Color32::YELLOW
                        },
                    );
                }
            }
            if f.kind == "道岔" && self.zoom_percent() >= self.label_threshold.max(1.) {
                if let Some(p) = parts.first().and_then(|p| p.first()) {
                    painter.text(
                        *p + egui::vec2(0., 4.),
                        egui::Align2::CENTER_TOP,
                        &f.name,
                        egui::FontId::proportional(self.text_size.max(8.) * 4. / 3.),
                        switch_color(state.unwrap_or(-1)),
                    );
                }
            }
            if let Some(mouse) = response
                .interact_pointer_pos()
                .filter(|_| response.clicked())
            {
                for part in &parts {
                    for p in part {
                        let d = mouse.distance(*p);
                        if d < distance {
                            distance = d;
                            nearest = Some(index)
                        }
                    }
                    for pair in part.windows(2) {
                        let d = point_segment_distance(mouse, pair[0], pair[1]);
                        if d < distance {
                            distance = d;
                            nearest = Some(index)
                        }
                    }
                }
            }
            if self.selected == Some(index) {
                for part in &parts {
                    if part.len() > 1 {
                        painter.add(egui::Shape::line(
                            part.clone(),
                            Stroke::new(2.0_f32, Color32::from_rgb(255, 146, 43)),
                        ));
                    } else if let Some(p) = part.first() {
                        painter.circle_stroke(
                            *p,
                            10.,
                            Stroke::new(2.0_f32, Color32::from_rgb(255, 146, 43)),
                        );
                    }
                }
            }
        }
        if response.clicked() {
            self.selected = nearest;
        }
    }
}
fn feature_layer(feature: &Feature) -> u8 {
    match feature.kind.as_str() {
        "轨道" => 0,
        "轨道电路" => 1,
        "道岔股道" => 2,
        "绝缘节" => 3,
        "道岔" => 4,
        "信号机" | "土挡" => 5,
        _ => 6,
    }
}
fn extend_bounds(b: &mut [f64; 4], parts: &[Vec<[f64; 2]>]) {
    for p in parts.iter().flatten() {
        b[0] = b[0].min(p[0]);
        b[1] = b[1].min(p[1]);
        b[2] = b[2].max(p[0]);
        b[3] = b[3].max(p[1]);
    }
}
fn draw_parts(p: &egui::Painter, parts: &[Vec<Pos2>], color: Color32, width: f32) {
    for part in parts {
        if part.len() > 1 {
            p.add(egui::Shape::line(part.clone(), Stroke::new(width, color)));
        }
    }
}
fn point_segment_distance(p: Pos2, a: Pos2, b: Pos2) -> f32 {
    let v = b - a;
    let t = ((p - a).dot(v) / v.length_sq().max(0.0001)).clamp(0., 1.);
    p.distance(a + v * t)
}
fn switch_leg_visible(location: &str, state: i64) -> bool {
    location == "1" || location == if state == 2 || state == -1 { "2" } else { "3" }
}
fn switch_color(state: i64) -> Color32 {
    match state {
        2 => Color32::from_rgb(153, 255, 51),
        3 => Color32::from_rgb(255, 165, 0),
        4 => Color32::BLACK,
        _ => Color32::GRAY,
    }
}
fn track_style(state: Option<i64>, route: bool, yd: bool) -> (Option<Color32>, f32) {
    match state {
        Some(1) => (
            Some(if route {
                Color32::from_rgb(224, 49, 49)
            } else {
                Color32::RED
            }),
            if route { 6.2 } else { 4. },
        ),
        Some(2) if route => (
            Some(if yd {
                Color32::from_rgb(155, 107, 223)
            } else {
                Color32::from_rgb(32, 199, 96)
            }),
            5.4,
        ),
        Some(2) => (Some(Color32::WHITE), 4.),
        Some(4) => (Some(Color32::GRAY), 4.),
        _ if route => (Some(Color32::from_rgb(98, 102, 107)), 4.6),
        _ => (None, 2.),
    }
}
fn device_state(frame: Option<&Value>, f: &Feature) -> Option<i64> {
    device_field(frame, f, "code")
}
fn device_field(frame: Option<&Value>, f: &Feature, field: &str) -> Option<i64> {
    let states = frame?.get("states")?.as_object()?;
    let kind = match f.kind.as_str() {
        "信号机" => "signal",
        "标签" if f.category == 3 => "signal",
        "道岔" | "道岔股道" => "switch",
        _ => "track",
    };
    let code = if f.kind == "道岔股道" {
        &f.source_code
    } else {
        &f.code
    };
    let value = |state: &Value| state.get(field).and_then(Value::as_i64);
    // Raw snapshots may identify devices by complete code, yard-qualified name,
    // or an unqualified name. Preserve the most specific identity first.
    if let Some(value) = states.get(&format!("{kind}:{code}")).and_then(value) {
        return Some(value);
    }
    // The old ordered scan preferred the longest yard, then the last
    // identity lexically. Keep that precedence with direct map lookups.
    let names = if f.name.as_str() > code.as_str() {
        [f.name.as_str(), code.as_str()]
    } else {
        [code.as_str(), f.name.as_str()]
    };
    for end in (1..=code.len())
        .rev()
        .filter(|&end| code.is_char_boundary(end))
    {
        for name in names {
            if let Some(value) = states
                .get(&format!("{kind}:{}|{name}", &code[..end]))
                .and_then(value)
            {
                return Some(value);
            }
        }
    }
    states.get(&format!("{kind}:{}", f.name)).and_then(value)
}
fn state_label(kind: &str, state: Option<i64>) -> &'static str {
    match (kind, state) {
        ("道岔" | "道岔股道", Some(2)) => "定位",
        ("道岔" | "道岔股道", Some(3)) => "反位",
        ("道岔" | "道岔股道", Some(4)) => "转换中/四开",
        ("轨道电路", Some(0)) => "空闲",
        ("轨道电路", Some(1)) => "占用",
        ("轨道电路", Some(2)) => "锁闭且空闲",
        ("信号机", Some(1)) => "红灯",
        ("信号机", Some(2)) => "绿灯",
        ("信号机", Some(3)) => "白灯",
        ("信号机", Some(4)) => "蓝灯/关闭",
        _ => "未知/数据不完整",
    }
}
fn signal_point(f: &Feature, x: f32, y: f32) -> Vec2 {
    let x = if f.posi_side == 2 { 66. - x } else { x };
    let x = x - if f.posi_side == 1 { 0. } else { 66. };
    let y = y - 64.;
    let angle = (f.angle + if f.posi_side == 2 { 270. } else { 90. }).to_radians() as f32;
    egui::vec2(
        x * angle.cos() - y * angle.sin(),
        x * angle.sin() + y * angle.cos(),
    )
}
fn draw_signal(
    p: &egui::Painter,
    anchor: Pos2,
    f: &Feature,
    state: Option<i64>,
    zoom: f32,
    symbol_scale: f32,
    blink: bool,
) {
    let scale = (0.25 * (zoom / 100.).sqrt()).min(0.42) * symbol_scale;
    let point = |x, y| anchor + signal_point(f, x, y) * scale;
    let mast = Stroke::new(4. * scale, BASE);
    p.line_segment([point(4., 0.), point(4., 40.)], mast);
    p.line_segment(
        [point(4., 40.), point(4., 64.)],
        Stroke::new(8. * scale, BASE),
    );
    if f.install_type == 1 {
        p.line_segment([point(6., 20.), point(26., 20.)], mast);
    }
    let center = point(if f.install_type == 1 { 46. } else { 26. }, 20.);
    let radius = 18. * scale;
    let state = if state == Some(4) && (f.function_type != 5 || f.attach == 1) {
        Some(1)
    } else {
        state
    };
    let colors = lamp_colors(state, blink, f.function_type == 5 && f.attach != 1);
    if state.is_none() || state == Some(0) {
        p.circle_stroke(center, radius, Stroke::new(scale * 4., Color32::GRAY));
    } else if colors.len() == 1 {
        p.circle_filled(center, radius, colors[0]);
        p.circle_stroke(center, radius, Stroke::new(scale * 4., colors[0]));
    } else {
        let mut top = vec![center];
        let mut bottom = vec![center];
        for i in 0..=18 {
            let angle = std::f32::consts::PI * i as f32 / 18.;
            top.push(center + egui::vec2(angle.cos(), -angle.sin()) * radius);
            bottom.push(center + egui::vec2(angle.cos(), angle.sin()) * radius);
        }
        p.add(egui::Shape::convex_polygon(top, colors[0], Stroke::NONE));
        p.add(egui::Shape::convex_polygon(bottom, colors[1], Stroke::NONE));
        p.line_segment(
            [
                center - egui::vec2(radius, 0.),
                center + egui::vec2(radius, 0.),
            ],
            Stroke::new(1.0_f32, Color32::from_rgb(32, 32, 32)),
        );
    }
}
fn switch_vectors(f: &Feature, features: &[Feature]) -> Vec<Vec2> {
    let Some(origin) = f.parts.first().and_then(|p| p.first()) else {
        return vec![];
    };
    let mut out: Vec<Vec2> = vec![];
    for track in features.iter().filter(|f| f.kind == "轨道") {
        for part in &track.parts {
            if part.len() < 2 {
                continue;
            }
            for (a, b) in [
                (part[0], part[1]),
                (part[part.len() - 1], part[part.len() - 2]),
            ] {
                if (a[0] - origin[0]).abs() < 0.01 && (a[1] - origin[1]).abs() < 0.01 {
                    let v = egui::vec2((b[0] - a[0]) as f32, (b[1] - a[1]) as f32).normalized();
                    if v.is_finite() && !out.iter().any(|old| old.dot(v) > 0.999) {
                        out.push(v)
                    }
                }
            }
        }
    }
    out
}
fn switch_points(v: &[Vec2], state: i64, length: f32) -> Vec<Vec2> {
    if v.is_empty() {
        return vec![egui::vec2(-length, 0.), Vec2::ZERO, egui::vec2(length, 0.)];
    }
    if v.len() == 1 {
        return vec![Vec2::ZERO, v[0] * length];
    }
    if v.len() == 2 {
        return vec![v[0] * length, Vec2::ZERO, v[1] * length];
    }
    let mut pair = (0, 1);
    for i in 0..v.len() {
        for j in i + 1..v.len() {
            if v[i].dot(v[j]) < v[pair.0].dot(v[pair.1]) {
                pair = (i, j)
            }
        }
    }
    let branch = (0..v.len())
        .filter(|i| *i != pair.0 && *i != pair.1)
        .max_by(|a, b| {
            v[*a]
                .dot(v[pair.0])
                .abs()
                .min(v[*a].dot(v[pair.1]).abs())
                .total_cmp(&v[*b].dot(v[pair.0]).abs().min(v[*b].dot(v[pair.1]).abs()))
        })
        .unwrap();
    let common = if v[pair.0].dot(v[branch]) < v[pair.1].dot(v[branch]) {
        pair.0
    } else {
        pair.1
    };
    let normal = if common == pair.0 { pair.1 } else { pair.0 };
    vec![
        v[common] * length,
        Vec2::ZERO,
        v[if state == 3 { branch } else { normal }] * length,
    ]
}
fn lamp_colors(state: Option<i64>, blink: bool, shunting: bool) -> Vec<Color32> {
    let off = Color32::from_rgb(65, 70, 78);
    let yellow = Color32::YELLOW;
    match state {
        Some(1) => vec![Color32::RED],
        Some(2) => vec![Color32::from_rgb(153, 255, 51)],
        Some(3) => vec![Color32::WHITE],
        Some(4) => vec![Color32::BLUE],
        Some(5) => vec![yellow],
        Some(6) => vec![yellow, yellow],
        Some(7) => vec![if blink { yellow } else { off }, yellow],
        Some(8) => vec![if blink {
            if shunting {
                Color32::BLUE
            } else {
                Color32::RED
            }
        } else {
            off
        }],
        Some(9) => vec![if blink { Color32::WHITE } else { off }],
        Some(10) => vec![if blink { Color32::GREEN } else { off }],
        Some(11) => vec![if blink { yellow } else { off }],
        Some(12) => vec![Color32::GREEN, yellow],
        Some(13) => vec![Color32::RED, Color32::WHITE],
        Some(14) => vec![off],
        _ => vec![Color32::GRAY],
    }
}

fn parse_wkb(data: &[u8]) -> Vec<Vec<[f64; 2]>> {
    fn read(data: &[u8], offset: &mut usize) -> Option<Vec<Vec<[f64; 2]>>> {
        let le = *data.get(*offset)? == 1;
        *offset += 1;
        fn u32_at(d: &[u8], o: &mut usize, le: bool) -> Option<u32> {
            let b = d.get(*o..*o + 4)?.try_into().ok()?;
            *o += 4;
            Some(if le {
                u32::from_le_bytes(b)
            } else {
                u32::from_be_bytes(b)
            })
        }
        let kind = u32_at(data, offset, le)?;
        if kind & 0x20000000 != 0 {
            *offset += 4;
        }
        let dims = if kind & 0x80000000 != 0 { 3 } else { 2 };
        let point = |offset: &mut usize| -> Option<[f64; 2]> {
            let mut values = [0.; 2];
            // The optional Z dimension must still advance the WKB cursor.
            #[allow(clippy::needless_range_loop)]
            for i in 0..dims {
                let b = data.get(*offset..*offset + 8)?.try_into().ok()?;
                *offset += 8;
                if i < 2 {
                    values[i] = if le {
                        f64::from_le_bytes(b)
                    } else {
                        f64::from_be_bytes(b)
                    };
                }
            }
            values[1] = -values[1];
            Some(values)
        };
        match kind & 255 {
            1 => Some(vec![vec![point(offset)?]]),
            2 => {
                let count = u32_at(data, offset, le)? as usize;
                if count > data.len() / 16 {
                    return None;
                }
                let mut p = vec![];
                for _ in 0..count {
                    p.push(point(offset)?);
                }
                Some(vec![p])
            }
            5 => {
                let count = u32_at(data, offset, le)? as usize;
                if count > data.len() / 5 {
                    return None;
                }
                let mut parts = vec![];
                for _ in 0..count {
                    parts.extend(read(data, offset)?);
                }
                Some(parts)
            }
            _ => None,
        }
    }
    read(data, &mut 0).unwrap_or_default()
}

/// Device classes come from the map, never from a Digit suffix guess.
pub fn device_metadata(path: &Path, station: &str) -> Result<Vec<Value>, String> {
    let db =
        rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(|e| e.to_string())?;
    let mut out = vec![];
    for (table, kind) in [
        ("signal", "signal"),
        ("switch", "switch"),
        ("track_circuit", "track"),
    ] {
        let query = format!("PRAGMA table_info(t_{table}_comm)");
        let columns = db
            .prepare(&query)
            .map_err(|e| e.to_string())?
            .query_map([], |r| r.get::<_, String>(1))
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;
        let function = if columns.iter().any(|c| c == "function_type") {
            "COALESCE(function_type,0)"
        } else {
            "0"
        };
        let attach = if columns.iter().any(|c| c == "attach") {
            "COALESCE(attach,0)"
        } else {
            "0"
        };
        let query = format!(
            "SELECT COALESCE(name,''),{function},{attach} FROM t_{table}_comm WHERE stcode LIKE ?1"
        );
        let mut stmt = db.prepare(&query).map_err(|e| e.to_string())?;
        let rows=stmt.query_map([format!("{station}%")],|r|Ok(serde_json::json!({"name":r.get::<_,String>(0)?,"kind":kind,"functionType":r.get::<_,i64>(1)?,"attach":r.get::<_,i64>(2)?}))).map_err(|e|e.to_string())?;
        for row in rows {
            out.push(row.map_err(|e| e.to_string())?);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cached_frame_retains_turnout_occupancy_and_refreshes_on_seek() {
        let mut map = StationMap {
            features: vec![
                Feature {
                    kind: "信号机".into(),
                    code: "123456701S".into(),
                    name: "S".into(),
                    ..Default::default()
                },
                Feature {
                    kind: "道岔".into(),
                    code: "123456701W".into(),
                    name: "W".into(),
                    ..Default::default()
                },
                Feature {
                    kind: "轨道电路".into(),
                    code: "123456701T".into(),
                    name: "T".into(),
                    ..Default::default()
                },
            ],
            track_requirements: HashMap::from([(
                "123456701T".into(),
                vec![("123456701W".into(), 2)],
            )]),
            ..Default::default()
        };
        map.prepare_geometry();
        let frames = [
            json!({"states": {"signal:S": {"code": 1}, "switch:W": {"code": 2, "occupy": 2}}}),
            json!({"states": {"signal:S": {"code": 7}, "switch:W": {"code": 3, "occupy": 1}}}),
            json!({"noWhiteBandStations": ["123456701"], "states": {"track:T": {"code": 2}, "switch:W": {"code": 2}}}),
        ];
        for index in [0, 1, 2, 0] {
            map.prepare_frame(Some(&frames[index]), index);
            assert_eq!(
                map.frame_states[0].value,
                device_state(Some(&frames[index]), &map.features[0])
            );
            assert_eq!(
                map.frame_states[2].value,
                map.displayed_track_state(&map.features[2], Some(&frames[index]))
            );
            assert_eq!(map.frame_states[2].active, index != 1);
            let allocation = map.frame_states.as_ptr();
            map.pan += egui::vec2(15., 10.);
            map.prepare_frame(Some(&frames[index]), index);
            assert_eq!(map.frame_states.as_ptr(), allocation);
        }
        map.prepare_frame(None, 0);
        assert_eq!(map.frame_states[0].value, None);
        assert_eq!(map.frame_states[2].value, None);
    }

    #[test]
    fn indexed_names_preserve_first_feature_and_yard_scope() {
        let mut map = StationMap {
            features: vec![
                Feature {
                    kind: "标签".into(),
                    code: "123456701S".into(),
                    name: "label".into(),
                    ..Default::default()
                },
                Feature {
                    kind: "信号机".into(),
                    code: "123456701S".into(),
                    name: "S".into(),
                    ..Default::default()
                },
                Feature {
                    kind: "信号机".into(),
                    code: "123456702S".into(),
                    name: "S".into(),
                    ..Default::default()
                },
                Feature {
                    kind: "轨道电路".into(),
                    code: "123456701T".into(),
                    name: String::new(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let identities = [
            "123456701S",
            "S",
            "123456701|S",
            "123456702|S",
            "1234567|S",
            "unknown|X",
            "123456701T",
            "123456701|",
        ];
        let expected: Vec<_> = identities.iter().map(|id| map.display_name(id)).collect();
        map.prepare_geometry();
        assert_eq!(
            identities
                .iter()
                .map(|id| map.display_name(id))
                .collect::<Vec<_>>(),
            expected
        );
        assert_eq!(map.draw_order, vec![3, 1, 2, 0]);
    }

    #[test]
    #[ignore = "offline drag benchmark; set SIGNAL_DRAG_MAP and SIGNAL_DRAG_FRAME"]
    fn benchmark_map_drag() {
        use std::time::Instant;
        let path = std::env::var("SIGNAL_DRAG_MAP").expect("SIGNAL_DRAG_MAP");
        let station = std::env::var("SIGNAL_DRAG_STATION").unwrap_or_else(|_| "1146036".into());
        let frame: Value = serde_json::from_slice(
            &std::fs::read(std::env::var("SIGNAL_DRAG_FRAME").expect("SIGNAL_DRAG_FRAME")).unwrap(),
        )
        .unwrap();
        let mut map = StationMap::load(Path::new(&path), &station).unwrap();
        let ctx = egui::Context::default();
        let mut timings = Vec::new();
        let mut paints = Vec::new();
        let mut vertices = 0;
        for zoom in [1., 16.] {
            map.zoom = zoom;
            timings.clear();
            paints.clear();
            for i in 0..130 {
                // Same data and scale, changing only the viewport translation.
                map.pan = egui::vec2((i % 30) as f32 * 2., (i % 17) as f32);
                let started = Instant::now();
                let output = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            Pos2::ZERO,
                            egui::vec2(1280., 900.),
                        )),
                        time: Some(i as f64 / 120.),
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            map.show(ui, Some(&frame), 0);
                        });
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
            println!("features={} zoom={} paint_mean_ms={:.3} total_mean_ms={:.3} p95_ms={:.3} vertices={}",
                map.features.len(), zoom, paints.iter().sum::<f64>() / paints.len() as f64,
                timings.iter().sum::<f64>() / timings.len() as f64,
                timings[timings.len() * 95 / 100], vertices);
        }
    }

    #[test]
    fn repeated_signal_names_and_occupancy_bind_to_their_own_yard() {
        let first = Feature {
            kind: "信号机".into(),
            code: "123456701001".into(),
            name: "SL10".into(),
            ..Default::default()
        };
        let second = Feature {
            kind: "信号机".into(),
            code: "123456702001".into(),
            name: "SL10".into(),
            ..Default::default()
        };
        let frame = json!({"states":{"signal:123456701|SL10":{"code":1}, "signal:123456702|SL10":{"code":3}}});
        assert_eq!(device_state(Some(&frame), &first), Some(1));
        assert_eq!(device_state(Some(&frame), &second), Some(3));
        let fullcode = json!({"states":{"signal:123456701|123456701001":{"code":2}}});
        assert_eq!(device_state(Some(&fullcode), &first), Some(2));
    }
    #[test]
    fn depot_no_white_band_is_display_only() {
        let map = StationMap::default();
        let feature = Feature {
            kind: "轨道电路".into(),
            code: "123456701001".into(),
            name: "1DG".into(),
            ..Default::default()
        };
        let frame = json!({"noWhiteBandStations":["123456701"], "states":{"track:1DG":{"code":2}}});
        assert_eq!(map.displayed_track_state(&feature, Some(&frame)), Some(0));
        assert_eq!(frame["states"]["track:1DG"]["code"], 2);
    }
    #[test]
    fn native_switch_paths_keep_common_leg_and_select_position() {
        assert!(switch_leg_visible("1", 2));
        assert!(switch_leg_visible("1", 3));
        assert!(switch_leg_visible("2", 2));
        assert!(!switch_leg_visible("3", 2));
        assert!(switch_leg_visible("3", 3));
        assert!(!switch_leg_visible("2", 3));
        assert!(switch_leg_visible("2", -1));
        assert_eq!(switch_color(2), Color32::from_rgb(153, 255, 51));
        assert_eq!(switch_color(3), Color32::from_rgb(255, 165, 0));
        assert_eq!(switch_color(4), Color32::BLACK);
    }
    #[test]
    fn turnout_fallback_selects_diverging_leg_in_reverse() {
        let vectors = [
            egui::vec2(-1., 0.),
            egui::vec2(1., 0.),
            egui::vec2(0.8, 0.6),
        ];
        assert_eq!(
            switch_points(&vectors, 2, 7.),
            vec![egui::vec2(-7., 0.), Vec2::ZERO, egui::vec2(7., 0.)]
        );
        let reverse = switch_points(&vectors, 3, 7.);
        assert_eq!(reverse[0], egui::vec2(-7., 0.));
        assert_eq!(reverse[2], egui::vec2(5.6, 4.2000003));
    }
    #[test]
    fn signal_canvas_preserves_side_rotation_and_high_post_offset() {
        let f = Feature {
            posi_side: 1,
            angle: 0.,
            ..Default::default()
        };
        let p = signal_point(&f, 26., 20.);
        assert!((p.x - 44.).abs() < 0.001 && (p.y - 26.).abs() < 0.001);
        let high = signal_point(&f, 46., 20.);
        assert!((high.y - p.y - 20.).abs() < 0.001);
        let opposite = Feature {
            posi_side: 2,
            ..Default::default()
        };
        let p = signal_point(&opposite, 26., 20.);
        assert!((p.x + 44.).abs() < 0.001 && (p.y - 26.).abs() < 0.001);
    }
    #[test]
    fn occupation_overrides_route_color_and_clear_station_has_no_band() {
        assert_eq!(track_style(Some(1), false, false), (Some(Color32::RED), 4.));
        assert_eq!(
            track_style(Some(1), true, true),
            (Some(Color32::from_rgb(224, 49, 49)), 6.2)
        );
        assert_eq!(
            track_style(Some(2), true, true).0,
            Some(Color32::from_rgb(155, 107, 223))
        );
        assert_eq!(
            track_style(Some(2), true, false).0,
            Some(Color32::from_rgb(32, 199, 96))
        );
        assert_eq!(track_style(Some(0), false, false).0, None);
    }
    #[test]
    fn route_fit_covers_every_matching_graph_part() {
        let mut map = StationMap {
            features: vec![
                Feature {
                    kind: "轨道电路".into(),
                    code: "T1".into(),
                    parts: vec![vec![[1., 2.], [4., 5.]]],
                    ..Default::default()
                },
                Feature {
                    kind: "轨道电路".into(),
                    code: "T1".into(),
                    parts: vec![vec![[10., 8.], [14., 9.]]],
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        map.set_route(vec!["T1".into()], false);
        map.fit_route();
        assert_eq!(map.route_fit, Some([1., 2., 14., 9.]));
        map.clear_route();
        assert!(map.route.is_empty());
        assert!(map.route_fit.is_none());
    }
    #[test]
    fn reads_little_endian_point() {
        let mut d = vec![1, 1, 0, 0, 0];
        d.extend(3.0f64.to_le_bytes());
        d.extend(5.0f64.to_le_bytes());
        assert_eq!(parse_wkb(&d), vec![vec![[3., -5.]]]);
        assert!(parse_wkb(&d[..10]).is_empty());
    }
    #[test]
    fn canvas_scoped_lookup_preserves_longest_yard_and_lexical_ties() {
        let feature = Feature {
            kind: "信号机".into(),
            code: "123456701001".into(),
            name: "D1".into(),
            ..Default::default()
        };
        let frame = json!({"states": {
            "signal:1234567|D1":{"code":1},
            "signal:123456701|123456701001":{"code":2},
            "signal:123456701|D1":{"code":3}
        }});
        assert_eq!(device_state(Some(&frame), &feature), Some(3));
        let numeric_name = Feature {
            name: "001".into(),
            ..feature
        };
        let frame = json!({"states": {
            "signal:123456701|001":{"code":3},
            "signal:123456701|123456701001":{"code":2},
            "signal:1234567|001":{"code":1}
        }});
        assert_eq!(device_state(Some(&frame), &numeric_name), Some(2));
    }
    #[test]
    fn snapshot_identity_prefers_device_code_and_scopes_names_to_yard() {
        let signal = Feature {
            kind: "信号机".into(),
            code: "123456701001".into(),
            name: "D1".into(),
            ..Default::default()
        };
        let frame = json!({"states": {
            "signal:123456701001": {"code": 2},
            "signal:123456701|D1": {"code": 3},
            "signal:123456702|D1": {"code": 4},
            "signal:D1": {"code": 1}
        }});
        assert_eq!(device_state(Some(&frame), &signal), Some(2));
        let scoped = json!({"states": {"signal:123456701|D1": {"code": 3}, "signal:123456702|D1": {"code": 4}}});
        assert_eq!(device_state(Some(&scoped), &signal), Some(3));
        let other = Feature {
            code: "123456703001".into(),
            ..signal
        };
        assert_eq!(device_state(Some(&scoped), &other), None);
    }

    #[test]
    fn turnout_occupancy_fills_only_missing_section_state() {
        let map = StationMap {
            features: vec![Feature {
                kind: "道岔".into(),
                code: "123456701001".into(),
                name: "1".into(),
                ..Default::default()
            }],
            track_requirements: HashMap::from([("T1".into(), vec![("123456701001".into(), 2)])]),
            ..Default::default()
        };
        let track = Feature {
            kind: "轨道电路".into(),
            code: "T1".into(),
            name: "1DG".into(),
            ..Default::default()
        };
        let frame = json!({"states":{"switch:123456701|1":{"code":2,"occupy":1}}});
        assert_eq!(map.displayed_track_state(&track, Some(&frame)), Some(1));
        let explicit =
            json!({"states":{"track:1DG":{"code":0},"switch:123456701|1":{"code":2,"occupy":1}}});
        assert_eq!(map.displayed_track_state(&track, Some(&explicit)), Some(0));
    }

    #[test]
    fn station_fit_uses_scene_padding_and_route_fit_keeps_context() {
        assert_eq!(
            fitted_bounds([0., 0., 100., 20.], false, [0.; 4]),
            [-4., -4., 104., 24.]
        );
        assert_eq!(
            fitted_bounds([10., 10., 12., 11.], true, [0., 0., 1000., 20.]),
            [8.75, 8.75, 13.25, 12.25]
        );
    }

    #[test]
    fn linked_labels_and_switch_paths_retain_identity_across_yards() {
        let path = std::env::temp_dir().join(format!(
            "signal-map-linked-{}-{}.map",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute_batch("CREATE TABLE t_station(code TEXT,name TEXT,yard_code TEXT);
            INSERT INTO t_station VALUES('123456701','测试一场','01'),('123456700','测试站','00');
            CREATE TABLE t_switch_comm(code TEXT,name TEXT,stcode TEXT);
            CREATE TABLE t_switch_graph(code TEXT,geom BLOB);
            CREATE TABLE t_switch_loc(id INTEGER,s_code TEXT,location INTEGER,geom BLOB,stcode TEXT);
            CREATE TABLE t_label_graph(code TEXT,lblcode TEXT,name TEXT,category INTEGER,angle REAL,geom BLOB,stcode TEXT);").unwrap();
        let mut geom = vec![1, 1, 0, 0, 0];
        geom.extend(5.0f64.to_le_bytes());
        geom.extend(7.0f64.to_le_bytes());
        for (code, station) in [
            ("123456701001", "123456701"),
            ("123456702001", "123456702"),
            ("765432101001", "765432101"),
        ] {
            db.execute(
                "INSERT INTO t_switch_comm VALUES(?1,'1',?2)",
                [code, station],
            )
            .unwrap();
            db.execute(
                "INSERT INTO t_switch_graph VALUES(?1,?2)",
                rusqlite::params![code, geom],
            )
            .unwrap();
        }
        db.execute(
            "INSERT INTO t_switch_loc VALUES(42,'123456701001',2,?1,'123456701')",
            [&geom],
        )
        .unwrap();
        db.execute(
            "INSERT INTO t_label_graph VALUES('label1','123456701001','1',3,90,?1,'123456701')",
            [&geom],
        )
        .unwrap();
        drop(db);
        let map = StationMap::load(&path, "1234567").unwrap();
        assert_eq!(map.station_title(), "测试站 · 1234567");
        assert_eq!(map.features.iter().filter(|f| f.kind == "道岔").count(), 2);
        let leg = map.features.iter().find(|f| f.kind == "道岔股道").unwrap();
        assert_eq!(
            (
                leg.code.as_str(),
                leg.source_code.as_str(),
                leg.location.as_str()
            ),
            ("42", "123456701001", "2")
        );
        let label = map.features.iter().find(|f| f.kind == "标签").unwrap();
        assert_eq!(label.code, "123456701001");
        assert_eq!(label.angle, 90.);
        assert_eq!(map.geometry.len(), map.features.len());
        let switch_index = map.switches["123456701001"];
        let leg_index = map.geometry[switch_index].switch_legs[0];
        assert_eq!(map.features[leg_index].source_code, "123456701001");
        assert!(map.geometry[switch_index]
            .bounds
            .iter()
            .all(|v| v.is_finite()));
        assert_eq!(map.display_name("123456701001"), "1");
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn malformed_existing_map_layer_is_reported_instead_of_silently_omitted() {
        let path = std::env::temp_dir().join(format!(
            "signal-map-bad-{}-{}.map",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute_batch("CREATE TABLE t_signal_comm(code TEXT,name TEXT,stcode TEXT); CREATE TABLE t_signal_graph(code TEXT);").unwrap();
        drop(db);
        let error = StationMap::load(&path, "1234567").err().unwrap();
        assert!(
            error.contains("信号机") && error.contains("geom"),
            "{error}"
        );
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn sqlite_map_loads_geometry_and_device_metadata() {
        let path = std::env::temp_dir().join(format!(
            "signal-map-{}-{}.map",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let db = rusqlite::Connection::open(&path).unwrap();
        for table in ["signal", "switch", "track_circuit"] {
            db.execute_batch(&format!("CREATE TABLE t_{table}_comm(code TEXT,name TEXT,stcode TEXT,function_type INTEGER,attach INTEGER); CREATE TABLE t_{table}_graph(code TEXT,geom BLOB);")).unwrap();
        }
        let mut geom = vec![1, 1, 0, 0, 0];
        geom.extend(5.0f64.to_le_bytes());
        geom.extend(7.0f64.to_le_bytes());
        db.execute(
            "INSERT INTO t_signal_comm VALUES ('1234567001','D1','123456700',5,0)",
            [],
        )
        .unwrap();
        db.execute(
            "INSERT INTO t_signal_graph VALUES ('1234567001',?1)",
            [geom],
        )
        .unwrap();
        drop(db);
        let map = StationMap::load(&path, "1234567").unwrap();
        assert_eq!(map.features.len(), 1);
        assert_eq!(map.bounds, [5., -7., 5., -7.]);
        let devices = device_metadata(&path, "1234567").unwrap();
        assert_eq!(devices[0]["functionType"], 5);
        assert_eq!(devices[0]["kind"], "signal");
        std::fs::remove_file(path).unwrap();
    }
}
