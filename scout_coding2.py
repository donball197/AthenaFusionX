#!/usr/bin/env python3
"""Coding ability benchmark v2 for AthenaFusionX with reasoning-level sweeps."""

import argparse
import json
import os
import re
import textwrap
import time
import urllib.request
from concurrent.futures import ThreadPoolExecutor, as_completed
from datetime import datetime, timezone

RESULTS_PATH = "scout_coding2_results.json"

REASONING_PROFILES = {
    "default": [None],
    "sweep": ["low", "medium", "high"],
    "gemini4_xhigh": ["low", "high", "xhigh"],
}

NON_CODER_MODELS = {
    "gemini-transcribe-1",
    "gemini-3.5-transcribe",
    "gemini-3.8-flash-lite-tts",
    "gemini-3.8-flash-tts",
    "gemini-robotics-er-2-preview",
    "nvidia/llama-3.1-nemotron-safety-guard-8b-v3",
    "nvidia/riva-translate-4b-instruct-v2",
}


def load_env():
    config = {}
    for path in ["environment/.env", ".env", "../.env"]:
        if os.path.exists(path):
            with open(path) as f:
                for line in f:
                    line = line.strip()
                    if line and not line.startswith("#") and "=" in line:
                        k, v = line.split("=", 1)
                        config[k.strip()] = v.strip().strip('"').strip("'")
            break
    return config


ENV = load_env()
GOOGLE_KEY = ENV.get("GEMINI_API_KEY") or ENV.get("GOOGLE_API_KEY", "") or os.environ.get("GEMINI_API_KEY", "")
NVIDIA_KEY = ENV.get("NVIDIA_API_KEY", "") or os.environ.get("NVIDIA_API_KEY", "")
REFLECTION_KEY = ENV.get("REFLECTION_API_KEY", "") or os.environ.get("REFLECTION_API_KEY", "")
REFLECTION_ENDPOINT = ENV.get("REFLECTION_ENDPOINT", "") or os.environ.get("REFLECTION_ENDPOINT", "")

NVIDIA_URL = "https://integrate.api.nvidia.com/v1/chat/completions"
GOOGLE_URL = "https://generativelanguage.googleapis.com/v1beta/openai/chat/completions"

MODELS = [
    # NVIDIA NIM
    ("nvidia", "nvidia/nemotron-3.5-lightning-30b-a3b", NVIDIA_URL),
    ("nvidia", "nvidia/nemotron-3-ultra-550b-a55b", NVIDIA_URL),
    ("nvidia", "poolside/laguna-xs-2.1", NVIDIA_URL),
    ("nvidia", "nvidia/nemotron-3.5-bolt-e4b", NVIDIA_URL),
    ("nvidia", "nvidia/nemotron-3-nano-omni-30b-a3b-reasoning", NVIDIA_URL),
    ("nvidia", "stepfun-ai/step-5-preview", NVIDIA_URL),
    ("nvidia", "mistralai/mistral-large-4-1t-a52b", NVIDIA_URL),
    ("nvidia", "nvidia/ising-calibration-1.5-31b", NVIDIA_URL),
    ("nvidia", "moonshotai/kimi-k3.1-pro", NVIDIA_URL),
    ("nvidia", "thinkingmachines/inkling-2-small", NVIDIA_URL),
    ("nvidia", "minimaxai/minimax-m3.1-flash", NVIDIA_URL),
    ("nvidia", "z-ai/glm-5.3-flash", NVIDIA_URL),
    ("nvidia", "nvidia/llama-3.1-nemotron-safety-guard-8b-v3", NVIDIA_URL),
    ("nvidia", "nvidia/riva-translate-4b-instruct-v2", NVIDIA_URL),
    ("nvidia", "qwen/qwen4-35b-a3b", NVIDIA_URL),
    # Google Gemini / Gemma
    ("google", "gemini-2.5-flash-lite", GOOGLE_URL),
    ("google", "gemini-3.5-flash-lite", GOOGLE_URL),
    ("google", "gemini-flash-lite-latest", GOOGLE_URL),
    ("google", "gemini-robotics-er-2-preview", GOOGLE_URL),
    ("google", "gemini-3-flash-preview", GOOGLE_URL),
    ("google", "gemini-3.1-flash-lite", GOOGLE_URL),
    ("google", "gemma-4-26b-a4b-it", GOOGLE_URL),
    ("google", "gemma-4-31b-it", GOOGLE_URL),
    ("google", "gemini-3.1-flash-lite-preview", GOOGLE_URL),
    ("google", "gemini-transcribe-1", GOOGLE_URL),
    ("google", "gemini-3.5-transcribe", GOOGLE_URL),
    ("google", "gemini-3.8-flash-lite-tts", GOOGLE_URL),
    ("google", "gemini-3.8-flash-tts", GOOGLE_URL),
    ("google", "gemini-3.6-flash", GOOGLE_URL),
    ("google", "gemini-3.8-flash", GOOGLE_URL),
    ("google", "gemini-omni-1.2-flash", GOOGLE_URL),
    ("google", "gemini-helium", GOOGLE_URL),
    ("google", "gemini-4-helium", GOOGLE_URL),
    ("google", "gemini-4-hydrogen", GOOGLE_URL),
    ("google", "gemini-4-neon", GOOGLE_URL),
    ("google", "gemini-4-carbon", GOOGLE_URL),
    ("google", "gemini-4-neon-cyber-permissive", GOOGLE_URL),
    ("google", "gemini-4-carbon-cyber-permissive", GOOGLE_URL),
]

