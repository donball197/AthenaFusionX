#!/usr/bin/env python3
import os
import re
import sys
import json
import math
import time
import hashlib
import urllib.request
import urllib.error
from collections import Counter

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

from athena_hybrid_retrieval import MEMORIES, QUESTIONS, EMBED_URL, EMBED_MODEL

CHAT_URL = "http://127.0.0.1:9379/v1/chat/completions"
CHAT_MODEL = "gemma-4-e4b-it"

USE_LLM = "--llm" in sys.argv
TOP_K = 5
RRF_C = 60

# Keep this distractor corpus identical to v2/v3.
HAND = [
    "The Granite embedding service was benchmarked at 1.5 seconds for 20 documents.",
    "The reranker service listens on localhost port 9381.",
    "The vision encoder produces 1024-dimensional embeddings.",
    "The old MiniLM embedding model had 384 dimensions.",
    "An earlier setup of the LiteRT-LM server exposed gemma-3-1b-it.",
    "Gemma E4B CPU configuration supports a maximum of 8192 tokens.",
    "Gemma E2B CPU configuration supports a maximum of 8192 tokens.",
    "The Lenovo Duet 2 Chromebook runs ChromeOS with Crostini.",
    "The Samsung S23 Ultra has 12GB of RAM.",
    "The Samsung S22 runs Android 13.",
    "The Pixel phone uses Ubuntu through chroot in Termux.",
    "The AthenaFusionX frontend is located at /root/athena-ui.",
    "The mirror-agent sidecar listens on localhost port 8081.",
    "The Python tooling uses version 3.12.3.",
    "The Node.js version used for Svelte builds is 22.4.0.",
    "The GCC version in the environment is 14.2.0.",
    "The release Rust build command is cargo build --release.",
    "The Rust test command is cargo test -j 1.",
    "The cognitive layer stores episodic traces in SQLite.",
    "The semantic cache uses a cosine similarity threshold of 0.82.",
    "The vector bridge stores vectors in a flat file index.",
    "The llama.cpp build uses 4 threads on the S23 Ultra.",
    "The Gemma E4B model needs about 3.6GB of memory.",
    "The embedding service returns float32 values.",
    "Embedding requests are batched in groups of 16.",
    "The LiteRT-LM chat server uses an OpenAI-compatible API.",
    "The Svelte frontend runs on localhost port 5173.",
    "The Granite model was downloaded from Hugging Face.",
    "The memory components include working memory and long-term memory.",
    "The Android debug bridge is not used in the Termux setup.",
    "The Rust workspace contains eleven crates.",
    "The LLVM linker used for release builds is lld.",
]

GEN = []
for i in range(30):
    GEN.append(f"The auxiliary service-{i} listens on localhost port {9400+i}.")
    GEN.append(f"The auxiliary index-{i} uses {64*(i % 12 + 1)}-dimensional vectors.")
    GEN.append(f"The auxiliary profile-{i} supports a maximum of {1024*(i % 8 + 1)} tokens.")

ALL = list(MEMORIES) + [
    (f"D{i:03d}", t) for i, t in enumerate(HAND + GEN)
]
IDS = [str(x[0]) for x in ALL]
DOC_TEXT = [str(x[1]) for x in ALL]
ID_TO_INDEX = {doc_id: i for i, doc_id in enumerate(IDS)}

STOP = set("""
the a an of is are in on to and or what which how does do for by with
that this it its was were be can could would should from at as into
""".split())


def normalize_question(item, index):
    """Accept common tuple/dict question layouts without changing the dataset."""
    if isinstance(item, dict):
        qid = item.get("id", item.get("qid", f"Q{index+1:02d}"))
        query = item.get("question", item.get("query", item.get("text", "")))
        required = item.get(
            "required",
            item.get("required_ids", item.get("targets", item.get("expected", [])))
        )
    elif isinstance(item, (tuple, list)):
        if len(item) < 2:
            raise ValueError(f"Question {index} has fewer than two fields: {item!r}")
        qid, query = item[0], item[1]
        required = item[2] if len(item) > 2 else []
    else:
        raise TypeError(f"Unsupported question format at index {index}: {type(item)}")

    if isinstance(required, str):
        required = [required]
    elif required is None:
        required = []
    else:
        required = list(required)

    return {
        "id": str(qid),
        "query": str(query),
        "required": [str(x) for x in required],
    }


