#!/usr/bin/env python3
"""Combined gate for generated test_vision_unit.py files.

PASS requires BOTH:
  1. at least --min-tests real `def test_*` functions (default 61, i.e. >60)
  2. every HARD symbol is covered by a test that references it, calls a _ref_*
     helper, and compares with allclose / assert_close.
SOFT symbols only warn.

Also flags _ref_ helpers that never read module params and .zero_() tautologies.

Usage:
  python3 check_ref_coverage.py [--min-tests N] [--feedback] FILE_OR_DIR [...]
Dirs are searched recursively for *test_vision_unit*.py.
--feedback prints a one-paragraph repair instruction for the coder on failure.
Exit: 0 pass, 1 gate failed, 2 usage/parse error.
"""
from __future__ import annotations

import ast
import sys
from pathlib import Path

# symbol -> names/attributes that count as touching it
REQUIRED = {
    "RGBPatchEmbedding": {"RGBPatchEmbedding", "patch_embedding"},
    "SpatialMerger2x2": {"SpatialMerger2x2", "spatial_merger"},
    "VisionSelfAttention": {"VisionSelfAttention"},
    "VisionTransformerBlock": {"VisionTransformerBlock"},
    "MultimodalProjector": {"MultimodalProjector", "projector"},
    "DirectPatchImageEncoder": {"DirectPatchImageEncoder", "PatchImageEncoder"},
    "MiniGLMVisionEncoder": {"MiniGLMVisionEncoder", "vision_encoder"},
    "embed_multimodal": {"embed_multimodal"},
}
SOFT = {"DirectPatchImageEncoder", "MiniGLMVisionEncoder", "embed_multimodal"}
CMP = {"allclose", "assert_close", "assert_allclose"}
PARAM_ATTRS = {"weight", "bias", "position", "modality", "gate_proj", "up_proj",
               "down_proj", "qkv", "proj", "downsample", "q_norm", "k_norm"}


def idents(node: ast.AST) -> set[str]:
    out: set[str] = set()
    for n in ast.walk(node):
        if isinstance(n, ast.Name):
            out.add(n.id)
        elif isinstance(n, ast.Attribute):
            out.add(n.attr)
        elif isinstance(n, ast.arg) and n.annotation is not None:
            out |= idents(n.annotation)
        elif isinstance(n, ast.Constant) and isinstance(n.value, str):
            out.add(n.value)
    return out


def called(node: ast.AST) -> set[str]:
    out: set[str] = set()
    for n in ast.walk(node):
        if isinstance(n, ast.Call):
            f = n.func
            out.add(f.id if isinstance(f, ast.Name) else getattr(f, "attr", ""))
    return out


def check(path: Path, min_tests: int) -> tuple[bool, list[str], list[str]]:
    tree = ast.parse(path.read_text())
    funcs = [n for n in tree.body if isinstance(n, ast.FunctionDef)]
    refs = {f.name: f for f in funcs if f.name.startswith("_ref_")}
    tests = [f for f in funcs if f.name.startswith("test_")]
    ref_syms = {n: idents(f) for n, f in refs.items()}
    msgs = [f"{path}: {len(tests)} tests, {len(refs)} _ref_ helpers: {sorted(refs)}"]
    ok = True
    missing: list[str] = []

    if len(tests) < min_tests:
        ok = False
        msgs.append(f"  FAIL  test count {len(tests)} < {min_tests}")

    for name, f in refs.items():
        if not (idents(f) & PARAM_ATTRS):
            msgs.append(f"  WARN  {name} never reads module params; likely not independent")

    covered: dict[str, list[str]] = {s: [] for s in REQUIRED}
    for t in tests:
        ids, calls = idents(t), called(t)
        used = {c for c in calls if c in refs}
        if not used or not (calls & CMP):
            continue
        visible = set(ids)
        for r in used:
            visible |= ref_syms[r]
        for sym, aliases in REQUIRED.items():
            if visible & aliases:
                covered[sym].append(t.name)

    for sym, ts in covered.items():
        tag = "soft" if sym in SOFT else "HARD"
        if ts:
            msgs.append(f"  OK    {sym:26s} [{tag}] <- {', '.join(ts[:3])}{' ...' if len(ts) > 3 else ''}")
        elif sym in SOFT:
            msgs.append(f"  WARN  {sym:26s} [soft] no _ref_+allclose test")
        else:
            ok = False
            missing.append(sym)
            msgs.append(f"  MISS  {sym:26s} [HARD] no test pairs it with a _ref_ call + allclose")

    for t in tests:
        if any(isinstance(n, ast.Call) and getattr(n.func, "attr", "") == "zero_" for n in ast.walk(t)):
            msgs.append(f"  WARN  {t.name} uses .zero_() (tautology risk)")

    msgs.append(f"  => {'PASS' if ok else 'FAIL'}")
    fb: list[str] = []
    if len(tests) < min_tests:
        fb.append(f"write at least {min_tests} focused tests (currently {len(tests)})")
    if missing:
        fb.append(
            "add a _ref_* helper per symbol, re-deriving the math with explicit loops/matmul from "
            "the module's actual weights (no torch.randn weights, no .zero_()), and a test that "
            "compares module output to it with torch.allclose, for: " + ", ".join(missing)
        )
    return ok, msgs, fb


def main(argv: list[str]) -> int:
    min_tests, feedback, paths = 61, False, []
    it = iter(argv)
    for a in it:
        if a == "--min-tests":
            min_tests = int(next(it))
        elif a == "--feedback":
            feedback = True
        else:
            paths.append(a)
    if not paths:
        print(__doc__)
        return 2
    files: list[Path] = []
    for a in paths:
        p = Path(a).expanduser()
        files += sorted(p.rglob("*test_vision_unit*.py")) if p.is_dir() else [p]
    if not files:
        print("no files found")
        return 2
    rc = 0
    for f in files:
        try:
            ok, msgs, fb = check(f, min_tests)
        except (OSError, SyntaxError) as e:
            print(f"{f}: ERROR {e}")
            rc = 2
            continue
        print("\n".join(msgs))
        if not ok:
            rc = rc or 1
            if feedback and fb:
                print("  REPAIR: " + "; ".join(fb) + ".")
    return rc


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
