//! Export downloaded signal JSON (`getHistorySignalData` / `*_信号数据.txt`)
//! into PostgreSQL `psql`-aligned `query_result` text format using station code maps.
use crate::code_map::{CodeMap, CodeMaps};
use anyhow::{bail, Context, Result};
use chrono::DateTime;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::{
    collections::BTreeSet,
    fs,
    io::{BufWriter, Write},
    path::Path,
};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct QueryResultExportOptions {
    /// Optional 7-digit station prefix or 9-digit yard code filter.
    pub station_code: Option<String>,
    /// Append devices present in `*ValMap` that are not listed in the code map.
    pub include_unmapped: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QueryResultExportStats {
    pub rows: usize,
    pub stations: Vec<String>,
    pub output_path: String,
    pub signal_count: usize,
    pub switch_count: usize,
    pub track_count: usize,
}

struct SignalRecord {
    station_code: String,
    company_code: String,
    ver_no: i64,
    recv_time: String,
    light_map: Map<String, Value>,
    switch_map: Map<String, Value>,
    track_map: Map<String, Value>,
}

fn load_json_text(path: &Path) -> Result<Value> {
    let bytes = fs::read(path).with_context(|| format!("无法读取信号数据文件：{}", path.display()))?;
    let bytes = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&bytes);
    if let Ok(v) = serde_json::from_slice(bytes) {
        return Ok(v);
    }
    let (decoded, _, _) = encoding_rs::GB18030.decode(bytes);
    serde_json::from_str(&decoded)
        .with_context(|| format!("信号数据不是有效的 JSON：{}", path.display()))
}

fn parse_epoch_seconds(value: &Value) -> Option<i64> {
    let raw = value
        .as_i64()
        .or_else(|| value.as_str().and_then(|s| s.trim().parse::<i64>().ok()))?;
    if raw.abs() >= 1_000_000_000_000 {
        Some(raw / 1000)
    } else {
        Some(raw)
    }
}

fn format_utc_recv_time(epoch_sec: i64) -> String {
    DateTime::from_timestamp(epoch_sec, 0)
        .map(|dt| dt.format("%Y-%m-%d %H:%M:%S.000000+00").to_string())
        .unwrap_or_else(|| epoch_sec.to_string())
}

fn value_as_text(v: &Value) -> Option<String> {
    if let Some(n) = v.as_i64() {
        Some(n.to_string())
    } else if let Some(n) = v.as_u64() {
        Some(n.to_string())
    } else if let Some(n) = v.as_f64() {
        if n.fract() == 0.0 {
            Some((n as i64).to_string())
        } else {
            Some(n.to_string())
        }
    } else {
        v.as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    }
}