QS = [normalize_question(q, i) for i, q in enumerate(QUESTIONS)]


def post_json(url, payload, timeout=120):
    body = json.dumps(payload).encode("utf-8")
    req = urllib.request.Request(
        url, data=body,
        headers={"Content-Type": "application/json"},
        method="POST",
    )
    with urllib.request.urlopen(req, timeout=timeout) as response:
        return json.loads(response.read().decode("utf-8"))


def embed_many(texts):
    if not texts:
        return []

    payload = {
        "model": EMBED_MODEL,
        "input": texts,
    }

    result = post_json(EMBED_URL, payload, timeout=180)

    # OpenAI-compatible embedding response.
    if isinstance(result, dict) and "data" in result:
        rows = sorted(result["data"], key=lambda x: x.get("index", 0))
        vectors = [x["embedding"] for x in rows]
    elif isinstance(result, dict) and "embeddings" in result:
        vectors = result["embeddings"]
    else:
        raise ValueError(
            "Unrecognized embedding response: " +
            json.dumps(result)[:500]
        )

    if len(vectors) != len(texts):
        raise ValueError(
            f"Embedding count mismatch: sent {len(texts)}, got {len(vectors)}"
        )
    return vectors


def cosine(a, b):
    dot = sum(x * y for x, y in zip(a, b))
    na = math.sqrt(sum(x * x for x in a))
    nb = math.sqrt(sum(y * y for y in b))
    return dot / (na * nb) if na and nb else 0.0


print("===== HYBRID RETRIEVAL v4 =====")
print(f"Memories: {len(MEMORIES)}")
print(f"Distractors: {len(HAND) + len(GEN)}")
print(f"Corpus: {len(ALL)}")
print(f"Questions: {len(QS)}")
print(f"Embedding model: {EMBED_MODEL}")
print(f"LLM decomposition: {USE_LLM}")

if len(MEMORIES) != 20 or len(QS) != 30 or len(ALL) != 142:
    raise SystemExit(
        "Dataset identity check failed. Expected 20 memories, "
        "30 questions, and 142 total documents."
    )

required_total = sum(len(q["required"]) for q in QS)
print(f"Required fact instances: {required_total}")

signature_source = "\n".join(
    [f"{i}\t{t}" for i, t in ALL] +
    [f'{q["id"]}\t{q["query"]}\t{",".join(q["required"])}' for q in QS]
)
print("Dataset SHA256:", hashlib.sha256(signature_source.encode()).hexdigest()[:20])


# ---------------------------------------------------------------------
# BM25
# ---------------------------------------------------------------------

def stem(word):
    # Conservative stemming: avoid stripping terminal 'e' from nouns.
    if len(word) > 4 and word.endswith("ies"):
        return word[:-3] + "y"
    if len(word) > 4 and word.endswith("s") and not word.endswith(("ss", "us")):
        word = word[:-1]
    if len(word) > 5 and word.endswith("ing"):
        word = word[:-3]
        if len(word) > 2 and word[-1] == word[-2]:
            word = word[:-1]
    elif len(word) > 4 and word.endswith("ed"):
        word = word[:-2]
    return word


def tok(text):
    result = []
    for raw in re.findall(r"[a-z0-9]+(?:[-./][a-z0-9]+)*", text.lower()):
        parts = re.split(r"[-./]", raw)
        if len(parts) > 1:
            result.append(raw)
        for word in parts:
            if word not in STOP:
                result.append(stem(word))
    return result


DOC_TOKENS = [tok(text) for text in DOC_TEXT]
DOC_LENGTHS = [len(x) for x in DOC_TOKENS]
AVG_LEN = sum(DOC_LENGTHS) / max(1, len(DOC_LENGTHS))
DOC_TF = [Counter(x) for x in DOC_TOKENS]

DF = Counter()
for words in DOC_TOKENS:
    DF.update(set(words))

