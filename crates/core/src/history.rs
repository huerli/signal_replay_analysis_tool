//! History signal protocol, migrated from the Python client's signed API.
//! Credentials are used only in memory and never included in exports or errors.
use crate::{
    frames::{DeviceState, Frames},
    ordered_rows::OrderedRows,
    write_json, AnalysisResult,
};
use anyhow::{bail, Context, Result};
use chrono::{DateTime, FixedOffset, NaiveDateTime, TimeZone};
use reqwest::blocking::Client;
use serde_json::{json, value::RawValue, Map, Value};
use std::{
    collections::BTreeMap,
    fs,
    io::{BufWriter, Write},
    path::Path,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const HISTORY_PATH: &str = "/jdf/signal/getHistorySignalData";
const BROWSER_USER_AGENT: &str = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0.0.0 Safari/537.36";
#[derive(Clone, serde::Deserialize, serde::Serialize)]
pub struct Endpoint {
    pub key: String,
    pub name: String,
    pub url: String,
    pub map_subdir: Option<String>,
    pub username: String,
    pub password: String,
}
impl Endpoint {
    pub fn map_folder(&self) -> &str {
        self.map_subdir
            .as_deref()
            .unwrap_or(match self.key.as_str() {
                "cd_gw" | "cd_gdc" => "cd",
                "gt_gw" | "gt_gdc" | "hsp" => "gz",
                "nn_gw" | "nn_gdc" => "nn",
                "zz_ty" => "ty",
                "zz_test" => "test",
                _ => "",
            })
    }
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
            map_subdir: s.get("map_subdir").cloned(),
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
fn response_text(stage: &str, response: reqwest::blocking::Response) -> Result<String> {
    let status = response.status();
    let body = response
        .text()
        .map_err(|error| transport_failure("响应读取", error))?;
    if !status.is_success() {
        let preview: String = body.trim().chars().take(180).collect();
        if preview.is_empty() {
            bail!("信号接口{stage} HTTP {}", status.as_u16())
        }
        bail!("信号接口{stage} HTTP {}（{preview}）", status.as_u16())
    }
    Ok(body)
}

fn response_json(stage: &str, response: reqwest::blocking::Response) -> Result<Value> {
    let body = response_text(stage, response)?;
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
    progress: impl FnMut(String),
) -> Result<AnalysisResult> {
    download(endpoint, station, start, end, progress, |_| Ok(()))
}

/// Fetch historical signal snapshots and also return the merged raw JSON payload
/// (`{"data": [...]}`) so callers can directly export it to `query_result` format.
pub fn fetch_with_raw(
    endpoint: &Endpoint,
    station: &str,
    start: i64,
    end: i64,
    progress: impl FnMut(String),
) -> Result<(AnalysisResult, Value)> {
    let mut merged = Vec::new();
    let result = download(endpoint, station, start, end, progress, |item| {
        merged.push(serde_json::from_str(item.get())?);
        Ok(())
    })?;
    let mut raw = Map::new();
    raw.insert("data".into(), Value::Array(merged));
    Ok((result, Value::Object(raw)))
}

/// Desktop export: retain only the current response chunk, and publish the raw
/// file atomically after the last chunk and normalization have succeeded.
pub fn fetch_to_file(
    endpoint: &Endpoint,
    station: &str,
    start: i64,
    end: i64,
    progress: impl FnMut(String),
    path: &Path,
) -> Result<AnalysisResult> {
    let mut file = tempfile::NamedTempFile::new_in(path.parent().unwrap_or(Path::new(".")))?;
    let mut writer = BufWriter::new(file.as_file_mut());
    writer.write_all(br#"{"data":["#)?;
    let mut first = true;
    let result = download(endpoint, station, start, end, progress, |item| {
        if !first {
            writer.write_all(b",")?;
        }
        first = false;
        serde_json::to_writer(&mut writer, &item)?;
        Ok(())
    })?;
    writer.write_all(b"]}")?;
    writer.flush()?;
    drop(writer);
    file.persist(path)?;
    Ok(result)
}

fn download(
    endpoint: &Endpoint,
    station: &str,
    start: i64,
    end: i64,
    mut progress: impl FnMut(String),
    mut save_raw: impl FnMut(&RawValue) -> Result<()>,
) -> Result<AnalysisResult> {
    if station.len() != 7 || !station.bytes().all(|b| b.is_ascii_digit()) {
        bail!("信号接口需要7位数字站码")
    }
    let chunks = time_chunks(start, end, 7200)?;
    let client = Client::builder()
        .danger_accept_invalid_certs(true)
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
    if !endpoint.username.is_empty() && endpoint.password.is_empty() {
        bail!("已填写接口用户但缺少接口密码，请在界面或 config.ini 中补全密码");
    }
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
            "登录",
            client
                .post(login)
                .header("User-Agent", BROWSER_USER_AGENT)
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
    let mut rows = OrderedRows::new()?;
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
            .header("User-Agent", BROWSER_USER_AGENT)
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
        let body = response_text(
            "拉取数据",
            request
                .send()
                .map_err(|error| transport_failure("分片请求", error))?,
        )?;
        let items =
            chunk_items(body.trim_start_matches('\u{feff}')).context("无法解析历史信号分片")?;
        progress(format!(
            "历史信号 {}/{} 下载完成，耗时 {:.1} 秒",
            index + 1,
            total,
            started.elapsed().as_secs_f64()
        ));
        for raw in items {
            stage_raw(&mut rows, raw, station)?;
            save_raw(raw)?;
        }
    }
    progress("正在解析设备快照…".into());
    let started = Instant::now();
    let result = compose(rows, station)?;
    progress(format!(
        "设备快照解析完成：{} 帧，耗时 {:.1} 秒",
        result.frames.len(),
        started.elapsed().as_secs_f64()
    ));
    Ok(result)
}

const DATA_KEYS: [&str; 3] = ["records", "dataList", "list"];

// Borrow array elements from the response body. Parsing a whole chunk as
// Value would allocate a tree node and key string for every reported signal.
fn chunk_items(body: &str) -> Result<Vec<&RawValue>> {
    #[derive(serde::Deserialize)]
    struct Envelope<'a> {
        #[serde(default)]
        code: Value,
        #[serde(default)]
        success: Value,
        #[serde(borrow)]
        data: Option<&'a RawValue>,
    }
    let envelope: Envelope = serde_json::from_str(body).context("信号接口响应不是有效JSON")?;
    if !succeeded(&json!({"code":envelope.code,"success":envelope.success})) {
        bail!("信号接口分片返回失败")
    }
    let Some(data) = envelope.data else {
        return Ok(vec![]);
    };
    let array = if data.get().starts_with('{') {
        let lists: BTreeMap<String, &RawValue> = serde_json::from_str(data.get())?;
        DATA_KEYS
            .iter()
            .filter_map(|key| lists.get(*key).copied())
            .find(|v| v.get().starts_with('['))
    } else {
        data.get().starts_with('[').then_some(data)
    };
    match array {
        Some(array) => Ok(serde_json::from_str(array.get())?),
        None => Ok(vec![]),
    }
}

type HistoryRows = OrderedRows<(String, String)>;

// Some servers put the entire time range into one yard's dataList. Parse
// one child at a time even for that shape, and keep its original raw bytes.
fn stage_raw(rows: &mut HistoryRows, raw: &RawValue, station: &str) -> Result<()> {
    if !raw.get().starts_with('{') {
        return Ok(());
    }
    #[derive(serde::Deserialize)]
    struct Group<'a> {
        #[serde(rename = "staCode", default)]
        station: Value,
        #[serde(rename = "dataList", borrow)]
        children: Option<&'a RawValue>,
    }
    let group: Group = serde_json::from_str(raw.get())?;
    if let Some(children) = group.children.filter(|v| v.get().starts_with('[')) {
        let children: Vec<&RawValue> = serde_json::from_str(children.get())?;
        for child in children {
            let record = serde_json::from_str(child.get())?;
            stage_record(rows, &record, &group.station, station)?;
        }
    } else {
        let record = serde_json::from_str(raw.get())?;
        stage_record(rows, &record, &Value::Null, station)?;
    }
    Ok(())
}

