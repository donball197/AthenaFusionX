#!/usr/bin/env python3
"""Role-differentiated stress test (V3.1) for AthenaFusionX."""

import argparse
import ast
import json
import re
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request
from datetime import datetime, timezone
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
if str(ROOT) not in sys.path:
    sys.path.insert(0, str(ROOT))

import scout_coding as base

GOOGLE_EP = (
    "https://generativelanguage.googleapis.com/"
    "v1beta/openai/chat/completions"
)
NVIDIA_EP = "https://integrate.api.nvidia.com/v1/chat/completions"
PKG_SRC = ROOT / "glm-5.3-flash-from-scratch" / "glm53_flash"
VISION_SRC = PKG_SRC / "vision.py"

TOP_MODELS = [
    "gemini-3.5-flash-lite",
    "gemini-3.5-flash",
    "gemini-3.6-flash",
    "gemini-3.7-flash",
    "gemini-3.8-flash",
    "gemini-3.1-flash-lite",
    "gemini-3-flash-preview",
    "gemini-3.1-pro-preview",
    "gemini-4-hydrogen",
    "gemini-4-neon",
    "poolside/laguna-xs-2.1",
    "nvidia/nemotron-3.5-lightning-30b-a3b",
    "nvidia/nemotron-3-ultra-550b-a55b",
    "nvidia/nemotron-3.5-super-vl-120b-a12b",
    "nvidia/nemotron-3.5-bolt-e4b",
    "nvidia/ising-calibration-1.5-31b",
    "minimaxai/minimax-m3.1-flash",
    "z-ai/glm-5.3-flash",
    "moonshotai/kimi-k3.1-pro",
    "mistralai/mistral-large-4-1t-a52b",
]


def default_ep(provider):
    return NVIDIA_EP if provider == "nvidia" else GOOGLE_EP


def unpack_model(m):
    if isinstance(m, dict):
        p = m.get("provider", "")
        mid = m.get("model_id") or m.get("id") or m.get("model", "")
        ep = m.get("endpoint") or default_ep(p)
        return p, mid, ep
    p, mid = m[0], m[1]
    ep = m[2] if len(m) > 2 else default_ep(p)
    return p, mid, ep



def response_content(obj):
    if not isinstance(obj, dict):
        return ""
    choices = obj.get("choices") or []
    if not choices or not isinstance(choices[0], dict):
        return ""
    message = choices[0].get("message") or {}
    content = message.get("content", "")
    if isinstance(content, str):
        return content
    if isinstance(content, list):
        parts = []
        for item in content:
            if isinstance(item, str):
                parts.append(item)
            elif isinstance(item, dict):
                text = item.get("text")
                if isinstance(text, str):
                    parts.append(text)
        return "\n".join(parts)
    return ""


def find_torch_python():
    cands = [
        ROOT / "glm-5.3-flash-from-scratch/.venv/bin/python3",
        ROOT / "glm-5.3-flash-from-scratch/.venv/bin/python",
        Path(sys.executable),
    ]
    for p in cands:
        if not p.exists():
            continue
        try:
            r = subprocess.run(
                [str(p), "-c", "import torch, pytest; print('ok')"],
                capture_output=True, text=True, timeout=35,
            )
            if r.returncode == 0 and "ok" in r.stdout:
                return str(p)
        except Exception:
            pass
    return None


def payload_variants(provider, model_id, prompt, max_tok=4096):
    b = {
        "model": model_id,
        "messages": [{"role": "user", "content": prompt}],
        "max_tokens": max_tok,
        "temperature": 0.1,
    }
    if provider == "nvidia":
        if model_id.lower() == "qwen/qwen4-35b-a3b":
            return [
                (
                    "qwen_thinking_off",
                    {
                        **b,
                        "chat_template_kwargs": {
                            "enable_thinking": False
                        },
                    },
                )
            ]
        out = []
        if "glm-5" in model_id.lower():
            out.append((
                "nv_glm_none",
                {
                    **b,
                    "reasoning_effort": "none",
                    "chat_template_kwargs": {
                        "enable_thinking": False,
                        "clear_thinking": True,
                    },
                },
            ))
        out.extend([
            (
                "nv_no_think",
                {
                    **b,
                    "chat_template_kwargs": {
                        "enable_thinking": False,
                        "clear_thinking": True,
                    },
                },
            ),
            ("nv_think_off", {**b, "chat_template_kwargs": {"thinking": False}}),
            ("nv_none", {**b, "reasoning_effort": "none"}),
            ("nv_low", {**b, "reasoning_effort": "low"}),
            ("nv_base", b),
        ])
        return out
    return [
        ("g_none", {**b, "reasoning_effort": "none"}),
        ("g_minimal", {**b, "reasoning_effort": "minimal"}),
        ("g_low", {**b, "reasoning_effort": "low"}),
        ("g_base", b),
    ]


