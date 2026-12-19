#!/usr/bin/env python3
"""Targeted reasoning/thinking knob probe for AthenaFusionX."""

import argparse
import hashlib
import json
import os
import time
import urllib.error
import urllib.request

GOOGLE_URL = "https://generativelanguage.googleapis.com/v1beta/openai/chat/completions"
NVIDIA_URL = "https://integrate.api.nvidia.com/v1/chat/completions"

PROMPT = (
    "Implement a deterministic Python function `rms_norm_ref(x, w, eps=1e-5)` "
    "using torch tensors and return only code."
)

SHORTLIST = [
    ("google", "gemini-4-neon"),
    ("google", "gemini-4-hydrogen"),
    ("google", "gemini-3.1-flash-lite"),
    ("nvidia", "nvidia/nemotron-3-ultra-550b-a55b"),
    ("nvidia", "qwen/qwen4-35b-a3b"),
]


def load_env():
    env = {}
    for path in ("environment/.env", ".env", "../.env"):
        if os.path.exists(path):
            with open(path) as f:
                for line in f:
                    line = line.strip()
                    if line and not line.startswith("#") and "=" in line:
                        k, v = line.split("=", 1)
                        env[k.strip()] = v.strip().strip('"').strip("'")
            break
    return env


def candidates_for(provider: str, model: str, max_tokens: int):
    base = {
        "model": model,
        "messages": [{"role": "user", "content": PROMPT}],
        "max_tokens": max_tokens,
        "temperature": 0.1,
    }
    if provider == "google":
        # OpenAI-compat layer maps reasoning_effort to Gemini thinking levels/budgets
        levels = ["minimal", "low", "medium", "high"]
        if model in ("gemini-4-neon", "gemini-4-hydrogen"):
            levels.append("xhigh")
        return [(lvl, {**base, "reasoning_effort": lvl}) for lvl in levels]

    # NIM deployments vary in whether they honor reasoning_effort or chat_template_kwargs
    return [
        ("default", base),
        ("effort_low", {**base, "reasoning_effort": "low"}),
        ("effort_high", {**base, "reasoning_effort": "high"}),
        ("tmpl_think_false", {**base, "chat_template_kwargs": {"thinking": False}}),
        ("tmpl_enable_think_false", {**base, "chat_template_kwargs": {"enable_thinking": False, "clear_thinking": True}}),
        ("tmpl_enable_think_true", {**base, "chat_template_kwargs": {"enable_thinking": True}}),
    ]


def get_key(env: dict, provider: str) -> str:
    if provider == "google":
        return env.get("GEMINI_API_KEY") or env.get("GOOGLE_API_KEY") or os.environ.get("GEMINI_API_KEY", "")
    return env.get("NVIDIA_API_KEY") or os.environ.get("NVIDIA_API_KEY", "")


def probe_one(provider: str, model: str, key: str, max_tokens: int, timeout: int):
    url = GOOGLE_URL if provider == "google" else NVIDIA_URL
    print(f"Probing {provider}/{model} (max_tokens={max_tokens})\n")
    print(f"{'VARIANT':<26} {'STATUS':<8} {'MS':<7} {'FINISH':<10} {'OUT_CHARS':<9} {'HASH':<10} {'NOTE'}")
    print("-" * 96)

    for label, body in candidates_for(provider, model, max_tokens):
        req = urllib.request.Request(
            url,
            data=json.dumps(body).encode("utf-8"),
            headers={
                "Content-Type": "application/json",
                "Authorization": f"Bearer {key}",
            },
        )
        t0 = time.time()
        try:
            with urllib.request.urlopen(req, timeout=timeout) as resp:
                data = json.loads(resp.read().decode("utf-8"))
                ms = int((time.time() - t0) * 1000)
                choice = data["choices"][0]
                msg = choice.get("message", {})
                content = msg.get("content") or ""
                finish = choice.get("finish_reason") or "?"
                digest = hashlib.sha256(content.strip().encode()).hexdigest()[:8] if content else "-"
                extra = []
                for field in ("reasoning_content", "reasoning", "thinking"):
                    if msg.get(field):
                        extra.append(f"{field}={len(str(msg[field]))}c")
                usage = data.get("usage") or {}
                details = usage.get("completion_tokens_details") or {}
                if details.get("reasoning_tokens"):
                    extra.append(f"r_tok={details['reasoning_tokens']}")
                print(
                    f"{label:<26} {'200 OK':<8} {ms:<7d} {finish:<10} "
                    f"{len(content):<9d} {digest:<10} {' '.join(extra)}"
                )
        except urllib.error.HTTPError as e:
            ms = int((time.time() - t0) * 1000)
            err = e.read().decode("utf-8", "replace")[:60].replace("\n", " ")
            print(f"{label:<26} {f'HTTP {e.code}':<8} {ms:<7d} {'err':<10} {0:<9d} {'-':<10} {err}")
        except Exception as e:
            ms = int((time.time() - t0) * 1000)
            print(f"{label:<26} {'ERR':<8} {ms:<7d} {'err':<10} {0:<9d} {'-':<10} {str(e)[:60]}")
    print()


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--provider", choices=("google", "nvidia"))
    ap.add_argument("--model")
    ap.add_argument("--shortlist", action="store_true", help="Probe preset Google and NVIDIA coding models.")
    ap.add_argument("--max-tokens", type=int, default=4096)
    ap.add_argument("--timeout", type=int, default=120)
    args = ap.parse_args()

    env = load_env()
    if args.shortlist:
        targets = SHORTLIST
    elif args.provider and args.model:
        targets = [(args.provider, args.model)]
    else:
        ap.error("Pass --shortlist or both --provider and --model.")

    for provider, model in targets:
        key = get_key(env, provider)
        if not key:
            print(f"Skipping {provider}/{model}: missing API key.\n")
            continue
        probe_one(provider, model, key, args.max_tokens, args.timeout)


if __name__ == "__main__":
    main()