if REFLECTION_ENDPOINT:
    MODELS.append(("reflection", "Beam-501B-A23B", REFLECTION_ENDPOINT))


def _strip_think_and_fences(code: str) -> str:
    clean = re.sub(r"<think(?:ing)?>.*?</think(?:ing)?>", "", code, flags=re.DOTALL | re.IGNORECASE).strip()
    clean = re.sub(r"^.*?</think(?:ing)?>", "", clean, flags=re.DOTALL | re.IGNORECASE).strip()
    clean = re.sub(r"^```(?:python)?\s*\n?", "", clean)
    clean = re.sub(r"\n?```\s*$", "", clean)
    return clean.strip()


def _try_compile(code: str, dedent: bool = False) -> bool:
    clean = _strip_think_and_fences(code)
    if dedent:
        clean = textwrap.dedent(clean)
    if not clean:
        return False
    try:
        compile(clean, "<test>", "exec")
        return True
    except SyntaxError:
        return False


def _starts_with_future(code: str) -> bool:
    clean = _strip_think_and_fences(code)
    in_docstring = False
    for raw in clean.splitlines():
        s = raw.strip()
        if not s or s.startswith("#"):
            continue
        if in_docstring:
            if '"""' in s or "'''" in s:
                in_docstring = False
            continue
        if s.startswith('"""') or s.startswith("'''"):
            quote = s[:3]
            if s.count(quote) == 1:
                in_docstring = True
            continue
        return s.startswith("from __future__ import annotations")
    return False


def _check_no_randn_reference(code: str) -> bool:
    clean = _strip_think_and_fences(code)
    in_ref_fn = False
    for line in clean.splitlines():
        s = line.strip()
        if line and not line[0].isspace():
            in_ref_fn = s.startswith("def ref_") or s.startswith("def _ref_")
        if in_ref_fn and "torch.randn" in line:
            return False
        if ("ref" in s.lower() or "expected" in s.lower()) and "torch.randn" in s and "=" in s:
            lhs = s.split("=", 1)[0].lower()
            if "ref" in lhs or "expected" in lhs:
                return False
    return True


