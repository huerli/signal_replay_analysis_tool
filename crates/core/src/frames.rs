//! A device is stored once per uninterrupted run of equal values. A gap means
//! "absent", which differs from a present device with an unknown code.
use serde::ser::{Serialize, SerializeMap, SerializeSeq, Serializer};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone)]
struct Run<T> {
    start: usize,
    end: usize,
    value: T,
}

#[derive(Debug, Clone)]
pub struct Series<T> {
    runs: Vec<Run<T>>,
}

impl<T> Default for Series<T> {
    fn default() -> Self {
        Self { runs: Vec::new() }
    }
}

impl<T: Copy + Eq> Series<T> {
    /// Entries must arrive in frame order. Aliases and same-time packets can
    /// overwrite the current sample, but must never rewrite earlier frames.
    pub fn record(&mut self, index: usize, value: T) {
        self.record_range(index, index + 1, value);
    }

    /// Append a nonempty half-open run. Only its first sample may overlap
    /// the last sample of the preceding run (two packets at the same time).
    pub fn record_range(&mut self, start: usize, end: usize, value: T) {
        debug_assert!(start < end);
        if let Some(last) = self.runs.last_mut() {
            debug_assert!(last.end <= start + 1);
            if last.end >= start && last.value == value {
                last.end = end;
                return;
            }
            if last.end > start {
                last.end = start;
                if last.start == start {
                    self.runs.pop();
                }
            }
        }
        if let Some(last) = self.runs.last_mut() {
            if last.end == start && last.value == value {
                last.end = end;
                return;
            }
        }
        self.runs.push(Run { start, end, value });
    }

    pub fn at(&self, index: usize) -> Option<T> {
        let i = self.runs.partition_point(|r| r.end <= index);
        self.runs
            .get(i)
            .filter(|r| r.start <= index)
            .map(|r| r.value)
    }

    pub fn intervals(&self) -> impl Iterator<Item = (usize, usize, T)> + '_ {
        self.runs.iter().map(|r| (r.start, r.end, r.value))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
enum Quality {
    Known,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct DeviceState {
    pub code: Option<i64>,
    pub conflict: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub occupy: Option<i64>,
    quality: Quality,
    // Digit diagnostics need this fact, not a JSON object for every raw bit.
    #[serde(skip)]
    pub(crate) lamps_all_zero: bool,
}

impl DeviceState {
    pub(crate) fn new(code: Option<i64>, conflict: bool) -> Self {
        Self {
            code,
            conflict,
            occupy: None,
            quality: if code.is_some() {
                Quality::Known
            } else {
                Quality::Unknown
            },
            lamps_all_zero: false,
        }
    }

    pub(crate) fn server(kind: &str, code: i64) -> Self {
        let mut state = Self::new(Some(code), false);
        if kind == "signal" && code == 0 {
            state.quality = Quality::Unknown;
        }
        state
    }
}

#[derive(Debug, Clone)]
pub(crate) enum RawBits {
    Full(Vec<u8>, usize),
    Changes(Vec<(usize, u8)>),
}

// Long-lived routes and diagnostics can cover thousands of frames. Keep the
// value and its interval boundaries once; replay the intervals during export.
#[derive(Debug, Clone, Default)]
pub(crate) struct Annotations {
    values: Vec<Value>,
    changes: BTreeMap<usize, Vec<(usize, bool)>>,
}

impl Annotations {
    pub(crate) fn add_range(&mut self, value: &Value, start: usize, end: usize) {
        let id = self.values.len();
        self.values.push(value.clone());
        self.changes.entry(start).or_default().push((id, true));
        self.changes.entry(end).or_default().push((id, false));
    }

    // A yard-specific diagnostic may have gaps when the device is absent.
    pub(crate) fn add(&mut self, value: &Value, indices: impl IntoIterator<Item = usize>) {
        let id = self.values.len();
        let mut end = None;
        for index in indices {
            if end != Some(index) {
                if let Some(last) = end {
                    self.changes.entry(last).or_default().push((id, false));
                }
                self.changes.entry(index).or_default().push((id, true));
            }
            end = Some(index + 1);
        }
        if let Some(last) = end {
            self.values.push(value.clone());
            self.changes.entry(last).or_default().push((id, false));
        }
    }

    fn advance(&self, index: usize, active: &mut BTreeSet<usize>) {
        if let Some(changes) = self.changes.get(&index) {
            for &(id, on) in changes {
                if on {
                    active.insert(id);
                } else {
                    active.remove(&id);
                }
            }
        }
    }
}

struct ActiveValues<'a>(&'a Annotations, &'a BTreeSet<usize>);

impl Serialize for ActiveValues<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.1.iter().map(|&id| &self.0.values[id]))
    }
}

#[derive(Debug, Clone, Default)]
pub struct Frames {
    /// Small frame fields only. Device maps and raw bits are expanded on export.
    pub metadata: Vec<Value>,
    pub states: BTreeMap<String, Series<DeviceState>>,
    pub(crate) bits: Vec<RawBits>,
    pub(crate) issues: Annotations,
    pub(crate) routes: Annotations,
    /// First frame after each known packet discontinuity, in replay order.
    pub(crate) discontinuities: Vec<usize>,
}

impl Frames {
    pub fn len(&self) -> usize {
        self.metadata.len()
    }

    pub fn is_empty(&self) -> bool {
        self.metadata.is_empty()
    }

    /// Each diagnostic once, irrespective of the number of frames it spans.
    pub fn diagnostics(&self) -> impl Iterator<Item = &Value> {
        self.issues.values.iter()
    }

