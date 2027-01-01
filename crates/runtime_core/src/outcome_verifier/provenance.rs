pub fn conformance_passed_and_current(evidence: &str) -> bool {
    let (mut pass_i, mut fail_i) = (None, None);
    for (i, line) in evidence.lines().enumerate() {
        let t = line.trim_start();
        if t.starts_with(crate::evidence_markers::tag::CONFORMANCE_PASSED) {
            pass_i = Some(i);
        } else if t.starts_with(crate::evidence_markers::tag::WRITE_CONFORMANCE_FAILED)
            || t.starts_with(">> [WRITE CONFORMANCE]")
        {
            fail_i = Some(i);
        }
    }
    match (pass_i, fail_i) {
        (Some(p), Some(f)) => p > f,
        (Some(_), None) => true,
        _ => false,
    }
}

/// Cryptographically verify the provenance of ancestor evidence.
///
/// Ensures the enclosed payload matches the declared SHA-256 digest
/// stamped on both boundary markers.
pub fn verify_lineage_provenance(evidence: &str) -> bool {
    use sha2::{Digest, Sha256};

    let start_prefix = "[DAG LINEAGE INHERITED EVIDENCE sha256:";
    let end_prefix = "[DAG LINEAGE COMPLETE sha256:";

    let Some(start_pos) = evidence.find(start_prefix) else {
        // Fail closed: unhashed lineage is no longer accepted here. Any
        // replay path that needs the fallback must call
        // `verify_lineage_provenance_legacy` explicitly.
        return false;
    };

    let hash_start = start_pos + start_prefix.len();
    let Some(hash_end) = evidence[hash_start..].find(']') else {
        return false;
    };
    let declared_hash = evidence[hash_start..hash_start + hash_end].trim();

    let payload_start = hash_start + hash_end + 1;
    let Some(end_marker_rel) = evidence[payload_start..].find(end_prefix) else {
        return false;
    };
    let payload_end = payload_start + end_marker_rel;
    let payload = evidence[payload_start..payload_end].trim();
    if payload.is_empty() {
        return false;
    }

    let end_hash_start = payload_end + end_prefix.len();
    let Some(end_hash_end) = evidence[end_hash_start..].find(']') else {
        return false;
    };
    let end_declared_hash = evidence[end_hash_start..end_hash_start + end_hash_end].trim();

    if declared_hash != end_declared_hash {
        return false;
    }

    let computed_hash = format!("{:x}", Sha256::digest(payload.as_bytes()));
    computed_hash == declared_hash
}

/// Legacy compatibility: accepts unhashed boundary markers WITHOUT hash
/// validation. Use ONLY for replaying evidence produced before the sha256
/// boundary markers landed. New code MUST call `verify_lineage_provenance`.
pub fn verify_lineage_provenance_legacy(evidence: &str) -> bool {
    if verify_lineage_provenance(evidence) {
        return true;
    }
    evidence.contains(crate::evidence_markers::tag::DAG_LINEAGE_INHERITED_EXACT)
        && evidence.contains(crate::evidence_markers::tag::DAG_LINEAGE_COMPLETE_EXACT)
}

/// True if `own` has a real [CMD_OK] record (exit 0) whose command is not a
/// no-op. The legacy short form "[CMD_OK] Status: ..." carries no command to
/// inspect, so it is accepted as before.
pub(super) fn has_non_noop_cmd_ok(own: &str) -> bool {
    for rec in crate::evidence_ledger::parse_records(own) {
        let crate::evidence_ledger::EvidenceEvent::CmdOk { ref command } = rec.event else {
            continue;
        };
        if rec.rest().starts_with("Status:") {
            return true;
        }
        if rec.rest().starts_with("Command:") {
            let (status, _) = rec.command_status_and_output();
            let ok = status.is_some_and(|s| s.contains("exit status: 0"));
            if ok && !crate::contract_status::is_noop_command(command) {
                return true;
            }
        }
    }
    false
}
