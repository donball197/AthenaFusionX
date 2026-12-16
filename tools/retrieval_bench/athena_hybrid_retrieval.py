import json
import math
import time
import urllib.request
from collections import Counter

EMBED_URL = "http://127.0.0.1:9380/v1/embeddings"
EMBED_MODEL = "granite-311m-edge"

MEMORIES = [
    ("M01", "The AthenaFusionX development environment targets ARM64 architecture."),
    ("M02", "The Rust compiler and Cargo versions are rustc 1.98.1 and cargo 1.98.1."),
    ("M03", "The LLVM version in the development environment is 21.1.8."),
    ("M04", "The Samsung S23 Ultra runs Android 15."),
    ("M05", "The S23 Ultra uses Termux with Debian running through PRoot."),
    ("M06", "The AthenaFusionX repository is located at /root/AthenaFusionX."),
    ("M07", "The LiteRT-LM chat server listens on localhost port 9379."),
    ("M08", "The Granite embedding service listens on localhost port 9380."),
    ("M09", "The embedding model is granite-311m-edge."),
    ("M10", "The Granite embedding vectors have 768 dimensions."),
    ("M11", "The LiteRT-LM server exposes gemma-4-e4b-it."),
    ("M12", "The LiteRT-LM server also exposes gemma-4-e2b-litert."),
    ("M13", "Gemma E2B GPU configuration supports a maximum of 4096 tokens."),
    ("M14", "Gemma E4B GPU configuration supports a maximum of 2048 tokens."),
    ("M15", "The project uses a nightly Rust toolchain."),
    ("M16", "The constrained Rust build command is cargo build -j 1."),
    ("M17", "The vector bridge uses 768-dimensional embeddings."),
    ("M18", "The project uses a Granite embedding model for semantic memory retrieval."),
    ("M19", "The runtime contains cognitive architecture and memory components."),
    ("M20", "The existing LiteRT-LM server should be reused rather than launching another Gemma instance."),
]

