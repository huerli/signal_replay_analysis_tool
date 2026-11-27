//! Digit/CONDLL physical-reference audit. Logical indices are reported separately
//! and are never substituted for Digit physical AD addresses.
use crate::{AnalysisOptions, AnalysisResult, DigitPoint};
use anyhow::Result;
use serde_json::{json, Value};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
};
#[derive(Debug, Clone)]
struct Reference {
    name: String,
    address: i64,
    logic: bool,
    line: usize,
}
#[derive(Debug, Clone)]
struct Entry {
    kind: String,
    name: String,
    refs: Vec<Reference>,
}
fn condll(path: &Path) -> Result<Vec<Entry>> {
    let text = crate::text(path)?;
    let mut section = String::new();
    let mut entries = vec![];
    for (i, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.starts_with('[') && line.ends_with(']') {
            section = line[1..line.len() - 1].into();
            continue;
        }
        let Some((key, body)) = line.split_once('=') else {
            continue;
        };
        if key.trim().parse::<usize>().is_err() {
            continue;
        }
        let (kind, start, name_index) = match section.as_str() {
            "信号机" => ("signal", 2, Some(1)),
            "道岔" => ("switch", 2, Some(1)),
            "无岔区段" => ("track", 1, None),
            "逻辑开关量" => ("logic", 3, Some(0)),
            _ => continue,
        };
        let cells: Vec<_> = body.split(',').collect();
        let mut refs = vec![];
        for c in cells.iter().skip(start) {
            let p: Vec<_> = c.split(';').map(str::trim).collect();
            if ![3, 4].contains(&p.len()) {
                continue;
            }
            let Ok(address) = p[p.len() - 1].parse() else {
                continue;
            };
            if address == 65535 {
                continue;
            }
            let logic = p[p.len() - 2] == "1";
            refs.push(Reference {
                name: p[0].into(),
                address,
                logic,
                line: i + 1,
            });
        }
        let name = name_index
            .and_then(|n| cells.get(n))
            .map(|s| s.trim().to_owned())
            .unwrap_or_else(|| {
                refs.first()
                    .and_then(|r| r.name.rsplit_once('-'))
                    .map(|(n, _)| n.to_owned())
                    .unwrap_or_default()
            });
        entries.push(Entry {
            kind: kind.into(),
            name,
            refs,
        });
    }
    Ok(entries)
}
fn find_condll(digit: &Path) -> Option<PathBuf> {
    let parent = digit.parent()?;
    let stem = digit.file_stem()?.to_str()?;
    let prefix = if stem.to_ascii_lowercase().ends_with("digit") {
        &stem[..stem.len() - 5]
    } else {
        ""
    };
    let names = [format!("{prefix}condll.ini"), "condll.ini".to_owned()];
    let files = std::fs::read_dir(parent)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .collect::<Vec<_>>();
    names.iter().find_map(|name| {
        files
            .iter()
            .find(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|s| s.eq_ignore_ascii_case(name))
            })
            .cloned()
    })
}
fn order_devices<'a>(devices: &'a [Value], entries: &[Entry], digit: &Path) -> Vec<&'a Value> {
    let mut order: HashMap<(String, String), usize> = HashMap::new();
    for (i, e) in entries.iter().enumerate() {
        order
            .entry((e.kind.clone(), crate::canonical(&e.name)))
            .or_insert(i);
    }
    if let Some(parent) = digit.parent() {
        if let Ok(text) = crate::text(&parent.join("teee.ini")) {
            let mut section = false;
            for (i, line) in text.lines().enumerate() {
                let line = line.trim();
                if line.starts_with('[') {
                    section = line == "[区段列表]";
                    continue;
                }
                if section {
                    if let Some((_, body)) = line.split_once('=') {
                        let name = body.split(',').next().unwrap_or("").trim();
                        order
                            .entry(("track".into(), crate::canonical(name)))
                            .or_insert(i);
                    }
                }
            }
        }
    }
    let mut out: Vec<_> = devices.iter().collect();
    out.sort_by_key(|d| {
        let kind = d["kind"].as_str().unwrap_or_default();
        (
            match kind {
                "signal" => 0,
                "switch" => 1,
                _ => 2,
            },
            order
                .get(&(
                    kind.into(),
                    crate::canonical(d["name"].as_str().unwrap_or_default()),
                ))
                .copied()
                .unwrap_or(usize::MAX),
        )
    });
    out
}
pub fn export(
    options: &AnalysisOptions,
    result: &mut AnalysisResult,
    points: &[DigitPoint],
) -> Result<()> {
    if points.is_empty()
        || !options
            .config
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("ini"))
    {
        return Ok(());
    }
    let mut digit_writer = csv::Writer::from_path(options.output_dir.join("digit_points.csv"))?;
    for point in points {
        digit_writer.serialize(point)?;
    }
    digit_writer.flush()?;
    let path = find_condll(&options.config);
    let entries = path
        .as_ref()
        .map(|p| condll(p))
        .transpose()?
        .unwrap_or_default();
    let mut table = csv::Writer::from_path(options.output_dir.join("element_mapping.csv"))?;
    table.write_record([
        "element_type",
        "element_name",
        "mapping_status",
        "primary_count",
        "primary_digit_names",
        "primary_bit_positions",
        "primary_digit_addresses",
        "condll_names",
        "condll_logic_names",
        "mapping_note",
    ])?;
    let mut issues = vec![];
    let mut light = vec![];
    let mut switch = vec![];
    let mut track = vec![];
    let mut metadata = serde_json::Map::new();
    for d in order_devices(&result.devices, &entries, &options.config) {
        let kind = d["kind"].as_str().unwrap_or_default();
        let name = d["name"].as_str().unwrap_or_default();
        let refs = d["refs"].as_array().cloned().unwrap_or_default();
        let primary: Vec<_> = refs
            .iter()
            .filter_map(|r| r["adNum"].as_u64().map(|i| i as usize))
            .collect();
        let matching: Vec<_> = entries
            .iter()
            .filter(|e| e.kind == kind && crate::canonical(&e.name) == crate::canonical(name))
            .flat_map(|e| &e.refs)
            .collect();
        let physical: Vec<_> = matching.iter().filter(|r| !r.logic).collect();
        let logical: Vec<_> = matching.iter().filter(|r| r.logic).collect();
        let mut detail = vec![];
        for r in &physical {
            if !points.iter().any(|p| {
                crate::canonical(&p.name) == crate::canonical(&r.name) && p.ad == r.address
            }) {
                detail.push(format!(
                    "CONDLL第{}行物理引用{} AD={}与Digit不符",
                    r.line, r.name, r.address
                ));
            }
        }
        if !logical.is_empty() {
            detail.push("CONDLL逻辑索引仅列示，未执行逻辑条件".into())
        }
        let status = if path.is_none() {
            "未核验"
        } else if primary.is_empty() {
            "缺少主映射"
        } else if !detail.is_empty() {
            if logical.is_empty() {
                "不一致"
            } else {
                "未应用逻辑条件"
            }
        } else if physical.is_empty() {
            "缺少CONDLL物理引用"
        } else {
            "一致"
        };
        if !["一致", "未核验"].contains(&status) {
            issues.push(json!({"category":"mapping","kind":kind,"name":name,"message":detail.join("；"),"status":status}))
        }
        table.write_record([
            kind.to_owned(),
            name.to_owned(),
            status.into(),
            primary.len().to_string(),
            primary
                .iter()
                .filter_map(|i| points.get(*i))
                .map(|p| p.name.clone())
                .collect::<Vec<_>>()
                .join(","),
            primary
                .iter()
                .map(|i| i.to_string())
                .collect::<Vec<_>>()
                .join(","),
            primary
                .iter()
                .filter_map(|i| points.get(*i))
                .map(|p| p.ad.to_string())
                .collect::<Vec<_>>()
                .join(","),
            physical
                .iter()
                .map(|r| format!("{};{}", r.name, r.address))
                .collect::<Vec<_>>()
                .join(","),
            logical
                .iter()
                .map(|r| format!("{};逻辑索引{}", r.name, r.address))
                .collect::<Vec<_>>()
                .join(","),
            detail.join("；"),
        ])?;
        let mut export_refs: Vec<_> = refs
            .iter()
            .filter_map(|r| {
                Some((
                    r["name"].as_str()?.to_owned(),
                    r["suffix"].as_str()?.to_owned(),
                    r["code"].as_i64()?,
                    r["adNum"].as_u64()?,
                ))
            })
            .collect();
        match kind {
            "signal" => {
                let order = [
                    "H", "L", "U", "B", "A", "LL", "UU", "USU", "HS", "BR", "BS", "LS", "US", "LU",
                    "HB",
                ];
                export_refs
                    .sort_by_key(|r| (order.iter().position(|s| *s == r.1).unwrap_or(99), r.3));
                let values: Vec<_> = export_refs
                    .iter()
                    .rev()
                    .map(|r| {
                        let code = match r.2 {
                            5 | 6 | 7 | 10 | 11 | 12 | 13 => 2,
                            8 => 5,
                            9 => 3,
                            c => c,
                        };
                        format!("{};{code};0;{}", r.0, r.3)
                    })
                    .collect();
                if !values.is_empty() {
                    let m = options
                        .map_devices
                        .iter()
                        .find(|m| m["kind"] == kind && m["name"] == name)
                        .cloned()
                        .unwrap_or(Value::Null);
                    let default = if m["functionType"] == 5 && m["attach"] != 1 {
                        4
                    } else {
                        1
                    };
                    metadata.insert(name.into(),json!({"functionType":m["functionType"].as_i64().unwrap_or(0),"attach":m["attach"].as_i64().unwrap_or(0)}));
                    light.push(format!("{name},{default},{}", values.join(",")));
                }
            }
            "switch" => {
                let norm = crate::canonical(name);
                for (i, p) in points.iter().enumerate() {
                    if let Some((base, suffix)) = crate::canonical(&p.name).rsplit_once('-') {
                        if base == norm && ["DS", "DF"].contains(&suffix) {
                            export_refs.push((p.name.clone(), suffix.into(), 4, i as u64));
                        }
                    }
                }
                export_refs.sort_by_key(|r| {
                    (
                        match r.1.as_str() {
                            "L" => 0,
                            "U" => 1,
                            "DS" => 2,
                            _ => 3,
                        },
                        r.3,
                    )
                });
                let values: Vec<_> = export_refs
                    .iter()
                    .map(|r| format!("{};{};0;{}", r.0, r.2, r.3))
                    .collect();
                if !values.is_empty() {
                    switch.push(format!("{name},4,{}", values.join(",")))
                }
            }
            "track" => {
                let mut red = vec![];
                let mut white = vec![];
                let mut seen = HashSet::new();
                for r in &export_refs {
                    if !seen.insert((r.0.clone(), r.3)) {
                        continue;
                    }
                    let value = format!("{};0;0;{}", r.0, r.3);
                    if r.2 == 1 {
                        red.push(value)
                    } else if r.2 == 2 {
                        white.push(value)
                    }
                }
                if !red.is_empty() || !white.is_empty() {
                    let rn = red.len();
                    let wn = white.len();
                    red.extend(white);
                    track.push(format!("{name},0,0,{rn},1,0,{wn},2,{}", red.join(",")))
                }
            }
            _ => {}
        }
    }
    table.flush()?;
    let map = json!({"lightList":light,"switchList":switch,"railwayList":track,"logicList":[],"signalMetadata":metadata});
    let stamp = chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
    let station_name = options
        .map_path
        .as_deref()
        .and_then(|p| crate::map_data::station_name_from_map(p, &options.station_code).ok().flatten())
        .unwrap_or_else(|| options.station_code.clone());
    let full_code = if options.station_code.len() == 7 {
        format!("{}00", options.station_code)
    } else {
        options.station_code.clone()
    };
    let root = json!({
        "stationName": station_name,
        "stationCode": full_code,
        "needMerge": 0,
        "mergeStaCode": full_code,
        "topStaCode": full_code,
        "sourceCompanyCode": "CL01",
        "sourceStaCode": result.frames.first().and_then(|f| f["sourceCode"].as_str()).unwrap_or(""),
        "inputType": 3,
        "mappingOnly": true,
        "createTsSys": stamp,
        "updateTsSys": stamp,
        "digitPoints": points,
        "codeMapData": ascii_json(&map)?
    });
    let directory = std::env::var_os("SIGNAL_MAPCODE_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| options.output_dir.join("mapcode"));
    std::fs::create_dir_all(&directory)?;
    std::fs::write(
        directory.join(format!("code{}.json", options.station_code)),
        serde_json::to_vec_pretty(&root)?,
    )?;
    std::fs::write(
        options.output_dir.join("mapping_report.json"),
        serde_json::to_vec_pretty(
            &json!({"devices":result.devices.len(),"issues":issues,"condll":path,"logicConditionsApplied":false,"limitation":"审计物理名称与AD，未完整迁移CONDLL逻辑覆盖等价性证明"}),
        )?,
    )?;
    let file = std::fs::OpenOptions::new()
        .append(true)
        .open(options.output_dir.join("anomalies.csv"))?;
    let mut writer = csv::WriterBuilder::new()
        .has_headers(false)
        .from_writer(file);
    for issue in &issues {
        writer.write_record([
            "mapping",
            options.config.to_str().unwrap_or_default(),
            "",
            issue["name"].as_str().unwrap_or_default(),
            issue["message"]
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or(issue["status"].as_str().unwrap_or_default()),
        ])?;
    }
    writer.flush()?;
    result.summary["mappingIssues"] = json!(issues.len());
    Ok(())
}

