//! SQLite `.map` station geometry, topology adjacency, and metadata loader.
//! Matches `signal_route_map.py` WKB decoding (with -Y flip), layer tables,
//! signal adjacency, turnout requirements, and switch leg vectors.
use anyhow::{bail, Context, Result};
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MapFeature {
    pub feature_type: String,
    pub code: String,
    pub name: String,
    pub parts: Vec<Vec<[f64; 2]>>,
    pub angle: f64,
    pub category: i64,
    pub direction: i64,
    pub posi_side: i64,
    pub function_type: i64,
    pub install_type: i64,
    pub attach: i64,
    pub source_code: String,
    pub location: String,
    pub is_surveying: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StationMapData {
    pub station_code: String,
    pub station_name: String,
    pub bounds: [f64; 4],
    pub features: Vec<MapFeature>,
    pub signal_adjacent_tracks: HashMap<String, Vec<String>>,
    pub track_switch_requirements: HashMap<String, HashMap<String, i64>>,
    #[serde(default, skip_serializing)]
    pub double_slip_companions: HashMap<String, String>,
    pub switch_leg_vectors: HashMap<String, Vec<[f64; 2]>>,
    pub counts: HashMap<String, usize>,
}

fn table_exists(db: &Connection, name: &str) -> Result<bool> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1)",
        [name],
        |row| row.get(0),
    )
    .with_context(|| format!("读取地图表结构失败：{name}"))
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

fn col_or_zero(cols: &HashSet<String>, alias: &str, name: &str) -> String {
    if cols.contains(name) {
        format!("COALESCE({alias}.{name},0)")
    } else {
        "0".to_owned()
    }
}

/// Read WKB Point (1), LineString (2), or MultiLineString (5), flipping Y to match Qt scene coordinates.
pub fn parse_wkb(data: &[u8]) -> Vec<Vec<[f64; 2]>> {
    fn read_u32(data: &[u8], off: &mut usize, le: bool) -> Option<u32> {
        let bytes: [u8; 4] = data.get(*off..*off + 4)?.try_into().ok()?;
        *off += 4;
        Some(if le {
            u32::from_le_bytes(bytes)
        } else {
            u32::from_be_bytes(bytes)
        })
    }
    fn read_f64(data: &[u8], off: &mut usize, le: bool) -> Option<f64> {
        let bytes: [u8; 8] = data.get(*off..*off + 8)?.try_into().ok()?;
        *off += 8;
        Some(if le {
            f64::from_le_bytes(bytes)
        } else {
            f64::from_be_bytes(bytes)
        })
    }
    fn read_geom(data: &[u8], off: &mut usize, out: &mut Vec<Vec<[f64; 2]>>) -> Option<()> {
        let endian = *data.get(*off)?;
        *off += 1;
        let le = endian == 1;
        let geom_type = read_u32(data, off, le)?;
        let base_type = geom_type & 0xFF;
        let dims = if geom_type & 0x8000_0000 != 0 { 3 } else { 2 };
        if geom_type & 0x2000_0000 != 0 {
            // EWKB SRID
            *off += 4;
        }
        match base_type {
            1 => {
                let x = read_f64(data, off, le)?;
                let y = read_f64(data, off, le)?;
                if dims == 3 {
                    let _ = read_f64(data, off, le)?;
                }
                out.push(vec![[x, -y]]);
            }
            2 => {
                let count = read_u32(data, off, le)? as usize;
                let mut pts = Vec::with_capacity(count.min(65536));
                for _ in 0..count {
                    let x = read_f64(data, off, le)?;
                    let y = read_f64(data, off, le)?;
                    if dims == 3 {
                        let _ = read_f64(data, off, le)?;
                    }
                    pts.push([x, -y]);
                }
                if !pts.is_empty() {
                    out.push(pts);
                }
            }
            5 => {
                let count = read_u32(data, off, le)? as usize;
                for _ in 0..count {
                    read_geom(data, off, out)?;
                }
            }
            _ => {}
        }
        Some(())
    }

    if data.len() < 5 {
        return Vec::new();
    }
    let mut off = 0;
    let mut out = Vec::new();
    let _ = read_geom(data, &mut off, &mut out);
    out
}