fn stage_record(
    rows: &mut HistoryRows,
    record: &Value,
    parent: &Value,
    station: &str,
) -> Result<()> {
    if !record.is_object() {
        return Ok(());
    }
    // A missing child station inherits the enclosing yard; explicit null
    // or empty station codes refer to the requested station.
    let code = match record.get("staCode").unwrap_or(parent) {
        Value::String(code) if !code.trim().is_empty() => code.trim().to_owned(),
        Value::Number(code) => code.to_string(),
        _ => station.to_owned(),
    };
    if code == station
        || (station.len() == 7
            && code.len() == 9
            && code.starts_with(station)
            && code.bytes().all(|b| b.is_ascii_digit()))
    {
        if let Some(time) = record_time(record) {
            rows.push((time, code), record)?;
        }
    }
    Ok(())
}

fn record_time(record: &Value) -> Option<String> {
    let mut ts = ["time", "timeStamp", "timestamp", "ver_no", "ts", "timeSec"]
        .iter()
        .find_map(|k| {
            record[*k]
                .as_f64()
                .or_else(|| record[*k].as_str().and_then(|s| s.parse().ok()))
        })?;
    if ts > 10_000_000_000.0 {
        ts /= 1000.0
    }
    if !ts.is_finite() {
        return None;
    }
    let dt = DateTime::from_timestamp_millis((ts * 1000.0) as i64)?;
    Some(
        dt.with_timezone(&FixedOffset::east_opt(28800).unwrap())
            .format("%Y-%m-%d %H:%M:%S%.3f")
            .to_string(),
    )
}

