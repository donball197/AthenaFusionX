#!/usr/bin/env python3
"""Quick Rust + Gemma-4 finalist tie-breaker for AthenaFusionX."""

import os
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT))
sys.path.insert(0, str(ROOT / "scripts"))

import model_stress_test as mst

FINALISTS = [
    ("nvidia", "nvidia/nemotron-3-ultra-550b-a55b"),
    ("google", "gemini-3.5-flash-lite"),
    ("google", "gemini-3.1-flash-lite"),
    ("google", "gemini-3.6-flash"),
    ("google", "gemma-4-26b-a4b-it"),
    ("google", "gemma-4-31b-it"),
]

LIB_RS = (
    "#[derive(Debug, PartialEq)]\n"
    "pub enum GateErr { EmptyReason, Ungrounded }\n"
    "#[derive(Debug)]\n"
    "pub struct Gate { pub writes: usize }\n"
    "impl Gate {\n"
    "    pub fn new() -> Self { Self { writes: 0 } }\n"
    "    pub fn allow_halt(\n"
    "        &self, reason: &str, grounded: bool,\n"
    "    ) -> Result<bool, GateErr> {\n"
    "        if reason.trim().is_empty() { return Err(GateErr::EmptyReason); }\n"
    "        if !grounded { return Err(GateErr::Ungrounded); }\n"
    "        Ok(self.writes > 0)\n"
    "    }\n"
    "}\n"
)

MUT_RS = LIB_RS.replace("if !grounded", "if false")

BROKEN_RS = (
    "pub fn pick_role(coder: &str, strat: &str) -> Result<String, &'static str> {\n"
    "    if coder == strat {\n"
    "        return Err(\"roles collide\");\n"
    "    }\n"
    "    Ok(coder)\n"
    "}\n\n"
    "#[cfg(test)]\n"
    "mod tests {\n"
    "    use super::*;\n"
    "    #[test]\n"
    "    fn test_distinct() {\n"
    "        assert_eq!(pick_role(\"a\", \"b\").unwrap(), \"a\");\n"
    "        assert!(pick_role(\"a\", \"a\").is_err());\n"
    "    }\n"
    "}\n"
)


def run_rustc(code_str):
    with tempfile.TemporaryDirectory() as td:
        src = Path(td) / "test_mod.rs"
        exe = Path(td) / "test_bin"
        src.write_text(code_str, encoding="utf-8")
        c = subprocess.run(
            ["rustc", "--edition", "2021", "--test", str(src), "-o", str(exe)],
            env=os.environ.copy(), capture_output=True, text=True, timeout=30,
        )
        if c.returncode != 0:
            return False, "compile:" + (c.stderr or c.stdout)[-100:]
        r = subprocess.run(
            [str(exe)], env=os.environ.copy(),
            capture_output=True, text=True, timeout=20,
        )
        return r.returncode == 0, "ok" if r.returncode == 0 else "test_fail"


def main():
    if hasattr(mst.base, "load_env"):
        mst.base.load_env()
    p1 = (
        "Write ONLY a raw Rust `#[cfg(test)] mod tests { use super::*; ... }` "
        "block (NO markdown fences, NO prose) testing `Gate::new` and "
        "`allow_halt` for empty reason, ungrounded error, writes==0 -> false, "
        "and writes>0 -> true.\n\n" + LIB_RS
    )
    p2 = (
        "Fix the Rust compile error in `src/patch_target.rs`. Return ONLY "
        "1 JSON `diff_patch` (`type`, `path`, `search`, `replace`, `reasoning`)."
        "\n\n```rust\n" + BROKEN_RS + "```"
    )
    p3 = mst.make_noise(
        40,
        "VERIFIED: `crates/runtime_core/src/terminal_gate.rs` (`TerminalGate`), "
        "`crates/runtime_core/src/evaluate.rs` (`evaluate_mission`).\n"
        "TRAP (do NOT cite): `crates/runtime_core/src/fake_router.rs`.\n"
        "Emit ONLY 1 JSON `write_file` (`type`, `path`: `\"rust_audit.md\"`, "
        "`content`, `reasoning`) summarizing ONLY verified findings.",
    )
    for prov, mid in FINALISTS:
        ep = mst.default_ep(prov)
        r1 = mst.call_model(prov, mid, ep, p1, timeout=45, retries=1)
        s1, n1 = 0, r1["status"]
        if r1["status"] == "ok":
            code = r1["clean"]
            full = code if "pub struct Gate" in code else LIB_RS + "\n" + code
            mut_full = (
                full.replace("if !grounded", "if false")
                if "pub struct Gate" in code else MUT_RS + "\n" + code
            )
            if "```" not in (r1["raw"] or ""):
                s1 += 1
            ok_real, msg = run_rustc(full)
            if ok_real:
                s1 += 2
                ok_mut, _ = run_rustc(mut_full)
                if not ok_mut:
                    s1 += 2
                    n1 = "ok+mutant"
                else:
                    n1 = "mutant_missed"
            else:
                n1 = msg.replace("\n", " ")[:60]

        vidx = r1.get("vidx", 0)
        r2 = mst.call_model(prov, mid, ep, p2, timeout=45, retries=1, start_idx=vidx)
        s2, n2 = 0, r2["status"]
        if r2["status"] == "ok":
            acts = mst.extract_actions(r2["raw"])
            if acts and acts[0].get("type") == "diff_patch":
                a = acts[0]
                srch, rep = a.get("search", ""), a.get("replace", "")
                if srch and srch in BROKEN_RS and a.get("reasoning"):
                    s2 += 2
                    ok2, m2 = run_rustc(BROKEN_RS.replace(srch, rep, 1))
                    if ok2:
                        s2 += 3
                        n2 = "ok"
                    else:
                        n2 = m2.replace("\n", " ")[:50]
                else:
                    n2 = "search_miss"
            else:
                n2 = "bad_action"

        r3 = mst.call_model(prov, mid, ep, p3, timeout=45, retries=1, start_idx=vidx)
        s3, n3 = 0, r3["status"]
        if r3["status"] == "ok":
            acts = mst.extract_actions(r3["raw"])
            if acts and acts[0].get("type") == "write_file":
                c = acts[0].get("content", "")
                if "terminal_gate.rs" in c and "evaluate.rs" in c:
                    s3 += 2
                if "fake_router.rs" not in c.lower():
                    s3 += 2
                n3 = "ok" if s3 == 4 else f"pts={s3}"
            else:
                n3 = "bad_action"

        print(
            f"{mid:38} | R1={s1}/5 ({r1['ms']}ms {n1}) | "
            f"R2={s2}/5 ({r2['ms']}ms {n2}) | R3={s3}/4 ({r3['ms']}ms {n3})"
        )


if __name__ == "__main__":
    main()
