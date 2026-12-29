use super::parser::parse_line;
use super::types::{ControlSignal, EvidenceEvent, ParseScope, PatchKind};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EvidenceRecord {
    pub event: EvidenceEvent,
    pub header: String,
    pub body: Vec<String>,
}

impl EvidenceRecord {
    pub fn tag(&self) -> Option<&str> {
        let t = self.header.trim_start();
        t.strip_prefix('[').and_then(|s| s.split_once(']').map(|(tag, _)| tag))
    }

    pub fn rest(&self) -> &str {
        let t = self.header.trim_start();
        t.strip_prefix('[')
            .and_then(|s| s.split_once(']').map(|(_, after)| after.trim()))
            .unwrap_or("")
    }

    pub fn render(&self, out: &mut String) {
        if !self.header.is_empty() {
            out.push_str(&self.header);
            out.push('\n');
        }
        for line in &self.body {
            out.push_str(line);
            out.push('\n');
        }
    }

    pub fn to_text(&self) -> String {
        let mut out = String::new();
        self.render(&mut out);
        out
    }

    pub fn is_lineage_keep(&self) -> bool {
        matches!(
            &self.event,
            EvidenceEvent::ReadOk { .. }
                | EvidenceEvent::ReadChunkOk { .. }
                | EvidenceEvent::SearchCodeOk { .. }
                | EvidenceEvent::CmdOk { .. }
                | EvidenceEvent::WriteOk { .. }
                | EvidenceEvent::WriteNoop { .. }
                | EvidenceEvent::PatchOk {
                    kind: PatchKind::PatchFunction
                        | PatchKind::PatchIdempotent
                        | PatchKind::DiffPatch
                        | PatchKind::ReplaceLines,
                    ..
                }
        )
    }

    pub fn is_stale_conformance_artifact(&self) -> bool {
        matches!(
            &self.event,
            EvidenceEvent::WriteConformanceFailed { .. }
                | EvidenceEvent::ParseFault { .. }
                | EvidenceEvent::Signal {
                    signal: ControlSignal::PriorConformanceFailed
                        | ControlSignal::ConformanceProgress
                        | ControlSignal::ConformanceFileSlice
                        | ControlSignal::PriorParseFault
                        | ControlSignal::ConformanceEditNote
                        | ControlSignal::AstTargetStalled,
                    ..
                }
        ) || self.tag().is_some_and(|t| {
            t.starts_with("CONF_STATE_REASON:") || t.starts_with("CONF_STATE_HASH:")
        })
    }

    pub fn command_status_and_output(&self) -> (Option<String>, Vec<String>) {
        let mut status = None;
        let mut out = Vec::new();
        let mut in_stream = false;
        for raw in &self.body {
            let t = raw.trim();
            if matches!(
                parse_line(t),
                EvidenceEvent::Signal {
                    signal: ControlSignal::CmdHash | ControlSignal::ActionFailed,
                    ..
                }
            ) {
                continue;
            }
            if let Some(s) = t.strip_prefix("Status:") {
                let st = s.trim();
                if !st.is_empty() {
                    status = Some(st.to_string());
                }
            } else if t == "STDOUT:" || t == "STDERR:" {
                in_stream = true;
            } else if in_stream && !t.is_empty() {
                out.push(t.to_string());
            }
        }
        (status, out)
    }
}

pub fn render_records(records: &[EvidenceRecord]) -> String {
    let mut out = String::new();
    for rec in records {
        rec.render(&mut out);
    }
    out
}

pub fn is_bracket_marker(trimmed_start: &str) -> bool {
    let Some(inner) =
        trimmed_start.strip_prefix('[').and_then(|s| s.split_once(']').map(|(tag, _)| tag))
    else {
        return false;
    };
    inner.len() >= 3
        && inner.bytes().any(|b| b.is_ascii_uppercase())
        && inner.bytes().all(|b| {
            b.is_ascii_uppercase() || b.is_ascii_digit() || matches!(b, b'_' | b' ' | b'-' | b':')
        })
}

fn is_attached_submarker(parent: &EvidenceRecord, ev: &EvidenceEvent) -> bool {
    match (&parent.event, ev) {
        (
            EvidenceEvent::CmdOk { .. } | EvidenceEvent::CmdFailed { .. },
            EvidenceEvent::Signal {
                signal: ControlSignal::CmdHash | ControlSignal::ActionFailed,
                ..
            },
        ) => true,
        (
            _,
            EvidenceEvent::Signal {
                signal:
                    ControlSignal::InheritedEvidenceBodyCapped
                    | ControlSignal::InheritedEvidenceBodyOmitted,
                ..
            },
        ) if parent.is_lineage_keep() => true,
        _ => false,
    }
}

