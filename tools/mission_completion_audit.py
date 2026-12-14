#!/usr/bin/env python3
"""Read-only mission-completion architecture scanner for AthenaFusionX."""

from pathlib import Path
import re
import sys

ROOT = Path(__file__).resolve().parents[1]
SOURCE_ROOTS = [
    ROOT / "crates/runtime_core/src",
    ROOT / "crates/runtime_core/tests",
]

MAX_FILES = 55
MAX_MATCHES_PER_FILE = 12
MAX_OUTPUT = 24000

PATTERNS = {
    "COMPLETION AUTHORIZATION": re.compile(
        r"mission_completion_authorized|CompletionProposed|"
        r"SubgoalCompletionEngine|completion_authorized|"
        r"completion_proposed|complete_mission|mission_complete",
        re.I,
    ),
    "CONTRACT EVALUATION": re.compile(
        r"ContractEvaluator|evaluate_contract|contract_satisfied|"
        r"contract_status|contract\.conditions|contract\.artifacts",
        re.I,
    ),
    "EVIDENCE STORAGE / MUTATION": re.compile(
        r"local_evidence|typed_evidence|evidence_records|"
        r"push_str|push\(|retain\(|clear\(|truncate\(|"
        r"coverage\.ingest|kept_local",
        re.I,
    ),
    "EVIDENCE VALIDATION / INVALIDATION": re.compile(
        r"WRITE_CONFORMANCE_FAILED|WRITE_OK|DIFF_PATCH_OK|"
        r"WriteMarkerAcquired|write_path_satisfied|"
        r"strip_inherited_lineage|stale|supersed|"
        r"evidence_adapter|assess_read_path",
        re.I,
    ),
    "TERMINAL / HALT / STOP": re.compile(
        r"HALT|halt_gate|halt_claim|terminal_evidence|"
        r"TurnsExhausted|CompletionProposed|"
        r"mission.*complete|complete.*mission",
        re.I,
    ),
    "DAG / NODE STATE": re.compile(
        r"DAG|dag_|node_status|node_state|"
        r"Subgoal|subgoal|dependency|lineage",
        re.I,
    ),
}

TEST_PATTERN = re.compile(
    r"#\[test\]|#\[tokio::test\]|"
    r"fn\s+\w*(?:completion|contract|evidence|halt|terminal|"
    r"dag|subgoal|conformance|write|lineage)\w*",
    re.I,
)

def rust_files():
    found = []
    for base in SOURCE_ROOTS:
        if not base.exists():
            continue
        for path in base.rglob("*.rs"):
            if any(part in {"target", ".git", "backup", "backups"} 
                   for part in path.parts):
                continue
            found.append(path)
    return sorted(set(found))

def emit(text):
    global output_size
    remaining = MAX_OUTPUT - output_size
    if remaining <= 0:
        return False
    chunk = text[:remaining]
    sys.stdout.write(chunk)
    output_size += len(chunk)
    return len(chunk) == len(text)

output_size = 0
files = rust_files()

if not files:
    print("ERROR: No Rust files found under expected source roots.")
    sys.exit(1)

print("=" * 76)
print("ATHENAFUSIONX — READ-ONLY MISSION COMPLETION AUDIT")
print("=" * 76)
print("Repository:", ROOT)
print("Rust files scanned:", len(files))
print("Source roots:")
for root in SOURCE_ROOTS:
    print(" ", root.relative_to(ROOT), "(present)" if root.exists() else "(absent)")

category_counts = {name: 0 for name in PATTERNS}
file_matches = []

for path in files:
    try:
        lines = path.read_text(encoding="utf-8", errors="replace").splitlines()
    except OSError:
        continue

    hits = []
    categories = set()

    for number, line in enumerate(lines, 1):
        for category, pattern in PATTERNS.items():
            if pattern.search(line):
                hits.append((number, category, line.strip()))
                categories.add(category)
                category_counts[category] += 1

    if hits:
        file_matches.append((path, lines, hits, categories))

file_matches.sort(key=lambda item: (-len(item[2]), str(item[0])))

print("\n" + "=" * 76)
print("MATCH COUNTS")
print("=" * 76)
for category, count in category_counts.items():
    print("{:<38} {:>7}".format(category, count))
print("Files with relevant matches:", len(file_matches))

print("\n" + "=" * 76)
print("HIGHEST-DENSITY SOURCE LOCATIONS")
print("=" * 76)

for path, lines, hits, categories in file_matches[:MAX_FILES]:
    rel = path.relative_to(ROOT)
    if not emit("\n--- {} ({} matching lines) ---\n".format(rel, len(hits))):
        break

    for category in sorted(categories):
        if not emit("  [{}]\n".format(category)):
            break

    selected = hits[:MAX_MATCHES_PER_FILE]
    for number, category, line in selected:
        rendered = "  L{} [{}] {}\n".format(number, category, line[:240])
        if not emit(rendered):
            break

    if len(hits) > len(selected):
        if not emit("  ... {} additional matches omitted for this file\n".format(
            len(hits) - len(selected)
        )):
            break

print("\n" + "=" * 76)
print("FOCUSED TEST LOCATIONS")
print("=" * 76)

test_count = 0
for path in files:
    try:
        lines = path.read_text(encoding="utf-8", errors="replace").splitlines()
    except OSError:
        continue

    for number, line in enumerate(lines, 1):
        if TEST_PATTERN.search(line):
            rel = path.relative_to(ROOT)
            if not emit("{}:{}: {}\n".format(rel, number, line.strip()[:220])):
                break
            test_count += 1
            if test_count >= 180:
                emit("... test listing capped at 180 matches\n")
                break
    if test_count >= 180 or output_size >= MAX_OUTPUT:
        break

print("\n" + "=" * 76)
print("AUDIT LIMITATIONS")
print("=" * 76)
print("This is a static text scan, not a compiler, call-graph, or runtime proof.")
print("A match does not establish that a path executes or authorizes completion.")
print("Absence of a match does not establish absence of behavior.")
print("Output is bounded; inspect named source locations for full control flow.")
print("No repository source files were modified by this scanner.")
print("END OF AUDIT")
