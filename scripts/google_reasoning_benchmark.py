#!/usr/bin/env python3
"""Strict Gemini/Gemma reasoning-settings benchmark for AthenaFusionX."""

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

ENDPOINT = (
    "https://generativelanguage.googleapis.com/"
    "v1beta/openai/chat/completions"
)

# Candidate inventory gathered from existing AthenaFusionX model references.
# Presence here means candidate for probing, not confirmed API availability.
MODELS = [
    "gemini-robotics-er-2-preview",
    "gemini-2.5-flash-lite",
    "gemini-flash-lite-latest",
    "gemini-3.5-flash-lite",
    "gemini-3.1-flash-lite",
    "gemini-3.1-flash-lite-preview",
    "gemini-3.5-flash",
    "gemini-3.6-flash",
    "gemini-3.7-flash",
    "gemini-3.8-flash",
    "gemini-3-flash-preview",
    "gemini-3.1-pro-preview",
    "gemini-4-hydrogen",
    "gemini-4-neon",
    "gemma-4-26b-a4b-it",
    "gemma-4-31b-it",
]

# These are the Google settings already used by model_stress_test.py.
# Do not silently substitute another setting when one is rejected.
SETTINGS = {
    "baseline": {},
    "reasoning_none": {"reasoning_effort": "none"},
    "reasoning_minimal": {"reasoning_effort": "minimal"},
    "reasoning_low": {"reasoning_effort": "low"},
}

TASK_IDS = ["T1", "T2", "T3", "T4", "T5", "T6"]


def load_google_config():
    """Read Google credentials/config without printing or changing secrets."""
    config = {}

    for path in (ROOT / "environment/.env", ROOT / ".env"):
        if not path.is_file():
            continue

        for original in path.read_text(
            encoding="utf-8", errors="replace"
        ).splitlines():
            line = original.strip()
            if not line or line.startswith("#"):
                continue
            if line.startswith("export "):
                line = line[7:].strip()
            if "=" not in line:
                continue

            name, value = line.split("=", 1)
            value = value.strip()
            if len(value) >= 2 and value[0] == value[-1] and value[0] in "\"'":
                value = value[1:-1]

            config[name.strip()] = value

        break

    key = (
        os.environ.get("GEMINI_API_KEY")
        or os.environ.get("GOOGLE_API_KEY")
        or config.get("GEMINI_API_KEY")
        or config.get("GOOGLE_API_KEY")
        or ""
    )

    endpoint = (
        os.environ.get("GOOGLE_ENDPOINT")
        or config.get("GOOGLE_ENDPOINT")
        or ENDPOINT
    )

    return key, endpoint


def load_benchmark_helpers():
    """Reuse the existing task/scoring code without optional scout modules."""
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
        return "\n".join(
            item.get("text", "")
            for item in content
            if isinstance(item, dict)
        )

    return str(content or "")