fn ascii_json(value: &Value) -> Result<String> {
    let text = serde_json::to_string(value)?;
    let mut result = String::new();
    for c in text.chars() {
        if c.is_ascii() {
            result.push(c)
        } else {
            let mut buf = [0; 2];
            for unit in c.encode_utf16(&mut buf) {
                result.push_str(&format!("\\u{unit:04x}"));
            }
        }
    }
    Ok(result)
}
pub fn expected_source(config: &Path) -> Result<Option<String>> {
    if config
        .extension()
        .is_some_and(|s| s.eq_ignore_ascii_case("ini"))
    {
        if let Some(path) = find_condll(config) {
            let mut overview = false;
            for line in crate::text(&path)?.lines() {
                let line = line.trim();
                if line.starts_with('[') {
                    overview = line == "[概述]";
                    continue;
                }
                if overview {
                    if let Some((key, value)) = line.split_once('=') {
                        if key.trim() == "站名" {
                            let value = value.trim();
                            if !value.is_empty() && value.chars().all(|c| c.is_ascii_alphanumeric())
                            {
                                return Ok(Some(value.into()));
                            }
                        }
                    }
                }
            }
        }
        Ok(None)
    } else {
        let root: Value = serde_json::from_str(&crate::text(config)?)?;
        Ok(root["sourceStaCode"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_owned))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn logic_indices_remain_separate_from_physical_addresses() {
        let path = std::env::temp_dir().join(format!("condll-{}.ini", std::process::id()));
        std::fs::write(&path, "[信号机]\n1=0,S,S-H;0;100,S-L;1;7\n").unwrap();
        let entries = condll(&path).unwrap();
        assert_eq!(entries[0].refs[0].address, 100);
        assert!(!entries[0].refs[0].logic);
        assert_eq!(entries[0].refs[1].address, 7);
        assert!(entries[0].refs[1].logic);
        std::fs::remove_file(path).unwrap();
    }
    #[test]
    fn nested_code_map_uses_unicode_escapes() {
        let encoded = ascii_json(&json!({"name":"SⅥ"})).unwrap();
        assert!(encoded.contains("\\u2165"));
        assert_eq!(
            serde_json::from_str::<Value>(&encoded).unwrap()["name"],
            "SⅥ"
        );
    }
}