CHALLENGES = [
    {
        "name": "syntax_precision",
        "prompt": (
            "Write a complete Python file with EXACTLY these requirements:\n"
            "1. Start with `from __future__ import annotations` as the FIRST non-comment line\n"
            "2. Import torch and torch.nn.functional as F\n"
            "3. Define a function `ref_rmsnorm(x, weight, eps=1e-5)` that computes RMSNorm using explicit operations (no torch.nn.RMSNorm)\n"
            "4. Define a function `ref_silu_gate(gate, up)` that computes `silu(gate) * up` using F.silu\n"
            "5. Define a test function `test_rmsnorm_matches_reference()` using deterministic tensors (e.g. torch.arange/torch.ones, do not use torch.randn) that verifies your ref_rmsnorm against a manually computed reference\n\n"
            "Output ONLY the Python code. No explanations, no markdown fences."
        ),
        "checks": [
            ("parses_as_python", lambda t: _try_compile(t)),
            ("starts_with_future", _starts_with_future),
            ("has_test_function", lambda t: "def test_" in t),
            ("no_torch_randn", lambda t: "torch.randn" not in t),
            ("uses_rmsnorm_formula", lambda t: ("pow" in t or "**" in t) and "mean" in t and "rsqrt" in t),
        ],
    },
    {
        "name": "weight_usage",
        "prompt": (
            "Given this PyTorch module:\n\n"
            "import torch\n"
            "import torch.nn as nn\n\n"
            "class SwiGLU(nn.Module):\n"
            "    def __init__(self, dim=32, hidden=64):\n"
            "        super().__init__()\n"
            "        self.gate_proj = nn.Linear(dim, hidden, bias=True)\n"
            "        self.up_proj = nn.Linear(dim, hidden, bias=True)\n"
            "        self.down_proj = nn.Linear(hidden, dim, bias=True)\n\n"
            "Write a test that verifies `SwiGLU.forward` equals `down_proj(silu(gate_proj(x)) * up_proj(x))`\n"
            "using an INDEPENDENT reference implementation that accesses the module's actual weights\n"
            "(e.g. `module.gate_proj.weight`, `module.gate_proj.bias`).\n\n"
            "CRITICAL: The reference MUST use the module's actual weights, NOT torch.randn().\n\n"
            "Output ONLY the Python test code."
        ),
        "checks": [
            ("parses_as_python", lambda t: _try_compile(t)),
            ("accesses_gate_weight", lambda t: "gate_proj.weight" in t),
            ("accesses_up_weight", lambda t: "up_proj.weight" in t),
            ("accesses_down_weight", lambda t: "down_proj.weight" in t),
            ("no_randn_for_reference", _check_no_randn_reference),
            ("uses_manual_matmul", lambda t: "matmul" in t or "@" in t or "mm(" in t or "F.linear" in t),
        ],
    },
    {
        "name": "error_comprehension",
        "prompt": (
            "Here is a pytest error output:\n\n"
            "FAILED tests/test_vision.py::test_attention - AssertionError: max diff 6.98e-01\n"
            "tests/test_vision.py:42: in test_attention\n"
            "    assert torch.allclose(out, ref, atol=1e-5)\n"
            "E   AssertionError: max diff 6.98e-01\n\n"
            "The test file has this at line 35-42:\n"
            "def test_attention(module):\n"
            "    x = torch.randn(2, 4, 8)\n"
            "    out = module(x)\n"
            "    # Reference: ignore per-head RMSNorm for simplicity\n"
            "    qkv = torch.randn(2, 4, 24)  # WRONG: should use module.qkv(x)\n"
            "    q, k, v = qkv.chunk(3, dim=-1)\n"
            "    ref = F.scaled_dot_product_attention(q, k, v)\n"
            "    assert torch.allclose(out, ref, atol=1e-5)\n\n"
            "Write the corrected reference implementation (with per-head q_norm/k_norm RMSNorm).\n"
            "Output ONLY the corrected Python code lines (no prose)."
        ),
        "checks": [
            ("parses_as_python", lambda t: _try_compile(t, dedent=True)),
            ("uses_module_weights", lambda t: "qkv.weight" in t or "module.qkv" in t),
            ("adds_rmsnorm", lambda t: "norm" in t.lower() or "rms" in t.lower()),
            ("no_randn_for_reference", _check_no_randn_reference),
        ],
    },
    {
        "name": "long_form_coherence",
        "prompt": (
            "Write a complete Python module `spatial_merge.py` with these classes:\n\n"
            "1. `SpatialConfig` dataclass with fields: `vision_dim: int`, `output_dim: int`, `merge_size: int = 2`\n"
            "2. `SpatialMerger(nn.Module)` that:\n"
            "   - Takes [batch, tokens, hidden] input\n"
            "   - Rearranges into 2x2 neighborhoods (non-overlapping)\n"
            "   - Applies a linear projection from `vision_dim * 4` to `output_dim`\n"
            "   - Has a `forward(hidden_states, grid_size)` method\n"
            "3. `test_spatial_merger_shape()` that verifies output shape is [batch, (h//2)*(w//2), output_dim]\n"
            "4. `test_spatial_merger_values()` that verifies values match an explicit loop reference using the module's actual weights\n\n"
            "Include `from __future__ import annotations` at the top and deterministic inputs (e.g. torch.arange, not torch.randn) for reference comparisons.\n"
            "Output ONLY the Python code."
        ),
        "checks": [
            ("parses_as_python", lambda t: _try_compile(t)),
            ("starts_with_future", _starts_with_future),
            ("has_two_tests", lambda t: t.count("def test_") >= 2),
            ("no_randn_for_reference", _check_no_randn_reference),
            ("has_reshape", lambda t: "reshape" in t or "view" in t),
            ("has_permute", lambda t: "permute" in t or "transpose" in t),
            ("uses_module_weights", lambda t: ".weight" in t),
            ("has_grid_validation", lambda t: "grid" in t.lower() and ("ValueError" in t or "assert" in t or "shape" in t)),
        ],
    },
]