fn parse_switch_requirement_sequence(switches: &str, positions: &str) -> Vec<(String, Option<i64>)> {
    let switch_codes: Vec<&str> = switches
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    let pos_vals: Vec<&str> = positions
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if pos_vals.len() != switch_codes.len() * 2 {
        return Vec::new();
    }
    switch_codes
        .iter()
        .enumerate()
        .map(|(idx, code)| {
            let a = pos_vals[idx * 2];
            let b = pos_vals[idx * 2 + 1];
            let val = if (a == "1" && b == "2") || (a == "2" && b == "1") {
                Some(2)
            } else if (a == "1" && b == "3") || (a == "3" && b == "1") {
                Some(3)
            } else {
                None
            };
            ((*code).to_owned(), val)
        })
        .collect()
}

fn parse_switch_requirements(switches: &str, positions: &str) -> HashMap<String, i64> {
    parse_switch_requirement_sequence(switches, positions)
        .into_iter()
        .filter_map(|(code, val)| Some((code, val?)))
        .collect()
}

fn switch_yard<'a>(code: &'a str, sw_yard: &'a HashMap<String, String>) -> &'a str {
    sw_yard
        .get(code)
        .map(String::as_str)
        .unwrap_or_else(|| code.get(..9).unwrap_or(code))
}

fn extract_double_slips(
    by_leg: &BTreeMap<String, [BTreeSet<(String, i64)>; 2]>,
    sw_yard: &HashMap<String, String>,
    out: &mut HashMap<String, String>,
) {
    for a in by_leg.keys() {
        if out.contains_key(a) {
            continue;
        }
        let legs_a = &by_leg[a];
        if legs_a[0].is_empty() || legs_a[1].is_empty() {
            continue;
        }
        let yard_a = switch_yard(a, sw_yard);
        let mut matched: Option<(String, String, String)> = None;
        'search: for (b, lb) in &legs_a[0] {
            if b == a || out.contains_key(b) || switch_yard(b, sw_yard) != yard_a {
                continue;
            }
            for (d, ld) in &legs_a[1] {
                if d == a || d == b || lb != ld || out.contains_key(d) || switch_yard(d, sw_yard) != yard_a {
                    continue;
                }
                let opp_idx = if *lb == 2 { 1 } else { 0 };
                let Some(b_opp) = by_leg.get(b).map(|legs| &legs[opp_idx]) else {
                    continue;
                };
                let Some(d_opp) = by_leg.get(d).map(|legs| &legs[opp_idx]) else {
                    continue;
                };
                let mut candidates = b_opp.iter().filter_map(|(c, lc)| {
                    (*lc == 2
                        && c != a
                        && c != b
                        && c != d
                        && !out.contains_key(c)
                        && switch_yard(c, sw_yard) == yard_a
                        && d_opp.contains(&(c.clone(), 3)))
                    .then_some(c)
                });
                if let Some(c) = candidates.next() {
                    if candidates.next().is_none() {
                        matched = Some((c.clone(), b.clone(), d.clone()));
                        break 'search;
                    }
                }
            }
        }
        if let Some((c, b, d)) = matched {
            out.insert(a.clone(), c.clone());
            out.insert(c, a.clone());
            out.insert(b.clone(), d.clone());
            out.insert(d, b);
        }
    }
}

