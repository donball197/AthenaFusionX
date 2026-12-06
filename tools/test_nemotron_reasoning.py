#!/usr/bin/env python3
"""Compare Nemotron 3 Nano Omni reasoning budgets through NVIDIA NIM.

Does not modify .env, model routing, or project source files.
Requires NVIDIA_API_KEY in the current process environment.
"""

import json
import os
import re
import sys
import time
import urllib.error
import urllib.request
from datetime import datetime, timezone
from pathlib import Path

MODEL = "nvidia/nemotron-3-nano-omni-30b-a3b-reasoning"
ENDPOINT = "https://integrate.api.nvidia.com/v1/chat/completions"

# Same questions at every reasoning level.
LEVELS = [
    {"name": "baseline_off", "thinking": False, "budget": None},
    {"name": "level_1", "thinking": True, "budget": 512},
    {"name": "level_2", "thinking": True, "budget": 2048},
    {"name": "level_3", "thinking": True, "budget": 8192},
    {"name": "level_4", "thinking": True, "budget": 16384},
]

SYSTEM = """You are being evaluated on correctness and problem solving.
Solve the task carefully.
Give a concise, checkable rationale with important intermediate results.
State assumptions when needed.
Do not invent facts.
Finish with exactly one line in this format:
ANSWER: <short answer>
Do not provide a private internal thought transcript."""

TASKS = [
    {
        "id": "arithmetic_chain",
        "prompt": """Calculate this exactly:
Start with 12. Multiply by 3. Subtract 8. Divide the result by 2.
Show the intermediate numerical results and give the final answer.""",
        "expected": "14",
    },
    {
        "id": "sequence",
        "prompt": """Find the next number in this sequence:
2, 6, 12, 20, 30, ?
Explain the pattern and give the next number.""",
        "expected": "42",
    },
    {
        "id": "constraint_order",
        "prompt": """Four jobs A, B, C, and D must be scheduled.
The constraints are:
- B must occur before A.
- A must occur before C.
- B must occur before C.
- C must occur before D.

Give the complete valid order. Explain why the constraints determine that order.""",
        "expected": "B, A, C, D",
    },
    {
        "id": "code_edge_case",
        "prompt": """Review this Python function:

def second_largest(nums):
    nums = sorted(set(nums))
    return nums[-2]

The intended behavior is to return the second-largest DISTINCT value.
If fewer than two distinct values exist, the function must raise a ValueError.
Identify the required exception type and briefly describe a correct fix.
The final ANSWER line must contain only the exception class name.""",
        "expected": "ValueError",
    },
]


def clean_content(value):
    if value is None:
        return ""
    if isinstance(value, list):
        parts = []
        for item in value:
            if isinstance(item, dict):
                parts.append(str(item.get("text", "")))
            else:
                parts.append(str(item))
        value = "\n".join(parts)
    text = str(value)

    # Do not persist an exposed internal reasoning block if one is returned.
    text = re.sub(
        r"<think>.*?</think>",
        "[reasoning block omitted]",
        text,
        flags=re.IGNORECASE | re.DOTALL,
    )
    return text.strip()


def extract_answer(content):
    matches = re.findall(
        r"(?im)^\s*ANSWER\s*:\s*(.*?)\s*$",
        content,
    )
    return matches[-1].strip() if matches else ""


def answer_matches(actual, expected):
    a = re.sub(r"\s+", " ", actual.strip().lower())
    e = re.sub(r"\s+", " ", expected.strip().lower())

    if expected == "B, A, C, D":
        compact = re.sub(r"[^a-z]", "", a)
        return compact == "bacd"

    if expected == "ValueError":
        return a.strip("` .") == "valueerror"

    return a.strip("` .") == e


