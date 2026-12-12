#!/usr/bin/env python3
"""Coding ability benchmark for AthenaFusionX model selection."""

import os, json, time, re, textwrap
import urllib.request
from concurrent.futures import ThreadPoolExecutor, as_completed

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

MODELS = [
    ("nvidia", "nvidia/nemotron-3.5-lightning-30b-a3b", "https://integrate.api.nvidia.com/v1/chat/completions"),
    ("nvidia", "nvidia/nemotron-3-ultra-550b-a55b", "https://integrate.api.nvidia.com/v1/chat/completions"),
    ("nvidia", "poolside/laguna-xs-2.1", "https://integrate.api.nvidia.com/v1/chat/completions"),
    ("nvidia", "nvidia/nemotron-3.5-bolt-e4b", "https://integrate.api.nvidia.com/v1/chat/completions"),
    ("nvidia", "nvidia/nemotron-3-nano-omni-30b-a3b-reasoning", "https://integrate.api.nvidia.com/v1/chat/completions"),
    ("nvidia", "stepfun-ai/step-5-preview", "https://integrate.api.nvidia.com/v1/chat/completions"),
    ("nvidia", "mistralai/mistral-large-4-1t-a52b", "https://integrate.api.nvidia.com/v1/chat/completions"),
    ("nvidia", "nvidia/ising-calibration-1.5-31b", "https://integrate.api.nvidia.com/v1/chat/completions"),
    ("nvidia", "moonshotai/kimi-k3.1-pro", "https://integrate.api.nvidia.com/v1/chat/completions"),
    ("nvidia", "thinkingmachines/inkling-2-small", "https://integrate.api.nvidia.com/v1/chat/completions"),
    ("nvidia", "minimaxai/minimax-m3.1-flash", "https://integrate.api.nvidia.com/v1/chat/completions"),
    ("nvidia", "z-ai/glm-5.3-flash", "https://integrate.api.nvidia.com/v1/chat/completions"),
    ("nvidia", "nvidia/llama-3.1-nemotron-safety-guard-8b-v3", "https://integrate.api.nvidia.com/v1/chat/completions"),
    ("nvidia", "nvidia/riva-translate-4b-instruct-v2", "https://integrate.api.nvidia.com/v1/chat/completions"),
    ("google", "gemini-2.5-flash-lite", "https://generativelanguage.googleapis.com/v1beta/openai/chat/completions"),
    ("google", "gemini-3.5-flash-lite", "https://generativelanguage.googleapis.com/v1beta/openai/chat/completions"),
    ("google", "gemini-flash-lite-latest", "https://generativelanguage.googleapis.com/v1beta/openai/chat/completions"),
    ("google", "gemini-robotics-er-2-preview", "https://generativelanguage.googleapis.com/v1beta/openai/chat/completions"),
    ("google", "gemini-3-flash-preview", "https://generativelanguage.googleapis.com/v1beta/openai/chat/completions"),
    ("google", "gemini-3.1-flash-lite", "https://generativelanguage.googleapis.com/v1beta/openai/chat/completions"),
    ("google", "gemma-4-26b-a4b-it", "https://generativelanguage.googleapis.com/v1beta/openai/chat/completions"),
    ("google", "gemma-4-31b-it", "https://generativelanguage.googleapis.com/v1beta/openai/chat/completions"),
    ("google", "gemini-3.1-flash-lite-preview", "https://generativelanguage.googleapis.com/v1beta/openai/chat/completions"),
    ("google", "gemini-3.5-transcribe", "https://generativelanguage.googleapis.com/v1beta/openai/chat/completions"),
    ("google", "gemini-3.8-flash-lite-tts", "https://generativelanguage.googleapis.com/v1beta/openai/chat/completions"),
    ("google", "gemini-3.8-flash-tts", "https://generativelanguage.googleapis.com/v1beta/openai/chat/completions"),
    ("google", "gemini-4-hydrogen", "https://generativelanguage.googleapis.com/v1beta/openai/chat/completions"),
]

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
    return ""

def _payload_variants(provider, model_id, prompt):
    base = {
        "model": model_id,
        "messages": [{"role": "user", "content": prompt}],
        "max_tokens": 8192,
        "temperature": 0.1,
    }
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

def run_challenge(provider, model_id, endpoint, challenge):
    api_key = get_api_key(provider)
    t0 = time.time()
    last_err = ""
    for body in _payload_variants(provider, model_id, challenge["prompt"]):
        payload = json.dumps(body).encode("utf-8")
        req = urllib.request.Request(
            endpoint, data=payload,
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
                    "model": model_id,
                    "challenge": challenge["name"],
                    "score": score,
                    "checks": results,
                    "latency": latency,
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
        "model": model_id,
        "challenge": challenge["name"],
        "score": 0.0,
        "checks": {},
        "latency": int((time.time() - t0) * 1000),
        "ok": False,
        "error": last_err,
    }