/// Infer symmetric companion pairs (`A <-> C`, `B <-> D`) for double-slip turnouts
/// (复式交分道岔) from map topology. Scissors crossovers have opposite leg polarity
/// (`lb != ld`) and are excluded by the strict `lb == ld, lc1 == 2, lc2 == 3` 4-cycle check.
pub fn double_slip_companions(db: &Connection, station_code: &str) -> Result<HashMap<String, String>> {
    let prefix = station_code.get(..7).unwrap_or(station_code);
    let pattern = format!("{prefix}%");
    let mut sw_yard = HashMap::new();
    if table_exists(db, "t_switch_comm")? {
        let cols = table_columns(db, "t_switch_comm");
        if cols.contains("code") {
            let st_sql = if cols.contains("stcode") {
                "COALESCE(CAST(stcode AS TEXT),'')"
            } else {
                "''"
            };
            let sql = format!("SELECT COALESCE(code,''), {st_sql} FROM t_switch_comm WHERE stcode LIKE ?1");
            let mut stmt = db.prepare(&sql)?;
            let rows = stmt.query_map([&pattern], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })?;
            for row in rows {
                let (code, st) = row?;
                if !code.is_empty() {
                    let yard = if st.is_empty() {
                        code.get(..9).unwrap_or(&code).to_owned()
                    } else {
                        st
                    };
                    sw_yard.insert(code, yard);
                }
            }
        }
    }

    let mut out = HashMap::new();

    // Primary source: physical turnout leg connectivity in `t_switch_loc`.
    if table_exists(db, "t_switch_loc")? {
        let cols = table_columns(db, "t_switch_loc");
        if cols.contains("s_code") && cols.contains("t_code") && cols.contains("location") {
            let mut track_switches: BTreeMap<String, Vec<(String, i64)>> = BTreeMap::new();
            let mut stmt = db.prepare(
                "SELECT COALESCE(s_code,''), COALESCE(t_code,''), CAST(location AS TEXT) \
                 FROM t_switch_loc WHERE stcode LIKE ?1",
            )?;
            let rows = stmt.query_map([&pattern], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })?;
            for row in rows {
                let (s_code, t_code, loc) = row?;
                let leg = match loc.trim() {
                    "2" => 2,
                    "3" => 3,
                    _ => continue,
                };
                if !s_code.is_empty() && !t_code.is_empty() {
                    track_switches.entry(t_code).or_default().push((s_code, leg));
                }
            }
            let mut by_leg: BTreeMap<String, [BTreeSet<(String, i64)>; 2]> = BTreeMap::new();
            for items in track_switches.values() {
                if let [(s1, l1), (s2, l2)] = items.as_slice() {
                    if s1 != s2 {
                        by_leg
                            .entry(s1.clone())
                            .or_default()[(*l1 - 2) as usize]
                            .insert((s2.clone(), *l2));
                        by_leg
                            .entry(s2.clone())
                            .or_default()[(*l2 - 2) as usize]
                            .insert((s1.clone(), *l1));
                    }
                }
            }
            extract_double_slips(&by_leg, &sw_yard, &mut out);
        }
    }

    // Supplement from `t_track_circuit_comm` for maps with missing or incomplete `t_switch_loc`.
    if table_exists(db, "t_track_circuit_comm")? {
        let tc_cols = table_columns(db, "t_track_circuit_comm");
        if tc_cols.contains("switches") && tc_cols.contains("positions") {
            let mut edge_pairs: BTreeMap<(String, String), BTreeSet<(i64, i64)>> = BTreeMap::new();
            let mut stmt = db.prepare(
                "SELECT COALESCE(switches,''), COALESCE(positions,'') FROM t_track_circuit_comm \
                 WHERE stcode LIKE ?1 AND COALESCE(switches,'')<>''",
            )?;
            let rows = stmt.query_map([&pattern], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })?;
            for row in rows {
                let (switches, positions) = row?;
                let seq = parse_switch_requirement_sequence(&switches, &positions);
                for win in seq.windows(2) {
                    if let [(s1, Some(v1)), (s2, Some(v2))] = win {
                        if s1 != s2 {
                            edge_pairs
                                .entry((s1.clone(), s2.clone()))
                                .or_default()
                                .insert((*v1, *v2));
                            edge_pairs
                                .entry((s2.clone(), s1.clone()))
                                .or_default()
                                .insert((*v2, *v1));
                        }
                    }
                }
            }
            let mut tc_by_leg: BTreeMap<String, [BTreeSet<(String, i64)>; 2]> = BTreeMap::new();
            for ((s1, s2), pairs) in edge_pairs {
                if pairs.len() == 1 {
                    let (v1, v2) = *pairs.iter().next().unwrap();
                    tc_by_leg
                        .entry(s1)
                        .or_default()[(v1 - 2) as usize]
                        .insert((s2, v2));
                }
            }
            extract_double_slips(&tc_by_leg, &sw_yard, &mut out);
        }
    }

    Ok(out)
}