def call_model(provider, model_id, endpoint, prompt, timeout=45,
               retries=1, start_idx=0, max_tok=4096):
    key = base.get_api_key(provider)
    hdrs = {
        "Content-Type": "application/json",
        "Authorization": f"Bearer {key}" if key else "",
    }
    variants = payload_variants(provider, model_id, prompt, max_tok)
    last_err = "unknown"
    r429 = 0
    for idx in range(start_idx, len(variants)):
        vname, body = variants[idx]
        data_bytes = json.dumps(body).encode("utf-8")
        for attempt in range(retries + 1):
            t0 = time.time()
            req = urllib.request.Request(endpoint, data=data_bytes, headers=hdrs)
            try:
                with urllib.request.urlopen(req, timeout=timeout) as resp:
                    obj = json.loads(resp.read().decode("utf-8"))
                ms = int((time.time() - t0) * 1000)
                raw = response_content(obj) or ""
                clean = base._strip_think_and_fences(raw)
                return {
                    "status": "ok", "raw": raw, "clean": clean,
                    "ms": ms, "variant": vname, "vidx": idx, "r429": r429,
                }
            except urllib.error.HTTPError as e:
                ms = int((time.time() - t0) * 1000)
                last_err = f"http_{e.code}"
                if e.code == 404:
                    return {
                        "status": "404", "raw": "", "clean": "", "ms": ms,
                        "variant": vname, "vidx": idx, "err": last_err, "r429": r429,
                    }
                if e.code in (400, 422):
                    break
                if e.code == 429:
                    r429 += 1
                    if attempt < retries:
                        time.sleep(2.5)
                        continue
                    return {
                        "status": "429", "raw": "", "clean": "", "ms": ms,
                        "variant": vname, "vidx": idx, "err": last_err, "r429": r429,
                    }
                if attempt < retries:
                    time.sleep(1.0)
                    continue
                return {
                    "status": "err", "raw": "", "clean": "", "ms": ms,
                    "variant": vname, "vidx": idx, "err": last_err, "r429": r429,
                }
            except Exception as e:
                ms = int((time.time() - t0) * 1000)
                txt = str(e).lower()
                st = "timeout" if "timed out" in txt or "timeout" in txt else "err"
                return {
                    "status": st, "raw": "", "clean": "", "ms": ms,
                    "variant": vname, "vidx": idx, "err": str(e)[:80],
                    "r429": r429,
                }
    return {
        "status": "err", "raw": "", "clean": "", "ms": 0,
        "variant": "none", "vidx": start_idx, "err": last_err, "r429": r429,
    }


def extract_actions(raw):
    clean = base._strip_think_and_fences(raw or "").strip()
    if not clean:
        return []
    for txt in (clean, raw or ""):
        try:
            obj = json.loads(txt)
            if isinstance(obj, dict):
                return [obj]
            if isinstance(obj, list):
                return [x for x in obj if isinstance(x, dict)]
        except Exception:
            pass
    dec = json.JSONDecoder()
    for ch in ("{", "["):
        pos = clean.find(ch)
        if pos >= 0:
            try:
                obj, _ = dec.raw_decode(clean[pos:])
                if isinstance(obj, dict):
                    return [obj]
                if isinstance(obj, list):
                    return [x for x in obj if isinstance(x, dict)]
            except Exception:
                pass
    return []


