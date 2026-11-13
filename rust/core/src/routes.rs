//! Topology-backed route inference and lifecycle reconstruction for server snapshots.
//! Initial snapshots are not movement evidence; unresolved topology never absorbs a real route.
use crate::{AnalysisOptions, AnalysisResult, AnalysisTuning};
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
    direction: i64,
    nodes: Vec<(String, bool)>,
}
#[derive(Clone, Debug)]
struct Edge {
    code: String,
    name: String,
    a: String,
    b: String,
    requirements: BTreeMap<String, i64>,
    ambiguous: bool,
}
#[derive(Debug)]
pub struct Topology {
    signals: Vec<Signal>,
    edges: Vec<Edge>,
    adj: HashMap<String, Vec<usize>>,
    switch_names: HashMap<String, String>,
}
fn cell(row: &rusqlite::Row<'_>, i: usize) -> rusqlite::Result<String> {
    Ok(row.get::<_, Option<String>>(i)?.unwrap_or_default())
}
impl Topology {
    pub fn load(path: &std::path::Path, station: &str) -> Result<Self> {
        let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let pattern = format!("{station}%");
        let mut stmt = db.prepare(
            "SELECT code,name,COALESCE(function_type,0),COALESCE(attach,0),COALESCE(direction,0) FROM t_signal_comm WHERE stcode LIKE ?1",
        )?;
        let signals = stmt
            .query_map([&pattern], |r| {
                Ok(Signal {
                    code: cell(r, 0)?,
                    name: cell(r, 1)?,
                    function: r.get(2)?,
                    attach: r.get(3)?,
                    direction: r.get(4)?,
                    nodes: vec![],
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut out = Self {
            signals,
            edges: vec![],
            adj: HashMap::new(),
            switch_names: HashMap::new(),
        };
        let mut stmt = db.prepare("SELECT code,name FROM t_switch_comm WHERE stcode LIKE ?1")?;
        for row in stmt.query_map([&pattern], |r| Ok((cell(r, 0)?, cell(r, 1)?)))? {
            let (code, name) = row?;
            out.switch_names.insert(code, name);
        }
        let mut stmt = db.prepare(
            "SELECT code,upsignal,downsignal FROM t_insulation_comm WHERE stcode LIKE ?1",
        )?;
        for row in stmt.query_map([&pattern], |r| Ok((cell(r, 0)?, cell(r, 1)?, cell(r, 2)?)))? {
            let (node, up, down) = row?;
            for s in &mut out.signals {
                if s.code == up {
                    s.nodes.push((node.clone(), true))
                }
                if s.code == down {
                    s.nodes.push((node.clone(), false))
                }
            }
        }
        let mut stmt=db.prepare("SELECT code,name,from_code,to_code,switches,positions FROM t_track_circuit_comm WHERE stcode LIKE ?1 OR substr(from_code,1,7)=?2 OR substr(to_code,1,7)=?2")?;
        let prefix = station.get(..7).unwrap_or(station);
        for row in stmt.query_map(rusqlite::params![pattern, prefix], |r| {
            Ok((
                cell(r, 0)?,
                cell(r, 1)?,
                cell(r, 2)?,
                cell(r, 3)?,
                cell(r, 4)?,
                cell(r, 5)?,
            ))
        })? {
            let (code, name, a, b, switches, positions) = row?;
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
                for (i, code) in sw.iter().enumerate() {
                    let pair = (&*pos[2 * i], &*pos[2 * i + 1]);
                    let value = match pair {
                        ("1", "2") | ("2", "1") => 2,
                        ("1", "3") | ("3", "1") => 3,
                        _ => {
                            ambiguous = true;
                            continue;
                        }
                    };
                    req.insert(code.clone(), value);
                }
            }
            let n = out.edges.len();
            out.adj.entry(a.clone()).or_default().push(n);
            out.adj.entry(b.clone()).or_default().push(n);
            out.edges.push(Edge {
                code,
                name,
                a,
                b,
                requirements: req,
                ambiguous,
            });
        }
        Ok(out)
    }
    fn approach(&self, signal: &Signal, states: &Value) -> Vec<usize> {
        let mut out = vec![];
        for (node, forward) in &signal.nodes {
            for index in self.adj.get(node).into_iter().flatten() {
                let edge = &self.edges[*index];
                let is_forward = if *forward {
                    edge.a == *node
                } else {
                    edge.b == *node
                };
                if is_forward || out.contains(index) {
                    continue;
                }
                if edge.requirements.iter().any(|(code, want)| {
                    let name = self.switch_names.get(code).unwrap_or(code);
                    state_for_code(states, code, &format!("switch:{name}"))
                        .is_some_and(|v| v != *want)
                }) {
                    continue;
                }
                out.push(*index)
            }
        }
        out
    }
    #[cfg(test)]
    fn candidates(&self, start: &Signal, states: &Value) -> Vec<Vec<usize>> {
        self.candidates_for(
            start,
            states,
            start.function == 5,
            &HashSet::new(),
            false,
            &AnalysisTuning::default(),
        )
    }
    fn candidates_for(
        &self,
        start: &Signal,
        states: &Value,
        shunting: bool,
        continuations: &HashSet<String>,
        unresolved: bool,
        tuning: &AnalysisTuning,
    ) -> Vec<Vec<usize>> {
        let mut signals_by_node: HashMap<&str, Vec<&Signal>> = HashMap::new();
        let mut open = HashSet::new();
        for signal in &self.signals {
            if is_open(
                state_for_signal(states, signal),
                states["__sourceFormat"].as_str(),
            ) {
                open.insert(signal as *const Signal);
            }
            let mut seen = HashSet::new();
            for (node, _) in &signal.nodes {
                if seen.insert(node) {
                    signals_by_node.entry(node).or_default().push(signal);
                }
            }
        }
        let signal_open = |signal: &Signal| open.contains(&(signal as *const Signal));
        let mut found = vec![];
        for (node, forward) in &start.nodes {
            let mut stack = vec![(
                node.clone(),
                Vec::<usize>::new(),
                HashSet::from([node.clone()]),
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
                if let Some(last) = path.last() {
                    let incoming = &self.edges[*last];
                    let endpoints: Vec<_> = signals_by_node
                        .get(node.as_str())
                        .into_iter()
                        .flatten()
                        .copied()
                        .filter(|s| {
                            s.code != start.code
                                && s.nodes.iter().any(|(n, up)| {
                                    n == &node
                                        && if *up {
                                            incoming.b == node
                                        } else {
                                            incoming.a == node
                                        }
                                })
                                && if shunting {
                                    true
                                } else {
                                    s.function != 5 && s.function != 1
                                }
                        })
                        .filter(|s| !signal_open(s))
                        .filter(|_| {
                            !shunting
                                || signals_by_node
                                    .get(node.as_str())
                                    .into_iter()
                                    .flatten()
                                    .copied()
                                    .filter(|s| s.nodes.iter().any(|(n, _)| n == &node))
                                    .all(|s| !signal_open(s) || continuations.contains(&s.code))
                        })
                        .collect();
                    if !endpoints.is_empty() {
                        found.push(path);
                        continue;
                    }
                }
                if unresolved
                    && !path.is_empty()
                    && signals_by_node
                        .get(node.as_str())
                        .into_iter()
                        .flatten()
                        .copied()
                        .any(|s| {
                            s.code != start.code
                                && s.function == 1
                                && s.nodes.iter().any(|(n, _)| n == &node)
                        })
                {
                    found.push(path);
                    continue;
                }
                if path.len() >= tuning.max_route_depth {
                    continue;
                }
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
                    let forward_signals: Vec<_> = signals_by_node
                        .get(node.as_str())
                        .into_iter()
                        .flatten()
                        .copied()
                        .filter(|s| s.direction == start.direction && signal_open(s))
                        .flat_map(|s| s.nodes.iter())
                        .filter(|(n, _)| n == &node)
                        .collect();
                    if !path.is_empty()
                        && !forward_signals.is_empty()
                        && !forward_signals.iter().any(|(_, forward)| {
                            if *forward {
                                edge.a == node
                            } else {
                                edge.b == node
                            }
                        })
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
                        let name = self.switch_names.get(code).unwrap_or(code);
                        if state_for_code(states, code, &format!("switch:{name}"))
                            .is_some_and(|v| v != *want)
                        {
                            valid = false;
                            break;
                        }
                        merged.insert(code.clone(), *want);
                    }
                    if !valid {
                        continue;
                    }
                    let mut path = path.clone();
                    path.push(*i);
                    let mut visited = visited.clone();
                    visited.insert(next.clone());
                    stack.push((next.clone(), path, visited, merged));
                }
                if unresolved && stack.len() == before && !path.is_empty() {
                    found.push(path);
                }
            }
        }
        found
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
/// Export initial and changed device states, then topology candidates supported
/// by switch positions and future occupancy. Missing or tied evidence stays unresolved.
pub fn augment(options: &AnalysisOptions, result: &mut AnalysisResult) -> Result<()> {
    std::fs::create_dir_all(&options.output_dir)?;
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
        for f in &result.frames {
            for d in result.devices.iter().filter(|d| d["kind"] == kind) {
                let id = d["id"].as_str().unwrap_or_default();
                let Some(v) = f["states"][id]["code"].as_i64() else {
                    continue;
                };
                let prev = previous.insert(id.to_owned(), v);
                if prev != Some(v) {
                    w.write_record([
                        f["time"].as_str().unwrap_or_default().into(),
                        d["name"].as_str().unwrap_or_default().into(),
                        prev.map(|v| v.to_string()).unwrap_or_default(),
                        v.to_string(),
                        d["station"].as_str().unwrap_or_default().into(),
                        d["code"].as_str().unwrap_or_default().into(),
                    ])?
                }
            }
        }
        w.flush()?
    }
    analyze_routes(options, result)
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
fn state_bound_candidate_occupancy(
    path: &[TrackKey],
    opened: Moment,
    changes: &TrackChanges,
) -> BoundOccupancy {
    let unique: HashSet<_> = path.iter().collect();
    let mut observed = 0;
    let mut active = 0;
    let mut starts = vec![];
    let mut ends = vec![];
    let mut occurrences = vec![];
    for key in unique {
        let Some(changes) = changes.get(key).filter(|v| !v.is_empty()) else {
            continue;
        };
        observed += 1;
        let Some(index) = changes.iter().rposition(|(t, _)| *t <= opened) else {
            continue;
        };
        if ![1, 2].contains(&changes[index].1) {
            continue;
        }
        active += 1;
        let mut start = index;
        while start > 0 && changes[start - 1].1 != 0 {
            start -= 1
        }
        if start > 0 {
            starts.push(changes[start].0)
        }
        let end = (index + 1..changes.len()).find(|i| changes[*i].0 > opened && changes[*i].1 == 0);
        if let Some(end) = end {
            ends.push(changes[end].0)
        }
        if changes[index].1 == 1 {
            let occupied = (start..=index)
                .rev()
                .find(|i| changes[*i].1 == 1)
                .unwrap_or(index);
            if occupied > 0 {
                occurrences.push((changes[occupied].0, key.clone()));
            }
        }
        for (time, state) in &changes[index + 1..end.unwrap_or(changes.len())] {
            if *state == 1 {
                occurrences.push((*time, key.clone()))
            }
        }
    }
    if observed == 0 || active != observed {
        return BoundOccupancy::default();
    }
    occurrences.sort();
    occurrences.dedup();
    BoundOccupancy {
        backed: true,
        occurrences,
        start: if starts.len() == active {
            starts.into_iter().min()
        } else {
            None
        },
        end: if ends.len() == active {
            ends.into_iter().max()
        } else {
            None
        },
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
            j -= 1
        } else if dp[i - 1][j] >= dp[i][j - 1] {
            i -= 1
        } else {
            j -= 1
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
    let matching = |path: &[TrackKey]| {
        let ranks: HashMap<_, _> = path.iter().enumerate().map(|(i, k)| (k, i)).collect();
        let mut events: Vec<_> = events
            .iter()
            .filter(|(_, k)| ranks.contains_key(k))
            .cloned()
            .collect();
        events.sort_by_key(|(t, k)| (*t, ranks[k]));
        lcs_matches(path, &events)
    };
    let forward = matching(&path);
    let reverse = matching(&path.iter().rev().cloned().collect::<Vec<_>>());
    if forward.len() >= reverse.len() {
        (forward, false)
    } else {
        (reverse, true)
    }
}
fn later_route_can_take_over(evidence: &[Occurrence], later: Moment, same_start: bool) -> bool {
    same_start && !evidence.iter().any(|(time, _)| *time <= later)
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
        end = end.max(*clear)
    }
    Some(end)
}

#[derive(Clone, Debug)]
struct Attempt {
    signal: usize,
    frame: usize,
    opened: Moment,
    closed: Option<Moment>,
    raw: i64,
    initial: bool,
}
#[derive(Clone, Debug)]
struct RouteRecord {
    row: Value,
    attempt: Attempt,
    path: Vec<TrackKey>,
    edges: Vec<usize>,
    approach: Vec<usize>,
    evidence: Vec<Occurrence>,
    bound: BoundOccupancy,
    endpoints: Vec<String>,
    passed: Vec<String>,
    shunting: bool,
    entry: bool,
    departure: bool,
    grouped: Vec<usize>,
}
fn key_for(edge: &Edge, station: &str) -> TrackKey {
    let prefix = edge
        .code
        .get(..9)
        .filter(|s| s.chars().all(|c| c.is_ascii_digit()))
        .unwrap_or(station);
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
        .unwrap_or_else(|| first.a.clone());
    let mut nodes = vec![start];
    for index in path {
        let edge = &topo.edges[*index];
        let current = nodes.last().unwrap();
        nodes.push(if edge.a == *current {
            edge.b.clone()
        } else {
            edge.a.clone()
        })
    }
    nodes
}
fn signal_state(frame: &Value, signal: &Signal) -> Option<bool> {
    let v = state_for_signal(&frame["states"], signal)?;
    signal_open_state(v, frame["sourceFormat"].as_str())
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
fn state_for_code(states: &Value, code: &str, id: &str) -> Option<i64> {
    let (kind, name) = id.split_once(':')?;
    let value = |identity: &str| states[identity]["code"].as_i64();
    if !code.is_empty() {
        if let Some(value) = value(&format!("{kind}:{code}")) {
            return Some(value);
        }
        // Match the same precedence as the scoped scan: full code before
        // display name, then the longest matching yard prefix. Direct lookups
        // avoid scanning every device for every edge, signal and search step.
        for actual_name in [code, name] {
            for end in (1..=code.len())
                .rev()
                .filter(|&end| code.is_char_boundary(end))
            {
                if let Some(value) = value(&format!("{kind}:{}|{actual_name}", &code[..end])) {
                    return Some(value);
                }
            }
        }
    }
    // Bare names remain valid for legacy single-yard and Digit snapshots only.
    if let (Some(actual), Some(expected)) = (
        states["__station"].as_str().filter(|s| s.len() >= 9),
        code_field(code),
    ) {
        if actual != expected {
            return None;
        }
    }
    value(id)
}
fn state_for_signal(states: &Value, signal: &Signal) -> Option<i64> {
    state_for_code(states, &signal.code, &format!("signal:{}", signal.name))
}
#[cfg(test)]
fn frame_matches(frame: &Value, code: &str) -> bool {
    if frame["states"]
        .as_object()
        .is_some_and(|states| states.keys().any(|id| id.contains('|')))
    {
        // A composed station frame carries multiple yards; its envelope is not
        // the yard identity of each device. Scoped lookups enforce that boundary.
        return true;
    }
    let field = frame["stationCode"]
        .as_str()
        .or_else(|| frame["station"].as_str());
    match (field.filter(|s| s.len() >= 9), code_field(code)) {
        (Some(actual), Some(expected)) => actual == expected,
        _ => true,
    }
}
fn endpoints_for(
    topo: &Topology,
    signal: &Signal,
    path: &[usize],
    states: &Value,
    shunt: bool,
) -> Vec<String> {
    let nodes = path_nodes(topo, signal, path);
    let Some(node) = nodes.last() else {
        return vec![];
    };
    let Some(edge) = path.last().map(|i| &topo.edges[*i]) else {
        return vec![];
    };
    topo.signals
        .iter()
        .filter(|s| {
            s.code != signal.code
                && (shunt || ![1, 5].contains(&s.function))
                && !is_open(
                    state_for_signal(states, s),
                    states["__sourceFormat"].as_str(),
                )
                && s.nodes.iter().any(|(n, up)| {
                    n == node
                        && if *up {
                            edge.b == *node
                        } else {
                            edge.a == *node
                        }
                })
        })
        .map(|s| s.code.clone())
        .collect()
}
fn analyze_routes(options: &AnalysisOptions, result: &mut AnalysisResult) -> Result<()> {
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
    let server = result.frames.iter().any(|f| {
        matches!(
            f["sourceFormat"].as_str(),
            Some("tdcs" | "yd" | "signal_api")
        )
    });
    if !server {
        result.summary["routeAnalysisAvailable"] = json!(false);
        output.flush()?;
        elements.flush()?;
        return Ok(());
    }
    let Some(map) = &options.map_path else {
        result.summary["routeAnalysisAvailable"] = json!(false);
        result.summary["routeLimitation"] = json!("进路分析需要站场地图拓扑");
        output.flush()?;
        elements.flush()?;
        return Ok(());
    };
    if options.station_code.is_empty() {
        bail!("进路拓扑分析需要站码")
    }
    let mut topo = Topology::load(map, &options.station_code)?;
    for device in result.devices.iter().filter(|d| d["kind"] == "signal") {
        let Some(name) = device["name"].as_str() else {
            continue;
        };
        let station = device["station"].as_str().filter(|s| s.len() >= 9);
        if !topo.signals.iter().any(|signal| {
            (signal.name == name || signal.code == name)
                && station.is_none_or(|s| code_field(&signal.code).is_none_or(|field| field == s))
        }) {
            topo.signals.push(Signal {
                code: String::new(),
                name: name.into(),
                function: 0,
                attach: 0,
                direction: 0,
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
    // Supply the legacy single-yard envelope as context. Copying all snapshots
    // just to fill one missing field can duplicate gigabytes of device states.
    let rows = infer_routes_with_yard(&topo, options, &result.frames, default_yard)?;
    for record in &rows {
        output.write_record(headers.iter().map(|key| match &record.row[*key] {
            Value::String(v) => v.clone(),
            Value::Null => String::new(),
            v => v.to_string(),
        }))?;
        let row = &record.row;
        let mut emit = |kind: &str,
                        code: &str,
                        name: &str,
                        role: &str,
                        required: String,
                        evidence: String|
         -> Result<()> {
            elements.write_record([
                row["route_id"].as_str().unwrap_or_default().to_owned(),
                options.station_code.clone(),
                options.station_code.clone(),
                row["open_time"].as_str().unwrap_or_default().to_owned(),
                row["route_kind"].as_str().unwrap_or_default().to_owned(),
                row["confidence"].as_str().unwrap_or_default().to_owned(),
                kind.into(),
                code.into(),
                name.into(),
                role.into(),
                required,
                evidence,
            ])?;
            Ok(())
        };
        let signal = &topo.signals[record.attempt.signal];
        emit(
            "信号机",
            &signal.code,
            &signal.name,
            "始端信号",
            String::new(),
            format_moment(Some(record.attempt.opened)),
        )?;
        for index in &record.approach {
            let edge = &topo.edges[*index];
            emit(
                "轨道电路",
                &edge.code,
                &edge.name,
                "始端信号外方接近区段",
                String::new(),
                String::new(),
            )?;
        }
        for index in &record.edges {
            let edge = &topo.edges[*index];
            let key = key_for(edge, &options.station_code);
            let time = record.evidence.iter().find(|(_, k)| *k == key).map(|e| e.0);
            emit(
                "轨道电路",
                &edge.code,
                &edge.name,
                if time.is_some() {
                    "走行证据"
                } else {
                    "进路路径"
                },
                String::new(),
                format_moment(time),
            )?;
            for (code, state) in &edge.requirements {
                emit(
                    "道岔",
                    code,
                    topo.switch_names.get(code).unwrap_or(code),
                    "位置约束",
                    state.to_string(),
                    String::new(),
                )?
            }
        }
        for code in &record.endpoints {
            let name = topo
                .signals
                .iter()
                .find(|s| s.code == *code)
                .map(|s| s.name.as_str())
                .unwrap_or(code);
            emit(
                "信号机",
                code,
                name,
                "终端信号",
                String::new(),
                String::new(),
            )?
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
    result.summary["limitation"] =
        json!("已迁移设备回放、锁闭周期、走行核对及生命周期；跨场与部分配置逻辑仍有明确限制");
    result.summary["routeAnalysisAvailable"] = json!(true);
    result.summary["routeLimitation"] = json!(
        "已迁移锁闭周期、占用序列、调车/列车释放及级联接管；跨场物理补连及部分终点规则仍待等价验证"
    );
    let public_rows: Vec<_> = rows.iter().map(|r| r.row.clone()).collect();
    std::fs::write(
        options.output_dir.join("routes.json"),
        serde_json::to_vec_pretty(&public_rows)?,
    )?;
    attach_route_ids(&mut result.frames, &rows);
    Ok(())
}

fn attach_route_ids(frames: &mut [Value], rows: &[RouteRecord]) {
    // Route timestamps are invariant across snapshots. Parse them once rather
    // than twice for every frame/route pair in a long history query.
    let intervals: Vec<_> = rows
        .iter()
        .filter_map(|r| {
            Some((
                moment(r.row["route_set_start_time"].as_str().unwrap_or_default())
                    .unwrap_or(r.attempt.opened),
                moment(r.row["route_end_time"].as_str().unwrap_or_default()),
                r.row["route_id"].as_str()?,
            ))
        })
        .collect();
    for frame in frames {
        let Some(t) = frame["time"].as_str().and_then(moment) else {
            continue;
        };
        frame["routeIds"] = json!(intervals
            .iter()
            .filter(|(start, end, _)| *start <= t && end.is_none_or(|end| t <= end))
            .map(|(_, _, id)| *id)
            .collect::<Vec<_>>());
    }
}
/// A lookup compiled against all identities in this run. Missing identities
/// can never resolve, so do not allocate and probe every possible yard prefix
/// again for every device in every snapshot. Values still resolve per frame:
/// devices may disappear and an invalid preferred value may need a fallback.
struct SnapshotLookup {
    identities: Vec<String>,
    bare: String,
    yard: Option<String>,
}
impl SnapshotLookup {
    fn new(code: &str, id: String, identities: &HashSet<&str>) -> Self {
        let (kind, name) = id.split_once(':').expect("typed device identity");
        let mut keys = Vec::new();
        if !code.is_empty() {
            keys.push(format!("{kind}:{code}"));
            for actual_name in [code, name] {
                for end in (1..=code.len())
                    .rev()
                    .filter(|&end| code.is_char_boundary(end))
                {
                    keys.push(format!("{kind}:{}|{actual_name}", &code[..end]));
                }
            }
        }
        keys.retain(|key| identities.contains(key.as_str()));
        Self {
            identities: keys,
            bare: id,
            yard: code_field(code).map(str::to_owned),
        }
    }
    fn get(&self, states: &Value) -> Option<i64> {
        for identity in &self.identities {
            if let Some(value) = states[identity]["code"].as_i64() {
                return Some(value);
            }
        }
        if let (Some(actual), Some(expected)) = (
            states["__station"].as_str().filter(|s| s.len() >= 9),
            self.yard.as_deref(),
        ) {
            if actual != expected {
                return None;
            }
        }
        states[&self.bare]["code"].as_i64()
    }
}

/// Only inputs that can change the path search are part of this key. Track
/// occupancy and timestamps are deliberately excluded; evidence is rechecked
/// for each opening, even on a cache hit. The cache belongs to one analysis,
/// whose topology and tuning remain fixed.
#[derive(Hash, PartialEq, Eq)]
struct CandidateKey {
    signal: usize,
    shunting: bool,
    open_signals: Vec<bool>,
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
        // Bound retained paths for long queries with many switch combinations.
        if self.entries.len() >= 64 {
            self.entries.clear();
        }
        self.entries.insert(key, paths.clone());
        paths
    }
}

#[cfg(test)]
fn infer_routes(
    topo: &Topology,
    options: &AnalysisOptions,
    frames: &[Value],
) -> Result<Vec<RouteRecord>> {
    infer_routes_with_yard(topo, options, frames, None)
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
    frames: &[Value],
    default_yard: Option<&str>,
) -> Result<Vec<RouteRecord>> {
    let times: Vec<_> = frames
        .iter()
        .map(|frame| frame["time"].as_str().and_then(moment))
        .collect();
    let identities: HashSet<&str> = frames
        .iter()
        .filter_map(|frame| frame["states"].as_object())
        .flat_map(|states| states.keys().map(String::as_str))
        .collect();
    // Resolve the frame envelope once, instead of scanning state keys once per
    // topology device. Composed frames may contain devices from several yards.
    let frame_yards: Vec<_> = frames
        .iter()
        .map(|frame| {
            if frame["states"]
                .as_object()
                .is_some_and(|states| states.keys().any(|id| id.contains('|')))
            {
                None
            } else {
                frame_station_code(frame, default_yard)
                    .or_else(|| frame["station"].as_str())
                    .filter(|s| s.len() >= 9)
            }
        })
        .collect();
    let matches = |i: usize, code: &str| match (frame_yards[i], code_field(code)) {
        (Some(actual), Some(expected)) => actual == expected,
        _ => true,
    };
    let signal_lookups: Vec<_> = topo
        .signals
        .iter()
        .map(|signal| {
            SnapshotLookup::new(&signal.code, format!("signal:{}", signal.name), &identities)
        })
        .collect();
    let switch_codes: std::collections::BTreeSet<_> = topo
        .edges
        .iter()
        .flat_map(|edge| edge.requirements.keys())
        .collect();
    let switch_lookups: Vec<_> = switch_codes
        .into_iter()
        .map(|code| {
            SnapshotLookup::new(
                code,
                format!("switch:{}", topo.switch_names.get(code).unwrap_or(code)),
                &identities,
            )
        })
        .collect();
    let mut candidate_cache = CandidateCache::default();
    let mut changes: TrackChanges = HashMap::new();
    for edge in &topo.edges {
        let key = key_for(edge, &options.station_code);
        if changes.contains_key(&key) {
            continue;
        }
        let mut history = vec![];
        let mut previous = None;
        let lookup = SnapshotLookup::new(&edge.code, format!("track:{}", edge.name), &identities);
        for (i, (frame, time)) in frames.iter().zip(&times).enumerate() {
            if !matches(i, &edge.code) {
                continue;
            }
            if let (Some(time), Some(value)) = (*time, lookup.get(&frame["states"])) {
                if previous != Some(value) {
                    history.push((time, value));
                    previous = Some(value)
                }
            }
        }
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
    let mut attempts = vec![];
    for (si, signal) in topo.signals.iter().enumerate() {
        let mut pending = None;
        let mut previous = None;
        for (i, frame) in frames.iter().enumerate() {
            if !matches(i, &signal.code) {
                continue;
            }
            let Some(time) = times[i] else {
                continue;
            };
            let Some(raw) = signal_lookups[si].get(&frame["states"]) else {
                continue;
            };
            let Some(state) = signal_open_state(raw, frame["sourceFormat"].as_str()) else {
                continue;
            };
            if state && previous != Some(true) {
                pending = Some(attempts.len());
                attempts.push(Attempt {
                    signal: si,
                    frame: i,
                    opened: time,
                    closed: None,
                    raw,
                    initial: previous.is_none(),
                });
            } else if !state {
                if let Some(pending) = pending.take() {
                    attempts[pending].closed = Some(time)
                }
            }
            previous = Some(state);
        }
    }
    attempts.sort_by_key(|a| a.opened);
    let mut records = vec![];
    for (ai, attempt) in attempts.iter().enumerate() {
        let signal = &topo.signals[attempt.signal];
        let shunting = signal.function == 5
            || ((signal.attach == 1 || [2, 3].contains(&signal.function)) && attempt.raw == 3);
        let entry = signal.function == 1;
        let departure =
            (signal.attach == 1 || [2, 3].contains(&signal.function)) && attempt.raw == 2;
        let frame = &frames[attempt.frame];
        let mut route_states = frame["states"].clone();
        route_states["__sourceFormat"] = frame["sourceFormat"].clone();
        route_states["__station"] = json!(frame_station_code(frame, default_yard));
        let mut continuations = HashSet::new();
        let mut frontier = attempt.opened;
        for earlier in attempts[..ai].iter().rev() {
            if earlier.closed.is_some_and(|end| end <= attempt.opened) {
                continue;
            }
            if frontier - earlier.opened > 5000 {
                break;
            }
            continuations.insert(topo.signals[earlier.signal].code.clone());
            frontier = earlier.opened;
        }
        let mut continuation_key: Vec<_> = continuations.iter().cloned().collect();
        continuation_key.sort();
        let cache_key = CandidateKey {
            signal: attempt.signal,
            shunting,
            open_signals: signal_lookups
                .iter()
                .map(|lookup| {
                    is_open(
                        lookup.get(&route_states),
                        route_states["__sourceFormat"].as_str(),
                    )
                })
                .collect(),
            switches: switch_lookups
                .iter()
                .map(|lookup| lookup.get(&route_states))
                .collect(),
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
                .filter_map(|i| {
                    let e = &topo.edges[*i];
                    (!e.name.is_empty()).then(|| key_for(e, &options.station_code))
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
                bound.start = Some(attempt.opened)
            }
            let available = if bound.backed {
                &bound.occurrences
            } else {
                fallback
            };
            let (evidence, reverse) = match_candidate(&keys, available);
            scored.push((
                evidence.len(),
                keys.len(),
                path.clone(),
                keys,
                evidence,
                reverse,
                bound,
            ));
        }
        scored.sort_by_key(|r| (std::cmp::Reverse(r.0), r.1));
        let best = scored.first();
        let tied = scored.get(1).is_some_and(|other| {
            best.is_some_and(|best| best.0 == other.0 && best.1 == other.1 && best.2 != other.2)
        });
        let (path, keys, evidence, reverse, bound) = best
            .map(|b| (b.2.clone(), b.3.clone(), b.4.clone(), b.5, b.6.clone()))
            .unwrap_or_default();
        let endpoints = endpoints_for(topo, signal, &path, &route_states, shunting);
        let nodes = path_nodes(topo, signal, &path);
        let passed: Vec<_> = topo
            .signals
            .iter()
            .filter(|s| {
                s.code != signal.code
                    && nodes
                        .iter()
                        .skip(1)
                        .any(|n| s.nodes.iter().any(|(node, _)| node == n))
                    && matches(attempt.frame, &s.code)
                    && signal_state(frame, s) == Some(true)
            })
            .map(|s| s.code.clone())
            .collect();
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
        let kind = if path.is_empty() {
            "未解析"
        } else if tied {
            "未决进路候选"
        } else if evidence.is_empty() {
            "候选进路"
        } else {
            "实际走行进路"
        };
        let confidence = if evidence.len() >= 2
            && evidence.len() * 2 >= keys.iter().collect::<HashSet<_>>().len()
        {
            "高"
        } else if !evidence.is_empty() || candidates.len() == 1 {
            "中"
        } else {
            "低"
        };
        use sha2::{Digest, Sha256};
        let route_station = code_field(&signal.code)
            .or_else(|| frame_station_code(frame, default_yard).filter(|s| s.len() >= 9))
            .unwrap_or(&options.station_code);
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
        let id = format!("RT-{}-{hash}", route_station);
        let mut requirements = BTreeMap::new();
        for index in &path {
            requirements.extend(topo.edges[*index].requirements.clone())
        }
        let approach = topo.approach(signal, &route_states);
        let names = keys
            .iter()
            .map(|(_, name)| name.clone())
            .collect::<Vec<_>>();
        let mut display_names = vec![];
        let mut display_codes = vec![];
        for index in approach.iter().chain(&path) {
            let edge = &topo.edges[*index];
            if !display_codes.contains(&edge.code) {
                display_codes.push(edge.code.clone());
                display_names.push(edge.name.clone());
            }
        }
        let end_names = endpoints
            .iter()
            .map(|code| {
                topo.signals
                    .iter()
                    .find(|s| s.code == *code)
                    .map(|s| s.name.clone())
                    .unwrap_or_else(|| code.clone())
            })
            .collect::<Vec<_>>();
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
            notes.push("采用包含开放时刻的锁闭周期，无固定走行时间上限".into())
        } else {
            notes.push("路径锁闭状态不完整，采用信号关闭后300秒时间窗兜底".into())
        }
        if path.iter().any(|i| topo.edges[*i].ambiguous) {
            notes.push("路径包含未解析道岔位置约束".into())
        }
        if attempt.initial {
            notes.push("日志首个观测状态已开放，开放时刻早于或等于观测起点".into())
        }
        if tied {
            notes.push("多个路径具有相同证据评分，保留未决".into())
        }
        let mut row = json!({"route_id":id,"route_sequence":ai+1,"station_code":route_station,"station_name":options.station_code,"signal_source":frame["sourceFormat"],"open_signal_aspect":attempt.raw,"route_mode":mode,"open_signal":signal.name,"open_signal_code":signal.code,"open_time":format_moment(Some(attempt.opened)),"close_time":format_moment(attempt.closed),"end_signals":end_names.join(","),"end_signal_codes":endpoints.join(","),"end_flags":"","end_reason":if endpoints.is_empty(){"可达边界无迎向关闭终点信号"}else{""},"via_signals":passed_names.join(","),"via_signal_codes":passed.join(","),"approach_track_circuits":approach.iter().map(|i|topo.edges[*i].name.clone()).collect::<Vec<_>>().join("→"),"approach_track_circuit_codes":approach.iter().map(|i|topo.edges[*i].code.clone()).collect::<Vec<_>>().join(","),"track_circuits":display_names.join("→"),"track_circuit_codes":display_codes.join(","),"required_switch_codes":requirements.iter().map(|(c,v)|format!("{c}={v}")).collect::<Vec<_>>().join(","),"required_switches":requirements.iter().map(|(c,v)|format!("{}={}",topo.switch_names.get(c).unwrap_or(c),if *v==2{"定位"}else{"反位"})).collect::<Vec<_>>().join(","),"occupied_sequence":evidence.iter().map(|(_,(_,n))|n.clone()).collect::<Vec<_>>().join("→"),"evidence_times":evidence.iter().map(|(t,_)|format_moment(Some(*t))).collect::<Vec<_>>().join(","),"evidence_track_codes":path.iter().filter(|i|evidence.iter().any(|(_,key)|*key==key_for(&topo.edges[**i],&options.station_code))).map(|i|topo.edges[*i].code.clone()).collect::<Vec<_>>().join(","),"matched_occupancy_count":evidence.len(),"candidate_count":candidates.len(),"route_kind":kind,"confidence":confidence,"notes":notes.join("; "),"prediction_track_circuits":names.join("→"),"verification_result":if kind=="实际走行进路"{"占用序列支持"}else if tied{"路径证据并列，未决"}else{"尚无实际走行证据"}});
        let mut chain = vec![signal.name.clone()];
        chain.extend(passed_names);
        chain.extend(end_names);
        row["signal_chain"] = json!(chain.join("→"));
        let mut codes = vec![signal.code.clone()];
        codes.extend(passed.clone());
        codes.extend(endpoints.clone());
        row["signal_chain_codes"] = json!(codes.join(","));
        records.push(RouteRecord {
            row,
            attempt: attempt.clone(),
            path: keys,
            edges: path,
            approach,
            evidence,
            bound,
            endpoints,
            passed,
            shunting,
            entry,
            departure,
            grouped: vec![],
        });
    }
    finalize_lifecycles(
        &mut records,
        &changes,
        &normal,
        topo,
        options.tuning.route_window * 1000,
    );
    Ok(records)
}

fn finalize_lifecycles(
    records: &mut Vec<RouteRecord>,
    changes: &TrackChanges,
    normal: &HashMap<TrackKey, Vec<Moment>>,
    topo: &Topology,
    route_window: Moment,
) {
    let mut subordinate = HashSet::new();
    let snapshot = records.clone();
    for (i, parent) in records.iter_mut().enumerate() {
        for (j, child) in snapshot.iter().enumerate() {
            if i == j
                || !parent
                    .passed
                    .contains(&topo.signals[child.attempt.signal].code)
                || child.attempt.opened > parent.attempt.opened
                || !route_signal_intervals_overlap(
                    parent.attempt.opened,
                    parent.attempt.closed,
                    child.attempt.opened,
                    child.attempt.closed,
                )
            {
                continue;
            }
            if parent
                .attempt
                .closed
                .zip(child.attempt.closed)
                .is_some_and(|(p, c)| p > c)
            {
                continue;
            }
            if !route_evidence_order_is_causal(&parent.evidence, &child.evidence) {
                continue;
            }
            parent.grouped.push(j);
            subordinate.insert(j);
        }
    }
    for record in records.iter_mut() {
        let mut members = vec![&snapshot[records_index(&snapshot, record)]];
        members.extend(record.grouped.iter().filter_map(|i| snapshot.get(*i)));
        let intervals: Vec<_> = members
            .iter()
            .map(|r| (r.attempt.opened, r.attempt.closed))
            .collect();
        let mut times: Vec<_> = intervals.iter().map(|(o, _)| *o).collect();
        times.sort();
        times.dedup();
        let (mut full, mut full_count) = (record.attempt.opened, 0);
        for time in times {
            let active = intervals
                .iter()
                .filter(|(o, c)| *o <= time && c.is_none_or(|c| time < c))
                .count();
            if active > full_count {
                full = time;
                full_count = active
            }
        }
        let mut closes: Vec<_> = intervals.iter().filter_map(|(_, c)| *c).collect();
        closes.sort();
        let signal_end = closes.last().copied();
        let release = closes.iter().find(|time| **time >= full).copied();
        let state_end = members.iter().filter_map(|r| r.bound.end).max();
        let state_start = members
            .iter()
            .filter_map(|r| r.bound.start)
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
                        candidates.push(*t)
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
                    candidates.push(clear)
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
            // The shared helper handles the fully evidenced shunting subset; lock-cycle
            // sections above also include locked sections that never emitted occupancy.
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
            let occupied = history
                .iter()
                .find(|(t, v)| *t >= full && *t <= search_end && *v == 1)?
                .0;
            normal.get(key)?.iter().find(|t| **t > occupied).copied()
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
        let after = record
            .evidence
            .iter()
            .map(|e| e.0)
            .filter(|time| *time > full)
            .min()
            .or(release)
            .or(end)
            .unwrap_or(full);
        record.row["route_set_start_time"] = json!(format_moment(Some(state_start)));
        record.row["route_before_time"] = json!(format_moment(Some(full - 1)));
        record.row["route_full_open_time"] = json!(format_moment(Some(full)));
        record.row["route_after_time"] = json!(format_moment(Some(after)));
        record.row["route_release_start_time"] = json!(format_moment(release));
        record.row["route_end_time"] = json!(format_moment(end));
        record.row["route_group_signal_count"] = json!(members.len());
        record.row["route_full_open_signal_count"] = json!(full_count);
        record.row["open_time"] = json!(format_moment(Some(full)));
        record.row["close_time"] = json!(format_moment(signal_end));
        if members.len() > 1 {
            notes.push_str(&format!(
                "; 同批办理信号={}",
                members
                    .iter()
                    .map(|r| topo.signals[r.attempt.signal].name.clone())
                    .collect::<Vec<_>>()
                    .join("→")
            ))
        }
        record.row["notes"] = json!(notes);
    }
    // Takeover is bounded by observed movement, not just topology overlap.
    let snapshot = records.clone();
    for record in records.iter_mut() {
        let start = moment(
            record.row["route_full_open_time"]
                .as_str()
                .unwrap_or_default(),
        )
        .unwrap_or(record.attempt.opened);
        let end = moment(record.row["route_end_time"].as_str().unwrap_or_default());
        let Some(end) = end else { continue };
        let next = snapshot
            .iter()
            .filter(|later| {
                later.attempt.opened > start
                    && later.attempt.opened < end
                    && later_route_can_take_over(
                        &record.evidence,
                        later.attempt.opened,
                        later.attempt.signal == record.attempt.signal,
                    )
                    && record.path.iter().any(|key| later.path.contains(key))
            })
            .min_by_key(|r| r.attempt.opened);
        if let Some(later) = next {
            record.row["route_end_time"] = json!(format_moment(Some(later.attempt.opened)));
            record
                .evidence
                .retain(|(time, _)| *time < later.attempt.opened);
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
            record.row["matched_occupancy_count"] = json!(record.evidence.len());
            if record.evidence.is_empty() && record.row["route_kind"] == "实际走行进路" {
                record.row["route_kind"] = json!("候选进路");
                record.row["verification_result"] =
                    json!("走行证据属于后续同信号办理，当前未见走行")
            }
            let note = record.row["notes"].as_str().unwrap_or_default();
            record.row["notes"] = json!(format!(
                "{note}; 后续同信号进路于{}接管共享区段",
                format_moment(Some(later.attempt.opened))
            ));
        }
    }
    let snapshot = records.clone();
    for record in records.iter_mut() {
        let mut segments = vec![record.clone()];
        let mut seen = HashSet::from([record.row["route_id"]
            .as_str()
            .unwrap_or_default()
            .to_owned()]);
        loop {
            let current = segments.last().unwrap();
            let next = snapshot
                .iter()
                .filter(|child| {
                    current
                        .endpoints
                        .contains(&topo.signals[child.attempt.signal].code)
                        && !seen.contains(child.row["route_id"].as_str().unwrap_or_default())
                        && route_signal_intervals_overlap(
                            current.attempt.opened,
                            current.attempt.closed,
                            child.attempt.opened,
                            child.attempt.closed,
                        )
                        && route_evidence_order_is_causal(&current.evidence, &child.evidence)
                })
                .max_by_key(|child| child.attempt.opened);
            let Some(next) = next else { break };
            seen.insert(next.row["route_id"].as_str().unwrap_or_default().into());
            segments.push(next.clone());
            if segments.len() > 32 {
                break;
            }
        }
        let mut names = vec![];
        let mut tracks = vec![];
        for segment in &segments {
            for name in segment.row["signal_chain"]
                .as_str()
                .unwrap_or_default()
                .split('→')
            {
                if !name.is_empty() && !names.contains(&name.to_owned()) {
                    names.push(name.to_owned())
                }
            }
            for (_, name) in &segment.path {
                if !tracks.contains(name) {
                    tracks.push(name.clone())
                }
            }
        }
        record.row["complete_route_ids"] = json!(segments
            .iter()
            .filter_map(|r| r.row["route_id"].as_str())
            .collect::<Vec<_>>()
            .join(","));
        record.row["complete_route_full_open_time"] = json!(format_moment(
            segments
                .iter()
                .filter_map(|r| moment(r.row["route_full_open_time"].as_str().unwrap_or_default()))
                .max()
        ));
        record.row["complete_route_set_start_time"] = json!(format_moment(
            segments
                .iter()
                .filter_map(|r| moment(r.row["route_set_start_time"].as_str().unwrap_or_default()))
                .min()
        ));
        record.row["complete_route_release_start_time"] = json!(format_moment(
            segments
                .iter()
                .filter_map(|r| moment(
                    r.row["route_release_start_time"]
                        .as_str()
                        .unwrap_or_default()
                ))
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
        record.row["complete_end_signals"] = segments.last().unwrap().row["end_signals"].clone();
        record.row["complete_end_signal_codes"] =
            segments.last().unwrap().row["end_signal_codes"].clone();
        if segments.len() > 1 && record.entry && segments.last().unwrap().departure {
            record.row["route_mode"] = json!("列车通过");
        }
        record.row["complete_route_id"] = record.row["route_id"].clone();
        record.row["complete_signal_chain"] = json!(names.join("→"));
        record.row["complete_track_circuits"] = json!(tracks.join("→"));
        for (output, input, separator) in [
            ("complete_signal_chain_codes", "signal_chain_codes", ","),
            ("complete_track_circuits", "track_circuits", "→"),
            ("complete_track_circuit_codes", "track_circuit_codes", ","),
            ("complete_required_switches", "required_switches", ","),
            (
                "complete_required_switch_codes",
                "required_switch_codes",
                ",",
            ),
            ("complete_evidence_track_codes", "evidence_track_codes", ","),
            ("complete_evidence_times", "evidence_times", ","),
        ] {
            let mut values = vec![];
            for segment in &segments {
                for value in segment.row[input]
                    .as_str()
                    .unwrap_or_default()
                    .split(separator)
                {
                    if !value.is_empty() && !values.contains(&value.to_owned()) {
                        values.push(value.to_owned())
                    }
                }
            }
            record.row[output] = json!(values.join(separator));
        }
        record.row["complete_end_reason"] = segments.last().unwrap().row["end_reason"].clone();
        record.row["complete_route_segment_count"] = json!(segments.len());
    }
    let mut complete_subordinates = HashSet::new();
    let mut roots: Vec<_> = records.iter().collect();
    roots.sort_by_key(|r| {
        std::cmp::Reverse(r.row["complete_route_segment_count"].as_u64().unwrap_or(1))
    });
    for record in roots {
        for id in record.row["complete_route_ids"]
            .as_str()
            .unwrap_or_default()
            .split(',')
            .skip(1)
        {
            complete_subordinates.insert(id.to_owned());
        }
    }
    let mut index = 0;
    records.retain(|record| {
        let keep = !subordinate.contains(&index)
            && !complete_subordinates.contains(record.row["route_id"].as_str().unwrap_or_default());
        index += 1;
        keep
    });
    for (i, record) in records.iter_mut().enumerate() {
        record.row["route_sequence"] = json!(i + 1)
    }
}
fn records_index(records: &[RouteRecord], record: &RouteRecord) -> usize {
    records
        .iter()
        .position(|r| r.row["route_id"] == record.row["route_id"])
        .unwrap_or(0)
}

fn export_route_diagnostics(
    options: &AnalysisOptions,
    result: &mut AnalysisResult,
    topo: &Topology,
    rows: &[RouteRecord],
) -> Result<()> {
    let mut issues = vec![];
    for signal in topo.signals.iter().filter(|s| s.code.is_empty()) {
        issues.push(json!({"category":"信号机码位未匹配地图","device":format!("signal:{}",signal.name),"name":signal.name,"time":"","station":options.station_code,"source":"","line":"","message":"码位名称在 .map 对应对象中不存在"}));
    }
    for record in rows.iter().filter(|r| r.row["route_kind"] == "未解析") {
        let frame = &result.frames[record.attempt.frame];
        let issue = json!({"category":"进路拓扑未解析","device":format!("signal:{}",topo.signals[record.attempt.signal].name),"name":topo.signals[record.attempt.signal].name,"time":record.row["open_time"],"station":record.row["station_code"],"source":frame["sourceFile"],"line":frame["logLine"],"message":"地图未找到起始信号对应的可用拓扑路径"});
        issues.push(issue);
    }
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
    let mut frames_by_time = HashMap::new();
    if issues
        .iter()
        .any(|issue| issue["time"].as_str().is_some_and(|time| !time.is_empty()))
    {
        for (index, frame) in result.frames.iter().enumerate() {
            frames_by_time
                .entry(moment(frame["time"].as_str().unwrap_or_default()))
                .or_insert(index);
        }
    }
    for issue in &issues {
        if let Some(time) = issue["time"].as_str().filter(|s| !s.is_empty()) {
            if let Some(&index) = frames_by_time.get(&moment(time)) {
                let frame = &mut result.frames[index];
                if !frame["anomalies"].is_array() {
                    frame["anomalies"] = json!([])
                }
                frame["anomalies"]
                    .as_array_mut()
                    .unwrap()
                    .push(issue.clone());
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    pub(super) fn topology() -> Topology {
        let s = Signal {
            code: "S".into(),
            name: "S".into(),
            function: 1,
            attach: 0,
            direction: 0,
            nodes: vec![("A".into(), true)],
        };
        let e = Signal {
            code: "X".into(),
            name: "X".into(),
            function: 2,
            attach: 0,
            direction: 0,
            nodes: vec![("C".into(), true)],
        };
        let edges = vec![
            Edge {
                code: "T1".into(),
                name: "1DG".into(),
                a: "A".into(),
                b: "B".into(),
                requirements: BTreeMap::from([("W".into(), 2)]),
                ambiguous: false,
            },
            Edge {
                code: "T2".into(),
                name: "2DG".into(),
                a: "B".into(),
                b: "C".into(),
                requirements: BTreeMap::new(),
                ambiguous: false,
            },
        ];
        Topology {
            signals: vec![s, e],
            edges,
            adj: HashMap::from([
                ("A".into(), vec![0]),
                ("B".into(), vec![0, 1]),
                ("C".into(), vec![1]),
            ]),
            switch_names: HashMap::from([("W".into(), "1".into())]),
        }
    }
    #[test]
    fn compiled_lookup_matches_dynamic_lookup_across_changing_snapshots() {
        let snapshots = vec![
            json!({"signal:123456701001":{"code":2}, "signal:123456701|D1":{"code":3}}),
            json!({"signal:123456701001":{"code":null}, "signal:123456701|D1":{"code":4}}),
            json!({"signal:123|123456701001":{"code":5}, "signal:123456701|D1":{"code":3}}),
            json!({"signal:123456702|D1":{"code":2}, "signal:D1":{"code":1}, "__station":"123456702"}),
            json!({"signal:D1":{"code":1}, "__station":"123456701"}),
            json!({"signal:D1":{"code":2}}),
            json!({}),
        ];
        let identities = snapshots
            .iter()
            .flat_map(|states| states.as_object().unwrap().keys().map(String::as_str))
            .collect();
        for code in ["123456701001", "123456702001", "", "unknown"] {
            let lookup = SnapshotLookup::new(code, "signal:D1".into(), &identities);
            for states in &snapshots {
                assert_eq!(
                    lookup.get(states),
                    state_for_code(states, code, "signal:D1")
                );
            }
        }
    }

    #[test]
    fn candidate_cache_reuses_paths_and_invalidates_each_search_input() {
        fn key() -> CandidateKey {
            CandidateKey {
                signal: 0,
                shunting: false,
                open_signals: vec![true, false],
                switches: vec![Some(2)],
                continuations: vec!["S".into()],
            }
        }
        let mut cache = CandidateCache::default();
        assert_eq!(
            cache.get_or_search(key(), || vec![vec![1, 2]]),
            vec![vec![1, 2]]
        );
        assert_eq!(
            cache.get_or_search(key(), || panic!("cache hit searched again")),
            vec![vec![1, 2]]
        );
        let mut variants = vec![key(), key(), key(), key(), key()];
        variants[0].signal = 1;
        variants[1].shunting = true;
        variants[2].open_signals[1] = true;
        variants[3].switches[0] = None;
        variants[4].continuations.clear();
        for variant in variants {
            assert_eq!(
                cache.get_or_search(variant, || vec![vec![3]]),
                vec![vec![3]]
            );
        }
        for signal in 2..100 {
            let mut k = key();
            k.signal = signal;
            cache.get_or_search(k, Vec::new);
            assert!(cache.entries.len() <= 64);
        }
    }

    #[test]
    fn normalized_api_same_name_devices_resolve_to_their_map_yards() {
        let payload = json!({"data":[
            {"staCode":"123456701","time":100,"signalValueMap":{"SL10":2},"switchValueMap":{"1":2}},
            {"staCode":"123456702","time":100,"signalValueMap":{"SL10":1},"switchValueMap":{"1":3}}
        ]});
        let result = crate::history::normalize(&[payload], "1234567").unwrap();
        assert_eq!(result.frames.len(), 1);
        let frame = &result.frames[0];
        let mut signal = topology().signals[0].clone();
        signal.name = "SL10".into();
        signal.code = "1234567010300001".into();
        assert!(frame_matches(frame, &signal.code));
        assert_eq!(signal_state(frame, &signal), Some(true));
        signal.code = "1234567020300001".into();
        assert_eq!(signal_state(frame, &signal), Some(false));
        assert_eq!(
            state_for_code(&frame["states"], "1234567010400001", "switch:1"),
            Some(2)
        );
        assert_eq!(
            state_for_code(&frame["states"], "1234567020400001", "switch:1"),
            Some(3)
        );
    }
    #[test]
    fn scoped_states_keep_same_names_in_different_yards_separate() {
        let states = json!({
            "__station":"1234567",
            "signal:123456701|S":{"code":2},
            "signal:123456702|S":{"code":1},
            "signal:123456701|D1":{"code":3},
            "signal:123456702|D1":{"code":4},
            "switch:123456701|1":{"code":2},
            "switch:123456702|1":{"code":3},
            "track:123456701|1DG":{"code":1},
            "track:123456702|1DG":{"code":0},
            "signal:123456701|1234567010300002":{"code":4}
        });
        for (kind, name, a, b) in [
            ("signal", "S", 2, 1),
            ("signal", "D1", 3, 4),
            ("switch", "1", 2, 3),
            ("track", "1DG", 1, 0),
        ] {
            assert_eq!(
                state_for_code(&states, "12345670100001", &format!("{kind}:{name}")),
                Some(a)
            );
            assert_eq!(
                state_for_code(&states, "12345670200001", &format!("{kind}:{name}")),
                Some(b)
            );
            assert_eq!(
                state_for_code(&states, "12345670300001", &format!("{kind}:{name}")),
                None
            );
        }
        assert_eq!(
            state_for_code(&states, "1234567010300002", "signal:S"),
            Some(4)
        );
        let mut signal = topology().signals[0].clone();
        signal.code = "1234567010300001".into();
        assert_eq!(
            signal_state(
                &json!({"sourceFormat":"signal_api","states":states}),
                &signal
            ),
            Some(true)
        );
        signal.code = "1234567020300001".into();
        assert_eq!(
            signal_state(
                &json!({"sourceFormat":"signal_api","states":states}),
                &signal
            ),
            Some(false)
        );
    }
    #[test]
    fn scoped_lookup_preserves_code_and_longest_prefix_precedence() {
        let states = json!({
            "signal:123|1234567890":{"code":4},
            "signal:123456789|S":{"code":2},
            "signal:1234567|S":{"code":3},
            "signal:123456789|1234567890":{"code":"invalid"}
        });
        assert_eq!(state_for_code(&states, "1234567890", "signal:S"), Some(4));
        assert_eq!(state_for_code(&states, "1234567891", "signal:S"), Some(2));
        assert_eq!(state_for_code(&states, "1234567000", "signal:S"), Some(3));
        assert_eq!(state_for_code(&states, "9999999990", "signal:S"), None);
    }
    #[test]
    fn candidates_require_forward_signal_and_switch_alignment() {
        let mut topo = topology();
        let states = json!({"switch:1":{"code":2},"signal:X":{"code":1}});
        assert_eq!(topo.candidates(&topo.signals[0], &states), vec![vec![0, 1]]);
        assert!(topo
            .candidates(&topo.signals[0], &json!({"switch:1":{"code":3}}))
            .is_empty());
        topo.signals[1].nodes[0].1 = false;
        assert!(topo.candidates(&topo.signals[0], &states).is_empty());
    }
    #[test]
    fn open_endpoint_is_passed_and_not_declared_terminal() {
        let topo = topology();
        assert!(topo
            .candidates(&topo.signals[0], &json!({"signal:X":{"code":2}}))
            .is_empty());
    }
    #[test]
    fn starting_in_reverse_does_not_reach_forward_path() {
        let mut topo = topology();
        topo.signals[0].nodes[0].1 = false;
        assert!(topo.candidates(&topo.signals[0], &json!({})).is_empty());
    }
}

#[cfg(test)]
mod lifecycle_regressions {
    use super::*;
    fn key(name: &str) -> TrackKey {
        ("station".into(), name.into())
    }
    fn occurrence(time: i64, name: &str) -> Occurrence {
        (time, key(name))
    }
    fn opts() -> AnalysisOptions {
        AnalysisOptions {
            logs: vec![],
            config: std::path::PathBuf::new(),
            output_dir: std::path::PathBuf::new(),
            full_only: false,
            source_format: "tdcs".into(),
            map_devices: vec![],
            map_path: None,
            station_code: "station".into(),
            track_occupied_timeout: 600,
            tuning: AnalysisTuning::default(),
        }
    }
    fn frame(time: i64, signal: i64, a: i64, b: i64) -> Value {
        json!({"time":format_moment(Some(time*1000)),"sourceFormat":"tdcs","states":{"signal:S":{"code":signal},"signal:X":{"code":1},"switch:1":{"code":2},"track:1DG":{"code":a},"track:2DG":{"code":b}}})
    }
    #[test]
    fn lock_cycle_matches_late_occupancy_without_time_window() {
        let path = vec![key("A"), key("B")];
        let changes = HashMap::from([
            (key("A"), vec![(1, 0), (2, 2), (400_000, 1), (500_000, 0)]),
            (key("B"), vec![(1, 0), (3, 2), (450_000, 1), (550_000, 0)]),
        ]);
        let bound = state_bound_candidate_occupancy(&path, 5, &changes);
        assert!(bound.backed);
        assert_eq!(bound.start, Some(2));
        assert_eq!(bound.end, Some(550_000));
        assert_eq!(
            bound.occurrences,
            vec![occurrence(400_000, "A"), occurrence(450_000, "B")]
        );
    }
    #[test]
    fn initial_occupied_snapshot_is_not_movement_evidence() {
        let bound = state_bound_candidate_occupancy(
            &[key("A")],
            5,
            &HashMap::from([(key("A"), vec![(1, 1), (20, 0)])]),
        );
        assert!(bound.backed);
        assert!(bound.occurrences.is_empty());
        assert_eq!(bound.start, None);
        assert_eq!(bound.end, Some(20));
    }
    #[test]
    fn normal_path_at_open_requires_fallback() {
        let bound = state_bound_candidate_occupancy(
            &[key("A"), key("B")],
            5,
            &HashMap::from([(key("A"), vec![(1, 0), (2, 2)]), (key("B"), vec![(1, 0)])]),
        );
        assert_eq!(bound, BoundOccupancy::default());
    }
    #[test]
    fn occupied_boundary_at_open_is_retained() {
        let bound = state_bound_candidate_occupancy(
            &[key("A")],
            5,
            &HashMap::from([(key("A"), vec![(1, 0), (2, 2), (4, 1), (8, 0)])]),
        );
        assert_eq!(bound.occurrences, vec![occurrence(4, "A")]);
        assert_eq!(bound.start, Some(2));
        assert_eq!(bound.end, Some(8));
    }
    #[test]
    fn equal_time_occupancy_has_no_artificial_name_order() {
        let path = vec![key("B"), key("A"), key("C")];
        let (evidence, reverse) = match_candidate(
            &path,
            &[occurrence(5, "A"), occurrence(5, "B"), occurrence(5, "C")],
        );
        assert!(!reverse);
        assert_eq!(
            evidence.iter().map(|e| e.1 .1.as_str()).collect::<Vec<_>>(),
            vec!["B", "A", "C"]
        );
        assert_eq!(
            match_candidate(
                &path,
                &[occurrence(4, "A"), occurrence(5, "B"), occurrence(6, "C")]
            )
            .0
            .len(),
            2
        );
    }
    #[test]
    fn equal_time_matching_preserves_reverse_direction() {
        let (evidence, reverse) = match_candidate(
            &[key("A"), key("B"), key("C")],
            &[occurrence(3, "C"), occurrence(4, "A"), occurrence(4, "B")],
        );
        assert!(reverse);
        assert_eq!(
            evidence.iter().map(|e| e.1 .1.as_str()).collect::<Vec<_>>(),
            vec!["C", "B", "A"]
        );
    }
    #[test]
    fn later_same_signal_does_not_replace_started_train_or_shunt() {
        assert!(!later_route_can_take_over(
            &[occurrence(10, "A"), occurrence(40, "B")],
            20,
            true
        ));
        assert!(later_route_can_take_over(&[occurrence(40, "A")], 20, true));
        assert!(!later_route_can_take_over(&[], 20, false));
    }
    #[test]
    fn complete_route_rejects_stale_signal_and_earlier_train() {
        assert!(!route_signal_intervals_overlap(34, Some(38), 32, Some(33)));
        assert!(route_signal_intervals_overlap(34, Some(38), 34, Some(35)));
        assert!(!route_evidence_order_is_causal(
            &[occurrence(35, "A")],
            &[occurrence(33, "B"), occurrence(34, "C")]
        ));
        assert!(!route_evidence_order_is_causal(&[], &[occurrence(35, "B")]));
    }
    #[test]
    fn shunting_route_waits_for_preceding_tracks_to_clear() {
        let terminal = occurrence(22, "B");
        let before = vec![occurrence(21, "A")];
        assert_eq!(
            shunting_route_end_time(
                Some(&terminal),
                &before,
                &HashMap::from([(key("A"), vec![23])])
            ),
            Some(23)
        );
        assert_eq!(
            shunting_route_end_time(Some(&terminal), &before, &HashMap::new()),
            None
        );
    }
    #[test]
    fn receiving_lifecycle_ends_at_last_throat_clear_not_destination() {
        let topo = super::tests::topology();
        let frames = vec![
            frame(1, 1, 0, 0),
            frame(2, 1, 2, 2),
            frame(5, 2, 2, 2),
            frame(10, 1, 2, 2),
            frame(40, 1, 1, 2),
            frame(45, 1, 1, 1),
            frame(50, 1, 0, 1),
            frame(55, 1, 0, 0),
        ];
        let rows = infer_routes(&topo, &opts(), &frames).unwrap();
        assert_eq!(rows.len(), 1);
        let row = &rows[0].row;
        assert_eq!(row["route_kind"], "实际走行进路");
        assert_eq!(row["matched_occupancy_count"], 2);
        assert_eq!(row["route_set_start_time"], format_moment(Some(2000)));
        assert_eq!(row["route_full_open_time"], format_moment(Some(5000)));
        assert_eq!(row["route_release_start_time"], format_moment(Some(10000)));
        assert_eq!(row["route_end_time"], format_moment(Some(50000)));
    }
    #[test]
    fn borrowed_single_yard_context_matches_normalized_snapshots() {
        let mut topo = super::tests::topology();
        let yard = "123456701";
        for (i, signal) in topo.signals.iter_mut().enumerate() {
            signal.code = format!("{yard}03000{i}");
        }
        for (i, edge) in topo.edges.iter_mut().enumerate() {
            edge.code = format!("{yard}12000{i}");
        }
        let mut foreign_signal = topo.signals[0].clone();
        foreign_signal.code = "999999901030001".into();
        foreign_signal.name = "foreign".into();
        foreign_signal.nodes = vec![("B".into(), true)];
        topo.signals.push(foreign_signal);
        let mut frames = vec![
            frame(1, 1, 0, 0),
            frame(2, 1, 2, 2),
            frame(5, 2, 2, 2),
            frame(10, 1, 2, 2),
            frame(40, 1, 1, 2),
            frame(45, 1, 1, 1),
            frame(50, 1, 0, 1),
            frame(55, 1, 0, 0),
        ];
        frames[0]["station"] = json!("999999901");
        frames[1]["stationCode"] = Value::Null;
        frames[2]["station"] = json!("999999901");
        frames[2]["states"]["signal:foreign"] = json!({"code":2});
        frames[3]["stationCode"] = json!(yard);
        frames[4]["stationCode"] = json!("999999901");
        let unchanged = frames.clone();
        let mut normalized = frames.clone();
        for frame in &mut normalized {
            if frame["stationCode"].is_null() {
                frame["stationCode"] = json!(yard);
            }
        }
        let expected = infer_routes(&topo, &opts(), &normalized).unwrap();
        let actual = infer_routes_with_yard(&topo, &opts(), &frames, Some(yard)).unwrap();
        assert!(!expected.is_empty());
        assert_eq!(
            actual.iter().map(|r| &r.row).collect::<Vec<_>>(),
            expected.iter().map(|r| &r.row).collect::<Vec<_>>()
        );
        assert_eq!(frames, unchanged);
    }
    #[test]
    fn route_frame_ids_preserve_inclusive_endpoints_and_row_order() {
        let topo = super::tests::topology();
        let source = vec![
            frame(1, 1, 0, 0),
            frame(2, 1, 2, 2),
            frame(5, 2, 2, 2),
            frame(10, 1, 2, 2),
            frame(40, 1, 1, 2),
            frame(45, 1, 1, 1),
            frame(50, 1, 0, 1),
        ];
        let mut rows = infer_routes(&topo, &opts(), &source).unwrap();
        let mut unbounded = rows[0].clone();
        unbounded.row["route_id"] = json!("open-ended");
        unbounded.row["route_set_start_time"] = json!("invalid");
        unbounded.row["route_end_time"] = json!("");
        rows.push(unbounded);
        let mut frames = vec![
            frame(50, 1, 0, 0),
            frame(1, 1, 0, 0),
            frame(2, 1, 0, 0),
            frame(51, 1, 0, 0),
        ];
        frames.push(json!({"time":"invalid", "routeIds":["keep"]}));
        let id = rows[0].row["route_id"].clone();
        attach_route_ids(&mut frames, &rows);
        assert_eq!(frames[0]["routeIds"], json!([id, "open-ended"]));
        assert_eq!(frames[1]["routeIds"], json!([]));
        assert_eq!(frames[2]["routeIds"], json!([id]));
        assert_eq!(frames[3]["routeIds"], json!(["open-ended"]));
        assert_eq!(frames[4]["routeIds"], json!(["keep"]));
    }
    #[test]
    fn shunting_lifecycle_does_not_wait_for_destination_to_clear() {
        let mut topo = super::tests::topology();
        topo.signals[0].function = 5;
        topo.signals[1].function = 5;
        let frames = vec![
            frame(1, 4, 0, 0),
            frame(2, 4, 2, 2),
            frame(5, 3, 2, 2),
            frame(10, 4, 2, 2),
            frame(40, 4, 1, 2),
            frame(45, 4, 1, 1),
            frame(50, 4, 0, 1),
        ];
        let rows = infer_routes(&topo, &opts(), &frames).unwrap();
        assert_eq!(rows[0].row["route_mode"], "调车");
        assert_eq!(rows[0].row["route_end_time"], format_moment(Some(50000)));
    }
    #[test]
    fn repeated_signal_takes_over_only_unstarted_attempt() {
        let topo = super::tests::topology();
        let frames = vec![
            frame(1, 1, 0, 0),
            frame(2, 1, 2, 2),
            frame(5, 2, 2, 2),
            frame(10, 1, 2, 2),
            frame(20, 2, 2, 2),
            frame(30, 1, 2, 2),
            frame(40, 1, 1, 2),
            frame(45, 1, 1, 1),
            frame(50, 1, 0, 1),
            frame(55, 1, 0, 0),
        ];
        let rows = infer_routes(&topo, &opts(), &frames).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].row["route_kind"], "候选进路");
        assert_eq!(rows[0].row["route_end_time"], format_moment(Some(20000)));
        assert!(rows[0].evidence.is_empty());
        assert_eq!(rows[1].row["route_kind"], "实际走行进路");
    }
    #[test]
    fn yd_endpoint_uses_yd_state_encoding() {
        let topo = super::tests::topology();
        let states = json!({"__sourceFormat":"yd","signal:X":{"code":2},"switch:1":{"code":2}});
        assert_eq!(
            topo.candidates_for(
                &topo.signals[0],
                &states,
                false,
                &HashSet::new(),
                false,
                &AnalysisTuning::default()
            ),
            vec![vec![0, 1]]
        );
    }
}

#[cfg(test)]
mod integration_regressions {
    use super::*;
    fn options() -> AnalysisOptions {
        AnalysisOptions {
            logs: vec![],
            config: "".into(),
            output_dir: "".into(),
            full_only: false,
            source_format: "tdcs".into(),
            map_devices: vec![],
            map_path: None,
            station_code: "station".into(),
            track_occupied_timeout: 600,
            tuning: AnalysisTuning::default(),
        }
    }
    fn frame(t: i64, s: i64, m: i64, a: i64, b: i64) -> Value {
        json!({"time":format_moment(Some(t*1000)),"sourceFormat":"tdcs","states":{"signal:S":{"code":s},"signal:M":{"code":m},"signal:X":{"code":1},"switch:1":{"code":2},"track:1DG":{"code":a},"track:2DG":{"code":b}}})
    }
    #[test]
    fn cascading_batch_uses_simultaneous_full_open_and_preserves_release_order() {
        let mut topo = super::tests::topology();
        topo.signals.push(Signal {
            code: "M".into(),
            name: "M".into(),
            function: 2,
            attach: 0,
            direction: 0,
            nodes: vec![("B".into(), true)],
        });
        let frames = vec![
            frame(1, 1, 1, 0, 0),
            frame(2, 1, 1, 2, 2),
            frame(4, 1, 2, 2, 2),
            frame(5, 2, 2, 2, 2),
            frame(10, 1, 2, 2, 2),
            frame(12, 1, 1, 2, 2),
            frame(40, 1, 1, 1, 2),
            frame(45, 1, 1, 1, 1),
            frame(50, 1, 1, 0, 1),
            frame(55, 1, 1, 0, 0),
        ];
        let routes = infer_routes(&topo, &options(), &frames).unwrap();
        assert_eq!(routes.len(), 1);
        assert_eq!(routes[0].row["open_signal"], "S");
        assert_eq!(routes[0].row["route_group_signal_count"], 2);
        assert_eq!(routes[0].row["route_full_open_signal_count"], 2);
        assert_eq!(
            routes[0].row["route_full_open_time"],
            format_moment(Some(5000))
        );
        assert_eq!(
            routes[0].row["route_release_start_time"],
            format_moment(Some(10000))
        );
        assert_eq!(routes[0].row["close_time"], format_moment(Some(12000)));
    }
    #[test]
    fn unresolved_external_signal_does_not_absorb_simultaneous_real_route() {
        let mut topo = super::tests::topology();
        topo.signals.push(Signal {
            code: String::new(),
            name: "5680".into(),
            function: 0,
            attach: 0,
            direction: 0,
            nodes: vec![],
        });
        let mut frames = vec![
            frame(1, 1, 1, 0, 0),
            frame(2, 1, 1, 2, 2),
            frame(5, 2, 1, 2, 2),
            frame(10, 1, 1, 2, 2),
            frame(40, 1, 1, 1, 2),
            frame(45, 1, 1, 1, 1),
            frame(50, 1, 1, 0, 1),
            frame(55, 1, 1, 0, 0),
        ];
        for f in &mut frames {
            f["states"]["signal:5680"] =
                json!({"code":if moment(f["time"].as_str().unwrap()).unwrap()>=5000{2}else{1}})
        }
        let routes = infer_routes(&topo, &options(), &frames).unwrap();
        assert_eq!(routes.len(), 2);
        assert!(routes
            .iter()
            .any(|r| r.row["open_signal"] == "S" && r.row["route_kind"] == "实际走行进路"));
        assert!(routes
            .iter()
            .any(|r| r.row["open_signal"] == "5680" && r.row["route_kind"] == "未解析"));
    }
    #[test]
    fn complete_entry_departure_chain_merges_only_overlapping_causal_segments() {
        let mut topo = super::tests::topology();
        topo.signals.push(Signal {
            code: "M".into(),
            name: "M".into(),
            function: 2,
            attach: 0,
            direction: 0,
            nodes: vec![("B".into(), true)],
        });
        let frames = vec![
            frame(1, 1, 1, 0, 0),
            frame(2, 1, 1, 2, 2),
            frame(5, 2, 1, 2, 2),
            frame(6, 2, 2, 2, 2),
            frame(8, 2, 2, 1, 2),
            frame(9, 2, 2, 1, 1),
            frame(10, 1, 2, 1, 1),
            frame(12, 1, 1, 1, 1),
            frame(14, 1, 1, 0, 1),
            frame(15, 1, 1, 0, 0),
        ];
        let rows = infer_routes(&topo, &options(), &frames).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].row["open_signal"], "S");
        assert_eq!(rows[0].row["route_mode"], "列车通过");
        assert_eq!(rows[0].row["complete_route_segment_count"], 2);
        assert_eq!(rows[0].row["complete_signal_chain"], "S→M→X");
    }
    #[test]
    fn station_context_does_not_duplicate_same_name_into_other_yard() {
        let states = json!({"__station":"114793906","__sourceFormat":"tdcs","signal:S":{"code":2}});
        let mut signal = super::tests::topology().signals[0].clone();
        signal.code = "1147939010300001".into();
        assert_eq!(state_for_signal(&states, &signal), None);
        signal.code = "1147939060300001".into();
        assert_eq!(state_for_signal(&states, &signal), Some(2));
    }
    #[test]
    fn started_route_is_not_truncated_when_same_signal_reopens() {
        let topo = super::tests::topology();
        let frames = vec![
            frame(1, 1, 1, 0, 0),
            frame(2, 1, 1, 2, 2),
            frame(5, 2, 1, 2, 2),
            frame(10, 1, 1, 2, 2),
            frame(12, 1, 1, 1, 2),
            frame(20, 2, 1, 1, 2),
            frame(30, 1, 1, 1, 2),
            frame(45, 1, 1, 1, 1),
            frame(50, 1, 1, 0, 1),
            frame(55, 1, 1, 0, 0),
        ];
        let routes = infer_routes(&topo, &options(), &frames).unwrap();
        assert_eq!(routes[0].row["route_end_time"], format_moment(Some(50000)));
        assert!(!routes[0].evidence.is_empty());
    }
}
