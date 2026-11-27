//! Station candidates use the same service and filtering rules as the Qt GUI.
use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::HashSet,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Station {
    pub code: String,
    pub station_code: String,
    pub name: String,
}
pub fn lookup(keyword: &str) -> Result<Vec<Station>> {
    let time = SystemTime::now()
        .duration_since(UNIX_EPOCH)?
        .as_millis()
        .to_string();
    let payload: Value = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(12))
        .build()?
        .get("http://teeechina.xicp.net:10007/gis/v2/railway/fuzzySearchByName")
        .query(&[("t", time.as_str()), ("bureauCode", "")])
        .send()?
        .error_for_status()?
        .json()?;
    parse(&payload, keyword)
}
pub fn parse(payload: &Value, keyword: &str) -> Result<Vec<Station>> {
    if payload["success"] != true {
        bail!(
            "{}",
            payload["errmsg"].as_str().unwrap_or("站场查询接口返回失败")
        )
    }
    let keyword = keyword.to_lowercase();
    let mut seen = HashSet::new();
    let mut stations = vec![];
    for item in payload["data"].as_array().into_iter().flatten() {
        let code = item["code"].as_str().unwrap_or("").trim();
        let name = item["name"].as_str().unwrap_or("").trim();
        if item["category"] != "STATION"
            || code.len() < 7
            || !code.as_bytes()[..7].iter().all(u8::is_ascii_digit)
        {
            continue;
        }
        if !keyword.is_empty()
            && !name.to_lowercase().contains(&keyword)
            && !code.contains(&keyword)
        {
            continue;
        }
        let station_code = &code[..7];
        if !seen.insert(station_code.to_owned()) {
            continue;
        }
        stations.push(Station {
            code: code.into(),
            station_code: station_code.into(),
            name: name.into(),
        });
    }
    stations.sort_by(|a, b| (&a.name, &a.code).cmp(&(&b.name, &b.code)));
    stations.truncate(300);
    Ok(stations)
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn filters_category_names_and_duplicate_prefixes() {
        let p = json!({"success":true,"data":[{"category":"STATION","code":"1626456001","name":"太原东"},{"category":"STATION","code":"1626456002","name":"太原东"},{"category":"LINE","code":"1626457","name":"太原线"},{"category":"STATION","code":"123","name":"太原"},{"category":"STATION","code":"1626457","name":"另一站"}]});
        assert_eq!(parse(&p, "太原").unwrap().len(), 1);
        assert_eq!(parse(&p, "1626457").unwrap()[0].name, "另一站");
        assert!(parse(&json!({"success":false}), "").is_err());
    }
}
