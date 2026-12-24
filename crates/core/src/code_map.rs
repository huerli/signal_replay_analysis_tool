//! PostgreSQL / offline cache code-map sources. Secrets are never serialized.
use anyhow::{bail, Context, Result};
use postgres::{Client, Config, NoTls};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
    time::Duration,
};

pub type CodeMap = BTreeMap<i32, Vec<String>>;
pub type CodeMaps = BTreeMap<String, CodeMap>;
#[derive(Clone)]
pub struct PgOptions {
    pub host: String,
    pub port: u16,
    pub database: String,
    pub user: String,
    pub password: String,
    pub schema: String,
    pub signal_table: String,
    pub tdcs_table: String,
    pub timeout_seconds: u64,
}
impl Default for PgOptions {
    fn default() -> Self {
        Self {
            host: "10.0.1.187".into(),
            port: 5432,
            database: "teee_signal_dc".into(),
            user: "postgres".into(),
            password: String::new(),
            schema: "public".into(),
            signal_table: "t_signal_code_map".into(),
            tdcs_table: "t_tdcs_signal_code_map".into(),
            timeout_seconds: 10,
        }
    }
}
impl std::fmt::Debug for PgOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PgOptions")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("database", &self.database)
            .field("user", &self.user)
            .field("password", &"<redacted>")
            .finish_non_exhaustive()
    }
}
fn decoded(raw: &Value) -> Result<Value> {
    if let Some(raw) = raw.as_str() {
        Ok(serde_json::from_str(raw)?)
    } else {
        Ok(raw.clone())
    }
}
fn string(raw: &Value) -> String {
    raw.as_str().map(str::to_owned).unwrap_or_else(|| {
        if raw.is_null() {
            String::new()
        } else {
            raw.to_string()
        }
    })
}
pub fn normalize(raw: &Value) -> Result<CodeMap> {
    let raw = decoded(raw)?;
    let object = raw.as_object().context("code_map_data必须是JSON对象")?;
    let mut map = CodeMap::new();
    for (key, value) in object {
        let Ok(kind) = key.parse::<i32>() else {
            continue;
        };
        let Some(values) = value.as_array() else {
            continue;
        };
        let names = values
            .iter()
            .map(|v| {
                if let Some(v) = v.as_object() {
                    v.get("name")
                        .filter(|v| !v.is_null() && v.as_str() != Some(""))
                        .or_else(|| {
                            v.get("code")
                                .filter(|v| !v.is_null() && v.as_str() != Some(""))
                        })
                        .or_else(|| v.get("signalName"))
                        .map(string)
                        .unwrap_or_default()
                        .trim()
                        .into()
                } else {
                    string(v).trim().into()
                }
            })
            .collect();
        map.insert(kind, names);
    }
    Ok(map)
}
pub fn merge(target: &mut CodeMaps, station: &str, entry: &CodeMap) {
    for kind in [2, 3, 12, 13] {
        if let Some(values) = entry.get(&kind) {
            for value in values {
                if !value.is_empty() {
                    let output = target
                        .entry(station.into())
                        .or_default()
                        .entry(kind)
                        .or_default();
                    if !output.contains(value) {
                        output.push(value.clone());
                    }
                }
            }
        }
    }
}
pub fn parse_tdcs(raw: &Value) -> Result<CodeMap> {
    let raw = decoded(raw)?;
    let mut result = CodeMap::new();
    let mut push_name = |kind: i32, name: &str| {
        let name = name.trim();
        if !name.is_empty() {
            let names = result.entry(kind).or_default();
            if !names.iter().any(|n| n == name) {
                names.push(name.into());
            }
        }
    };
    for (key, kind) in [("lightList", 3), ("switchList", 2), ("railwayList", 12)] {
        if let Some(values) = raw[key].as_array() {
            for value in values {
                if let Some(value) = value.as_str() {
                    push_name(kind, value.split(',').next().unwrap_or_default());
                }
            }
        }
    }
    if let Some(values) = raw["addSwitch"].as_array() {
        for value in values {
            if let Some(value) = value.as_str() {
                push_name(2, value.split(';').next().unwrap_or_default());
            }
        }
    }
    if let Some(values) = raw["srcSpecialDict"]["fjSwitchNameList"].as_array() {
        for value in values {
            if let Some(value) = value.as_str() {
                push_name(2, value);
            }
        }
    }
    Ok(result)
}
/// Load both bare type maps and station->map / station->code_map_data caches.
/// A seven-digit station request includes all corresponding yard codes.
pub fn load_cache(path: &Path, stations: &[String]) -> Result<CodeMaps> {
    let text = fs::read_to_string(path)?;
    let raw: Value = serde_json::from_str(text.trim_start_matches('\u{feff}'))?;
    let object = raw.as_object().context("码位缓存必须是JSON对象")?;
    if stations.len() == 1
        && ["2", "3", "12", "13"]
            .iter()
            .any(|k| object.contains_key(*k))
    {
        return Ok([(stations[0].clone(), normalize(&raw)?)]
            .into_iter()
            .collect());
    }
    let mut result = CodeMaps::new();
    for (station, value) in object {
        if stations.is_empty()
            || stations
                .iter()
                .any(|s| s == station || (s.len() == 7 && station.starts_with(s)))
        {
            result.insert(
                station.clone(),
                normalize(value.get("code_map_data").unwrap_or(value))?,
            );
        }
    }
    Ok(result)
}
pub fn save_cache(path: &Path, maps: &CodeMaps) -> Result<()> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, serde_json::to_vec_pretty(maps)?)?;
    Ok(())
}
fn safe_identifier(name: &str) -> bool {
    let mut chars = name.chars();
    matches!(chars.next(),Some(c) if c.is_ascii_alphabetic()||c=='_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}
#[derive(Clone, Debug)]
pub struct MapRow {
    pub station: String,
    pub data: Value,
    pub need_merge: bool,
    pub merge_station: Option<String>,
    pub top_station: Option<String>,
}
/// Pure normalization of database rows, preserving row/list order.
pub fn from_rows(signal_rows: &[MapRow], tdcs_rows: &[MapRow]) -> Result<CodeMaps> {
    let mut result = CodeMaps::new();
    for row in signal_rows {
        let raw = decoded(&row.data)?;
        if let Some(children) = raw["child"].as_array() {
            for child in children {
                let station = string(&child["staCode"]);
                let station = if station.len() >= 11 {
                    station.chars().take(9).collect::<String>()
                } else {
                    station
                };
                if !station.is_empty() {
                    merge(
                        &mut result,
                        &station,
                        &normalize(
                            child
                                .get("codeTable")
                                .unwrap_or(&Value::Object(Default::default())),
                        )?,
                    )
                }
            }
        } else {
            merge(&mut result, &row.station, &normalize(&raw)?)
        }
    }
    for row in tdcs_rows {
        let raw = decoded(&row.data)?;
        let station = if row.need_merge {
            row.merge_station
                .as_ref()
                .filter(|s| !s.is_empty())
                .or(row.top_station.as_ref().filter(|s| !s.is_empty()))
                .cloned()
                .unwrap_or_else(|| row.station.clone())
        } else {
            let topology = string(&raw["srcSpecialDict"]["tcStaCode"]);
            if topology.len() >= 9 && topology.bytes().all(|b| b.is_ascii_digit()) {
                topology.chars().take(9).collect()
            } else {
                let prefix = row.station.chars().take(9).collect::<String>();
                if prefix.len() == 9 && prefix.bytes().all(|b| b.is_ascii_digit()) {
                    prefix
                } else {
                    row.station.clone()
                }
            }
        };
        merge(&mut result, &station, &parse_tdcs(&raw)?);
    }
    Ok(result)
}
fn connect(options: &PgOptions) -> Result<Client> {
    let password = if options.password.is_empty() {
        std::env::var("SIGNAL_PG_PASSWORD").unwrap_or_default()
    } else {
        options.password.clone()
    };
    if password.is_empty() {
        bail!("缺少数据库密码，请填写或设置SIGNAL_PG_PASSWORD")
    }
    if options.timeout_seconds == 0 {
        bail!("数据库超时必须大于0")
    }
    let mut config = Config::new();
    config
        .host(&options.host)
        .port(options.port)
        .dbname(&options.database)
        .user(&options.user)
        .password(password)
        .connect_timeout(Duration::from_secs(options.timeout_seconds))
        .options(&format!(
            "-c statement_timeout={}",
            options.timeout_seconds.saturating_mul(1000)
        ));
    config
        .connect(NoTls)
        .map_err(|_| anyhow::anyhow!("PostgreSQL连接失败，请检查地址、账户与密码"))
}

/// Preserve the bit references and logic expressions needed by raw Record snapshots.
pub fn load_record_pg(options: &PgOptions, station: &str, sources: &[String], previous: Option<&Value>) -> Result<Value> {
    if !safe_identifier(&options.schema) || !safe_identifier(&options.tdcs_table) {
        bail!("PostgreSQL schema/table名称不合法");
    }
    let sql = format!(
        "SELECT station_code::text, code_map_data::text, trim(source_sta_code::text), \
                coalesce(to_jsonb(t)->>'source_copy_sta_code', '') \
         FROM \"{}\".\"{}\" t WHERE station_code::text LIKE $1 AND code_map_data IS NOT NULL \
         ORDER BY station_code",
        options.schema, options.tdcs_table
    );
    let mut client = connect(options)?;
    let mut tx = client.build_transaction().read_only(true).start()?;
    let rows = tx.query(&sql, &[&format!("{station}%")])?;
    tx.commit()?;
    let direct: Vec<_> = rows.iter().filter(|row| {
        let source: Option<&str> = row.get(2);
        source.is_some_and(|code| sources.iter().any(|s| s == code))
    }).collect();
    let row = match direct.as_slice() {
        [row] => *row,
        [] => bail!("站码 {station} 的原始码位与日志中的 {} 个报文源站均不匹配", sources.len()),
        _ => {
            // Reuse the last successful yard/source choice only if it still identifies
            // exactly one current database row. Always read fresh rules from that row.
            let mut matches = direct.iter().copied().filter(|row| {
                let yard: &str = row.get(0);
                let source: &str = row.get(2);
                previous.is_some_and(|cfg| cfg["stationCode"] == yard && cfg["sourceStaCode"] == source)
            });
            match (matches.next(), matches.next()) {
                (Some(row), None) => row,
                _ => {
                    let choices = direct.iter().map(|row| format!("{}/{}", row.get::<_, &str>(0), row.get::<_, &str>(2))).collect::<Vec<_>>();
                    bail!("站码 {station} 有多个匹配码位：{}。请选择目标场的离线 Record 码位文件，或选择仅含目标源站的日志", choices.join("、"));
                }
            }
        }
    };
    fn yard_config(row: &postgres::Row) -> Result<Value> {
        let raw: &str = row.try_get(1)?;
        Ok(serde_json::json!({
            "stationCode": row.try_get::<_, &str>(0)?,
            "sourceStaCode": row.try_get::<_, &str>(2)?,
            "codeMapData": serde_json::from_str::<Value>(raw)?,
        }))
    }
    let mut config = yard_config(row)?;
    // The forwarder sends the same bitmap through each configured copy's own rules.
    let mut copied = Vec::new();
    let mut pending = vec![row];
    let mut visited = BTreeSet::from([row.get::<_, &str>(2)]);
    while let Some(parent) = pending.pop() {
        for code in parent.get::<_, &str>(3).split(',').map(str::trim).filter(|s| !s.is_empty()) {
            if !visited.insert(code) {
                continue;
            }
            let mut targets = rows.iter().filter(|r| r.get::<_, Option<&str>>(2) == Some(code));
            if let Some(target) = targets.next() {
                if targets.next().is_some() {
                    bail!("复制源站 {code} 对应多份场码配置，无法唯一确定");
                }
                copied.push(yard_config(target)?);
                pending.push(target);
            }
        }
    }
    if !copied.is_empty() {
        config["copiedYards"] = Value::Array(copied);
    }
    validate_record_map(&config, station, sources)?;
    Ok(config)
}

pub fn validate_record_map(config: &Value, station: &str, sources: &[String]) -> Result<String> {
    let table = decoded(&config["codeMapData"])?;
    if !["lightList", "switchList", "railwayList"].iter().any(|key|
        table[*key].as_array().is_some_and(|entries| !entries.is_empty())
    ) {
        bail!("Record 回放需要带报文位号的原始码位配置。请选择数据库读取，或选择此前保存的 record_code_map.json");
    }
    if !string(&config["stationCode"]).starts_with(station) {
        bail!("Record 码位与所选站码 {station} 不符");
    }
    let source = config["sourceStaCode"].as_str().context("Record 码位缺少报文源站")?;
    if !sources.iter().any(|s| s == source) {
        bail!("日志中没有站码 {station} 对应的 Record 源站 {source}");
    }
    Ok(source.to_owned())
}
/// Read-only queries; passwords prefer explicit in-memory input, then environment.
/// This matches the legacy client's unencrypted PostgreSQL connection behavior.
pub fn load_pg(options: &PgOptions, stations: &[String]) -> Result<CodeMaps> {
    if ![&options.schema, &options.signal_table, &options.tdcs_table]
        .iter()
        .all(|s| safe_identifier(s))
    {
        bail!("PostgreSQL schema/table名称不合法")
    }
    if stations.is_empty()
        || stations
            .iter()
            .any(|s| s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()))
    {
        bail!("数据库查询需要数字站码")
    }
    let mut client = connect(options)?;
    let prefixes = stations
        .iter()
        .filter(|s| s.len() >= 7)
        .map(|s| s[..7].to_owned())
        .collect::<BTreeSet<_>>();
    let (condition, patterns) = if prefixes.len() == 1 {
        (
            "station_code::text LIKE ANY($1)",
            vec![format!("{}%", prefixes.first().unwrap())],
        )
    } else {
        ("station_code::text = ANY($1)", stations.to_vec())
    };
    let signal=format!("SELECT station_code::text, code_map_data::text FROM \"{}\".\"{}\" WHERE input_type=1 AND code_map_data IS NOT NULL AND {condition} ORDER BY station_code",options.schema,options.signal_table);
    let tdcs=format!("SELECT station_code::text, code_map_data::text, need_merge::text, merge_sta_code::text, top_sta_code::text FROM \"{}\".\"{}\" WHERE code_map_data IS NOT NULL AND {condition} ORDER BY station_code",options.schema,options.tdcs_table);
    let mut tx = client.build_transaction().read_only(true).start()?;
    let mut signal_rows = vec![];
    let mut tdcs_rows = vec![];
    for row in tx.query(&signal, &[&patterns])? {
        signal_rows.push(MapRow {
            station: row.try_get(0)?,
            data: serde_json::from_str(&row.try_get::<_, String>(1)?)?,
            need_merge: false,
            merge_station: None,
            top_station: None,
        });
    }
    for row in tx.query(&tdcs, &[&patterns])? {
        tdcs_rows.push(MapRow {
            station: row.try_get(0)?,
            data: serde_json::from_str(&row.try_get::<_, String>(1)?)?,
            need_merge: row.try_get::<_, Option<String>>(2)?.as_deref() == Some("1"),
            merge_station: row.try_get(3)?,
            top_station: row.try_get(4)?,
        });
    }
    tx.commit()?;
    let result = from_rows(&signal_rows, &tdcs_rows)?;
    if result.is_empty() {
        bail!("数据库未返回匹配站码的码位配置")
    }
    Ok(result)
}
