//! Interval-level Digit diagnostics, preserving unknown/missing-bit semantics.
use crate::{AnalysisOptions, AnalysisResult};
use anyhow::Result;
use chrono::NaiveDateTime;
use serde_json::{json, Value};
use std::{fs::OpenOptions, path::Path};
fn seconds(frame: &Value) -> Option<i64> {
    NaiveDateTime::parse_from_str(frame["time"].as_str()?, "%Y-%m-%d %H:%M:%S%.f")
        .ok()
        .map(|t| t.and_utc().timestamp())
}
fn active(category: &str, device: &Value, frame: &Value) -> bool {
    let id = device["id"].as_str().unwrap_or_default();
    let state = &frame["states"][id];
    match category {
        "track_occupied_timeout" => device["kind"] == "track" && state["code"] == 1,
        "signal_lamp_conflict" => device["kind"] == "signal" && state["conflict"] == true,
        "signal_lamps_all_zero" => {
            if device["kind"] != "signal" || device["digitMapping"] != true {
                return false;
            }
            let Some(refs) = device["refs"].as_array() else {
                return false;
            };
            !refs.is_empty()
                && refs.iter().all(|r| {
                    r["adNum"]
                        .as_u64()
                        .is_some_and(|point| frame["bits"][point.to_string()].as_u64() == Some(0))
                })
        }
        _ => false,
    }
}
fn intervals(device: &Value, frames: &[Value], category: &str, timeout: i64) -> Vec<Value> {
    let mut out = vec![];
    let mut start = None;
    for index in 0..=frames.len() {
        let is_active = index < frames.len() && active(category, device, &frames[index]);
        if is_active && start.is_none() {
            start = Some(index)
        }
        if !is_active {
            if let Some(first) = start.take() {
                let last = index - 1;
                let end = index.min(frames.len() - 1);
                let duration = seconds(&frames[end])
                    .zip(seconds(&frames[first]))
                    .map(|(e, s)| (e - s).max(0))
                    .unwrap_or(0);
                if category == "track_occupied_timeout" && duration < timeout {
                    continue;
                }
                out.push(json!({"category":category,"device":device["id"],"name":device["name"],"source":frames[first]["sourceFile"],"line":frames[first]["logLine"],"start":frames[first]["time"],"end":frames[end]["time"],"durationSeconds":duration,"frames":last-first+1,"startFrame":first,"endFrame":last,"refs":device["refs"]}));
            }
        }
    }
    out
}
pub fn augment(
    options: &AnalysisOptions,
    result: &mut AnalysisResult,
    occupied_timeout: i64,
) -> Result<()> {
    let mut issues = vec![];
    for device in &result.devices {
        for category in [
            "track_occupied_timeout",
            "signal_lamp_conflict",
            "signal_lamps_all_zero",
        ] {
            issues.extend(intervals(
                device,
                &result.frames,
                category,
                occupied_timeout.max(1),
            ));
        }
    }
    if issues.is_empty() {
        return Ok(());
    }
    let path = options.output_dir.join("anomalies.csv");
    append(&path, &issues)?;
    for issue in &issues {
        let start = issue["startFrame"].as_u64().unwrap_or(0) as usize;
        let end = issue["endFrame"].as_u64().unwrap_or(0) as usize;
        for frame in result.frames.iter_mut().take(end + 1).skip(start) {
            if !frame["anomalies"].is_array() {
                frame["anomalies"] = json!([])
            }
            frame["anomalies"]
                .as_array_mut()
                .unwrap()
                .push(issue.clone());
        }
    }
    let previous = result.summary["anomalies"].as_u64().unwrap_or(0);
    result.summary["anomalies"] = json!(previous + issues.len() as u64);
    result.summary["durationAudit"] = json!(issues.len());
    std::fs::write(
        options.output_dir.join("duration_anomalies.json"),
        serde_json::to_vec_pretty(&issues)?,
    )?;
    Ok(())
}
fn append(path: &Path, issues: &[Value]) -> Result<()> {
    let needs_header = !path.is_file() || path.metadata()?.len() == 0;
    let mut writer = csv::WriterBuilder::new()
        .has_headers(false)
        .from_writer(OpenOptions::new().create(true).append(true).open(path)?);
    if needs_header {
        writer.write_record(["category", "source", "line", "device", "message"])?
    }
    for issue in issues {
        writer.write_record([
            issue["category"].as_str().unwrap_or_default().to_owned(),
            issue["source"].as_str().unwrap_or_default().to_owned(),
            issue["line"].to_string(),
            issue["device"].as_str().unwrap_or_default().to_owned(),
            issue.to_string(),
        ])?
    }
    writer.flush()?;
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    fn frame(time: &str, bit: Option<u8>, code: Option<u8>) -> Value {
        let mut f = json!({"time":time,"bits":{},"states":{"signal:S":{"code":code},"track:1DG":{"code":code}}});
        if let Some(v) = bit {
            f["bits"]["0"] = json!(v)
        }
        f
    }
    #[test]
    fn zero_lamps_require_all_mapped_bits_and_intervals_merge() {
        let d = json!({"id":"signal:S","kind":"signal","digitMapping":true,"refs":[{"adNum":0}]});
        let frames = vec![
            frame("2026-01-01 00:00:00", None, None),
            frame("2026-01-01 00:01:00", Some(0), None),
            frame("2026-01-01 00:02:00", Some(0), None),
            frame("2026-01-01 00:03:00", Some(1), Some(1)),
        ];
        let rows = intervals(&d, &frames, "signal_lamps_all_zero", 600);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["frames"], 2);
        assert_eq!(rows[0]["startFrame"], 1);
    }
    #[test]
    fn long_occupation_resets_on_unknown() {
        let d = json!({"id":"track:1DG","kind":"track"});
        let frames = vec![
            frame("2026-01-01 00:00:00", None, Some(1)),
            frame("2026-01-01 00:05:00", None, None),
            frame("2026-01-01 00:20:00", None, Some(1)),
            frame("2026-01-01 00:31:00", None, Some(0)),
        ];
        let rows = intervals(&d, &frames, "track_occupied_timeout", 600);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["startFrame"], 2);
        assert_eq!(rows[0]["durationSeconds"], 660);
    }
}