fn compute_switch_leg_vectors(features: &[MapFeature]) -> HashMap<String, Vec<[f64; 2]>> {
    let mut endpoints: HashMap<(i64, i64), Vec<[f64; 2]>> = HashMap::new();
    let quant = |v: f64| -> i64 { (v * 100.0).round() as i64 };
    for f in features.iter().filter(|f| f.feature_type == "轨道") {
        for part in &f.parts {
            if part.len() < 2 {
                continue;
            }
            for (ep, nb) in [
                (part[0], part[1]),
                (part[part.len() - 1], part[part.len() - 2]),
            ] {
                let dx = nb[0] - ep[0];
                let dy = nb[1] - ep[1];
                let len = (dx * dx + dy * dy).sqrt();
                if len <= 1e-9 {
                    continue;
                }
                endpoints
                    .entry((quant(ep[0]), quant(ep[1])))
                    .or_default()
                    .push([dx / len, dy / len]);
            }
        }
    }
    let mut result = HashMap::new();
    for f in features.iter().filter(|f| f.feature_type == "道岔") {
        let Some(p) = f.parts.first().and_then(|part| part.first()) else {
            continue;
        };
        let mut vecs: Vec<[f64; 2]> = Vec::new();
        if let Some(cands) = endpoints.get(&(quant(p[0]), quant(p[1]))) {
            for &[vx, vy] in cands {
                if vecs.iter().any(|&[ox, oy]| vx * ox + vy * oy > 0.999) {
                    continue;
                }
                vecs.push([vx, vy]);
            }
        }
        result.insert(f.code.clone(), vecs);
    }
    result
}

