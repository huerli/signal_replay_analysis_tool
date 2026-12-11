//! Offline CL01 and Record decoding. Bit addresses in packets are zero based.
pub mod audit;
pub mod code_map;
pub mod duration_audit;
pub mod history;
pub mod map_data;
mod map_path;
pub mod mapping;
pub use map_path::{config_stations, resolve_endpoint_map, resolve_map_path, validate_map_subdir, ConfigStation};
pub mod query_result;
pub mod routes;
pub mod server_audit;
pub mod stations;
use anyhow::{bail, Context, Result};
use chrono::{DateTime, FixedOffset};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, HashSet},
    fs,
    io::{BufWriter, Write},
    path::{Path, PathBuf},
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Packet {
    pub kind: String,
    pub count: usize,
    pub epoch: i64,
    pub sequence: Option<u32>,
    pub source_code: String,
    pub target_code: String,
    pub payload: Vec<u8>,
    pub changes: Vec<(usize, u8)>,
    pub source_format: String,
}
fn hex(s: &str) -> Result<Vec<u8>> {
    s.split_whitespace()
        .map(|w| {
            if w.len() != 2 {
                bail!("十六进制字节必须为两位")
            };
            Ok(u8::from_str_radix(w, 16)?)
        })
        .collect()
}
pub fn decode_packet(raw: &[u8]) -> Result<Packet> {
    if raw.len() < 23 || raw[0] != 0x8f {
        bail!("报文头错误或报文不足23字节")
    }
    if raw[7..10] != [0, 0, 0xe0] || raw[10] != 0x17 || ![0x80, 0x81].contains(&raw[11]) {
        bail!("不是CL01 17/80或17/81报文")
    }
    let count = u16::from_le_bytes([raw[12], raw[13]]) as usize;
    let full = raw[11] == 0x80;
    let size = if full { count.div_ceil(8) } else { count * 2 };
    let expected = 18 + size + 5;
    if raw.len() != expected && !(full && raw.len() == expected + 1 && raw[raw.len() - 6] == 0) {
        bail!("报文长度不符：预期{expected}，实际{}", raw.len())
    }
    if raw[raw.len() - 1] != 0xff {
        bail!("报文结尾不是ff")
    }
    let payload = raw[18..18 + size].to_vec();
    let changes = if full {
        vec![]
    } else {
        payload
            .as_chunks::<2>()
            .0
            .iter()
            .map(|w| {
                let x = u16::from_le_bytes([w[0], w[1]]);
                ((x & 0x7fff) as usize, (x >> 15) as u8)
            })
            .collect()
    };
    Ok(Packet {
        kind: if full { "full" } else { "change" }.into(),
        count,
        epoch: u32::from_le_bytes(raw[14..18].try_into()?) as i64,
        sequence: Some(u32::from_le_bytes(
            raw[raw.len() - 5..raw.len() - 1].try_into()?,
        )),
        source_code: String::from_utf8(raw[4..7].to_vec())?,
        target_code: String::from_utf8(raw[1..4].to_vec())?,
        payload,
        changes,
        source_format: "whole_pack_hex".into(),
    })
}
pub fn decode_record(line: &str) -> Result<Packet> {
    let re = Regex::new(
        r"收到监测互联互通全量数据包:\s*([A-Za-z0-9]+)\s*,\s*time:\s*(\d+)\s*,\s*hex:\s*(.*?)\s*$",
    )?;
    let c = re.captures(line).context("Record日志缺少站码/time/hex")?;
    let payload = hex(&c[3])?;
    if payload.is_empty() {
        bail!("Record位图为空")
    }
    let epoch = c[2].parse()?;
    DateTime::from_timestamp(epoch, 0).context("Record时间戳无效")?;
    Ok(Packet {
        kind: "full".into(),
        count: payload.len() * 8,
        epoch,
        sequence: None,
        source_code: c[1].into(),
        target_code: String::new(),
        payload,
        changes: vec![],
        source_format: "record".into(),
    })
}
fn text(path: &Path) -> Result<String> {
    let b = fs::read(path)?;
    if b.starts_with(&[0xff, 0xfe]) {
        return Ok(encoding_rs::UTF_16LE.decode(&b[2..]).0.into_owned());
    }
    if b.starts_with(&[0xfe, 0xff]) {
        return Ok(encoding_rs::UTF_16BE.decode(&b[2..]).0.into_owned());
    }
    Ok(match String::from_utf8(b) {
        Ok(mut s) => {
            let prefix = s.len() - s.trim_start_matches('\u{feff}').len();
            if prefix != 0 {
                s.drain(..prefix);
            }
            s
        }
        Err(error) => encoding_rs::GB18030.decode(error.as_bytes()).0.into_owned(),
    })
}
/// Serialize directly to a buffered file instead of allocating another complete
/// replay in memory. Explicit flushing also propagates final write failures.
pub(crate) fn write_json(path: &Path, value: &impl Serialize, pretty: bool) -> Result<()> {
    let mut writer = BufWriter::with_capacity(256 * 1024, fs::File::create(path)?);
    if pretty {
        serde_json::to_writer_pretty(&mut writer, value)?;
    } else {
        serde_json::to_writer(&mut writer, value)?;
    }
    writer.flush()?;
    Ok(())
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DigitPoint {
    pub index: i64,
    pub name: String,
    pub ad: i64,
    pub point_type: i64,
    pub inverted: i64,
    pub unit: i64,
}
pub fn load_digit(path: &Path) -> Result<Vec<DigitPoint>> {
    // CSM exports can append numeric fields after the unit. AD is the first
    // numeric field after the point name in both short and extended records.
    let re = Regex::new(
        r"^\s*(\d+)\s*=(.+?),\s*(-?\d+)\s*,\s*(-?\d+)\s*,\s*(-?\d+)\s*,\s*(-?\d+)(?:\s*,\s*-?\d+)*\s*,?\s*$",
    )?;
    let mut points = vec![];
    let mut ads = HashSet::new();
    for (line_no, line) in text(path)?.lines().enumerate() {
        if let Some(c) = re.captures(line) {
            let ad = c[3].parse()?;
            if !ads.insert(ad) {
                bail!("Digit AD重复: {ad}（第 {} 行，{}）", line_no + 1, c[2].trim())
            }
            points.push(DigitPoint {
                index: c[1].parse()?,
                name: c[2].trim().into(),
                ad,
                point_type: c[4].parse()?,
                inverted: c[5].parse()?,
                unit: c[6].parse()?,
            });
        }
    }
    if points.is_empty() {
        bail!("Digit INI中没有开关量点")
    }
    Ok(points)
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnalysisTuning {
    pub route_window: i64,
    pub max_route_depth: usize,
    pub max_candidates: usize,
    pub signal_open_timeout: i64,
    pub switch_transition_timeout: i64,
}
impl Default for AnalysisTuning {
    fn default() -> Self {
        Self {
            route_window: 300,
            max_route_depth: 128,
            max_candidates: 500,
            signal_open_timeout: 300,
            switch_transition_timeout: 10,
        }
    }
}
#[derive(Debug, Clone)]
pub struct AnalysisOptions {
    pub logs: Vec<PathBuf>,
    pub config: PathBuf,
    pub output_dir: PathBuf,
    pub full_only: bool,
    pub source_format: String,
    pub record_source_filter: Option<String>,
    pub map_devices: Vec<Value>,
    pub map_path: Option<PathBuf>,
    pub station_code: String,
    pub track_occupied_timeout: i64,
    pub tuning: AnalysisTuning,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnalysisResult {
    pub frames: Vec<Value>,
    pub devices: Vec<Value>,
    pub summary: Value,
}
fn timestamp(epoch: i64) -> String {
    DateTime::from_timestamp(epoch, 0)
        .map(|d| {
            d.with_timezone(&FixedOffset::east_opt(28800).unwrap())
                .format("%Y-%m-%d %H:%M:%S")
                .to_string()
        })
        .unwrap_or_default()
}
fn bit(payload: &[u8], i: usize) -> Option<u8> {
    payload.get(i / 8).map(|b| (b >> (i % 8)) & 1)
}
fn reference(s: &str, light: bool) -> Result<Value> {
    let p: Vec<_> = s.split(';').collect();
    if p.len() != 4 {
        bail!("码位配置不合法: {s}")
    }
    Ok(
        json!({"name":p[0],"code":if light {Some(p[1].parse::<i64>()?)}else{None},"isLogic":p[if light{2}else{1}].parse::<i64>()?,"invertBit":if light{0}else{p[2].parse::<i64>()?},"adNum":p[3].parse::<usize>()?}),
    )
}
fn config(path: &Path, map_devices: &[Value]) -> Result<(Vec<Value>, Vec<DigitPoint>, Value)> {
    if path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .eq_ignore_ascii_case("ini")
    {
        let points = load_digit(path)?;
        // Digit does not declare device kinds. H/B and L/U are ambiguous
        // without the map's feature metadata; preserve raw points only.
        return Ok((digit_devices(&points, map_devices), points, json!({})));
    }

    let root: Value = serde_json::from_str(&text(path)?)?;
    let points = serde_json::from_value(root["digitPoints"].clone()).unwrap_or_default();
    if let Some(copies) = root["copiedYards"].as_array().filter(|entries| !entries.is_empty()) {
        let mut devices = Vec::new();
        let mut tables = serde_json::Map::new();
        for yard in std::iter::once(&root).chain(copies) {
            let station = yard["stationCode"].as_str().context("复制场码位缺少场码")?;
            let (mut yard_devices, table) = parse_device_table(yard)?;
            if tables.insert(station.to_owned(), table).is_some() {
                bail!("复制码位包含重复场码 {station}");
            }
            for d in &mut yard_devices {
                let kind = d["kind"].as_str().unwrap();
                let name = d["name"].as_str().unwrap();
                d["id"] = json!(format!("{kind}:{station}|{name}"));
                d["station"] = json!(station);
            }
            devices.extend(yard_devices);
        }
        return Ok((devices, points, json!({"yardTables":tables})));
    }
    let (devices, table) = parse_device_table(&root)?;
    Ok((devices, points, table))
}

fn parse_device_table(root: &Value) -> Result<(Vec<Value>, Value)> {
    let table = if let Some(s) = root["codeMapData"].as_str() {
        serde_json::from_str::<Value>(s)?
    } else {
        root["codeMapData"].clone()
    };
    if !table.is_object() {
        bail!("配置缺少codeMapData")
    }
    let mut devices = vec![];
    for (key, kind) in [
        ("lightList", "signal"),
        ("switchList", "switch"),
        ("railwayList", "track"),
    ] {
        for entry in table[key].as_array().into_iter().flatten() {
            let cells: Vec<_> = entry
                .as_str()
                .context("设备配置须为字符串")?
                .split(',')
                .collect();
            if cells.len() < 2 {
                bail!("设备配置缺少名称/默认值")
            };
            let start = if kind == "track" { 8 } else { 2 };
            if cells.len() < start {
                bail!("区段配置不完整")
            };
            let refs = cells[start..]
                .iter()
                .map(|s| reference(s, kind != "track"))
                .collect::<Result<Vec<_>>>()?;
            let mut d = json!({"id":format!("{kind}:{}",cells[0]),"kind":kind,"name":cells[0],"default":cells[1].parse::<i64>()?,"refs":refs});
            if kind == "signal" && root["mappingOnly"] == true {
                let meta = &table["signalMetadata"][cells[0]];
                let metadata = json!({"functionType":meta["functionType"],"attach":meta["attach"]});
                d["refs"] = json!(refs
                    .iter()
                    .filter_map(|r| {
                        let suffix = r["name"].as_str()?.rsplit_once('-')?.1;
                        let mut r = r.clone();
                        r["code"] = json!(aspect(suffix, &metadata)?);
                        Some(r)
                    })
                    .collect::<Vec<_>>());
                d["default"] = Value::Null;
            }
            if kind == "track" {
                let red = cells[3].parse::<usize>()?;
                let white = cells[6].parse::<usize>()?;
                if red + white != refs.len() {
                    bail!("区段引用数量不符")
                };
                for i in [2, 5] {
                    if !["0", "2"].contains(&cells[i]) {
                        bail!("未支持的区段运算")
                    }
                }
                d["redCount"] = json!(red);
                d["redCode"] = json!(cells[4].parse::<i64>()?);
                d["whiteCode"] = json!(cells[7].parse::<i64>()?);
            }
            devices.push(d)
        }
    }
    if let Some(aliases) = table["addSwitch"].as_array().filter(|rows| !rows.is_empty()) {
        // Each addSwitch index refers to the original, zero-based switchList.
        let switches: Vec<_> = devices.iter().filter(|d| d["kind"] == "switch").collect();
        let mut names: HashSet<_> = switches.iter().filter_map(|d| d["name"].as_str()).collect();
        let mut added = Vec::with_capacity(aliases.len());
        for row in aliases {
            let (name, index) = row.as_str().and_then(|s| s.split_once(';'))
                .context("补充交分道岔配置缺少名称或关联下标")?;
            let name = name.trim();
            if name.is_empty() || !names.insert(name) {
                bail!("补充交分道岔名称为空或重复：{name}");
            }
            let index = index.trim().parse::<usize>()
                .with_context(|| format!("补充交分道岔 {name} 的关联下标无效"))?;
            let mut device = switches.get(index).copied().cloned()
                .with_context(|| format!("补充交分道岔 {name} 的关联下标 {index} 超出道岔列表"))?;
            device["id"] = json!(format!("switch:{name}"));
            device["name"] = json!(name);
            added.push(device);
        }
        devices.extend(added);
    }
    Ok((devices, table))
}
fn ref_value(
    r: &Value,
    bits: &BTreeMap<usize, u8>,
    table: &Value,
    seen: &mut HashSet<usize>,
    nested: bool,
) -> Option<u8> {
    // Database logic operands may store a physical bit address as decimal text.
    let address = &r["adNum"];
    let ad: usize = match address.as_str() {
        Some(text) => text.trim().parse().ok()?,
        None => address.as_u64()?.try_into().ok()?,
    };
    let logic = r["isLogic"].as_i64().unwrap_or(0) != 0;
    let v = if logic {
        if !seen.insert(ad) {
            return None;
        };
        let item = table["logicList"]
            .as_array()?
            .iter()
            .find(|v| v["logicIndex"].as_u64() == Some(ad as u64))?;
        let vals = item["vals"]
            .as_array()?
            .iter()
            .map(|r| ref_value(r, bits, table, seen, true))
            .collect::<Option<Vec<_>>>()?;
        seen.remove(&ad);
        if vals.is_empty() {
            return None;
        }
        match item["operaType"].as_i64()? {
            0 => vals[0],
            1 => u8::from(vals.iter().all(|v| *v != 0)),
            2 => u8::from(vals.iter().any(|v| *v != 0)),
            3 => vals.iter().fold(0, |a, b| a ^ b),
            4 => u8::from(!vals.iter().all(|v| *v != 0)),
            5 => u8::from(!vals.iter().any(|v| *v != 0)),
            _ => return None,
        }
    } else {
        *bits.get(&ad)?
    };
    Some(
        v ^ if nested && logic {
            0
        } else {
            r["invertBit"].as_u64().unwrap_or(0) as u8
        },
    )
}
fn states(devices: &[Value], bits: &BTreeMap<usize, u8>, table: &Value, baseline: bool) -> Value {
    let mut out = serde_json::Map::new();
    for d in devices {
        if d["digitMapping"] == true {
            out.insert(
                d["id"].as_str().unwrap().into(),
                digit_state(d, bits, baseline),
            );
            continue;
        }
        let refs = d["refs"].as_array().unwrap();
        let rules = d["station"].as_str()
            .and_then(|s| table["yardTables"].get(s))
            .unwrap_or(table);
        let flags = refs
            .iter()
            .map(|r| ref_value(r, bits, rules, &mut HashSet::new(), false))
            .collect::<Option<Vec<_>>>();
        let mut code = None;
        let mut conflict = false;
        if baseline {
            if let Some(flags) = flags {
                code = d["default"].as_i64();
                if d["kind"] == "track" && d.get("redCount").is_some() {
                    let n = d["redCount"].as_u64().unwrap() as usize;
                    let red = flags[..n].contains(&1);
                    let white = flags[n..].contains(&1);
                    if red {
                        code = d["redCode"].as_i64()
                    } else if white {
                        code = d["whiteCode"].as_i64()
                    }
                    conflict = red && white;
                } else {
                    let active: Vec<_> = refs
                        .iter()
                        .zip(flags)
                        .filter(|(_, v)| *v == 1)
                        .filter_map(|(r, _)| r["code"].as_i64())
                        .collect();
                    if let Some(v) = active.first() {
                        code = Some(*v)
                    }
                    conflict = active.iter().collect::<HashSet<_>>().len() > 1;
                }
            }
        }
        out.insert(d["id"].as_str().unwrap().into(),json!({"code":code,"quality":if code.is_some(){"known"}else{"unknown"},"conflict":conflict}));
    }
    Value::Object(out)
}
type DiscardedRecord = (String, String, usize, Option<u32>, String);
type SourceRecords = std::collections::HashMap<(String, usize), (String, String, String)>;
fn write_discarded(
    directory: &Path,
    records: &[DiscardedRecord],
    sources: &SourceRecords,
) -> Result<()> {
    fs::create_dir_all(directory)?;
    let mut writer = csv::Writer::from_path(directory.join("discarded_messages.csv"))?;
    writer.write_record([
        "time",
        "source_file",
        "source_line",
        "sequence",
        "reason",
        "whole_pack_hex",
        "source_ip",
        "source_port",
    ])?;
    for (time, path, line, sequence, reason) in records {
        let details = sources
            .get(&(path.clone(), *line))
            .cloned()
            .unwrap_or_default();
        writer.write_record([
            time.clone(),
            path.clone(),
            line.to_string(),
            sequence.map(|v| v.to_string()).unwrap_or_default(),
            reason.clone(),
            details.0,
            details.1,
            details.2,
        ])?;
    }
    writer.flush()?;
    Ok(())
}
/// Remove only files owned by this analyzer so a reused output directory cannot
/// display stale tables from a different signal source.
pub fn clear_outputs(directory: &Path) -> Result<()> {
    for name in [
        "replay.json",
        "summary.json",
        "full_signal_by_time.csv",
        "digit_points.csv",
        "change_events.csv",
        "anomalies.csv",
        "frame_state_maps.csv",
        "discarded_messages.csv",
        "route_events.csv",
        "routes.json",
        "route_element_index.csv",
        "signal_events.csv",
        "switch_events.csv",
        "track_events.csv",
        "element_mapping.csv",
        "mapping_report.json",
        "duration_anomalies.json",
        "server_anomalies.json",
        "route_anomalies.json",
    ] {
        let path = directory.join(name);
        if path.is_file() {
            fs::remove_file(path)?;
        }
    }
    Ok(())
}
fn log_source(line: &str) -> Option<&'static str> {
    if line.trim_start().trim_start_matches('\u{feff}').starts_with("搜索内容") {
        None
    } else if line.contains("replayYDSignal stationCode:") {
        Some("yd")
    } else if line.contains("update cache.") && (line.contains("staCode:") || line.contains("stationCode:")) {
        Some("tdcs")
    } else if line.contains("whole_pack_hex:") {
        Some("whole_pack_hex")
    } else if line.contains("收到监测互联互通全量数据包:") {
        Some("record")
    } else {
        None
    }
}

fn missing_log_source(expected: &str, found: &HashSet<&str>) -> String {
    let expected = match expected {
        "yd" => "YD 信号服务日志（replayYDSignal）",
        "tdcs" => "TDCS 日志（update cache）",
        _ => "YD 或 TDCS 日志",
    };
    let hints: Vec<_> = [
        ("record", "Record 全量日志"),
        ("whole_pack_hex", "互通完整报文"),
        ("tdcs", "TDCS 日志"),
        ("yd", "YD 信号服务日志"),
    ]
    .into_iter()
    .filter(|(source, _)| found.contains(source))
    .map(|(_, name)| name)
    .collect();
    if hints.is_empty() {
        return format!("所选日志中未找到{expected}，请检查日志文件和信号来源");
    }
    let action = if found.contains("yd") {
        "回放 YD 请选择“信号服务日志”；其他格式请选择“日志回放”及对应格式"
    } else {
        "请选择“日志回放”及对应格式"
    };
    format!("所选文件包含{}，未找到{expected}。{action}", hints.join("、"))
}

fn record_station(line: &str) -> Option<&str> {
    let (_, tail) = line.split_once("收到监测互联互通全量数据包:")?;
    let (station, _) = tail.split_once(',')?;
    let station = station.trim();
    (!station.is_empty() && station.bytes().all(|b| b.is_ascii_alphanumeric())).then_some(station)
}

/// Return Record source codes for matching against the selected station's bitmaps.
pub fn service_record_sources(paths: &[PathBuf], expected: &str) -> Result<Option<Vec<String>>> {
    use std::io::{BufRead, BufReader};
    let mut found = HashSet::new();
    let mut record_stations = std::collections::BTreeSet::new();
    let mut inspect = |line: &str| {
        let Some(source) = log_source(line) else { return false };
        found.insert(source);
        if expected == "yd" && source == "record" {
            if let Some(station) = record_station(line) {
                if !record_stations.contains(station) {
                    record_stations.insert(station.to_owned());
                }
            }
        }
        source == expected
    };
    for path in paths {
        let file = fs::File::open(path).with_context(|| format!("无法打开日志 {}", path.display()))?;
        let mut reader = BufReader::new(file);
        let prefix = reader.fill_buf()?;
        if prefix.starts_with(&[0xff, 0xfe]) || prefix.starts_with(&[0xfe, 0xff]) {
            if text(path)?.lines().any(&mut inspect) {
                return Ok(None);
            }
        } else {
            let mut bytes = Vec::new();
            while reader.read_until(b'\n', &mut bytes)? > 0 {
                let line = match std::str::from_utf8(&bytes) {
                    Ok(s) => std::borrow::Cow::Borrowed(s),
                    Err(_) => encoding_rs::GB18030.decode(&bytes).0,
                };
                if inspect(&line) {
                    return Ok(None);
                }
                bytes.clear();
            }
        }
    }
    if expected == "yd" && found.len() == 1 && found.contains("record") {
        if record_stations.is_empty() {
            bail!("未从 Record 日志识别到有效的报文源站");
        }
        return Ok(Some(record_stations.into_iter().collect()));
    }
    bail!("{}", missing_log_source(expected, &found))
}

/// Inspect up to 4 MiB of each log file to auto-detect TDCS / whole_pack_hex / record.
pub fn detect_replay_log_source(paths: &[PathBuf]) -> Result<String> {
    use std::io::Read;
    let mut formats = HashSet::new();
    for path in paths {
        let Ok(mut file) = fs::File::open(path) else {
            continue;
        };
        let mut buf = vec![0u8; 4 * 1024 * 1024];
        let n = file.read(&mut buf).unwrap_or(0);
        buf.truncate(n);
        let content = match String::from_utf8(buf) {
            Ok(s) => s.trim_start_matches('\u{feff}').to_owned(),
            Err(err) => encoding_rs::GB18030.decode(err.as_bytes()).0.into_owned(),
        };
        formats.extend(content.lines().filter_map(log_source).filter(|&source| source != "yd"));
    }
    if formats.len() > 1 {
        bail!("所选日志包含多种格式，请按 TDCS、互通报文、Record 分批回放");
    }
    Ok(formats.into_iter().next().unwrap_or("log_replay").to_owned())
}

pub fn analyze(options: &AnalysisOptions) -> Result<AnalysisResult> {
    let is_digit_ini = options
        .config
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("ini"));
    if options.logs.is_empty() && !is_digit_ini {
        bail!("至少选择一份日志")
    };
    if ["yd", "tdcs"].contains(&options.source_format.as_str()) {
        return analyze_state_logs(options);
    }
    if options.source_format == "auto" && !options.logs.is_empty() {
        let mut raw = false;
        let mut record = false;
        let mut whole = false;
        let mut server = false;
        for path in &options.logs {
            let data = text(path)?;
            for line in data
                .lines()
                .filter(|l| !l.trim_start().starts_with("搜索内容"))
            {
                whole |= line.contains("whole_pack_hex:");
                record |= line.contains("收到监测互联互通全量数据包:");
                raw |= whole || record;
                server |=
                    line.contains("replayYDSignal stationCode:") || line.contains("update cache.");
            }
        }
        if record && whole {
            bail!("日志混合Record与互通完整报文格式，请分批回放")
        }
        if raw && server {
            bail!("日志混合互通/Record与YD/TDCS格式，请分批回放")
        }
        if server {
            return analyze_state_logs(options);
        }
    }
    if !["auto", "record", "whole_pack_hex"].contains(&options.source_format.as_str()) {
        bail!("Rust离线核心当前支持Record和互通完整报文")
    }
    let (devices, points, table) = config(&options.config, &options.map_devices)?;
    let time_re = Regex::new(r"\d{4}-\d\d-\d\d \d\d:\d\d:\d\d(?:\.\d+)?")?;
    let hex_re = Regex::new(r"whole_pack_hex:\s*((?:[0-9a-fA-F]{2}(?:\s+|$))+)")?;
    let expected_source = mapping::expected_source(&options.config)?;
    let requested_source = options.record_source_filter.as_deref();
    if let Some(requested) = requested_source {
        if !matches!(options.source_format.as_str(), "record" | "auto") {
            bail!("报文源站筛选适用于 Record 日志");
        }
        if !requested.bytes().all(|b| b.is_ascii_alphanumeric()) || requested.is_empty() {
            bail!("报文源站应为日志中的字母或数字编码，例如 DTZ");
        }
        if let Some(configured) = &expected_source {
            if requested != configured {
                bail!("填写的报文源站 {requested} 与配置源站 {configured} 不一致");
            }
        }
    }
    let record_filter = requested_source.or(expected_source.as_deref().filter(|_| is_digit_ini && options.logs.len() > 1));
    let mut first_record_source = None;
    let endpoint_re = Regex::new(r"(\d{1,3}(?:\.\d{1,3}){3}):(\d{1,5})")?;
    let mut source_records = std::collections::HashMap::new();
    let mut rejected = vec![];
    let mut packets = vec![];
    let mut anomalies = vec![];
    for path in &options.logs {
        for (line_no, line) in text(path)?.lines().enumerate() {
            if line.trim_start().starts_with("搜索内容") {
                continue;
            }
            let record = line.contains("收到监测互联互通全量数据包:");
            let whole = line.contains("whole_pack_hex:");
            if !record && !whole {
                continue;
            }
            if options.source_format == "record" && !record
                || options.source_format == "whole_pack_hex" && !whole
            {
                continue;
            }
            if record {
                if let (Some(expected), Some(actual)) =
                    (record_filter, record_station(line))
                {
                    if actual != expected {
                        continue;
                    }
                }
            }
            let raw_text = line
                .split_once(if record { "hex:" } else { "whole_pack_hex:" })
                .map(|(_, v)| v.trim().to_owned())
                .unwrap_or_default();
            let endpoint = endpoint_re.captures(line);
            source_records.insert(
                (path.display().to_string(), line_no + 1),
                (
                    raw_text,
                    endpoint
                        .as_ref()
                        .map(|c| c[1].to_owned())
                        .unwrap_or_default(),
                    endpoint
                        .as_ref()
                        .map(|c| c[2].to_owned())
                        .unwrap_or_default(),
                ),
            );
            let decoded = if record {
                decode_record(line)
            } else {
                hex_re
                    .captures(line)
                    .context("无完整十六进制报文")
                    .and_then(|c| hex(&c[1]))
                    .and_then(|b| decode_packet(&b))
            };
            match decoded {
                Ok(p) => {
                    let time = time_re
                        .find(line)
                        .map(|m| m.as_str().to_owned())
                        .unwrap_or_else(|| timestamp(p.epoch));
                    if expected_source
                        .as_ref()
                        .is_some_and(|expected| expected != &p.source_code)
                    {
                        let reason = format!(
                            "报文源站{}与配置源站{}不符，未应用",
                            p.source_code,
                            expected_source.as_deref().unwrap()
                        );
                        rejected.push((
                            time,
                            path.display().to_string(),
                            line_no + 1,
                            p.sequence,
                            reason.clone(),
                        ));
                        anomalies.push(json!({"category":"foreign_source","source":path,"line":line_no+1,"message":reason}));
                        continue;
                    }
                    if record && record_filter.is_none() && expected_source.is_none() && is_digit_ini {
                        let first = first_record_source.get_or_insert_with(|| p.source_code.clone());
                        if *first != p.source_code {
                            bail!("日志包含多个 Record 源站（如 {first}、{}）。请在“报文源站”填写要回放的源站编码，或使用 --record-source 指定", p.source_code);
                        }
                    }
                    packets.push((time, path.display().to_string(), line_no + 1, p));
                }
                Err(e) => {
                    let reason = e.to_string();
                    rejected.push((
                        time_re
                            .find(line)
                            .map(|m| m.as_str().to_owned())
                            .unwrap_or_default(),
                        path.display().to_string(),
                        line_no + 1,
                        None,
                        reason.clone(),
                    ));
                    anomalies.push(json!({"category":"decode","source":path,"line":line_no+1,"message":reason}));
                }
            }
        }
    }
    if packets.is_empty() && !options.logs.is_empty() {
        if let Some(source) = record_filter {
            bail!("所选日志没有源站 {source} 的有效 Record 报文");
        }
    }
    clear_outputs(&options.output_dir)?;
    let mut primaries = std::collections::HashMap::new();
    for (index, (_, _, _, p)) in packets.iter().enumerate() {
        if p.source_format == "record" || p.kind != "full" {
            continue;
        }
        let key = (
            p.source_code.clone(),
            p.target_code.clone(),
            p.epoch,
            p.sequence,
        );
        let prior = primaries.entry(key).or_insert(index);
        if p.count < packets[*prior].3.count {
            *prior = index;
        }
    }
    let mut receiver_discarded = rejected;
    let mut retained = vec![];
    for (index, item) in packets.iter().enumerate() {
        let p = &item.3;
        let key = (
            p.source_code.clone(),
            p.target_code.clone(),
            p.epoch,
            p.sequence,
        );
        let duplicate = if p.source_format != "record" && p.kind == "full" {
            primaries.get(&key).is_some_and(|primary| {
                *primary != index
                    && p.count > packets[*primary].3.count
                    && (0..packets[*primary].3.count).all(|bit_index| {
                        bit(&p.payload, bit_index) == bit(&packets[*primary].3.payload, bit_index)
                    })
            })
        } else {
            false
        };
        if duplicate {
            anomalies.push(json!({"category":"receiverVariant","source":item.1,"line":item.2,"message":"同时间、编号与报文头的扩展副本前缀逐位一致，采用短包"}));
            receiver_discarded.push((
                item.0.clone(),
                item.1.clone(),
                item.2,
                p.sequence,
                "接收端尾部扩展副本；原短包逐位一致".to_string(),
            ));
        } else {
            retained.push(item.clone());
        }
    }
    packets = retained;
    write_discarded(&options.output_dir, &receiver_discarded, &source_records)?;
    packets.sort_by(|a, b| a.0.cmp(&b.0));
    if packets.is_empty() {
        if is_digit_ini {
            // Support Digit INI mapping export even without valid signal packets (commit 98c6a13 parity).
            fs::create_dir_all(&options.output_dir)?;
            let mut writer = csv::Writer::from_path(options.output_dir.join("anomalies.csv"))?;
            writer.write_record(["category", "source", "line", "device", "message"])?;
            for a in &anomalies {
                writer.write_record([
                    a["category"].as_str().unwrap_or_default().to_owned(),
                    a["source"].as_str().unwrap_or_default().to_owned(),
                    a["line"].to_string(),
                    a["device"].as_str().unwrap_or_default().to_owned(),
                    a["message"].as_str().unwrap_or_default().to_owned(),
                ])?;
            }
            writer.flush()?;
            let mut result = AnalysisResult {
                summary: json!({
                    "frames": 0,
                    "devices": devices.len(),
                    "anomalies": anomalies.len(),
                    "changes": 0,
                    "source": "rust",
                    "mapping_only": true,
                    "message": "映射码位已输出；没有有效信号报文，未生成回放帧",
                    "deviceMappingAvailable": !devices.is_empty(),
                }),
                frames: vec![],
                devices,
            };
            mapping::export(options, &mut result, &points)?;
            write_json(&options.output_dir.join("replay.json"), &result, false)?;
            write_json(&options.output_dir.join("summary.json"), &result.summary, true)?;
            return Ok(result);
        }
        bail!("所选日志没有有效的Record/互通报文")
    };
    let sources: HashSet<_> = packets.iter().map(|p| p.3.source_code.clone()).collect();
    if sources.len() > 1 {
        bail!("日志含多个源站，须按站场分批分析：{sources:?}")
    }
    let mut bits = BTreeMap::new();
    let mut baseline = false;
    let mut known_count: Option<usize> = None;
    let mut frames = vec![];
    let mut fulls = vec![];
    let mut changes = vec![];
    let mut audit = audit::PacketAudit::default();
    let mut discarded = receiver_discarded;
    for (time, path, line, p) in packets {
        let (keep, issues) = audit.inspect(&p);
        for issue in issues {
            anomalies.push(json!({"category":issue.category,"source":path,"line":line,"message":issue.message}));
        }
        if !keep {
            discarded.push((time, path, line, p.sequence, "完全重复的CL01报文".into()));
            continue;
        }
        if p.kind == "full" {
            bits.clear();
            known_count = Some(p.count);
            for i in 0..p.count {
                if let Some(v) = bit(&p.payload, i) {
                    bits.insert(i, v);
                }
            }
            baseline = true;
            fulls.push((time.clone(), p.payload.clone(), p.count));
        } else {
            for (point, value) in &p.changes {
                changes.push((time.clone(), *point, *value, line, p.sequence));
                if known_count.is_some_and(|count| *point >= count) {
                    anomalies.push(json!({"category":"outOfRange","source":path,"line":line,"message":format!("变化点{point}超出已知全量路数{}，未应用",known_count.unwrap())}));
                } else if !options.full_only {
                    bits.insert(*point, *value);
                }
            }
        }
        if options.full_only && p.kind != "full" {
            continue;
        }
        let mapped = states(&devices, &bits, &table, baseline);
        for (id, state) in mapped.as_object().unwrap() {
            if state["conflict"] == true {
                anomalies.push(json!({"category":"conflict","source":path,"line":line,"device":id,"message":"设备表示冲突"}))
            }
        }
        frames.push(json!({"time":time,"logTime":time,"packetTime":timestamp(p.epoch),"kind":p.kind,"logLine":line,"sourceFile":path,"sourceCode":p.source_code,"sequence":p.sequence,"count":p.count,"states":mapped,"bits":bits}));
    }
    if frames.is_empty() {
        bail!("所选日志没有可回放帧；仅全量模式需要至少一帧有效全量报文")
    }
    fs::create_dir_all(&options.output_dir)?;
    write_discarded(&options.output_dir, &discarded, &source_records)?;
    let mut result = AnalysisResult {
        summary: json!({"frames":frames.len(),"devices":devices.len(),"anomalies":anomalies.len(),"changes":changes.len(),"source":"rust","deviceMappingAvailable":!devices.is_empty(),"duplicatePolicy":"精确CL01重复去重；相同头/报文时间/完整性编号且短包前缀逐位一致时折叠扩展副本","limitation":if devices.is_empty(){"Digit仅输出原始码位；设备回放需地图类型元数据或映射JSON"}else{""}}),
        frames,
        devices,
    };
    routes::augment(options, &mut result)?;

    let mut writer = csv::Writer::from_path(options.output_dir.join("full_signal_by_time.csv"))?;
    let mut header = vec![
        "index".into(),
        "name".into(),
        "ad".into(),
        "point_type".into(),
        "inverted".into(),
        "unit".into(),
    ];
    header.extend(
        fulls
            .iter()
            .enumerate()
            .map(|(i, (t, _, _))| format!("{t} [frame={}]", i + 1)),
    );
    writer.write_record(header)?;
    let count = if points.is_empty() {
        fulls.iter().map(|v| v.2).max().unwrap_or(0)
    } else {
        points.len()
    };
    for i in 0..count {
        let mut row = if let Some(p) = points.get(i) {
            vec![
                p.index.to_string(),
                p.name.clone(),
                p.ad.to_string(),
                p.point_type.to_string(),
                p.inverted.to_string(),
                p.unit.to_string(),
            ]
        } else {
            let names: Vec<_> = result
                .devices
                .iter()
                .flat_map(|d| d["refs"].as_array().unwrap())
                .filter(|r| r["isLogic"] == 0 && r["adNum"].as_u64() == Some(i as u64))
                .filter_map(|r| r["name"].as_str())
                .collect();
            vec![
                (i + 1).to_string(),
                names.join(";"),
                i.to_string(),
                String::new(),
                String::new(),
                String::new(),
            ]
        };
        row.extend(fulls.iter().map(|(_, p, n)| {
            if i < *n {
                bit(p, i).map(|v| v.to_string()).unwrap_or_default()
            } else {
                String::new()
            }
        }));
        writer.write_record(row)?
    }
    writer.flush()?;
    let mut writer = csv::Writer::from_path(options.output_dir.join("change_events.csv"))?;
    writer.write_record(["time", "point", "value", "line", "sequence"])?;
    for (t, p, v, l, s) in changes {
        writer.write_record([
            t,
            p.to_string(),
            v.to_string(),
            l.to_string(),
            s.map(|s| s.to_string()).unwrap_or_default(),
        ])?
    }
    writer.flush()?;
    let mut writer = csv::Writer::from_path(options.output_dir.join("anomalies.csv"))?;
    writer.write_record(["category", "source", "line", "device", "message"])?;
    for a in anomalies {
        writer.write_record([
            a["category"].as_str().unwrap_or_default().to_owned(),
            a["source"].as_str().unwrap_or_default().to_owned(),
            a["line"].to_string(),
            a["device"].as_str().unwrap_or_default().to_owned(),
            a["message"].as_str().unwrap_or_default().to_owned(),
        ])?
    }
    writer.flush()?;
    let mut writer = csv::Writer::from_path(options.output_dir.join("frame_state_maps.csv"))?;
    writer.write_record(["frame", "time", "device", "kind", "name", "state"])?;
    let device_columns: Vec<_> = result
        .devices
        .iter()
        .map(|device| {
            (
                device["id"].as_str().unwrap(),
                device["kind"].as_str().unwrap(),
                device["name"].as_str().unwrap(),
            )
        })
        .collect();
    for (i, f) in result.frames.iter().enumerate() {
        let index = i.to_string();
        let time = f["time"].as_str().unwrap();
        for &(id, kind, name) in &device_columns {
            let unknown = if kind == "track" { 4 } else { -1 };
            let code = f["states"][id]["code"]
                .as_i64()
                .unwrap_or(unknown)
                .to_string();
            writer.write_record([index.as_str(), time, id, kind, name, &code])?;
        }
    }
    writer.flush()?;
    mapping::export(options, &mut result, &points)?;
    duration_audit::augment(options, &mut result, options.track_occupied_timeout)?;
    write_json(&options.output_dir.join("replay.json"), &result, false)?;
    write_json(
        &options.output_dir.join("summary.json"),
        &result.summary,
        true,
    )?;
    Ok(result)
}

/// Decode the signal server's AA/BB/CC envelope. The producer CRC is retained but
/// cannot be verified without the device's CRC specification.
pub fn decode_yd_frame(raw: &[u8]) -> Result<[Vec<u8>; 3]> {
    if raw.len() < 12 || raw[..4] != [0xfd, 0xfd, 0xfd, 0x7d] || raw.last() != Some(&0x7e) {
        bail!("YD帧头/帧尾不正确")
    };
    let mut pos = 4;
    let mut sections = [vec![], vec![], vec![]];
    for (i, expected) in [0xaa, 0xbb, 0xcc].iter().enumerate() {
        if raw.get(pos) != Some(expected) || pos + 2 > raw.len() {
            bail!("YD缺少{expected:02X}段")
        };
        let len = raw[pos + 1] as usize;
        pos += 2;
        if pos + len > raw.len() {
            bail!("YD段长度越界")
        };
        sections[i] = raw[pos..pos + len].to_vec();
        pos += len;
    }
    if raw.len() - pos != 3 {
        bail!("YD尾部长度异常")
    };
    Ok(sections)
}
/// Replay server logs using the cached type->ordered-name mapping. TDCS logs
/// already carry named state maps and therefore need no external code map.
pub fn analyze_state_logs(options: &AnalysisOptions) -> Result<AnalysisResult> {
    clear_outputs(&options.output_dir)?;
    let time_re = Regex::new(r"\d{4}-\d\d-\d\d \d\d:\d\d:\d\d(?:\.\d+)?")?;
    let station_re = Regex::new(r"(?:stationCode|staCode):\s*(\d+)")?;
    let map_re = Regex::new(r"(lightValueMap|switchValueMap|railValueMap):\s*\{([^}]*)\}")?;
    let yd_re = Regex::new(r"replayYDSignal stationCode:\s*\d+\s*,\s*hex:\s*([0-9a-fA-F ]+)")?;
    let mut devices: BTreeMap<String, Value> = BTreeMap::new();
    let mut frames = vec![];
    let mut stations = HashSet::new();
    let mut errors = vec![];
    let mut found_sources = HashSet::new();
    let mut normalized_mappings = BTreeMap::new();
    let cache = if options.config.is_file() {
        serde_json::from_str::<Value>(&text(&options.config)?).unwrap_or(Value::Null)
    } else {
        Value::Null
    };
    for path in &options.logs {
        'lines: for (i, line) in text(path)?.lines().enumerate() {
            let Some(source) = log_source(line) else {
                continue;
            };
            found_sources.insert(source);
            let tdcs = source == "tdcs";
            let explicit_source = matches!(options.source_format.as_str(), "yd" | "tdcs");
            if !(tdcs || source == "yd") || (explicit_source && options.source_format != source) {
                continue;
            }
            let station = station_re.captures(line).context("日志缺少站码")?[1].to_string();
            stations.insert(station.clone());
            let time = time_re.find(line).context("日志缺少时间")?.as_str();
            let mut values = vec![];
            if tdcs {
                for m in map_re.captures_iter(line) {
                    let kind = match &m[1] {
                        "lightValueMap" => "signal",
                        "switchValueMap" => "switch",
                        _ => "track",
                    };
                    for part in m[2].split(", ") {
                        if let Some((name, v)) = part.rsplit_once('=') {
                            if let Ok(v) = v.trim().parse::<i64>() {
                                values.push((kind.to_string(), name.trim().to_string(), v));
                            }
                        }
                    }
                }
                if values.is_empty() {
                    errors.push(format!("{}:{} 无有效状态映射", path.display(), i + 1));
                    continue;
                }
            } else {
                let decode = yd_re
                    .captures(line)
                    .context("YD报文缺少hex")
                    .and_then(|c| hex(&c[1]))
                    .and_then(|b| decode_yd_frame(&b));
                match decode {
                    Err(e) => {
                        errors.push(format!("{}:{} {e}", path.display(), i + 1));
                        continue;
                    }
                    Ok(sections) => {
                        if !normalized_mappings.contains_key(&station) {
                            let mut mapping = cache.get(&station).unwrap_or(&cache);
                            if mapping.get("code_map_data").is_some() {
                                mapping = &mapping["code_map_data"];
                            }
                            normalized_mappings
                                .insert(station.clone(), code_map::normalize(mapping)?);
                        }
                        let mapping = &normalized_mappings[&station];
                        for (n, (kind, type_id)) in [("signal", 3), ("switch", 2), ("track", 12)]
                            .iter()
                            .enumerate()
                        {
                            let names = mapping.get(type_id).map(Vec::as_slice).unwrap_or(&[]);
                            if sections[n].len() != names.len() {
                                errors.push(format!(
                                    "{}:{} 码位长度不一致 {}: 帧={}, 码位表={}",
                                    path.display(),
                                    i + 1,
                                    ["AA", "BB", "CC"][n],
                                    sections[n].len(),
                                    names.len()
                                ));
                                continue 'lines;
                            }
                            for (j, v) in sections[n].iter().enumerate() {
                                values.push((kind.to_string(), names[j].clone(), *v as i64));
                            }
                        }
                    }
                }
            }
            let mut states = serde_json::Map::new();
            for (kind, name, v) in values {
                let id = format!("{kind}:{name}");
                devices
                    .entry(id.clone())
                    .or_insert_with(|| json!({"id":id,"kind":kind,"name":name,"station":station}));
                states.insert(id,json!({"code":v,"quality":if v==0&&kind=="signal"{"unknown"}else{"known"},"conflict":false}));
            }
            frames.push(json!({"time":time,"logTime":time,"kind":"full","sourceFormat":if tdcs{"tdcs"}else{"yd"},"stationCode":station,"logLine":i+1,"sourceFile":path,"states":states}));
        }
    }
    if stations.len() > 1 {
        bail!("日志包含多个场码，请按场码分批回放")
    };
    if frames.is_empty() {
        if errors.is_empty() {
            bail!("{}", missing_log_source(&options.source_format, &found_sources));
        }
        bail!("未发现有效YD/TDCS日志：{}", errors.join("; "))
    };
    frames.sort_by(|a, b| a["time"].as_str().cmp(&b["time"].as_str()));
    fs::create_dir_all(&options.output_dir)?;
    let mut result = AnalysisResult {
        summary: json!({"frames":frames.len(),"devices":devices.len(),"anomalies":errors.len(),"routeAnalysisAvailable":false,"limitation":"设备回放及保守拓扑候选；完整进路生命周期规则尚未迁移","source":"rust"}),
        frames,
        devices: devices.into_values().collect(),
    };

    let mut writer = csv::Writer::from_path(options.output_dir.join("frame_state_maps.csv"))?;
    writer.write_record(["frame", "time", "device", "kind", "name", "state"])?;
    let device_columns: Vec<_> = result
        .devices
        .iter()
        .map(|device| {
            (
                device["id"].as_str().unwrap(),
                device["kind"].as_str().unwrap(),
                device["name"].as_str().unwrap(),
            )
        })
        .collect();
    for (i, f) in result.frames.iter().enumerate() {
        let index = i.to_string();
        let time = f["time"].as_str().unwrap();
        for &(id, kind, name) in &device_columns {
            if let Some(code) = f["states"][id]["code"].as_i64() {
                let code = code.to_string();
                writer.write_record([index.as_str(), time, id, kind, name, &code])?;
            }
        }
    }
    writer.flush()?;
    let mut writer = csv::Writer::from_path(options.output_dir.join("anomalies.csv"))?;
    writer.write_record(["category", "source", "line", "device", "message"])?;
    for e in errors {
        writer.write_record(["decode", "", "", "", &e])?
    }
    writer.flush()?;
    drop(writer);
    routes::augment(options, &mut result)?;
    server_audit::augment(options, &mut result)?;
    write_json(&options.output_dir.join("replay.json"), &result, false)?;
    write_json(
        &options.output_dir.join("summary.json"),
        &result.summary,
        true,
    )?;
    Ok(result)
}
fn canonical(s: &str) -> String {
    use unicode_normalization::UnicodeNormalization;
    s.trim().nfkc().collect::<String>().to_uppercase()
}
fn aspect(suffix: &str, metadata: &Value) -> Option<i64> {
    Some(match suffix {
        "H" => {
            if metadata["functionType"].as_i64() == Some(5)
                && metadata["attach"].as_i64() != Some(1)
            {
                4
            } else {
                1
            }
        }
        "L" | "LL" => 2,
        "B" => 3,
        "A" => 4,
        "U" => 5,
        "UU" => 6,
        "USU" => 7,
        "HS" | "BR" => 8,
        "BS" => 9,
        "LS" => 10,
        "US" => 11,
        "LU" => 12,
        "HB" => 13,
        _ => return None,
    })
}
fn digit_devices(points: &[DigitPoint], metadata: &[Value]) -> Vec<Value> {
    let mut out = vec![];
    let track_names: HashSet<_> = metadata
        .iter()
        .filter(|m| m["kind"] == "track")
        .filter_map(|m| m["name"].as_str())
        .map(canonical)
        .collect();
    let mut seen = HashSet::new();
    for m in metadata {
        let Some(name) = m["name"].as_str() else {
            continue;
        };
        let Some(kind) = m["kind"].as_str() else {
            continue;
        };
        if !seen.insert((kind, name)) {
            continue;
        }
        let norm = canonical(name);
        let mut refs = vec![];
        for (i, p) in points.iter().enumerate() {
            let pnorm = canonical(&p.name);
            let Some((base, suffix)) = pnorm.rsplit_once('-') else {
                continue;
            };
            let exact = base == norm;
            let short_track = kind == "track"
                && norm.ends_with("DG")
                && base == norm.trim_end_matches("DG")
                && !track_names.contains(base)
                && ["QH", "QB"].contains(&suffix);
            let linked_switch = kind == "switch"
                && base.split(['/', '<', '>']).any(|part| part == norm)
                && !base.contains('(');
            if !exact && !short_track && !linked_switch {
                continue;
            }
            let code = match kind {
                "signal" => aspect(suffix, m),
                "switch" => match suffix {
                    "L" => Some(2),
                    "U" => Some(3),
                    _ => None,
                },
                "track" => match suffix {
                    "H" | "QH" => Some(1),
                    "B" | "QB" => Some(2),
                    _ => None,
                },
                _ => None,
            };
            if let Some(code) = code {
                refs.push(json!({"adNum":i,"name":p.name,"suffix":suffix,"code":code,"isLogic":0,"invertBit":0}))
            }
        }
        if kind == "switch" {
            let exact_suffixes: HashSet<String> = refs
                .iter()
                .filter(|r| {
                    canonical(r["name"].as_str().unwrap())
                        == format!("{norm}-{}", r["suffix"].as_str().unwrap())
                })
                .filter_map(|r| r["suffix"].as_str().map(str::to_owned))
                .collect();
            refs.retain(|r| {
                !exact_suffixes.contains(r["suffix"].as_str().unwrap())
                    || canonical(r["name"].as_str().unwrap())
                        == format!("{norm}-{}", r["suffix"].as_str().unwrap())
            });
        }
        // Prefer explicitly named section references over the DG abbreviation.
        if kind == "track"
            && refs
                .iter()
                .any(|r| canonical(r["name"].as_str().unwrap()).starts_with(&(norm.clone() + "-")))
        {
            refs.retain(|r| {
                canonical(r["name"].as_str().unwrap()).starts_with(&(norm.clone() + "-"))
            });
        }
        out.push(json!({"id":format!("{kind}:{name}"),"name":name,"kind":kind,"refs":refs,"digitMapping":true}));
    }
    out
}
fn digit_state(d: &Value, bits: &BTreeMap<usize, u8>, baseline: bool) -> Value {
    let all_refs = d["refs"].as_array().unwrap();
    let occupancy = d["kind"] == "track"
        && all_refs
            .iter()
            .any(|r| matches!(r["suffix"].as_str(), Some("QH" | "QB")));
    let refs: Vec<_> = all_refs
        .iter()
        .filter(|r| !occupancy || matches!(r["suffix"].as_str(), Some("QH" | "QB")))
        .collect();
    let occupancy_consistent = !occupancy
        || ["QH", "QB"].iter().all(|suffix| {
            let values: HashSet<_> = refs
                .iter()
                .filter(|r| r["suffix"] == *suffix)
                .filter_map(|r| bits.get(&(r["adNum"].as_u64().unwrap() as usize)))
                .collect();
            values.len() == 1
        });
    let active: HashSet<i64> = refs
        .iter()
        .filter(|r| bits.get(&(r["adNum"].as_u64().unwrap() as usize)) == Some(&1))
        .filter_map(|r| r["code"].as_i64())
        .collect();
    let mut code = None;
    let conflict = active.len() > 1;
    if baseline {
        match d["kind"].as_str().unwrap_or("") {
            "signal" => {
                if active.len() == 1 {
                    code = active.iter().next().copied()
                }
            }
            "switch" => {
                if active.len() == 1 {
                    code = active.iter().next().copied()
                } else if active.is_empty()
                    && [2, 3].iter().all(|c| refs.iter().any(|r| r["code"] == *c))
                    && refs
                        .iter()
                        .all(|r| bits.get(&(r["adNum"].as_u64().unwrap() as usize)) == Some(&0))
                {
                    code = Some(4)
                }
            }
            "track"
                if occupancy_consistent
                    && [1, 2].iter().all(|c| refs.iter().any(|r| r["code"] == *c))
                    && refs
                        .iter()
                        .all(|r| bits.contains_key(&(r["adNum"].as_u64().unwrap() as usize))) =>
            {
                code = Some(if active.contains(&1) {
                    1
                } else if active.contains(&2) {
                    2
                } else {
                    0
                })
            }
            _ => {}
        }
    }
    json!({"code":code,"quality":if code.is_some(){"known"}else{"unknown"},"conflict":conflict})
}
