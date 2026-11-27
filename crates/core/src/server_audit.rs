//! Diagnostics for named YD/TDCS/API snapshots, using legacy normalized states.
use crate::{AnalysisOptions, AnalysisResult};
use anyhow::Result;
use chrono::NaiveDateTime;
use serde_json::{json, Value};
use std::{
    collections::{HashSet, VecDeque},
    fs,
};
fn moment(frame: &Value) -> Option<i64> {
    NaiveDateTime::parse_from_str(frame["time"].as_str()?, "%Y-%m-%d %H:%M:%S%.f")
        .ok()
        .map(|t| t.and_utc().timestamp_millis())
}
fn normalized_signal(value: i64, source: &str) -> i64 {
    if source == "yd" {
        value
    } else {
        match value {
            1 | 4 => 4,
            2 | 3 => 3,
            _ => 0,
        }
    }
}
fn map_signals(options: &AnalysisOptions) -> HashSet<(String, String)> {
    let mut signals = HashSet::new();
    let Some(path) = &options.map_path else {
        return signals;
    };
    let Ok(db) =
        rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
    else {
        return signals;
    };
    let Ok(mut statement) =
        db.prepare("SELECT stcode,name,code FROM t_signal_comm WHERE COALESCE(code,'')<>''")
    else {
        return signals;
    };
    let Ok(rows) = statement.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
        ))
    }) else {
        return signals;
    };
    for (yard, name, code) in rows.flatten() {
        signals.insert((yard.clone(), name));
        signals.insert((yard, code));
    }
    signals
}
fn issue(
    category: &str,
    device: &Value,
    frames: &[Value],
    first: usize,
    last: usize,
    message: String,
) -> Value {
    json!({"category":category,"device":device["id"],"name":device["name"],"station":device["station"],"time":frames[last]["time"],"start":frames[first]["time"],"end":frames[last]["time"],"durationSeconds":moment(&frames[last]).zip(moment(&frames[first])).map(|(b,a)|(b-a) as f64/1000.0),"startFrame":first,"endFrame":last,"source":frames[last]["sourceFile"],"line":frames[last]["logLine"],"message":message})
}
fn diagnostics(options: &AnalysisOptions, result: &AnalysisResult) -> Vec<Value> {
    let mapped = map_signals(options);
    let mut issues = vec![];
    let times: Vec<_> = result.frames.iter().map(moment).collect();
    for device in &result.devices {
        let id = device["id"].as_str().unwrap_or_default();
        let kind = device["kind"].as_str().unwrap_or_default();
        let station = device["station"].as_str().unwrap_or_default();
        let name = device["name"].as_str().unwrap_or_default();
        let signal_mapped = device["code"].as_str().is_some_and(|s| !s.is_empty())
            || mapped.contains(&(station.into(), name.into()));
        let mut prior = None;
        let mut pending = None;
        let mut last = None;
        let mut toggles = VecDeque::new();
        for (index, frame) in result.frames.iter().enumerate() {
            let frame_station = frame["stationCode"]
                .as_str()
                .or_else(|| frame["station"].as_str())
                .unwrap_or(station);
            if !station.is_empty() && frame_station != station && frame["states"].get(id).is_none()
            {
                continue;
            }
            if !["yd", "tdcs", "signal_api"]
                .contains(&frame["sourceFormat"].as_str().unwrap_or_default())
            {
                continue;
            }
            let Some(time) = times[index] else { continue };
            last = Some((index, time));
            let Some(raw) = frame["states"][id]["code"].as_i64() else {
                continue;
            };
            let value = if kind == "signal" {
                normalized_signal(raw, frame["sourceFormat"].as_str().unwrap_or_default())
            } else {
                raw
            };
            if prior == Some(value) {
                continue;
            }
            match kind {
                "signal" => {
                    if matches!(prior, Some(3 | 4)) && [3, 4].contains(&value) {
                        toggles.push_back((index, time, value));
                        while toggles.front().is_some_and(|(_, at, _)| time - at > 5000)
                            || toggles.len() > 3
                        {
                            toggles.pop_front();
                        }
                        if toggles.len() == 3
                            && toggles[0].2 == toggles[2].2
                            && toggles[0].2 != toggles[1].2
                        {
                            let category = if value == 4 {
                                "信号5秒内连续开关（关开关）"
                            } else {
                                "信号5秒内连续开关（开关开）"
                            };
                            issues.push(issue(
                                category,
                                device,
                                &result.frames,
                                toggles[0].0,
                                index,
                                format!(
                                    "三次连续状态变化，首末间隔{:.3}秒",
                                    (time - toggles[0].1) as f64 / 1000.0
                                ),
                            ));
                        }
                    }
                    if value == 3 {
                        pending = Some((index, time))
                    } else if value == 4 && prior == Some(3) {
                        pending = None
                    }
                    if value != 0 && ![3, 4].contains(&value) && signal_mapped {
                        issues.push(issue(
                            "未知信号值",
                            device,
                            &result.frames,
                            index,
                            index,
                            value.to_string(),
                        ));
                    }
                }
                "switch" => {
                    if value == 4 {
                        pending = Some((index, time))
                    } else if let Some((first, start)) = pending.take() {
                        if time - start
                            > options
                                .tuning
                                .switch_transition_timeout
                                .saturating_mul(1000)
                        {
                            issues.push(issue(
                                "道岔转换超时",
                                device,
                                &result.frames,
                                first,
                                index,
                                format!("持续{:.3}秒", (time - start) as f64 / 1000.0),
                            ));
                        }
                    }
                    if ![2, 3, 4].contains(&value) {
                        issues.push(issue(
                            "未知道岔值",
                            device,
                            &result.frames,
                            index,
                            index,
                            value.to_string(),
                        ));
                    }
                }
                "track" => {
                    if value == 1 {
                        pending = Some((index, time))
                    } else if prior == Some(1) {
                        pending = None
                    }
                    if ![0, 1, 2].contains(&value) {
                        issues.push(issue(
                            "未知轨道值",
                            device,
                            &result.frames,
                            index,
                            index,
                            value.to_string(),
                        ));
                    }
                }
                _ => {}
            }
            prior = Some(value);
        }
        if let (Some((first, start)), Some((last, end))) = (pending, last) {
            let (category, threshold) = match kind {
                "signal" => (
                    "信号持续开放/日志未见关闭",
                    options.tuning.signal_open_timeout,
                ),
                "switch" => (
                    "道岔持续转换/四开",
                    options.tuning.switch_transition_timeout,
                ),
                "track" => ("轨道持续占用/日志未见出清", options.track_occupied_timeout),
                _ => ("", i64::MAX),
            };
            if end - start > threshold.saturating_mul(1000) {
                issues.push(issue(
                    category,
                    device,
                    &result.frames,
                    first,
                    last,
                    format!("已持续至少{:.3}秒", (end - start) as f64 / 1000.0),
                ));
            }
        }
    }
    issues
}
pub fn augment(options: &AnalysisOptions, result: &mut AnalysisResult) -> Result<()> {
    let issues = diagnostics(options, result);
    if issues.is_empty() {
        return Ok(());
    }
    fs::create_dir_all(&options.output_dir)?;
    let path = options.output_dir.join("anomalies.csv");
    let mut previous = vec![];
    if path.is_file() {
        let mut reader = csv::Reader::from_path(&path)?;
        let headers = reader.headers()?.clone();
        for record in reader.records() {
            let record = record?;
            previous.push(
                ["category", "source", "line", "device", "message"].map(|key| {
                    headers
                        .iter()
                        .position(|h| h == key)
                        .and_then(|i| record.get(i))
                        .unwrap_or_default()
                        .to_owned()
                }),
            );
        }
    }
    let mut writer = csv::Writer::from_path(path)?;
    writer.write_record(["category", "source", "line", "device", "message"])?;
    for row in previous {
        writer.write_record(row)?;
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
            issue.to_string(),
        ])?;
        let first = issue["startFrame"].as_u64().unwrap_or(0) as usize;
        let last = issue["endFrame"].as_u64().unwrap_or(0) as usize;
        for frame in result.frames.iter_mut().take(last + 1).skip(first) {
            let station = frame["stationCode"]
                .as_str()
                .or_else(|| frame["station"].as_str());
            if station.is_some_and(|s| {
                issue["station"]
                    .as_str()
                    .is_some_and(|expected| s != expected)
            }) && frame["states"]
                .get(issue["device"].as_str().unwrap_or_default())
                .is_none()
            {
                continue;
            }
            if !frame["anomalies"].is_array() {
                frame["anomalies"] = json!([])
            }
            frame["anomalies"]
                .as_array_mut()
                .unwrap()
                .push(issue.clone());
        }
    }
    writer.flush()?;
    result.summary["anomalies"] =
        json!(result.summary["anomalies"].as_u64().unwrap_or(0) + issues.len() as u64);
    result.summary["serverAudit"] = json!(issues.len());
    fs::write(
        options.output_dir.join("server_anomalies.json"),
        serde_json::to_vec_pretty(&issues)?,
    )?;
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    fn options() -> AnalysisOptions {
        AnalysisOptions {
            logs: vec![],
            config: Default::default(),
            output_dir: Default::default(),
            full_only: false,
            source_format: "tdcs".into(),
            map_devices: vec![],
            map_path: None,
            station_code: "1234567".into(),
            track_occupied_timeout: 600,
            tuning: Default::default(),
        }
    }
    fn result(kind: &str, states: &[(i64, i64)], source: &str, mapped: bool) -> AnalysisResult {
        let id = format!("{kind}:S");
        AnalysisResult{devices:vec![json!({"id":id,"kind":kind,"name":"S","station":"123456701","code":if mapped {"12345670101"}else{""}})],frames:states.iter().map(|(seconds,value)|json!({"time":chrono::DateTime::from_timestamp(*seconds,0).unwrap().format("%Y-%m-%d %H:%M:%S%.3f").to_string(),"sourceFormat":source,"stationCode":"123456701","states":{&id:{"code":value}}})).collect(),summary:json!({"anomalies":0})}
    }
    #[test]
    fn normalized_api_same_name_signals_have_independent_open_timeouts() {
        let payload = json!({"data":[
            {"staCode":"123456701","time":100,"signalValueMap":{"SL10":2}},
            {"staCode":"123456702","time":100,"signalValueMap":{"SL10":1}},
            {"staCode":"123456701","time":401,"signalValueMap":{"SL10":2}},
            {"staCode":"123456702","time":401,"signalValueMap":{"SL10":1}}
        ]});
        let result = crate::history::normalize(&[payload], "1234567").unwrap();
        let issues = diagnostics(&options(), &result);
        assert_eq!(issues.len(), 1);
        assert_eq!(issues[0]["device"], "signal:123456701|SL10");
        assert_eq!(issues[0]["durationSeconds"], 301.);
    }
    #[test]
    fn composed_station_frames_audit_each_same_name_device_independently() {
        let mut result = result("signal", &[(0, 2), (301, 2)], "signal_api", true);
        result.devices = vec![
            json!({"id":"signal:123456701|S","kind":"signal","name":"S","station":"123456701","code":"123456701030001"}),
            json!({"id":"signal:123456702|S","kind":"signal","name":"S","station":"123456702","code":"123456702030001"}),
        ];
        for frame in &mut result.frames {
            frame["stationCode"] = json!("1234567");
            frame["states"] =
                json!({"signal:123456701|S":{"code":2},"signal:123456702|S":{"code":1}});
        }
        let issues = diagnostics(&options(), &result);
        assert_eq!(issues.len(), 1);
        assert_eq!(issues[0]["device"], "signal:123456701|S");
        assert_eq!(issues[0]["category"], "信号持续开放/日志未见关闭");
    }
    #[test]
    fn toggle_requires_three_transitions_inside_five_seconds() {
        let opts = options();
        let r = result("signal", &[(0, 1), (1, 2), (3, 1), (5, 3)], "tdcs", true);
        let issues = diagnostics(&opts, &r);
        assert_eq!(issues.len(), 1);
        assert_eq!(issues[0]["category"], "信号5秒内连续开关（开关开）");
        assert!(diagnostics(
            &opts,
            &result("signal", &[(0, 1), (1, 2), (3, 1), (7, 3)], "tdcs", true)
        )
        .is_empty());
    }
    #[test]
    fn signal_zero_and_unmapped_unknown_do_not_alert() {
        assert!(diagnostics(
            &options(),
            &result("signal", &[(0, 0), (1, 6)], "yd", false)
        )
        .is_empty());
        let issues = diagnostics(&options(), &result("signal", &[(0, 6)], "yd", true));
        assert_eq!(issues.len(), 1);
        assert_eq!(issues[0]["category"], "未知信号值");
    }
    #[test]
    fn pending_timeouts_and_completed_switch_transition() {
        let opts = options();
        for (kind, value, end, category) in [
            ("signal", 2, 301, "信号持续开放/日志未见关闭"),
            ("switch", 4, 11, "道岔持续转换/四开"),
            ("track", 1, 601, "轨道持续占用/日志未见出清"),
        ] {
            let issues = diagnostics(
                &opts,
                &result(kind, &[(0, value), (end, value)], "tdcs", true),
            );
            assert_eq!(issues.len(), 1);
            assert_eq!(issues[0]["category"], category);
        }
        let issues = diagnostics(
            &opts,
            &result("switch", &[(0, 4), (10, 4), (11, 2)], "yd", true),
        );
        assert_eq!(issues.len(), 1);
        assert_eq!(issues[0]["category"], "道岔转换超时");
    }
    #[test]
    fn exports_preserve_decode_rows_and_link_interval_frames() {
        let mut opts = options();
        opts.output_dir =
            std::env::temp_dir().join(format!("signal-server-audit-{}", std::process::id()));
        fs::create_dir_all(&opts.output_dir).unwrap();
        fs::write(
            opts.output_dir.join("anomalies.csv"),
            "category,message\ndecode,bad frame\n",
        )
        .unwrap();
        let mut result = result("signal", &[(0, 2), (301, 2)], "tdcs", true);
        result.summary["anomalies"] = json!(1);
        augment(&opts, &mut result).unwrap();
        assert_eq!(result.summary["anomalies"], 2);
        assert_eq!(result.summary["serverAudit"], 1);
        assert_eq!(result.frames[0]["anomalies"].as_array().unwrap().len(), 1);
        assert_eq!(result.frames[1]["anomalies"].as_array().unwrap().len(), 1);
        let mut reader = csv::Reader::from_path(opts.output_dir.join("anomalies.csv")).unwrap();
        assert_eq!(reader.headers().unwrap().len(), 5);
        let rows = reader
            .records()
            .collect::<std::result::Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].get(4), Some("bad frame"));
        fs::remove_dir_all(opts.output_dir).unwrap();
    }
    #[test]
    fn ended_signal_and_track_do_not_report_pending() {
        let opts = options();
        assert!(
            diagnostics(&opts, &result("signal", &[(0, 2), (301, 1)], "tdcs", true)).is_empty()
        );
        assert!(diagnostics(&opts, &result("track", &[(0, 1), (601, 0)], "tdcs", true)).is_empty());
    }
}