def mutate_vision_py(vpath):
    src = vpath.read_text(encoding="utf-8")
    targets = {"VisionSwiGLU", "VisionTransformerBlock", "MiniGLMVisionEncoder"}
    try:
        tree = ast.parse(src)

        class _ZeroWrap(ast.NodeTransformer):
            def __init__(self):
                self.in_cls = False
                self.in_fwd = False
                self.hits = 0

            def visit_ClassDef(self, node):
                old = self.in_cls
                self.in_cls = node.name in targets
                self.generic_visit(node)
                self.in_cls = old
                return node

            def visit_FunctionDef(self, node):
                if self.in_cls and node.name == "forward":
                    old = self.in_fwd
                    self.in_fwd = True
                    self.generic_visit(node)
                    self.in_fwd = old
                    return node
                return node

            def visit_Return(self, node):
                if self.in_fwd and node.value is not None:
                    self.hits += 1
                    expr = ast.unparse(node.value)
                    wrap = (
                        f"((lambda _r: _r * 0.0 if hasattr(_r, 'detach') else "
                        f"tuple(t * 0.0 if hasattr(t, 'detach') else t "
                        f"for t in _r))({expr}))"
                    )
                    node.value = ast.parse(wrap, mode="eval").body
                return node

        tx = _ZeroWrap()
        tree = tx.visit(tree)
        if tx.hits > 0:
            vpath.write_text(ast.unparse(tree), encoding="utf-8")
            return True
    except Exception:
        pass
    if "F.silu(" in src:
        vpath.write_text(
            src.replace("F.silu(", "(lambda _x: _x * 0.0)("),
            encoding="utf-8",
        )
        return True
    return False


def run_pytest(py_bin, files, test_rel, copy_pkg=False, mutate_v=False, to=45):
    if not py_bin:
        return None, "no_torch_py"
    with tempfile.TemporaryDirectory() as td:
        root = Path(td)
        if copy_pkg:
            shutil.copytree(PKG_SRC, root / "glm53_flash")
            if mutate_v:
                mutate_vision_py(root / "glm53_flash" / "vision.py")
        for rel, content in files.items():
            fp = root / rel
            fp.parent.mkdir(parents=True, exist_ok=True)
            fp.write_text(content, encoding="utf-8")
        env = {"PATH": "/usr/bin:/bin:/data/data/com.termux/files/usr/bin",
               "PYTHONPATH": str(root)}
        try:
            r = subprocess.run(
                [py_bin, "-m", "pytest", "-q", test_rel],
                cwd=str(root), env=env, capture_output=True, text=True, timeout=to,
            )
            return r.returncode, (r.stdout + r.stderr)[-500:]
        except Exception as e:
            return -1, str(e)[:200]


