//! Topology-backed route inference and lifecycle reconstruction for snapshots.
//! Initial snapshots are not movement evidence; unresolved topology never absorbs a real route.
mod interruptions;

use crate::{
    frames::{DeviceState, Frames, Series},
    AnalysisOptions, AnalysisResult, AnalysisTuning,
};
use anyhow::{bail, Result};
use rusqlite::{Connection, OpenFlags};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};

#[derive(Clone, Debug)]
struct Signal {
    code: String,
    name: String,
    function: i64,
    attach: i64,
    nodes: Vec<(String, bool)>,
}

#[derive(Clone, Debug)]
struct Edge {
    code: String,
    name: String,
    alias_name: Option<String>,
    a: String,
    b: String,
    requirements: BTreeMap<String, i64>,
    ambiguous: bool,
    is_link: bool,
}

#[derive(Debug)]
pub struct Topology {
    station_prefix: String,
    station_name: String,
    yard_names: HashMap<String, String>,
    signals: Vec<Signal>,
    edges: Vec<Edge>,
    adj: HashMap<String, Vec<usize>>,
    switch_names: HashMap<String, String>,
    double_slip_companions: HashMap<String, String>,
    bumper_by_edge: HashMap<usize, (String, String)>,
}

fn cell(row: &rusqlite::Row<'_>, i: usize) -> rusqlite::Result<String> {
    Ok(row.get::<_, Option<String>>(i)?.unwrap_or_default())
}

fn table_exists(db: &Connection, name: &str) -> bool {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1)",
        [name],
        |row| row.get::<_, bool>(0),
    )
    .unwrap_or(false)
}

fn table_columns(db: &Connection, table: &str) -> HashSet<String> {
    db.prepare(&format!("PRAGMA table_info({table})"))
        .and_then(|mut stmt| {
            stmt.query_map([], |row| {
                row.get::<_, String>(1).map(|n| n.to_lowercase())
            })?
            .collect()
        })
        .unwrap_or_default()
}

impl Topology {
    pub fn load(path: &std::path::Path, station: &str) -> Result<Self> {
        let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let prefix = station.get(..7).unwrap_or(station).to_owned();
        let whole_station = station.len() == 7;
        let pattern = if whole_station {
            format!("{prefix}%")
        } else {
            station.to_owned()
        };

        let mut station_name = station.to_owned();
        let mut yard_names = HashMap::new();
        if table_exists(&db, "t_station") {
            let cols = table_columns(&db, "t_station");
            let order = if cols.contains("yard_code") {
                "ORDER BY CASE WHEN yard_code='00' THEN 0 ELSE 1 END, code"
            } else {
                "ORDER BY code"
            };
            if let Ok(mut stmt) = db.prepare(&format!(
                "SELECT COALESCE(code,''), COALESCE(name,'') FROM t_station WHERE code LIKE ?1 {order}"
            )) {
                if let Ok(rows) = stmt.query_map([&format!("{prefix}%")], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                }) {
                    let mut first = true;
                    for (code, name) in rows.flatten() {
                        let trimmed = name.trim();
                        if !trimmed.is_empty() {
                            if first {
                                station_name = trimmed.to_owned();
                                first = false;
                            }
                            yard_names.insert(code, trimmed.to_owned());
                        }
                    }
                }
            }
        }

        let has_sig_graph = table_exists(&db, "t_signal_graph")
            && table_columns(&db, "t_signal_graph").contains("angle");
        let mut signal_angles: HashMap<String, f64> = HashMap::new();
        if has_sig_graph {
            if let Ok(mut stmt) = db.prepare(
                "SELECT c.code, g.angle FROM t_signal_comm c \
                 JOIN t_signal_graph g ON c.code=g.code \
                 WHERE c.stcode LIKE ?1 AND g.angle IS NOT NULL",
            ) {
                if let Ok(rows) = stmt.query_map([&pattern], |r| {
                    Ok((cell(r, 0)?, r.get::<_, f64>(1)?))
                }) {
                    for (code, angle) in rows.flatten() {
                        if !code.is_empty() {
                            signal_angles.insert(code, angle);
                        }
                    }
                }
            }
        }

