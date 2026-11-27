//! Packet continuity checks. Record snapshots deliberately retain repeated bytes.
use crate::Packet;
use serde::Serialize;
use std::collections::{BTreeMap, HashMap, HashSet};

#[derive(Debug, Clone, Serialize)]
pub struct AuditIssue {
    pub category: &'static str,
    pub message: String,
}
#[derive(Default)]
pub struct PacketAudit {
    seen: HashSet<String>,
    sequences: HashMap<(String, u32), String>,
    previous: Option<u32>,
    predicted: BTreeMap<usize, u8>,
    continuous: bool,
}
impl PacketAudit {
    /// Only byte-for-byte equivalent protocol messages are discarded. A changed
    /// payload at the same integrity number is retained with a diagnostic.
    pub fn inspect(&mut self, packet: &Packet) -> (bool, Vec<AuditIssue>) {
        if packet.source_format == "record" {
            return (true, vec![]);
        }
        let fingerprint = serde_json::to_string(packet).expect("packet serialization");
        if !self.seen.insert(fingerprint.clone()) {
            return (false, vec![]);
        }
        let mut issues = vec![];
        if let Some(sequence) = packet.sequence {
            if let Some(old) = self
                .sequences
                .insert((packet.source_code.clone(), sequence), fingerprint)
            {
                if !old.is_empty() {
                    issues.push(AuditIssue {
                        category: "sequence_conflict",
                        message: format!("相同完整性编号 {sequence} 包含不同报文，已保留两条消息"),
                    });
                }
            }
            if let Some(previous) = self.previous {
                if sequence != previous.wrapping_add(1) {
                    self.continuous = false;
                    if sequence != previous {
                        issues.push(AuditIssue {
                            category: "sequence",
                            message: format!("完整性编号不连续: {previous} -> {sequence}"),
                        });
                    }
                }
            }
            self.previous = Some(sequence);
        } else {
            self.continuous = false;
        }
        if packet.kind == "full" {
            let snapshot: BTreeMap<usize, u8> = (0..packet.count)
                .filter_map(|index| {
                    packet
                        .payload
                        .get(index / 8)
                        .map(|byte| (index, (byte >> (index % 8)) & 1))
                })
                .collect();
            if self.continuous {
                let mismatches: Vec<_> = snapshot
                    .iter()
                    .filter_map(|(point, value)| {
                        self.predicted
                            .get(point)
                            .filter(|prior| *prior != value)
                            .map(|_| *point)
                    })
                    .collect();
                if !mismatches.is_empty() {
                    issues.push(AuditIssue {category:"full_mismatch",message:format!("连续报文累计状态与全量快照不符（{} 个码位，前20项 {:?}）；采用全量快照",mismatches.len(),&mismatches[..mismatches.len().min(20)])});
                }
            }
            self.predicted = snapshot;
            self.continuous = true;
        } else {
            for (point, value) in &packet.changes {
                self.predicted.insert(*point, *value);
            }
        }
        (true, issues)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn packet(sequence: u32, full: bool) -> Packet {
        Packet {
            kind: if full { "full" } else { "change" }.into(),
            count: if full { 8 } else { 1 },
            epoch: 1,
            sequence: Some(sequence),
            source_code: "TYD".into(),
            target_code: "ABC".into(),
            payload: if full { vec![1] } else { vec![0, 0] },
            changes: if full { vec![] } else { vec![(0, 0)] },
            source_format: "whole_pack_hex".into(),
        }
    }
    #[test]
    fn exact_duplicate_is_removed_but_record_snapshots_are_kept() {
        let mut audit = PacketAudit::default();
        let p = packet(1, true);
        assert!(audit.inspect(&p).0);
        assert!(!audit.inspect(&p).0);
        let mut r = p;
        r.source_format = "record".into();
        r.sequence = None;
        assert!(audit.inspect(&r).0);
        assert!(audit.inspect(&r).0);
    }
    #[test]
    fn full_snapshot_checks_accumulated_changes_only_when_continuous() {
        let mut audit = PacketAudit::default();
        audit.inspect(&packet(1, true));
        audit.inspect(&packet(2, false));
        assert!(audit
            .inspect(&packet(3, true))
            .1
            .iter()
            .any(|i| i.category == "full_mismatch"));
        assert!(audit
            .inspect(&packet(9, true))
            .1
            .iter()
            .all(|i| i.category != "full_mismatch"));
    }
    #[test]
    fn conflicting_integrity_number_is_preserved() {
        let mut audit = PacketAudit::default();
        audit.inspect(&packet(1, true));
        let mut p = packet(1, true);
        p.payload = vec![2];
        let (keep, issues) = audit.inspect(&p);
        assert!(keep);
        assert!(issues.iter().any(|i| i.category == "sequence_conflict"));
    }
}
