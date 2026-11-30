/// Structural scopes of a composed DAG-node mission.
pub(crate) struct MissionScopes<'a> {
    pub(crate) objective: &'a str,
    pub(crate) criteria: &'a str,
    pub(crate) root_directive: &'a str,
    #[allow(dead_code)]
    pub(crate) lineage: &'a str,
}

impl<'a> MissionScopes<'a> {
    pub(crate) fn parse(raw: &'a str) -> Self {
        // Accept planner/human aliases. Live missions often emit "CRITERIA:"
        // instead of the long mandatory header; without this alias,
        // declared_criteria_contract never sees READ_OK:/WRITE_OK: and the
        // node collapses to bare CommandMarkerAcquired.
        const CRITERIA_HEADERS: &[&str] = &[
            "MANDATORY NODE SUCCESS CRITERIA:",
            "CRITERIA:",
            "SUCCESS CRITERIA:",
            "NODE SUCCESS CRITERIA:",
        ];
        const ROOT_HEADER: &str = "ROOT DIRECTIVE CONTEXT:";
        const LINEAGE_HEADER: &str = "LINEAGE CONTEXT:";

        let (criteria_start, criteria_header_len) = {
            let mut best: Option<(usize, usize)> = None;
            for h in CRITERIA_HEADERS {
                if let Some(pos) = raw.find(h) {
                    if best.map(|(p, _)| pos < p).unwrap_or(true) {
                        best = Some((pos, h.len()));
                    }
                }
            }
            match best {
                Some((p, n)) => (Some(p), n),
                None => (None, 0),
            }
        };
        let root_start = raw.find(ROOT_HEADER);
        let lineage_start = raw.find(LINEAGE_HEADER);

        if criteria_start.is_none() && root_start.is_none() {
            return Self { objective: raw, criteria: raw, root_directive: "", lineage: "" };
        }

        let objective_end = criteria_start.or(root_start).unwrap_or(raw.len());
        let objective = &raw[..objective_end];

        let criteria_end = root_start.or(lineage_start).unwrap_or(raw.len());
        let mut criteria = match criteria_start {
            Some(s) => &raw[s + criteria_header_len..criteria_end],
            None => "",
        };
        if let Some(rule_start) = criteria.find("NODE COMPLETION RULE") {
            criteria = &criteria[..rule_start];
        }

        let root_directive = match (root_start, lineage_start) {
            (Some(rs), Some(ls)) if ls > rs => &raw[rs + ROOT_HEADER.len()..ls],
            (Some(rs), _) => &raw[rs + ROOT_HEADER.len()..],
            _ => "",
        };
        let lineage = match lineage_start {
            Some(ls) => &raw[ls + LINEAGE_HEADER.len()..],
            None => "",
        };

        Self { objective, criteria, root_directive, lineage }
    }

    pub(crate) fn has_criteria_header(&self) -> bool {
        !std::ptr::eq(self.objective, self.criteria)
    }

    pub(crate) fn inference_text(&self) -> String {
        if std::ptr::eq(self.objective, self.criteria) {
            return self.objective.to_string();
        }
        format!("{}\n{}", self.objective, self.criteria)
    }
}
