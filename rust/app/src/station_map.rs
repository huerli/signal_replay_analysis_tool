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
}
#[derive(Default)]
struct Feature {
    kind: String,
    code: String,
    name: String,
    parts: Vec<Vec<[f64; 2]>>,
    location: String,
    function_type: i64,
    angle: f64,
    posi_side: i64,
    install_type: i64,
    attach: i64,
    category: i64,
    surveying: bool,
}
fn columns(db: &rusqlite::Connection, table: &str) -> HashSet<String> {
    db.prepare(&format!("PRAGMA table_info({table})"))
        .and_then(|mut s| s.query_map([], |r| r.get(1))?.collect())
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
    pub fn zoom_percent(&self) -> f32 {
        self.zoom.max(1e-3) * 100.
    }
    pub fn set_text_options(&mut self, base_size: f32, threshold_percent: f32) {
        self.text_size = base_size;
        self.label_threshold = threshold_percent;
    }
    pub fn selected_details(&self, frame: Option<&Value>) -> Option<Value> {
        let f = self.features.get(self.selected?)?;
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
        let station_name=db.prepare("SELECT name FROM t_station WHERE code LIKE ?1 ORDER BY CASE WHEN yard_code='00' THEN 0 ELSE 1 END,code LIMIT 1").and_then(|mut s|s.query_row([&pattern],|r|r.get::<_,String>(0))).unwrap_or_default();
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
            if let Ok(mut stmt) = db.prepare(&query) {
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
        if let Ok(mut stmt) = db.prepare(
            "SELECT s_code,CAST(location AS TEXT),geom FROM t_switch_loc WHERE stcode LIKE ?1",
        ) {
            if let Ok(rows) = stmt.query_map([&pattern], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Vec<u8>>(2)?,
                ))
            }) {
                for row in rows.flatten() {
                    let (code, location, geom) = row;
                    let name = out
                        .features
                        .iter()
                        .find(|f| f.kind == "道岔" && f.code == code)
                        .map(|f| f.name.clone())
                        .unwrap_or_default();
                    out.features.push(Feature {
                        kind: "道岔股道".into(),
                        code,
                        name,
                        location,
                        parts: parse_wkb(&geom),
                        ..Default::default()
                    });
                }
            }
        }
        if let Ok(mut stmt)=db.prepare("SELECT COALESCE(code,''),COALESCE(name,''),COALESCE(category,0),geom FROM t_label_graph WHERE stcode LIKE ?1 AND category != 2"){
            if let Ok(rows)=stmt.query_map([&pattern],|r|Ok(Feature{kind:"标签".into(),code:r.get(0)?,name:r.get(1)?,category:r.get(2)?,parts:parse_wkb(&r.get::<_,Vec<u8>>(3)?),..Default::default()})){out.features.extend(rows.flatten().filter(|f|!f.parts.is_empty()));}
        }
        if let Ok(mut stmt)=db.prepare("SELECT code,COALESCE(switches,''),COALESCE(positions,'') FROM t_track_circuit_comm WHERE stcode LIKE ?1"){
            if let Ok(rows)=stmt.query_map([&pattern],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?))){for(code,switches,positions)in rows.flatten(){let sw:Vec<_>=switches.split(',').filter(|v|!v.trim().is_empty()).collect();let pos:Vec<_>=positions.split(',').filter(|v|!v.trim().is_empty()).collect();if pos.len()==sw.len()*2{let req=sw.iter().enumerate().filter_map(|(i,c)|{let pair=[pos[i*2].trim(),pos[i*2+1].trim()];let state=if pair.contains(&"1")&&pair.contains(&"2"){2}else if pair.contains(&"1")&&pair.contains(&"3"){3}else{return None};Some((c.trim().into(),state))}).collect();out.track_requirements.insert(code,req);}}}
        }
        let surveyed = db
            .prepare("SELECT code FROM t_track_geom")
            .and_then(|mut stmt| {
                stmt.query_map([], |row| row.get::<_, String>(0))?
                    .collect::<Result<HashSet<_>, _>>()
            })
            .ok();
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
        Ok(out)
    }
    fn track_active(&self, f: &Feature, frame: Option<&Value>) -> bool {
        self.track_requirements.get(&f.code).is_none_or(|req| {
            req.iter().all(|(code, want)| {
                self.features
                    .iter()
                    .find(|s| s.kind == "道岔" && s.code == *code)
                    .and_then(|s| device_state(frame, s))
                    .is_none_or(|v| v == *want)
            })
        })
    }
    pub fn show(&mut self, ui: &mut egui::Ui, frame: Option<&Value>) {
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
        let bounds = self.route_fit.unwrap_or(self.bounds);
        let w = (bounds[2] - bounds[0]).max(1.);
        let h = (bounds[3] - bounds[1]).max(1.);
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
        let mut nearest = None;
        let mut distance = 12.;
        for layer in 0..7 {
            for (index, f) in self.features.iter().enumerate() {
                let state = device_state(frame, f);
                let target = match f.kind.as_str() {
                    "轨道" => 0,
                    "轨道电路" => 1,
                    "道岔股道" => 2,
                    "绝缘节" => 3,
                    "道岔" => 4,
                    "信号机" | "土挡" => 5,
                    _ => 6,
                };
                if target != layer {
                    continue;
                }
                let parts: Vec<Vec<Pos2>> = f
                    .parts
                    .iter()
                    .map(|part| part.iter().map(|p| screen(*p)).collect())
                    .collect();
                if f.kind == "轨道" {
                    draw_parts(
                        &painter,
                        &parts,
                        if f.surveying {
                            TRACK
                        } else {
                            Color32::from_rgb(204, 204, 204)
                        },
                        2.0,
                    );
                } else if f.kind == "轨道电路" {
                    draw_parts(&painter, &parts, TRACK, 2.);
                    if self.track_active(f, frame) {
                        let route = self.route.contains(&f.code);
                        let (color, width) = track_style(state, route, self.route_yd);
                        if let Some(color) = color {
                            draw_parts(&painter, &parts, color, width);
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
                    let native: Vec<_> = self
                        .features
                        .iter()
                        .filter(|s| s.kind == "道岔股道" && s.code == f.code)
                        .collect();
                    let display = state.unwrap_or(-1);
                    let color = switch_color(display);
                    if !native.is_empty() {
                        for leg in native {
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
                        let vectors = switch_vectors(f, &self.features);
                        let length = 7. * (self.zoom_percent() / 1200.).clamp(0.3, 1.);
                        let points = switch_points(&vectors, display, length);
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
                            *p,
                            egui::Align2::CENTER_BOTTOM,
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
                if let Some(mouse) = response.interact_pointer_pos() {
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
        }
        if response.clicked() {
            self.selected = nearest;
        }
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
    let states = frame?.get("states")?;
    let kind = match f.kind.as_str() {
        "信号机" => "signal",
        "道岔" | "道岔股道" => "switch",
        _ => "track",
    };
    states
        .get(format!("{kind}:{}", f.name))
        .and_then(|v| v.get("code"))
        .and_then(Value::as_i64)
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
    blink: bool,
) {
    let scale = (0.25 * (zoom / 100.).sqrt()).min(0.42);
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
