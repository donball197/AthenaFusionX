#!/usr/bin/env python3
"""Strict per-setting MiniMax/Kimi reasoning benchmark."""

import argparse
import importlib
import json
import os
import statistics
import sys
import time
import types
import urllib.error
import urllib.request
from datetime import datetime, timezone
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT))

ENDPOINT = "https://integrate.api.nvidia.com/v1/chat/completions"

MODELS = [
    "minimaxai/minimax-m3.1-flash",
    "moonshotai/kimi-k3.1-pro",
    "qwen/qwen4-35b-a3b",
]

SETTINGS = {
    "baseline": {},
    "reasoning_none": {"reasoning_effort": "none"},
    "reasoning_low": {"reasoning_effort": "low"},
    "reasoning_medium": {"reasoning_effort": "medium"},
    "reasoning_high": {"reasoning_effort": "high"},
    "thinking_on": {
        "chat_template_kwargs": {"enable_thinking": True}
    },
    "thinking_off": {
        "chat_template_kwargs": {"enable_thinking": False}
    },
    "thinking_false": {
        "chat_template_kwargs": {"thinking": False}
    },
}


def load_nvidia_key():
    config = {}
    for path in (ROOT / "environment/.env", ROOT / ".env"):
        if path.is_file():
            for line in path.read_text(
                encoding="utf-8", errors="replace"
            ).splitlines():
                line = line.strip()
                if line and not line.startswith("#") and "=" in line:
                    k, v = line.split("=", 1)
                    config[k.strip()] = v.strip().strip('"').strip("'")
            break
    return config.get("NVIDIA_API_KEY") or os.environ.get(
        "NVIDIA_API_KEY", ""
    )


def load_existing_benchmark_helpers():
    # The original benchmark imports two optional scout modules.
    # Stub them so we can reuse its task/scoring helpers without
    # depending on those modules or invoking its original main().
    stub = types.ModuleType("scout_coding_v4")
    stub.api_key = lambda provider: ""
    sys.modules["scout_coding_v4"] = stub

    stub2 = types.ModuleType("scout_coding_v4_1")
    sys.modules["scout_coding_v4_1"] = stub2

    return importlib.import_module("scripts.model_stress_test")


def response_text(obj):
    choices = obj.get("choices") or []
    if not choices:
        return ""
    message = choices[0].get("message") or {}
    content = message.get("content", "")
    if isinstance(content, str):
        return content
    if isinstance(content, list):
        parts = []
        for item in content:
            if isinstance(item, dict):
                parts.append(item.get("text", ""))
        return "\n".join(parts)
    return str(content or "")


def request_once(model, setting_name, setting, prompt,
                 max_tokens, key, timeout, retries):
    body = {
        "model": model,
        "messages": [{"role": "user", "content": prompt}],
        "max_tokens": max_tokens,
        "temperature": 0.1,
    }
    body.update(setting)

    encoded = json.dumps(body).encode("utf-8")
    headers = {
        "Content-Type": "application/json",
        "Authorization": f"Bearer {key}",
    }

    last_status = "error"
    last_error = ""
    total_ms = 0
    rate_limits = 0

    for attempt in range(retries + 1):
        started = time.monotonic()
        req = urllib.request.Request(
            ENDPOINT, data=encoded, headers=headers, method="POST"
        )
        try:
            with urllib.request.urlopen(req, timeout=timeout) as resp:
                obj = json.loads(resp.read().decode("utf-8"))
            elapsed = int((time.monotonic() - started) * 1000)
            raw = response_text(obj)
            if not raw:
                return {
                    "status": "empty_response", "raw": "",
                    "ms": elapsed, "error": "No message content",
                    "setting": setting_name,
                }
            return {
                "status": "ok", "raw": raw, "ms": elapsed,
                "error": "", "setting": setting_name,
                "rate_limits": rate_limits,
            }

        except urllib.error.HTTPError as exc:
            elapsed = int((time.monotonic() - started) * 1000)
            total_ms += elapsed
            code = exc.code
            try:
                detail = exc.read().decode("utf-8", "replace")[:1000]
            except Exception:
                detail = str(exc)

            last_error = f"HTTP {code}: {detail}"
            if code in (400, 422):
                last_status = "unsupported"
                break
            if code == 404:
                last_status = "not_found"
                break
            if code == 429:
                rate_limits += 1
                last_status = "rate_limited"
                if attempt < retries:
                    time.sleep(3.0 * (attempt + 1))
                    continue
                break
            last_status = f"http_{code}"
            if attempt < retries and code >= 500:
                time.sleep(2.0)
                continue
            break

        except Exception as exc:
            elapsed = int((time.monotonic() - started) * 1000)
            total_ms += elapsed
            msg = str(exc)
            last_error = msg[:1000]
            if isinstance(exc, TimeoutError) or "timed out" in msg.lower():
                last_status = "timeout"
            else:
                last_status = "connection_error"
            break

    return {
        "status": last_status,
        "raw": "",
        "ms": total_ms,
        "error": last_error,
        "setting": setting_name,
        "rate_limits": rate_limits,
    }