/// Load complete station geometry, labels, adjacency, and turnout requirements for map playback.
pub fn load_station_map(map_path: &Path, station_code: &str) -> Result<StationMapData> {
    let db = Connection::open_with_flags(map_path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .with_context(|| format!("打开站场地图失败：{}", map_path.display()))?;
    let prefix = station_code.get(..7).unwrap_or(station_code).to_owned();
    let pattern = format!("{prefix}%");

    let station_name = if table_exists(&db, "t_station")? {
        let cols = table_columns(&db, "t_station");
        let order = if cols.contains("yard_code") {
            "ORDER BY CASE WHEN yard_code='00' THEN 0 ELSE 1 END, code LIMIT 1"
        } else {
            "ORDER BY code LIMIT 1"
        };
        let sql = format!("SELECT COALESCE(name,'') FROM t_station WHERE code LIKE ?1 {order}");
        db.prepare(&sql)
            .and_then(|mut s| s.query_row([&pattern], |r| r.get::<_, String>(0)).optional())
            .with_context(|| "查询 t_station 失败")?
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| prefix.clone())
    } else {
        prefix.clone()
    };

    let mut features = Vec::new();
    let mut counts: HashMap<String, usize> = [
        ("轨道", 0),
        ("轨道电路", 0),
        ("信号机", 0),
        ("道岔", 0),
        ("道岔股道", 0),
        ("绝缘节", 0),
        ("土挡", 0),
        ("标签", 0),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_owned(), v))
    .collect();

    for (kind, table) in [
        ("轨道", "track"),
        ("轨道电路", "track_circuit"),
        ("信号机", "signal"),
        ("道岔", "switch"),
        ("绝缘节", "insulation"),
        ("土挡", "bumper"),
    ] {
        let comm_table = format!("t_{table}_comm");
        let graph_table = format!("t_{table}_graph");
        if !table_exists(&db, &comm_table)? || !table_exists(&db, &graph_table)? {
            continue;
        }
        let comm = table_columns(&db, &comm_table);
        let graph = table_columns(&db, &graph_table);
        let sql = format!(
            "SELECT c.code, COALESCE(c.name,''), g.geom, {}, {}, {}, {}, {}, {}, {} \
             FROM {graph_table} g JOIN {comm_table} c ON c.code=g.code WHERE c.stcode LIKE ?1",
            col_or_zero(&graph, "g", "angle"),
            col_or_zero(&comm, "c", "category"),
            col_or_zero(&comm, "c", "direction"),
            col_or_zero(&comm, "c", "posi_side"),
            col_or_zero(&comm, "c", "function_type"),
            col_or_zero(&comm, "c", "install_type"),
            col_or_zero(&comm, "c", "attach"),
        );
        let mut stmt = db
            .prepare(&sql)
            .with_context(|| format!("加载 {kind} 图元失败"))?;
        let rows = stmt.query_map([&pattern], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Vec<u8>>(2)?,
                r.get::<_, f64>(3)?,
                r.get::<_, i64>(4)?,
                r.get::<_, i64>(5)?,
                r.get::<_, i64>(6)?,
                r.get::<_, i64>(7)?,
                r.get::<_, i64>(8)?,
                r.get::<_, i64>(9)?,
            ))
        })?;
        for row in rows {
            let (code, name, geom, angle, category, direction, posi_side, function_type, install_type, attach) = row?;
            let parts = parse_wkb(&geom);
            if parts.is_empty() {
                continue;
            }
            *counts.entry(kind.to_owned()).or_insert(0) += 1;
            features.push(MapFeature {
                feature_type: kind.to_owned(),
                code,
                name,
                parts,
                angle,
                category,
                direction,
                posi_side,
                function_type,
                install_type,
                attach,
                source_code: String::new(),
                location: String::new(),
                is_surveying: true,
            });
        }
    }

    if table_exists(&db, "t_track_geom")? {
        let mut stmt = db.prepare("SELECT code FROM t_track_geom")?;
        let surveyed: HashSet<String> = stmt
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<std::result::Result<_, _>>()?;
        for f in features.iter_mut().filter(|f| f.feature_type == "轨道") {
            f.is_surveying = surveyed.contains(&f.code);
        }
    }

    if table_exists(&db, "t_switch_loc")? {
        let cols = table_columns(&db, "t_switch_loc");
        let id_col = if cols.contains("id") {
            "CAST(id AS TEXT)"
        } else {
            "CAST(rowid AS TEXT)"
        };
        let sql = format!(
            "SELECT {id_col}, COALESCE(s_code,''), CAST(location AS TEXT), geom FROM t_switch_loc WHERE stcode LIKE ?1"
        );
        let mut stmt = db.prepare(&sql)?;
        let rows = stmt.query_map([&pattern], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Vec<u8>>(3)?,
            ))
        })?;
        for row in rows {
            let (code, source_code, location, geom) = row?;
            let parts = parse_wkb(&geom);
            if parts.is_empty() {
                continue;
            }
            *counts.entry("道岔股道".to_owned()).or_insert(0) += 1;
            features.push(MapFeature {
                feature_type: "道岔股道".to_owned(),
                code,
                name: String::new(),
                parts,
                angle: 0.0,
                category: 0,
                direction: 0,
                posi_side: 0,
                function_type: 0,
                install_type: 0,
                attach: 0,
                source_code,
                location,
                is_surveying: true,
            });
        }
    }

    if table_exists(&db, "t_label_graph")? {
        let cols = table_columns(&db, "t_label_graph");
        let lblcode_sql = if cols.contains("lblcode") {
            "COALESCE(lblcode,'')"
        } else {
            "''"
        };
        let code_sql = if cols.contains("code") {
            "COALESCE(code,'')"
        } else {
            "''"
        };
        let sql = format!(
            "SELECT COALESCE(name,''), COALESCE(category,0), {lblcode_sql}, {code_sql}, COALESCE(angle,0), geom \
             FROM t_label_graph WHERE stcode LIKE ?1 AND COALESCE(category,0) != 2"
        );
        let mut stmt = db.prepare(&sql)?;
        let rows = stmt.query_map([&pattern], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, f64>(4)?,
                r.get::<_, Vec<u8>>(5)?,
            ))
        })?;
        for row in rows {
            let (name, category, lblcode, code, angle, geom) = row?;
            let parts = parse_wkb(&geom);
            if parts.is_empty() || name.is_empty() {
                continue;
            }
            let linked_code = if !lblcode.is_empty() { lblcode } else { code };
            *counts.entry("标签".to_owned()).or_insert(0) += 1;
            features.push(MapFeature {
                feature_type: "标签".to_owned(),
                code: linked_code,
                name,
                parts,
                angle,
                category,
                direction: 0,
                posi_side: 0,
                function_type: 0,
                install_type: 0,
                attach: 0,
                source_code: String::new(),
                location: String::new(),
                is_surveying: true,
            });
        }
    }

    // Signal adjacency via insulation nodes -> track circuits
    let mut signal_adjacent_tracks: HashMap<String, Vec<String>> = HashMap::new();
    if table_exists(&db, "t_insulation_comm")? && table_exists(&db, "t_track_circuit_comm")? {
        let ins_cols = table_columns(&db, "t_insulation_comm");
        let tc_cols = table_columns(&db, "t_track_circuit_comm");
        if ins_cols.contains("upsignal")
            && ins_cols.contains("downsignal")
            && tc_cols.contains("from_code")
            && tc_cols.contains("to_code")
        {
            let mut nodes_by_sig: HashMap<String, HashSet<String>> = HashMap::new();
            let mut stmt = db.prepare(
                "SELECT code, COALESCE(upsignal,''), COALESCE(downsignal,'') FROM t_insulation_comm WHERE stcode LIKE ?1",
            )?;
            let rows = stmt.query_map([&pattern], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?))
            })?;
            for row in rows {
                let (node, up, down) = row?;
                for sig in [up, down] {
                    if !sig.is_empty() {
                        nodes_by_sig.entry(sig).or_default().insert(node.clone());
                    }
                }
            }
            let mut tracks_by_node: HashMap<String, HashSet<String>> = HashMap::new();
            let mut stmt = db.prepare(
                "SELECT code, COALESCE(from_code,''), COALESCE(to_code,'') FROM t_track_circuit_comm \
                 WHERE stcode LIKE ?1 OR substr(from_code,1,7)=?2 OR substr(to_code,1,7)=?2",
            )?;
            let rows = stmt.query_map(rusqlite::params![&pattern, &prefix], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?))
            })?;
            for row in rows {
                let (edge, from_c, to_c) = row?;
                for n in [from_c, to_c] {
                    if !n.is_empty() {
                        tracks_by_node.entry(n).or_default().insert(edge.clone());
                    }
                }
            }
            for (sig, nodes) in nodes_by_sig {
                let mut set = HashSet::new();
                for n in nodes {
                    if let Some(ts) = tracks_by_node.get(&n) {
                        set.extend(ts.iter().cloned());
                    }
                }
                let mut list: Vec<String> = set.into_iter().collect();
                list.sort();
                signal_adjacent_tracks.insert(sig, list);
            }
        }
    }

    // Track switch requirements
    let mut track_switch_requirements = HashMap::new();
    if table_exists(&db, "t_track_circuit_comm")? {
        let tc_cols = table_columns(&db, "t_track_circuit_comm");
        if tc_cols.contains("switches") && tc_cols.contains("positions") {
            let mut stmt = db.prepare(
                "SELECT code, COALESCE(switches,''), COALESCE(positions,'') FROM t_track_circuit_comm \
                 WHERE stcode LIKE ?1 AND COALESCE(switches,'')<>''",
            )?;
            let rows = stmt.query_map([&pattern], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?))
            })?;
            for row in rows {
                let (code, switches, positions) = row?;
                let reqs = parse_switch_requirements(&switches, &positions);
                if !reqs.is_empty() {
                    track_switch_requirements.insert(code, reqs);
                }
            }
        }
    }

    let mut bounds = [f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY];
    for f in &features {
        for part in &f.parts {
            for p in part {
                bounds[0] = bounds[0].min(p[0]);
                bounds[1] = bounds[1].min(p[1]);
                bounds[2] = bounds[2].max(p[0]);
                bounds[3] = bounds[3].max(p[1]);
            }
        }
    }
    if features.is_empty() || !bounds[0].is_finite() {
        bail!("地图没有可显示的站场图元，请检查站码 {prefix}");
    }

    let double_slip_companions = double_slip_companions(&db, &prefix)?;
    let switch_leg_vectors = compute_switch_leg_vectors(&features);

    Ok(StationMapData {
        station_code: prefix,
        station_name,
        bounds,
        features,
        signal_adjacent_tracks,
        track_switch_requirements,
        double_slip_companions,
        switch_leg_vectors,
        counts,
    })
}

