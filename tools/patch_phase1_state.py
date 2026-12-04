#!/usr/bin/env python3
"""Phase 1 v3: Simple, reliable insert."""
import shutil, subprocess, sys, time

SESSION = "crates/runtime_core/src/cognition/epistemic_session.rs"
CHECK = "cargo +nightly check -p nexus_runtime_core".split()

def main():
    src = open(SESSION).read()
    if "CognitivePhase" in src:
        print("already patched"); return 0

    lines = src.split("\n")

    # ── Find "pub struct EpistemicSession" ──
    struct_line = None
    for i, l in enumerate(lines):
        if "pub struct EpistemicSession" in l:
            struct_line = i
            break
    if struct_line is None:
        print("struct not found"); return 1

    # ── Walk up past #[derive]/#[serde] attributes ──
    insert_before = struct_line
    j = struct_line - 1
    while j >= 0 and (lines[j].strip().startswith("#[") or lines[j].strip().startswith("//") or lines[j].strip() == ""):
        if lines[j].strip().startswith("#["):
            insert_before = j
        j -= 1

    # ── Find struct closing } (brace count from struct_line) ──
    depth = 0
    struct_end = None
    for j in range(struct_line, len(lines)):
        depth += lines[j].count("{") - lines[j].count("}")
        if depth == 0 and j > struct_line:
            struct_end = j
            break

    last_field = struct_end - 1
    while last_field > struct_line and lines[last_field].strip() in ("", "}"):
        last_field -= 1

    # ── Enum + EvidenceLog ──
    preamble = '''#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum CognitivePhase {
    Recon,
    DeliverableWrite,
    SurgicalRepair,
    SynthesisHalt,
}

impl Default for CognitivePhase {
    fn default() -> Self { CognitivePhase::Recon }
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct EvidenceLog {
    pub events: Vec<String>,
}
'''

    fields = [
        "    pub phase: CognitivePhase,",
        "    pub active_strategy: Option<String>,",
        "    pub conformance_passed: bool,",
        "    pub repair_attempt_count: u32,",
        "    pub last_conformance_result: Option<String>,",
        "    pub evidence_log: EvidenceLog,",
    ]

    # ── Find "Self {" and its closing "}" ──
    # Strategy: find Self { line, then find the line that is just "}" at the
    # same indent level as the Self keyword (not nested braces).
    self_idx = None
    for j in range(struct_end, min(struct_end + 100, len(lines))):
        stripped = lines[j].strip()
        if stripped.startswith("Self {") or stripped.startswith("Self{"):
            self_idx = j
            break

    # Build the result
    result = lines[:insert_before]
    result.extend(preamble.rstrip().split("\n"))
    result.append("")
    result.append("")
    result.extend(lines[insert_before:last_field + 1])
    result.extend(fields)

    if self_idx is not None:
        # Find the matching closing } for Self {
        # Simple approach: find the line after self_idx that is just "}"
        # at the same indentation as the Self keyword
        self_indent = len(lines[self_idx]) - len(lines[self_idx].lstrip())
        self_close = None
        for j in range(self_idx + 1, min(self_idx + 50, len(lines))):
            stripped = lines[j].strip()
            line_indent = len(lines[j]) - len(lines[j].lstrip())
            if stripped == "}" and line_indent == self_indent:
                self_close = j
                break

        if self_close is not None:
            ctor_fields = [
                "            phase: CognitivePhase::default(),",
                "            active_strategy: None,",
                "            conformance_passed: false,",
                "            repair_attempt_count: 0,",
                "            last_conformance_result: None,",
                "            evidence_log: EvidenceLog::default(),",
            ]
            # result currently has lines up through last_field + fields
            # remaining is lines[last_field+1:]
            remaining = lines[last_field + 1:]
            # Find Self { in remaining
            rel_self = self_idx - (last_field + 1)
            rel_close = self_close - (last_field + 1)
            result.extend(remaining[:rel_close])
            result.extend(ctor_fields)
            result.extend(remaining[rel_close:])
        else:
            print("WARNING: could not find Self closing brace; constructor not updated")
            result.extend(lines[last_field + 1:])
    else:
        print("WARNING: no Self { constructor found; may need manual init")
        result.extend(lines[last_field + 1:])

    bak = f"{SESSION}.bak.{int(time.time())}"
    shutil.copy(SESSION, bak)
    open(SESSION, "w").write("\n".join(result))
    print("added CognitivePhase + EvidenceLog + 6 fields + constructor init")
    print(f"backup at {bak}")
    print(f"running: {' '.join(CHECK)}")

    r = subprocess.run(CHECK, capture_output=True, text=True)
    if r.returncode != 0:
        print(r.stderr[-4000:] if r.stderr else r.stdout[-4000:])
        shutil.copy(bak, SESSION)
        print("cargo check FAILED; reverted")
        return 2
    print("cargo check OK")
    return 0

sys.exit(main())
