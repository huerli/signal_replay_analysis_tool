//! Evidence for a suspected interruption belongs to one observed lock cycle.
//! Neither a truncated occupancy match nor a computed display end proves release.
use super::{
    format_moment, key_for, moment, signal_open_state, DeviceState, Frames, Moment, RouteRecord,
    SnapshotLookup, Topology, TrackKey,
};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};

// White, red and signal indications may arrive in separate packets. This
// tolerance only reconciles observed transitions, never fills in missing data.
const INDICATION_SKEW_MS: Moment = 1_000;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Band {
    Clear,
    Occupied,
    Locked,
    Unknown,
}

#[derive(Clone, Copy)]
struct Change {
    frame: usize,
    time: Moment,
    band: Band,
}

// Unlike the route scorer, a negative observation ("never occupied") must
// not span a missing sample. Keep only changes, including quality boundaries.
#[derive(Default)]
pub(super) struct Trace(Vec<Change>);

impl Trace {
    pub(super) fn observe(&mut self, frame: usize, time: Moment, state: Option<DeviceState>) {
        let band = match state.filter(|s| !s.conflict).and_then(|s| s.code) {
            Some(0) => Band::Clear,
            Some(1) => Band::Occupied,
            Some(2) => Band::Locked,
            _ => Band::Unknown,
        };
        if self.0.last().is_some_and(|c| c.band == band) {
            return;
        }
        // Multiple packets in one millisecond may change red and white
        // separately. Only the settled value is evidence of a lost band.
        if self.0.last().is_some_and(|c| c.time == time) {
            self.0.pop();
        }
        if self.0.last().is_none_or(|c| c.band != band) {
            self.0.push(Change { frame, time, band });
        }
    }

    fn at(&self, time: Moment) -> Option<Change> {
        let end = self.0.partition_point(|c| c.time <= time);
        self.0[..end].last().copied()
    }

    fn approach_occupied(&self, time: Moment) -> Option<Moment> {
        let end = self.0.partition_point(|c| c.time <= time);
        let [.., before, red] = &self.0[..end] else {
            return None;
        };
        (red.band == Band::Occupied && red.time < time && before.band != Band::Unknown)
            .then_some(red.time)
    }

    fn cycle<'a>(&self, key: &'a TrackKey, opened: Moment, limit: Moment) -> Option<Section<'a>> {
        let start = self
            .0
            .partition_point(|c| c.time <= opened)
            .checked_sub(1)?;
        let first = self.0[start];
        let mut occupied = match first.band {
            Band::Locked => None,
            Band::Occupied
                if first.time == opened && start > 0 && self.0[start - 1].band != Band::Unknown =>
            {
                Some(opened)
            }
            _ => return None,
        };
        let mut released = None;
        let mut valid_until = limit;
        for (i, &change) in self.0.iter().enumerate().skip(start + 1) {
            if change.time >= limit {
                break;
            }
            match change.band {
                Band::Clear => {
                    if occupied.is_none()
                        && self.0.get(i + 1).is_some_and(|next| {
                            next.band == Band::Occupied
                                && next.time < limit
                                && next.time - change.time <= INDICATION_SKEW_MS
                        })
                    {
                        continue;
                    }
                    released = Some(change);
                    break;
                }
                Band::Unknown => {
                    valid_until = change.time;
                    break;
                }
                Band::Occupied => {
                    occupied.get_or_insert(change.time);
                }
                Band::Locked => {}
            }
        }
        Some(Section {
            key,
            occupied,
            released,
            valid_until,
        })
    }
}

struct Section<'a> {
    key: &'a TrackKey,
    occupied: Option<Moment>,
    released: Option<Change>,
    valid_until: Moment,
}

impl Section<'_> {
    fn active(&self, time: Moment) -> bool {
        time < self.valid_until && self.released.is_none_or(|c| c.time > time)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Gap,
    Lock,
    Movement,
    Signal,
}

#[derive(Clone, Debug)]
pub(super) struct Finding {
    pub(super) frame: usize,
    time: Moment,
    kind: Kind,
    pub(super) segment_id: String,
    signal: String,
    signal_code: String,
    track: TrackKey,
    detail: String,
}