N_DOCS = len(DOC_TEXT)
K1 = 1.5
B = 0.75


def bm25_rank(query):
    terms = tok(query)
    scores = []

    for i, tf in enumerate(DOC_TF):
        score = 0.0
        doc_len = DOC_LENGTHS[i]

        for term in terms:
            freq = tf.get(term, 0)
            if not freq:
                continue

            df = DF.get(term, 0)
            idf = math.log(
                1.0 + (N_DOCS - df + 0.5) / (df + 0.5)
            )
            denom = freq + K1 * (
                1.0 - B + B * doc_len / max(AVG_LEN, 1e-9)
            )
            score += idf * (freq * (K1 + 1.0)) / denom

        scores.append((i, score))

    scores.sort(key=lambda x: (-x[1], x[0]))
    return [i for i, _ in scores]


# ---------------------------------------------------------------------
# Dense embeddings and ranking
# ---------------------------------------------------------------------

_embedding_cache = {}
_embedding_cost = {}


def get_vector(text):
    if text not in _embedding_cache:
        start = time.perf_counter()
        _embedding_cache[text] = embed_many([text])[0]
        _embedding_cost[text] = time.perf_counter() - start
    return _embedding_cache[text]


print("\n===== EMBEDDING CORPUS =====")
corpus_start = time.perf_counter()
DOC_VECTORS = embed_many(DOC_TEXT)
corpus_seconds = time.perf_counter() - corpus_start
print(f"Embedded {len(DOC_VECTORS)} documents in {corpus_seconds:.2f}s")
print(f"Vector dimensions: {len(DOC_VECTORS[0])}")


def dense_rank(query):
    qv = get_vector(query)
    scored = [
        (i, cosine(qv, dv))
        for i, dv in enumerate(DOC_VECTORS)
    ]
    scored.sort(key=lambda x: (-x[1], x[0]))
    return [i for i, _ in scored]


def rrf(rankings, c=RRF_C):
    scores = Counter()
    for ranking in rankings:
        for rank, doc_index in enumerate(ranking, start=1):
            scores[doc_index] += 1.0 / (c + rank)

    return [
        doc_index
        for doc_index, _ in sorted(
            scores.items(), key=lambda x: (-x[1], x[0])
        )
    ]


def unique_queries(queries):
    result = []
    seen = set()
    for query in queries:
        query = query.strip()
        if query and query not in seen:
            result.append(query)
            seen.add(query)
    return result


# ---------------------------------------------------------------------
# Optional Gemma decomposition
# ---------------------------------------------------------------------

def decompose(query):
    prompt = (
        "Split the question into independent single-fact questions, "
        "one per fact requested. Preserve all named entities, technical "
        "terms, version numbers, and constraints. Do not split a single "
        "fact into multiple questions. If it asks for one fact, return "
        "it unchanged. Reply with only a JSON array of strings.\n"
        f"Question: {query}"
    )

    result = post_json(
        CHAT_URL,
        {
            "model": CHAT_MODEL,
            "messages": [{"role": "user", "content": prompt}],
            "temperature": 0,
            "max_tokens": 200,
        },
        timeout=120,
    )

    content = result["choices"][0]["message"]["content"]
    match = re.search(r"\[[\s\S]*\]", content)

    if not match:
        return [query]

    try:
        parsed = json.loads(match.group(0))
        if not isinstance(parsed, list):
            return [query]

        cleaned = [
            str(x).strip()
            for x in parsed
            if isinstance(x, str) and x.strip()
        ]

        # Guard against empty or runaway decomposition.
        if not cleaned or len(cleaned) > 4:
            return [query]

        # A single-fact question should not be split into multiple facets.
        if len(cleaned) > 1:
            original_terms = set(tok(query))
            useful = [
                sub for sub in cleaned
                if len(original_terms.intersection(tok(sub))) >= 2
            ]
            if useful:
                cleaned = useful

        return unique_queries(cleaned) or [query]

    except (ValueError, TypeError):
        return [query]


# ---------------------------------------------------------------------
# Retrieval strategies
# ---------------------------------------------------------------------