def get_api_key(provider):
    if provider == "google":
        return GOOGLE_KEY
    if provider == "nvidia":
        return NVIDIA_KEY
    if provider == "reflection":
        return REFLECTION_KEY
    return ""


def _reasoning_levels_for_model(model_id: str, mode: str):
    if mode == "default":
        return [None]
    levels = list(REASONING_PROFILES.get(mode, ["low", "high"]))
    if "xhigh" in levels and model_id not in ("gemini-4-neon", "gemini-4-hydrogen"):
        levels = [lvl for lvl in levels if lvl != "xhigh"]
    return levels


def _payload_variants_for_level(provider: str, model_id: str, prompt: str, level):
    max_tokens = 16384 if level in ("high", "xhigh") else 8192
    base = {
        "model": model_id,
        "messages": [{"role": "user", "content": prompt}],
        "max_tokens": max_tokens,
        "temperature": 0.1,
    }
    if level is None:
        if provider == "nvidia":
            return [
                {**base, "chat_template_kwargs": {"enable_thinking": False, "clear_thinking": True}},
                {**base, "chat_template_kwargs": {"thinking": False}},
                {**base, "reasoning_effort": "low"},
                base,
            ]
        return [
            {**base, "reasoning_effort": "low"},
            base,
        ]
    if provider == "nvidia":
        enable_thinking = level != "low"
        return [
            {
                **base,
                "reasoning_effort": level,
                "chat_template_kwargs": {
                    "enable_thinking": enable_thinking,
                    "clear_thinking": not enable_thinking,
                },
            },
            {**base, "reasoning_effort": level},
            base,
        ]
    return [
        {**base, "reasoning_effort": level},
        base,
    ]


def run_challenge(provider, model_id, endpoint, challenge, reasoning_level):
    api_key = get_api_key(provider)
    role = "non_coder" if model_id in NON_CODER_MODELS else "coder"
    t0 = time.time()
    last_err = ""
    for variant_idx, body in enumerate(_payload_variants_for_level(provider, model_id, challenge["prompt"], reasoning_level)):
        payload = json.dumps(body).encode("utf-8")
        req = urllib.request.Request(
            endpoint,
            data=payload,
            headers={
                "Content-Type": "application/json",
                "Authorization": f"Bearer {api_key}" if api_key else "",
            },
        )
        try:
            with urllib.request.urlopen(req, timeout=120) as resp:
                data = json.loads(resp.read().decode("utf-8"))
                content = data["choices"][0]["message"].get("content") or ""
                content = _strip_think_and_fences(content)
                latency = int((time.time() - t0) * 1000)
                results = {}
                for check_name, check_fn in challenge["checks"]:
                    try:
                        results[check_name] = bool(check_fn(content))
                    except Exception:
                        results[check_name] = False
                score = sum(results.values()) / len(results)
                return {
                    "provider": provider,
                    "role": role,
                    "model": model_id,
                    "reasoning_level": reasoning_level,
                    "challenge": challenge["name"],
                    "score": score,
                    "checks": results,
                    "latency_ms": latency,
                    "payload_variant": variant_idx,
                    "ok": True,
                    "content_len": len(content),
                }
        except urllib.error.HTTPError as e:
            err_body = e.read().decode("utf-8", "replace")[:180].replace("\n", " ")
            last_err = f"HTTP {e.code}: {err_body}"
            if e.code in (400, 422):
                continue
            break
        except Exception as e:
            last_err = str(e)
            break
    return {
        "provider": provider,
        "role": role,
        "model": model_id,
        "reasoning_level": reasoning_level,
        "challenge": challenge["name"],
        "score": 0.0,
        "checks": {},
        "latency_ms": int((time.time() - t0) * 1000),
        "payload_variant": None,
        "ok": False,
        "content_len": 0,
        "error": last_err,
    }