impl Finding {
    fn category(&self) -> &'static str {
        match self.kind {
            Kind::Gap => "疑似进路中断（中间断带）",
            Kind::Lock => "疑似进路中断（锁闭提前解除）",
            Kind::Movement => "疑似进路中断（走行中断）",
            Kind::Signal => "疑似进路中断（信号提前关闭）",
        }
    }

    pub(super) fn annotate(&self, row: &mut Value) {
        let category = self.category();
        let time = format_moment(Some(self.time));
        let notes = row["notes"].as_str().unwrap_or_default();
        row["notes"] = json!(format!("{notes}；{time} {category}，{}", self.detail));
        let result = row["verification_result"].as_str().unwrap_or_default();
        row["verification_result"] = json!(format!("{result}；{category}"));
    }

    pub(super) fn issue(&self, row: &Value, frame: &Value) -> Value {
        let chain = row["complete_signal_chain"].as_str().unwrap_or_default();
        let time = frame["time"].as_str().unwrap_or_default();
        let id = row["route_id"].as_str().unwrap_or_default();
        let device = if self.kind == Kind::Signal {
            &self.signal
        } else {
            &self.track.1
        };
        json!({
            "type": "route_interruption",
            "category": self.category(),
            "route_id": id,
            "route_sequence": row["route_sequence"],
            "segment_id": self.segment_id,
            "signal": self.signal,
            "signal_code": self.signal_code,
            "track": self.track.1,
            "station": self.track.0,
            "name": device,
            "device": device,
            "time": time,
            "source": frame["sourceFile"].as_str().or_else(|| frame["sourceFormat"].as_str()),
            "line": frame["logLine"],
            "message": format!("{time}　进路 #{} {chain}（{id}），{}", row["route_sequence"], self.detail),
        })
    }
}

pub(super) fn detect(
    record: &RouteRecord,
    topo: &Topology,
    traces: &HashMap<TrackKey, Trace>,
    signal: &SnapshotLookup<'_>,
    frames: &Frames,
) -> Option<Finding> {
    let a = &record.attempt;
    if a.initial
        || record.tied
        || record.path.is_empty()
        || record.edges.iter().any(|&i| topo.edges[i].ambiguous)
    {
        return None;
    }
    let signal_at = |index: usize| {
        let frame = &frames.metadata[index];
        let sample = signal
            .sample(index, frame["stationCode"].as_str())
            .filter(|s| !s.conflict)?;
        signal_open_state(sample.code?, frame["sourceFormat"].as_str())
    };
    if signal_at(a.frame) != Some(true) {
        return None;
    }
    let gaps = &frames.discontinuities;
    let mut limit = a.next_open.unwrap_or(Moment::MAX);
    if let Some(&i) = gaps.get(gaps.partition_point(|&i| i < a.frame)) {
        limit = limit.min(moment(frames.metadata[i]["time"].as_str()?)?);
    }
    if limit <= a.opened {
        return None;
    }
    let mut seen = HashSet::new();
    let mut sections = Vec::new();
    for key in &record.path {
        if !seen.insert(key) {
            continue;
        }
        let trace = traces.get(key)?;
        // A shunting destination can be occupied already or outside the
        // indicated white path. Only audit the sections actually locked.
        if record.shunting
            && Some(key) == record.path.last()
            && trace.at(a.opened).is_some_and(|c| {
                c.band == Band::Clear || (c.band == Band::Occupied && c.time < a.opened)
            })
        {
            continue;
        }
        let section = trace.cycle(key, a.opened, limit)?;
        limit = limit.min(section.valid_until);
        sections.push(section);
    }
    let first = sections.first()?;
    let name = &topo.signals[a.signal].name;
    let finding = |kind, frame, time, key: &TrackKey, detail| Finding {
        frame,
        time,
        kind,
        segment_id: record.row["route_id"]
            .as_str()
            .unwrap_or_default()
            .to_owned(),
        signal: name.clone(),
        signal_code: topo.signals[a.signal].code.clone(),
        track: key.clone(),
        detail,
    };
    let observed = |c: Change| c.time < limit;
    let all_released = sections.iter().all(|s| s.released.is_some_and(observed));
    // Consider the first loss of an untraversed section. Once occupied, a
    // section can clear normally even while other sections are still locked.
    let (i, loss) = sections
        .iter()
        .enumerate()
        .filter(|(_, s)| s.occupied.is_none())
        .filter_map(|(i, s)| Some((i, s.released.filter(|c| observed(*c))?)))
        .min_by_key(|(_, c)| c.time)?;
    let time = loss.time;
    let key = sections[i].key;
    let open = a.closed.is_none_or(|t| time < t) && signal_at(loss.frame) == Some(true);
    if let Some((kind, detail)) = classify_loss(record, &sections, i, time, open, all_released) {
        return Some(finding(kind, loss.frame, time, key, detail));
    }

    // A signal may close before the first red indication arrives. Wait for
    // actual release without entry, not a timeout or the last log record.
    let closed = a.closed?;
    let frame = a.closed_frame?;
    if !all_released
        || closed > time
        || signal_at(frame) != Some(false)
        || sections.iter().any(|s| s.occupied.is_some())
    {
        return None;
    }
    for &index in &record.approach {
        let key = key_for(&topo.edges[index], &first.key.0);
        if seen.contains(&key) {
            continue;
        }
        let Some(red) = traces
            .get(&key)
            .and_then(|trace| trace.approach_occupied(closed))
        else {
            continue;
        };
        if !record.entry && red < a.opened {
            continue;
        }
        return Some(finding(
            Kind::Signal,
            frame,
            closed,
            &key,
            format!(
                "接近区段 {} 占用期间 {} 关闭，至本次锁闭解除未见进路内占用，请核对取消办理记录",
                key.1, name
            ),
        ));
    }
    None
}

