#!/usr/bin/env python3
"""Deadlock breaker for strategize.rs. Line-based anchors — whitespace-proof."""
import os, shutil, subprocess, sys, time

P = "crates/runtime_core/src/cortical_loop/strategize.rs"
CHECK = os.environ.get("CHECK_CMD", "cargo +nightly check -p nexus_runtime_core").split()

def find_block(lines, anchor, end_marker):
    """Find block start (line containing anchor) to end (line containing end_marker, inclusive)."""
    start = None
    for i, l in enumerate(lines):
        if anchor in l:
            start = i
            break
    if start is None:
        return None, None
    for j in range(start, len(lines)):
        if end_marker in lines[j]:
            return start, j
    return None, None

def main():
    src = open(P).read()
    if "DEADLOCK BREAKER" in src:
        print("already patched"); return 0

    lines = src.split("\n")

    # ── PATCH A: Surgical repair lock (find by unique string) ──
    a_start, a_end = find_block(lines, "if prior_attempt && existing_multiline {", "self.log(format!(")
    if a_start is None:
        print("PATCH A: anchor 'prior_attempt && existing_multiline' not found"); return 1
    # The block ends at the closing "}" of the if — find it
    # From a_start, find the matching close brace line: "                }"
    a_close = None
    for j in range(a_start + 1, len(lines)):
        if lines[j].strip() == "}" and len(lines[j]) - len(lines[j].lstrip()) == len(lines[a_start]) - len(lines[a_start].lstrip()):
            a_close = j
            break
    if a_close is None:
        print("PATCH A: could not find closing brace"); return 1

    indent = lines[a_start][:len(lines[a_start]) - len(lines[a_start].lstrip())]
    inner = indent + "    "
    inner2 = indent + "        "

    new_a = [
        f"{indent}if prior_attempt && existing_multiline {{",
        f"{inner}// DEADLOCK BREAKER: 3+ strategy violations means the lock itself blocks progress.",
        f"{inner}let violation_count = session",
        f"{inner2}.local_evidence",
        f"{inner2}.matches(\"[STRATEGY_VIOLATION]\")",
        f"{inner2}.count();",
        f"{inner}if violation_count >= 3 {{",
        f"{inner2}active_strategy = String::new();",
        f"{inner2}self.log(format!(",
        f"{inner2}    \"\\x1b[1;33m>> [DEADLOCK BREAKER]\\x1b[0m {{}} strategy violations detected; releasing strategy lock on `{{}}`.\",",
        f"{inner2}    violation_count, target_path",
        f"{inner2}));",
        f"{inner}}} else {{",
        f"{inner2}active_strategy = if pytest_inspect_pending || pytest_failure_unresolved {{",
        f"{inner2}    format!(\"surgical_edit_or_inspect:{{}}\", target_path)",
        f"{inner2}}} else {{",
        f"{inner2}    format!(\"surgical_edit:{{}}\", target_path)",
        f"{inner2}}};",
        f"{inner2}self.log(format!(",
        f"{inner2}    \"\\x1b[1;35m>> [CORTEX SURGICAL REPAIR]\\x1b[0m Existing deliverable `{{}}` failed conformance; locking strategy to `{{}}`.\",",
        f"{inner2}    target_path, active_strategy",
        f"{inner2}));",
        f"{inner}}}",
        f"{indent}}}",
    ]

    # ── PATCH B: Belief decay (find by unique string) ──
    b_start = None
    for i, l in enumerate(lines):
        if "let mut belief_after = current_belief;" in l:
            b_start = i
            break
    if b_start is None:
        print("PATCH B: anchor 'let mut belief_after' not found"); return 1

    b_end = None
    # The block is: belief_after, then if-let Some(h_id), then nested if-let, then two closing braces
    # Find the two consecutive closing braces at the right indent level
    b_indent = len(lines[b_start]) - len(lines[b_start].lstrip())
    for j in range(b_start + 1, min(b_start + 20, len(lines))):
        if (lines[j].strip() == "}"
                and (len(lines[j]) - len(lines[j].lstrip())) == b_indent + 4):
            # Check if next non-empty line at b_indent is also "}"
            for k in range(j + 1, min(j + 3, len(lines))):
                if lines[k].strip():
                    if (lines[k].strip() == "}"
                            and (len(lines[k]) - len(lines[k].lstrip())) == b_indent):
                        b_end = k
                    break
            if b_end:
                break

    if b_end is None:
        print("PATCH B: could not find block end"); return 1

    bindent = lines[b_start][:b_indent]
    b_inner = bindent + "    "
    b_inner2 = bindent + "        "
    b_inner3 = bindent + "            "

    new_b = [
        f"{bindent}let mut belief_after = current_belief;",
        f"{b_inner}let violation_count = session",
        f"{b_inner2}.local_evidence",
        f"{b_inner2}.matches(\"[STRATEGY_VIOLATION]\")",
        f"{b_inner2}.count();",
        f"{b_inner}if violation_count >= 3 {{",
        f"{b_inner2}self.log(format!(",
        f"{b_inner2}    \"\\x1b[1;33m>> [DEADLOCK BREAKER]\\x1b[0m {{}} strategy violations; skipping belief decay.\",",
        f"{b_inner2}    violation_count",
        f"{b_inner2}));",
        f"{b_inner}}} else if let Some(h_id) = session.best_hypothesis_id {{",
        f"{b_inner2}Self::decay_hypothesis_belief(session, h_id, 0.20);",
        f"{b_inner2}if let Some(node) = session.graph.nodes.get(&h_id) {{",
        f"{b_inner3}belief_after = node.belief_score;",
        f"{b_inner3}self.log(format!(",
        f"{b_inner3}    \"\\x1b[1;31m>> [STRATEGY_VIOLATION] Hypothesis belief decayed to {{:.2}} to force pivot\\x1b[0m\",",
        f"{b_inner3}    node.belief_score",
        f"{b_inner3}));",
        f"{b_inner2}}}",
        f"{b_inner}}}",
    ]

    # ── Apply both patches (splice by line numbers) ──
    # Apply B first (higher line numbers) so A's indices stay valid
    result = lines[:b_start] + new_b + lines[b_end + 1:]
    result = result[:a_start] + new_a + result[a_close + 1:]

    bak = f"{P}.bak.{int(time.time())}"
    shutil.copy(P, bak)
    open(P, "w").write("\n".join(result))
    print(f"PATCH A: replaced lines {a_start+1}-{a_close+1}")
    print(f"PATCH B: replaced lines {b_start+1}-{b_end+1}")
    print(f"backup at {bak}")
    print(f"running: {' '.join(CHECK)}")

    if subprocess.run(CHECK).returncode != 0:
        shutil.copy(bak, P)
        print("cargo check FAILED; reverted to backup")
        return 2
    print("cargo check OK")
    return 0

sys.exit(main())