/// Extract lightweight device metadata for Digit INI mapping & CLI.
pub fn device_metadata(map_path: &Path, station_code: &str) -> Result<Vec<Value>> {
    let db = Connection::open_with_flags(map_path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .with_context(|| format!("打开站场地图失败：{}", map_path.display()))?;
    let prefix = station_code.get(..7).unwrap_or(station_code);
    let pattern = format!("{prefix}%");
    let mut out = Vec::new();
    for (kind, table) in [
        ("signal", "signal"),
        ("switch", "switch"),
        ("track", "track_circuit"),
    ] {
        let comm_table = format!("t_{table}_comm");
        if !table_exists(&db, &comm_table)? {
            continue;
        }
        let cols = table_columns(&db, &comm_table);
        let sql = format!(
            "SELECT code, COALESCE(name,''), {}, {} FROM {comm_table} WHERE stcode LIKE ?1",
            col_or_zero(&cols, &comm_table, "function_type"),
            col_or_zero(&cols, &comm_table, "attach"),
        );
        let mut stmt = db.prepare(&sql)?;
        let rows = stmt.query_map([&pattern], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, i64>(3)?,
            ))
        })?;
        for row in rows {
            let (code, name, function_type, attach) = row?;
            out.push(json!({
                "kind": kind,
                "code": code,
                "name": name,
                "functionType": function_type,
                "attach": attach,
            }));
        }
    }
    Ok(out)
}

/// Query station display name from a SQLite `.map` file.
pub fn station_name_from_map(map_path: &Path, station_code: &str) -> Result<Option<String>> {
    let db = Connection::open_with_flags(map_path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    if !table_exists(&db, "t_station")? {
        return Ok(None);
    }
    let prefix = station_code.get(..7).unwrap_or(station_code);
    let pattern = format!("{prefix}%");
    let cols = table_columns(&db, "t_station");
    let order = if cols.contains("yard_code") {
        "ORDER BY CASE WHEN yard_code='00' THEN 0 ELSE 1 END, code LIMIT 1"
    } else {
        "ORDER BY code LIMIT 1"
    };
    let sql = format!("SELECT COALESCE(name,'') FROM t_station WHERE code LIKE ?1 {order}");
    let name = db
        .prepare(&sql)?
        .query_row([&pattern], |r| r.get::<_, String>(0))
        .optional()?;
    Ok(name.filter(|s| !s.is_empty()))
}