fn extract_records(raw: &Value, station_filter: Option<&str>) -> Result<Vec<SignalRecord>> {
    let mut raw_items: Vec<&Value> = Vec::new();
    let buckets = if let Some(arr) = raw.get("data").and_then(Value::as_array) {
        arr.as_slice()
    } else if let Some(arr) = raw.as_array() {
        arr.as_slice()
    } else if let Some(arr) = raw.get("dataList").and_then(Value::as_array) {
        arr.as_slice()
    } else {
        bail!("未识别的信号数据 JSON 结构（缺少 data 或 dataList 数组）");
    };

    for entry in buckets {
        if let Some(list) = entry.get("dataList").and_then(Value::as_array) {
            for item in list {
                raw_items.push(item);
            }
        } else if entry.is_object()
            && (entry.get("lightValMap").is_some()
                || entry.get("switchValMap").is_some()
                || entry.get("railwayValMap").is_some())
        {
            raw_items.push(entry);
        }
    }

    let filter = station_filter.map(str::trim).filter(|s| !s.is_empty());
    let mut records = Vec::with_capacity(raw_items.len());
    for item in raw_items {
        let station_code = item
            .get("staCode")
            .or_else(|| item.get("stationCode"))
            .or_else(|| item.get("station_code"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_owned();
        if station_code.is_empty() {
            continue;
        }
        if let Some(prefix) = filter {
            if station_code != prefix && !(prefix.len() == 7 && station_code.starts_with(prefix)) {
                continue;
            }
        }
        let company_code = item
            .get("companyCode")
            .or_else(|| item.get("company_code"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_owned();
        let Some(ver_no) = item
            .get("time")
            .or_else(|| item.get("ver_no"))
            .or_else(|| item.get("timestamp"))
            .and_then(parse_epoch_seconds)
        else {
            continue;
        };
        let light_map = item
            .get("lightValMap")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let switch_map = item
            .get("switchValMap")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let track_map = item
            .get("railwayValMap")
            .or_else(|| item.get("railValMap"))
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();

        records.push(SignalRecord {
            station_code,
            company_code,
            ver_no,
            recv_time: format_utc_recv_time(ver_no),
            light_map,
            switch_map,
            track_map,
        });
    }

    if records.is_empty() {
        bail!("信号数据文件中没有匹配的有效记录");
    }
    records.sort_by(|a, b| a.ver_no.cmp(&b.ver_no).then_with(|| a.station_code.cmp(&b.station_code)));
    Ok(records)
}

/// Inspect unique station codes present in a downloaded signal JSON file.
pub fn inspect_signal_json_stations(input_path: &Path) -> Result<Vec<String>> {
    let raw = load_json_text(input_path)?;
    let records = extract_records(&raw, None)?;
    let stations: BTreeSet<String> = records.into_iter().map(|r| r.station_code).collect();
    Ok(stations.into_iter().collect())
}

fn find_station_code_map<'a>(code_maps: &'a CodeMaps, station: &str) -> Option<&'a CodeMap> {
    if let Some(m) = code_maps.get(station) {
        return Some(m);
    }
    if station.len() >= 9 {
        if let Some(m) = code_maps.get(&station[..9]) {
            return Some(m);
        }
    }
    if station.len() >= 7 {
        if let Some(m) = code_maps.get(&station[..7]) {
            return Some(m);
        }
    }
    code_maps
        .iter()
        .find(|(k, _)| k.starts_with(station) || station.starts_with(k.as_str()))
        .map(|(_, m)| m)
}

fn format_category_pairs(
    code_list: &[String],
    val_map: &Map<String, Value>,
    include_unmapped: bool,
) -> (String, usize) {
    let mut parts = Vec::with_capacity(code_list.len());
    let mut seen = BTreeSet::new();

    for name in code_list {
        let trimmed = name.trim();
        if trimmed.is_empty() || !seen.insert(trimmed.to_owned()) {
            continue;
        }
        if let Some(val) = val_map.get(trimmed).and_then(value_as_text) {
            parts.push(format!("{trimmed}:{val}"));
        }
    }

    if include_unmapped {
        let mut extras: Vec<(&String, &Value)> = val_map
            .iter()
            .filter(|(k, _)| !seen.contains(k.as_str()))
            .collect();
        extras.sort_by(|a, b| a.0.cmp(b.0));
        for (k, v) in extras {
            if let Some(val) = value_as_text(v) {
                parts.push(format!("{k}:{val}"));
            }
        }
    }

    let count = parts.len();
    (parts.join(";"), count)
}

fn center_pad(text: &str, width: usize) -> String {
    let len = text.chars().count();
    if len >= width {
        return text.to_owned();
    }
    let total = width - len;
    let left = total / 2;
    let right = total - left;
    format!("{}{}{}", " ".repeat(left), text, " ".repeat(right))
}

fn left_pad(text: &str, width: usize) -> String {
    let len = text.chars().count();
    if len >= width {
        return text.to_owned();
    }
    format!("{}{}", text, " ".repeat(width - len))
}

/// Convert downloaded signal JSON into PostgreSQL `query_result` aligned table format
/// using `code_maps` for device ordering (kind 3 = signals, kind 2 = switches, kind 12 = tracks).
pub fn export_signal_json_to_query_result(
    input_path: &Path,
    output_path: &Path,
    code_maps: &CodeMaps,
    options: &QueryResultExportOptions,
) -> Result<QueryResultExportStats> {
    let raw = load_json_text(input_path)?;
    let records = extract_records(&raw, options.station_code.as_deref())?;

    let unique_stations: BTreeSet<String> = records.iter().map(|r| r.station_code.clone()).collect();
    let mut missing = Vec::new();
    for st in &unique_stations {
        if find_station_code_map(code_maps, st).is_none() {
            missing.push(st.clone());
        }
    }
    if !missing.is_empty() {
        bail!(
            "缺少站码 {} 的码位配置，请先连接数据库或提供包含对应站码的码位缓存 JSON",
            missing.join("、")
        );
    }

    let mut rows: Vec<[String; 5]> = Vec::with_capacity(records.len());
    let mut max_signal_count = 0usize;
    let mut max_switch_count = 0usize;
    let mut max_track_count = 0usize;

    for rec in &records {
        let cmap = find_station_code_map(code_maps, &rec.station_code).unwrap();
        let empty: Vec<String> = Vec::new();
        let sig_list = cmap.get(&3).unwrap_or(&empty);
        let sw_list = cmap.get(&2).unwrap_or(&empty);
        let trk_list = cmap.get(&12).unwrap_or(&empty);

        let (signals, sig_n) =
            format_category_pairs(sig_list, &rec.light_map, options.include_unmapped);
        let (switches, sw_n) =
            format_category_pairs(sw_list, &rec.switch_map, options.include_unmapped);
        let (tracks, trk_n) =
            format_category_pairs(trk_list, &rec.track_map, options.include_unmapped);

        max_signal_count = max_signal_count.max(sig_n);
        max_switch_count = max_switch_count.max(sw_n);
        max_track_count = max_track_count.max(trk_n);

        let ver_str = rec.ver_no.to_string();
        let data_detail = format!(
            "{}&{}&{}&{}&{}&{}",
            ver_str, rec.station_code, rec.company_code, signals, switches, tracks
        );
        rows.push([
            rec.station_code.clone(),
            rec.company_code.clone(),
            ver_str,
            data_detail,
            rec.recv_time.clone(),
        ]);
    }

    let headers = [
        "station_code",
        "company_code",
        "ver_no",
        "data_detail",
        "recv_time",
    ];
    let mut widths = [
        headers[0].len(),
        headers[1].len(),
        headers[2].len(),
        headers[3].len(),
        headers[4].len(),
    ];
    for row in &rows {
        for i in 0..5 {
            widths[i] = widths[i].max(row[i].chars().count());
        }
    }

    if let Some(parent) = output_path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)?;
    }
    let file = fs::File::create(output_path)
        .with_context(|| format!("无法创建输出文件：{}", output_path.display()))?;
    let mut writer = BufWriter::with_capacity(256 * 1024, file);

    writeln!(
        writer,
        " {} | {} | {} | {} | {} ",
        center_pad(headers[0], widths[0]),
        center_pad(headers[1], widths[1]),
        center_pad(headers[2], widths[2]),
        center_pad(headers[3], widths[3]),
        center_pad(headers[4], widths[4]),
    )?;
    writeln!(
        writer,
        "{}+{}+{}+{}+{}",
        "-".repeat(widths[0] + 2),
        "-".repeat(widths[1] + 2),
        "-".repeat(widths[2] + 2),
        "-".repeat(widths[3] + 2),
        "-".repeat(widths[4] + 2),
    )?;
    for row in &rows {
        writeln!(
            writer,
            " {} | {} | {} | {} | {} ",
            left_pad(&row[0], widths[0]),
            left_pad(&row[1], widths[1]),
            left_pad(&row[2], widths[2]),
            left_pad(&row[3], widths[3]),
            left_pad(&row[4], widths[4]),
        )?;
    }
    writeln!(writer, "({} rows)", rows.len())?;
    writer.flush()?;

    Ok(QueryResultExportStats {
        rows: rows.len(),
        stations: unique_stations.into_iter().collect(),
        output_path: output_path.display().to_string(),
        signal_count: max_signal_count,
        switch_count: max_switch_count,
        track_count: max_track_count,
    })
}
