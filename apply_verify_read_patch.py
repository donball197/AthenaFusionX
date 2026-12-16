import shutil, sys, time
from pathlib import Path

TARGET = Path("crates/runtime_core/src/cortical_loop/evaluate.rs")

ANCHOR = r'''                let term_gate =
                    crate::cortical::terminal_gate::TerminalGate::evaluate(session, current_belief);
'''

GATE = r'''                // VERIFY-READ GATE: a written artifact must be read back (READ_OK after
                // VERIFY_READ_PENDING) before a halt can complete the mission. Bounded:
                // after 3 rejections the halt is allowed so the run cannot livelock.
                if is_halt_action && (deterministic_contract_satisfied || physical_completion_ready)
                {
                    let mut pending: Vec<String> = Vec::new();
                    for line in session.local_evidence.lines() {
                        let t = line.trim();
                        if let Some(p) = t.strip_prefix("[VERIFY_READ_PENDING]") {
                            let p = p.trim().to_string();
                            if !p.is_empty() && !pending.contains(&p) {
                                pending.push(p);
                            }
                        } else if let Some(p) = t.strip_prefix("[READ_OK]") {
                            let p = p.trim();
                            pending.retain(|q| q.as_str() != p);
                        }
                    }
                    let prior_rejects =
                        session.local_evidence.matches("[HALT_REJECTED_VERIFY_READ]").count();
                    if !pending.is_empty() && prior_rejects < 3 {
                        self.log(format!(
                            "\x1b[1;33m>> [CORTEX] HALT rejected: artifact(s) {:?} written but never read back.\x1b[0m",
                            pending
                        ));
                        if let Some(pos) = session.local_evidence.rfind(evidence.as_str()) {
                            session.local_evidence.replace_range(pos..pos + evidence.len(), "");
                        }
                        session.local_evidence.push_str(&format!(
                            "\n[HALT_REJECTED_VERIFY_READ] Cannot halt: {} was written but not read back. read_file it now, check every file:line citation against the READ_OK body, then halt.\n",
                            pending.join(", ")
                        ));
                        append_eval_journal(
                            session.best_hypothesis_id,
                            &h_content,
                            "halt_rejected:verify_read_pending".into(),
                            &evidence,
                            belief,
                            eval_after,
                            eval.confidence_modifier,
                        );
                        return Ok(CortexState::Strategize);
                    }
                }

'''

src = TARGET.read_text()
if "HALT_REJECTED_VERIFY_READ" in src:
    print("already patched"); sys.exit(0)
n = src.count(ANCHOR)
if n != 1:
    print(f"anchor matched {n} times (need exactly 1); nothing changed"); sys.exit(2)
b = Path(".patch_backups") / (time.strftime("%Y%m%d_%H%M%S") + "_verify_read") / TARGET
b.parent.mkdir(parents=True, exist_ok=True)
shutil.copy2(TARGET, b)
TARGET.write_text(src.replace(ANCHOR, GATE + ANCHOR))
print(f"patched {TARGET}\nbackup  {b}")
