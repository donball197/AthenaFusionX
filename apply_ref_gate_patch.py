#!/usr/bin/env python3
"""Insert the opt-in reference-coverage gate into execute.rs.

Run from the repo root:  python3 apply_ref_gate_patch.py
Backs up to .patch_backups/<ts>_ref_gate/ and aborts unless the anchor matches exactly once.
Enable at runtime with NEXUS_REF_GATE=1 (script path override: NEXUS_REF_GATE_SCRIPT).
"""
import shutil
import sys
import time
from pathlib import Path

TARGET = Path("crates/runtime_core/src/cortical_loop/execute.rs")

ANCHOR = '''                            defects.push(format!(
                                "pytest check failed: {}",
                                super::strategize::condense_pytest_output(&raw, 16000)
                            ));
                        }
                    }
'''

INSERT = '''                    // Opt-in reference-coverage gate (NEXUS_REF_GATE=1). Runs only after
                    // pytest is green. Fails open: any gate error/exit!=1 is ignored.
                    if defects.is_empty()
                        && std::env::var("NEXUS_REF_GATE").ok().as_deref() == Some("1")
                        && crate::cortical::python_conformance::is_python_test_file(p)
                        && p.contains("test_vision_unit")
                    {
                        let script = std::env::var("NEXUS_REF_GATE_SCRIPT")
                            .unwrap_or_else(|_| "check_ref_coverage.py".to_string());
                        if let Ok(out) = tokio::process::Command::new("python3")
                            .arg(&script)
                            .arg("--feedback")
                            .arg(p)
                            .output()
                            .await
                        {
                            if out.status.code() == Some(1) {
                                let stdout = String::from_utf8_lossy(&out.stdout);
                                let missing: Vec<&str> = stdout
                                    .lines()
                                    .filter_map(|l| l.trim().strip_prefix("MISS "))
                                    .filter_map(|r| r.split_whitespace().next())
                                    .collect();
                                let repair = stdout
                                    .lines()
                                    .find_map(|l| l.trim().strip_prefix("REPAIR:"))
                                    .unwrap_or("")
                                    .trim()
                                    .replace('\\n', " ");
                                let missing_part = if missing.is_empty() {
                                    String::new()
                                } else {
                                    format!(" missing hard symbols: {}.", missing.join(", "))
                                };
                                defects.push(format!(
                                    "reference coverage gate failed.{} {}",
                                    missing_part, repair
                                ));
                            }
                        }
                    }
'''


def main() -> int:
    if not TARGET.exists():
        print(f"missing {TARGET}; run from repo root")
        return 2
    src = TARGET.read_text()
    if "NEXUS_REF_GATE" in src:
        print("already patched")
        return 0
    n = src.count(ANCHOR)
    if n != 1:
        print(f"anchor matched {n} times (need exactly 1); aborting, nothing changed")
        return 2
    backup = Path(".patch_backups") / (time.strftime("%Y%m%d_%H%M%S") + "_ref_gate") / TARGET
    backup.parent.mkdir(parents=True, exist_ok=True)
    shutil.copy2(TARGET, backup)
    TARGET.write_text(src.replace(ANCHOR, ANCHOR + INSERT))
    print(f"patched {TARGET}\nbackup  {backup}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