def request_model(api_key, level, task):
    payload = {
        "model": MODEL,
        "messages": [
            {"role": "system", "content": SYSTEM},
            {"role": "user", "content": task["prompt"]},
        ],
        "max_tokens": (
            4096 if not level["thinking"]
            else level["budget"] + 2048
        ),
        "temperature": 0.6,
        "top_p": 0.95,
        "stream": False,
        "chat_template_kwargs": {
            "enable_thinking": level["thinking"]
        },
    }

    if level["budget"] is not None:
        payload["reasoning_budget"] = level["budget"]

    body = json.dumps(payload).encode("utf-8")
    req = urllib.request.Request(
        ENDPOINT,
        data=body,
        headers={
            "Authorization": f"Bearer {api_key}",
            "Content-Type": "application/json",
            "Accept": "application/json",
        },
        method="POST",
    )

    last_error = None

    for attempt in range(1, 4):
        started = time.monotonic()

        try:
            with urllib.request.urlopen(req, timeout=300) as response:
                raw = response.read().decode("utf-8", errors="replace")
                elapsed = time.monotonic() - started

            data = json.loads(raw)
            choice = data["choices"][0]
            message = choice.get("message", {})
            content = clean_content(message.get("content"))
            answer = extract_answer(content)

            usage = data.get("usage") or {}

            return {
                "ok": True,
                "elapsed_seconds": round(elapsed, 3),
                "content": content,
                "answer": answer,
                "matched": answer_matches(answer, task["expected"]),
                "finish_reason": choice.get("finish_reason"),
                "prompt_tokens": usage.get("prompt_tokens"),
                "completion_tokens": usage.get("completion_tokens"),
                "total_tokens": usage.get("total_tokens"),
                # Record presence only; do not save private reasoning traces.
                "separate_reasoning_field_present": bool(
                    message.get("reasoning")
                    or message.get("reasoning_content")
                ),
            }

        except urllib.error.HTTPError as exc:
            detail = exc.read().decode("utf-8", errors="replace")
            last_error = f"HTTP {exc.code}: {detail[:1500]}"

            if exc.code not in (429, 500, 502, 503, 504):
                break

        except Exception as exc:
            last_error = f"{type(exc).__name__}: {exc}"

        if attempt < 3:
            time.sleep(attempt * 3)

    return {
        "ok": False,
        "error": last_error or "Unknown request failure",
        "matched": False,
    }


def main():
    api_key = os.environ.get("NVIDIA_API_KEY")
    if not api_key:
        print("[FAIL] NVIDIA_API_KEY is not set in this shell.")
        print("Load your existing environment; this script will not edit .env.")
        return 2

    stamp = datetime.now(timezone.utc).strftime("%Y%m%d_%H%M%S")
    output = Path("logs") / f"nemotron_reasoning_{stamp}.jsonl"
    output.parent.mkdir(parents=True, exist_ok=True)

    results = []
    total = len(LEVELS) * len(TASKS)

    print("=" * 72)
    print("NEMOTRON REASONING BUDGET EVALUATION")
    print(f"Model: {MODEL}")
    print(f"Requests: {total}")
    print(f"Results: {output}")
    print("=" * 72)

    request_number = 0

    with output.open("w", encoding="utf-8") as log:
        for level in LEVELS:
            print(f"\n===== {level['name']} =====")
            print(
                "Thinking:",
                level["thinking"],
                "Budget:",
                level["budget"] if level["budget"] is not None else "off",
            )

            for task in TASKS:
                request_number += 1
                print(
                    f"\n[{request_number}/{total}] "
                    f"{task['id']} ...",
                    flush=True,
                )

                result = request_model(api_key, level, task)

                record = {
                    "model": MODEL,
                    "level": level,
                    "task_id": task["id"],
                    "expected": task["expected"],
                    **result,
                }

                log.write(json.dumps(record, ensure_ascii=False) + "\n")
                log.flush()
                results.append(record)

                if result["ok"]:
                    status = "PASS" if result["matched"] else "ANSWER_MISMATCH"
                    print(
                        f"[{status}] "
                        f"time={result['elapsed_seconds']}s "
                        f"completion_tokens={result.get('completion_tokens')}"
                    )
                    print(f"ANSWER: {result['answer'] or '(missing)'}")
                    if result.get("content"):
                        print("RESPONSE:")
                        print(result["content"][:1800])
                else:
                    print(f"[REQUEST_FAILED] {result.get('error')}")

    print("\n" + "=" * 72)
    print("RESULT SUMMARY")
    print("=" * 72)
    print(f"{'LEVEL':<18} {'PASS':>6} {'FAIL':>6} {'ERROR':>7} {'AVG SEC':>10}")

    for level in LEVELS:
        subset = [
            r for r in results
            if r["level"]["name"] == level["name"]
        ]
        passed = sum(1 for r in subset if r.get("ok") and r.get("matched"))
        errors = sum(1 for r in subset if not r.get("ok"))
        failed = len(subset) - passed - errors

        times = [
            r["elapsed_seconds"]
            for r in subset
            if r.get("ok") and r.get("elapsed_seconds") is not None
        ]
        average = sum(times) / len(times) if times else 0.0

        print(
            f"{level['name']:<18} "
            f"{passed:>6} {failed:>6} {errors:>7} {average:>9.2f}s"
        )

    successful = [r for r in results if r.get("ok")]
    passed = sum(1 for r in successful if r.get("matched"))

    print("-" * 72)
    print(f"Correct answers: {passed}/{total}")
    print(f"Detailed results: {output}")
    print("Evaluation complete.")

    return 0 if len(successful) == total else 1


if __name__ == "__main__":
    sys.exit(main())
