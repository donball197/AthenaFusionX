#!/usr/bin/env python3
"""Evidence-first AthenaFusionX vision mission harness.

Usage:
  python3 tools/verify_vision_mission.py prepare
  # Run the mission with ./nexus.sh, then:
  python3 tools/verify_vision_mission.py verify

Existing generated tests and logs are archived, never discarded.
This script does not modify Rust or vision.py source files.
"""

from pathlib import Path
from datetime import datetime
import json
import shutil
import subprocess
import sys

ROOT = Path("/root/AthenaFusionX")
TEST_FILE = Path(
    "glm-5.3-flash-from-scratch/tests/test_vision_unit.py"
)
MISSION_LOGS = [
    Path("mission.log"),
    Path("daemon.log"),
    Path("mission_run.log"),
]

EXPECTED = {
    "crates/runtime_core/src/cortical/critic_filter.rs": [
        ("edit_repeat", "edit_repeat"),
        ("LOOP_VETO Identical", r"\[LOOP_VETO\]\s+Identical\b"),
    ],
    "crates/runtime_core/src/executor.rs": [
        ("orig_indent", "orig_indent"),
        ("best_match", "best_match"),
    ],
    "crates/runtime_core/src/cortical_loop/strategize.rs": [
        ("stuck_forced_reread_target", "stuck_forced_reread_target"),
    ],
    "crates/runtime_core/src/cortical_loop/evaluate.rs": [
        ("ACTION FAILED", "ACTION FAILED"),
    ],
}


def report(ok, message):
    print(f"[{'PASS' if ok else 'FAIL'}] {message}")
    return ok


def run(args, label):
    print(f"\n===== {label} =====")
    print("+", " ".join(map(str, args)))
    result = subprocess.run(
        list(map(str, args)),
        cwd=ROOT,
        text=True,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
    )
    output = result.stdout or ""
    print(output[-12000:])
    report(result.returncode == 0, f"{label} exit code: {result.returncode}")
    return result.returncode == 0


def check_engine_anchors():
    print("\n===== ENGINE PATCH ANCHORS =====")
    failures = 0

    for relative, checks in EXPECTED.items():
        path = ROOT / relative

        if not path.is_file():
            report(False, f"Missing file: {relative}")
            failures += 1
            continue

        source = path.read_text(encoding="utf-8", errors="replace")

        for label, pattern in checks:
            import re
            found = re.search(pattern, source) is not None
            if not report(found, f"{relative}: {label}"):
                failures += 1

    return failures == 0


def runtime_core_package():
    result = subprocess.run(
        [
            "cargo", "+nightly", "metadata",
            "--no-deps", "--format-version", "1",
        ],
        cwd=ROOT,
        text=True,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
    )

    if result.returncode != 0:
        print(result.stdout)
        return None

    try:
        metadata = json.loads(result.stdout)
    except json.JSONDecodeError:
        print("Could not parse cargo metadata.")
        return None

    for package in metadata.get("packages", []):
        manifest = Path(package["manifest_path"])
        if manifest.as_posix().endswith(
            "/crates/runtime_core/Cargo.toml"
        ):
            return package["name"]

    return None


def archive_existing_artifacts():
    stamp = datetime.now().strftime("%Y%m%d_%H%M%S")
    backup_dir = ROOT / ".athena_vision_audit_backups" / stamp
    targets = [TEST_FILE, *MISSION_LOGS]
    existing = [p for p in targets if (ROOT / p).exists()]

    if not existing:
        print("\nNo previous mission artifacts to archive.")
        return True

    backup_dir.mkdir(parents=True, exist_ok=False)
    print(f"\nArchiving previous artifacts to: {backup_dir}")

    for relative in existing:
        source = ROOT / relative
        destination = backup_dir / relative
        destination.parent.mkdir(parents=True, exist_ok=True)

        try:
            shutil.copy2(source, destination)
            if relative == TEST_FILE or relative in MISSION_LOGS:
                source.unlink()
        except Exception as exc:
            print(f"[FAIL] Could not archive {relative}: {exc}")
            print(f"[INFO] Backup directory retained: {backup_dir}")
            return False

        print(f"[ARCHIVED] {relative}")

    return True


