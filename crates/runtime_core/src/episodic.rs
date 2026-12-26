//! Episodic strategy retrieval over the local granite edge embedder.
//!
//! Backs MEMORY_RECALL. Given an objective and the current contract signature,
//! returns the top-k prior strategies ranked by weighted cosine similarity and
//! outcome polarity. The embedder endpoint defaults to the verified live
//! granite-311m-edge at http://127.0.0.1:9380/v1/embeddings.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Episode {
    pub objective_embedding: Vec<f32>, // 768-dim, L2-normalized
    pub contract_signature: String,
    pub chosen_strategy: String,
    pub outcome: EpisodeOutcome,
    pub node_id: String,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub enum EpisodeOutcome {
    Completed,
    HaltRejected,
    Stalled,
    Vetoed,
}

/// Order-insensitive, Debug-form based hash of a condition set. Stable across
/// runs so the same contract always maps to the same retrieval bucket.
pub fn contract_signature(debug_forms: &[String]) -> String {
    let mut parts = debug_forms.to_vec();
    parts.sort();
    parts.dedup();
    crate::journal::hash_bytes(parts.join("\n").as_bytes())
}

fn cosine(a: &[f32], b: &[f32]) -> f32 {
    // assumes L2-normalized
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

pub fn canonical_strategy_label(strategy: &str, evidence: &str) -> String {
    let s = strategy.trim();
    for prefix in [
        "patch_function:",
        "diff_patch:",
        "replace_lines:",
        "write_file:",
        "execute_command:",
        "read_file_chunk:",
        "read_function:",
        "read_file:",
        "search_code:",
        "search_memory:",
    ] {
        if s.starts_with(prefix) {
            let key = prefix.trim_end_matches(':');
            return match key {
                "read_file_chunk" | "read_function" => "read_file".into(),
                other => other.into(),
            };
        }
    }
    for line in evidence.lines().rev() {
        let t = line.trim_start();
        if t.starts_with(crate::evidence_markers::tag::PATCH_FUNCTION_OK)
            || t.starts_with(crate::evidence_markers::tag::PATCH_IDEMPOTENT_OK)
        {
            return "patch_function".into();
        } else if t.starts_with(crate::evidence_markers::tag::DIFF_PATCH_OK) {
            return "diff_patch".into();
        } else if t.starts_with(crate::evidence_markers::tag::REPLACE_LINES_OK) {
            return "replace_lines".into();
        } else if t.starts_with(crate::evidence_markers::tag::WRITE_OK) {
            return "write_file".into();
        } else if t.starts_with(crate::evidence_markers::tag::CMD_OK) {
            return "execute_command".into();
        } else if t.starts_with(crate::evidence_markers::tag::SEARCH_CODE_OK) {
            return "search_code".into();
        } else if t.starts_with(crate::evidence_markers::tag::READ_OK)
            || t.starts_with(crate::evidence_markers::tag::READ_CHUNK_OK)
        {
            return "read_file".into();
        }
    }
    String::new()
}

fn l2_normalize(mut v: Vec<f32>) -> Vec<f32> {
    let n: f32 = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if n > 0.0 {
        for x in &mut v {
            *x /= n;
        }
    }
    v
}

/// Retrieve the top-k prior strategies for this objective, preferring episodes
/// recorded under the same contract signature and weighting successful
/// outcomes above failed ones.
/// Persist episodes to disk so they survive across runs.
const EPISODE_STORE_PATH: &str = ".athena/episodes.jsonl";

pub fn load_corpus() -> Vec<Episode> {
    let path = std::path::Path::new(EPISODE_STORE_PATH);
    if !path.exists() {
        return Vec::new();
    }
    let content = std::fs::read_to_string(path).unwrap_or_default();
    content
        .lines()
        .filter(|l| !l.trim().is_empty())
        .filter_map(|l| serde_json::from_str::<Episode>(l).ok())
        .collect()
}

pub fn store_episode(episode: &Episode) {
    if let Some(parent) = std::path::Path::new(EPISODE_STORE_PATH).parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if episode.chosen_strategy.trim().is_empty() {
        return;
    }
    if let Ok(existing) = std::fs::read_to_string(EPISODE_STORE_PATH) {
        let dup = existing
            .lines()
            .rev()
            .take(64)
            .filter(|l| !l.trim().is_empty())
            .filter_map(|l| serde_json::from_str::<Episode>(l).ok())
            .any(|ep| {
                ep.node_id == episode.node_id
                    && ep.contract_signature == episode.contract_signature
                    && ep.chosen_strategy == episode.chosen_strategy
                    && ep.outcome == episode.outcome
            });
        if dup {
            return;
        }
    }
    let json = serde_json::to_string(episode).unwrap_or_default();
    use std::io::Write;
    if let Ok(mut f) =
        std::fs::OpenOptions::new().create(true).append(true).open(EPISODE_STORE_PATH)
    {
        let _ = writeln!(f, "{}", json);
    }
}

pub fn build_embedded_episode(
    embedding: Vec<f32>,
    condition_debug_forms: &[String],
    chosen_strategy: &str,
    outcome: EpisodeOutcome,
    node_id: &str,
) -> Option<Episode> {
    if embedding.is_empty() {
        return None;
    }
    Some(Episode {
        objective_embedding: embedding,
        contract_signature: contract_signature(condition_debug_forms),
        chosen_strategy: chosen_strategy.to_string(),
        outcome,
        node_id: node_id.to_string(),
    })
}

pub async fn record_outcome(
    client: &reqwest::Client,
    embed_endpoint: &str,
    objective: &str,
    chosen_strategy: &str,
    outcome: EpisodeOutcome,
    node_id: &str,
) {
    record_outcome_with_signature(
        client,
        embed_endpoint,
        objective,
        &[],
        chosen_strategy,
        outcome,
        node_id,
    )
    .await;
}

pub async fn record_outcome_with_signature(
    client: &reqwest::Client,
    embed_endpoint: &str,
    objective: &str,
    condition_debug_forms: &[String],
    chosen_strategy: &str,
    outcome: EpisodeOutcome,
    node_id: &str,
) {
    let embedding = match client
        .post(embed_endpoint)
        .timeout(std::time::Duration::from_secs(2))
        .json(&serde_json::json!({ "input": objective, "model": "granite-311m-edge" }))
        .send()
        .await
    {
        Ok(resp) => match resp.json::<serde_json::Value>().await {
            Ok(val) => val["data"][0]["embedding"]
                .as_array()
                .map(|a| {
                    let raw: Vec<f32> =
                        a.iter().filter_map(|v| v.as_f64().map(|f| f as f32)).collect();
                    l2_normalize(raw)
                })
                .unwrap_or_default(),
            Err(_) => Vec::new(),
        },
        Err(_) => Vec::new(),
    };

    if let Some(episode) =
        build_embedded_episode(embedding, condition_debug_forms, chosen_strategy, outcome, node_id)
    {
        store_episode(&episode);
    }
}

pub async fn suggest(
    client: &reqwest::Client,
    embed_endpoint: &str,
    objective: &str,
    signature: &str,
    corpus: &[Episode],
    k: usize,
) -> anyhow::Result<Vec<(String, f32)>> {
    if corpus.is_empty() || k == 0 {
        return Ok(Vec::new());
    }

    let resp: serde_json::Value = client
        .post(embed_endpoint)
        .json(&serde_json::json!({ "input": objective, "model": "granite-311m-edge" }))
        .send()
        .await?
        .json()
        .await?;

    let raw: Vec<f32> = resp["data"][0]["embedding"]
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("embedder returned no embedding"))?
        .iter()
        .filter_map(|v| v.as_f64().map(|f| f as f32))
        .collect();
    let q = l2_normalize(raw);

    let mut scored: Vec<(f32, &Episode)> = corpus
        .iter()
        .filter(|e| !e.objective_embedding.is_empty())
        .map(|e| {
            let sim = cosine(&q, &e.objective_embedding);
            let bonus =
                if !signature.is_empty() && e.contract_signature == signature { 0.15 } else { 0.0 };
            (sim + bonus, e)
        })
        .collect();
    scored.sort_by(|a, b| b.0.total_cmp(&a.0));

    let mut seen_node_outcomes: std::collections::HashSet<(&str, u8, &str, &str)> =
        Default::default();
    // (sim_sum, win_sim, fail_sim, count, wins, fails)
    let mut tally: std::collections::HashMap<&str, (f32, f32, f32, u32, u32, u32)> =
        Default::default();
    for (s, e) in scored.iter().take(k * 8) {
        let strat = e.chosen_strategy.as_str().trim();
        if strat.is_empty() || strat.starts_with("halt") || strat.len() > 40 {
            continue;
        }
        let code = match e.outcome {
            EpisodeOutcome::Completed => 0u8,
            EpisodeOutcome::HaltRejected => 1,
            EpisodeOutcome::Stalled => 2,
            EpisodeOutcome::Vetoed => 3,
        };
        if !seen_node_outcomes.insert((
            strat,
            code,
            e.contract_signature.as_str(),
            e.node_id.as_str(),
        )) {
            continue;
        }
        let t = tally.entry(strat).or_insert((0.0, 0.0, 0.0, 0, 0, 0));
        let sim = s.max(0.0);
        t.0 += sim;
        t.3 += 1;
        if e.outcome == EpisodeOutcome::Completed {
            t.1 += sim;
            t.4 += 1;
        } else {
            t.2 += sim;
            t.5 += 1;
        }
    }

    let mut out: Vec<(String, f32)> = tally
        .into_iter()
        .filter(|(_, (_, _, _, _, wins, fails))| !(*wins == 0 && *fails >= 2))
        .map(|(s, (sim_sum, win_sim, fail_sim, n, _, _))| {
            let avg_sim = sim_sum / n.max(1) as f32;
            let rate = (win_sim + 0.5) / (win_sim + fail_sim + 1.0);
            (s.to_string(), avg_sim * rate)
        })
        .collect();
    out.sort_by(|a, b| b.1.total_cmp(&a.1));
    out.truncate(k);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signature_is_order_insensitive() {
        let a = vec!["ReadMarkerAcquired".to_string(), "HaltDelivered".to_string()];
        let b = vec!["HaltDelivered".to_string(), "ReadMarkerAcquired".to_string()];
        assert_eq!(contract_signature(&a), contract_signature(&b));
    }

    #[test]
    fn l2_normalize_unit_length() {
        let v = l2_normalize(vec![3.0, 4.0]);
        let n: f32 = v.iter().map(|x| x * x).sum::<f32>().sqrt();
        assert!((n - 1.0).abs() < 1e-5);
    }

    #[test]
    fn empty_embedding_never_builds_episode_and_conditions_bind_signature() {
        assert!(build_embedded_episode(
            vec![],
            &["WritePathAcquired".into()],
            "write_file:a.rs",
            EpisodeOutcome::Stalled,
            "n1"
        )
        .is_none());
        let ep = build_embedded_episode(
            vec![1.0, 0.0],
            &["ReadPathAcquired { path: a.rs }".into()],
            "read_file:a.rs",
            EpisodeOutcome::Completed,
            "n1",
        )
        .unwrap();
        assert_ne!(ep.contract_signature, contract_signature(&[]));
    }
}
