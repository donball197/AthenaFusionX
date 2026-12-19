#!/usr/bin/env python3
"""Probe the remaining AthenaFusionX models for reasoning/thinking behavior."""

import argparse
import hashlib
import json
import os
import time
import urllib.error
import urllib.request
from datetime import datetime, timezone

GOOGLE_URL = "https://generativelanguage.googleapis.com/v1beta/openai/chat/completions"
NVIDIA_URL = "https://integrate.api.nvidia.com/v1/chat/completions"

RESULTS_PATH = "probe_rest_results.json"

ALREADY_PROBED = {
    ("google", "gemini-4-neon"),
    ("google", "gemini-4-hydrogen"),
    ("google", "gemini-3.1-flash-lite"),
    ("nvidia", "nvidia/nemotron-3-ultra-550b-a55b"),
    ("nvidia", "qwen/qwen4-35b-a3b"),
}

NON_CODER = {
    ("google", "gemini-transcribe-1"),
    ("google", "gemini-3.5-transcribe"),
    ("google", "gemini-3.8-flash-lite-tts"),
    ("google", "gemini-3.8-flash-tts"),
    ("google", "gemini-robotics-er-2-preview"),
    ("nvidia", "nvidia/llama-3.1-nemotron-safety-guard-8b-v3"),
    ("nvidia", "nvidia/riva-translate-4b-instruct-v2"),
}

ALL_MODELS = [
    ("nvidia", "nvidia/nemotron-3.5-lightning-30b-a3b"),
    ("nvidia", "poolside/laguna-xs-2.1"),
    ("nvidia", "nvidia/nemotron-3.5-bolt-e4b"),
    ("nvidia", "nvidia/nemotron-3-nano-omni-30b-a3b-reasoning"),
    ("nvidia", "stepfun-ai/step-5-preview"),
    ("nvidia", "mistralai/mistral-large-4-1t-a52b"),
    ("nvidia", "nvidia/ising-calibration-1.5-31b"),
    ("nvidia", "moonshotai/kimi-k3.1-pro"),
    ("nvidia", "thinkingmachines/inkling-2-small"),
    ("nvidia", "minimaxai/minimax-m3.1-flash"),
    ("nvidia", "z-ai/glm-5.3-flash"),
    ("nvidia", "nvidia/llama-3.1-nemotron-safety-guard-8b-v3"),
    ("nvidia", "nvidia/riva-translate-4b-instruct-v2"),
    ("google", "gemini-2.5-flash-lite"),
    ("google", "gemini-3.5-flash-lite"),
    ("google", "gemini-flash-lite-latest"),
    ("google", "gemini-3-flash-preview"),
    ("google", "gemma-4-26b-a4b-it"),
    ("google", "gemma-4-31b-it"),
    ("google", "gemini-3.1-flash-lite-preview"),
    ("google", "gemini-transcribe-1"),
    ("google", "gemini-3.5-transcribe"),
    ("google", "gemini-3.8-flash-lite-tts"),
    ("google", "gemini-3.8-flash-tts"),
    ("google", "gemini-3.6-flash"),
    ("google", "gemini-3.8-flash"),
    ("google", "gemini-omni-1.2-flash"),
    ("google", "gemini-helium"),
    ("google", "gemini-4-helium"),
    ("google", "gemini-4-neon"),
    ("google", "gemini-4-carbon"),
    ("google", "gemini-4-neon-cyber-permissive"),
    ("google", "gemini-4-carbon-cyber-permissive"),
]

PROMPT = (
    "Implement a deterministic Python function `rms_norm_ref(x, w, eps=1e-5)` "
    "using torch tensors and return only code."
)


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


def get_key(env: dict, provider: str) -> str:
    if provider == "google":
        return env.get("GEMINI_API_KEY") or env.get("GOOGLE_API_KEY") or os.environ.get("GEMINI_API_KEY", "")
    return env.get("NVIDIA_API_KEY") or os.environ.get("NVIDIA_API_KEY", "")


def candidates_for(provider: str, model: str, max_tokens: int):
    base = {
        "model": model,
        "messages": [{"role": "user", "content": PROMPT}],
        "max_tokens": max_tokens,
        "temperature": 0.1,
    }
    if provider == "google":
        if model.startswith("gemini-2.5"):
            return [
                ("default", base),
                ("effort_low", {**base, "reasoning_effort": "low"}),
                ("effort_high", {**base, "reasoning_effort": "high"}),
            ]
        levels = ["low", "medium", "high"]
        if model in ("gemini-4-neon", "gemini-4-hydrogen"):
            levels.append("xhigh")
        return [(lvl, {**base, "reasoning_effort": lvl}) for lvl in levels]

    return [
        ("default", base),
        ("tmpl_no_think", {**base, "chat_template_kwargs": {"enable_thinking": False, "clear_thinking": True}}),
        ("effort_low", {**base, "reasoning_effort": "low"}),
        ("effort_high", {**base, "reasoning_effort": "high"}),
    ]


