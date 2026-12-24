#!/usr/bin/env python3
"""Rank refactor candidates in a Rust workspace. Read-only.

Usage: python3 find_refactor.py [repo_root] [--top N]
"""
import re
import sys
from collections import defaultdict
from pathlib import Path

args = sys.argv[1:]
TOP = 15
if "--top" in args:
    i = args.index("--top")
    TOP = int(args[i + 1])
    del args[i:i + 2]
ROOT = Path(args[0] if args else ".").resolve()

# Comments, raw strings, strings and char literals: blanked before brace counting.
NOISE = re.compile(
    r'//[^\n]*|/\*.*?\*/|\bb?r(#*)".*?"\1|b?"(?:\\.|[^"\\])*"'
    r"|b?'(?:\\[^']+|[^\\'\n])'", re.S)
FN = re.compile(r"\bfn\s+(\w+)")
TEST_MOD = re.compile(r"#\[cfg\(test\)\]\s*(?:#\[[^\]]*\]\s*)*(?:pub\s+)?mod\s+\w+\s*\{")
MARKER = re.compile(r'"\[([A-Z][A-Z_]{3,})\]')


def blank(m):
    return re.sub(r"[^\n]", " ", m.group(0))


def block_end(code, start):
    """Index of the brace closing the first block at/after start, else None."""
    depth = nest = 0
    for i in range(start, len(code)):
        c = code[i]
        if depth == 0:
            if c in "([":
                nest += 1
            elif c in ")]":
                nest -= 1
            elif c == ";" and nest == 0:
                return None  # declaration without a body
        if c == "{":
            depth += 1
        elif c == "}":
            depth -= 1
            if depth == 0:
                return i
    return None


files, funcs, clutter = [], [], []
markers = defaultdict(set)
for top in ("crates", "bins", "apps", "algorithms"):
    for p in (ROOT / top).rglob("*"):
        if not p.is_file() or "target" in p.parts:
            continue
        rel = str(p.relative_to(ROOT))
        if ".bak" in p.name or ".pre" in p.name or p.name.endswith(".orig"):
            clutter.append(rel)
            continue
        if p.suffix != ".rs" or "tests" in p.parts or p.stem.endswith("tests"):
            continue
        src = p.read_text(errors="replace")
        code = NOISE.sub(blank, src)
        # Remove inline test modules so only production code is measured.
        while (m := TEST_MOD.search(code)):
            end = block_end(code, m.start())
            end = len(code) - 1 if end is None else end
            cut = lambda s: s[:m.start()] + re.sub(r"[^\n]", "", s[m.start():end + 1]) + s[end + 1:]
            src, code = cut(src), cut(code)
        lines = sum(1 for l in code.splitlines() if l.strip())
        files.append((lines, rel))
        for f in FN.finditer(code):
            end = block_end(code, f.end())
            if end is not None:
                line = code.count("\n", 0, f.start()) + 1
                funcs.append((code.count("\n", f.start(), end) + 1, f.group(1), f"{rel}:{line}"))
        for name in MARKER.findall(src):
            markers[name].add(rel)

if not files:
    sys.exit(f"No Rust files found under {ROOT}")

print(f"\n== Largest files (non-test code lines), {len(files)} scanned ==")
for n, rel in sorted(files, reverse=True)[:TOP]:
    print(f"{n:6}  {rel}")

long_fns = sorted((f for f in funcs if f[0] > 100), reverse=True)
print(f"\n== Longest functions ({len(long_fns)} over 100 lines) ==")
for n, name, where in long_fns[:TOP]:
    print(f"{n:6}  {name}  {where}")

print("\n== Evidence markers spelled out as literals in the most files ==")
for name, where in sorted(markers.items(), key=lambda kv: -len(kv[1]))[:TOP]:
    if len(where) > 2:
        print(f"{len(where):6}  [{name}]")

print(f"\n== Backup/leftover files in source dirs: {len(clutter)} ==")
for rel in sorted(clutter)[:TOP]:
    print(f"        {rel}")
