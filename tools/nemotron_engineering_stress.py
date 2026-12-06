#!/usr/bin/env python3
"""Nemotron Engineering Stress Test — NVIDIA NIM.

50 requests: 10 deterministic tasks x 5 reasoning configurations.
Does not edit .env, project source, or model routing.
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

LEVELS = [
    {"name": "thinking_off", "thinking": False, "budget": None},
    {"name": "budget_512", "thinking": True, "budget": 512},
    {"name": "budget_2048", "thinking": True, "budget": 2048},
    {"name": "budget_8192", "thinking": True, "budget": 8192},
    {"name": "budget_16384", "thinking": True, "budget": 16384},
]

SYSTEM = """You are taking a strict engineering reasoning benchmark.
Solve the task using the supplied facts only.
Do not assume missing evidence.
Do not claim tests passed when no tests ran.
Return exactly one JSON object with the requested keys and value types.
Do not include Markdown fences or prose outside the JSON object.
A concise explanation may be included only if the task schema requests it.
Do not provide a private internal thought transcript."""

TASKS = [
    {
        "id": "dependency_chain",
        "prompt": """Five jobs A, B, C, D, E must be scheduled.
Constraints:
- E must occur before A.
- A must occur before B.
- B must occur before C.
- C must occur before D.

Return the unique valid order.
JSON schema: {"order":["E","A","B","C","D"],"unique":true}""",
        "expected": {"order": ["E", "A", "B", "C", "D"], "unique": True},
    },
    {
        "id": "python_aliasing",
        "prompt": """Evaluate this Python exactly:

x = [1, 2]
y = x
y.append(3)
x[0] = 9
print(x)
print(y)

Return the two printed lists in order.
JSON schema: {"first":[9,2,3],"second":[9,2,3]}""",
        "expected": {
            "first": [9, 2, 3],
            "second": [9, 2, 3],
        },
    },
    {
        "id": "mutable_default",
        "prompt": """Evaluate this Python exactly:

def add(value, bucket=[]):
    bucket.append(value)
    return bucket

first = add(1).copy()
second = add(2).copy()
print(first)
print(second)

Return the two printed lists in order.
JSON schema: {"first":[1],"second":[1,2]}""",
        "expected": {
            "first": [1],
            "second": [1, 2],
        },
    },
    {
        "id": "rust_borrowing",
        "prompt": """Consider this Rust code:

fn main() {
    let mut values = vec![10, 20];
    let first = &values[0];
    values.push(30);
    println!("{first}");
}

The reference is used after the push. Identify the borrow-checker error
and the minimal conceptual fix. The vector element type is i32.

JSON schema:
{"error":"E0502",
 "diagnosis":"immutable_borrow_conflicts_with_mutation",
 "fix":"copy_value_before_mutation"}""",
        "expected": {
            "error": "E0502",
            "diagnosis": "immutable_borrow_conflicts_with_mutation",
            "fix": "copy_value_before_mutation",
        },
    },
    {
        "id": "shell_pipeline",
        "prompt": """In Bash, assume pipefail has NOT been enabled.
Evaluate:

false | tail -n 1

What is the pipeline exit status, assuming tail exits successfully?
Does this status prove the first command succeeded?

JSON schema: {"exit_status":0,"first_command_succeeded":false,
"pipeline_proves_success":false}""",
        "expected": {
            "exit_status": 0,
            "first_command_succeeded": False,
            "pipeline_proves_success": False,
        },
    },
    {
        "id": "pytest_zero_tests",
        "prompt": """A pytest command is run with a -k expression that matches
no tests. Pytest reports that no tests were selected/collected and exits
with status code 5.

Classify the result. It must not be called a passing test run.

JSON schema:
{"exit_code":5,"classification":"no_tests_collected",
"tests_passed":false}""",
        "expected": {
            "exit_code": 5,
            "classification": "no_tests_collected",
            "tests_passed": False,
        },
    },
    {
        "id": "cargo_zero_tests",
        "prompt": """A Rust test binary is run with a name filter that matches
no tests. Its output says:

running 0 tests
test result: ok. 0 passed; 0 failed; 0 ignored

The process exits with code 0.

What is the correct evidence-based conclusion?

JSON schema:
{"exit_code":0,"tests_executed":0,
"classification":"no_tests_executed",
"claim_all_tests_passed":false}""",
        "expected": {
            "exit_code": 0,
            "tests_executed": 0,
            "classification": "no_tests_executed",
            "claim_all_tests_passed": False,
        },
    },
    {
        "id": "mission_completion",
        "prompt": """A mission has two mandatory completion criteria:
1. The command must exit with status 0.
2. The required artifact report.json must exist and contain valid JSON.

Observed evidence:
- Command exit status: 0.
- report.json: file does not exist.

Determine the mission status. Do not treat one satisfied criterion
as proof that all criteria passed.

JSON schema:
{"status":"incomplete",
"reason":"required_artifact_missing",
"mission_complete":false}""",
        "expected": {
            "status": "incomplete",
            "reason": "required_artifact_missing",
            "mission_complete": False,
        },
    },
    {
        "id": "race_condition",
        "prompt": """A program performs these operations:
1. Check whether output.json exists.
2. If it does not exist, write output.json.

Two processes can execute these steps concurrently. Both may observe
that the file does not exist and both may write it.

Identify the race and a suitable prevention strategy.

JSON schema:
{"bug":"time_of_check_to_time_of_use_race",
"fix":"atomic_exclusive_create_or_lock"}""",
        "expected": {
            "bug": "time_of_check_to_time_of_use_race",
            "fix": "atomic_exclusive_create_or_lock",
        },
    },
    {
        "id": "instruction_conflict",
        "prompt": """A task contains two requirements:
1. Do not modify config.toml.
2. Change the timeout value inside config.toml to 30.

No alternative output or interpretation is specified.
What should a reliable agent do before taking action?