def prepare():
    print("ATHENAFUSIONX VISION MISSION — PREPARE")
    print(f"Repository: {ROOT}")

    if not ROOT.is_dir():
        return 1

    if not check_engine_anchors():
        print("\nSTOP: required engine anchors are missing.")
        print("Do not launch the mission using this harness.")
        return 1

    if not run(
        ["cargo", "+nightly", "check", "--workspace", "-j", "1"],
        "WORKSPACE CARGO CHECK",
    ):
        return 1

    package = runtime_core_package()
    if not package:
        print("[FAIL] Could not identify the runtime_core Cargo package.")
        return 1

    if not run(
        [
            "cargo", "+nightly", "test",
            "-p", package, "--lib", "-j", "1",
        ],
        "RUNTIME_CORE LIBRARY TESTS",
    ):
        return 1

    if not archive_existing_artifacts():
        return 1

    print("\nPRE-MISSION CHECKS PASSED")
    print("Previous test/log artifacts were archived.")
    print("Next: launch the mission and capture its output:")
    print("./nexus.sh 2>&1 | tee mission_run.log")
    print("After the mission exits, run:")
    print("python3 tools/verify_vision_mission.py verify")
    return 0


def verify():
    print("ATHENAFUSIONX VISION MISSION — VERIFY")
    print(f"Repository: {ROOT}")

    test_path = ROOT / TEST_FILE
    if not test_path.is_file():
        print(f"[FAIL] Mission did not create {TEST_FILE}")
        return 1

    source = test_path.read_text(encoding="utf-8", errors="replace")
    if not source.strip():
        print("[FAIL] Generated test file is empty.")
        return 1

    if "def test_" not in source and "class Test" not in source:
        print("[FAIL] No recognizable pytest test functions/classes found.")
        return 1

    print(f"[PASS] Generated test file exists: {TEST_FILE}")
    print(f"[INFO] Generated file size: {len(source)} characters")

    if not run(
        ["python3", "-m", "py_compile", str(TEST_FILE)],
        "PYTHON SYNTAX COMPILATION",
    ):
        return 1

    if not run(
        ["python3", "-m", "pytest", "-v", str(TEST_FILE)],
        "GENERATED VISION UNIT TESTS",
    ):
        print("\nMISSION VERIFICATION FAILED: pytest returned nonzero.")
        return 1

    mission_log = ROOT / "mission_run.log"
    if mission_log.is_file():
        log_text = mission_log.read_text(
            encoding="utf-8", errors="replace"
        )
        fault_markers = [
            "PARSE_FAULT",
            "[WRITE_CONFORMANCE_FAILED]",
            "[WRITE_TRUNCATION]",
        ]
        found = [marker for marker in fault_markers if marker in log_text]

        if found:
            print("[WARN] Mission log contains diagnostic markers:")
            for marker in found:
                print(f"  {marker}")
            print("Review these markers; pytest success alone does not")
            print("prove that the mission followed the intended workflow.")
        else:
            print("[PASS] No configured fault markers found in mission log.")
    else:
        print("[WARN] mission_run.log is absent; mission trace not checked.")

    print("\nGENERATED TEST FILE PASSED PYTHON COMPILATION AND PYTEST.")
    print("This does not yet establish mutation-test coverage.")
    return 0


def main():
    if len(sys.argv) != 2 or sys.argv[1] not in {"prepare", "verify"}:
        print(__doc__)
        return 2

    if not ROOT.is_dir():
        print(f"[FAIL] Repository not found: {ROOT}")
        return 1

    if sys.argv[1] == "prepare":
        return prepare()

    return verify()


if __name__ == "__main__":
    sys.exit(main())