def request_once(
    model, setting_name, setting, prompt, max_tokens,
    key, endpoint, timeout, retries,
):
    body = {
        "model": model,
        "messages": [{"role": "user", "content": prompt}],
        "max_tokens": max_tokens,
        "temperature": 0.1,
    }
    body.update(setting)

    # Serialize once: every retry sends the exact same payload.
    encoded = json.dumps(body).encode("utf-8")
    headers = {
        "Content-Type": "application/json",
        "Authorization": f"Bearer {key}",
    }

    rate_limits = 0
    total_ms = 0
    last_error = ""

    for attempt in range(retries + 1):
        request = urllib.request.Request(
            endpoint,
            data=encoded,
            headers=headers,
            method="POST",
        )
        started = time.monotonic()

        try:
            with urllib.request.urlopen(request, timeout=timeout) as response:
                obj = json.loads(response.read().decode("utf-8"))

            elapsed = int((time.monotonic() - started) * 1000)
            raw = response_text(obj)

            if not raw.strip():
                return {
                    "status": "empty_response",
                    "raw": "",
                    "ms": total_ms + elapsed,
                    "error": "No message content in API response",
                    "rate_limits": rate_limits,
                }

            return {
                "status": "ok",
                "raw": raw,
                "ms": total_ms + elapsed,
                "error": "",
                "rate_limits": rate_limits,
            }

        except urllib.error.HTTPError as exc:
            elapsed = int((time.monotonic() - started) * 1000)
            total_ms += elapsed

            try:
                detail = exc.read().decode("utf-8", "replace")[:1000]
            except Exception:
                detail = str(exc)

            last_error = f"HTTP {exc.code}: {detail}"

            if exc.code in (400, 422):
                return {
                    "status": "unsupported",
                    "raw": "",
                    "ms": total_ms,
                    "error": last_error,
                    "rate_limits": rate_limits,
                }

            if exc.code == 404:
                return {
                    "status": "not_found",
                    "raw": "",
                    "ms": total_ms,
                    "error": last_error,
                    "rate_limits": rate_limits,
                }

            if exc.code == 429:
                rate_limits += 1
                if attempt < retries:
                    time.sleep(3.0 * (attempt + 1))
                    continue
                return {
                    "status": "rate_limited",
                    "raw": "",
                    "ms": total_ms,
                    "error": last_error,
                    "rate_limits": rate_limits,
                }

            if exc.code >= 500 and attempt < retries:
                time.sleep(2.0)
                continue

            return {
                "status": f"http_{exc.code}",
                "raw": "",
                "ms": total_ms,
                "error": last_error,
                "rate_limits": rate_limits,
            }

        except Exception as exc:
            elapsed = int((time.monotonic() - started) * 1000)
            total_ms += elapsed
            message = str(exc)

            status = (
                "timeout"
                if isinstance(exc, TimeoutError)
                or "timed out" in message.lower()
                else "connection_error"
            )

            return {
                "status": status,
                "raw": "",
                "ms": total_ms,
                "error": message[:1000],
                "rate_limits": rate_limits,
            }

    return {
        "status": "error",
        "raw": "",
        "ms": total_ms,
        "error": last_error,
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


def save_results(path, endpoint, models, settings, tasks, results):
    payload = {
        "created": datetime.now(timezone.utc).isoformat(),
        "endpoint": endpoint,
        "models": models,
        "settings": settings,
        "task_ids": tasks,
        "scoring": {
            "completed_quality_pct":
                "Points / maximum points for successful tasks",
            "availability_adjusted_quality_pct":
                "Points / maximum points for all selected tasks",
            "availability_pct":
                "Successful tasks / selected tasks",
        },
        "results": results,
    }

    path.write_text(json.dumps(payload, indent=2), encoding="utf-8")


def main():
    parser = argparse.ArgumentParser(
        description="Strict Google Gemini/Gemma reasoning benchmark"
    )
    parser.add_argument("--timeout", type=int, default=90)
    parser.add_argument("--delay", type=float, default=1.5)
    parser.add_argument("--retries", type=int, default=2)
    parser.add_argument(
        "--models", nargs="*", choices=MODELS, default=MODELS
    )
    parser.add_argument(
        "--settings", nargs="*", choices=list(SETTINGS),
        default=list(SETTINGS),
    )
    parser.add_argument(
        "--tasks", nargs="*", choices=TASK_IDS, default=TASK_IDS
    )
    parser.add_argument(
        "--output",
        default="google_reasoning_benchmark_20261215.json",
    )
    parser.add_argument("--dry-run", action="store_true")
    args = parser.parse_args()

    if not args.models or not args.settings or not args.tasks:
        print("ERROR: at least one model, setting, and task is required.")
        return 2

    output_path = ROOT / args.output

    if output_path.exists() and not args.dry_run:
        print(f"REFUSING TO OVERWRITE EXISTING FILE: {output_path}")
        return 2

    key, endpoint = load_google_config()

    if not args.dry_run and not key:
        print("ERROR: GEMINI_API_KEY / GOOGLE_API_KEY not found.")
        print("No API requests sent.")
        return 2

    stress = load_benchmark_helpers()
    all_tasks = stress.build_tasks()
    tasks = {task_id: all_tasks[task_id] for task_id in args.tasks}
    torch_py = stress.find_torch_python()

    total = len(args.models) * len(args.settings) * len(tasks)
    max_points = sum(spec["max"] for spec in tasks.values())

    print("=" * 78)
    print("ATHENAFUSIONX — STRICT GOOGLE REASONING SETTINGS BENCHMARK")
    print("=" * 78)
    print(f"Provider:       Google")
    print(f"Endpoint:       {endpoint}")
    print(f"Models:         {len(args.models)}")
    print(f"Settings:       {len(args.settings)}")
    print(f"Tasks/setting:  {len(tasks)}")
    print(f"Max requests:   {total}")
    print(f"Points/run:     {max_points}")
    print(f"Timeout:        {args.timeout}s")
    print(f"Retries:        {args.retries} (identical payload only)")
    print(f"Torch Python:   {torch_py or 'not available'}")
    print(f"Output:         {output_path}")
    print(f"API key:        {'loaded (value hidden)' if key else 'not checked in dry-run'}")
    print()

    for model in args.models:
        print(f"MODEL   {model}")
    for name in args.settings:
        print(f"SETTING {name}: {SETTINGS[name]}")
    print(f"TASKS   {', '.join(args.tasks)}")

    if args.dry_run:
        print("\nDry run complete. No API requests sent.")
        return 0

    results = []
    completed_requests = 0

    for model in args.models:
        for setting_name in args.settings:
            setting = SETTINGS[setting_name]

            print("\n" + "=" * 72)
            print(f"MODEL: {model}")
            print(f"SETTING: {setting_name}")
            print("=" * 72)

            task_results = {}
            successful_ms = []
            total_points = 0
            completed_possible = 0
            rate_limits = 0

            for task_id, spec in tasks.items():
                completed_requests += 1
                print(
                    f"\n[{completed_requests}/{total}] "
                    f"{task_id} ({spec['role']}) ...",
                    flush=True,
                )

                result = request_once(
                    model=model,
                    setting_name=setting_name,
                    setting=setting,
                    prompt=spec["prompt"],
                    max_tokens=spec.get("max_tok", 4096),
                    key=key,
                    endpoint=endpoint,
                    timeout=args.timeout,
                    retries=args.retries,
                )

                status = result["status"]
                rate_limits += result.get("rate_limits", 0)

                record = {
                    "status": status,
                    "ms": result["ms"],
                    "max": spec["max"],
                    "pts": 0,
                    "ratio": 0.0,
                }

                if status == "ok":
                    raw = result["raw"]
                    clean = stress.base._strip_think_and_fences(raw)

                    try:
                        points, note = score_task(
                            stress, task_id, spec, raw, clean, torch_py
                        )
                        points = max(0, min(int(points), spec["max"]))
                        record.update({
                            "pts": points,
                            "ratio": round(points / spec["max"], 4),
                            "note": str(note)[:500],
                        })
                    except Exception as exc:
                        record.update({
                            "status": "scoring_error",
                            "error": str(exc)[:1000],
                        })
                        print(
                            f"SCORING_ERROR {result['ms']}ms — {exc}",
                            flush=True,
                        )
                    else:
                        total_points += points
                        completed_possible += spec["max"]
                        successful_ms.append(result["ms"])
                        print(
                            f"OK {points}/{spec['max']} "
                            f"{result['ms']}ms — {note}",
                            flush=True,
                        )
                else:
                    record["error"] = result.get("error", "")[:1000]
                    print(
                        f"{status.upper()} {result['ms']}ms "
                        f"{record['error'][:180]}",
                        flush=True,
                    )

                task_results[task_id] = record
                time.sleep(args.delay)

            ok_count = sum(
                item["status"] == "ok"
                for item in task_results.values()
            )

            adjusted_quality = (
                round(100 * total_points / max_points, 2)
                if max_points else 0
            )
            completed_quality = (
                round(100 * total_points / completed_possible, 2)
                if completed_possible else 0
            )
            availability = round(100 * ok_count / len(tasks), 2)

            entry = {
                "model": model,
                "setting": setting_name,
                "parameters": setting,
                "tasks": task_results,
                "ok_tasks": ok_count,
                "total_tasks": len(tasks),
                "points": total_points,
                "completed_max_points": completed_possible,
                "all_max_points": max_points,
                "completed_quality_pct": completed_quality,
                "availability_adjusted_quality_pct": adjusted_quality,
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
                f"\nRESULT: completed_quality={completed_quality}% "
                f"adjusted_quality={adjusted_quality}% "
                f"availability={availability}% "
                f"avg={entry['avg_ms']}ms "
                f"p95={entry['p95_ms']}ms "
                f"429s={rate_limits}"
            )

            # Persist after every model/setting pair.
            save_results(
                output_path, endpoint, args.models,
                args.settings, args.tasks, results,
            )

    print("\n" + "=" * 112)
    print("FINAL GOOGLE MODEL COMPARISON")
    print("=" * 112)
    print(
        f"{'MODEL':36} {'SETTING':19} "
        f"{'COMPLETE':>10} {'ADJUSTED':>10} "
        f"{'AVAIL':>8} {'AVG MS':>9} {'P95 MS':>9}"
    )
    print("-" * 112)

    for entry in sorted(
        results,
        key=lambda item: (
            item["model"],
            -item["completed_quality_pct"],
            -item["availability_pct"],
        ),
    ):
        print(
            f"{entry['model'][:36]:36} "
            f"{entry['setting'][:19]:19} "
            f"{entry['completed_quality_pct']:9.2f}% "
            f"{entry['availability_adjusted_quality_pct']:9.2f}% "
            f"{entry['availability_pct']:7.2f}% "
            f"{entry['avg_ms']:9d} "
            f"{entry['p95_ms']:9d}"
        )

    print(f"\nSaved results: {output_path}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