        let sig_cols = table_columns(&db, "t_signal_comm");
        let fn_col = if sig_cols.contains("function_type") {
            "COALESCE(function_type,0)"
        } else {
            "0"
        };
        let attach_col = if sig_cols.contains("attach") {
            "COALESCE(attach,0)"
        } else {
            "0"
        };
        let mut stmt = db.prepare(&format!(
            "SELECT code,name,{fn_col},{attach_col} FROM t_signal_comm WHERE stcode LIKE ?1"
        ))?;
        let signals = stmt
            .query_map([&pattern], |r| {
                Ok(Signal {
                    code: cell(r, 0)?,
                    name: cell(r, 1)?.trim().to_owned(),
                    function: r.get(2)?,
                    attach: r.get(3)?,
                    nodes: vec![],
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;

        let mut out = Self {
            station_prefix: prefix.clone(),
            station_name,
            yard_names,
            signals,
            edges: vec![],
            adj: HashMap::new(),
            switch_names: HashMap::new(),
            double_slip_companions: crate::map_data::double_slip_companions(&db, &prefix)?,
            bumper_by_edge: HashMap::new(),
        };

        if table_exists(&db, "t_switch_comm") {
            let mut stmt = db.prepare("SELECT code,name FROM t_switch_comm WHERE stcode LIKE ?1")?;
            for row in stmt.query_map([&pattern], |r| Ok((cell(r, 0)?, cell(r, 1)?)))? {
                let (code, name) = row?;
                out.switch_names.insert(code, name.trim().to_owned());
            }
        }

        let mut node_coords: HashMap<String, [f64; 2]> = HashMap::new();
        if table_exists(&db, "t_insulation_graph") && table_exists(&db, "t_insulation_comm") {
            if let Ok(mut stmt) = db.prepare(
                "SELECT c.code, g.geom FROM t_insulation_comm c \
                 JOIN t_insulation_graph g ON c.code=g.code \
                 WHERE c.stcode LIKE ?1",
            ) {
                if let Ok(rows) = stmt.query_map([&format!("{prefix}%")], |r| {
                    Ok((cell(r, 0)?, r.get::<_, Vec<u8>>(1)?))
                }) {
                    for (code, geom) in rows.flatten() {
                        if let Some(pt) = crate::map_data::parse_wkb(&geom)
                            .first()
                            .and_then(|part| part.first())
                            .copied()
                        {
                            node_coords.insert(code, pt);
                        }
                    }
                }
            }
        }

        if table_exists(&db, "t_insulation_comm") {
            let mut stmt = db.prepare(
                "SELECT code,upsignal,downsignal FROM t_insulation_comm WHERE stcode LIKE ?1",
            )?;
            for row in stmt.query_map([&pattern], |r| Ok((cell(r, 0)?, cell(r, 1)?, cell(r, 2)?)))? {
                let (node, up, down) = row?;
                for s in &mut out.signals {
                    if !up.is_empty() && s.code == up {
                        s.nodes.push((node.clone(), true));
                    }
                    if !down.is_empty() && s.code == down {
                        s.nodes.push((node.clone(), false));
                    }
                }
            }
        }

        // Load physical track -> bumper and cross-yard track connections when present.
        let mut bumper_names: HashMap<String, String> = HashMap::new();
        let mut bumper_codes_in_station: HashSet<String> = HashSet::new();
        if table_exists(&db, "t_bumper_comm") {
            if let Ok(mut stmt) = db.prepare("SELECT code, COALESCE(name,'') FROM t_bumper_comm") {
                if let Ok(rows) = stmt.query_map([], |r| Ok((cell(r, 0)?, cell(r, 1)?))) {
                    for (code, name) in rows.flatten() {
                        if !code.is_empty() {
                            let label = if name.trim().is_empty() {
                                code.clone()
                            } else {
                                name.trim().to_owned()
                            };
                            bumper_names.insert(code, label);
                        }
                    }
                }
            }
            if let Ok(mut stmt) =
                db.prepare("SELECT code FROM t_bumper_comm WHERE stcode LIKE ?1")
            {
                if let Ok(rows) = stmt.query_map([&pattern], |r| cell(r, 0)) {
                    for code in rows.flatten() {
                        if !code.is_empty() {
                            bumper_codes_in_station.insert(code);
                        }
                    }
                }
            }
        }

        let mut bumper_by_phys_track: HashMap<String, String> = HashMap::new();
        let mut physical_connections: HashMap<String, (String, String)> = HashMap::new();
        if table_exists(&db, "t_track_comm") {
            let tcols = table_columns(&db, "t_track_comm");
            if tcols.contains("from_code") && tcols.contains("to_code") {
                if let Ok(mut stmt) = db.prepare(
                    "SELECT code, COALESCE(from_code,''), COALESCE(to_code,'') \
                     FROM t_track_comm WHERE stcode LIKE ?1",
                ) {
                    if let Ok(rows) = stmt.query_map([&pattern], |r| {
                        Ok((cell(r, 0)?, cell(r, 1)?, cell(r, 2)?))
                    }) {
                        for (tcode, from_c, to_c) in rows.flatten() {
                            if tcode.is_empty() {
                                continue;
                            }
                            if bumper_codes_in_station.contains(&from_c) {
                                bumper_by_phys_track.insert(tcode.clone(), from_c.clone());
                            } else if bumper_codes_in_station.contains(&to_c) {
                                bumper_by_phys_track.insert(tcode.clone(), to_c.clone());
                            }
                            physical_connections.insert(tcode, (from_c, to_c));
                        }
                    }
                }
            }
        }

        let tc_cols = table_columns(&db, "t_track_circuit_comm");
        let tracks_sql = if tc_cols.contains("tracks") {
            "COALESCE(tracks,'')"
        } else {
            "''"
        };
        let mut physical_track_edges: HashMap<String, Vec<usize>> = HashMap::new();
        let mut stmt = db.prepare(&format!(
            "SELECT code,name,from_code,to_code,switches,positions,{tracks_sql} \
             FROM t_track_circuit_comm \
             WHERE stcode LIKE ?1 OR substr(from_code,1,7)=?2 OR substr(to_code,1,7)=?2"
        ))?;
        for row in stmt.query_map(rusqlite::params![pattern, prefix], |r| {
            Ok((
                cell(r, 0)?,
                cell(r, 1)?,
                cell(r, 2)?,
                cell(r, 3)?,
                cell(r, 4)?,
                cell(r, 5)?,
                cell(r, 6)?,
            ))
        })? {
            let (code, name, a, b, switches, positions, phys_tracks) = row?;
            let name = if name.trim().is_empty() {
                code.clone()
            } else {
                name.trim().to_owned()
            };
            let sw = split(&switches);
            let pos = split(&positions);
            let mut req = BTreeMap::new();
            let mut ambiguous = !sw.is_empty() && pos.len() != sw.len() * 2;
            if !ambiguous {
                for (i, sw_code) in sw.iter().enumerate() {
                    let pair = (&*pos[2 * i], &*pos[2 * i + 1]);
                    let value = match pair {
                        ("1", "2") | ("2", "1") => 2,
                        ("1", "3") | ("3", "1") => 3,
                        _ => {
                            ambiguous = true;
                            continue;
                        }
                    };
                    req.insert(sw_code.clone(), value);
                }
            }
            let n = out.edges.len();
            out.adj.entry(a.clone()).or_default().push(n);
            out.adj.entry(b.clone()).or_default().push(n);
            for track_code in split(&phys_tracks) {
                physical_track_edges
                    .entry(track_code.clone())
                    .or_default()
                    .push(n);
                if let Some(bumper_code) = bumper_by_phys_track.get(&track_code) {
                    let bumper_name = bumper_names
                        .get(bumper_code)
                        .cloned()
                        .unwrap_or_else(|| bumper_code.clone());
                    out.bumper_by_edge
                        .insert(n, (bumper_code.clone(), bumper_name));
                }
            }
            out.edges.push(Edge {
                code,
                name,
                alias_name: None,
                a,
                b,
                requirements: req,
                ambiguous,
                is_link: false,
            });
        }

        // Cross-yard physical rail connectors (`LINK:<track_code>`).
        if whole_station && !physical_connections.is_empty() {
            let mut nodes_by_sig: HashMap<&str, Vec<&str>> = HashMap::new();
            for s in &out.signals {
                for (n, _) in &s.nodes {
                    nodes_by_sig.entry(s.code.as_str()).or_default().push(n.as_str());
                }
            }
            let mut linked_boundaries: HashSet<(String, String)> = HashSet::new();
            let mut track_keys: Vec<_> = physical_track_edges.keys().cloned().collect();
            track_keys.sort();
            for track_code in track_keys {
                let edge_indexes = &physical_track_edges[&track_code];
                let Some((from_sig, to_sig)) = physical_connections.get(&track_code) else {
                    continue;
                };
                if edge_indexes.len() < 2 {
                    continue;
                }
                let mut sig_nodes = HashSet::new();
                for sc in [from_sig.as_str(), to_sig.as_str()] {
                    if !sc.is_empty() {
                        if let Some(ns) = nodes_by_sig.get(sc) {
                            sig_nodes.extend(ns.iter().copied());
                        }
                    }
                }
                let mut boundaries: Vec<(String, usize)> = Vec::new();
                for &eidx in edge_indexes {
                    let edge = &out.edges[eidx];
                    let a_in = sig_nodes.contains(edge.a.as_str());
                    let b_in = sig_nodes.contains(edge.b.as_str());
                    if a_in && !b_in {
                        boundaries.push((edge.b.clone(), eidx));
                    } else if b_in && !a_in {
                        boundaries.push((edge.a.clone(), eidx));
                    }
                }
                for i in 0..boundaries.len() {
                    for j in i + 1..boundaries.len() {
                        let (ref left_node, left_eidx) = boundaries[i];
                        let (ref right_node, right_eidx) = boundaries[j];
                        if left_node == right_node {
                            continue;
                        }
                        if code_field(&out.edges[left_eidx].code)
                            == code_field(&out.edges[right_eidx].code)
                        {
                            continue;
                        }
                        let pair = if left_node < right_node {
                            (left_node.clone(), right_node.clone())
                        } else {
                            (right_node.clone(), left_node.clone())
                        };
                        if !linked_boundaries.insert(pair) {
                            continue;
                        }
                        let n = out.edges.len();
                        out.adj.entry(left_node.clone()).or_default().push(n);
                        out.adj.entry(right_node.clone()).or_default().push(n);
                        out.edges.push(Edge {
                            code: format!("LINK:{track_code}"),
                            name: String::new(),
                            alias_name: None,
                            a: left_node.clone(),
                            b: right_node.clone(),
                            requirements: BTreeMap::new(),
                            ambiguous: false,
                            is_link: true,
                        });
                    }
                }
            }
        }

        // Bind Datong main-yard D18..D32 section alias (`14/32WG` <-> `14/34WG` / `14-34WG`).
        out.bind_datong_wg_alias();

        // Correct inverted upsignal/downsignal orientation on boundary degree-1 signal nodes
        // where map geometry proves the signal faces into the incident station track circuit.
        out.fix_inverted_boundary_signals(&signal_angles, &node_coords);

        Ok(out)
    }

    fn bind_datong_wg_alias(&mut self) {
        const YARD: &str = "161239201";
        const SOURCE: &str = "14/32WG";
        if self.station_prefix != "1612392" {
            return;
        }
        if self
            .edges
            .iter()
            .any(|e| !e.is_link && code_field(&e.code) == Some(YARD) && e.name == SOURCE)
        {
            return;
        }
        let sig_nodes = |sig_name: &str| -> Option<HashSet<String>> {
            let mut matches = self
                .signals
                .iter()
                .filter(|s| code_field(&s.code) == Some(YARD) && s.name == sig_name);
            let sig = matches.next()?;
            if matches.next().is_some() {
                return None;
            }
            Some(sig.nodes.iter().map(|(n, _)| n.clone()).collect())
        };
        let (Some(d18_nodes), Some(d32_nodes)) = (sig_nodes("D18"), sig_nodes("D32")) else {
            return;
        };
        let mut candidates = self.edges.iter_mut().filter(|e| {
            !e.is_link
                && code_field(&e.code) == Some(YARD)
                && matches!(e.name.as_str(), "14/34WG" | "14-34WG")
                && (d18_nodes.contains(&e.a) || d18_nodes.contains(&e.b))
                && (d32_nodes.contains(&e.a) || d32_nodes.contains(&e.b))
        });
        if let Some(edge) = candidates.next() {
            if candidates.next().is_none() {
                edge.alias_name = Some(SOURCE.to_owned());
            }
        }
    }

    fn fix_inverted_boundary_signals(
        &mut self,
        signal_angles: &HashMap<String, f64>,
        node_coords: &HashMap<String, [f64; 2]>,
    ) {
        for s in &mut self.signals {
            let Some(&angle) = signal_angles.get(&s.code) else {
                continue;
            };
            // Signal travel vector in scene coordinates `(x, -y)`: `angle + 90°` is independent
            // of left/right mast placement (`posi_side`).
            let rad = (angle + 90.0).to_radians();
            let (tvx, tvy) = (rad.cos(), rad.sin());
            for (node, forward) in &mut s.nodes {
                let Some(&p0) = node_coords.get(node) else {
                    continue;
                };
                let Some(incident) = self.adj.get(node) else {
                    continue;
                };
                let mut has_forward = false;
                let mut rev_vectors = Vec::new();
                for &idx in incident {
                    let edge = &self.edges[idx];
                    if edge.is_link {
                        continue;
                    }
                    let is_fwd = if *forward {
                        edge.a == *node
                    } else {
                        edge.b == *node
                    };
                    if is_fwd {
                        has_forward = true;
                        break;
                    }
                    let other = if edge.a == *node { &edge.b } else { &edge.a };
                    if let Some(&p1) = node_coords.get(other) {
                        let (dx, dy) = (p1[0] - p0[0], p1[1] - p0[1]);
                        let len = (dx * dx + dy * dy).sqrt();
                        if len > 1e-6 {
                            rev_vectors.push([dx / len, dy / len]);
                        }
                    }
                }
                if !has_forward
                    && !rev_vectors.is_empty()
                    && rev_vectors
                        .iter()
                        .all(|&[ex, ey]| tvx * ex + tvy * ey > 0.3)
                {
                    *forward = !*forward;
                }
            }
        }
    }

    fn display_station_name(&self, yard_or_station: &str) -> String {
        self.yard_names
            .get(yard_or_station)
            .cloned()
            .unwrap_or_else(|| self.station_name.clone())
    }

    fn resolve_device_codes(&self, kind: &str, name: &str, station: Option<&str>) -> Vec<String> {
        let yard = station.filter(|s| s.len() >= 9 && !s.ends_with("00"));
        match kind {
            "signal" => {
                if let Some(s) = self
                    .signals
                    .iter()
                    .find(|s| !s.code.is_empty() && s.code == name)
                {
                    return vec![s.code.clone()];
                }
                if let Some(y) = yard {
                    let exact: Vec<_> = self
                        .signals
                        .iter()
                        .filter(|s| !s.code.is_empty() && code_field(&s.code) == Some(y) && s.name == name)
                        .map(|s| s.code.clone())
                        .collect();
                    if !exact.is_empty() {
                        return exact;
                    }
                } else {
                    let all: Vec<_> = self
                        .signals
                        .iter()
                        .filter(|s| !s.code.is_empty() && s.name == name)
                        .map(|s| s.code.clone())
                        .collect();
                    if all.len() == 1 {
                        return all;
                    }
                }
                vec![]
            }
            "switch" => {
                if self.switch_names.contains_key(name) {
                    return vec![name.to_owned()];
                }
                if let Some(y) = yard {
                    let mut exact: Vec<_> = self
                        .switch_names
                        .iter()
                        .filter(|(c, n)| code_field(c) == Some(y) && n.as_str() == name)
                        .map(|(c, _)| c.clone())
                        .collect();
                    exact.sort();
                    if !exact.is_empty() {
                        return exact;
                    }
                } else {
                    let mut all: Vec<_> = self
                        .switch_names
                        .iter()
                        .filter(|(_, n)| n.as_str() == name)
                        .map(|(c, _)| c.clone())
                        .collect();
                    all.sort();
                    if all.len() == 1 {
                        return all;
                    }
                }
                vec![]
            }
            "track" => {
                if self.edges.iter().any(|e| !e.is_link && e.code == name) {
                    return vec![name.to_owned()];
                }
                let matches_name = |e: &Edge| {
                    !e.is_link
                        && (e.name == name || e.alias_name.as_deref() == Some(name))
                };
                if let Some(y) = yard {
                    let mut codes = Vec::new();
                    for e in self.edges.iter().filter(|e| code_field(&e.code) == Some(y) && matches_name(e)) {
                        if !codes.contains(&e.code) {
                            codes.push(e.code.clone());
                        }
                    }
                    if !codes.is_empty() {
                        return codes;
                    }
                } else {
                    let mut yards = HashSet::new();
                    let mut codes = Vec::new();
                    for e in self.edges.iter().filter(|e| matches_name(e)) {
                        if let Some(y) = code_field(&e.code) {
                            yards.insert(y);
                        }
                        if !codes.contains(&e.code) {
                            codes.push(e.code.clone());
                        }
                    }
                    if yards.len() <= 1 {
                        return codes;
                    }
                }
                vec![]
            }
            _ => vec![],
        }
    }

    fn approach(&self, signal: &Signal, states: &RouteStates<'_>) -> Vec<usize> {
        let mut out = vec![];
        for (node, forward) in &signal.nodes {
            for index in self.adj.get(node).into_iter().flatten() {
                let edge = &self.edges[*index];
                if edge.is_link {
                    continue;
                }
                let is_forward = if *forward {
                    edge.a == *node
                } else {
                    edge.b == *node
                };
                if is_forward || out.contains(index) {
                    continue;
                }
                if edge.requirements.iter().any(|(code, want)| {
                    states
                        .switches
                        .get(code.as_str())
                        .is_some_and(|v| v != want)
                }) {
                    continue;
                }
                out.push(*index);
            }
        }
        out
    }

    fn last_real_edge<'a>(&'a self, path: &[usize]) -> Option<(usize, &'a Edge)> {
        path.iter()
            .rev()
            .copied()
            .find_map(|i| (!self.edges[i].is_link).then_some((i, &self.edges[i])))
    }

    fn last_path_yard<'a>(&'a self, start: &'a Signal, path: &[usize]) -> Option<&'a str> {
        path.iter()
            .rev()
            .find_map(|&i| (!self.edges[i].is_link).then(|| code_field(&self.edges[i].code)).flatten())
            .or_else(|| code_field(&start.code))
    }

    fn yard_has_open_signal(&self, yard: &str, start: &Signal, states: &RouteStates<'_>) -> bool {
        self.signals.iter().any(|s| {
            s.code != start.code
                && code_field(&s.code) == Some(yard)
                && states.open.contains(&std::ptr::from_ref(s))
        })
    }

    fn facing_signals<'a>(
        &'a self,
        signals_by_node: &HashMap<&str, Vec<&'a Signal>>,
        start: &Signal,
        node: &str,
        incoming: &Edge,
    ) -> Vec<(&'a Signal, bool)> {
        let mut out = Vec::new();
        for &s in signals_by_node.get(node).into_iter().flatten() {
            if s.code == start.code || s.code.is_empty() {
                continue;
            }
            for (n, up) in &s.nodes {
                if n == node
                    && if *up {
                        incoming.b == *node
                    } else {
                        incoming.a == *node
                    }
                {
                    out.push((s, *up));
                    break;
                }
            }
        }
        out
    }

    fn is_continuation_via(
        s: &Signal,
        shunting: bool,
        continuations: &HashSet<String>,
        states: &RouteStates<'_>,
    ) -> bool {
        if !continuations.contains(&s.code) {
            return false;
        }
        if shunting {
            states.shunting_open.contains(&std::ptr::from_ref(s))
        } else {
            ![1, 5].contains(&s.function) && !states.shunting_open.contains(&std::ptr::from_ref(s))
        }
    }

    /// Evaluate whether `node` reached via `incoming` terminates this basic route at
    /// facing signals. Returns `(terminates, endpoint_codes, continuing_orientations)`.
    fn classify_arrival_node(
        &self,
        signals_by_node: &HashMap<&str, Vec<&Signal>>,
        start: &Signal,
        node: &str,
        incoming: &Edge,
        shunting: bool,
        continuations: &HashSet<String>,
        states: &RouteStates<'_>,
    ) -> (bool, Vec<String>, Vec<bool>) {
        let signal_open = |s: &Signal| states.open.contains(&std::ptr::from_ref(s));
        let facing = self.facing_signals(signals_by_node, start, node, incoming);
        let mut endpoints = Vec::new();
        let mut forward_dirs = Vec::new();

        if shunting {
            for (s, up) in &facing {
                if !signal_open(s) || !Self::is_continuation_via(s, true, continuations, states) {
                    if !endpoints.contains(&s.code) {
                        endpoints.push(s.code.clone());
                    }
                } else {
                    forward_dirs.push(*up);
                }
            }
            if !endpoints.is_empty() {
                return (true, endpoints, vec![]);
            }
        } else {
            for (s, up) in &facing {
                if [1, 5].contains(&s.function) {
                    continue;
                }
                if !signal_open(s) || !Self::is_continuation_via(s, false, continuations, states) {
                    if !endpoints.contains(&s.code) {
                        endpoints.push(s.code.clone());
                    }
                } else {
                    forward_dirs.push(*up);
                }
            }
            if !endpoints.is_empty() {
                return (true, endpoints, vec![]);
            }
            // Opposing/boundary entry signal marks the opposite station boundary.
            if signals_by_node
                .get(node)
                .into_iter()
                .flatten()
                .any(|s| s.code != start.code && s.function == 1)
            {
                return (true, vec![], vec![]);
            }
        }

        (false, vec![], forward_dirs)
    }

    fn candidates_for(
        &self,
        start: &Signal,
        states: &RouteStates<'_>,
        shunting: bool,
        continuations: &HashSet<String>,
        unresolved: bool,
        tuning: &AnalysisTuning,
    ) -> Vec<Vec<usize>> {
        let mut signals_by_node: HashMap<&str, Vec<&Signal>> = HashMap::new();
        for signal in &self.signals {
            if signal.code.is_empty() {
                continue;
            }
            let mut seen = HashSet::new();
            for (node, _) in &signal.nodes {
                if seen.insert(node.as_str()) {
                    signals_by_node.entry(node.as_str()).or_default().push(signal);
                }
            }
        }
        let origin_yard = code_field(&start.code);
        let mut found = vec![];
        let mut seen_paths = HashSet::new();
        for (start_node, forward) in &start.nodes {
            let mut stack = vec![(
                start_node.clone(),
                Vec::<usize>::new(),
                HashSet::from([start_node.clone()]),
                BTreeMap::<String, i64>::new(),
            )];
            let mut expansions = 0;
            while let Some((node, path, visited, requirements)) = stack.pop() {
                expansions += 1;
                if expansions > 1000.max(tuning.max_candidates.saturating_mul(10))
                    || found.len() >= tuning.max_candidates
                {
                    break;
                }
                let mut continuing_dirs = Vec::new();
                if let Some(&last) = path.last() {
                    let incoming = &self.edges[last];
                    let (terminates, endpoints, dirs) = self.classify_arrival_node(
                        &signals_by_node,
                        start,
                        &node,
                        incoming,
                        shunting,
                        continuations,
                        states,
                    );
                    if terminates {
                        if (!endpoints.is_empty() || unresolved)
                            && path.iter().any(|&i| !self.edges[i].is_link)
                            && seen_paths.insert(path.clone())
                        {
                            found.push(path);
                        }
                        continue;
                    }
                    continuing_dirs = dirs;
                }
                if path.len() >= tuning.max_route_depth {
                    continue;
                }
                let current_yard = self.last_path_yard(start, &path);
                let before = stack.len();
                for i in self.adj.get(&node).into_iter().flatten().rev() {
                    let edge = &self.edges[*i];
                    if path.contains(i) {
                        continue;
                    }
                    if path.is_empty()
                        && ((*forward && edge.a != node) || (!*forward && edge.b != node))
                    {
                        continue;
                    }
                    let next = if edge.a == node { &edge.b } else { &edge.a };
                    if visited.contains(next) {
                        continue;
                    }
                    if !path.is_empty()
                        && !continuing_dirs.is_empty()
                        && !continuing_dirs.iter().any(|&up| {
                            if up {
                                edge.a == node
                            } else {
                                edge.b == node
                            }
                        })
                    {
                        continue;
                    }
                    let next_yard = (!edge.is_link).then(|| code_field(&edge.code)).flatten();
                    if !path.is_empty()
                        && current_yard != origin_yard
                        && next_yard.is_some()
                        && next_yard != current_yard
                        && !current_yard
                            .is_some_and(|yard| self.yard_has_open_signal(yard, start, states))
                    {
                        continue;
                    }
                    let mut merged = requirements.clone();
                    let mut valid = true;
                    for (code, want) in &edge.requirements {
                        if merged.get(code).is_some_and(|v| v != want) {
                            valid = false;
                            break;
                        }
                        if states
                            .switches
                            .get(code.as_str())
                            .is_some_and(|v| v != want)
                        {
                            valid = false;
                            break;
                        }
                        merged.insert(code.clone(), *want);
                    }
                    if !valid {
                        continue;
                    }
                    let mut next_path = path.clone();
                    next_path.push(*i);
                    let mut next_visited = visited.clone();
                    next_visited.insert(next.clone());
                    stack.push((next.clone(), next_path, next_visited, merged));
                }
                if unresolved
                    && stack.len() == before
                    && path.iter().any(|&i| !self.edges[i].is_link)
                    && seen_paths.insert(path.clone())
                {
                    found.push(path);
                }
            }
        }
        found
    }

    fn unresolved_end_reason(
        &self,
        signals_by_node: &HashMap<&str, Vec<&Signal>>,
        start: &Signal,
        path: &[usize],
        shunting: bool,
        states: &RouteStates<'_>,
    ) -> String {
        let nodes = path_nodes(self, start, path);
        let Some(node) = nodes.last() else {
            return "地图未找到起始信号对应的可用拓扑路径".to_owned();
        };
        if !shunting
            && signals_by_node
                .get(node.as_str())
                .into_iter()
                .flatten()
                .any(|s| s.code != start.code && s.function == 1)
        {
            return "到达进站信号边界，按站界终点处理".to_owned();
        }
        let mut reasons = Vec::new();
        for &idx in self.adj.get(node).into_iter().flatten() {
            if path.contains(&idx) {
                continue;
            }
            let edge = &self.edges[idx];
            if edge.is_link {
                continue;
            }
            let mut mismatches = Vec::new();
            for (sw_code, &want) in &edge.requirements {
                if let Some(&actual) = states.switches.get(sw_code.as_str()) {
                    if actual != want {
                        let sw_name = self.switch_names.get(sw_code).unwrap_or(sw_code);
                        mismatches.push(format!(
                            "{sw_name}需{}、实际{}",
                            switch_label(want),
                            switch_label(actual)
                        ));
                    }
                }
            }
            if !mismatches.is_empty() {
                let reason = format!(
                    "后续区段{}被{}阻断",
                    if edge.name.is_empty() {
                        &edge.code
                    } else {
                        &edge.name
                    },
                    mismatches.join("、")
                );
                if !reasons.contains(&reason) {
                    reasons.push(reason);
                }
            }
        }
        if !reasons.is_empty() {
            return reasons.join("；");
        }
        "延伸至可达边界后无迎向终点信号或土挡".to_owned()
    }
}

fn switch_label(state: i64) -> &'static str {
    match state {
        2 => "定位",
        3 => "反位",
        4 => "四开/转换中",
        _ => "未知",
    }
}

