import shutil, subprocess, sys, time
P = "crates/runtime_core/src/cortical_loop/strategize.rs"
src = open(P).read()
if "[CODER_RECOVERY]" in src:
    print("already patched"); sys.exit(0)
anchor = "        // DETERMINISTIC COVERAGE FALLBACK:"
n = src.count(anchor)
if n != 1:
    print("anchor matched", n, "(need 1); nothing written"); sys.exit(1)
snippet = open("tools/coder_recovery.rs.txt").read()
bak = P + ".bak." + str(int(time.time()))
shutil.copy(P, bak)
open(P, "w").write(src.replace(anchor, snippet + anchor, 1))
print("patched; backup", bak)
if subprocess.run("cargo +nightly check -p nexus_runtime_core".split()).returncode != 0:
    shutil.copy(bak, P); print("check FAILED; reverted"); sys.exit(2)
print("check OK")
