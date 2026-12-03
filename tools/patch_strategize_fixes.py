#!/usr/bin/env python3
import os, re, shutil, subprocess, sys, time

P = "crates/runtime_core/src/cortical_loop/strategize.rs"
CHECK = os.environ.get("CHECK_CMD", "cargo +nightly check -p nexus_runtime_core").split()
TEST = "cargo +nightly test -p nexus_runtime_core breaker_fix_tests".split()

src = open(P).read()
if "fn strategy_violation_count" in src:
    print("already patched"); sys.exit(0)

def sub_literal(s, old, new, name):
    n = s.count(old)
    if n != 1:
        print(name + ": matched " + str(n) + " times (need 1); nothing written"); sys.exit(1)
    return s.replace(old, new, 1)

src = sub_literal(
    src,
    'let veto_line = cleaned[v..].lines().next().unwrap_or("").to_ascii_lowercase();',
    'let veto_line = cleaned[v..]\n        .lines()\n        .next()\n        .unwrap_or("")\n        .to_ascii_lowercase()\n        .replace(\'`\', "");',
    "P1 backtick")

HELPER = '''/// Count real strategy-violation observations, ignoring text quoted inside
/// READ_OK bodies (this file contains the marker literally).
fn strategy_violation_count(evidence: &str) -> usize {
    strip_read_bodies_for_markers(evidence)
        .lines()
        .filter(|l| l.trim_start().starts_with("[STRATEGY_VIOLATION] Selected strategy"))
        .count()
}

'''
src = sub_literal(src,
    "fn artifact_denied_by_policy(evidence: &str, path: &str) -> bool {",
    HELPER + "fn artifact_denied_by_policy(evidence: &str, path: &str) -> bool {",
    "P2 helper")

pat = re.compile(r'let violation_count = session\s*\.local_evidence\s*\.matches\("\[STRATEGY_VIOLATION\]"\)\s*\.count\(\);')
found = len(pat.findall(src))
if found != 1:
    print("P3 breaker count: matched " + str(found) + " (need 1); nothing written"); sys.exit(1)
src = pat.sub("let violation_count = strategy_violation_count(&session.local_evidence);", src, count=1)

src = sub_literal(src,
    "let proposal_strategy = veto_pivot_strategy(&active_strategy, session);",
    "let proposal_strategy = veto_pivot_strategy(&active_strategy, session);\n"
    "        let proposal_strategy = if proposal_strategy.is_empty() {\n"
    "            \"satisfy the mission objective using the evidence gathered so far\".to_string()\n"
    "        } else {\n"
    "            proposal_strategy\n"
    "        };",
    "P4 empty strategy")

src = sub_literal(src,
    "let tail: String = trimmed[trimmed.len().saturating_sub(30)..].to_string();",
    "let tail: String = trimmed[trimmed.floor_char_boundary(trimmed.len().saturating_sub(30))..].to_string();",
    "P5 utf8")

src += '''
#[cfg(test)]
mod breaker_fix_tests {
    use super::{critic_vetoed_halt_reasoning_only, strategy_violation_count};

    #[test]
    fn backticked_halt_veto_is_halt_reasoning_only() {
        let ev = "[WRITE_OK] t.py\\n[DIFF_PATCH_OK] t.py\\n[CRITIC_VETO] The proposed action is a `halt` with reasoning about three test failures. However, the mission requires documentation.\\n";
        assert!(critic_vetoed_halt_reasoning_only(ev));
    }

    #[test]
    fn violation_count_ignores_read_bodies() {
        let ev = "[READ_OK] a.rs\\nFULL FILE CONTENT:\\nlet x = 1;\\n[CMD_OK] Command: x\\n[STRATEGY_VIOLATION] Selected strategy `a` produced an incompatible action.\\n";
        assert_eq!(strategy_violation_count(ev), 1);
    }
}
'''

bak = P + ".bak." + str(int(time.time()))
shutil.copy(P, bak)
open(P, "w").write(src)
print("patched; backup " + bak + "\nrunning: " + " ".join(CHECK))
if subprocess.run(CHECK).returncode != 0:
    shutil.copy(bak, P)
    print("cargo check FAILED; reverted")
    sys.exit(2)
print("cargo check OK; running new tests")
sys.exit(subprocess.run(TEST).returncode)