def score_task(stress, task_id, spec, raw, clean, torch_py):
    if task_id == "T1":
        return stress.score_t1(raw, clean, torch_py)
    if task_id == "T2":
        return stress.score_t2(raw, spec["orig"], torch_py)
    if task_id == "T3":
        return stress.score_t3(raw, spec["orig"], torch_py)
    if task_id == "T4":
        return stress.score_t4(raw, spec["orig"], torch_py)
    if task_id == "T5":
        return stress.score_t5(raw)
    return stress.score_t6(raw)


def percentile95(values):
    if not values:
        return 0
    ordered = sorted(values)
    return ordered[min(len(ordered) - 1, int(0.95 * (len(ordered) - 1)))]


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--timeout", type=int, default=90)
    parser.add_argument("--delay", type=float, default=1.5)
    parser.add_argument("--retries", type=int, default=2)
    parser.add_argument(
        "--settings", nargs="*", choices=list(SETTINGS),
        default=list(SETTINGS),
    )
    parser.add_argument(
        "--models", nargs="+", default=MODELS
    )
    parser.add_argument(
        "--output",
        default="model_reasoning_settings_20261215.json",
    )
    parser.add_argument("--dry-run", action="store_true")
    args = parser.parse_args()

    output_path = ROOT / args.output
    if output_path.exists() and not args.dry_run:
        print(f"REFUSING TO OVERWRITE EXISTING FILE: {output_path}")
        return 2

    key = load_nvidia_key()
    if not key:
        print("ERROR: NVIDIA_API_KEY not found. No requests sent.")
        return 2

    stress = load_existing_benchmark_helpers()
    tasks = stress.build_tasks()
    torch_py = stress.find_torch_python()

    total = len(args.models) * len(args.settings) * len(tasks)

    print("=" * 76)
    print("ATHENAFUSIONX — STRICT REASONING SETTINGS BENCHMARK")
    print("=" * 76)
    print(f"Models:       {len(args.models)}")
    print(f"Settings:     {len(args.settings)}")
    print(f"Tasks/setting:{len(tasks)}")
    print(f"Max requests: {total}")
    print(f"Timeout:      {args.timeout}s")
    print(f"Retries:      {args.retries} (same payload only)")
    print(f"Torch Python: {torch_py or 'not available'}")
    print(f"Output:       {output_path}")
    print("API key:      loaded (value hidden)")
    print()

    for model in args.models:
        print(f"  MODEL {model}")
    for setting in args.settings:
        print(f"  SETTING {setting}: {SETTINGS[setting]}")

    if args.dry_run:
        print("\nDry run complete. No API requests sent.")
        return 0

    results = []
    completed = 0

    for model in args.models:
        for setting_name in args.settings:
            setting = SETTINGS[setting_name]
            print(f"\n{'=' * 70}")
            print(f"MODEL: {model}")
            print(f"SETTING: {setting_name}")
            print(f"{'=' * 70}")

            task_results = {}
            successful_ms = []
            total_points = 0
            total_possible = 0
            rate_limits = 0

            for task_id, spec in tasks.items():
                completed += 1
                print(
                    f"\n[{completed}/{total}] {task_id} "
                    f"({spec['role']}) ...",
                    flush=True,
                )

                result = request_once(
                    model=model,
                    setting_name=setting_name,
                    setting=setting,
                    prompt=spec["prompt"],
                    max_tokens=spec.get("max_tok", 4096),
                    key=key,
                    timeout=args.timeout,
                    retries=args.retries,
                )

                status = result["status"]
                rate_limits += result.get("rate_limits", 0)

                record = {
                    "status": status,
                    "ms": result["ms"],
                    "setting": setting_name,
                    "max": spec["max"],
                    "pts": 0,
                    "ratio": 0.0,
                }

                if status == "ok":
                    raw = result["raw"]
                    clean = stress.base._strip_think_and_fences(raw)
                    pts, note = score_task(
                        stress, task_id, spec, raw, clean, torch_py
                    )
                    record.update({
                        "pts": pts,
                        "ratio": pts / spec["max"],
                        "note": note,
                    })
                    total_points += pts
                    total_possible += spec["max"]
                    successful_ms.append(result["ms"])
                    print(
                        f"OK {pts}/{spec['max']} "
                        f"{result['ms']}ms — {note}",
                        flush=True,
                    )
                else:
                    record["error"] = result.get("error", "")[:1000]
                    total_possible += spec["max"]
                    print(
                        f"{status.upper()} {result['ms']}ms "
                        f"{record['error'][:180]}",
                        flush=True,
                    )

                task_results[task_id] = record
                time.sleep(args.delay)

            ok_count = sum(
                1 for item in task_results.values()
                if item["status"] == "ok"
            )
            quality = (
                round(100 * total_points / total_possible, 2)
                if total_possible else 0
            )
            availability = round(100 * ok_count / len(tasks), 2)

            entry = {
                "model": model,
                "setting": setting_name,
                "parameters": setting,
                "tasks": task_results,
                "ok_tasks": ok_count,
                "total_tasks": len(tasks),
                "quality_pct": quality,
                "availability_pct": availability,
                "avg_ms": (
                    int(statistics.mean(successful_ms))
                    if successful_ms else 0
                ),
                "p95_ms": percentile95(successful_ms),
                "rate_limits": rate_limits,
                "timestamp": datetime.now(timezone.utc).isoformat(),
            }
            results.append(entry)

            print(
                f"\nRESULT: quality={quality}% "
                f"availability={availability}% "
                f"avg={entry['avg_ms']}ms "
                f"p95={entry['p95_ms']}ms "
                f"429s={rate_limits}"
            )

            # Save after every setting so interrupted runs retain progress.
            output_path.write_text(
                json.dumps({
                    "created": datetime.now(timezone.utc).isoformat(),
                    "endpoint": ENDPOINT,
                    "models": args.models,
                    "settings": args.settings,
                    "results": results,
                }, indent=2),
                encoding="utf-8",
            )

    print("\n" + "=" * 90)
    print("FINAL COMPARISON")
    print("=" * 90)
    print(
        f"{'MODEL':34} {'SETTING':20} {'QUALITY':>9} "
        f"{'AVAIL':>8} {'AVG MS':>9} {'P95 MS':>9}"
    )
    print("-" * 90)

    for entry in sorted(
        results,
        key=lambda x: (
            x["model"],
            -x["quality_pct"],
            -x["availability_pct"],
        ),
    ):
        print(
            f"{entry['model'][:34]:34} "
            f"{entry['setting'][:20]:20} "
            f"{entry['quality_pct']:8.2f}% "
            f"{entry['availability_pct']:7.2f}% "
            f"{entry['avg_ms']:9d} "
            f"{entry['p95_ms']:9d}"
        )

    print(f"\nSaved results: {output_path}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