fn split(s: &str) -> Vec<String> {
    s.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .collect()
}

fn is_open(value: Option<i64>, source: Option<&str>) -> bool {
    if source == Some("yd") {
        value == Some(3)
    } else {
        matches!(value, Some(2 | 3 | 5 | 6 | 7 | 9 | 10 | 11 | 12 | 13))
    }
}

fn is_shunting_open_signal(signal: &Signal, raw: Option<i64>, source: Option<&str>) -> bool {
    if !is_open(raw, source) {
        return false;
    }
    if signal.function == 5 {
        return true;
    }
    if source != Some("yd") && (signal.attach == 1 || [2, 3].contains(&signal.function)) {
        return raw == Some(3);
    }
    false
}

/// Populate `.map` object codes on devices when available, export device state
/// change tables, and reconstruct topology-backed routes and lifecycles.
pub fn augment(options: &AnalysisOptions, result: &mut AnalysisResult) -> Result<()> {
    std::fs::create_dir_all(&options.output_dir)?;
    let loaded_topo = match &options.map_path {
        Some(map) if !options.station_code.is_empty() => {
            Some(Topology::load(map, &options.station_code)?)
        }
        _ => None,
    };

    if let Some(topo) = &loaded_topo {
        for d in &mut result.devices {
            let has_code = d["code"].as_str().is_some_and(|s| !s.is_empty());
            if has_code {
                continue;
            }
            let Some(kind) = d["kind"].as_str() else {
                continue;
            };
            let Some(name) = d["name"].as_str() else {
                continue;
            };
            let station = d["station"].as_str();
            let codes = topo.resolve_device_codes(kind, name, station);
            if !codes.is_empty() {
                if d["station"].as_str().unwrap_or_default().is_empty() {
                    if let Some(yard) = code_field(&codes[0]) {
                        d["station"] = json!(yard);
                    }
                }
                d["code"] = json!(codes.join(","));
            }
        }
    }

    for kind in ["signal", "switch", "track"] {
        let mut w = csv::Writer::from_path(options.output_dir.join(format!("{kind}_events.csv")))?;
        w.write_record([
            "time",
            "object_name",
            "old_value",
            "new_value",
            "station_code",
            "object_code",
        ])?;
        let mut previous = HashMap::new();
        let columns: Vec<_> = result
            .devices
            .iter()
            .filter(|d| d["kind"] == kind)
            .filter_map(|d| {
                let id = d["id"].as_str()?;
                Some((d, id, result.frames.states.get(id)?))
            })
            .collect();
        for (index, f) in result.frames.metadata.iter().enumerate() {
            for &(d, id, series) in &columns {
                let Some(v) = series.at(index).and_then(|s| s.code) else {
                    continue;
                };
                let prev = previous.insert(id, v);
                if prev != Some(v) {
                    w.write_record([
                        f["time"].as_str().unwrap_or_default().into(),
                        d["name"].as_str().unwrap_or_default().into(),
                        prev.map(|v| v.to_string()).unwrap_or_default(),
                        v.to_string(),
                        d["station"].as_str().unwrap_or_default().into(),
                        d["code"].as_str().unwrap_or_default().into(),
                    ])?;
                }
            }
        }
        w.flush()?;
    }
    analyze_routes(options, result, loaded_topo)
}

/// Time is measured in local-log milliseconds; no host timezone conversion is used.
type Moment = i64;
type TrackKey = (String, String);
type Occurrence = (Moment, TrackKey);
type TrackChanges = HashMap<TrackKey, Vec<(Moment, i64)>>;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct BoundOccupancy {
    backed: bool,
    occurrences: Vec<Occurrence>,
    start: Option<Moment>,
    end: Option<Moment>,
}

fn moment(text: &str) -> Option<Moment> {
    chrono::NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M:%S%.f")
        .ok()
        .map(|d| d.and_utc().timestamp_millis())
}

fn format_moment(value: Option<Moment>) -> String {
    value
        .and_then(chrono::DateTime::from_timestamp_millis)
        .map(|d| d.format("%Y-%m-%d %H:%M:%S%.3f").to_string())
        .unwrap_or_default()
}

/// Extract occupancy evidence from the lock cycle containing `opened`.
/// Boundary sections that were already occupied strictly before `opened` (e.g.
/// shunting onto an occupied track / "调车进有车线") remain valid active lock-cycle
/// members, but their pre-existing standing occupancy is neither movement evidence
/// of this route nor the establishment timestamp of this route's lock cycle.
fn state_bound_candidate_occupancy(
    path: &[TrackKey],
    opened: Moment,
    changes: &TrackChanges,
) -> BoundOccupancy {
    let mut seen = HashSet::new();
    let unique: Vec<&TrackKey> = path.iter().filter(|k| seen.insert(*k)).collect();
    let mut observed = 0usize;
    let mut active = 0usize;
    let mut fresh_active = 0usize;
    let mut fresh_starts = Vec::new();
    let mut fresh_ends = Vec::new();
    let mut all_starts = Vec::new();
    let mut all_ends = Vec::new();
    let mut occurrences = Vec::new();

    for key in unique {
        let Some(history) = changes.get(key).filter(|v| !v.is_empty()) else {
            continue;
        };
        observed += 1;
        let Some(index) = history.iter().rposition(|(t, _)| *t <= opened) else {
            continue;
        };
        let (at_time, at_state) = history[index];
        if ![1, 2].contains(&at_state) {
            continue;
        }
        active += 1;

        let mut start = index;
        while start > 0 && history[start - 1].1 != 0 {
            start -= 1;
        }
        let end = (index + 1..history.len()).find(|&i| history[i].0 > opened && history[i].1 == 0);

        let pre_occupied = at_state == 1 && at_time < opened;
        if start > 0 {
            all_starts.push(history[start].0);
            if !pre_occupied {
                fresh_starts.push(history[start].0);
            }
        }
        if let Some(end_idx) = end {
            all_ends.push(history[end_idx].0);
            if !pre_occupied {
                fresh_ends.push(history[end_idx].0);
            }
        }
        if !pre_occupied {
            fresh_active += 1;
        }

        // Standing occupancy from before signal opening is not a train entering for this route.
        // Same-timestamp opening/occupancy (`at_time == opened`, `index > 0`) is retained.
        if at_state == 1 && !pre_occupied && index > 0 {
            occurrences.push((at_time, key.clone()));
        }
        for &(time, state) in &history[index + 1..end.unwrap_or(history.len())] {
            if state == 1 {
                occurrences.push((time, key.clone()));
            }
        }
    }

    if observed == 0 || active != observed {
        return BoundOccupancy::default();
    }
    occurrences.sort();
    occurrences.dedup();

    let (start, end) = if fresh_active > 0 {
        (
            (fresh_starts.len() == fresh_active)
                .then(|| fresh_starts.into_iter().min())
                .flatten(),
            (fresh_ends.len() == fresh_active)
                .then(|| fresh_ends.into_iter().max())
                .flatten(),
        )
    } else {
        (
            (all_starts.len() == active)
                .then(|| all_starts.into_iter().min())
                .flatten(),
            (all_ends.len() == active)
                .then(|| all_ends.into_iter().max())
                .flatten(),
        )
    };

    BoundOccupancy {
        backed: true,
        occurrences,
        start,
        end,
    }
}

fn lcs_matches(path: &[TrackKey], events: &[Occurrence]) -> Vec<Occurrence> {
    let mut dp = vec![vec![0usize; events.len() + 1]; path.len() + 1];
    for (i, key) in path.iter().enumerate() {
        for (j, (_, other)) in events.iter().enumerate() {
            dp[i + 1][j + 1] = if key == other {
                dp[i][j] + 1
            } else {
                dp[i][j + 1].max(dp[i + 1][j])
            };
        }
    }
    let (mut i, mut j) = (path.len(), events.len());
    let mut matched = vec![];
    while i > 0 && j > 0 {
        if path[i - 1] == events[j - 1].1 {
            matched.push(events[j - 1].clone());
            i -= 1;
            j -= 1;
        } else if dp[i - 1][j] >= dp[i][j - 1] {
            i -= 1;
        } else {
            j -= 1;
        }
    }
    matched.reverse();
    matched
}

fn match_candidate(path: &[TrackKey], events: &[Occurrence]) -> (Vec<Occurrence>, bool) {
    let mut seen = HashSet::new();
    let path: Vec<_> = path
        .iter()
        .filter(|key| seen.insert((*key).clone()))
        .cloned()
        .collect();
    let matching = |ordered: &[TrackKey]| {
        let ranks: HashMap<_, _> = ordered.iter().enumerate().map(|(i, k)| (k, i)).collect();
        let mut relevant: Vec<_> = events
            .iter()
            .filter(|(_, k)| ranks.contains_key(k))
            .cloned()
            .collect();
        relevant.sort_by_key(|(t, k)| (*t, ranks[k]));
        lcs_matches(ordered, &relevant)
    };
    let forward = matching(&path);
    let reverse = matching(&path.iter().rev().cloned().collect::<Vec<_>>());
    if forward.len() >= reverse.len() {
        (forward, false)
    } else {
        (reverse, true)
    }
}

fn later_route_can_take_over(
    evidence: &[Occurrence],
    later: Moment,
    same_start: bool,
    shunting: bool,
) -> bool {
    let has_prior_evidence = evidence.iter().any(|(time, _)| *time <= later);
    if !has_prior_evidence {
        same_start
    } else {
        // An active shunting route whose earlier throat sections have released may have
        // shared throat sections taken over by a subsequent route only after movement;
        // wait: if it already has movement evidence before `later`, only allow shunting
        // display-end truncation if all evidenced sections before `later` are unaffected.
        let _ = shunting;
        false
    }
}