# Each required list is the ground-truth set of memory IDs.
# Each sub-query targets one required fact.
QUESTIONS = [
    ("Q01", "What architecture does the development environment target?",
     ["M01"], ["What architecture does AthenaFusionX target?"]),
    ("Q02", "What are the Rust compiler and Cargo versions?",
     ["M02"], ["What exact rustc and Cargo versions are installed?"]),
    ("Q03", "What LLVM version is installed?",
     ["M03"], ["What version of LLVM is used?"]),
    ("Q04", "What Android version does the S23 Ultra run?",
     ["M04"], ["Which Android version runs on the Samsung S23 Ultra?"]),
    ("Q05", "How does the S23 Ultra run Debian?",
     ["M05"], ["What environment runs Debian on the S23 Ultra?"]),
    ("Q06", "Where is the AthenaFusionX repository?",
     ["M06"], ["What is the repository path?"]),
    ("Q07", "What port does the LiteRT-LM chat server use?",
     ["M07"], ["Which localhost port serves LiteRT-LM chat?"]),
    ("Q08", "What port does the Granite embedding service use?",
     ["M08"], ["Which port serves Granite embeddings?"]),
    ("Q09", "What is the embedding model name?",
     ["M09"], ["Which model generates the embeddings?"]),
    ("Q10", "How many dimensions do Granite embeddings have?",
     ["M10"], ["What is the dimensionality of Granite vectors?"]),
    ("Q11", "Which Gemma E4B model is exposed?",
     ["M11"], ["What exact E4B model is served?"]),
    ("Q12", "Which Gemma E2B model is exposed?",
     ["M12"], ["What exact E2B model is served?"]),
    ("Q13", "What is the E2B GPU token limit?",
     ["M13"], ["How many maximum tokens does E2B GPU support?"]),
    ("Q14", "What is the E4B GPU token limit?",
     ["M14"], ["How many maximum tokens does E4B GPU support?"]),
    ("Q15", "Which Rust toolchain channel does the project use?",
     ["M15"], ["Is the project's Rust toolchain stable or nightly?"]),
    ("Q16", "What constrained build command was successful?",
     ["M16"], ["What Cargo command builds with one job?"]),
    ("Q17", "What embedding dimension does the vector bridge use?",
     ["M17"], ["What dimensionality does the vector bridge use?"]),
    ("Q18", "Which model is used for semantic memory retrieval?",
     ["M18"], ["What embedding model supports semantic memory?"]),
    ("Q19", "What kind of architecture components are in the runtime?",
     ["M19"], ["What cognitive and memory components exist in the runtime?"]),
    ("Q20", "Should a second Gemma server be launched?",
     ["M20"], ["Should the existing LiteRT-LM instance be reused?"]),
    ("Q21", "What Android version and Debian environment are used on the phone?",
     ["M04", "M05"], [
         "What Android version runs on the Samsung S23 Ultra?",
         "How does the S23 Ultra run Debian?"
     ]),
    ("Q22", "What are the Granite service port and embedding dimension?",
     ["M08", "M10"], [
         "Which port serves Granite embeddings?",
         "What is the dimensionality of Granite vectors?"
     ]),
    ("Q23", "What Gemma E4B model and chat port are exposed?",
     ["M11", "M07"], [
         "What exact E4B model is served?",
         "Which localhost port serves LiteRT-LM chat?"
     ]),
    ("Q24", "What Gemma E2B model and token limit are configured?",
     ["M12", "M13"], [
         "What exact E2B model is served?",
         "How many maximum tokens does E2B GPU support?"
     ]),
    ("Q25", "What E4B model and GPU token limit are configured?",
     ["M11", "M14"], [
         "What exact E4B model is served?",
         "How many maximum tokens does E4B GPU support?"
     ]),
    ("Q26", "What architecture, Rust version, and LLVM version are used?",
     ["M01", "M02", "M03"], [
         "What CPU architecture does the environment target?",
         "What exact rustc and Cargo versions are installed?",
         "What version of LLVM is used?"
     ]),
    ("Q27", "What is the repository path and what vector dimension is used?",
     ["M06", "M17"], [
         "What is the repository path?",
         "What dimensionality does the vector bridge use?"
     ]),
    ("Q28", "What are the embedding model, dimension, and service port?",
     ["M09", "M10", "M08"], [
         "Which model generates the embeddings?",
         "What is the dimensionality of Granite vectors?",
         "Which port serves Granite embeddings?"
     ]),
    ("Q29", "What Android version and phone Debian environment are used?",
     ["M04", "M05"], [
         "Which Android version runs on the Samsung S23 Ultra?",
         "What environment runs Debian on the S23 Ultra?"
     ]),
    ("Q30", "What cognitive architecture, nightly toolchain, and build command are used?",
     ["M19", "M15", "M16"], [
         "What cognitive and memory components exist in the runtime?",
         "Is the project's Rust toolchain stable or nightly?",
         "What Cargo command builds with one job?"
     ]),
]

def post(url, payload, timeout=60):
    data = json.dumps(payload).encode()
    req = urllib.request.Request(
        url, data=data,
        headers={"Content-Type": "application/json"}
    )
    with urllib.request.urlopen(req, timeout=timeout) as response:
        return json.loads(response.read().decode())

def embed(text):
    result = post(EMBED_URL, {
        "model": EMBED_MODEL,
        "input": text
    })
    return result["data"][0]["embedding"]

def cosine(a, b):
    dot = sum(x*y for x, y in zip(a, b))
    na = math.sqrt(sum(x*x for x in a))
    nb = math.sqrt(sum(y*y for y in b))
    return dot / (na * nb) if na and nb else 0.0

def rank(query_vector, vectors):
    scored = [
        (cosine(query_vector, vector), i)
        for i, vector in enumerate(vectors)
    ]
    return sorted(scored, reverse=True)