def retrieve(method, query, facets):
    """
    Returns a full document ranking.

    fixed_dense: dense ranking of original query.
    bm25: lexical ranking of original query.
    single_rrf: dense + BM25 for original query.
    combined_rrf: dense + BM25 for one combined query.
    multi_rrf: RRF across original query and decomposed facets.
    coverage_rrf: multi-query ranking with a facet coverage bonus.
    """
    facets = unique_queries([query] + list(facets))

    if method == "fixed_dense":
        return dense_rank(query)

    if method == "bm25":
        return bm25_rank(query)

    if method == "single_rrf":
        return rrf([dense_rank(query), bm25_rank(query)])

    if method == "combined_rrf":
        combined = " ".join(facets)
        return rrf([dense_rank(combined), bm25_rank(combined)])

    if method in ("multi_rrf", "coverage_rrf"):
        dense_lists = [dense_rank(q) for q in facets]
        lexical_lists = [bm25_rank(q) for q in facets]
        all_lists = dense_lists + lexical_lists

        if method == "multi_rrf":
            return rrf(all_lists)

        # Coverage-aware ranking:
        # - RRF evidence from every facet contributes.
        # - A document appearing near the top for several facets gets
        #   an additional bonus.
        # - Original query rankings remain part of the score.
        scores = Counter()
        facet_hits = Counter()

        for ranking in all_lists:
            for rank, doc_index in enumerate(ranking, start=1):
                scores[doc_index] += 1.0 / (RRF_C + rank)

        # Count distinct facets for which a document ranks in the top 3.
        for facet_index in range(len(facets)):
            for ranking in (
                dense_lists[facet_index],
                lexical_lists[facet_index],
            ):
                for rank, doc_index in enumerate(ranking[:3], start=1):
                    facet_hits[(doc_index, facet_index)] += 1

        for doc_index in range(N_DOCS):
            covered = sum(
                1 for facet_index in range(len(facets))
                if facet_hits[(doc_index, facet_index)] > 0
            )
            scores[doc_index] += 0.002 * covered

        return [
            doc_index
            for doc_index, _ in sorted(
                scores.items(), key=lambda x: (-x[1], x[0])
            )
        ]

    raise ValueError(f"Unknown method: {method}")


METHODS = [
    "fixed_dense",
    "bm25",
    "single_rrf",
    "combined_rrf",
    "multi_rrf",
    "coverage_rrf",
]


# ---------------------------------------------------------------------
# Evaluation
# ---------------------------------------------------------------------

def evaluate(method, cutoff_mode, decompositions):
    total_complete = 0
    total_hits = 0
    total_required = 0
    total_selected = 0
    per_question = []

    for q in QS:
        query = q["query"]
        required = set(q["required"])
        total_required += len(required)

        facets = decompositions.get(q["id"], [query])

        if cutoff_mode == "exact":
            k = max(1, len(required))
        else:
            k = int(cutoff_mode[1:])

        start = time.perf_counter()
        ranking = retrieve(method, query, facets)
        ranking_seconds = time.perf_counter() - start

        selected = ranking[:k]
        selected_ids = {IDS[i] for i in selected}
        hits = len(required.intersection(selected_ids))
        complete = bool(required) and required.issubset(selected_ids)

        total_hits += hits
        total_selected += len(selected)
        total_complete += int(complete)

        per_question.append({
            "id": q["id"],
            "required": sorted(required),
            "selected": [IDS[i] for i in selected],
            "hits": hits,
            "complete": complete,
            "ranking_ms": ranking_seconds * 1000.0,
        })

    n = len(QS)
    recall = total_hits / total_required if total_required else 0.0
    precision = total_hits / total_selected if total_selected else 0.0

    return {
        "method": method,
        "cutoff": cutoff_mode,
        "complete": total_complete,
        "questions": n,
        "accuracy": total_complete / n if n else 0.0,
        "hits": total_hits,
        "required": total_required,
        "recall": recall,
        "precision": precision,
        "details": per_question,
    }