pub fn parse_records(evidence: &str) -> Vec<EvidenceRecord> {
    let mut records: Vec<EvidenceRecord> = Vec::new();
    let mut cur: Option<EvidenceRecord> = None;
    let mut in_conformance_slice = false;

    for line in evidence.lines() {
        let t = line.trim_start();
        if in_conformance_slice {
            if let Some(c) = cur.as_mut() {
                c.body.push(line.to_string());
            }
            if line.trim() == crate::evidence_markers::tag::END_CONFORMANCE_FILE_SLICE {
                if let Some(c) = cur.take() {
                    records.push(c);
                }
                in_conformance_slice = false;
            }
            continue;
        }

        let ev = parse_line(t);
        if matches!(
            ev,
            EvidenceEvent::Signal { signal: ControlSignal::ConformanceFileSlice, .. }
        ) {
            if let Some(c) = cur.take() {
                records.push(c);
            }
            cur = Some(EvidenceRecord {
                event: ev,
                header: line.to_string(),
                body: Vec::new(),
            });
            in_conformance_slice = true;
            continue;
        }

        let attached = cur.as_ref().is_some_and(|parent| is_attached_submarker(parent, &ev));
        if !attached && (!matches!(ev, EvidenceEvent::Other) || is_bracket_marker(t)) {
            if let Some(c) = cur.take() {
                records.push(c);
            }
            cur = Some(EvidenceRecord {
                event: ev,
                header: line.to_string(),
                body: Vec::new(),
            });
        } else if let Some(c) = cur.as_mut() {
            c.body.push(line.to_string());
        } else {
            cur = Some(EvidenceRecord {
                event: EvidenceEvent::Other,
                header: String::new(),
                body: vec![line.to_string()],
            });
        }
    }

    if let Some(c) = cur.take() {
        records.push(c);
    }
    records
}

pub fn parse_records_scoped(evidence: &str, scope: ParseScope) -> Vec<EvidenceRecord> {
    match scope {
        ParseScope::All => parse_records(evidence),
        ParseScope::OwnOnly => parse_records(&crate::evidence_markers::own_evidence(evidence)),
    }
}

/// Authoritative read-body stripper shared by `cortical::util` and
/// `cortical_loop::recovery_gates`. Drops `FULL FILE CONTENT:` / `CONTENT:`
/// bodies until the next top-level action/evidence marker.
pub fn strip_read_bodies_for_markers(evidence: &str) -> String {
    let mut out = String::with_capacity(evidence.len());
    let mut in_read_body = false;
    for line in evidence.lines() {
        let t = line.trim_start();
        if in_read_body {
            if t.starts_with(crate::evidence_markers::tag::PROPOSITION)
                || t.starts_with(crate::evidence_markers::tag::CONTENT_TRUNCATED_PREFIX)
                || t.starts_with(crate::evidence_markers::tag::READ_OK)
                || t.starts_with(crate::evidence_markers::tag::READ_CHUNK_OK)
                || t.starts_with(crate::evidence_markers::tag::WRITE_OK)
                || t.starts_with(crate::evidence_markers::tag::WRITE_NOOP)
                || t.starts_with(crate::evidence_markers::tag::WRITE_ACCEPTED)
                || t.starts_with(crate::evidence_markers::tag::DIFF_PATCH_OK)
                || t.starts_with(crate::evidence_markers::tag::REPLACE_LINES_OK)
                || t.starts_with(crate::evidence_markers::tag::PATCH_FUNCTION_OK)
                || t.starts_with(crate::evidence_markers::tag::CMD_OK)
                || t.starts_with(crate::evidence_markers::tag::HALT)
                || t.starts_with(crate::evidence_markers::tag::HALT_REJECTED_PREFIX)
                || t.starts_with(crate::evidence_markers::tag::DAG_LINEAGE_PREFIX)
                || t.starts_with(crate::evidence_markers::tag::AUTO_VERIFY_READ)
                || t.starts_with(crate::evidence_markers::tag::NODE_PHASE)
            {
                in_read_body = false;
            } else {
                continue;
            }
        }
        if t.starts_with("FULL FILE CONTENT:") || t == "CONTENT:" {
            in_read_body = true;
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