fn route_signal_intervals_overlap(
    a_open: Moment,
    a_close: Option<Moment>,
    b_open: Moment,
    b_close: Option<Moment>,
) -> bool {
    a_close.is_none_or(|end| b_open < end) && b_close.is_none_or(|end| a_open < end)
}

fn route_evidence_order_is_causal(upstream: &[Occurrence], downstream: &[Occurrence]) -> bool {
    match (
        upstream.iter().map(|e| e.0).min(),
        downstream.iter().map(|e| e.0).max(),
    ) {
        (None, None) => true,
        (None, Some(_)) => false,
        (Some(_), None) => true,
        (Some(a), Some(b)) => b >= a,
    }
}

fn shunting_route_end_time(
    terminal: Option<&Occurrence>,
    preceding: &[Occurrence],
    normal: &HashMap<TrackKey, Vec<Moment>>,
) -> Option<Moment> {
    let mut end = terminal?.0;
    for (occupied, key) in preceding {
        let clear = normal.get(key)?.iter().find(|time| **time > *occupied)?;
        end = end.max(*clear);
    }
    Some(end)
}

#[derive(Clone, Debug)]
struct Attempt {
    signal: usize,
    frame: usize,
    opened: Moment,
    closed: Option<Moment>,
    closed_frame: Option<usize>,
    next_open: Option<Moment>,
    raw: i64,
    initial: bool,
}

#[derive(Clone, Debug)]
struct ElementItem {
    kind: String,
    code: String,
    name: String,
    role: String,
    required: String,
    evidence: String,
}

#[derive(Clone, Debug)]
struct RouteRecord {
    row: Value,
    attempt: Attempt,
    continuations: HashSet<String>,
    candidate_count: usize,
    tied: bool,
    path: Vec<TrackKey>,
    edges: Vec<usize>,
    approach: Vec<usize>,
    evidence: Vec<Occurrence>,
    bound: BoundOccupancy,
    endpoints: Vec<String>,
    bumper_endpoint: Option<(String, String)>,
    passed: Vec<String>,
    shunting: bool,
    entry: bool,
    departure: bool,
    complete_elements: Vec<ElementItem>,
    interruption: Option<Box<interruptions::Finding>>,
}

fn key_for(edge: &Edge, station: &str) -> TrackKey {
    let prefix = code_field(&edge.code).unwrap_or(station);
    (prefix.to_string(), edge.name.clone())
}

fn path_nodes(topo: &Topology, signal: &Signal, path: &[usize]) -> Vec<String> {
    let Some(first) = path.first().map(|i| &topo.edges[*i]) else {
        return vec![];
    };
    let start = signal
        .nodes
        .iter()
        .find(|(node, forward)| {
            if *forward {
                first.a == *node
            } else {
                first.b == *node
            }
        })
        .map(|(node, _)| node.clone())
        .unwrap_or_else(|| {
            if topo.edges.get(path.get(1).copied().unwrap_or(usize::MAX)).is_some_and(|second| {
                first.a == second.a || first.a == second.b
            }) {
                first.b.clone()
            } else {
                first.a.clone()
            }
        });
    let mut nodes = vec![start];
    for index in path {
        let edge = &topo.edges[*index];
        let current = nodes.last().unwrap();
        nodes.push(if edge.a == *current {
            edge.b.clone()
        } else {
            edge.a.clone()
        });
    }
    nodes
}

fn signal_open_state(v: i64, source: Option<&str>) -> Option<bool> {
    if source == Some("yd") {
        match v {
            3 => Some(true),
            4 => Some(false),
            _ => None,
        }
    } else if [1, 4, 8, 14].contains(&v) {
        Some(false)
    } else if [2, 3, 5, 6, 7, 9, 10, 11, 12, 13].contains(&v) {
        Some(true)
    } else {
        None
    }
}

fn code_field(code: &str) -> Option<&str> {
    code.get(..9)
        .filter(|s| s.chars().all(|c| c.is_ascii_digit()))
}

fn yards_compatible(actual: &str, expected: &str, unique_in_station: bool) -> bool {
    if actual == expected {
        return true;
    }
    unique_in_station
        && actual.len() >= 9
        && expected.len() >= 9
        && actual[..7] == expected[..7]
        && (&actual[7..9] == "00" || &expected[7..9] == "00")
}

struct RouteStates<'a> {
    open: HashSet<*const Signal>,
    shunting_open: HashSet<*const Signal>,
    switches: HashMap<&'a str, i64>,
}

fn compute_confidence(evidence_len: usize, unique_tracks: usize, candidate_count: usize) -> &'static str {
    if evidence_len >= 2 && evidence_len * 2 >= unique_tracks.max(1) {
        "高"
    } else if evidence_len >= 1 || candidate_count == 1 {
        "中"
    } else {
        "低"
    }
}

fn build_segment_elements(
    topo: &Topology,
    station_code: &str,
    record: &RouteRecord,
    include_start_and_approach: bool,
) -> Vec<ElementItem> {
    let mut items = Vec::new();
    let signal = &topo.signals[record.attempt.signal];
    if include_start_and_approach {
        items.push(ElementItem {
            kind: "信号机".into(),
            code: signal.code.clone(),
            name: signal.name.clone(),
            role: "始端信号".into(),
            required: String::new(),
            evidence: record.row["open_time"].as_str().unwrap_or_default().to_owned(),
        });
        for &index in &record.approach {
            let edge = &topo.edges[index];
            if edge.is_link {
                continue;
            }
            items.push(ElementItem {
                kind: "轨道电路".into(),
                code: edge.code.clone(),
                name: edge.name.clone(),
                role: "始端信号外方接近区段".into(),
                required: String::new(),
                evidence: String::new(),
            });
        }
    } else {
        items.push(ElementItem {
            kind: "信号机".into(),
            code: signal.code.clone(),
            name: signal.name.clone(),
            role: "同批开放中间信号".into(),
            required: String::new(),
            evidence: record.row["open_time"].as_str().unwrap_or_default().to_owned(),
        });
    }

    for via_code in &record.passed {
        let name = topo
            .signals
            .iter()
            .find(|s| s.code == *via_code)
            .map(|s| s.name.as_str())
            .unwrap_or(via_code);
        items.push(ElementItem {
            kind: "信号机".into(),
            code: via_code.clone(),
            name: name.to_owned(),
            role: "同批开放中间信号".into(),
            required: String::new(),
            evidence: String::new(),
        });
    }

    let mut switch_seen = HashSet::new();
    for &index in &record.edges {
        let edge = &topo.edges[index];
        if edge.is_link {
            continue;
        }
        items.push(ElementItem {
            kind: "轨道电路".into(),
            code: edge.code.clone(),
            name: edge.name.clone(),
            role: "进路路径".into(),
            required: String::new(),
            evidence: String::new(),
        });
        let key = key_for(edge, station_code);
        if let Some((ev_time, _)) = record.evidence.iter().find(|(_, k)| *k == key) {
            items.push(ElementItem {
                kind: "轨道电路".into(),
                code: edge.code.clone(),
                name: edge.name.clone(),
                role: "占用证据".into(),
                required: String::new(),
                evidence: format_moment(Some(*ev_time)),
            });
        }
        for (sw_code, &state) in &edge.requirements {
            if switch_seen.insert(sw_code.clone()) {
                items.push(ElementItem {
                    kind: "道岔".into(),
                    code: sw_code.clone(),
                    name: topo.switch_names.get(sw_code).unwrap_or(sw_code).clone(),
                    role: "道岔条件".into(),
                    required: switch_label(state).to_owned(),
                    evidence: String::new(),
                });
            }
        }
    }

    items
}

fn append_terminal_elements(topo: &Topology, last_segment: &RouteRecord, items: &mut Vec<ElementItem>) {
    if let Some((ref bcode, ref bname)) = last_segment.bumper_endpoint {
        items.push(ElementItem {
            kind: "土挡".into(),
            code: bcode.clone(),
            name: bname.clone(),
            role: "终端土挡".into(),
            required: String::new(),
            evidence: String::new(),
        });
        return;
    }
    for code in &last_segment.endpoints {
        let sig = topo.signals.iter().find(|s| s.code == *code);
        let name = sig.map(|s| s.name.as_str()).unwrap_or(code);
        let role = if sig.is_some_and(|s| s.function == 1) {
            "终端站界信号"
        } else {
            "终端信号"
        };
        items.push(ElementItem {
            kind: "信号机".into(),
            code: code.clone(),
            name: name.to_owned(),
            role: role.into(),
            required: String::new(),
            evidence: String::new(),
        });
    }
}

fn analyze_routes(
    options: &AnalysisOptions,
    result: &mut AnalysisResult,
    loaded_topo: Option<Topology>,
) -> Result<()> {
    let headers = [
        "route_id",
        "route_sequence",
        "station_code",
        "station_name",
        "signal_source",
        "open_signal_aspect",
        "route_mode",
        "open_signal",
        "open_signal_code",
        "approach_track_circuits",
        "approach_track_circuit_codes",
        "open_time",
        "close_time",
        "end_signals",
        "end_signal_codes",
        "end_flags",
        "end_reason",
        "via_signals",
        "via_signal_codes",
        "signal_chain",
        "signal_chain_codes",
        "track_circuits",
        "track_circuit_codes",
        "required_switches",
        "required_switch_codes",
        "occupied_sequence",
        "evidence_track_codes",
        "evidence_times",
        "matched_occupancy_count",
        "candidate_count",
        "route_kind",
        "confidence",
        "notes",
        "route_set_start_time",
        "route_before_time",
        "route_full_open_time",
        "route_after_time",
        "route_release_start_time",
        "route_end_time",
        "route_group_signal_count",
        "route_full_open_signal_count",
        "complete_route_id",
        "complete_route_ids",
        "complete_route_set_start_time",
        "complete_route_full_open_time",
        "complete_route_release_start_time",
        "complete_route_end_time",
        "complete_route_group_signal_count",
        "complete_end_signals",
        "complete_end_signal_codes",
        "complete_signal_chain",
        "complete_track_circuits",
        "complete_track_circuit_codes",
        "complete_signal_chain_codes",
        "complete_required_switches",
        "complete_required_switch_codes",
        "complete_evidence_track_codes",
        "complete_evidence_times",
        "complete_end_reason",
        "complete_route_segment_count",
        "prediction_track_circuits",
        "verification_result",
    ];
    let mut output = csv::Writer::from_path(options.output_dir.join("route_events.csv"))?;
    output.write_record(headers)?;
    let mut elements = csv::Writer::from_path(options.output_dir.join("route_element_index.csv"))?;
    elements.write_record([
        "route_id",
        "station_code",
        "station_name",
        "open_time",
        "route_kind",
        "confidence",
        "element_type",
        "element_code",
        "element_name",
        "role",
        "required_state",
        "evidence_time",
    ])?;

    let has_supported_frames = result.frames.metadata.iter().any(|f| {
        matches!(
            f["sourceFormat"].as_str(),
            Some("tdcs" | "yd" | "signal_api" | "record" | "whole_pack_hex")
        )
    });
    if !has_supported_frames || result.devices.is_empty() {
        result.summary["routeAnalysisAvailable"] = json!(false);
        output.flush()?;
        elements.flush()?;
        return Ok(());
    }
    if options.map_path.is_none() {
        result.summary["routeAnalysisAvailable"] = json!(false);
        result.summary["routeLimitation"] = json!("进路分析需要站场地图拓扑");
        output.flush()?;
        elements.flush()?;
        return Ok(());
    }
    if options.station_code.is_empty() {
        bail!("进路拓扑分析需要站码");
    }
    let mut topo = match loaded_topo {
        Some(t) => t,
        None => Topology::load(options.map_path.as_ref().unwrap(), &options.station_code)?,
    };

    for device in result.devices.iter().filter(|d| d["kind"] == "signal") {
        let Some(name) = device["name"].as_str() else {
            continue;
        };
        let station = device["station"].as_str().filter(|s| s.len() >= 9 && !s.ends_with("00"));
        if !topo.signals.iter().any(|signal| {
            (signal.name == name || signal.code == name)
                && station.is_none_or(|s| code_field(&signal.code).is_none_or(|field| field == s))
        }) {
            topo.signals.push(Signal {
                code: String::new(),
                name: name.into(),
                function: 0,
                attach: 0,
                nodes: vec![],
            });
        }
    }

    let fields: HashSet<_> = result
        .devices
        .iter()
        .filter_map(|d| d["station"].as_str())
        .collect();
    let default_yard = (fields.len() == 1).then(|| *fields.iter().next().unwrap());
    let rows = infer_routes_with_yard(&topo, options, &result.frames, default_yard)?;

    for record in &rows {
        output.write_record(headers.iter().map(|key| match &record.row[*key] {
            Value::String(v) => v.clone(),
            Value::Null => String::new(),
            v => v.to_string(),
        }))?;
        let row = &record.row;
        let route_id = row["route_id"].as_str().unwrap_or_default();
        let st_code = row["station_code"].as_str().unwrap_or(&options.station_code);
        let st_name = row["station_name"].as_str().unwrap_or(&topo.station_name);
        let open_time = row["open_time"].as_str().unwrap_or_default();
        let route_kind = row["route_kind"].as_str().unwrap_or_default();
        let confidence = row["confidence"].as_str().unwrap_or_default();
        let end_cutoff = moment(
            row["complete_route_end_time"]
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| row["route_end_time"].as_str().unwrap_or_default()),
        );

        let mut seen_el = HashSet::new();
        for item in &record.complete_elements {
            if !item.evidence.is_empty() && item.role == "占用证据" {
                if let (Some(ev_t), Some(end_t)) = (moment(&item.evidence), end_cutoff) {
                    if ev_t > end_t {
                        continue;
                    }
                }
            }
            let sig = (
                item.kind.as_str(),
                item.code.as_str(),
                item.name.as_str(),
                item.role.as_str(),
                item.evidence.as_str(),
            );
            if !seen_el.insert(sig) {
                continue;
            }
            elements.write_record([
                route_id,
                st_code,
                st_name,
                open_time,
                route_kind,
                confidence,
                &item.kind,
                &item.code,
                &item.name,
                &item.role,
                &item.required,
                &item.evidence,
            ])?;
        }
    }
    output.flush()?;
    elements.flush()?;
    export_route_diagnostics(options, result, &topo, &rows)?;
    let actual = rows
        .iter()
        .filter(|r| r.row["route_kind"] == "实际走行进路")
        .count();
    result.summary["routes"] = json!(rows.len());
    result.summary["actualRoutes"] = json!(actual);
    result.summary["candidateRoutes"] = json!(rows
        .iter()
        .filter(|r| r.row["route_kind"] == "候选进路")
        .count());
    result.summary["unresolvedRoutes"] = json!(rows
        .iter()
        .filter(|r| r.row["route_kind"] == "未解析" || r.row["route_kind"] == "未决进路候选")
        .count());
    result.summary["limitation"] = json!(
        "已完成设备回放、跨场物理补连、土挡终点、锁闭周期、走行核对及完整进路生命周期求解"
    );
    result.summary["routeAnalysisAvailable"] = json!(true);
    result.summary["routeLimitation"] = json!(
        "支持同场5秒级联归并、跨场/分段完整进路串联、有车线既有占用隔离及调车/列车差异化解锁边界"
    );
    let public_rows: Vec<_> = rows.iter().map(|r| &r.row).collect();
    crate::write_json(&options.output_dir.join("routes.json"), &public_rows, true)?;
    attach_route_ids(&mut result.frames, &rows);
    Ok(())
}