def print_result(result):
    print(
        f'{result["method"]:16s} '
        f'{result["complete"]:2d}/{result["questions"]:<2d} '
        f'({result["accuracy"]*100:5.1f}%)  '
        f'fact recall {result["hits"]:2d}/{result["required"]:<2d} '
        f'({result["recall"]*100:5.1f}%)  '
        f'precision {result["precision"]*100:5.1f}%'
    )


# ---------------------------------------------------------------------
# Run
# ---------------------------------------------------------------------

decompositions = {}
decomposition_seconds = {}
decomposition_count = Counter()

print("\n===== QUERY DECOMPOSITION =====")
for q in QS:
    if USE_LLM:
        start = time.perf_counter()
        facets = decompose(q["query"])
        elapsed = time.perf_counter() - start
    else:
        facets = [q["query"]]
        elapsed = 0.0

    decompositions[q["id"]] = facets
    decomposition_seconds[q["id"]] = elapsed
    decomposition_count[len(facets)] += 1

    if USE_LLM and len(facets) > 1:
        print(f'{q["id"]}: {len(facets)} facets')
        for facet in facets:
            print("   -", facet)

print("Facet-count distribution:", dict(sorted(decomposition_count.items())))

# Warm the embedding cache for every query each strategy will use.
# This makes method ranking timings comparable and separately exposes
# the embedding cost of each unique query.
print("\n===== QUERY EMBEDDINGS =====")
query_texts = []
for q in QS:
    query_texts.extend([q["query"]] + decompositions[q["id"]])
query_texts = unique_queries(query_texts)

query_embed_start = time.perf_counter()
for query in query_texts:
    get_vector(query)
query_embed_seconds = time.perf_counter() - query_embed_start

print(f"Unique query strings: {len(query_texts)}")
print(f"Query embedding wall time: {query_embed_seconds:.2f}s")
print(
    "Mean unique-query embedding time: "
    f"{1000 * query_embed_seconds / max(1, len(query_texts)):.1f} ms"
)
print(
    "Mean decomposition time: "
    f"{1000 * sum(decomposition_seconds.values()) / max(1, len(QS)):.1f} ms/question"
)

all_results = {}

for cutoff in ("exact", "@3", "@5"):
    print(f"\n===== {cutoff.upper()} RESULTS =====")
    all_results[cutoff] = {}

    for method in METHODS:
        result = evaluate(method, cutoff, decompositions)
        all_results[cutoff][method] = result
        print_result(result)

print("\n===== COVERAGE-AWARE DETAIL: @5 =====")
coverage = all_results["@5"]["coverage_rrf"]
for row in coverage["details"]:
    status = "PASS" if row["complete"] else "MISS"
    print(
        f'{row["id"]} {status:4s} '
        f'required={row["required"]} '
        f'selected={row["selected"]}'
    )

print("\n===== METHOD TIMING NOTES =====")
print(f"Corpus embedding time: {corpus_seconds:.3f}s")
print(f"Unique query embedding time: {query_embed_seconds:.3f}s")
print(
    "Decomposition time total: "
    f"{sum(decomposition_seconds.values()):.3f}s"
)
print(
    "Ranking timings above exclude embedding and decomposition. "
    "Those costs are reported separately."
)

# Save results alongside this script.
output_path = os.path.join(
    os.path.dirname(os.path.abspath(__file__)),
    "v4_results.json",
)

serializable = {
    "dataset_sha256_20": hashlib.sha256(
        signature_source.encode()
    ).hexdigest()[:20],
    "corpus_documents": len(ALL),
    "questions": len(QS),
    "required_fact_instances": required_total,
    "llm_decomposition": USE_LLM,
    "embedding_model": EMBED_MODEL,
    "chat_model": CHAT_MODEL if USE_LLM else None,
    "corpus_embedding_seconds": corpus_seconds,
    "query_embedding_seconds": query_embed_seconds,
    "decomposition_seconds_total": sum(decomposition_seconds.values()),
    "decompositions": decompositions,
    "results": all_results,
}

with open(output_path, "w", encoding="utf-8") as f:
    json.dump(serializable, f, indent=2)

print(f"\nResults saved: {output_path}")
print("===== END HYBRID RETRIEVAL v4 =====")