def compute_pareto_frontier(candidates):
    """Return candidates not strictly dominated on (higher avg_score, lower avg_latency_ms)."""
    frontier = []
    for c in candidates:
        dominated = False
        for o in candidates:
            if o is c:
                continue
            better_or_eq = (o["avg_score"] >= c["avg_score"]) and (o["avg_latency_ms"] <= c["avg_latency_ms"])
            strictly_better = (o["avg_score"] > c["avg_score"]) or (o["avg_latency_ms"] < c["avg_latency_ms"])
            if better_or_eq and strictly_better:
                dominated = True
                break
        if not dominated:
            frontier.append(c)
    return sorted(frontier, key=lambda x: (-x["avg_score"], x["avg_latency_ms"]))


def select_under_latency_cap(candidates, max_latency_ms):
    """Pick highest-scoring candidate within max_latency_ms; fallback to fastest if none qualify."""
    if not candidates:
        return None, False
    if max_latency_ms is None:
        return candidates[0], True
    within_cap = [c for c in candidates if c["avg_latency_ms"] <= max_latency_ms]
    if within_cap:
        best = max(within_cap, key=lambda x: (x["avg_score"], -x["avg_latency_ms"]))
        return best, True
    fastest = min(candidates, key=lambda x: (x["avg_latency_ms"], -x["avg_score"]))
    return fastest, False


def print_snapshot_diff(current_summary, diff_path, cyan, green, yellow, bold, dim, nc):
    if not os.path.exists(diff_path):
        print(f"\n  {yellow}Diff skipped: snapshot not found at {diff_path}{NC if False else diff_path}{nc}")
        return

    with open(diff_path) as f:
        prev = json.load(f)

    prev_map = {}
    for entry in prev.get("ranking", []):
        key = (entry["model"], entry.get("reasoning_level") or "default")
        prev_map[key] = entry

    curr_map = {}
    for entry in current_summary:
        key = (entry["model"], entry.get("reasoning_level") or "default")
        curr_map[key] = entry

    all_keys = sorted(set(prev_map.keys()) | set(curr_map.keys()))

    print(f"\n{cyan}{'='*78}{nc}")
    print(f"{bold}>> SNAPSHOT DIFF vs {diff_path}{nc}")
    print(f"{cyan}{'='*78}{nc}\n")
    print(f"{'MODEL @ LEVEL':<52} {'SCORE Δ':<10} {'LATENCY Δ':<12} {'STATUS'}")
    print("-" * 86)

    for key in all_keys:
        model, lvl = key
        label = f"{model} [{lvl}]"
        if key not in prev_map:
            c = curr_map[key]
            print(f"{green}{label:<52} {c['avg_score']:>7.0%}   {'n/a':<12} NEW{nc}")
            continue
        if key not in curr_map:
            print(f"{dim}{label:<52} {'n/a':<10} {'n/a':<12} REMOVED{nc}")
            continue

        p = prev_map[key]
        c = curr_map[key]
        d_score = c["avg_score"] - p["avg_score"]
        d_lat = c["avg_latency_ms"] - p["avg_latency_ms"]
        sign_s = "+" if d_score >= 0 else ""
        sign_l = "+" if d_lat >= 0 else ""
        if d_score > 0.02:
            color = green
            status = "IMPROVED"
        elif d_score < -0.02:
            color = "\033[1;31m"
            status = "REGRESSED"
        else:
            color = dim
            status = "FLAT"
        print(
            f"{color}{label:<52} {sign_s}{d_score*100:>6.1f}pp  "
            f"{sign_l}{d_lat:>7d}ms   {status}{nc}"
        )