fn attach_route_ids(frames: &mut Frames, rows: &[RouteRecord]) {
    let times: Vec<_> = frames
        .metadata
        .iter_mut()
        .enumerate()
        .filter_map(|(index, frame)| {
            let t = frame["time"].as_str().and_then(moment)?;
            frame["routeIds"] = Value::Null;
            Some((t, index))
        })
        .collect();
    let sorted = times.is_sorted();
    for r in rows {
        if !r.row["route_id"].is_string() {
            continue;
        }
        let start = moment(
            r.row["complete_route_set_start_time"]
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| r.row["route_set_start_time"].as_str().unwrap_or_default()),
        )
        .unwrap_or(r.attempt.opened);
        let end = moment(
            r.row["complete_route_end_time"]
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| r.row["route_end_time"].as_str().unwrap_or_default()),
        );
        if sorted {
            let first = times.partition_point(|&(t, _)| t < start);
            let last = times.partition_point(|&(t, _)| end.is_none_or(|end| t <= end));
            if first < last {
                frames
                    .routes
                    .add_range(&r.row["route_id"], times[first].1, times[last - 1].1 + 1);
            }
        } else {
            let indices = times
                .iter()
                .filter_map(|&(t, i)| (start <= t && end.is_none_or(|end| t <= end)).then_some(i));
            frames.routes.add(&r.row["route_id"], indices);
        }
    }
}

struct SnapshotLookup<'a> {
    identities: Vec<&'a Series<DeviceState>>,
    bare: Option<&'a Series<DeviceState>>,
    yard: Option<String>,
    unique_in_station: bool,
}

impl<'a> SnapshotLookup<'a> {
    fn new(
        code: &str,
        kind: &str,
        names: &[&str],
        unique_in_station: bool,
        data: &'a Frames,
    ) -> Self {
        let mut keys = Vec::new();
        if !code.is_empty() {
            keys.push(format!("{kind}:{code}"));
            let mut candidates = vec![code];
            for &n in names {
                if !n.is_empty() && !candidates.contains(&n) {
                    candidates.push(n);
                }
            }
            for actual_name in candidates {
                for end in (1..=code.len())
                    .rev()
                    .filter(|&end| code.is_char_boundary(end))
                {
                    keys.push(format!("{kind}:{}|{actual_name}", &code[..end]));
                }
                if unique_in_station && code.len() >= 7 {
                    keys.push(format!("{kind}:{}00|{actual_name}", &code[..7]));
                }
            }
        }
        let mut identities: Vec<&'a Series<DeviceState>> = Vec::new();
        for key in &keys {
            if let Some(series) = data.states.get(key) {
                if !identities.iter().any(|&s| std::ptr::eq(s, series)) {
                    identities.push(series);
                }
            }
        }
        let bare = names
            .iter()
            .find_map(|name| data.states.get(&format!("{kind}:{name}")));
        Self {
            identities,
            bare,
            yard: code_field(code).map(str::to_owned),
            unique_in_station,
        }
    }

    fn sample(&self, index: usize, station: Option<&str>) -> Option<DeviceState> {
        for series in &self.identities {
            if let Some(value) = series.at(index).filter(|s| s.code.is_some()) {
                return Some(value);
            }
        }
        if let (Some(actual), Some(expected)) =
            (station.filter(|s| s.len() >= 9), self.yard.as_deref())
        {
            if !yards_compatible(actual, expected, self.unique_in_station) {
                return None;
            }
        }
        self.bare?.at(index)
    }

    fn get(&self, index: usize, station: Option<&str>) -> Option<i64> {
        self.sample(index, station)?.code
    }
}

struct SwitchLookup<'a> {
    primary: SnapshotLookup<'a>,
    companion: Option<SnapshotLookup<'a>>,
}

impl<'a> SwitchLookup<'a> {
    fn get(&self, index: usize, station: Option<&str>) -> Option<i64> {
        let primary = self.primary.get(index, station);
        if let Some(v) = primary.filter(|v| matches!(v, 2 | 3 | 4)) {
            return Some(v);
        }
        self.companion
            .as_ref()
            .and_then(|comp| comp.get(index, station))
            .filter(|v| matches!(v, 2 | 3 | 4))
            .or(primary)
    }
}

#[derive(Hash, PartialEq, Eq)]
struct CandidateKey {
    signal: usize,
    shunting: bool,
    open_signals: Vec<u8>,
    switches: Vec<Option<i64>>,
    continuations: Vec<String>,
}

#[derive(Default)]
struct CandidateCache {
    entries: HashMap<CandidateKey, Vec<Vec<usize>>>,
}

impl CandidateCache {
    fn get_or_search(
        &mut self,
        key: CandidateKey,
        search: impl FnOnce() -> Vec<Vec<usize>>,
    ) -> Vec<Vec<usize>> {
        if let Some(paths) = self.entries.get(&key) {
            return paths.clone();
        }
        let paths = search();
        if self.entries.len() >= 64 {
            self.entries.clear();
        }
        self.entries.insert(key, paths.clone());
        paths
    }
}

fn frame_station_code<'a>(frame: &'a Value, default_yard: Option<&'a str>) -> Option<&'a str> {
    if frame["stationCode"].is_null() {
        default_yard
    } else {
        frame["stationCode"].as_str()
    }
}

