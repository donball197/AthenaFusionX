import shutil, subprocess, sys, time
P = "crates/runtime_core/src/cortical_loop/strategize.rs"
s = open(P).read()
if "fn reference_math_defect" in s:
    print("already patched"); sys.exit(0)
FN = r'''/// Shared with the post-write STYLE GATE in execute.rs (same heuristic): when the
/// objective demands independent reference implementations, a python test file must
/// contain reference math. Checked before writes so the coder can retry with feedback.
pub(super) fn reference_math_defect(objective: &str, path: &str, content: &str) -> Option<String> {
    if !is_python_test_file(path) {
        return None;
    }
    let obj = objective.to_ascii_lowercase();
    if !(obj.contains("reference implementation")
        || obj.contains("independent reference")
        || obj.contains("explicit loops"))
    {
        return None;
    }
    let has_ref_math = content.contains("def _ref")
        || content.contains("def _reference")
        || content.contains("torch.matmul")
        || content.contains("torch.einsum")
        || content.contains(" @ ")
        || content.contains(".mm(")
        || content.contains(".bmm(");
    if has_ref_math {
        None
    } else {
        Some("objective requires independent reference implementations but the test file contains none: define `_ref_<component>` helpers that recompute each module's forward pass from the module's OWN weights (e.g. module.gate_proj.weight) with explicit loops or matmul, and assert torch.testing.assert_close(module_output, reference_output) for RGBPatchEmbedding, VisionSelfAttention, VisionSwiGLU, VisionTransformerBlock, SpatialMerger2x2 and MultimodalProjector".to_string())
    }
}

'''
A1 = "fn strip_code_fences(raw: &str) -> String {"
A2 = "            if let Err(e) = py_ast_check(&code).await {"
A3 = "            if py_ast_check(&ccontent).await.is_err() {"
for name, a in (("A1", A1), ("A2", A2), ("A3", A3)):
    n = s.count(a)
    if n != 1:
        print(name, "matched", n, "(need 1); nothing written"); sys.exit(1)
s = s.replace(A1, FN + A1, 1)
s = s.replace(A2, "            if let Some(d) = reference_math_defect(&session.contract.objective, path, &code) {\n                defects.push(d);\n            }\n" + A2, 1)
s = s.replace(A3, "            if let Some(d) = reference_math_defect(&session.contract.objective, &cpath, &ccontent) {\n                defects.push(d);\n            }\n" + A3, 1)
bak = P + ".bak." + str(int(time.time()))
shutil.copy(P, bak)
open(P, "w").write(s)
print("patched; backup", bak)
if subprocess.run("cargo +nightly check -p nexus_runtime_core".split()).returncode != 0:
    shutil.copy(bak, P); print("check FAILED; reverted"); sys.exit(2)
print("check OK")