def main():
    CYAN = "\033[1;36m"
    GREEN = "\033[1;32m"
    YELLOW = "\033[1;33m"
    BOLD = "\033[1m"
    DIM = "\033[2m"
    NC = "\033[0m"

    active_models = [m for m in MODELS if get_api_key(m[0])]
    skipped = [m[1] for m in MODELS if not get_api_key(m[0])]

    print(f"\n{CYAN}{'='*70}{NC}")
    print(f"{BOLD}>> ATHENAFUSIONX CODING BENCHMARK{NC}")
    print(f"{CYAN}{'='*70}{NC}")
    print(f"Testing {BOLD}{len(active_models)}{NC} models on {BOLD}{len(CHALLENGES)}{NC} coding challenges...")
    if skipped:
        print(f"{DIM}Skipped (missing API key): {', '.join(skipped)}{NC}")
    print()

    results = []
    with ThreadPoolExecutor(max_workers=8) as executor:
        futures = {}
        for provider, model_id, endpoint in active_models:
            for challenge in CHALLENGES:
                fut = executor.submit(run_challenge, provider, model_id, endpoint, challenge)
                futures[fut] = (model_id, challenge["name"])

        done = 0
        total = len(futures)
        for f in as_completed(futures):
            done += 1
            model_id, ch_name = futures[f]
            r = f.result()
            results.append(r)
            if r["ok"] and r["score"] >= 0.7:
                status = f"{GREEN}PASS{NC}"
            elif r["ok"]:
                status = f"{YELLOW}WARN{NC}"
            else:
                status = f"\033[1;31mFAIL{NC}"
            score_str = f"{r['score']:.0%}" if r["ok"] else "ERR"
            err_note = f"  [{r.get('error', '')[:90]}]" if not r["ok"] else ""
            print(f"  [{done}/{total}] {status} {model_id:<45} {ch_name:<25} {score_str}  ({r['latency']}ms){err_note}")

    print(f"\n{CYAN}{'='*70}{NC}")
    print(f"{BOLD}>> CODING ABILITY RANKING{NC}")
    print(f"{CYAN}{'='*70}{NC}\n")

    model_scores = {}
    for r in results:
        m = r["model"]
        if m not in model_scores:
            model_scores[m] = {"total": 0, "count": 0, "challenges": {}}
        model_scores[m]["total"] += r["score"]
        model_scores[m]["count"] += 1
        model_scores[m]["challenges"][r["challenge"]] = r["score"]

    ranked = sorted(model_scores.items(), key=lambda x: x[1]["total"] / max(x[1]["count"], 1), reverse=True)

    header = f"{'RANK':<5} {'AVG':<7} {'MODEL':<45} {'syntax':<8} {'weights':<8} {'errors':<8} {'longform':<8}"
    print(header)
    print("-" * 92)

    for i, (model, data) in enumerate(ranked):
        avg = data["total"] / max(data["count"], 1)
        ch = data["challenges"]
        if i < 3:
            color = "\033[1;32m"
        elif i < 6:
            color = "\033[1;33m"
        else:
            color = "\033[2m"
        print(
            f"{color}{i+1:<5} {avg:<7.0%} {model:<45} "
            f"{ch.get('syntax_precision', 0):<8.0%} {ch.get('weight_usage', 0):<8.0%} "
            f"{ch.get('error_comprehension', 0):<8.0%} {ch.get('long_form_coherence', 0):<8.0%}{NC}"
        )

    print(f"\n{CYAN}{'='*70}{NC}")
    print(f"{BOLD}>> RECOMMENDED CODER CONFIGURATION:{NC}\n")

    if ranked:
        best = ranked[0]
        second = ranked[1] if len(ranked) > 1 else ranked[0]
        best_syntax = max(ranked, key=lambda x: x[1]["challenges"].get("syntax_precision", 0))
        best_weights = max(ranked, key=lambda x: x[1]["challenges"].get("weight_usage", 0))
        best_errors = max(ranked, key=lambda x: x[1]["challenges"].get("error_comprehension", 0))
        best_longform = max(ranked, key=lambda x: x[1]["challenges"].get("long_form_coherence", 0))

        avg_best = best[1]["total"] / max(best[1]["count"], 1)
        print(f"  {BOLD}Primary Coder:{NC}        {CYAN}{best[0]}{NC}  (avg {avg_best:.0%})")
        print(f"  {BOLD}Fallback Coder:{NC}      {DIM}{second[0]}{NC}")
        print(f"  {BOLD}Best at syntax:{NC}      {best_syntax[0]}")
        print(f"  {BOLD}Best at weights:{NC}     {best_weights[0]}")
        print(f"  {BOLD}Best at errors:{NC}      {best_errors[0]}")
        print(f"  {BOLD}Best at long-form:{NC}   {best_longform[0]}")

        with open(".env.coding_ranking", "w") as f:
            f.write("# Generated by scout_coding.py\n")
            f.write(f"NEXUS_CODER_MODEL={best[0]}\n")
            f.write(f"NEXUS_CODER_FALLBACK={second[0]}\n")
            f.write(f"NEXUS_CODER_BEST_SYNTAX={best_syntax[0]}\n")
            f.write(f"NEXUS_CODER_BEST_WEIGHTS={best_weights[0]}\n")
            f.write(f"NEXUS_CODER_BEST_ERRORS={best_errors[0]}\n")
            f.write(f"NEXUS_CODER_BEST_LONGFORM={best_longform[0]}\n")
        print(f"\n  {GREEN}Saved to .env.coding_ranking{NC}")

if __name__ == "__main__":
    main()
