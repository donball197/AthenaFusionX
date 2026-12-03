#!/usr/bin/env python3
import shutil, subprocess, sys, time
P = "crates/runtime_core/src/cortical_loop/strategize.rs"
src = open(P).read()
if "surgical_pytest_run_ok" in src:
    print("already patched"); sys.exit(0)

def sub(s, old, new, name):
    n = s.count(old)
    if n != 1:
        print(name + ": matched " + str(n) + " (need 1); nothing written"); sys.exit(1)
    return s.replace(old, new, 1)

src = sub(src,
  "            let veto_pivot_ok = veto_mandated_pivot_ok(first_action, session);\n",
  "            let veto_pivot_ok = veto_mandated_pivot_ok(first_action, session);\n"
  "            // A surgical-repair lock must still allow running the failing test\n"
  "            // to read its output; otherwise the lock deadlocks the repair.\n"
  "            let surgical_pytest_run_ok = active_strategy.starts_with(\"surgical_edit\")\n"
  "                && matches!(\n"
  "                    first_action,\n"
  "                    AgentAction::ExecuteCommand { command, .. } if command.contains(\"pytest\")\n"
  "                );\n",
  "P1 define")

src = sub(src,
  "                && !post_read_mutation_pivot_ok\n                && !active_strategy.is_empty()\n",
  "                && !post_read_mutation_pivot_ok\n                && !surgical_pytest_run_ok\n                && !active_strategy.is_empty()\n",
  "P2 gate")

bak = P + ".bak." + str(int(time.time()))
shutil.copy(P, bak)
open(P, "w").write(src)
print("patched; backup " + bak)
r = subprocess.run("cargo +nightly check -p nexus_runtime_core".split())
if r.returncode != 0:
    shutil.copy(bak, P); print("check FAILED; reverted"); sys.exit(2)
print("check OK")
