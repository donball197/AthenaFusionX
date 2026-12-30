//! Separate primary deliverable success from residual / contaminated node failure.

#[derive(Debug, Clone)]
pub struct NodeOutcome {
    pub node_id: String,
    pub primary_deliverable_ok: bool,
    pub residual_audit_failed: bool,
    pub message: String,
}

pub fn format_plan_summary(outcomes: &[NodeOutcome]) -> String {
    let mut primary_ok = 0;
    let mut residual_fail = 0;
    let mut lines = Vec::new();

    for o in outcomes {
        if o.primary_deliverable_ok {
            primary_ok += 1;
            lines.push(format!("  [PRIMARY OK] {}", o.node_id));
        }
        if o.residual_audit_failed {
            residual_fail += 1;
            lines.push(format!("  [RESIDUAL FAIL] {} – {}", o.node_id, o.message));
        }
    }

    format!(
        "Plan summary: {} primary success, {} residual failures\n{}",
        primary_ok,
        residual_fail,
        lines.join("\n")
    )
}
