//! Packet continuity checks. Record snapshots deliberately retain repeated bytes.
use crate::Packet;
use serde::Serialize;
use std::collections::{BTreeMap, HashSet};

#[derive(Debug, Clone, Serialize)]
pub struct AuditIssue {
    pub category: &'static str,
    pub message: String,
}
#[derive(Default)]
pub struct PacketAudit<'a> {
    seen: HashSet<&'a Packet>,
    sequences: HashSet<(String, u32)>,
    previous: Option<u32>,
    predicted: BTreeMap<usize, u8>,
    continuous: bool,
}
impl<'a> PacketAudit<'a> {
    /// Only byte-for-byte equivalent protocol messages are discarded. A changed
    /// payload at the same integrity number is retained with a diagnostic.
    pub fn inspect(&mut self, packet: &'a Packet) -> (bool, Vec<AuditIssue>) {
        if packet.source_format == "record" {
            return (true, vec![]);
        }
        if !self.seen.insert(packet) {
            return (false, vec![]);
        }
        let mut issues = vec![];
        if let Some(sequence) = packet.sequence {
            if !self
                .sequences
                .insert((packet.source_code.clone(), sequence))
            {
                issues.push(AuditIssue {
                    category: "sequence_conflict",
                    message: format!("相同完整性编号 {sequence} 包含不同报文，已保留两条消息"),
                });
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