    /// Unreadable packets have no replay frame. Mark the next sample after
    /// sorting the input so that an absence cannot be inferred across the gap.
    pub(crate) fn mark_missing(&mut self, times: Vec<String>) {
        if times.is_empty() {
            return;
        }
        for time in times {
            let i = self.metadata.partition_point(|frame| {
                frame["time"].as_str().unwrap_or_default() < time.as_str()
            });
            if i < self.len() {
                self.discontinuities.push(i);
            }
        }
        self.discontinuities.sort_unstable();
        self.discontinuities.dedup();
    }

    pub(crate) fn push<'a>(
        &mut self,
        metadata: Value,
        states: impl IntoIterator<Item = (&'a str, DeviceState)>,
    ) {
        let index = self.len();
        for (id, state) in states {
            if let Some(series) = self.states.get_mut(id) {
                series.record(index, state);
            } else {
                self.states
                    .entry(id.to_owned())
                    .or_default()
                    .record(index, state);
            }
        }
        self.metadata.push(metadata);
    }

    pub fn state(&self, index: usize, id: &str) -> Option<DeviceState> {
        self.states.get(id)?.at(index)
    }
}

struct StatesAt<'a>(&'a Frames, usize);

impl Serialize for StatesAt<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_map(
            self.0
                .states
                .iter()
                .filter_map(|(id, series)| series.at(self.1).map(|state| (id, state))),
        )
    }
}

struct FrameAt<'a> {
    frames: &'a Frames,
    index: usize,
    bits: Option<&'a BTreeMap<String, u8>>,
    issues: &'a BTreeSet<usize>,
    routes: &'a BTreeSet<usize>,
}

impl Serialize for FrameAt<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let fields = self.frames.metadata[self.index]
            .as_object()
            .expect("frame metadata");
        let mut map = serializer.serialize_map(None)?;
        if !self.issues.is_empty() {
            map.serialize_entry("anomalies", &ActiveValues(&self.frames.issues, self.issues))?;
        }
        if let Some(bits) = self.bits {
            map.serialize_entry("bits", bits)?;
        }
        // Keep replay.json's sorted object keys without building a JSON tree.
        let mut iter = fields.iter().peekable();
        while let Some((key, value)) = iter.next_if(|(key, _)| key.as_str() < "states") {
            if key == "routeIds" {
                map.serialize_entry(key, &ActiveValues(&self.frames.routes, self.routes))?;
            } else {
                map.serialize_entry(key, value)?;
            }
        }
        map.serialize_entry("states", &StatesAt(self.frames, self.index))?;
        for (key, value) in iter {
            map.serialize_entry(key, value)?;
        }
        map.end()
    }
}

impl Serialize for Frames {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut seq = serializer.serialize_seq(Some(self.len()))?;
        let mut bits = BTreeMap::new();
        let mut issues = BTreeSet::new();
        let mut routes = BTreeSet::new();
        for index in 0..self.len() {
            self.issues.advance(index, &mut issues);
            self.routes.advance(index, &mut routes);
            let raw = self.bits.get(index);
            match raw {
                Some(RawBits::Full(bytes, count)) => {
                    bits.clear();
                    for point in 0..*count {
                        if let Some(value) = crate::bit(bytes, point) {
                            bits.insert(point.to_string(), value);
                        }
                    }
                }
                Some(RawBits::Changes(changes)) => {
                    for &(point, value) in changes {
                        bits.insert(point.to_string(), value);
                    }
                }
                None => {}
            }
            seq.serialize_element(&FrameAt {
                frames: self,
                index,
                bits: raw.map(|_| &bits),
                issues: &issues,
                routes: &routes,
            })?;
        }
        seq.end()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum CsvFormat {
    Raw,
    Service,
    History,
}

/// Preserve each source's CSV schema and missing-value convention. Bind device
/// columns once, rather than looking up the same strings for every output cell.
pub(crate) fn write_csv(
    result: &crate::AnalysisResult,
    output: &std::path::Path,
    format: CsvFormat,
) -> anyhow::Result<()> {
    let mut writer = csv::WriterBuilder::new()
        .buffer_capacity(256 * 1024)
        .from_path(output.join("frame_state_maps.csv"))?;
    let width = if format == CsvFormat::History { 7 } else { 6 };
    let headers = ["frame", "time", "device", "kind", "name", "state", "occupy"];
    writer.write_record(&headers[..width])?;
    let columns: Vec<_> = result
        .devices
        .iter()
        .map(|device| {
            let id = device["id"].as_str().unwrap_or_default();
            let kind = device["kind"].as_str().unwrap_or_default();
            let name = device["name"].as_str().unwrap_or_default();
            (id, kind, name, result.frames.states.get(id))
        })
        .collect();
    let mut code = String::new();
    let mut occupy = String::new();
    for (index, frame) in result.frames.metadata.iter().enumerate() {
        let number = index.to_string();
        let time = frame["time"].as_str().unwrap_or_default();
        for &(id, kind, name, series) in &columns {
            let state = series.and_then(|s| s.at(index));
            let mut value = state.and_then(|s| s.code);
            let occupied = state.and_then(|s| s.occupy);
            if format == CsvFormat::Raw {
                value = value.or(Some(if kind == "track" { 4 } else { -1 }));
            } else if value.is_none() && occupied.is_none() {
                continue;
            }
            use std::fmt::Write;
            code.clear();
            occupy.clear();
            if let Some(n) = value {
                write!(code, "{n}")?;
            }
            if let Some(n) = occupied {
                write!(occupy, "{n}")?;
            }
            let row = [number.as_str(), time, id, kind, name, &code, &occupy];
            writer.write_record(&row[..width])?;
        }
    }
    writer.flush()?;
    Ok(())
}