def run():
    print("===== HYBRID RETRIEVAL BENCHMARK =====")
    print("Embedding model:", EMBED_MODEL)
    print("Questions:", len(QUESTIONS))
    print("Memories:", len(MEMORIES))

    corpus_start = time.time()
    vectors = [embed(content) for _, content in MEMORIES]
    print("Embedding dimensions:", len(vectors[0]))
    print("Corpus embedding time: %.3fs" % (time.time()-corpus_start))

    cache = {}

    def query_rank(question):
        if question not in cache:
            cache[question] = embed(question)
        return rank(cache[question], vectors)

    totals = {
        method: Counter()
        for method in ("fixed", "adaptive", "hybrid")
    }
    latencies = {m: [] for m in totals}
    rows = []

    for qid, question, required, subquestions in QUESTIONS:
        start = time.time()

        combined_rank = query_rank(question)
        fixed = [i for _, i in combined_rank[:2]]

        adaptive_rankings = [
            query_rank(subquestion) for subquestion in subquestions
        ]
        adaptive = []
        for ranking in adaptive_rankings:
            # Preserve one best result per sub-question.
            if ranking:
                best = ranking[0][1]
                if best not in adaptive:
                    adaptive.append(best)

        # Hybrid: preserve fixed results, then add each sub-query's
        # strongest result, then fill remaining slots by relevance.
        hybrid = list(fixed)
        for ranking in adaptive_rankings:
            if ranking and ranking[0][1] not in hybrid:
                hybrid.append(ranking[0][1])

        # Relevance ordering, retaining the combined-query signal.
        combined_scores = {
            i: score for score, i in combined_rank
        }
        adaptive_scores = {}
        for ranking in adaptive_rankings:
            for score, i in ranking:
                adaptive_scores[i] = max(
                    score, adaptive_scores.get(i, -1.0)
                )

        hybrid.sort(
            key=lambda i: (
                adaptive_scores.get(i, -1.0),
                combined_scores.get(i, -1.0)
            ),
            reverse=True
        )

        methods = {
            "fixed": fixed,
            "adaptive": adaptive,
            "hybrid": hybrid
        }

        for method, selected in methods.items():
            selected_ids = {MEMORIES[i][0] for i in selected}
            required_set = set(required)
            hits = len(selected_ids & required_set)
            complete = required_set.issubset(selected_ids)
            precision = hits / len(selected_ids) if selected_ids else 0.0

            totals[method]["hits"] += hits
            totals[method]["required"] += len(required_set)
            totals[method]["selected"] += len(selected_ids)
            totals[method]["complete"] += int(complete)

        elapsed = time.time() - start
        for method in methods:
            latencies[method].append(elapsed)

        rows.append((qid, required, methods))

        def status(selected):
            ids = [MEMORIES[i][0] for i in selected]
            return ids

        print(
            qid,
            "required=", required,
            "fixed=", status(fixed),
            "adaptive=", status(adaptive),
            "hybrid=", status(hybrid)
        )

    print("\n===== AGGREGATE RESULTS =====")
    print("Questions:", len(QUESTIONS))
    for method, counts in totals.items():
        recall = counts["hits"] / counts["required"]
        precision = counts["hits"] / counts["selected"]
        complete = counts["complete"] / len(QUESTIONS)
        print("\n", method.upper())
        print("Complete:", counts["complete"], "/", len(QUESTIONS),
              "(%.1f%%)" % (100*complete))
        print("Fact recall:", counts["hits"], "/", counts["required"],
              "(%.1f%%)" % (100*recall))
        print("Precision:", "%.1f%%" % (100*precision))
        print("Average retrieval latency: %.4fs" %
              (sum(latencies[method])/len(latencies[method])))

    print("\n===== HYBRID DIFFERENCES =====")
    for qid, required, methods in rows:
        fixed_ok = set(required).issubset(
            {MEMORIES[i][0] for i in methods["fixed"]}
        )
        adaptive_ok = set(required).issubset(
            {MEMORIES[i][0] for i in methods["adaptive"]}
        )
        hybrid_ok = set(required).issubset(
            {MEMORIES[i][0] for i in methods["hybrid"]}
        )
        if hybrid_ok != (fixed_ok or adaptive_ok):
            print(qid, "fixed=", fixed_ok,
                  "adaptive=", adaptive_ok, "hybrid=", hybrid_ok)

    print("\n===== END =====")

if __name__ == "__main__":
    run()