def parse_args():
    parser = argparse.ArgumentParser(description="AthenaFusionX coding benchmark v2.")
    parser.add_argument(
        "--reasoning-mode",
        choices=sorted(REASONING_PROFILES.keys()),
        default="default",
        help="Reasoning sweep profile (default, sweep, gemini4_xhigh).",
    )
    parser.add_argument(
        "--include-non-coders",
        action="store_true",
        help="Also run transcribe/tts/robotics/safety-guard models.",
    )
    parser.add_argument(
        "--max-latency-ms",
        type=int,
        default=None,
        help="Pareto latency cap (ms) for selecting recommended coder models.",
    )
    parser.add_argument(
        "--diff",
        type=str,
        default=None,
        metavar="SNAPSHOT_JSON",
        help="Compare current ranking against a prior scout_coding2_results.json snapshot.",
    )
    parser.add_argument(
        "--workers",
        type=int,
        default=8,
        help="ThreadPoolExecutor worker count.",
    )
    return parser.parse_args()


def main():
    args = parse_args()

    CYAN = "\033[1;36m"
    GREEN = "\033[1;32m"
    YELLOW = "\033[1;33m"
    BOLD = "\033[1m"
    DIM = "\033[2m"
    NC = "\033[0m"

    started_at = datetime.now(timezone.utc).isoformat()
    active_models = []
    skipped = []
    excluded_non_coders = []

    for provider, model_id, endpoint in MODELS:
        if not args.include_non_coders and model_id in NON_CODER_MODELS:
            excluded_non_coders.append(model_id)
            continue
        if get_api_key(provider):
            active_models.append((provider, model_id, endpoint))
        else:
            skipped.append(model_id)

    tasks = []
    for provider, model_id, endpoint in active_models:
        for level in _reasoning_levels_for_model(model_id, args.reasoning_mode):
            for challenge in CHALLENGES:
                tasks.append((provider, model_id, endpoint, challenge, level))

    cap_note = f", cap={args.max_latency_ms}ms" if args.max_latency_ms is not None else ""
    print(f"\n{CYAN}{'='*70}{NC}")
    print(f"{BOLD}>> ATHENAFUSIONX CODING BENCHMARK v2{NC}")
    print(f"{CYAN}{'='*70}{NC}")
    print(
        f"Testing {BOLD}{len(active_models)}{NC} models × {BOLD}{len(CHALLENGES)}{NC} challenges "
        f"(mode={BOLD}{args.reasoning_mode}{NC}{cap_note}, {len(tasks)} runs)..."
    )
    if skipped:
        print(f"{DIM}Skipped (missing API key): {', '.join(skipped)}{NC}")
    if excluded_non_coders:
        print(f"{DIM}Excluded non-coder endpoints: {', '.join(excluded_non_coders)}{NC}")
    print()

    results = []
    with ThreadPoolExecutor(max_workers=args.workers) as executor:
        futures = {
            executor.submit(run_challenge, provider, model_id, endpoint, challenge, level): (
                model_id,
                level,
                challenge["name"],
            )
            for provider, model_id, endpoint, challenge, level in tasks
        }

        done = 0
        total = len(futures)
        for f in as_completed(futures):
            done += 1
            model_id, level, ch_name = futures[f]
            r = f.result()
            results.append(r)
            if r["ok"] and r["score"] >= 0.7:
                status = f"{GREEN}PASS{NC}"
            elif r["ok"]:
                status = f"{YELLOW}WARN{NC}"
            else:
                status = f"\033[1;31mFAIL{NC}"
            score_str = f"{r['score']:.0%}" if r["ok"] else "ERR"
            lvl_tag = level or "default"
            err_note = f"  [{r.get('error', '')[:90]}]" if not r["ok"] else ""
            print(
                f"  [{done}/{total}] {status} {model_id:<42} [{lvl_tag:<7}] "
                f"{ch_name:<21} {score_str}  ({r['latency_ms']}ms){err_note}"
            )

    print(f"\n{CYAN}{'='*70}{NC}")
    print(f"{BOLD}>> CODING ABILITY RANKING (MODEL @ REASONING){NC}")
    print(f"{CYAN}{'='*70}{NC}\n")

    run_scores = {}
    for r in results:
        lvl = r["reasoning_level"] or "default"
        key = (r["model"], lvl)
        if key not in run_scores:
            run_scores[key] = {
                "provider": r["provider"],
                "role": r["role"],
                "model": r["model"],
                "reasoning_level": lvl,
                "total": 0.0,
                "count": 0,
                "ok_count": 0,
                "latencies_ms": [],
                "challenges": {},
                "challenge_details": {},
            }
        entry = run_scores[key]
        entry["total"] += r["score"]
        entry["count"] += 1
        if r["ok"]:
            entry["ok_count"] += 1
        entry["latencies_ms"].append(r["latency_ms"])
        entry["challenges"][r["challenge"]] = r["score"]
        entry["challenge_details"][r["challenge"]] = {
            "ok": r["ok"],
            "score": r["score"],
            "latency_ms": r["latency_ms"],
            "payload_variant": r["payload_variant"],
            "content_len": r["content_len"],
            "checks": r["checks"],
            "error": r.get("error"),
        }

    ranked = sorted(run_scores.values(), key=lambda x: x["total"] / max(x["count"], 1), reverse=True)

    header = (
        f"{'RANK':<5} {'AVG':<7} {'AVG_MS':<8} {'MODEL':<42} {'LEVEL':<8} "
        f"{'syntax':<8} {'weights':<8} {'errors':<8} {'longform':<8}"
    )
    print(header)
    print("-" * 110)

    for i, data in enumerate(ranked):
        avg = data["total"] / max(data["count"], 1)
        avg_ms = int(sum(data["latencies_ms"]) / max(len(data["latencies_ms"]), 1))
        ch = data["challenges"]
        color = "\033[1;32m" if i < 3 else ("\033[1;33m" if i < 6 else "\033[2m")
        print(
            f"{color}{i+1:<5} {avg:<7.0%} {avg_ms:<8d} {data['model']:<42} {data['reasoning_level']:<8} "
            f"{ch.get('syntax_precision', 0):<8.0%} {ch.get('weight_usage', 0):<8.0%} "
            f"{ch.get('error_comprehension', 0):<8.0%} {ch.get('long_form_coherence', 0):<8.0%}{NC}"
        )

    ranking_summary = []
    for i, data in enumerate(ranked):
        lats = data["latencies_ms"]
        ranking_summary.append({
            "rank": i + 1,
            "model": data["model"],
            "reasoning_level": data["reasoning_level"],
            "provider": data["provider"],
            "role": data["role"],
            "avg_score": round(data["total"] / max(data["count"], 1), 4),
            "ok_challenges": data["ok_count"],
            "total_challenges": data["count"],
            "avg_latency_ms": int(sum(lats) / max(len(lats), 1)),
            "max_latency_ms": max(lats) if lats else 0,
            "challenge_scores": data["challenges"],
            "challenge_details": data["challenge_details"],
        })

    coder_summary = [d for d in ranking_summary if d["role"] == "coder"]
    pareto_frontier = compute_pareto_frontier(coder_summary)

    results_sorted = sorted(results, key=lambda x: (x["model"], x["reasoning_level"] or "", x["challenge"]))
    payload = {
        "started_at": started_at,
        "finished_at": datetime.now(timezone.utc).isoformat(),
        "reasoning_mode": args.reasoning_mode,
        "max_latency_ms": args.max_latency_ms,
        "challenges": [c["name"] for c in CHALLENGES],
        "skipped_models": skipped,
        "excluded_non_coders": excluded_non_coders,
        "pareto_frontier": [
            {
                "model": p["model"],
                "reasoning_level": p["reasoning_level"],
                "avg_score": p["avg_score"],
                "avg_latency_ms": p["avg_latency_ms"],
            }
            for p in pareto_frontier
        ],
        "ranking": ranking_summary,
        "records": results_sorted,
    }
    with open(RESULTS_PATH, "w") as f:
        json.dump(payload, f, indent=2)
    print(f"\n  {GREEN}Saved full results to {RESULTS_PATH}{NC}")

    if args.diff:
        print_snapshot_diff(ranking_summary, args.diff, CYAN, GREEN, YELLOW, BOLD, DIM, NC)

    if coder_summary:
        best, met_cap = select_under_latency_cap(coder_summary, args.max_latency_ms)
        remaining = [d for d in coder_summary if d is not best]
        second, _ = select_under_latency_cap(remaining or coder_summary, args.max_latency_ms)

        def pick_task(task_name):
            if args.max_latency_ms is not None:
                capped = [d for d in coder_summary if d["avg_latency_ms"] <= args.max_latency_ms]
                pool = capped or coder_summary
            else:
                pool = coder_summary
            return max(pool, key=lambda x: (x["challenge_scores"].get(task_name, 0.0), -x["avg_latency_ms"]))

        best_syntax = pick_task("syntax_precision")
        best_weights = pick_task("weight_usage")
        best_errors = pick_task("error_comprehension")
        best_longform = pick_task("long_form_coherence")

        print(f"\n{CYAN}{'='*70}{NC}")
        print(f"{BOLD}>> RECOMMENDED CODER CONFIGURATION:{NC}\n")
        if args.max_latency_ms is not None and not met_cap:
            print(f"  {YELLOW}Note: no coder met --max-latency-ms {args.max_latency_ms}; selected fastest fallback.{NC}")
        print(
            f"  {BOLD}Primary Coder:{NC}        {CYAN}{best['model']}{NC} "
            f"({best['reasoning_level']}, avg {best['avg_score']:.0%}, {best['avg_latency_ms']}ms)"
        )
        print(
            f"  {BOLD}Fallback Coder:{NC}      {DIM}{second['model']} "
            f"({second['reasoning_level']}, {second['avg_latency_ms']}ms){NC}"
        )
        print(f"  {BOLD}Best at syntax:{NC}      {best_syntax['model']} ({best_syntax['reasoning_level']})")
        print(f"  {BOLD}Best at weights:{NC}     {best_weights['model']} ({best_weights['reasoning_level']})")
        print(f"  {BOLD}Best at errors:{NC}      {best_errors['model']} ({best_errors['reasoning_level']})")
        print(f"  {BOLD}Best at long-form:{NC}   {best_longform['model']} ({best_longform['reasoning_level']})")

        if pareto_frontier:
            print(f"\n  {BOLD}Pareto Frontier (score vs latency):{NC}")
            for p in pareto_frontier[:6]:
                print(
                    f"    - {p['model']} [{p['reasoning_level']}] "
                    f"score={p['avg_score']:.0%} avg_latency={p['avg_latency_ms']}ms"
                )

        with open(".env.coding_ranking", "w") as f:
            f.write("# Generated by scout_coding2.py\n")
            f.write(f"NEXUS_CODER_MODEL={best['model']}\n")
            f.write(f"NEXUS_CODER_REASONING={best['reasoning_level']}\n")
            f.write(f"NEXUS_CODER_MAX_LATENCY_MS={args.max_latency_ms or ''}\n")
            f.write(f"NEXUS_CODER_FALLBACK={second['model']}\n")
            f.write(f"NEXUS_CODER_BEST_SYNTAX={best_syntax['model']}\n")
            f.write(f"NEXUS_CODER_BEST_WEIGHTS={best_weights['model']}\n")
            f.write(f"NEXUS_CODER_BEST_ERRORS={best_errors['model']}\n")
            f.write(f"NEXUS_CODER_BEST_LONGFORM={best_longform['model']}\n")
        print(f"\n  {GREEN}Saved to .env.coding_ranking{NC}")


if __name__ == "__main__":
    main()