fn state_map(record: &Value, keys: &[&str]) -> Vec<(String, i64)> {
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
                        .map(|n| (k.clone(), n))
                })
                .collect();
        }
    }
    Vec::new()
}

/// Normalize heterogeneous API payloads, retaining same-time distinct snapshots.
pub fn normalize(payloads: &[Value], station: &str) -> Result<AnalysisResult> {
    let mut rows = OrderedRows::new()?;
    for payload in payloads {
        let data = &payload["data"];
        if let Some(items) = data
            .as_array()
            .or_else(|| DATA_KEYS.iter().find_map(|key| data[*key].as_array()))
        {
            for item in items {
                if let Some(children) = item["dataList"].as_array() {
                    for child in children {
                        stage_record(&mut rows, child, &item["staCode"], station)?;
                    }
                } else {
                    stage_record(&mut rows, item, &Value::Null, station)?;
                }
            }
        }
    }
    compose(rows, station)
}

fn compose(rows: HistoryRows, station: &str) -> Result<AnalysisResult> {
    let mut frames = Frames::default();
    let mut devices = BTreeMap::new();
    let mut latest_by_yard = BTreeMap::new();
    let mut same_time = Vec::new();
    let mut rows = rows.sorted::<Value>()?.peekable();
    while let Some(row) = rows.next() {
        let ((time, code), record) = row?;
        let mut states = BTreeMap::new();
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
                let id = format!("{kind}:{}", snapshot_identity(&code, &name));
                devices
                    .entry(id.clone())
                    .or_insert_with(|| json!({"id":id,"kind":kind,"name":name,"station":code}));
                states.insert(id, DeviceState::server(kind, value));
            }
        }
        for (name, value) in state_map(&record, &["switchOccupyMap", "switchOccupyValMap"]) {
            let id = format!("switch:{}", snapshot_identity(&code, &name));
            devices
                .entry(id.clone())
                .or_insert_with(|| json!({"id":id,"kind":"switch","name":name,"station":code}));
            states
                .entry(id)
                .or_insert_with(|| DeviceState::new(None, false))
                .occupy = Some(value);
        }

        // Overlapping chunks may repeat an earlier update after a distinct one.
        // Deduplicate within this (time, yard) only, preserving the last distinct update.
        if !same_time.contains(&states) {
            same_time.push(states);
        }
        let next_yard = rows
            .peek()
            .and_then(|row| row.as_ref().ok())
            .filter(|((next, _), _)| next == &time)
            .map(|((_, yard), _)| yard);
        if next_yard == Some(&code) {
            continue;
        }
        latest_by_yard.insert(code.clone(), same_time.pop().expect("current yard update"));
        same_time.clear();
        if next_yard.is_some() {
            continue;
        }
        // Replace just the updated yards. Feed borrowed samples to the series
        // without ever cloning a composed all-yard map.
        let meta = json!({"time":time,"logTime":time,"kind":"full","sourceFormat":"signal_api",
            "sourceStation":code,"station":station,"stationCode":station});
        frames.push(
            meta,
            latest_by_yard
                .values()
                .flat_map(|yard| yard.iter().map(|(id, &state)| (id.as_str(), state))),
        );
    }
    if frames.is_empty() {
        bail!("信号接口未返回当前站的有效快照")
    }
    Ok(AnalysisResult {
        summary: json!({"frames":frames.len(),"devices":devices.len(),"anomalies":0,"routeAnalysisAvailable":false,"limitation":"Rust版尚未迁移完整拓扑进路推断","source":"signal_api"}),
        frames,
        devices: devices.into_values().collect(),
    })
}
/// Read the original application's snapshot CSV, composing the latest state of
/// every yard at each timestamp. Also accepts this Rust version's long CSV form.
pub fn load_frame_state_maps(path: &Path, station: &str) -> Result<Frames> {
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
    // Index consecutive blocks, not cells. A long CSV can have millions of
    // records, but normally only one block per time and yard.
    let mut blocks: Vec<((String, String), csv::Position, usize)> = Vec::new();
    let mut row = csv::StringRecord::new();
    let mut no_white_band_stations = std::collections::BTreeSet::new();
    while reader.read_record(&mut row)? {
        let field = |name: &str| column(name).and_then(|i| row.get(i)).unwrap_or("").trim();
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
        if long_form
            && (field("device").is_empty()
                || (field("state").parse::<i64>().is_err()
                    && field("occupy").parse::<i64>().is_err()))
        {
            continue;
        }
        let pos = row.position().context("设备快照缺少记录位置")?;
        if let Some(((last_time, last_yard), start, count)) = blocks.last_mut() {
            if last_time == time
                && last_yard == yard
                && start.record() + *count as u64 == pos.record()
            {
                *count += 1;
                continue;
            }
        }
        blocks.push(((time.to_owned(), yard.to_owned()), pos.clone(), 1));
    }
    blocks.sort_by(|a, b| a.0.cmp(&b.0));
    let mut blocks = blocks.into_iter().peekable();
    let mut latest_by_yard = BTreeMap::new();
    let mut frames = Frames::default();
    let mut states = BTreeMap::new();
    let mut source = "signal_api";
    while let Some(((time, yard), position, count)) = blocks.next() {
        if reader.position().byte() != position.byte() {
            reader.seek(position)?;
        }
        for _ in 0..count {
            anyhow::ensure!(reader.read_record(&mut row)?, "设备快照读取不完整");
            let field = |name: &str| column(name).and_then(|i| row.get(i)).unwrap_or("").trim();
            if !long_form || states.is_empty() {
                source = if field("source_kind") == "raw_interop" {
                    "record"
                } else {
                    "signal_api"
                };
            }
            if long_form {
                let code = field("state").parse::<i64>().ok();
                let occupy = field("occupy").parse::<i64>().ok();
                let id = field("device");
                if !id.is_empty() && (code.is_some() || occupy.is_some()) {
                    let mut state = DeviceState::new(code, false);
                    state.occupy = occupy;
                    let id = if id.contains(':') {
                        id.to_owned()
                    } else {
                        format!("{}:{id}", field("kind"))
                    };
                    states.insert(id, state);
                }
                continue;
            }
            states.clear();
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
                    let identity = snapshot_identity(&yard, name);
                    states.insert(
                        format!("{kind}:{identity}"),
                        DeviceState::new(Some(value), false),
                    );
                }
            }
            let occupy: Value =
                serde_json::from_str(field("switch_occupy_map")).unwrap_or(Value::Null);
            for (name, value) in occupy.as_object().into_iter().flatten() {
                let Some(value) = value
                    .as_i64()
                    .or_else(|| value.as_str().and_then(|text| text.parse().ok()))
                else {
                    continue;
                };
                let identity = snapshot_identity(&yard, name);
                states
                    .entry(format!("switch:{identity}"))
                    .or_insert_with(|| DeviceState::new(None, false))
                    .occupy = Some(value);
            }
        }
        if blocks
            .peek()
            .is_some_and(|((t, y), _, _)| *t == time && *y == yard)
        {
            continue;
        }
        if long_form && states.is_empty() {
            continue;
        }
        latest_by_yard.insert(yard, std::mem::take(&mut states));
        if blocks.peek().is_some_and(|((t, _), _, _)| *t == time) {
            continue;
        }
        let meta = json!({"time":time,"logTime":time,"kind":"full","sourceFormat":source,
            "station":station,"stationCode":station,"noWhiteBandStations":no_white_band_stations});
        frames.push(
            meta,
            latest_by_yard
                .values()
                .flat_map(|yard| yard.iter().map(|(id, &state)| (id.as_str(), state))),
        );
    }
    Ok(frames)
}
fn snapshot_identity(yard: &str, name: &str) -> String {
    if name.starts_with(yard) || name.contains('|') {
        name.to_owned()
    } else {
        format!("{yard}|{name}")
    }
}

pub fn write_result(result: &AnalysisResult, output: &Path) -> Result<()> {
    fs::create_dir_all(output)?;
    write_json(&output.join("replay.json"), result, false)?;
    write_json(&output.join("summary.json"), &result.summary, true)?;
    crate::frames::write_csv(result, output, crate::frames::CsvFormat::History)
}
