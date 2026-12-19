1. Root cause: `crates/nexus_dag_orchestrator/src/executor.rs:178`

2. Supporting code evidence:
```rust
// crates/nexus_dag_orchestrator/src/executor.rs:178
Err(failure_body(c, &err, &out.stdout))
```
The `failure_body` function (L12-23) is called during task execution failure. It attempts to parse `out.stdout` to extract a `[TASK_REFUSED]` sentinel. However, `out.stdout` is a `Vec<u8>`, and `failure_body` uses `String::from_utf8_lossy` (L13) to convert it. If the minion process fails to produce valid UTF-8 output (e.g., binary garbage or partial writes), the logic relies on lossy conversion, but the `failure_body` logic (L14-18) specifically searches for `[TASK_REFUSED]` using `lines()`. If the minion crashes or returns non-UTF-8 data, the orchestrator fails to correctly identify the failure reason, potentially masking the root cause of the minion's failure.

3. Trigger conditions & why safeguards fail:
The orchestrator assumes that minion output is always valid UTF-8 or that `from_utf8_lossy` will preserve the sentinel. If the minion outputs binary data or invalid sequences that break the `lines()` iterator or the `starts_with` check, the `failure_body` returns a generic failure string. The current safeguard (F-005) requires capturing real stderr, but the orchestrator's `failure_body` logic prioritizes searching for `[TASK_REFUSED]` in `stdout` over reporting the actual `stderr` content, leading to "blind" failures.

4. Reproduction path:
- Trigger a task that causes the minion to output invalid UTF-8 or a non-standard error format.
- Observe `executor.rs` failing to report the `stderr` properly because it is trapped in the `failure_body` logic which focuses on `stdout` sentinel parsing.

5. Proposed patch location and exact minimal diff design:
Modify `crates/nexus_dag_orchestrator/src/executor.rs` to ensure `stderr` is always prioritized in the failure report.

```diff
--- a/crates/nexus_dag_orchestrator/src/executor.rs
+++ b/crates/nexus_dag_orchestrator/src/executor.rs
@@ -175,7 +175,7 @@
                             "\n[Orchestrator] Task [{}] FAILED with code: {} | {}",
                             task_id, out.status, err
                         );
-                        Err(failure_body(c, &err, &out.stdout))
+                        Err(format!("[TASK_FAILED] exit={}\nSTDERR:\n{}\nSTDOUT:\n{}", c, err, String::from_utf8_lossy(&out.stdout)))
                     }
                     Err(e) => {
                         eprintln!(
```

6. Expected behavior before and after:
- Before: Orchestrator might return a truncated or misleading error message if `failure_body` fails to parse the `stdout` sentinel correctly.
- After: The orchestrator explicitly reports the `stderr` and `stdout` regardless of whether a `[TASK_REFUSED]` sentinel was found, ensuring full diagnostic visibility.

7. Regression test design:
Add a test case to `executor.rs` that passes invalid UTF-8 bytes to `failure_body` (or the logic replacing it) and asserts that the `stderr` is still present in the returned error string.

8. Risks of the proposed change:
Minimal. It removes a fragile parsing dependency in the error reporting path and ensures that diagnostic information (stderr) is always preserved, which is safer for debugging distributed task failures.

END OF REPORT