fn infer_routes_with_yard(
    topo: &Topology,
    options: &AnalysisOptions,
    data: &Frames,
    default_yard: Option<&str>,
) -> Result<Vec<RouteRecord>> {
    let frames = &data.metadata;
    let times: Vec<_> = frames
        .iter()
        .map(|frame| frame["time"].as_str().and_then(moment))
        .collect();
    let mut scoped = vec![false; frames.len()];
    for (id, series) in &data.states {
        if id.contains('|') {
            for (start, end, _) in series.intervals() {
                scoped[start..end].fill(true);
            }
        }
    }
    let frame_yards: Vec<_> = frames
        .iter()
        .enumerate()
        .map(|(i, frame)| {
            if scoped[i] {
                None
            } else {
                frame_station_code(frame, default_yard)
                    .or_else(|| frame["station"].as_str())
                    .filter(|s| s.len() >= 9)
            }
        })
        .collect();

    // Count per-station name uniqueness so merged `xxxxxx00` feeds only bind unambiguous names.
    let mut sig_name_counts: HashMap<&str, usize> = HashMap::new();
    for s in &topo.signals {
        if !s.code.is_empty() && !s.name.is_empty() {
            *sig_name_counts.entry(s.name.as_str()).or_insert(0) += 1;
        }
    }
    let mut sw_name_counts: HashMap<&str, usize> = HashMap::new();
    for n in topo.switch_names.values() {
        if !n.is_empty() {
            *sw_name_counts.entry(n.as_str()).or_insert(0) += 1;
        }
    }
    let mut tc_name_yards: HashMap<&str, HashSet<&str>> = HashMap::new();
    for e in &topo.edges {
        if !e.is_link && !e.name.is_empty() {
            if let Some(y) = code_field(&e.code) {
                tc_name_yards.entry(e.name.as_str()).or_default().insert(y);
            }
        }
    }

    let matches = |i: usize, code: &str, unique: bool| match (frame_yards[i], code_field(code)) {
        (Some(actual), Some(expected)) => yards_compatible(actual, expected, unique),
        _ => true,
    };

    let signal_lookups: Vec<_> = topo
        .signals
        .iter()
        .map(|signal| {
            let unique = sig_name_counts.get(signal.name.as_str()).copied().unwrap_or(0) <= 1;
            SnapshotLookup::new(&signal.code, "signal", &[signal.name.as_str()], unique, data)
        })
        .collect();

    let switch_codes: std::collections::BTreeSet<_> = topo
        .edges
        .iter()
        .filter(|e| !e.is_link)
        .flat_map(|edge| edge.requirements.keys())
        .collect();
    let switch_lookups: Vec<_> = switch_codes
        .iter()
        .copied()
        .map(|code| {
            let name = topo.switch_names.get(code).map(String::as_str).unwrap_or(code.as_str());
            let unique = sw_name_counts.get(name).copied().unwrap_or(0) <= 1;
            let primary = SnapshotLookup::new(code, "switch", &[name], unique, data);
            let companion = topo.double_slip_companions.get(code).map(|comp| {
                let comp_name = topo
                    .switch_names
                    .get(comp)
                    .map(String::as_str)
                    .unwrap_or(comp.as_str());
                let comp_unique = sw_name_counts.get(comp_name).copied().unwrap_or(0) <= 1;
                SnapshotLookup::new(comp, "switch", &[comp_name], comp_unique, data)
            });
            SwitchLookup { primary, companion }
        })
        .collect();

    let mut candidate_cache = CandidateCache::default();
    let mut changes: TrackChanges = HashMap::new();
    let mut traces = HashMap::new();
    for edge in &topo.edges {
        if edge.is_link {
            continue;
        }
        let key = key_for(edge, &options.station_code);
        if changes.contains_key(&key) {
            continue;
        }
        let mut history = vec![];
        let mut trace = interruptions::Trace::default();
        let mut previous = None;
        let unique = tc_name_yards
            .get(edge.name.as_str())
            .is_none_or(|ys| ys.len() <= 1);
        let mut names = vec![edge.name.as_str()];
        if let Some(alias) = edge.alias_name.as_deref() {
            names.push(alias);
        }
        let lookup = SnapshotLookup::new(&edge.code, "track", &names, unique, data);
        for (i, time) in times.iter().enumerate() {
            if !matches(i, &edge.code, unique) {
                continue;
            }
            let Some(time) = *time else { continue };
            let sample = lookup.sample(i, None);
            trace.observe(i, time, sample);
            if let Some(value) = sample.and_then(|s| s.code) {
                if previous != Some(value) {
                    history.push((time, value));
                    previous = Some(value);
                }
            }
        }
        traces.insert(key.clone(), trace);
        changes.insert(key, history);
    }

    let mut normal = HashMap::new();
    let mut occupied = vec![];
    for (key, history) in &changes {
        normal.insert(
            key.clone(),
            history
                .iter()
                .filter(|(_, v)| *v == 0)
                .map(|(t, _)| *t)
                .collect::<Vec<_>>(),
        );
        occupied.extend(
            history
                .iter()
                .enumerate()
                .filter(|(i, (_, v))| *i > 0 && *v == 1)
                .map(|(_, (t, _))| (*t, key.clone())),
        );
    }
    occupied.sort();

    let mut attempts: Vec<Attempt> = vec![];
    for (si, signal) in topo.signals.iter().enumerate() {
        let unique = sig_name_counts.get(signal.name.as_str()).copied().unwrap_or(0) <= 1;
        let mut pending = None;
        let mut previous = None;
        let mut continuous = false;
        for (i, frame) in frames.iter().enumerate() {
            if !matches(i, &signal.code, unique) {
                continue;
            }
            let Some(time) = times[i] else {
                continue;
            };
            let sample = signal_lookups[si].sample(i, None);
            let Some(raw) = sample.and_then(|s| s.code) else {
                continuous = false;
                continue;
            };
            let Some(state) = signal_open_state(raw, frame["sourceFormat"].as_str()) else {
                continuous = false;
                continue;
            };
            let known = sample.is_some_and(|s| !s.conflict);
            if state && previous != Some(true) {
                // Attempts are still grouped by signal here, including openings
                // that will later be folded into a cascade or a complete route.
                if let Some(prior) = attempts.last_mut().filter(|a| a.signal == si) {
                    prior.next_open = Some(time);
                }
                pending = Some(attempts.len());
                continuous = known;
                attempts.push(Attempt {
                    signal: si,
                    frame: i,
                    opened: time,
                    closed: None,
                    closed_frame: None,
                    next_open: None,
                    raw,
                    initial: previous.is_none(),
                });
            } else if !state {
                if let Some(pending) = pending.take() {
                    attempts[pending].closed = Some(time);
                    attempts[pending].closed_frame = (continuous && known).then_some(i);
                }
            } else {
                continuous &= known;
            }
            previous = Some(state);
        }
    }
    attempts.sort_by_key(|a| a.opened);

    let mut signals_by_node: HashMap<&str, Vec<&Signal>> = HashMap::new();
    for signal in &topo.signals {
        if signal.code.is_empty() {
            continue;
        }
        let mut seen = HashSet::new();
        for (node, _) in &signal.nodes {
            if seen.insert(node.as_str()) {
                signals_by_node.entry(node.as_str()).or_default().push(signal);
            }
        }
    }

    let mut records = vec![];
    for (ai, attempt) in attempts.iter().enumerate() {
        let signal = &topo.signals[attempt.signal];
        let frame = &frames[attempt.frame];
        let source_fmt = frame["sourceFormat"].as_str();
        let shunting = is_shunting_open_signal(signal, Some(attempt.raw), source_fmt);
        let entry = signal.function == 1 && !shunting;
        let departure = !shunting
            && (signal.attach == 1 || [2, 3].contains(&signal.function))
            && is_open(Some(attempt.raw), source_fmt);
        let station = frame_station_code(frame, default_yard);
        let start_yard = code_field(&signal.code);

        // Cascading signals opened within one interlocking command belong to the same yard,
        // remain open at `attempt.opened`, and open within 5s steps from terminal towards start
        // (including simultaneous same-frame openings regardless of SQLite signal ordering).
        let mut eligible: Vec<&Attempt> = attempts
            .iter()
            .enumerate()
            .filter(|&(idx, other)| {
                idx != ai
                    && other.signal != attempt.signal
                    && other.opened <= attempt.opened
                    && other.closed.is_none_or(|end| end > attempt.opened)
            })
            .map(|(_, other)| other)
            .collect();
        eligible.sort_by_key(|a| std::cmp::Reverse(a.opened));
        let mut continuations = HashSet::new();
        let mut frontier = attempt.opened;
        for earlier in eligible {
            let earlier_sig = &topo.signals[earlier.signal];
            if earlier_sig.code.is_empty() {
                continue;
            }
            if start_yard.is_some()
                && code_field(&earlier_sig.code).is_some()
                && start_yard != code_field(&earlier_sig.code)
            {
                continue;
            }
            if frontier - earlier.opened > 5000 {
                break;
            }
            let earlier_fmt = frames[earlier.frame]["sourceFormat"].as_str();
            let earlier_shunt = is_shunting_open_signal(earlier_sig, Some(earlier.raw), earlier_fmt);
            if earlier_shunt == shunting {
                continuations.insert(earlier_sig.code.clone());
                frontier = earlier.opened;
            }
        }
        let mut continuation_key: Vec<_> = continuations.iter().cloned().collect();
        continuation_key.sort();

        let signal_states: Vec<u8> = topo
            .signals
            .iter()
            .zip(&signal_lookups)
            .map(|(sig, lookup)| {
                let raw = lookup.get(attempt.frame, station);
                if !is_open(raw, source_fmt) {
                    0
                } else if is_shunting_open_signal(sig, raw, source_fmt) {
                    2
                } else {
                    1
                }
            })
            .collect();
        let switch_states: Vec<Option<i64>> = switch_lookups
            .iter()
            .map(|lookup| lookup.get(attempt.frame, station))
            .collect();

        let route_states = RouteStates {
            open: topo
                .signals
                .iter()
                .zip(&signal_states)
                .filter_map(|(s, &st)| (st != 0).then_some(std::ptr::from_ref(s)))
                .collect(),
            shunting_open: topo
                .signals
                .iter()
                .zip(&signal_states)
                .filter_map(|(s, &st)| (st == 2).then_some(std::ptr::from_ref(s)))
                .collect(),
            switches: switch_codes
                .iter()
                .zip(&switch_states)
                .filter_map(|(code, &position)| Some((code.as_str(), position?)))
                .collect(),
        };

        let cache_key = CandidateKey {
            signal: attempt.signal,
            shunting,
            open_signals: signal_states,
            switches: switch_states,
            continuations: continuation_key,
        };
        let candidates = candidate_cache.get_or_search(cache_key, || {
            topo.candidates_for(
                signal,
                &route_states,
                shunting,
                &continuations,
                true,
                &options.tuning,
            )
        });

        let from = occupied.partition_point(|(time, _)| *time < attempt.opened);
        let until = attempt.closed.unwrap_or(attempt.opened) + options.tuning.route_window * 1000;
        let to = occupied
            .partition_point(|(time, _)| *time <= until)
            .max(from);
        let fallback = &occupied[from..to];

        let mut scored = vec![];
        for path in &candidates {
            let keys = path
                .iter()
                .filter_map(|&i| {
                    let e = &topo.edges[i];
                    (!e.is_link && !e.name.is_empty()).then(|| key_for(e, &options.station_code))
                })
                .collect::<Vec<_>>();
            let mut bound = state_bound_candidate_occupancy(&keys, attempt.opened, &changes);
            if bound.start.is_some_and(|start| {
                attempts[..ai]
                    .iter()
                    .rev()
                    .find(|a| a.signal == attempt.signal)
                    .is_some_and(|a| start <= a.opened)
            }) {
                bound.start = Some(attempt.opened);
            }
            let available = if bound.backed {
                &bound.occurrences
            } else {
                fallback
            };
            let (evidence, reverse) = match_candidate(&keys, available);
            let cand_nodes = path_nodes(topo, signal, path);
            let mut via_count = 0usize;
            for step in 1..cand_nodes.len().saturating_sub(1) {
                let node = &cand_nodes[step];
                let incoming = &topo.edges[path[step - 1]];
                for (s, _) in topo.facing_signals(&signals_by_node, signal, node, incoming) {
                    if route_states.open.contains(&std::ptr::from_ref(s))
                        && Topology::is_continuation_via(s, shunting, &continuations, &route_states)
                    {
                        via_count += 1;
                    }
                }
            }
            scored.push((
                evidence.len(),
                bound.backed,
                via_count,
                keys.len(),
                path.clone(),
                keys,
                evidence,
                reverse,
                bound,
            ));
        }
        scored.sort_by_key(|r| {
            (
                std::cmp::Reverse(r.0),
                std::cmp::Reverse(r.1),
                std::cmp::Reverse(r.2),
                r.3,
            )
        });
        let best = scored.first();
        let tied = scored.get(1).is_some_and(|other| {
            best.is_some_and(|best| {
                best.0 == other.0
                    && best.1 == other.1
                    && best.2 == other.2
                    && best.3 == other.3
                    && best.5 != other.5
            })
        });
        let (path, keys, evidence, reverse, bound) = best
            .map(|b| (b.4.clone(), b.5.clone(), b.6.clone(), b.7, b.8.clone()))
            .unwrap_or_default();

        let nodes = path_nodes(topo, signal, &path);
        let endpoints = if let (Some(term_node), Some(&last_idx)) = (nodes.last(), path.last()) {
            let (_, eps, _) = topo.classify_arrival_node(
                &signals_by_node,
                signal,
                term_node,
                &topo.edges[last_idx],
                shunting,
                &continuations,
                &route_states,
            );
            eps
        } else {
            vec![]
        };

        let bumper_endpoint = if endpoints.is_empty() {
            topo.last_real_edge(&path)
                .and_then(|(idx, _)| topo.bumper_by_edge.get(&idx).cloned())
        } else {
            None
        };

        // Ordered intermediate cascading signals strictly before the terminal node,
        // facing the movement direction.
        let mut passed = Vec::new();
        for step in 1..nodes.len().saturating_sub(1) {
            let node = &nodes[step];
            let incoming = &topo.edges[path[step - 1]];
            for (s, _) in topo.facing_signals(&signals_by_node, signal, node, incoming) {
                if route_states.open.contains(&std::ptr::from_ref(s))
                    && Topology::is_continuation_via(s, shunting, &continuations, &route_states)
                    && !passed.contains(&s.code)
                {
                    passed.push(s.code.clone());
                }
            }
        }

        let through = entry && !passed.is_empty() && endpoints.is_empty();
        let mode = if shunting {
            "调车"
        } else if through {
            "列车通过"
        } else if entry {
            "列车进站"
        } else if departure {
            "列车出站"
        } else {
            "未确定"
        };
        let kind = if keys.is_empty() {
            "未解析"
        } else if tied {
            "未决进路候选"
        } else if evidence.is_empty() {
            "候选进路"
        } else {
            "实际走行进路"
        };
        let unique_tracks = keys.iter().collect::<HashSet<_>>().len();
        let confidence = compute_confidence(evidence.len(), unique_tracks, candidates.len());

        use sha2::{Digest, Sha256};
        let route_station = code_field(&signal.code)
            .or_else(|| frame_station_code(frame, default_yard).filter(|s| s.len() >= 9))
            .unwrap_or(&options.station_code);
        let route_station_name = topo.display_station_name(route_station);
        let identity = format!(
            "{}|{}|{}",
            route_station,
            signal.name,
            format_moment(Some(attempt.opened))
        );
        let digest = Sha256::digest(identity.as_bytes());
        let hash = digest
            .iter()
            .take(8)
            .map(|b| format!("{b:02X}"))
            .collect::<String>();
        let id = format!("RT-{route_station}-{hash}");

        let mut requirements = BTreeMap::new();
        for &index in &path {
            if !topo.edges[index].is_link {
                requirements.extend(topo.edges[index].requirements.clone());
            }
        }
        let approach = topo.approach(signal, &route_states);
        let names = keys
            .iter()
            .map(|(_, name)| name.clone())
            .collect::<Vec<_>>();
        let mut display_names = vec![];
        let mut display_codes = vec![];
        for &index in approach.iter().chain(&path) {
            let edge = &topo.edges[index];
            if edge.is_link {
                continue;
            }
            if !display_codes.contains(&edge.code) {
                display_codes.push(edge.code.clone());
                display_names.push(edge.name.clone());
            }
        }

        let (end_names, end_codes, end_flags, end_reason) =
            if let Some((ref bcode, ref bname)) = bumper_endpoint {
                (
                    vec![bname.clone()],
                    vec![bcode.clone()],
                    "土挡".to_owned(),
                    String::new(),
                )
            } else if !endpoints.is_empty() {
                let flags = endpoints
                    .iter()
                    .map(|code| {
                        if topo
                            .signals
                            .iter()
                            .any(|s| s.code == *code && s.function == 1)
                        {
                            "站界"
                        } else {
                            ""
                        }
                    })
                    .collect::<Vec<_>>();
                let flag_str = if flags.iter().any(|f| !f.is_empty()) {
                    flags.join(",")
                } else {
                    String::new()
                };
                (
                    endpoints
                        .iter()
                        .map(|code| {
                            topo.signals
                                .iter()
                                .find(|s| s.code == *code)
                                .map(|s| s.name.clone())
                                .unwrap_or_else(|| code.clone())
                        })
                        .collect(),
                    endpoints.clone(),
                    flag_str,
                    String::new(),
                )
            } else {
                (
                    vec![],
                    vec![],
                    String::new(),
                    if keys.is_empty() {
                        "地图未找到起始信号对应的可用拓扑路径".to_owned()
                    } else {
                        topo.unresolved_end_reason(
                            &signals_by_node,
                            signal,
                            &path,
                            shunting,
                            &route_states,
                        )
                    },
                )
            };

        let passed_names = passed
            .iter()
            .map(|code| {
                topo.signals
                    .iter()
                    .find(|s| s.code == *code)
                    .map(|s| s.name.clone())
                    .unwrap_or_else(|| code.clone())
            })
            .collect::<Vec<_>>();

        let mut notes = vec![format!(
            "占用匹配方向={}",
            if reverse { "反向" } else { "正向" }
        )];
        if bound.backed {
            notes.push("采用包含开放时刻的锁闭周期，无固定走行时间上限".into());
        } else {
            notes.push("路径锁闭状态不完整，采用信号关闭后时间窗兜底".into());
        }
        if path.iter().any(|&i| topo.edges[i].ambiguous) {
            notes.push("路径包含未解析道岔位置约束".into());
        }
        if attempt.initial {
            notes.push("日志首个观测状态已开放，开放时刻早于或等于观测起点".into());
        }
        if tied {
            notes.push("多个路径具有相同证据评分，保留未决".into());
        }

        let evidence_track_codes = path
            .iter()
            .filter(|&&i| {
                !topo.edges[i].is_link
                    && evidence
                        .iter()
                        .any(|(_, key)| *key == key_for(&topo.edges[i], &options.station_code))
            })
            .map(|&i| topo.edges[i].code.clone())
            .collect::<Vec<_>>();

        let mut row = json!({
            "route_id": id,
            "route_sequence": ai + 1,
            "station_code": route_station,
            "station_name": route_station_name,
            "signal_source": frame["sourceFormat"],
            "open_signal_aspect": attempt.raw,
            "route_mode": mode,
            "open_signal": signal.name,
            "open_signal_code": signal.code,
            "open_time": format_moment(Some(attempt.opened)),
            "close_time": format_moment(attempt.closed),
            "end_signals": end_names.join(","),
            "end_signal_codes": end_codes.join(","),
            "end_flags": end_flags,
            "end_reason": end_reason,
            "via_signals": passed_names.join(","),
            "via_signal_codes": passed.join(","),
            "approach_track_circuits": approach.iter().map(|i| topo.edges[*i].name.clone()).collect::<Vec<_>>().join("→"),
            "approach_track_circuit_codes": approach.iter().map(|i| topo.edges[*i].code.clone()).collect::<Vec<_>>().join(","),
            "track_circuits": display_names.join("→"),
            "track_circuit_codes": display_codes.join(","),
            "required_switch_codes": requirements.iter().map(|(c, v)| format!("{c}={v}")).collect::<Vec<_>>().join(","),
            "required_switches": requirements.iter().map(|(c, v)| format!("{}={}", topo.switch_names.get(c).unwrap_or(c), switch_label(*v))).collect::<Vec<_>>().join(","),
            "occupied_sequence": evidence.iter().map(|(_, (_, n))| n.clone()).collect::<Vec<_>>().join("→"),
            "evidence_times": evidence.iter().map(|(t, _)| format_moment(Some(*t))).collect::<Vec<_>>().join(","),
            "evidence_track_codes": evidence_track_codes.join(","),
            "matched_occupancy_count": evidence.len(),
            "candidate_count": candidates.len(),
            "route_kind": kind,
            "confidence": confidence,
            "notes": notes.join("; "),
            "prediction_track_circuits": names.join("→"),
            "verification_result": if kind == "实际走行进路" {
                "占用序列支持"
            } else if tied {
                "路径证据并列，未决"
            } else {
                "尚无实际走行证据"
            }
        });

        let mut chain = vec![signal.name.clone()];
        chain.extend(passed_names);
        if bumper_endpoint.is_none() {
            chain.extend(end_names);
        }
        row["signal_chain"] = json!(chain.join("→"));

        let mut codes = vec![signal.code.clone()];
        codes.extend(passed.clone());
        if bumper_endpoint.is_none() {
            codes.extend(endpoints.clone());
        }
        codes.retain(|c| !c.is_empty());
        row["signal_chain_codes"] = json!(codes.join(","));

        let mut record = RouteRecord {
            row,
            attempt: attempt.clone(),
            continuations,
            candidate_count: candidates.len(),
            tied,
            path: keys,
            edges: path,
            approach,
            evidence,
            bound,
            endpoints,
            bumper_endpoint,
            passed,
            shunting,
            entry,
            departure,
            complete_elements: vec![],
            interruption: None,
        };
        if !reverse {
            record.interruption = interruptions::detect(
                &record,
                topo,
                &traces,
                &signal_lookups[attempt.signal],
                data,
            )
            .map(Box::new);
        }
        records.push(record);
    }

    finalize_lifecycles(
        &mut records,
        &changes,
        &normal,
        topo,
        &options.station_code,
        options.tuning.route_window * 1000,
    );
    Ok(records)
}

