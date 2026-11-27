//! Offline CL01 and Record decoding. Bit addresses in packets are zero based.
pub mod audit;
pub mod code_map;
pub mod duration_audit;
pub mod history;
pub mod map_data;
mod map_path;
pub mod mapping;
pub use map_path::{config_stations, resolve_map_path, ConfigStation};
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
    let re = Regex::new(
        r"^\s*(\d+)\s*=(.+?),\s*(-?\d+)\s*,\s*(-?\d+)\s*,\s*(-?\d+)\s*,\s*(-?\d+)\s*,?\s*$",
    )?;
    let mut points = vec![];
    let mut ads = HashSet::new();
    for line in text(path)?.lines() {
        if let Some(c) = re.captures(line) {
            let ad = c[3].parse()?;
            if !ads.insert(ad) {
                bail!("Digit AD重复: {ad}")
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
    let points = serde_json::from_value(root["digitPoints"].clone()).unwrap_or_default();
    Ok((devices, points, table))
}
fn ref_value(
    r: &Value,
    bits: &BTreeMap<usize, u8>,
    table: &Value,
    seen: &mut HashSet<usize>,
    nested: bool,
) -> Option<u8> {
    let ad = r["adNum"].as_u64()? as usize;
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
        let flags = refs
            .iter()
            .map(|r| ref_value(r, bits, table, &mut HashSet::new(), false))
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
        for line in content.lines() {
            if line.trim_start().starts_with("搜索内容") {
                continue;
            }
            if line.contains("whole_pack_hex:") {
                formats.insert("whole_pack_hex");
            }
            if line.contains("收到监测互联互通全量数据包:") {
                formats.insert("record");
            }
            if line.contains("update cache.") && line.contains("staCode:") {
                formats.insert("tdcs");
            }
        }
    }
    if formats.len() > 1 {
        bail!("所选日志包含多种格式，请按 TDCS、互通报文、Record 分批回放");
    }
    Ok(formats.into_iter().next().unwrap_or("log_replay").to_owned())
}

pub fn analyze(options: &AnalysisOptions) -> Result<AnalysisResult> {
    clear_outputs(&options.output_dir)?;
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

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn buffered_json_matches_existing_export_bytes() {
        let directory =
            std::env::temp_dir().join(format!("signal-json-writer-{}", std::process::id()));
        fs::create_dir_all(&directory).unwrap();
        let value =
            json!({"设备":"S\n\"", "frames":[{"states":{"signal:S":{"code":null,"occupy":1}}}]});
        for pretty in [false, true] {
            let path = directory.join(if pretty {
                "pretty.json"
            } else {
                "compact.json"
            });
            write_json(&path, &value, pretty).unwrap();
            let expected = if pretty {
                serde_json::to_vec_pretty(&value).unwrap()
            } else {
                serde_json::to_vec(&value).unwrap()
            };
            assert_eq!(fs::read(path).unwrap(), expected);
        }
        fs::remove_dir_all(directory).unwrap();
    }
    #[test]
    fn log_text_keeps_utf8_bom_utf16_and_gb18030_compatibility() {
        let directory =
            std::env::temp_dir().join(format!("signal-text-decoding-{}", std::process::id()));
        fs::create_dir_all(&directory).unwrap();
        let expected = "测试日志\n";
        let utf16: Vec<u8> = [0xff, 0xfe]
            .into_iter()
            .chain(expected.encode_utf16().flat_map(u16::to_le_bytes))
            .collect();
        let gb18030 = encoding_rs::GB18030.encode(expected).0.into_owned();
        for (name, bytes) in [
            ("utf8", expected.as_bytes().to_vec()),
            ("bom", format!("\u{feff}{expected}").into_bytes()),
            ("utf16", utf16),
            ("gb18030", gb18030),
        ] {
            let path = directory.join(name);
            fs::write(&path, bytes).unwrap();
            assert_eq!(text(&path).unwrap(), expected, "{name}");
        }
        fs::remove_dir_all(directory).unwrap();
    }
    fn full() -> Vec<u8> {
        let mut p = vec![
            0x8f, b'A', b'B', b'C', b'T', b'Y', b'D', 0, 0, 0xe0, 0x17, 0x80, 9, 0, 0, 0, 0, 0,
            0x81, 1,
        ];
        p.extend(7u32.to_le_bytes());
        p.push(0xff);
        p
    }
    #[test]
    fn full_packet_preserves_lsb_and_sequence() {
        let p = decode_packet(&full()).unwrap();
        assert_eq!(p.count, 9);
        assert_eq!(p.sequence, Some(7));
        assert_eq!(bit(&p.payload, 0), Some(1));
        assert_eq!(bit(&p.payload, 1), Some(0));
        assert_eq!(bit(&p.payload, 7), Some(1));
        assert_eq!(bit(&p.payload, 8), Some(1));
    }

    #[test]
    fn digit_ini_mapping_only_without_logs_succeeds() {
        let dir = std::env::temp_dir().join(format!("signal-map-only-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let digit = dir.join("Digit.ini");
        fs::write(&digit, "0=S-H,0,1,0,1\n1=S-L,1,1,0,1\n").unwrap();
        let out = dir.join("out");
        let res = analyze(&AnalysisOptions {
            logs: vec![],
            config: digit,
            output_dir: out.clone(),
            full_only: false,
            source_format: "auto".into(),
            map_devices: vec![json!({"kind":"signal","name":"S","functionType":1,"attach":0})],
            map_path: None,
            station_code: "1626435".into(),
            track_occupied_timeout: 600,
            tuning: AnalysisTuning::default(),
        })
        .unwrap();
        assert_eq!(res.summary["mapping_only"], true);
        assert!(out.join("element_mapping.csv").is_file());
        assert!(out.join("mapping_report.json").is_file());
        assert!(out.join("mapcode/code1626435.json").is_file());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn detect_replay_log_source_handles_formats_and_mixed_error() {
        let dir = std::env::temp_dir().join(format!("signal-detect-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let rec = dir.join("rec.log");
        fs::write(&rec, "2026-10-29 11:35:00 收到监测互联互通全量数据包:TYD,time:1,hex:01\n").unwrap();
        assert_eq!(detect_replay_log_source(&[rec.clone()]).unwrap(), "record");
        let tdcs = dir.join("tdcs.log");
        fs::write(&tdcs, "2026-10-29 11:35:00 update cache. staCode:092348308\n").unwrap();
        assert_eq!(detect_replay_log_source(&[tdcs.clone()]).unwrap(), "tdcs");
        assert!(detect_replay_log_source(&[rec, tdcs]).is_err());
        let _ = fs::remove_dir_all(&dir);
    }
    #[test]
    fn malformed_length_is_rejected() {
        let mut p = full();
        p.remove(18);
        assert!(decode_packet(&p).is_err());
    }
    #[test]
    fn record_has_no_integrity_number() {
        let p = decode_record(
            "2026-10-29 12:00:00 收到监测互联互通全量数据包:TYD,time:1793246400,hex:01 80",
        )
        .unwrap();
        assert_eq!(p.count, 16);
        assert_eq!(p.sequence, None);
        assert_eq!(p.source_code, "TYD");
        assert!(decode_record("收到监测互联互通全量数据包:TYD,time:1,hex:0").is_err());
    }
    #[test]
    fn changes_use_high_bit_as_value() {
        let mut p = full();
        p[11] = 0x81;
        p[12] = 1;
        p[18] = 23;
        p[19] = 0x80;
        let p = decode_packet(&p).unwrap();
        assert_eq!(p.changes, vec![(23, 1)]);
    }
    #[test]
    fn missing_baseline_does_not_show_default() {
        let d = json!({"id":"signal:S","kind":"signal","default":1,"refs":[{"adNum":0,"isLogic":0,"code":2}]});
        assert_eq!(
            states(&[d], &BTreeMap::new(), &json!({}), false)["signal:S"]["quality"],
            "unknown"
        );
    }
    #[test]
    fn changes_outside_last_full_count_are_reported_not_applied() {
        let dir = std::env::temp_dir().join(format!("signal-range-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("config.json"),r#"{"sourceStaCode":"TYD","codeMapData":{"lightList":[],"switchList":[],"railwayList":[]}}"#).unwrap();
        let first = full();
        let mut extended = first.clone();
        extended[12] = 17;
        extended.insert(20, 0);
        let mut change = full();
        change[11] = 0x81;
        change[12] = 1;
        change[18] = 23;
        change[19] = 0x80;
        change[20] = 8;
        let encode = |p: Vec<u8>| {
            p.iter()
                .map(|v| format!("{v:02x}"))
                .collect::<Vec<_>>()
                .join(" ")
        };
        fs::write(
            dir.join("log.txt"),
            format!(
                "2026-10-29 11:59:59 127.0.0.1:1234 whole_pack_hex: {}\n2026-10-29 12:00:00 whole_pack_hex: {}\n2026-10-29 12:00:01 whole_pack_hex: {}\n2026-10-29 12:00:02 whole_pack_hex: ff zz\n",
                encode(extended),
                encode(first),
                encode(change)
            ),
        )
        .unwrap();
        let result = analyze(&AnalysisOptions {
            logs: vec![dir.join("log.txt")],
            config: dir.join("config.json"),
            output_dir: dir.join("out"),
            full_only: false,
            source_format: "whole_pack_hex".into(),
            map_devices: vec![],
            map_path: None,
            station_code: "1626456".into(),
            track_occupied_timeout: 600,
            tuning: AnalysisTuning::default(),
        })
        .unwrap();
        assert_eq!(result.frames.len(), 2);
        assert_eq!(result.frames[0]["count"], 9);
        let discarded = fs::read_to_string(dir.join("out/discarded_messages.csv")).unwrap();
        assert!(discarded.contains("接收端尾部扩展副本"));
        assert!(discarded.contains("127.0.0.1"));
        assert!(discarded.contains("ff zz"));
        assert!(result.frames[1]["bits"].get("23").is_none());
        assert!(fs::read_to_string(dir.join("out/anomalies.csv"))
            .unwrap()
            .contains("outOfRange"));
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn end_to_end_matrix_keeps_repeated_snapshots() {
        let dir = std::env::temp_dir().join(format!("signal-core-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("Digit.ini"), "1=S-H,100,0,0,0\n2=S-L,101,0,0,0\n").unwrap();
        fs::write(dir.join("record.log"),"2026-10-29 12:00:00 收到监测互联互通全量数据包:TYD,time:1793246400,hex:01\n2026-10-29 12:01:00 收到监测互联互通全量数据包:TYD,time:1793246460,hex:01\n").unwrap();
        let r = analyze(&AnalysisOptions {
            logs: vec![dir.join("record.log")],
            config: dir.join("Digit.ini"),
            output_dir: dir.join("out"),
            full_only: false,
            source_format: "auto".into(),
            map_devices: vec![json!({"name":"S","kind":"signal","functionType":1,"attach":0})],
            map_path: None,
            station_code: "1626456".into(),
            track_occupied_timeout: 600,
            tuning: AnalysisTuning::default(),
        })
        .unwrap();
        assert_eq!(r.frames.len(), 2);
        assert_eq!(r.frames[0]["states"]["signal:S"]["code"], 1);
        let (exported, _, _) = config(&dir.join("out/mapcode/code1626456.json"), &[]).unwrap();
        assert_eq!(
            states(
                &exported,
                &BTreeMap::from([(0, 1), (1, 0)]),
                &json!({}),
                true
            )["signal:S"]["code"],
            1
        );
        let mut reader = csv::Reader::from_path(dir.join("out/full_signal_by_time.csv")).unwrap();
        assert_eq!(reader.headers().unwrap().len(), 8);
        let rows = reader
            .records()
            .collect::<std::result::Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(rows[0].get(6), Some("1"));
        assert_eq!(rows[1].get(6), Some("0"));
        drop(reader);
        fs::remove_dir_all(dir).unwrap();
    }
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
    let mut normalized_mappings = BTreeMap::new();
    let cache = if options.config.is_file() {
        serde_json::from_str::<Value>(&text(&options.config)?).unwrap_or(Value::Null)
    } else {
        Value::Null
    };
    for path in &options.logs {
        'lines: for (i, line) in text(path)?.lines().enumerate() {
            let tdcs = line.contains("update cache.");
            let yd = line.contains("replayYDSignal stationCode:");
            if !tdcs && !yd {
                continue;
            };
            if options.source_format == "yd" && !yd || options.source_format == "tdcs" && !tdcs {
                continue;
            };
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

#[cfg(test)]
mod mapping_tests {
    use super::*;
    #[test]
    fn digit_metadata_disambiguates_suffixes_and_unknowns() {
        let p = |index, name: &str| DigitPoint {
            index,
            name: name.into(),
            ad: index + 100,
            point_type: 0,
            inverted: 1,
            unit: 0,
        };
        let points = vec![
            p(1, "S-H"),
            p(2, "S-U"),
            p(3, "1-L"),
            p(4, "1-U"),
            p(5, "8-QH"),
            p(6, "8-QB"),
        ];
        let meta = vec![
            json!({"name":"S","kind":"signal","functionType":5,"attach":0}),
            json!({"name":"1","kind":"switch"}),
            json!({"name":"8DG","kind":"track"}),
        ];
        let d = digit_devices(&points, &meta);
        let bits = BTreeMap::from([(0, 1), (1, 0), (2, 0), (3, 0), (4, 0), (5, 0)]);
        let s = states(&d, &bits, &json!({}), true);
        assert_eq!(s["signal:S"]["code"], 4);
        assert_eq!(s["switch:1"]["code"], 4);
        assert_eq!(s["track:8DG"]["code"], 0);
        let mut bits = bits;
        bits.remove(&3);
        assert_eq!(
            states(&d, &bits, &json!({}), true)["switch:1"]["code"],
            Value::Null
        );
        bits.insert(1, 1);
        assert_eq!(
            states(&d, &bits, &json!({}), true)["signal:S"]["code"],
            Value::Null
        );
    }
    #[test]
    fn json_logic_and_track_prioritize_red() {
        let table = json!({"logicList":[{"logicIndex":9,"operaType":1,"vals":[{"adNum":0,"isLogic":0,"invertBit":0},{"adNum":1,"isLogic":0,"invertBit":0}]}]});
        let r = json!({"adNum":9,"isLogic":1,"invertBit":0});
        assert_eq!(
            ref_value(
                &r,
                &BTreeMap::from([(0, 1), (1, 0)]),
                &table,
                &mut HashSet::new(),
                false
            ),
            Some(0)
        );
        let d = json!({"id":"track:8DG","kind":"track","default":0,"redCount":1,"redCode":1,"whiteCode":2,"refs":[{"adNum":0,"isLogic":0},{"adNum":1,"isLogic":0}]});
        let s = states(&[d], &BTreeMap::from([(0, 1), (1, 1)]), &json!({}), true);
        assert_eq!(s["track:8DG"]["code"], 1);
        assert_eq!(s["track:8DG"]["conflict"], true);
    }
    #[test]
    fn cleanup_preserves_unowned_files() {
        let path = std::env::temp_dir().join(format!("signal-cleanup-{}", std::process::id()));
        fs::create_dir_all(&path).unwrap();
        fs::write(path.join("element_mapping.csv"), "stale").unwrap();
        fs::write(path.join("user.csv"), "keep").unwrap();
        clear_outputs(&path).unwrap();
        assert!(!path.join("element_mapping.csv").exists());
        assert!(path.join("user.csv").exists());
        fs::remove_dir_all(path).unwrap();
    }
    #[test]
    fn yd_rejects_truncated_sections() {
        assert!(
            decode_yd_frame(&[0xfd, 0xfd, 0xfd, 0x7d, 0xaa, 9, 0, 0xbb, 0, 0xcc, 0, 0x7e]).is_err()
        );
        let raw = [
            0xfd, 0xfd, 0xfd, 0x7d, 0xaa, 1, 3, 0xbb, 1, 2, 0xcc, 1, 0, 0, 0, 0x7e,
        ];
        assert_eq!(decode_yd_frame(&raw).unwrap(), [vec![3], vec![2], vec![0]]);
    }
}

#[cfg(test)]
mod source_guard_regressions {
    use super::*;
    fn options(label: &str, source: &str) -> AnalysisOptions {
        let directory =
            std::env::temp_dir().join(format!("signal-guard-{label}-{}", std::process::id()));
        fs::create_dir_all(&directory).unwrap();
        AnalysisOptions {
            logs: vec![directory.join("input.log")],
            config: directory.join("config.json"),
            output_dir: directory.join("out"),
            full_only: false,
            source_format: source.into(),
            map_devices: vec![],
            map_path: None,
            station_code: "1234567".into(),
            track_occupied_timeout: 600,
            tuning: Default::default(),
        }
    }
    #[test]
    fn yd_mismatched_mapping_discards_entire_frame_but_empty_absent_types_are_valid() {
        let opts = options("yd", "yd");
        fs::write(&opts.config, r#"{"123456701":{"3":["S"]}}"#).unwrap();
        fs::write(&opts.logs[0],"2026-01-01 00:00:00 replayYDSignal stationCode:123456701,hex:FD FD FD 7D AA 02 03 04 BB 00 CC 00 00 00 7E\n2026-01-01 00:00:01 replayYDSignal stationCode:123456701,hex:FD FD FD 7D AA 01 04 BB 00 CC 00 00 00 7E\n").unwrap();
        let result = analyze(&opts).unwrap();
        assert_eq!(result.frames.len(), 1);
        assert_eq!(result.frames[0]["states"]["signal:S"]["code"], 4);
        assert_eq!(result.summary["anomalies"], 1);
        let rows = fs::read_to_string(opts.output_dir.join("anomalies.csv")).unwrap();
        assert!(rows.contains("码位长度不一致 AA"));
        fs::remove_dir_all(opts.config.parent().unwrap()).unwrap();
    }
    #[test]
    fn auto_rejects_record_and_cl01_mixture_but_explicit_record_remains_selective() {
        let mut opts = options("mixed", "auto");
        fs::write(&opts.config, "1=S-H,100,0,0,0\n").unwrap();
        let ini = opts.config.with_extension("ini");
        fs::rename(&opts.config, &ini).unwrap();
        opts.config = ini;
        fs::write(&opts.logs[0],"2026-01-01 00:00:00 收到监测互联互通全量数据包:TYD,time:1767196800,hex:01\n2026-01-01 00:00:01 whole_pack_hex: invalid\n").unwrap();
        let error = analyze(&opts).unwrap_err().to_string();
        assert!(error.contains("混合Record"));
        opts.source_format = "record".into();
        assert_eq!(analyze(&opts).unwrap().frames.len(), 1);
        fs::remove_dir_all(opts.config.parent().unwrap()).unwrap();
    }
}