def post_with_retry(url: str, key: str, body: dict, timeout: int, retries: int = 2):
    payload = json.dumps(body).encode("utf-8")
    delay = 1.5
    for attempt in range(retries + 1):
        req = urllib.request.Request(
            url,
            data=payload,
            headers={
                "Content-Type": "application/json",
                "Authorization": f"Bearer {key}",
            },
        )
        t0 = time.time()
        try:
            with urllib.request.urlopen(req, timeout=timeout) as resp:
                data = json.loads(resp.read().decode("utf-8"))
                return 200, int((time.time() - t0) * 1000), data, ""
        except urllib.error.HTTPError as e:
            ms = int((time.time() - t0) * 1000)
            err = e.read().decode("utf-8", "replace")[:80].replace("\n", " ")
            if e.code in (429, 503) and attempt < retries:
                time.sleep(delay)
                delay *= 2
                continue
            return e.code, ms, None, f"HTTP {e.code}: {err}"
        except Exception as e:
            return 0, int((time.time() - t0) * 1000), None, str(e)[:80]
    return 0, 0, None, "retry exhausted"


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--provider", choices=("google", "nvidia"), help="Restrict to one provider.")
    ap.add_argument("--include-probed", action="store_true", help="Re-probe the 5 already-tested models.")
    ap.add_argument("--include-non-coders", action="store_true", help="Include transcribe/tts/robotics/guard.")
    ap.add_argument("--max-tokens", type=int, default=8192)
    ap.add_argument("--timeout", type=int, default=120)
    ap.add_argument("--pause-ms", type=int, default=350, help="Delay between requests to curb 429s.")
    args = ap.parse_args()

    env = load_env()
    records = []

    targets = []
    for provider, model in ALL_MODELS:
        if args.provider and provider != args.provider:
            continue
        if not args.include_probed and (provider, model) in ALREADY_PROBED:
            continue
        if not args.include_non_coders and (provider, model) in NON_CODER:
            continue
        targets.append((provider, model))

    for provider, model in targets:
        key = get_key(env, provider)
        if not key:
            print(f"Skipping {provider}/{model}: missing API key.\n")
            continue
        url = GOOGLE_URL if provider == "google" else NVIDIA_URL
        print(f"Probing {provider}/{model} (max_tokens={args.max_tokens})")
        print(f"{'VARIANT':<18} {'STATUS':<8} {'MS':<7} {'FINISH':<9} {'CHARS':<7} {'HASH':<10} {'NOTE'}")
        print("-" * 92)

        for label, body in candidates_for(provider, model, args.max_tokens):
            code, ms, data, err = post_with_retry(url, key, body, args.timeout)
            if code == 200 and data:
                choice = data["choices"][0]
                msg = choice.get("message", {})
                content = msg.get("content") or ""
                finish = choice.get("finish_reason") or "?"
                digest = hashlib.sha256(content.strip().encode()).hexdigest()[:8] if content else "-"
                usage = data.get("usage") or {}
                r_tok = (usage.get("completion_tokens_details") or {}).get("reasoning_tokens", 0)
                note = f"r_tok={r_tok}" if r_tok else ""
                print(f"{label:<18} {'200 OK':<8} {ms:<7d} {finish:<9} {len(content):<7d} {digest:<10} {note}")
                records.append({
                    "provider": provider, "model": model, "variant": label,
                    "ok": True, "status": 200, "ms": ms, "finish": finish,
                    "chars": len(content), "hash": digest, "reasoning_tokens": r_tok,
                })
            else:
                print(f"{label:<18} {str(code):<8} {ms:<7d} {'err':<9} {0:<7d} {'-':<10} {err}")
                records.append({
                    "provider": provider, "model": model, "variant": label,
                    "ok": False, "status": code, "ms": ms, "error": err,
                })
            if args.pause_ms > 0:
                time.sleep(args.pause_ms / 1000.0)
        print()

    out = {
        "timestamp": datetime.now(timezone.utc).isoformat(),
        "max_tokens": args.max_tokens,
        "records": records,
    }
    with open(RESULTS_PATH, "w") as f:
        json.dump(out, f, indent=2)
    print(f"Saved {len(records)} probe records to {RESULTS_PATH}")


if __name__ == "__main__":
    main()