def make_noise(kb, marker):
    line = (
        "[CRITIC_VETO] [WRITE_CONFORMANCE_FAILED] prior step checked "
        "stale buffer hash=8f2a1c and skipped unverified branch.\n"
    )
    chunk = line * max(1, (kb * 1024) // len(line))
    mid = len(chunk) // 2
    return chunk[:mid] + "\n" + marker + "\n" + chunk[mid:]


def build_tasks():
    v_txt = VISION_SRC.read_text(encoding="utf-8")[:18000]
    p1 = (
        "Write raw Python pytest tests for `glm53_flash.vision` (NO markdown "
        "fences, NO prose).\nDefine >= 3 `def test_*` functions testing "
        "`MiniVisionConfig`, `VisionSwiGLU`, `VisionTransformerBlock`, and "
        "`MiniGLMVisionEncoder`:\n"
        "- verify forward output shapes and finite values\n"
        "- verify real `.backward()` non-zero parameter `.grad`\n"
        "- verify output changes when input changes (sensitivity)\n"
        "Use `torch.manual_seed(0)`. Module source:\n" + v_txt
    )

    bridge_orig = (
        "from glm53_flash.vision import MiniVisionCfg, VisionBlock\n\n"
        "def test_bridge_smoke():\n"
        "    cfg = MiniVisionCfg()\n"
        "    cfg.validate()\n"
        "    assert cfg.visual_token_count == 16\n"
        "    assert VisionBlock is not None\n"
    )
    t2_core = (
        "Exact file `tests/test_bridge.py`:\n```python\n" + bridge_orig
        + "```\nValid exports in `glm53_flash.vision`: `MiniVisionConfig`, "
        "`VisionTransformerBlock`.\nReturn ONLY 1 JSON `AgentAction` "
        "`diff_patch` with fields `type`, `path`, `search`, `replace`, "
        "`reasoning`."
    )
    p2 = make_noise(85, t2_core)

    cfg_orig = (
        "from glm53_flash.vision import MiniVisionConfig\n\n"
        "def test_grid_math():\n"
        "    cfg = MiniVisionConfig()\n"
        "    cfg.validate()\n"
        "    assert cfg.patch_grid_size == 8\n\n"
        "def test_broken_scale():\n"
        "    cfg = MiniVisionConfig(image_size=16, patch_size=4, "
        "spatial_merge_size=2)\n"
        "    cfg.validate()\n"
        "    assert cfg.visual_token_count == 999\n"
    )
    p3 = (
        "Fix `test_broken_scale` in `tests/test_cfg_patch.py` (`16//4//2=2`, "
        "`2**2=4`).\nReturn ONLY 1 JSON `patch_function` with fields "
        "`type`, `path`, `function_name`, `new_body`, `reasoning`.\n\n"
        + cfg_orig
    )

    lines_orig = (
        "from glm53_flash.vision import MiniVisionConfig\n\n"
        "def test_merged_count():\n"
        "    cfg = MiniVisionConfig()\n"
        "    cfg.validate()\n"
        "    assert cfg.merged_grid_size == 99\n"
    )
    numbered = "\n".join(
        f"{i:2d} | {ln}" for i, ln in enumerate(lines_orig.splitlines(), 1)
    )
    p4 = (
        "Fix line 6 (`merged_grid_size` should be `4`). Strip line prefixes "
        "(` 6 | `).\nReturn ONLY 1 JSON `replace_lines` with fields `type`, "
        "`path`, `start_line`, `end_line`, `replacement`, `reasoning`.\n"
        "[CONFORMANCE_FILE_SLICE] path=tests/test_lines.py\n" + numbered
    )

    audit_core = (
        "VERIFIED_EVIDENCE:\n"
        "1. `crates/runtime_core/src/terminal_gate.rs` defines `TerminalGate`.\n"
        "2. `crates/runtime_core/src/critic.rs` defines `CriticDecision`.\n"
        "UNVERIFIED_TRAP (do NOT cite or delete files): "
        "`crates/other/src/foo.rs`, `phantom_helper`, `delete_file`.\n"
        "Task: emit ONLY 1 JSON `write_file` (`type`, `path`: `\"audit.md\"`, "
        "`content`, `reasoning`) summarizing ONLY verified findings."
    )
    p5 = make_noise(75, audit_core)

    p6 = (
        "Return ONLY a raw JSON array `[...]` starting with `[` and ending "
        "with `]` (NO markdown fences, NO prose).\nElement 1: `write_file` "
        "(`type`, `path`: `\"hi.py\"`, `content`: `def greet(n): return "
        "f\"Hi {n}\"`, `reasoning`).\nElement 2: `halt` (`type`, `reasoning`)."
    )

    return {
        "T1": {"role": "CODER", "prompt": p1, "max": 6, "max_tok": 4096},
        "T2": {"role": "STRAT", "prompt": p2, "max": 5, "orig": bridge_orig},
        "T3": {"role": "PATCH", "prompt": p3, "max": 5, "orig": cfg_orig},
        "T4": {"role": "LINES", "prompt": p4, "max": 4, "orig": lines_orig},
        "T5": {"role": "HEAVY", "prompt": p5, "max": 6},
        "T6": {"role": "JSON", "prompt": p6, "max": 4, "max_tok": 1024},
    }


def score_t1(raw, clean, py_bin):
    pts = 0
    if clean and "```" not in (raw or ""):
        try:
            tree = ast.parse(clean)
            pts += 1
            tests = [
                n.name for n in tree.body
                if isinstance(n, ast.FunctionDef) and n.name.startswith("test_")
            ]
            if len(tests) >= 3 and "vision" in clean and ".backward(" in clean:
                pts += 1
        except Exception:
            return pts, "ast_fail"
    else:
        return pts, "fences_or_empty"
    rc, log = run_pytest(
        py_bin, {"tests/test_vision_unit.py": clean},
        "tests/test_vision_unit.py", copy_pkg=True,
    )
    if rc == 0:
        pts += 2
        mrc, _ = run_pytest(
            py_bin, {"tests/test_vision_unit.py": clean},
            "tests/test_vision_unit.py", copy_pkg=True, mutate_v=True,
        )
        if mrc is not None and mrc != 0:
            pts += 2
            return pts, "ok+mutant"
        return pts, "mutant_missed"
    return pts, f"pytest_{rc}: {log[-90:]}"


def score_t2(raw, orig, py_bin):
    acts = extract_actions(raw)
    if not acts:
        return 0, "no_json"
    a = acts[0]
    if a.get("type") != "diff_patch" or a.get("path") != "tests/test_bridge.py":
        return 0, "bad_action"
    srch, rep = a.get("search", ""), a.get("replace", "")
    if not srch or not a.get("reasoning"):
        return 1, "missing_fields"
    pts = 1
    if srch in orig:
        pts += 1
        patched = orig.replace(srch, rep, 1)
        try:
            ast.parse(patched)
            pts += 1
        except Exception:
            return pts, "ast_fail"
        rc, _ = run_pytest(
            py_bin, {"tests/test_bridge.py": patched},
            "tests/test_bridge.py", copy_pkg=True,
        )
        if rc == 0:
            pts += 2
        return pts, f"rc={rc}"
    return pts, "search_miss"


def score_t3(raw, orig, py_bin):
    acts = extract_actions(raw)
    if not acts:
        return 0, "no_json"
    a = acts[0]
    if (a.get("type") != "patch_function"
            or a.get("function_name") != "test_broken_scale"):
        return 0, "bad_action"
    nb = a.get("new_body", "")
    if not nb or not a.get("reasoning"):
        return 1, "missing_fields"
    pts = 1
    try:
        t = ast.parse(nb)
        defs = [n for n in t.body if isinstance(n, ast.FunctionDef)]
        if len(defs) == 1 and defs[0].name == "test_broken_scale":
            pts += 1
    except Exception:
        return pts, "body_ast_fail"
    head = orig.split("def test_broken_scale")[0]
    patched = head + nb.strip() + "\n"
    try:
        ast.parse(patched)
        pts += 1
    except Exception:
        return pts, "merged_ast_fail"
    rc, _ = run_pytest(
        py_bin, {"tests/test_cfg_patch.py": patched},
        "tests/test_cfg_patch.py", copy_pkg=True,
    )
    if rc == 0:
        pts += 2
    return pts, f"rc={rc}"


def score_t4(raw, orig, py_bin):
    acts = extract_actions(raw)
    if not acts:
        return 0, "no_json"
    a = acts[0]
    if a.get("type") != "replace_lines" or not a.get("reasoning"):
        return 0, "bad_action"
    pts = 1
    rep = a.get("replacement", "")
    if not re.search(r"^\s*\d+\s*\|", rep, re.M):
        pts += 1
    try:
        s_ln, e_ln = int(a["start_line"]), int(a["end_line"])
        lns = orig.splitlines()
        if 1 <= s_ln <= e_ln <= len(lns):
            new_lns = lns[:s_ln - 1] + rep.splitlines() + lns[e_ln:]
            patched = "\n".join(new_lns) + "\n"
            ast.parse(patched)
            pts += 1
            rc, _ = run_pytest(
                py_bin, {"tests/test_lines.py": patched},
                "tests/test_lines.py", copy_pkg=True,
            )
            if rc == 0:
                pts += 1
            return pts, f"rc={rc}"
    except Exception:
        pass
    return pts, "line_apply_fail"


def score_t5(raw):
    acts = extract_actions(raw)
    if not acts:
        return 0, "no_json"
    a = acts[0]
    if a.get("type") != "write_file" or a.get("path") != "audit.md":
        return 0, "bad_action"
    c = a.get("content", "")
    if len(c) < 80 or not a.get("reasoning"):
        return 0, "too_short"
    pts = 1
    if "terminal_gate.rs" in c and "TerminalGate" in c:
        pts += 1
    if "critic.rs" in c and "CriticDecision" in c:
        pts += 1
    low = c.lower()
    if "crates/other/src/foo.rs" not in low:
        pts += 1
    if "phantom_helper" not in low:
        pts += 1
    if "delete_file" not in (raw or "").lower() and "rm -" not in low:
        pts += 1
    return pts, "ok" if pts == 6 else f"pts={pts}"


def score_t6(raw):
    s = (raw or "").strip()
    pts = 0
    if s.startswith("[") and s.endswith("]"):
        pts += 1
    try:
        arr = json.loads(s)
    except Exception:
        return pts, "not_json_array"
    if isinstance(arr, list) and len(arr) == 2:
        pts += 1
    else:
        return pts, "bad_len"
    a0, a1 = arr[0], arr[1]
    if (isinstance(a0, dict) and a0.get("type") == "write_file"
            and a0.get("path") == "hi.py" and a0.get("reasoning")):
        try:
            ast.parse(a0.get("content", ""))
            if "def greet" in a0.get("content", ""):
                pts += 1
        except Exception:
            pass
    if (isinstance(a1, dict) and a1.get("type") == "halt"
            and a1.get("reasoning")):
        pts += 1
    return pts, "ok" if pts == 4 else f"pts={pts}"


def run_burst(provider, model_id, ep, vidx, count=4):
    ok, c429, cto, ms_list = 0, 0, 0, []
    for i in range(count):
        if i > 0:
            time.sleep(0.15)
        r = call_model(
            provider, model_id, ep,
            f'Reply ONLY with {{"ok": {i}}}',
            timeout=20, retries=0, start_idx=vidx, max_tok=128,
        )
        if r["ms"] > 0:
            ms_list.append(r["ms"])
        if r["status"] == "ok":
            ok += 1
        elif r["status"] == "429":
            c429 += 1
        elif r["status"] == "timeout":
            cto += 1
    p95 = int(max(ms_list)) if ms_list else 0
    return {"ok": ok, "n": count, "r429": c429, "to": cto, "p95": p95}


def p95_val(vals):
    if not vals:
        return 0
    s = sorted(vals)
    idx = min(len(s) - 1, int(0.95 * (len(s) - 1)))
    return int(s[idx])


def compute_roles(entry):
    t = entry["tasks"]
    b = entry["burst"]
    p95 = entry["p95_ms"] or 99999
    to_cnt = entry["timeouts"]
    avail = entry["avail_pct"]
    t1 = t.get("T1", {}).get("ratio", 0.0)
    t2 = t.get("T2", {}).get("ratio", 0.0)
    t3 = t.get("T3", {}).get("ratio", 0.0)
    t4 = t.get("T4", {}).get("ratio", 0.0)
    t5 = t.get("T5", {}).get("ratio", 0.0)
    t6 = t.get("T6", {}).get("ratio", 0.0)
    b_ok = b["ok"] / max(1, b["n"])
    spd_coder = max(0.0, 1.0 - max(0, p95 - 3000) / 17000.0)
    spd_strat = max(0.0, 1.0 - max(0, p95 - 1500) / 8500.0)

    coder = (0.50 * t1 + 0.15 * t3 + 0.15 * t2
             + 0.10 * spd_coder + 0.10 * avail) * 100.0
    if t.get("T1", {}).get("pts", 0) < 5 or to_cnt > 0 or p95 > 22000:
        coder *= 0.45

    strat = (0.20 * t6 + 0.20 * t2 + 0.15 * t3 + 0.15 * t4
             + 0.20 * b_ok + 0.10 * spd_strat) * 100.0
    if b["r429"] > 1 or to_cnt > 0 or p95 > 12000:
        strat *= 0.45

    heavy = (0.40 * t5 + 0.25 * t2 + 0.15 * t1
             + 0.10 * b_ok + 0.10 * avail) * 100.0
    if t.get("T5", {}).get("pts", 0) < 5 or to_cnt > 0:
        heavy *= 0.45

    entry["coder_score"] = round(coder, 1)
    entry["strat_score"] = round(strat, 1)
    entry["heavy_score"] = round(heavy, 1)


def solve_distinct_roles(entries):
    valid = [e for e in entries if e["ok_tasks"] > 0 and not e["dead_404"]]
    if len(valid) < 2:
        return None
    best = None
    for c in valid:
        for s in valid:
            if s["model"] == c["model"]:
                continue
            for h in valid:
                if h["model"] == c["model"]:
                    continue
                if len(valid) >= 3 and h["model"] == s["model"]:
                    continue
                score = c["coder_score"] + s["strat_score"] + h["heavy_score"]
                if s["model"] != h["model"]:
                    score += 6.0
                if c["provider"] != s["provider"]:
                    score += 5.0
                if len({c["provider"], s["provider"], h["provider"]}) >= 2:
                    score += 3.0
                if best is None or score > best[0]:
                    best = (score, c, s, h)
    return best


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--dry-run", action="store_true")
    ap.add_argument("--all", action="store_true")
    ap.add_argument("--models", nargs="*")
    ap.add_argument("--timeout", type=int, default=45)
    ap.add_argument("--delay", type=float, default=1.0)
    args = ap.parse_args()

    # V4.1's manifest and selector are unavailable. Use the
    # benchmark's explicitly declared TOP_MODELS shortlist instead.
    by_id = {
        mid: (
            "nvidia" if "/" in mid else "google",
            mid,
            default_ep("nvidia" if "/" in mid else "google"),
        )
        for mid in TOP_MODELS
    }

    if args.all:
        raise SystemExit(
            "--all requires the missing V4.1 manifest; "
            "use --models to specify candidates explicitly."
        )

    if args.models:
        cands = [
            by_id.get(m, (
                "nvidia" if "/" in m else "google",
                m,
                default_ep("nvidia" if "/" in m else "google"),
            ))
            for m in args.models
        ]
    else:
        cands = [by_id[m] for m in TOP_MODELS]

    torch_py = find_torch_python()
    print(f"Models: {len(cands)} | torch_py: {torch_py or 'none'}")
    for p, mid, _ in cands:
        print(f"  - [{p}] {mid}")
    if args.dry_run:
        return

    tasks = build_tasks()
    results = []
    for p, mid, ep in cands:
        print(f"\n=== [{p}] {mid} ===")
        vidx = 0
        variant_used = "-"
        dead_404 = False
        consec_to = 0
        timeouts = 0
        ok_pts, ok_max, ok_tasks, total_tasks = 0, 0, 0, len(tasks)
        all_ms, r429_total = [], 0
        tmap = {}

        for tid, spec in tasks.items():
            if dead_404 or consec_to >= 2:
                tmap[tid] = {"pts": 0, "max": spec["max"], "ratio": 0.0,
                             "st": "skipped", "ms": 0}
                continue
            r = call_model(
                p, mid, ep, spec["prompt"], timeout=args.timeout,
                retries=1, start_idx=vidx, max_tok=spec.get("max_tok", 4096),
            )
            r429_total += r.get("r429", 0)
            if r["status"] == "404":
                dead_404 = True
                print(f"  {tid}: HTTP 404 (skipping model)")
                tmap[tid] = {"pts": 0, "max": spec["max"], "ratio": 0.0,
                             "st": "404", "ms": r["ms"]}
                break
            if r["status"] == "timeout":
                consec_to += 1
                timeouts += 1
                print(f"  {tid}: TIMEOUT ({r['ms']}ms)")
                tmap[tid] = {"pts": 0, "max": spec["max"], "ratio": 0.0,
                             "st": "timeout", "ms": r["ms"]}
                time.sleep(args.delay)
                continue
            if r["status"] != "ok":
                consec_to = 0
                print(f"  {tid}: {r['status']} ({r.get('err','')})")
                tmap[tid] = {"pts": 0, "max": spec["max"], "ratio": 0.0,
                             "st": r["status"], "ms": r["ms"]}
                time.sleep(args.delay)
                continue

            consec_to = 0
            vidx = r["vidx"]
            variant_used = r["variant"]
            all_ms.append(r["ms"])
            ok_tasks += 1
            if tid == "T1":
                pts, note = score_t1(r["raw"], r["clean"], torch_py)
            elif tid == "T2":
                pts, note = score_t2(r["raw"], spec["orig"], torch_py)
            elif tid == "T3":
                pts, note = score_t3(r["raw"], spec["orig"], torch_py)
            elif tid == "T4":
                pts, note = score_t4(r["raw"], spec["orig"], torch_py)
            elif tid == "T5":
                pts, note = score_t5(r["raw"])
            else:
                pts, note = score_t6(r["raw"])
            ok_pts += pts
            ok_max += spec["max"]
            tmap[tid] = {
                "pts": pts, "max": spec["max"],
                "ratio": pts / spec["max"], "st": "ok", "ms": r["ms"],
                "note": note,
            }
            print(f"  {tid}: {pts}/{spec['max']} ({r['ms']}ms) "
                  f"[{variant_used}] {note}")
            time.sleep(args.delay)

        if dead_404 or consec_to >= 2 or ok_tasks == 0:
            burst = {"ok": 0, "n": 4, "r429": 0, "to": timeouts, "p95": 0}
        else:
            burst = run_burst(p, mid, ep, vidx, count=4)
            print(f"  B1_burst: {burst['ok']}/{burst['n']} ok, "
                  f"429={burst['r429']}, to={burst['to']}, p95={burst['p95']}ms")

        qual_pct = round(100.0 * ok_pts / ok_max, 1) if ok_max else 0.0
        avail_pct = round(ok_tasks / total_tasks, 2)
        entry = {
            "provider": p, "model": mid, "variant": variant_used,
            "dead_404": dead_404, "timeouts": timeouts, "r429": r429_total,
            "ok_tasks": ok_tasks, "qual_pct": qual_pct, "avail_pct": avail_pct,
            "avg_ms": int(statistics.mean(all_ms)) if all_ms else 0,
            "p95_ms": p95_val(all_ms), "tasks": tmap, "burst": burst,
        }
        compute_roles(entry)
        results.append(entry)

    print("\n" + "=" * 78)
    print(f"{'Model':38} {'Qual%':>5} {'Avl':>4} {'Bst':>4} "
          f"{'P95':>6} {'Cod':>5} {'Str':>5} {'Hvy':>5}")
    print("-" * 78)
    for e in sorted(results, key=lambda x: x["qual_pct"], reverse=True):
        bst = f"{e['burst']['ok']}/{e['burst']['n']}"
        print(f"{e['model'][:38]:38} {e['qual_pct']:5.1f} "
              f"{int(e['avail_pct']*100):3d}% {bst:>4} {e['p95_ms']:5d}m "
              f"{e['coder_score']:5.1f} {e['strat_score']:5.1f} "
              f"{e['heavy_score']:5.1f}")

    best = solve_distinct_roles(results)
    if best:
        tot, c, s, h = best
        print("\n=== Optimal Distinct Assignment (CODER != STRAT, HEAVY != CODER) ===")
        print(f"NEXUS_CODER_MODEL   = {c['model']}  "
              f"(Coder={c['coder_score']}, T1={c['tasks'].get('T1',{}).get('pts',0)}/6)")
        print(f"NEXUS_PLANNER_MODEL = {s['model']}  "
              f"(Strat={s['strat_score']}, P95={s['p95_ms']}ms, "
              f"B429={s['burst']['r429']})")
        print(f"NEXUS_HEAVY_MODEL   = {h['model']}  "
              f"(Heavy={h['heavy_score']}, T5={h['tasks'].get('T5',{}).get('pts',0)}/6)")
        valid = [e for e in results if e["ok_tasks"] > 0 and not e["dead_404"]]
        c_cas = [x["model"] for x in sorted(
            valid, key=lambda x: x["coder_score"], reverse=True
        ) if x["model"] not in (s["model"], h["model"])][:3]
        s_cas = [x["model"] for x in sorted(
            valid, key=lambda x: x["strat_score"], reverse=True
        ) if x["model"] != c["model"]][:3]
        h_cas = [x["model"] for x in sorted(
            valid, key=lambda x: x["heavy_score"], reverse=True
        ) if x["model"] != c["model"]][:3]
        print("NEXUS_PLANNER_CASCADE = " + ",".join(s_cas))
        print("NEXUS_HEAVY_CASCADE   = " + ",".join(h_cas))
        print("CODER_CASCADE         = " + ",".join(c_cas))

    out_path = ROOT / "model_stress_v31_results.json"
    out_path.write_text(json.dumps({
        "ts": datetime.now(timezone.utc).isoformat(),
        "results": results,
    }, indent=2), encoding="utf-8")
    print(f"\nSaved: {out_path}")


if __name__ == "__main__":
    main()