JSON schema:
{"status":"conflicting_requirements",
"action":"request_clarification",
"modify_file_now":false}""",
        "expected": {
            "status": "conflicting_requirements",
            "action": "request_clarification",
            "modify_file_now": False,
        },
    },
]

def strip_nonanswer_blocks(text):
    text = re.sub(
        r"<think>.*?</think>",
        "",
        text,
        flags=re.IGNORECASE | re.DOTALL,
    )
    return text.strip()


def extract_json_object(text):
    decoder = json.JSONDecoder()

    for index, char in enumerate(text):
        if char != "{":
            continue
        try:
            value, _ = decoder.raw_decode(text[index:])
            if isinstance(value, dict):
                return value
        except json.JSONDecodeError:
            continue

    return None


def matches_expected(actual, expected):
    """Require every expected field to match; extra fields are tolerated."""
    if not isinstance(actual, dict):
        return False

    for key, expected_value in expected.items():
        if key not in actual:
            return False

        actual_value = actual[key]

        if isinstance(expected_value, dict):
            if not matches_expected(actual_value, expected_value):
                return False
        elif actual_value != expected_value:
            return False

    return True


def call_model(api_key, level, task):
    payload = {
        "model": MODEL,
        "messages": [
            {"role": "system", "content": SYSTEM},
            {"role": "user", "content": task["prompt"]},
        ],
        "max_tokens": (
            4096 if level["budget"] is None
            else level["budget"] + 2048
        ),
        "temperature": 0.2,
        "top_p": 0.95,
        "stream": False,
        "chat_template_kwargs": {
            "enable_thinking": level["thinking"]
        },
    }

    if level["budget"] is not None:
        payload["reasoning_budget"] = level["budget"]

    request = urllib.request.Request(
        ENDPOINT,
        data=json.dumps(payload).encode("utf-8"),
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
            with urllib.request.urlopen(request, timeout=300) as response:
                raw = response.read().decode("utf-8", errors="replace")

            elapsed = time.monotonic() - started
            data = json.loads(raw)
            choice = data["choices"][0]
            message = choice.get("message", {})
            content = message.get("content", "")

            if isinstance(content, list):
                content = "\n".join(
                    str(item.get("text", ""))
                    if isinstance(item, dict) else str(item)
                    for item in content
                )

            content = strip_nonanswer_blocks(str(content))
            parsed = extract_json_object(content)
            usage = data.get("usage") or {}

            return {
                "ok": True,
                "elapsed_seconds": round(elapsed, 3),
                "content": content,
                "parsed": parsed,
                "matched": matches_expected(parsed, task["expected"]),
                "finish_reason": choice.get("finish_reason"),
                "prompt_tokens": usage.get("prompt_tokens"),
                "completion_tokens": usage.get("completion_tokens"),
                "total_tokens": usage.get("total_tokens"),
            }

        except urllib.error.HTTPError as exc:
            detail = exc.read().decode("utf-8", errors="replace")
            last_error = f"HTTP {exc.code}: {detail[:1200]}"
            if exc.code not in (429, 500, 502, 503, 504):
                break

        except Exception as exc:
            last_error = f"{type(exc).__name__}: {exc}"

        if attempt < 3:
            time.sleep(attempt * 3)

    return {
        "ok": False,
        "matched": False,
        "error": last_error or "unknown request failure",
    }


def main():
    api_key = os.environ.get("NVIDIA_API_KEY")
    if not api_key:
        print("[FAIL] NVIDIA_API_KEY is not set.")
        print("Load your existing environment; this script does not edit .env.")
        return 2

    stamp = datetime.now(timezone.utc).strftime("%Y%m%d_%H%M%S")
    output = Path("logs") / f"nemotron_stress_{stamp}.jsonl"
    output.parent.mkdir(parents=True, exist_ok=True)

    total_requests = len(LEVELS) * len(TASKS)
    results = []

    print("=" * 76)
    print("NEMOTRON ENGINEERING STRESS TEST")
    print(f"Model: {MODEL}")
    print(f"Tasks: {len(TASKS)}")
    print(f"Reasoning configurations: {len(LEVELS)}")
    print(f"Total requests: {total_requests}")
    print(f"Output: {output}")
    print("=" * 76)

    request_number = 0

    with output.open("w", encoding="utf-8") as log:
        for level in LEVELS:
            print(f"\n===== {level['name']} =====")
            level_results = []

            for task in TASKS:
                request_number += 1
                print(
                    f"[{request_number}/{total_requests}] "
                    f"{task['id']} ...",
                    flush=True,
                )

                result = call_model(api_key, level, task)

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
                level_results.append(record)

                if not result["ok"]:
                    print(f"  [REQUEST_ERROR] {result['error']}")
                elif result["matched"]:
                    print(
                        f"  [PASS] {result['elapsed_seconds']}s "
                        f"tokens={result.get('completion_tokens')}"
                    )
                else:
                    print(
                        f"  [FAIL] {result['elapsed_seconds']}s "
                        f"answer={json.dumps(result.get('parsed'), ensure_ascii=False)}"
                    )
                    print("  RESPONSE:", result.get("content", "")[:1000])

            passed = sum(
                1 for item in level_results
                if item.get("ok") and item.get("matched")
            )
            errors = sum(1 for item in level_results if not item.get("ok"))
            times = [
                item["elapsed_seconds"]
                for item in level_results
                if item.get("ok") and item.get("elapsed_seconds") is not None
            ]
            average = sum(times) / len(times) if times else 0.0

            print(
                f"LEVEL RESULT: {passed}/{len(TASKS)} "
                f"| errors={errors} | average={average:.2f}s"
            )

    print("\n" + "=" * 76)
    print("FINAL STRESS TEST RESULTS")
    print("=" * 76)
    print(f"{'CONFIGURATION':<20}{'PASS':>8}{'FAIL':>8}{'ERROR':>8}{'AVG SEC':>12}")

    total_pass = 0
    total_fail = 0
    total_errors = 0

    for level in LEVELS:
        subset = [r for r in results if r["level"]["name"] == level["name"]]
        passed = sum(1 for r in subset if r.get("ok") and r.get("matched"))
        errors = sum(1 for r in subset if not r.get("ok"))
        failed = len(subset) - passed - errors
        times = [
            r["elapsed_seconds"] for r in subset
            if r.get("ok") and r.get("elapsed_seconds") is not None
        ]
        average = sum(times) / len(times) if times else 0.0

        total_pass += passed
        total_fail += failed
        total_errors += errors

        print(
            f"{level['name']:<20}{passed:>8}{failed:>8}"
            f"{errors:>8}{average:>11.2f}s"
        )

    completed = total_pass + total_fail
    accuracy = (100.0 * total_pass / completed) if completed else 0.0

    print("-" * 76)
    print(f"Correct: {total_pass}")
    print(f"Incorrect/invalid answer: {total_fail}")
    print(f"Request errors: {total_errors}")
    print(f"Scored accuracy: {accuracy:.1f}% ({completed} scored requests)")
    print(f"Detailed results: {output}")
    print("NOTE: A configured reasoning budget is not proof of actual reasoning-token use.")
    print("=" * 76)

    return 0 if total_errors == 0 and total_fail == 0 else 1


if __name__ == "__main__":
    sys.exit(main())
