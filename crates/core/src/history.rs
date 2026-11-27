//! History signal protocol, migrated from the Python client's signed API.
//! Credentials are used only in memory and never included in exports or errors.
use crate::{write_json, AnalysisResult};
use anyhow::{bail, Context, Result};
use chrono::{DateTime, FixedOffset, NaiveDateTime, TimeZone};
use reqwest::blocking::Client;
use serde_json::{json, Map, Value};
use std::{
    collections::{hash_map::DefaultHasher, BTreeMap, HashMap},
    fs,
    hash::{Hash, Hasher},
    path::Path,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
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
/// Classify transport failures without exposing credential-bearing request URLs.
fn transport_failure(stage: &str, error: reqwest::Error) -> anyhow::Error {
    use std::error::Error;
    use std::io::ErrorKind;
    let mut cause = error.source();
    let mut io_kind = None;
    let mut dns = false;
    let mut certificate = false;
    let mut proxy = false;
    while let Some(source) = cause {
        if let Some(io) = source.downcast_ref::<std::io::Error>() {
            io_kind = Some(io.kind());
        }
        // Inspect details only for classification; never return raw error text.
        let text = source.to_string().to_ascii_lowercase();
        dns |= text.contains("dns") || text.contains("failed to lookup");
        certificate |= text.contains("certificate") || text.contains("certvalid");
        proxy |= text.contains("proxy") || text.contains("tunnel");
        cause = source.source();
    }
    let reason = if error.is_timeout() {
        "请求超时，未能在时限内完成连接或收到响应；请检查内网/VPN、代理和接口服务"
    } else if certificate {
        "TLS证书校验失败，请检查服务器证书和本机信任配置"
    } else if dns {
        "域名解析失败，请检查地址和DNS配置"
    } else if proxy {
        "代理连接失败，请检查系统代理和内网地址的绕过规则"
    } else {
        match io_kind {
            Some(ErrorKind::ConnectionRefused) => "连接被拒绝，请检查接口端口和服务是否启动",
            Some(ErrorKind::PermissionDenied) => "网络访问被拒绝，请检查系统网络权限和防火墙",
            Some(ErrorKind::NetworkUnreachable | ErrorKind::HostUnreachable) => {
                "网络或主机不可达，请检查内网/VPN连接和路由"
            }
            Some(
                ErrorKind::ConnectionReset
                | ErrorKind::ConnectionAborted
                | ErrorKind::UnexpectedEof,
            ) => "连接被中断，请检查服务端、网关和代理状态",
            _ if error.is_connect() => "无法建立连接，请检查接口地址、端口和内网/VPN连接",
            _ => "请求发送或响应读取失败，请检查接口服务与网络连接",
        }
    };
    anyhow::anyhow!("信号接口{stage}失败：{reason}")
}
fn response_json(response: reqwest::blocking::Response) -> Result<Value> {
    if !response.status().is_success() {
        bail!("信号接口 HTTP {}", response.status().as_u16())
    }
    let body = response
        .text()
        .map_err(|error| transport_failure("响应读取", error))?;
    serde_json::from_str(body.trim_start_matches('\u{feff}')).context("信号接口响应不是有效JSON")
}
/// Perform requests using the exact legacy signing rules; errors omit URLs and tokens.
pub fn fetch(endpoint: &Endpoint, station: &str, start: i64, end: i64) -> Result<AnalysisResult> {
    fetch_with_progress(endpoint, station, start, end, |_| {})
}

/// Report request stages and timings without credentials or signed URLs.
pub fn fetch_with_progress(
    endpoint: &Endpoint,
    station: &str,
    start: i64,
    end: i64,
    mut progress: impl FnMut(String),
) -> Result<AnalysisResult> {
    if station.len() != 7 || !station.bytes().all(|b| b.is_ascii_digit()) {
        bail!("信号接口需要7位数字站码")
    }
    let chunks = time_chunks(start, end, 7200)?;
    let client = Client::builder()
        .connect_timeout(Duration::from_secs(5))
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
        progress("正在登录信号接口…（连接超时5秒，请求超时30秒）".into());
        let started = Instant::now();
        let payload = response_json(
            client
                .post(login)
                .header("Accept", "application/json")
                .header("appCode", "teee")
                .header("Signature", format!("{:x}", md5::compute(t.to_string())))
                .json(&json!({"t":t}))
                .send()
                .map_err(|error| transport_failure("登录请求", error))?,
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
        progress(format!(
            "接口登录完成，耗时 {:.1} 秒",
            started.elapsed().as_secs_f64()
        ));
    }
    let mut payloads = vec![];
    let total = chunks.len();
    for (index, (from, to)) in chunks.into_iter().enumerate() {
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
        progress(format!(
            "正在下载历史信号 {}/{}：{} 秒数据…",
            index + 1,
            total,
            to - from
        ));
        let started = Instant::now();
        let payload = response_json(
            request
                .send()
                .map_err(|error| transport_failure("分片请求", error))?,
        )?;
        if !succeeded(&payload) {
            bail!("信号接口分片返回失败")
        }
        progress(format!(
            "历史信号 {}/{} 下载完成，耗时 {:.1} 秒",
            index + 1,
            total,
            started.elapsed().as_secs_f64()
        ));
        payloads.push(payload);
    }
    progress("正在解析设备快照…".into());
    let started = Instant::now();
    let result = normalize(&payloads, station)?;
    progress(format!(
        "设备快照解析完成：{} 帧，耗时 {:.1} 秒",
        result.frames.len(),
        started.elapsed().as_secs_f64()
    ));
    Ok(result)
}
// Borrow snapshots from the response: cloning a grouped response duplicates every
// device map before normalization has even started.
fn records<'a>(payload: &'a Value, station: &str) -> Vec<(&'a Value, String)> {
    let data = &payload["data"];
    let array = data.as_array().or_else(|| {
        ["records", "dataList", "list"]
            .iter()
            .find_map(|k| data[*k].as_array())
    });
    let mut result = vec![];
    if let Some(array) = array {
        for item in array {
            if !item.is_object() {
                continue;
            }
            if let Some(children) = item["dataList"].as_array() {
                for child in children.iter().filter(|child| child.is_object()) {
                    // Explicit empty/null station codes use the requested station,
                    // whereas an absent child code inherits the enclosing yard.
                    let code = if child.get("staCode").is_some() {
                        record_station(child, station)
                    } else {
                        record_station(item, station)
                    };
                    result.push((child, code));
                }
            } else {
                result.push((item, record_station(item, station)));
            }
        }
    }
    result
}
fn record_station(record: &Value, fallback: &str) -> String {
    match record.get("staCode") {
        Some(Value::String(code)) if !code.trim().is_empty() => code.trim().to_owned(),
        Some(Value::Number(code)) => code.to_string(),
        _ => fallback.to_owned(),
    }
}
fn state_map(record: &Value, keys: &[&str]) -> Map<String, Value> {
    for key in keys {
        let parsed;
        let value = if let Some(raw) = record[*key].as_str() {
            parsed = serde_json::from_str(raw).unwrap_or(Value::Null);
            &parsed
        } else {
            &record[*key]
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
    // Store frame indices behind compact hashes, verifying equality on collisions.
    // Keeping serialized JSON strings here used another full replay's worth of RAM.
    let mut seen: HashMap<u64, Vec<usize>> = HashMap::new();
    for (record, code) in payloads.iter().flat_map(|p| records(p, station)) {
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
            for (name, value) in state_map(record, keys) {
                let id = format!("{kind}:{}", snapshot_identity(&code, &name, false));
                devices
                    .entry(id.clone())
                    .or_insert_with(|| json!({"id":id,"kind":kind,"name":name,"station":code}));
                states.insert(id,json!({"code":value,"quality":if kind=="signal"&&value==0 {"unknown"}else{"known"},"conflict":false}));
            }
        }
        let occupy = state_map(record, &["switchOccupyMap", "switchOccupyValMap"]);
        for (name, value) in occupy {
            let id = format!("switch:{}", snapshot_identity(&code, &name, false));
            devices
                .entry(id.clone())
                .or_insert_with(|| json!({"id":id,"kind":"switch","name":name,"station":code}));
            let state = states
                .entry(id)
                .or_insert_with(|| json!({"code":null,"quality":"unknown","conflict":false}));
            state
                .as_object_mut()
                .unwrap()
                .insert("occupy".into(), value);
        }
        let frame = json!({"time":time,"logTime":time,"kind":"full","sourceFormat":"signal_api","station":code,"stationCode":code,"states":states});
        let mut hasher = DefaultHasher::new();
        frame.hash(&mut hasher);
        let indices = seen.entry(hasher.finish()).or_default();
        if !indices.iter().any(|index| frames[*index] == frame) {
            indices.push(frames.len());
            frames.push(frame);
        }
    }
    if frames.is_empty() {
        bail!("信号接口未返回当前站的有效快照")
    }
    frames.sort_by(|a, b| {
        (a["time"].as_str(), a["station"].as_str())
            .cmp(&(b["time"].as_str(), b["station"].as_str()))
    });
    // Each API record is a complete snapshot of one yard, not of the entire
    // seven-digit station. Replace only that yard while retaining other yards.
    let mut latest_by_yard: BTreeMap<String, Map<String, Value>> = BTreeMap::new();
    let mut composed = Vec::with_capacity(frames.len());
    let mut frames = frames.into_iter().peekable();
    while let Some(mut frame) = frames.next() {
        let yard = frame["station"].as_str().unwrap_or_default().to_owned();
        let states = match frame["states"].take() {
            Value::Object(states) => states,
            _ => Map::new(),
        };
        latest_by_yard.insert(yard, states);
        // All same-time yard updates contribute to one composed frame. Build it
        // only after the last yard instead of cloning then discarding each map.
        if frames
            .peek()
            .is_some_and(|next| next["time"] == frame["time"])
        {
            continue;
        }
        frame["states"] = Value::Object(
            latest_by_yard
                .values()
                .flat_map(|states| {
                    states
                        .iter()
                        .map(|(key, value)| (key.clone(), value.clone()))
                })
                .collect(),
        );
        frame["sourceStation"] = frame["station"].clone();
        frame["station"] = json!(station);
        frame["stationCode"] = json!(station);
        composed.push(frame);
    }
    let frames = composed;
    Ok(AnalysisResult {
        summary: json!({"frames":frames.len(),"devices":devices.len(),"anomalies":0,"routeAnalysisAvailable":false,"limitation":"Rust版尚未迁移完整拓扑进路推断","source":"signal_api"}),
        frames,
        devices: devices.into_values().collect(),
    })
}
/// Read the original application's snapshot CSV, composing the latest state of
/// every yard at each timestamp. Also accepts this Rust version's long CSV form.
pub fn load_frame_state_maps(path: &Path, station: &str) -> Result<Vec<Value>> {
    let mut reader = csv::Reader::from_path(path)
        .with_context(|| format!("无法读取设备快照：{}", path.display()))?;
    let headers = reader.headers()?.clone();
    let column = |name: &str| {
        headers
            .iter()
            .position(|header| header.trim_start_matches('\u{feff}') == name)
    };
    let time_column = column("time").context("设备快照缺少 time 列")?;
    let long_form = column("device").is_some() && column("state").is_some();
    let station_column = column("station_code");
    anyhow::ensure!(
        long_form || station_column.is_some(),
        "设备快照缺少 station_code 列"
    );
    let mut snapshots: BTreeMap<(String, String), (Map<String, Value>, String)> = BTreeMap::new();
    let mut no_white_band_stations = std::collections::BTreeSet::new();
    for row in reader.records() {
        let row = row?;
        let field = |name: &str| {
            column(name)
                .and_then(|index| row.get(index))
                .unwrap_or("")
                .trim()
        };
        let time = row.get(time_column).unwrap_or("").trim();
        let yard = station_column
            .and_then(|index| row.get(index))
            .unwrap_or(station)
            .trim();
        if time.is_empty() || yard.is_empty() || !yard.starts_with(station) {
            continue;
        }
        if field("station_name").contains("机务段") && field("source_kind") != "raw_interop" {
            no_white_band_stations.insert(yard.to_owned());
        }
        let source = if field("source_kind") == "raw_interop" {
            "record"
        } else {
            "signal_api"
        };
        if long_form {
            let code = field("state").parse::<i64>().ok();
            let occupy = field("occupy").parse::<i64>().ok();
            if code.is_none() && occupy.is_none() {
                continue;
            }
            let id = field("device");
            if id.is_empty() {
                continue;
            }
            let entry = snapshots
                .entry((time.to_owned(), yard.to_owned()))
                .or_insert_with(|| (Map::new(), source.to_owned()));
            let mut state = json!({"code":code,"quality":if code.is_some() {"known"} else {"unknown"},"conflict":false});
            if let Some(occupy) = occupy {
                state["occupy"] = json!(occupy);
            }
            entry.0.insert(id.to_owned(), state);
            continue;
        }
        let mut states = Map::new();
        for (kind, name) in [
            ("signal", "signal_value_map"),
            ("switch", "switch_value_map"),
            ("track", "rail_value_map"),
        ] {
            let values: Value = serde_json::from_str(field(name)).unwrap_or(Value::Null);
            for (name, value) in values.as_object().into_iter().flatten() {
                let Some(value) = value
                    .as_i64()
                    .or_else(|| value.as_str().and_then(|text| text.parse().ok()))
                else {
                    continue;
                };
                let identity = snapshot_identity(yard, name, source == "record");
                states.insert(
                    format!("{kind}:{identity}"),
                    json!({"code":value,"quality":"known","conflict":false}),
                );
            }
        }
        let occupy: Value = serde_json::from_str(field("switch_occupy_map")).unwrap_or(Value::Null);
        for (name, value) in occupy.as_object().into_iter().flatten() {
            let Some(value) = value
                .as_i64()
                .or_else(|| value.as_str().and_then(|text| text.parse().ok()))
            else {
                continue;
            };
            let identity = snapshot_identity(yard, name, source == "record");
            let state = states
                .entry(format!("switch:{identity}"))
                .or_insert_with(|| json!({"code":null,"quality":"unknown","conflict":false}));
            state
                .as_object_mut()
                .unwrap()
                .insert("occupy".into(), json!(value));
        }
        snapshots.insert(
            (time.to_owned(), yard.to_owned()),
            (states, source.to_owned()),
        );
    }
    let mut latest_by_yard = BTreeMap::new();
    let mut by_time = BTreeMap::new();
    let mut snapshots = snapshots.into_iter().peekable();
    while let Some(((time, yard), (states, source))) = snapshots.next() {
        latest_by_yard.insert(yard, states);
        if snapshots
            .peek()
            .is_some_and(|((next_time, _), _)| next_time == &time)
        {
            continue;
        }
        let states: Map<String, Value> = latest_by_yard
            .values()
            .flat_map(|states| {
                states
                    .iter()
                    .map(|(key, value)| (key.clone(), value.clone()))
            })
            .collect();
        by_time.insert(
            time.clone(),
            json!({"time":time,"logTime":time,"kind":"full",
            "sourceFormat":source,"station":station,"stationCode":station,"states":states,
            "noWhiteBandStations":no_white_band_stations}),
        );
    }
    Ok(by_time.into_values().collect())
}
fn snapshot_identity(yard: &str, name: &str, raw: bool) -> String {
    if name.starts_with(yard) || name.contains('|') || (raw && yard.ends_with("00")) {
        name.to_owned()
    } else {
        format!("{yard}|{name}")
    }
}

pub fn write_result(result: &AnalysisResult, output: &Path) -> Result<()> {
    fs::create_dir_all(output)?;
    write_json(&output.join("replay.json"), result, false)?;
    write_json(&output.join("summary.json"), &result.summary, true)?;
    let mut csv = csv::Writer::from_path(output.join("frame_state_maps.csv"))?;
    csv.write_record(["frame", "time", "device", "kind", "name", "state", "occupy"])?;
    let devices: Vec<_> = result
        .devices
        .iter()
        .map(|device| {
            (
                device["id"].as_str().unwrap_or_default(),
                device["kind"].as_str().unwrap_or_default(),
                device["name"].as_str().unwrap_or_default(),
            )
        })
        .collect();
    for (index, frame) in result.frames.iter().enumerate() {
        let index = index.to_string();
        let time = frame["time"].as_str().unwrap_or_default();
        for &(id, kind, name) in &devices {
            let state = &frame["states"][id];
            let code = state["code"].as_i64();
            let occupy = state["occupy"].as_i64();
            if code.is_some() || occupy.is_some() {
                let code = code.map(|value| value.to_string()).unwrap_or_default();
                let occupy = occupy.map(|value| value.to_string()).unwrap_or_default();
                csv.write_record([index.as_str(), time, id, kind, name, &code, &occupy])?;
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
    fn transport_error_reports_refusal_without_credentials() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        drop(listener);
        let error = Client::builder()
            .no_proxy()
            .build()
            .unwrap()
            .post(format!(
                "http://{address}/auth/login?username=private-user&password=private-hash"
            ))
            .send()
            .unwrap_err();
        let message = transport_failure("登录请求", error).to_string();
        assert!(message.contains("连接被拒绝"), "{message}");
        for secret in ["private-user", "private-hash", "/auth/login", "http://"] {
            assert!(!message.contains(secret));
        }
    }
    #[test]
    fn transport_error_distinguishes_response_timeout() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        let server = std::thread::spawn(move || {
            let (_stream, _) = listener.accept().unwrap();
            let _ = rx.recv_timeout(Duration::from_secs(2));
        });
        let error = Client::builder()
            .no_proxy()
            .timeout(Duration::from_millis(200))
            .build()
            .unwrap()
            .post(format!("http://{address}/auth/login?password=private-hash"))
            .send()
            .unwrap_err();
        let _ = tx.send(());
        server.join().unwrap();
        let message = transport_failure("登录请求", error).to_string();
        assert!(message.contains("请求超时"), "{message}");
        assert!(!message.contains("private-hash"));
    }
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
        assert_eq!(r.frames[0]["states"]["signal:1234567|S"]["code"], 1);
        assert_eq!(r.devices.len(), 2);
    }
    #[test]
    fn borrowed_records_preserve_inherited_and_explicit_empty_station_codes() {
        let payload = json!({"data":[{"staCode":"123456701","dataList":[
            {"time":100,"lightValueMap":{"A":1}},
            {"staCode":null,"time":101,"lightValueMap":{"B":2}},
            {"staCode":"","time":102,"lightValueMap":{"C":3}},
            {"staCode":"7654321","time":103,"lightValueMap":{"FOREIGN":4}},
            {"staCode":123456702,"time":104,"lightValueMap":{"D":5}}
        ]}]});
        let before = payload.clone();
        let result = normalize(std::slice::from_ref(&payload), "1234567").unwrap();
        assert_eq!(payload, before);
        assert_eq!(result.frames.len(), 4);
        assert_eq!(result.frames[0]["states"]["signal:123456701|A"]["code"], 1);
        assert_eq!(result.frames[1]["states"]["signal:1234567|B"]["code"], 2);
        assert_eq!(result.frames[2]["states"]["signal:1234567|C"]["code"], 3);
        assert!(result.frames[2]["states"].get("signal:1234567|B").is_none());
        assert_eq!(result.frames[3]["states"]["signal:123456702|D"]["code"], 5);
    }
    #[test]
    fn duplicates_across_payloads_keep_last_distinct_same_time_snapshot() {
        let first = json!({"data":[{"staCode":"123456701","time":100,"lightValueMap":{"S":1}},
            {"staCode":"123456702","time":100,"lightValueMap":{"X":2}}]});
        let second = json!({"data":[{"staCode":"123456701","time":100,"lightValueMap":{"S":1}},
            {"staCode":"123456701","time":100,"lightValueMap":{"S":3}}]});
        let result = normalize(&[first, second], "1234567").unwrap();
        assert_eq!(result.frames.len(), 1);
        assert_eq!(result.frames[0]["states"]["signal:123456701|S"]["code"], 3);
        assert_eq!(result.frames[0]["states"]["signal:123456702|X"]["code"], 2);
        assert_eq!(result.frames[0]["sourceStation"], "123456702");
    }
    #[test]
    fn grouped_yard_response_matches_station_prefix_and_preserves_yard() {
        let payload = json!({"code":200,"data":[{"staCode":"123456701","dataList":[{"time":101,"lightValueMap":{"S":1}}]}]});
        let result = normalize(&[payload], "1234567").unwrap();
        assert_eq!(result.frames[0]["station"], "1234567");
        assert_eq!(result.devices[0]["station"], "123456701");
    }
    #[test]
    fn yard_snapshots_replace_own_states_and_keep_other_yards() {
        let payload = json!({"data":[
            {"staCode":"123456702", "time":101, "lightValueMap":{"X":2}},
            {"staCode":"123456701", "time":100, "lightValueMap":{"S":1,"D":4}},
            {"staCode":"123456701", "time":102, "lightValueMap":{"S":2}}
        ]});
        let result = normalize(&[payload], "1234567").unwrap();
        assert_eq!(result.frames[0]["states"]["signal:123456701|S"]["code"], 1);
        assert_eq!(result.frames[1]["states"]["signal:123456701|S"]["code"], 1);
        assert_eq!(result.frames[1]["states"]["signal:123456702|X"]["code"], 2);
        assert_eq!(result.frames[2]["states"]["signal:123456702|X"]["code"], 2);
        assert_eq!(result.frames[2]["states"]["signal:123456701|S"]["code"], 2);
        assert!(result.frames[2]["states"]
            .get("signal:123456701|D")
            .is_none());
    }
    #[test]
    fn independent_switch_occupancy_and_empty_station_are_retained() {
        let payload = json!({"data":[
            {"staCode":null,"time":100,"switchOccupyMap":{"1":1}},
            {"staCode":"", "time":101,"switchValueMap":{"1":2},"switchOccupyMap":{"1":0}}
        ]});
        let result = normalize(&[payload], "1234567").unwrap();
        assert_eq!(result.frames.len(), 2);
        assert_eq!(result.frames[0]["station"], "1234567");
        assert_eq!(result.frames[0]["states"]["switch:1234567|1"]["occupy"], 1);
        assert!(result.frames[0]["states"]["switch:1234567|1"]["code"].is_null());
        assert_eq!(result.frames[1]["states"]["switch:1234567|1"]["code"], 2);
        assert_eq!(result.frames[1]["states"]["switch:1234567|1"]["occupy"], 0);
        assert_eq!(result.devices.len(), 1);
    }
    #[test]
    fn original_snapshot_csv_composes_yards_and_preserves_name_scope() {
        let path =
            std::env::temp_dir().join(format!("signal-original-csv-{}.csv", std::process::id()));
        let mut writer = csv::Writer::from_path(&path).unwrap();
        writer
            .write_record([
                "station_code",
                "time",
                "signal_value_map",
                "switch_value_map",
                "rail_value_map",
                "switch_occupy_map",
                "source_kind",
            ])
            .unwrap();
        writer
            .write_record([
                "123456701",
                "2026-11-03 10:00:00",
                r#"{"S":1}"#,
                "{}",
                "{}",
                r#"{"1":1}"#,
                "signal_api",
            ])
            .unwrap();
        writer
            .write_record([
                "123456702",
                "2026-11-03 10:00:00",
                r#"{"S":2}"#,
                "{}",
                "{}",
                "{}",
                "signal_api",
            ])
            .unwrap();
        writer
            .write_record([
                "123456701",
                "2026-11-03 10:01:00",
                "{}",
                "{}",
                "{}",
                "{}",
                "signal_api",
            ])
            .unwrap();
        writer.flush().unwrap();
        let frames = load_frame_state_maps(&path, "1234567").unwrap();
        std::fs::remove_file(path).unwrap();
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0]["states"]["signal:123456701|S"]["code"], 1);
        assert_eq!(frames[0]["states"]["signal:123456702|S"]["code"], 2);
        assert_eq!(frames[0]["states"]["switch:123456701|1"]["occupy"], 1);
        assert!(frames[1]["states"].get("signal:123456701|S").is_none());
        assert_eq!(frames[1]["states"]["signal:123456702|S"]["code"], 2);
    }
    #[test]
    fn rust_long_snapshot_csv_remains_loadable() {
        let path = std::env::temp_dir().join(format!("signal-long-csv-{}.csv", std::process::id()));
        std::fs::write(&path, "frame,time,device,kind,name,state\n0,2026-11-03 10:00:00,signal:S,signal,S,1\n0,2026-11-03 10:00:00,switch:1,switch,1,2\n").unwrap();
        let frames = load_frame_state_maps(&path, "1234567").unwrap();
        std::fs::remove_file(path).unwrap();
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0]["states"]["signal:S"]["code"], 1);
        assert_eq!(frames[0]["states"]["switch:1"]["code"], 2);
    }
    #[test]
    fn locomotive_depot_white_band_metadata_does_not_change_raw_state() {
        let path =
            std::env::temp_dir().join(format!("signal-no-white-csv-{}.csv", std::process::id()));
        let mut writer = csv::Writer::from_path(&path).unwrap();
        writer
            .write_record([
                "station_code",
                "station_name",
                "time",
                "rail_value_map",
                "source_kind",
            ])
            .unwrap();
        writer
            .write_record([
                "123456701",
                "测试机务段",
                "2026-11-03 10:00:00",
                r#"{"1DG":2}"#,
                "signal_api",
            ])
            .unwrap();
        writer
            .write_record([
                "123456702",
                "其他机务段",
                "2026-11-03 10:00:00",
                r#"{"2DG":2}"#,
                "raw_interop",
            ])
            .unwrap();
        writer.flush().unwrap();
        let frames = load_frame_state_maps(&path, "1234567").unwrap();
        std::fs::remove_file(path).unwrap();
        assert_eq!(frames[0]["noWhiteBandStations"], json!(["123456701"]));
        assert_eq!(frames[0]["states"]["track:123456701|1DG"]["code"], 2);
        assert_eq!(frames[0]["states"]["track:123456702|2DG"]["code"], 2);
    }
    #[test]
    fn long_csv_round_trip_retains_independent_switch_occupancy() {
        let root =
            std::env::temp_dir().join(format!("signal-occupy-round-trip-{}", std::process::id()));
        let payload = json!({"data":[{"time":100,"switchOccupyMap":{"1":1}}]});
        let result = normalize(&[payload], "1234567").unwrap();
        write_result(&result, &root).unwrap();
        let frames = load_frame_state_maps(&root.join("frame_state_maps.csv"), "1234567").unwrap();
        std::fs::remove_dir_all(root).unwrap();
        assert_eq!(frames.len(), 1);
        assert!(frames[0]["states"]["switch:1234567|1"]["code"].is_null());
        assert_eq!(frames[0]["states"]["switch:1234567|1"]["occupy"], 1);
    }
    #[test]
    fn repeated_names_across_yards_are_preserved_and_composed_at_same_time() {
        let payload = json!({"data":[
            {"staCode":"123456701","time":100,"signalValueMap":{"SL10":1},"switchValueMap":{"1":2},"switchOccupyMap":{"1":0}},
            {"staCode":"123456702","time":100,"signalValueMap":{"SL10":3},"switchValueMap":{"1":3},"switchOccupyMap":{"1":1}},
            {"staCode":"123456701","time":101,"signalValueMap":{"SL10":2}}
        ]});
        let result = normalize(&[payload], "1234567").unwrap();
        assert_eq!(result.frames.len(), 2);
        assert_eq!(result.devices.len(), 4);
        assert_eq!(
            result.frames[0]["states"]["signal:123456701|SL10"]["code"],
            1
        );
        assert_eq!(
            result.frames[0]["states"]["signal:123456702|SL10"]["code"],
            3
        );
        assert_eq!(
            result.frames[0]["states"]["switch:123456702|1"]["occupy"],
            1
        );
        assert_eq!(
            result.frames[1]["states"]["signal:123456701|SL10"]["code"],
            2
        );
        assert_eq!(
            result.frames[1]["states"]["signal:123456702|SL10"]["code"],
            3
        );
        assert!(result.frames[1]["states"]
            .get("switch:123456701|1")
            .is_none());
        assert_eq!(result.frames[1]["states"]["switch:123456702|1"]["code"], 3);
        let directory = std::env::temp_dir().join(format!(
            "signal-duplicate-yard-roundtrip-{}",
            std::process::id()
        ));
        write_result(&result, &directory).unwrap();
        let restored =
            load_frame_state_maps(&directory.join("frame_state_maps.csv"), "1234567").unwrap();
        std::fs::remove_dir_all(directory).unwrap();
        assert_eq!(restored.len(), 2);
        assert_eq!(restored[0]["states"]["signal:123456701|SL10"]["code"], 1);
        assert_eq!(restored[0]["states"]["signal:123456702|SL10"]["code"], 3);
        assert_eq!(restored[1]["states"]["switch:123456702|1"]["occupy"], 1);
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
        let mut stages = Vec::new();
        let result = fetch_with_progress(&endpoint, "1234567", 100, 200, |stage| {
            stages.push(stage);
        })
        .unwrap();
        assert!(stages.iter().any(|stage| stage.contains("接口登录完成")));
        assert!(stages
            .iter()
            .any(|stage| stage.contains("历史信号 1/1 下载完成")));
        assert!(stages.last().unwrap().contains("设备快照解析完成"));
        assert!(stages
            .iter()
            .all(|stage| !stage.contains("secret") && !stage.contains("mock-token")));
        assert_eq!(result.frames.len(), 1);
        assert_eq!(result.frames[0]["states"]["signal:1234567|S"]["code"], 1);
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
