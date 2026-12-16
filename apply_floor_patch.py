#!/usr/bin/env python3
"""Skip the PROGRESS FLOOR when the evidence is a [HALT] that admits failure.

Run from repo root:  python3 apply_floor_patch.py
Backs up to .patch_backups/<ts>_floor/. Aborts unless the anchor matches exactly once.
"""
import shutil
import sys
import time
from pathlib import Path

TARGET = Path("crates/runtime_core/src/cortical_loop/evaluate.rs")

ANCHOR = '''                    if after < before && eval.confidence_modifier < 0.10 && !is_no_match_search {
'''

REPLACEMENT = '''                    // A halt that admits an unmet criterion / gate refusal reaches
                    // `after < before` only because HaltDelivered itself became satisfied.
                    // That is not progress; do not floor its (negative) modifier.
                    let halt_admits_failure = ev_trim.starts_with("[HALT]") && {
                        let l = ev_trim.to_ascii_lowercase();
                        [
                            "not met",
                            "unmet",
                            "not satisfied",
                            "refused",
                            "refusal",
                            "could not",
                            "unable to",
                            "cannot ",
                            "incomplete",
                            "no command output",
                        ]
                        .iter()
                        .any(|m| l.contains(m))
                    };
                    if after < before
                        && eval.confidence_modifier < 0.10
                        && !is_no_match_search
                        && !halt_admits_failure
                    {
'''


def main() -> int:
    if not TARGET.exists():
        print(f"missing {TARGET}; run from repo root")
        return 2
    src = TARGET.read_text()
    if "halt_admits_failure" in src:
        print("already patched")
        return 0
    n = src.count(ANCHOR)
    if n != 1:
        print(f"anchor matched {n} times (need exactly 1); nothing changed")
        return 2
    backup = Path(".patch_backups") / (time.strftime("%Y%m%d_%H%M%S") + "_floor") / TARGET
    backup.parent.mkdir(parents=True, exist_ok=True)
    shutil.copy2(TARGET, backup)
    TARGET.write_text(src.replace(ANCHOR, REPLACEMENT))
    print(f"patched {TARGET}\nbackup  {backup}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