fn finalize_lifecycles(
    records: &mut Vec<RouteRecord>,
    changes: &TrackChanges,
    normal: &HashMap<TrackKey, Vec<Moment>>,
    topo: &Topology,
    station_code: &str,
    route_window: Moment,
) {
    // 1. Group cascading intermediate signal openings belonging to one interlocking command,
    //    then immediately remove subordinate openings before lifecycle, takeover, and chaining.
    let snapshot = records.clone();
    let mut subordinate = HashSet::new();
    let mut grouped_children: Vec<Vec<RouteRecord>> = vec![Vec::new(); records.len()];

    for (i, parent) in snapshot.iter().enumerate() {
        if parent.passed.is_empty() {
            continue;
        }
        for passed_code in &parent.passed {
            if !parent.continuations.contains(passed_code) {
                continue;
            }
            let best_child = snapshot
                .iter()
                .enumerate()
                .filter(|(j, child)| {
                    *j != i
                        && child.shunting == parent.shunting
                        && topo.signals[child.attempt.signal].code == *passed_code
                        && child.attempt.opened <= parent.attempt.opened
                        && route_signal_intervals_overlap(
                            parent.attempt.opened,
                            parent.attempt.closed,
                            child.attempt.opened,
                            child.attempt.closed,
                        )
                        && !parent
                            .attempt
                            .closed
                            .zip(child.attempt.closed)
                            .is_some_and(|(p, c)| p > c)
                        && route_evidence_order_is_causal(&parent.evidence, &child.evidence)
                })
                .max_by_key(|(_, child)| child.attempt.opened);
            if let Some((j, child)) = best_child {
                grouped_children[i].push(child.clone());
                subordinate.insert(j);
            }
        }
    }

    let mut kept_records = Vec::with_capacity(records.len() - subordinate.len());
    let mut kept_groups = Vec::with_capacity(records.len() - subordinate.len());
    for (i, rec) in records.drain(..).enumerate() {
        if !subordinate.contains(&i) {
            kept_records.push(rec);
            kept_groups.push(std::mem::take(&mut grouped_children[i]));
        }
    }
    *records = kept_records;

    // 2. Compute basic-route lifecycle timestamps and differentiated release boundaries.
    for (record, children) in records.iter_mut().zip(&kept_groups) {
        if let Some(finding) = children
            .iter()
            .filter_map(|child| child.interruption.as_ref())
            .min_by_key(|finding| finding.frame)
            .filter(|child| {
                record.interruption.as_ref().is_none_or(|own| child.frame < own.frame)
            })
        {
            let mut finding = finding.clone();
            finding.segment_id = record.row["route_id"].as_str().unwrap_or_default().to_owned();
            record.interruption = Some(finding);
        }
        let mut intervals = vec![(record.attempt.opened, record.attempt.closed)];
        intervals.extend(children.iter().map(|c| (c.attempt.opened, c.attempt.closed)));

        let mut open_times: Vec<_> = intervals.iter().map(|(o, _)| *o).collect();
        open_times.sort();
        open_times.dedup();
        let (mut full, mut full_count) = (record.attempt.opened, 0usize);
        for time in open_times {
            let active = intervals
                .iter()
                .filter(|(o, c)| *o <= time && c.is_none_or(|c| time < c))
                .count();
            if active > full_count {
                full = time;
                full_count = active;
            }
        }

        let mut closes: Vec<_> = intervals.iter().filter_map(|(_, c)| *c).collect();
        closes.sort();
        let signal_end = closes.last().copied();
        let release = closes.iter().find(|time| **time >= full).copied();

        let state_end = std::iter::once(&record.bound)
            .chain(children.iter().map(|c| &c.bound))
            .filter_map(|b| b.end)
            .max();
        let state_start = std::iter::once(&record.bound)
            .chain(children.iter().map(|c| &c.bound))
            .filter_map(|b| b.start)
            .min()
            .unwrap_or_else(|| intervals.iter().map(|(o, _)| *o).min().unwrap_or(full));

        let actual = record.row["route_kind"] == "实际走行进路";
        let mut end = if actual { None } else { state_end };
        let mut observed = false;
        let mut notes = record.row["notes"].as_str().unwrap_or_default().to_owned();

        if actual && record.shunting && !record.path.is_empty() {
            let terminal = record.path.last().unwrap();
            let mut candidates = vec![];
            let mut complete = true;
            for key in &record.path {
                let history = changes.get(key).map(Vec::as_slice).unwrap_or_default();
                if key == terminal {
                    if let Some((t, _)) = history
                        .iter()
                        .find(|(t, v)| *t >= full && [1, 2].contains(v))
                    {
                        candidates.push(*t);
                    }
                    continue;
                }
                let at_open = history.iter().rposition(|(t, _)| *t <= full);
                let active = at_open
                    .filter(|i| [1, 2].contains(&history[*i].1))
                    .or_else(|| {
                        history
                            .iter()
                            .position(|(t, v)| *t >= full && [1, 2].contains(v))
                    });
                let clear = active.and_then(|i| {
                    history[i + 1..]
                        .iter()
                        .find(|(t, v)| *t >= full && *v == 0)
                        .map(|(t, _)| *t)
                });
                if let Some(clear) = clear {
                    candidates.push(clear);
                } else {
                    complete = false;
                    break;
                }
            }
            if complete {
                if let Some(completed) = candidates.into_iter().max() {
                    end = Some(completed);
                    observed = true;
                    notes.push_str(&format!(
                        "; 末端目的区段={}，外方走行区段全部出清，作为进路结束",
                        terminal.1
                    ));
                }
            }
            if !observed {
                let terminal_evidence = record.evidence.iter().find(|(_, k)| k == terminal);
                let preceding: Vec<_> = record
                    .evidence
                    .iter()
                    .filter(|(_, k)| k != terminal)
                    .cloned()
                    .collect();
                if let Some(completed) =
                    shunting_route_end_time(terminal_evidence, &preceding, normal)
                {
                    if record
                        .path
                        .iter()
                        .all(|k| record.evidence.iter().any(|(_, e)| e == k))
                    {
                        end = Some(completed);
                        observed = true;
                    }
                }
            }
        }

        let through = record.entry && !record.passed.is_empty() && record.endpoints.is_empty();
        let furthest = record
            .path
            .iter()
            .rev()
            .find(|key| record.evidence.iter().any(|(_, k)| k == *key))
            .cloned();
        let boundary =
            if record.entry && !through && !record.endpoints.is_empty() && record.path.len() >= 2 {
                record.path.get(record.path.len() - 2).cloned()
            } else if record.departure && !record.endpoints.is_empty() {
                furthest.clone()
            } else if record.departure || through {
                record.path.last().cloned()
            } else {
                None
            };
        let search_end = signal_end.unwrap_or(full) + route_window;
        let clear_boundary = |key: &TrackKey| -> Option<Moment> {
            let history = changes.get(key)?;
            let occupied_at = history
                .iter()
                .find(|(t, v)| *t >= full && *t <= search_end && *v == 1)?
                .0;
            normal.get(key)?.iter().find(|t| **t > occupied_at).copied()
        };
        if actual && !observed {
            if let Some(boundary) = boundary.as_ref() {
                if let Some(clear) = clear_boundary(boundary) {
                    end = Some(end.map_or(clear, |end| end.max(clear)));
                    observed = true;
                    notes.push_str(&format!(
                        "; {}释放边界={}光带消失，作为进路结束",
                        record.row["route_mode"].as_str().unwrap_or_default(),
                        boundary.1
                    ));
                }
            }
        }
        if actual && !observed {
            if let Some(key) = furthest.as_ref() {
                if let Some(clear) = clear_boundary(key) {
                    end = Some(end.map_or(clear, |end| end.max(clear)));
                    notes.push_str(&format!(
                        "; 最远走行证据区段={}光带消失，作为进路结束",
                        key.1
                    ));
                }
            }
        }

        end = end.or(state_end).or(signal_end);
        // Never allow an ongoing movement truncated by log end to report an end time
        // earlier than its own matched occupancy evidence.
        if actual {
            if let Some(last_ev) = record.evidence.iter().map(|(t, _)| *t).max() {
                end = Some(end.map_or(last_ev, |e| e.max(last_ev)));
            }
        }

        let after = record
            .evidence
            .iter()
            .map(|e| e.0)
            .filter(|time| *time > full)
            .min()
            .or(release)
            .or(end)
            .unwrap_or(full);

        let group_total = 1 + children.len();
        record.row["route_set_start_time"] = json!(format_moment(Some(state_start)));
        record.row["route_before_time"] = json!(format_moment(Some(full - 1)));
        record.row["route_full_open_time"] = json!(format_moment(Some(full)));
        record.row["route_after_time"] = json!(format_moment(Some(after)));
        record.row["route_release_start_time"] = json!(format_moment(release));
        record.row["route_end_time"] = json!(format_moment(end));
        record.row["route_group_signal_count"] = json!(group_total);
        record.row["route_full_open_signal_count"] = json!(full_count);
        record.row["open_time"] = json!(format_moment(Some(full)));
        record.row["close_time"] = json!(format_moment(signal_end));
        if !children.is_empty() {
            let mut names = vec![topo.signals[record.attempt.signal].name.clone()];
            names.extend(
                children
                    .iter()
                    .map(|c| topo.signals[c.attempt.signal].name.clone()),
            );
            notes.push_str(&format!("; 同批办理信号={}", names.join("→")));
        }
        record.row["notes"] = json!(notes);
    }

    // 3. Same-start takeover truncation (bounded by observed movement, keeping fields consistent).
    let snapshot = records.clone();
    for record in records.iter_mut() {
        let start = moment(
            record.row["route_full_open_time"]
                .as_str()
                .unwrap_or_default(),
        )
        .unwrap_or(record.attempt.opened);
        let Some(end) = moment(record.row["route_end_time"].as_str().unwrap_or_default()) else {
            continue;
        };
        let next = snapshot
            .iter()
            .filter(|later| {
                let later_open = moment(
                    later.row["route_full_open_time"]
                        .as_str()
                        .unwrap_or_default(),
                )
                .unwrap_or(later.attempt.opened);
                later_open > start
                    && later_open < end
                    && later_route_can_take_over(
                        &record.evidence,
                        later_open,
                        later.attempt.signal == record.attempt.signal,
                        record.shunting,
                    )
                    && record.path.iter().any(|key| later.path.contains(key))
            })
            .min_by_key(|r| {
                moment(r.row["route_full_open_time"].as_str().unwrap_or_default())
                    .unwrap_or(r.attempt.opened)
            });

        if let Some(later) = next {
            let takeover_at = moment(
                later.row["route_full_open_time"]
                    .as_str()
                    .unwrap_or_default(),
            )
            .unwrap_or(later.attempt.opened);
            record.row["route_end_time"] = json!(format_moment(Some(takeover_at)));
            record.evidence.retain(|(time, _)| *time <= takeover_at);
            record.row["evidence_times"] = json!(record
                .evidence
                .iter()
                .map(|(t, _)| format_moment(Some(*t)))
                .collect::<Vec<_>>()
                .join(","));
            record.row["occupied_sequence"] = json!(record
                .evidence
                .iter()
                .map(|(_, (_, n))| n.clone())
                .collect::<Vec<_>>()
                .join("→"));
            let ev_codes = record
                .edges
                .iter()
                .filter(|&&i| {
                    !topo.edges[i].is_link
                        && record
                            .evidence
                            .iter()
                            .any(|(_, key)| *key == key_for(&topo.edges[i], station_code))
                })
                .map(|&i| topo.edges[i].code.clone())
                .collect::<Vec<_>>();
            record.row["evidence_track_codes"] = json!(ev_codes.join(","));
            record.row["matched_occupancy_count"] = json!(record.evidence.len());

            let unique_tracks = record.path.iter().collect::<HashSet<_>>().len();
            record.row["confidence"] = json!(compute_confidence(
                record.evidence.len(),
                unique_tracks,
                record.candidate_count
            ));
            if record.evidence.is_empty() && !record.path.is_empty() && !record.tied {
                record.row["route_kind"] = json!("候选进路");
                record.row["verification_result"] =
                    json!("走行证据属于后续同信号办理，当前未见走行");
            }
            let after = record
                .evidence
                .iter()
                .map(|e| e.0)
                .filter(|&time| time > start)
                .min()
                .unwrap_or_else(|| {
                    moment(
                        record.row["route_release_start_time"]
                            .as_str()
                            .unwrap_or_default(),
                    )
                    .unwrap_or(takeover_at)
                    .min(takeover_at)
                });
            record.row["route_after_time"] = json!(format_moment(Some(after)));
            let note = record.row["notes"].as_str().unwrap_or_default();
            record.row["notes"] = json!(format!(
                "{note}; 后续同信号进路于{}接管共享区段",
                format_moment(Some(takeover_at))
            ));
        }
    }

    // 4. Chain consecutive basic routes (`A` ending at `B`'s start signal) into complete routes.
    let snapshot = records.clone();
    for record in records.iter_mut() {
        let mut segments = vec![record.clone()];
        let mut seen = HashSet::from([record.row["route_id"]
            .as_str()
            .unwrap_or_default()
            .to_owned()]);

        loop {
            let current = segments.last().unwrap();
            if current.endpoints.is_empty() {
                break;
            }
            let cur_full = moment(
                current.row["route_full_open_time"]
                    .as_str()
                    .unwrap_or_default(),
            )
            .unwrap_or(current.attempt.opened);
            let cur_close = moment(current.row["close_time"].as_str().unwrap_or_default())
                .or(current.attempt.closed);
            let cur_release_bound = moment(
                current.row["route_release_start_time"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| current.row["route_end_time"].as_str().unwrap_or_default()),
            )
            .or(cur_close);

            let next = snapshot
                .iter()
                .filter(|child| {
                    let child_id = child.row["route_id"].as_str().unwrap_or_default();
                    if seen.contains(child_id) || child.shunting != current.shunting {
                        return false;
                    }
                    let child_sig_code = &topo.signals[child.attempt.signal].code;
                    if !current.endpoints.contains(child_sig_code) {
                        return false;
                    }
                    let child_full = moment(
                        child.row["route_full_open_time"]
                            .as_str()
                            .unwrap_or_default(),
                    )
                    .unwrap_or(child.attempt.opened);
                    let child_close = moment(child.row["close_time"].as_str().unwrap_or_default())
                        .or(child.attempt.closed);
                    let child_release_bound = moment(
                        child.row["route_release_start_time"]
                            .as_str()
                            .filter(|s| !s.is_empty())
                            .unwrap_or_else(|| {
                                child.row["route_end_time"].as_str().unwrap_or_default()
                            }),
                    )
                    .or(child_close);

                    route_signal_intervals_overlap(cur_full, cur_close, child_full, child_close)
                        && cur_release_bound.is_none_or(|end| child_full < end)
                        && child_release_bound.is_none_or(|end| cur_full < end)
                        && route_evidence_order_is_causal(&segments[0].evidence, &child.evidence)
                        && route_evidence_order_is_causal(&current.evidence, &child.evidence)
                })
                .max_by_key(|child| {
                    moment(child.row["route_full_open_time"].as_str().unwrap_or_default())
                        .unwrap_or(child.attempt.opened)
                });

            let Some(next) = next else { break };
            seen.insert(next.row["route_id"].as_str().unwrap_or_default().into());
            segments.push(next.clone());
            if segments.len() > 32 {
                break;
            }
        }

        let mut sig_names = Vec::new();
        let mut sig_codes = Vec::new();
        let mut track_names = Vec::new();
        let mut track_codes = Vec::new();
        let mut req_switches = Vec::new();
        let mut req_switch_codes = Vec::new();
        let mut ev_codes = Vec::new();
        let mut ev_times = Vec::new();
        let mut occ_names = Vec::new();
        let mut complete_elements = Vec::new();

        for (seg_idx, segment) in segments.iter().enumerate() {
            for name in segment.row["signal_chain"]
                .as_str()
                .unwrap_or_default()
                .split('→')
                .filter(|s| !s.is_empty())
            {
                if !sig_names.iter().any(|n| n == name) {
                    sig_names.push(name.to_owned());
                }
            }
            for code in segment.row["signal_chain_codes"]
                .as_str()
                .unwrap_or_default()
                .split(',')
                .filter(|s| !s.is_empty())
            {
                if !sig_codes.iter().any(|c| c == code) {
                    sig_codes.push(code.to_owned());
                }
            }
            let seg_tc_codes: Vec<&str> = segment.row["track_circuit_codes"]
                .as_str()
                .unwrap_or_default()
                .split(',')
                .filter(|s| !s.is_empty())
                .collect();
            let seg_tc_names: Vec<&str> = segment.row["track_circuits"]
                .as_str()
                .unwrap_or_default()
                .split('→')
                .filter(|s| !s.is_empty())
                .collect();
            for (code, name) in seg_tc_codes.into_iter().zip(seg_tc_names) {
                if !track_codes.iter().any(|c| c == code) {
                    track_codes.push(code.to_owned());
                    track_names.push(name.to_owned());
                }
            }
            for val in segment.row["required_switches"]
                .as_str()
                .unwrap_or_default()
                .split(',')
                .filter(|s| !s.is_empty())
            {
                if !req_switches.iter().any(|v| v == val) {
                    req_switches.push(val.to_owned());
                }
            }
            for val in segment.row["required_switch_codes"]
                .as_str()
                .unwrap_or_default()
                .split(',')
                .filter(|s| !s.is_empty())
            {
                if !req_switch_codes.iter().any(|v| v == val) {
                    req_switch_codes.push(val.to_owned());
                }
            }
            for val in segment.row["evidence_track_codes"]
                .as_str()
                .unwrap_or_default()
                .split(',')
                .filter(|s| !s.is_empty())
            {
                if !ev_codes.iter().any(|v| v == val) {
                    ev_codes.push(val.to_owned());
                }
            }
            for &(ev_t, (_, ref occ_name)) in &segment.evidence {
                let t_str = format_moment(Some(ev_t));
                ev_times.push(t_str);
                occ_names.push(occ_name.clone());
            }

            complete_elements.extend(build_segment_elements(
                topo,
                station_code,
                segment,
                seg_idx == 0,
            ));
        }

        let last_seg = segments.last().unwrap();
        append_terminal_elements(topo, last_seg, &mut complete_elements);
        // Keep the earliest observation once, under the surviving route ID.
        record.interruption = segments
            .iter()
            .filter_map(|segment| segment.interruption.as_ref())
            .min_by_key(|finding| finding.frame)
            .cloned();

        record.row["complete_route_id"] = record.row["route_id"].clone();
        record.row["complete_route_ids"] = json!(segments
            .iter()
            .filter_map(|r| r.row["route_id"].as_str())
            .collect::<Vec<_>>()
            .join(","));
        record.row["complete_route_segment_count"] = json!(segments.len());
        record.row["complete_route_set_start_time"] = json!(format_moment(
            segments
                .iter()
                .filter_map(|r| moment(r.row["route_set_start_time"].as_str().unwrap_or_default()))
                .min()
        ));
        record.row["complete_route_full_open_time"] = json!(format_moment(
            segments
                .iter()
                .filter_map(|r| moment(r.row["route_full_open_time"].as_str().unwrap_or_default()))
                .max()
        ));
        record.row["complete_route_release_start_time"] = json!(format_moment(
            segments
                .iter()
                .filter_map(|r| {
                    moment(
                        r.row["route_release_start_time"]
                            .as_str()
                            .unwrap_or_default(),
                    )
                })
                .min()
        ));
        record.row["complete_route_end_time"] = json!(format_moment(
            segments
                .iter()
                .filter_map(|r| moment(r.row["route_end_time"].as_str().unwrap_or_default()))
                .max()
        ));
        record.row["complete_route_group_signal_count"] = json!(segments
            .iter()
            .map(|r| r.row["route_group_signal_count"].as_u64().unwrap_or(1))
            .sum::<u64>());
        record.row["complete_end_signals"] = last_seg.row["end_signals"].clone();
        record.row["complete_end_signal_codes"] = last_seg.row["end_signal_codes"].clone();
        record.row["complete_end_reason"] = last_seg.row["end_reason"].clone();
        record.row["complete_signal_chain"] = json!(sig_names.join("→"));
        record.row["complete_signal_chain_codes"] = json!(sig_codes.join(","));
        record.row["complete_track_circuits"] = json!(track_names.join("→"));
        record.row["complete_track_circuit_codes"] = json!(track_codes.join(","));
        record.row["complete_required_switches"] = json!(req_switches.join(","));
        record.row["complete_required_switch_codes"] = json!(req_switch_codes.join(","));
        record.row["complete_evidence_track_codes"] = json!(ev_codes.join(","));
        record.row["complete_evidence_times"] = json!(ev_times.join(","));

        if segments.len() > 1 {
            if !occ_names.is_empty() {
                record.row["occupied_sequence"] = json!(occ_names.join("→"));
                record.row["matched_occupancy_count"] = json!(occ_names.len());
                if record.row["route_kind"] == "候选进路" {
                    record.row["route_kind"] = json!("实际走行进路");
                    record.row["verification_result"] = json!("占用序列支持");
                }
            }
            if record.entry && last_seg.departure {
                record.row["route_mode"] = json!("列车通过");
            }
            let note = record.row["notes"].as_str().unwrap_or_default();
            record.row["notes"] = json!(format!(
                "{note}; 完整进路链={}({}段基本进路)",
                sig_names.join("→"),
                segments.len()
            ));
        }

        record.complete_elements = complete_elements;
    }

    let mut complete_subordinates = HashSet::new();
    let mut order: Vec<usize> = (0..records.len()).collect();
    order.sort_by_key(|&idx| {
        std::cmp::Reverse(
            records[idx].row["complete_route_segment_count"]
                .as_u64()
                .unwrap_or(1),
        )
    });
    for idx in order {
        let root_id = records[idx].row["route_id"].as_str().unwrap_or_default();
        if complete_subordinates.contains(root_id) {
            continue;
        }
        for id in records[idx].row["complete_route_ids"]
            .as_str()
            .unwrap_or_default()
            .split(',')
            .skip(1)
        {
            if !id.is_empty() {
                complete_subordinates.insert(id.to_owned());
            }
        }
    }

    records.retain(|record| {
        !complete_subordinates.contains(record.row["route_id"].as_str().unwrap_or_default())
    });
    let mut reported = HashSet::new();
    for (i, record) in records.iter_mut().enumerate() {
        record.row["route_sequence"] = json!(i + 1);
        // Two complete routes can reference the same downstream basic route.
        record
            .interruption
            .take_if(|f| !reported.insert(f.segment_id.clone()));
        if let Some(finding) = &record.interruption {
            finding.annotate(&mut record.row);
        }
    }
}