/// Distinguish an isolated gap and a partial loss from a completely
/// released, partially traversed path. Only a contiguous prefix proves
/// how far the movement progressed.
fn classify_loss(
    record: &RouteRecord,
    sections: &[Section<'_>],
    i: usize,
    time: Moment,
    open: bool,
    all_released: bool,
) -> Option<(Kind, String)> {
    let first = sections.first()?;
    let key = sections[i].key;
    let name = record.row["open_signal"].as_str().unwrap_or_default();
    let entered = first.occupied.is_some_and(|t| t <= time);
    // Cancellation can reach the white bits just before the signal bit.
    // Require the entire route to have dropped together, without movement.
    if open
        && record
            .attempt
            .closed
            .is_some_and(|closed| closed - time < INDICATION_SKEW_MS)
        && all_released
        && sections.iter().all(|s| {
            s.occupied.is_none()
                && s.released
                    .is_some_and(|c| c.time - time < INDICATION_SKEW_MS)
        })
    {
        return None;
    }
    let ahead = sections[i + 1..]
        .iter()
        .all(|s| s.occupied.is_none_or(|t| t >= time));
    if !(open || entered) || !ahead {
        return None;
    }
    let left = sections[..i].iter().rev().find(|s| s.active(time));
    let right = sections[i + 1..].iter().find(|s| s.active(time));
    if let (Some(left), Some(right)) = (left, right) {
        return Some((
            Kind::Gap,
            format!(
                "{} 未见占用即失去白光带，两侧的 {}、{} 仍有光带",
                key.1, left.key.1, right.key.1
            ),
        ));
    }
    let reached = sections
        .iter()
        .take_while(|s| s.occupied.is_some_and(|t| t <= time))
        .count();
    if reached > 0 && all_released && sections[reached..].iter().all(|s| s.occupied.is_none()) {
        let last = &sections[reached - 1];
        // A receiving route may have already cleared its release boundary
        // before the destination track loses its indication separately.
        if record.entry
            && !record.endpoints.is_empty()
            && reached + 1 == sections.len()
            && last.released.is_some_and(|c| c.time < time)
        {
            return None;
        }
        let review = if record.shunting {
            "，请核对调车折返或取消记录"
        } else {
            ""
        };
        return Some((
            Kind::Movement,
            format!(
                "已走行至 {}，前方 {} 未见占用即失去白光带，本次锁闭区段均已释放{review}",
                last.key.1, key.1
            ),
        ));
    }
    if open || left.is_some() || right.is_some() {
        let context = if open {
            format!("{name} 仍开放")
        } else {
            format!("已占用过 {}", first.key.1)
        };
        return Some((
            Kind::Lock,
            format!("{context}，前方 {} 未见占用即失去白光带", key.1),
        ));
    }

    None
}
