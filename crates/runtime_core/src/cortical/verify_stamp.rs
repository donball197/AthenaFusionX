//! Marks defect reports that no failing test run backs.

pub(crate) const UNVERIFIED: &str = "STATUS: UNVERIFIED (no failing test run in this session)";

pub(crate) fn stamp_unverified(content: &str, evidence: &str) -> String {
    let no_defect = content
        .lines()
        .any(|l| l.trim_start_matches(['-', '*', '#', ' ']).starts_with("NO_DEFECT"));
    let failed_run = evidence.lines().any(|l| l.trim_start().starts_with("test result: FAILED"));
    let is_defect_report = content.to_ascii_lowercase().contains("root cause");
    if !is_defect_report || no_defect || failed_run || content.starts_with(UNVERIFIED) {
        return content.to_string();
    }
    format!("{UNVERIFIED}\n\n{content}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn untested_defect_is_stamped_once() {
        let once = stamp_unverified("1. Root cause\nx", "[READ_OK] a.rs");
        assert!(once.starts_with(UNVERIFIED));
        assert_eq!(stamp_unverified(&once, ""), once);
    }

    #[test]
    fn failing_run_or_no_defect_is_not_stamped() {
        let r = "1. Root cause\nx";
        assert_eq!(stamp_unverified(r, "test result: FAILED. 0 passed; 1 failed"), r);
        let n = "Root cause\n- NO_DEFECT";
        assert_eq!(stamp_unverified(n, ""), n);
    }
}