fn export_route_diagnostics(
    options: &AnalysisOptions,
    result: &mut AnalysisResult,
    topo: &Topology,
    rows: &[RouteRecord],
) -> Result<()> {
    let mut issues = vec![];
    for signal in topo.signals.iter().filter(|s| s.code.is_empty()) {
        issues.push(json!({
            "category": "信号机码位未匹配地图",
            "device": format!("signal:{}", signal.name),
            "name": signal.name,
            "time": "",
            "station": options.station_code,
            "source": "",
            "line": "",
            "message": "码位名称在 .map 对应对象中不存在"
        }));
    }
    for record in rows.iter().filter(|r| r.row["route_kind"] == "未解析") {
        let frame = &result.frames.metadata[record.attempt.frame];
        let issue = json!({
            "category": "进路拓扑未解析",
            "device": format!("signal:{}", topo.signals[record.attempt.signal].name),
            "name": topo.signals[record.attempt.signal].name,
            "time": record.row["open_time"],
            "station": record.row["station_code"],
            "source": frame["sourceFile"],
            "line": frame["logLine"],
            "message": "地图未找到起始信号对应的可用拓扑路径"
        });
        let index = record.attempt.frame;
        result.frames.issues.add_range(&issue, index, index + 1);
        issues.push(issue);
    }
    let mut interruptions = 0;
    for record in rows {
        if let Some(finding) = &record.interruption {
            let issue = finding.issue(&record.row, &result.frames.metadata[finding.frame]);
            result
                .frames
                .issues
                .add_range(&issue, finding.frame, finding.frame + 1);
            issues.push(issue);
            interruptions += 1;
        }
    }
    result.summary["routeInterruptions"] = json!(interruptions);
    let path = options.output_dir.join("anomalies.csv");
    let exists = path.is_file() && std::fs::metadata(&path)?.len() > 0;
    let mut writer = csv::WriterBuilder::new().has_headers(false).from_writer(
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)?,
    );
    if !exists {
        writer.write_record(["category", "source", "line", "device", "message"])?;
    }
    for issue in &issues {
        writer.write_record([
            issue["category"].as_str().unwrap_or_default().to_owned(),
            issue["source"].as_str().unwrap_or_default().to_owned(),
            issue["line"]
                .as_u64()
                .map(|n| n.to_string())
                .unwrap_or_default(),
            issue["device"].as_str().unwrap_or_default().to_owned(),
            issue["message"].as_str().unwrap_or_default().to_owned(),
        ])?;
    }
    writer.flush()?;
    std::fs::write(
        options.output_dir.join("route_anomalies.json"),
        serde_json::to_vec_pretty(&issues)?,
    )?;
    result.summary["routeAudit"] = json!(issues.len());
    result.summary["anomalies"] =
        json!(result.summary["anomalies"].as_u64().unwrap_or(0) + issues.len() as u64);
    Ok(())
}
