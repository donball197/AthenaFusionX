#!/usr/bin/env python3
"""Fix: RecallScope::CurrentMission blocks cross-run learning.
Two-tier: try CurrentMission first, fall back to ExplicitCrossEpisode."""
import shutil, subprocess, sys, time

P = "crates/runtime_core/src/cortical_loop.rs"
CHECK = "cargo +nightly check -p nexus_runtime_core".split()

def main():
    src = open(P).read()
    if "recall_fts_fallback" in src or "two_tier_recall" in src:
        print("already patched"); return 0

    # Fix: Replace the single-scope recall with two-tier fallback
    old = '''                match self
                    .memory
                    .recall_semantic_context_scoped(
                        &query_embedding,
                        mission,
                        6,
                        RecallScope::CurrentMission,
                        &session_episode,
                        nexus_substrate::taint::FlowPolicy::INTERNAL_SINK,
                    )
                    .await
                {'''

    new = '''                // two_tier_recall: first try same-mission memories,
                // then fall back to cross-episode (all prior experiences)
                let recall_result = match self
                    .memory
                    .recall_semantic_context_scoped(
                        &query_embedding,
                        mission,
                        6,
                        RecallScope::CurrentMission,
                        &session_episode,
                        nexus_substrate::taint::FlowPolicy::INTERNAL_SINK,
                    )
                    .await
                {
                    Ok(r) if !r.memories.is_empty() => Ok(r),
                    _ => {
                        self.memory
                            .recall_semantic_context_scoped(
                                &query_embedding,
                                mission,
                                6,
                                RecallScope::ExplicitCrossEpisode,
                                &session_episode,
                                nexus_substrate::taint::FlowPolicy::INTERNAL_SINK,
                            )
                            .await
                    }
                };
                match recall_result {'''

    n = src.count(old)
    if n != 1:
        print(f"anchor matched {n} (need 1); nothing written")
        return 1
    src = src.replace(old, new, 1)
    print("Fix: two-tier recall (CurrentMission -> ExplicitCrossEpisode fallback)")

    # Update the comment at line 165-170
    old_comment = '''    /// Set the episode context for this loop. Automatic recall is
    /// scoped by plan_id via `RecallScope::CurrentMission`; the
    /// session_id is minted inside ignite_with_evidence and
    /// recorded on every memory this loop writes. When unset
    /// (all-None), automatic recall returns zero results
    /// (fail-closed).'''
    new_comment = '''    /// Set the episode context for this loop. Automatic recall first
    /// tries `RecallScope::CurrentMission` (same plan_id), then falls
    /// back to `RecallScope::ExplicitCrossEpisode` to leverage prior
    /// mission experience. The session_id is minted inside
    /// ignite_with_evidence and recorded on every memory this loop
    /// writes.'''
    if old_comment in src:
        src = src.replace(old_comment, new_comment, 1)
        print("Updated doc comment")

    bak = f"{P}.bak.{int(time.time())}"
    shutil.copy(P, bak)
    open(P, "w").write(src)
    print(f"backup at {bak}")

    r = subprocess.run(CHECK, capture_output=True, text=True)
    if r.returncode != 0:
        print(r.stderr[-3000:] if r.stderr else r.stdout[-3000:])
        shutil.copy(bak, P)
        print("cargo check FAILED; reverted")
        return 2
    print("cargo check OK")
    return 0

sys.exit(main())
