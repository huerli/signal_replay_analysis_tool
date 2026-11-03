//! History signal protocol, migrated from the Python client's signed API.
//! Credentials are used only in memory and never included in exports or errors.
use crate::AnalysisResult;
use anyhow::{bail, Context, Result};
use chrono::{DateTime, FixedOffset, NaiveDateTime, TimeZone};
use reqwest::blocking::Client;
use serde_json::{json, Map, Value};
use std::{
    collections::{BTreeMap, HashSet},
    fs,
    path::Path,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const HISTORY_PATH: &str = "/jdf/signal/getHistorySignalData";
#[derive(Clone)]
pub struct Endpoint {
    pub key: String,
    pub name: String,
    pub url: String,
    pub username: String,
    pub password: String,
}
impl std::fmt::Debug for Endpoint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Endpoint")
            .field("key", &self.key)
            .field("name", &self.name)
            .field("url", &self.url)
            .finish_non_exhaustive()
    }
}
/// Search cwd, repository root, then executable directory. Never write credentials.
pub fn load_endpoints(path: Option<&Path>) -> Result<Vec<Endpoint>> {
    let executable = std::env::current_exe().ok();
    let candidates = if let Some(path) = path {
        vec![path.to_path_buf()]
    } else {
        let mut paths = vec![
            std::env::current_dir()?.join("config.ini"),
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config.ini"),
        ];
        if let Some(parent) = executable.as_deref().and_then(Path::parent) {
            paths.push(parent.join("config.ini"));
        }
        paths
    };
    let Some(file) = candidates.into_iter().find(|p| p.is_file()) else {
        return Ok(vec![]);
    };
    parse_endpoints(&fs::read_to_string(file)?)
}
pub fn parse_endpoints(text: &str) -> Result<Vec<Endpoint>> {
    let mut sections: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    let mut order = vec![];
    let mut section = String::new();
    for line in text.trim_start_matches('\u{feff}').lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with([';', '#']) {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            section = line[1..line.len() - 1].into();
            if !sections.contains_key(&section) {
                order.push(section.clone());
            }
            sections.entry(section.clone()).or_default();
        } else if let Some((key, value)) = line.split_once('=') {
            sections
                .entry(section.clone())
                .or_default()
                .insert(key.trim().to_ascii_lowercase(), value.trim().into());
        }
    }
    let keys = sections
        .get("Endpoints")
        .and_then(|s| s.get("list"))
        .map(|s| {
            s.split(',')
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| {
            order
                .iter()
                .filter_map(|s| s.strip_prefix("Endpoint:").map(str::to_owned))
                .collect()
        });
    let mut result = vec![];
    for key in keys {
        let Some(s) = sections.get(&format!("Endpoint:{key}")) else {
            continue;
        };
        let get = |k: &str| s.get(k).cloned().unwrap_or_default();
        let url = get("api_url").trim_end_matches('/').to_owned();
        if url.is_empty() {
            continue;
        }
        result.push(Endpoint {
            name: s
                .get("box_name")
                .filter(|s| !s.is_empty())
                .cloned()
                .unwrap_or(key.clone()),
            key,
            url,
            username: get("api_user"),
            password: get("api_password"),
        });
    }
    Ok(result)
}
pub fn parse_local_time(text: &str) -> Result<i64> {
    let local = NaiveDateTime::parse_from_str(text.trim(), "%Y-%m-%d %H:%M:%S")
        .context("时间格式应为 YYYY-MM-DD HH:MM:SS")?;
    Ok(FixedOffset::east_opt(28800)
        .unwrap()
        .from_local_datetime(&local)
        .single()
        .context("无效时间")?
        .timestamp())
}
pub fn time_chunks(start: i64, end: i64, max_span: i64) -> Result<Vec<(i64, i64)>> {
    if start >= end || max_span <= 0 {
        bail!("开始时间应早于结束时间，分片时长应大于0")
    }
    let mut chunks = vec![];
    let mut at = start;
    while at < end {
        let next = at.saturating_add(max_span).min(end);
        chunks.push((at, next));
        at = next;
    }
    Ok(chunks)
}
pub fn signature(url: &str) -> String {
    let content = ["/jdf", "/common", "/auth"]
        .iter()
        .find_map(|m| url.find(m).map(|p| &url[p..]))
        .unwrap_or(url);
    format!(
        "{:x}",
        md5::compute(
            content
                .replace("/jdf", "")
                .replace("/common", "")
                .replace("/auth", "")
        )
    )
}
fn succeeded(payload: &Value) -> bool {
    match payload.get("code") {
        Some(Value::Number(n)) => n.as_i64() == Some(0) || n.as_i64() == Some(200),
        Some(Value::String(s)) if !s.is_empty() => s == "0" || s == "200",
        _ => payload.is_object() && payload.get("success") != Some(&Value::Bool(false)),
    }
}
fn response_json(response: reqwest::blocking::Response) -> Result<Value> {
    if !response.status().is_success() {
        bail!("信号接口 HTTP {}", response.status().as_u16())
    }
    let body = response
        .text()
        .map_err(|_| anyhow::anyhow!("读取信号接口响应失败"))?;
    serde_json::from_str(body.trim_start_matches('\u{feff}')).context("信号接口响应不是有效JSON")
}
/// Perform requests using the exact legacy signing rules; errors omit URLs and tokens.
pub fn fetch(endpoint: &Endpoint, station: &str, start: i64, end: i64) -> Result<AnalysisResult> {
    if station.len() != 7 || !station.bytes().all(|b| b.is_ascii_digit()) {
        bail!("信号接口需要7位数字站码")
    }
    let chunks = time_chunks(start, end, 7200)?;
    let client = Client::builder()
        .timeout(Duration::from_secs(30))
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    let root = endpoint.url.trim_end_matches('/');
    let address = if root.ends_with(HISTORY_PATH) {
        root.to_owned()
    } else {
        format!("{root}{HISTORY_PATH}")
    };
    let mut base = reqwest::Url::parse(&address).context("信号接口地址无效")?;
    if !["http", "https"].contains(&base.scheme())
        || !base.username().is_empty()
        || base.password().is_some()
    {
        bail!("信号接口需要HTTP(S)地址且凭据应独立填写")
    }
    base.set_query(None);
    base.set_fragment(None);
    let mut token = None;
    let mut tenant = None;
    if !endpoint.username.is_empty() && !endpoint.password.is_empty() {
        let password = endpoint.password.trim();
        let normalized = if password.len() == 32 && password.bytes().all(|b| b.is_ascii_hexdigit())
        {
            password.to_owned()
        } else {
            format!("{:x}", md5::compute(password))
        };
        let mut login = base.clone();
        login.set_path("/auth/login");
        login
            .query_pairs_mut()
            .append_pair("username", &endpoint.username)
            .append_pair("password", &normalized);
        let t = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
        let payload = response_json(
            client
                .post(login)
                .header("appCode", "teee")
                .header("Signature", format!("{:x}", md5::compute(t.to_string())))
                .json(&json!({"t":t}))
                .send()
                .map_err(|_| anyhow::anyhow!("信号接口登录连接失败"))?,
        )?;
        if !succeeded(&payload) {
            bail!("信号接口登录失败")
        }
        token = payload
            .get("token")
            .or_else(|| payload.get("authorization"))
            .or_else(|| payload["data"].get("token"))
            .or_else(|| payload["data"].get("authorization"))
            .or_else(|| payload["data"].get("accessToken"))
            .and_then(Value::as_str)
            .map(str::to_owned);
        if token.is_none() {
            bail!("信号接口登录未返回token")
        }
        tenant = payload["data"].get("tenantId").map(|v| {
            v.as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| v.to_string())
        });
    }
    let mut payloads = vec![];
    for (from, to) in chunks {
        let mut url = base.clone();
        url.query_pairs_mut()
            .append_pair(
                "t",
                &SystemTime::now()
                    .duration_since(UNIX_EPOCH)?
                    .as_secs()
                    .to_string(),
            )
            .append_pair("staCode", station)
            .append_pair("startTs", &from.to_string())
            .append_pair("endTs", &to.to_string());
        let mut request = client
            .get(url.clone())
            .header("Content-Type", "application/json")
            .header("appCode", "teee")
            .header("Signature", signature(url.as_str()));
        if let Some(token) = &token {
            request = request.bearer_auth(token)
        }
        if let Some(tenant) = &tenant {
            request = request.header("tenant_id", tenant)
        }
        let payload = response_json(
            request
                .send()
                .map_err(|_| anyhow::anyhow!("信号接口分片连接失败"))?,
        )?;
        if !succeeded(&payload) {
            bail!("信号接口分片返回失败")
        }
        payloads.push(payload);
    }
    normalize(&payloads, station)
}
fn records(payload: &Value, station: &str) -> Vec<Value> {
    let data = &payload["data"];
    let array = data.as_array().or_else(|| {
        ["records", "dataList", "list"]
            .iter()
            .find_map(|k| data[*k].as_array())
    });
    let mut result = vec![];
    if let Some(array) = array {
        for item in array {
            let Some(object) = item.as_object() else {
                continue;
            };
            if let Some(children) = item["dataList"].as_array() {
                for child in children {
                    if let Some(object) = child.as_object() {
                        let mut object = object.clone();
                        object.entry("staCode").or_insert_with(|| {
                            item.get("staCode")
                                .cloned()
                                .unwrap_or_else(|| json!(station))
                        });
                        result.push(Value::Object(object));
                    }
                }
            } else {
                let mut object = object.clone();
                object.entry("staCode").or_insert_with(|| json!(station));
                result.push(Value::Object(object));
            }
        }
    }
    result
}
fn state_map(record: &Value, keys: &[&str]) -> Map<String, Value> {
    for key in keys {
        let value = if let Some(raw) = record[*key].as_str() {
            serde_json::from_str(raw).unwrap_or(Value::Null)
        } else {
            record[*key].clone()
        };
        if let Some(object) = value.as_object() {
            return object
                .iter()
                .filter_map(|(k, v)| {
                    v.as_i64()
                        .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
                        .map(|n| (k.clone(), json!(n)))
                })
                .collect();
        }
    }
    Map::new()
}
/// Normalize heterogeneous API payloads, retaining same-time distinct snapshots.
pub fn normalize(payloads: &[Value], station: &str) -> Result<AnalysisResult> {
    let mut frames = vec![];
    let mut devices = BTreeMap::new();
    let mut seen = HashSet::new();
    for record in payloads.iter().flat_map(|p| records(p, station)) {
        let code = record["staCode"]
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| record["staCode"].to_string());
        if code != station
            && !(station.len() == 7
                && code.len() == 9
                && code.starts_with(station)
                && code.bytes().all(|b| b.is_ascii_digit()))
        {
            continue;
        }
        let Some(mut ts) = ["time", "timeStamp", "timestamp", "ver_no", "ts", "timeSec"]
            .iter()
            .find_map(|k| {
                record[*k]
                    .as_f64()
                    .or_else(|| record[*k].as_str().and_then(|s| s.parse().ok()))
            })
        else {
            continue;
        };
        if ts > 10_000_000_000.0 {
            ts /= 1000.0
        }
        if !ts.is_finite() {
            continue;
        }
        let Some(dt) = DateTime::from_timestamp_millis((ts * 1000.0) as i64) else {
            continue;
        };
        let time = dt
            .with_timezone(&FixedOffset::east_opt(28800).unwrap())
            .format("%Y-%m-%d %H:%M:%S%.3f")
            .to_string();
        let mut states = Map::new();
        for (kind, keys) in [
            (
                "signal",
                &[
                    "lightValueMap",
                    "lightValMap",
                    "signalValueMap",
                    "signalValMap",
                ][..],
            ),
            ("switch", &["switchValueMap", "switchValMap"][..]),
            (
                "track",
                &["railValueMap", "railwayValMap", "railValMap"][..],
            ),
        ] {
            for (name, value) in state_map(&record, keys) {
                let id = format!("{kind}:{name}");
                if devices
                    .get(&id)
                    .is_some_and(|device: &Value| device["station"] != code)
                {
                    bail!("信号接口包含跨场同名设备 {name}，请按场码分批回放，当前版本不能安全合并")
                }
                devices
                    .entry(id.clone())
                    .or_insert_with(|| json!({"id":id,"kind":kind,"name":name,"station":code}));
                states.insert(id,json!({"code":value,"quality":if kind=="signal"&&value==0 {"unknown"}else{"known"},"conflict":false}));
            }
        }
        let occupy = state_map(&record, &["switchOccupyMap", "switchOccupyValMap"]);
        for (name, value) in occupy {
            let id = format!("switch:{name}");
            if let Some(s) = states.get_mut(&id).and_then(Value::as_object_mut) {
                s.insert("occupy".into(), value);
            }
        }
        let frame = json!({"time":time,"logTime":time,"kind":"full","sourceFormat":"signal_api","station":code,"stationCode":code,"states":states});
        if seen.insert(frame.to_string()) {
            frames.push(frame)
        }
    }
    if frames.is_empty() {
        bail!("信号接口未返回当前站的有效快照")
    }
    frames.sort_by(|a, b| a["time"].as_str().cmp(&b["time"].as_str()));
    Ok(AnalysisResult {
        summary: json!({"frames":frames.len(),"devices":devices.len(),"anomalies":0,"routeAnalysisAvailable":false,"limitation":"Rust版尚未迁移完整拓扑进路推断","source":"signal_api"}),
        frames,
        devices: devices.into_values().collect(),
    })
}
pub fn write_result(result: &AnalysisResult, output: &Path) -> Result<()> {
    fs::create_dir_all(output)?;
    fs::write(output.join("replay.json"), serde_json::to_vec(result)?)?;
    fs::write(
        output.join("summary.json"),
        serde_json::to_vec_pretty(&result.summary)?,
    )?;
    let mut csv = csv::Writer::from_path(output.join("frame_state_maps.csv"))?;
    csv.write_record(["frame", "time", "device", "kind", "name", "state"])?;
    for (index, frame) in result.frames.iter().enumerate() {
        for device in &result.devices {
            let id = device["id"].as_str().unwrap_or_default();
            if let Some(code) = frame["states"][id]["code"].as_i64() {
                csv.write_record([
                    index.to_string(),
                    frame["time"].as_str().unwrap_or_default().into(),
                    id.into(),
                    device["kind"].as_str().unwrap_or_default().into(),
                    device["name"].as_str().unwrap_or_default().into(),
                    code.to_string(),
                ])?;
            }
        }
    }
    csv.flush()?;
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn chunks_and_local_time() {
        assert_eq!(
            time_chunks(0, 14401, 7200).unwrap(),
            vec![(0, 7200), (7200, 14400), (14400, 14401)]
        );
        assert!(time_chunks(1, 1, 7200).is_err());
        assert_eq!(parse_local_time("1970-01-01 08:00:00").unwrap(), 0);
    }
    #[test]
    fn ini_preserves_order_and_redacts_password() {
        let e=parse_endpoints("[Endpoints]\nlist=b,a\n[Endpoint:a]\napi_url=http://a/\n[Endpoint:b]\nbox_name=测试\napi_url=http://b\napi_password=secret%word\n").unwrap();
        assert_eq!(e[0].key, "b");
        assert_eq!(e[0].password, "secret%word");
        assert!(!format!("{:?}", e[0]).contains("secret"));
    }
    #[test]
    fn aliases_milliseconds_duplicate_and_station_filter() {
        let p = json!({"code":200,"success":false,"data":{"records":[{"staCode":"1234567","dataList":[{"timeStamp":"1000000000001","signalValMap":"{\"S\":1}","switchValMap":{"1":2}},{"timeStamp":"1000000000001","signalValMap":"{\"S\":1}","switchValMap":{"1":2}}]},{"staCode":"7654321","time":1000000000001i64}]}});
        assert!(succeeded(&p));
        let r = normalize(&[p], "1234567").unwrap();
        assert_eq!(r.frames.len(), 1);
        assert_eq!(r.frames[0]["states"]["signal:S"]["code"], 1);
        assert_eq!(r.devices.len(), 2);
    }
    #[test]
    fn grouped_yard_response_matches_station_prefix_and_preserves_yard() {
        let payload = json!({"code":200,"data":[{"staCode":"123456701","dataList":[{"time":101,"lightValueMap":{"S":1}}]}]});
        let result = normalize(&[payload], "1234567").unwrap();
        assert_eq!(result.frames[0]["station"], "123456701");
        assert_eq!(result.devices[0]["station"], "123456701");
    }
    #[test]
    fn repeated_names_across_yards_are_rejected() {
        let payload = json!({"code":200,"data":[{"staCode":"123456701","dataList":[{"time":101,"lightValueMap":{"S":1}}]},{"staCode":"123456702","dataList":[{"time":102,"lightValueMap":{"S":2}}]}]});
        let error = normalize(&[payload], "1234567").unwrap_err().to_string();
        assert!(error.contains("跨场同名"));
    }
    #[test]
    fn local_mock_login_and_signed_fetch() {
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            for index in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut first = String::new();
                reader.read_line(&mut first).unwrap();
                let mut headers = BTreeMap::new();
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if line == "\r\n" {
                        break;
                    }
                    let (name, value) = line.split_once(':').unwrap();
                    headers.insert(name.to_ascii_lowercase(), value.trim().to_owned());
                }
                assert_eq!(headers["appcode"], "teee");
                let payload = if index == 0 {
                    assert!(first.starts_with("POST /auth/login?username=user&password="));
                    assert!(first.contains(&format!("{:x}", md5::compute("secret"))));
                    json!({"code":200,"data":{"token":"mock-token","tenantId":123}})
                } else {
                    assert_eq!(headers["authorization"], "Bearer mock-token");
                    assert_eq!(headers["tenant_id"], "123");
                    let path = first.split_whitespace().nth(1).unwrap();
                    assert_eq!(headers["signature"], signature(path));
                    assert!(path.contains("staCode=1234567&startTs=100&endTs=200"));
                    json!({"code":200,"data":[{"time":101,"lightValueMap":{"S":1}}]})
                }
                .to_string();
                write!(stream,"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",payload.len(),payload).unwrap();
            }
        });
        let endpoint = Endpoint {
            key: "mock".into(),
            name: "mock".into(),
            url: format!("http://{address}"),
            username: "user".into(),
            password: "secret".into(),
        };
        let result = fetch(&endpoint, "1234567", 100, 200).unwrap();
        assert_eq!(result.frames.len(), 1);
        assert_eq!(result.frames[0]["states"]["signal:S"]["code"], 1);
        server.join().unwrap();
    }
    #[test]
    fn signature_matches_legacy() {
        assert_eq!(
            signature("http://example/jdf/signal/getHistorySignalData?t=1&staCode=1234567"),
            format!(
                "{:x}",
                md5::compute("/signal/getHistorySignalData?t=1&staCode=1234567")
            )
        );
    }
}
