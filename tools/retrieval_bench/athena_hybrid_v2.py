import json, math, re, sys, time, urllib.request
from collections import Counter
import os; sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from athena_hybrid_retrieval import MEMORIES, QUESTIONS, EMBED_URL, EMBED_MODEL

CHAT_URL = "http://127.0.0.1:9379/v1/chat/completions"
CHAT_MODEL = "gemma-4-e4b-it"
USE_LLM = "--llm" in sys.argv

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
    GEN.append(f"The auxiliary index-{i} uses {64*(i%12+1)}-dimensional vectors.")
    GEN.append(f"The auxiliary profile-{i} supports a maximum of {1024*(i%8+1)} tokens.")
ALL = list(MEMORIES) + [(f"D{i:03d}", t) for i, t in enumerate(HAND + GEN)]
IDS = [m[0] for m in ALL]
N = len(ALL)

def post(url, payload, timeout=120):
    req = urllib.request.Request(url, json.dumps(payload).encode(),
                                 {"Content-Type": "application/json"})
    with urllib.request.urlopen(req, timeout=timeout) as r:
        return json.loads(r.read().decode())

def embed_many(texts):
    try:
        d = post(EMBED_URL, {"model": EMBED_MODEL, "input": texts})["data"]
        if len(d) == len(texts):
            return [x["embedding"] for x in d]
    except Exception:
        pass
    return [post(EMBED_URL, {"model": EMBED_MODEL, "input": t})["data"][0]["embedding"]
            for t in texts]

def cosine(a, b):
    na = math.sqrt(sum(x*x for x in a)); nb = math.sqrt(sum(y*y for y in b))
    return sum(x*y for x, y in zip(a, b)) / (na*nb) if na and nb else 0.0

STOP = set("the a an of is are in on to and or what which how does do for by with that this it its was were be".split())
def stem(w):
    if len(w) > 3 and w.endswith("s") and not w.endswith("ss"): w = w[:-1]
    for suf in ("ing", "ed"):
        if len(w) > len(suf) + 2 and w.endswith(suf):
            w = w[:-len(suf)]
            if len(w) > 2 and w[-1] == w[-2] and w[-1] not in "aeiouls": w = w[:-1]
            break
    if len(w) > 3 and w.endswith("e"): w = w[:-1]
    return w
def tok(s):
    out = []
    for raw in re.findall(r"[a-z0-9]+(?:[-./][a-z0-9]+)*", s.lower()):
        parts = re.split(r"[-./]", raw)
        if len(parts) > 1: out.append(raw)          # whole ID, e.g. gemma-4-e4b-it
        for w in parts:
            if w not in STOP: out.append(stem(w))
    return out

DOCS = [tok(t) for _, t in ALL]
AVG = sum(len(d) for d in DOCS) / N
DF = Counter(w for d in DOCS for w in set(d))
def bm25_scores(q, k1=1.5, b=0.75):
    qt = tok(q); sc = []
    for d in DOCS:
        tf = Counter(d); s = 0.0
        for w in qt:
            if w not in tf: continue
            idf = math.log(1 + (N - DF[w] + 0.5) / (DF[w] + 0.5))
            s += idf * tf[w] * (k1+1) / (tf[w] + k1*(1 - b + b*len(d)/AVG))
        sc.append(s)
    return sc

_b, _d, _q = {}, {}, {}
def bm25_rank(q):
    if q not in _b:
        s = bm25_scores(q); _b[q] = sorted(range(N), key=lambda i: (-s[i], i))
    return _b[q]
def qvec(q):
    if q not in _q:
        t = time.time(); v = embed_many([q])[0]; _q[q] = (v, time.time() - t)
    return _q[q]
def dense_rank(q):
    if q not in _d:
        v = qvec(q)[0]; _d[q] = sorted(range(N), key=lambda i: -cosine(v, VEC[i]))
    return _d[q]
def rrf(rankings, c=60):
    s = Counter()
    for r in rankings:
        for pos, i in enumerate(r): s[i] += 1.0 / (c + pos + 1)
    return sorted(range(N), key=lambda i: (-s[i], i))

def decompose(q):
    prompt = ("Split the question into independent single-fact questions, one per fact "
              "requested. If it asks for one fact, return it unchanged. "
              "Reply with only a JSON array of strings.\nQuestion: " + q)
    try:
        r = post(CHAT_URL, {"model": CHAT_MODEL, "temperature": 0, "max_tokens": 200,
                            "messages": [{"role": "user", "content": prompt}]})
        txt = r["choices"][0]["message"]["content"]
        subs = json.loads(txt[txt.index("["): txt.rindex("]") + 1])
        subs = [s for s in subs if isinstance(s, str) and s.strip()][:4]
        return subs or [q]
    except Exception:
        return [q]

def adaptive(rk, q, subs, k):
    sel = []
    for s in subs:
        b = rk(s)[0]
        if b not in sel: sel.append(b)
    if len(sel) < k:
        for i in rk(q):
            if len(sel) >= k: break
            if i not in sel: sel.append(i)
    return sel[:k]

def run_method(name, q, subs, k):
    used = set()
    def D(x): used.add(x); return dense_rank(x)
    def R(x): used.add(x); return rrf([dense_rank(x), bm25_rank(x)])
    if name == "fixed": sel = D(q)[:k]
    elif name == "bm25": sel = bm25_rank(q)[:k]
    elif name == "rrf": sel = R(q)[:k]
    elif name.startswith("adaptive_rrf"): sel = adaptive(R, q, subs, k)
    else: sel = adaptive(D, q, subs, k)
    return sel, sum(qvec(x)[1] for x in used)

USE_LLM2 = "--llm2" in sys.argv
USE_RR = "--rerank" in sys.argv
LLMT = Counter()

def chat(prompt, max_tokens=200):
    r = post(CHAT_URL, {"model": CHAT_MODEL, "temperature": 0, "max_tokens": max_tokens,
                        "messages": [{"role": "user", "content": prompt}]})
    return r["choices"][0]["message"]["content"]

DECOMP2 = """You split questions for a memory search system.
Rules:
- If the question asks about ONE thing, return it unchanged as a one-element JSON array.
- Split only when it asks for clearly different facts.
- Every sub-question must be self-contained: repeat the subject and key nouns from the original.
- Reply with only a JSON array of strings.

Question: What database does the billing service use?
["What database does the billing service use?"]
Question: Which OS does the build server run and what is its disk size?
["Which OS does the build server run?", "What is the disk size of the build server?"]
Question: What are the Nginx config path, log level, and listen port?
["What is the Nginx config path?", "What is the Nginx log level?", "What is the Nginx listen port?"]
Question: How much RAM does the Raspberry Pi have?
["How much RAM does the Raspberry Pi have?"]
"""

def decompose2(q):
    cap = 1 + q.count(",") + q.lower().count(" and ")
    if cap == 1: return [q]
    try:
        txt = chat(DECOMP2 + "Question: " + q + "\n")
        subs = json.loads(txt[txt.index("["): txt.rindex("]") + 1])
        subs = [x for x in subs if isinstance(x, str) and x.strip()][:cap]
        return subs or [q]
    except Exception:
        return [q]

def rerank_order(q, n_cand=10):
    cand = rrf([dense_rank(q), bm25_rank(q)])[:n_cand]
    lines = "\n".join("%s: %s" % (IDS[i], ALL[i][1]) for i in cand)
    prompt = ("Below are stored memories. Pick every memory needed to answer the question. "
              "Prefer exact matches on model names, ports and versions over loosely related ones. "
              "Reply with only a JSON array of memory IDs, best first.\n\nMemories:\n"
              + lines + "\n\nQuestion: " + q + "\n")
    picked = []
    try:
        by_id = {IDS[i]: i for i in cand}
        for tid in re.findall(r"\b[MD]\d{2,3}\b", chat(prompt, 80)):
            if tid in by_id and by_id[tid] not in picked: picked.append(by_id[tid])
    except Exception:
        pass
    return picked + [i for i in cand if i not in picked], cand

RR_CFG = {
    "rerank:e4b10": ("gemma-4-e4b-it", 10, 80),
    "rerank:e4b6":  ("gemma-4-e4b-it", 6, 40),
    "rerank:e2b10": ("gemma-4-e2b-litert", 10, 40),
}
FLAGMAP = {"--rr10": "rerank:e4b10", "--rr6": "rerank:e4b6", "--rre2b": "rerank:e2b10"}
USE_GATE = "--gate" in sys.argv
USE_HELD = "--heldout" in sys.argv
RR_ROWS = [v for f, v in FLAGMAP.items() if f in sys.argv]
if USE_GATE and "rerank:e4b10" not in RR_ROWS: RR_ROWS.insert(0, "rerank:e4b10")
GATES = ["gate:0.02", "gate:0.05", "gate:0.08", "gate:0.12"] if USE_GATE else []
KS = ["exact", 3, 5]

HELD = [
 ("H01", "Which port do I hit for the embeddings endpoint?", ["M08"]),
 ("H02", "what's the context limit for e4b on gpu", ["M14"]),
 ("H03", "Is rustc on stable or nightly here?", ["M15"]),
 ("H04", "Which Gemma variants can I call on the chat server?", ["M11", "M12"]),
 ("H05", "Where does the repo live and what's its architecture target?", ["M06", "M01"]),
 ("H06", "How big are the vectors from the embedder and what is the model called?", ["M10", "M09"]),
 ("H07", "Do I need to start another Gemma process?", ["M20"]),
 ("H08", "What's the max token setting for e2b on gpu, and which port is chat on?", ["M13", "M07"]),
 ("H09", "which android build and shell environment is on the S23", ["M04", "M05"]),
 ("H10", "What's the clang/LLVM release?", ["M03"]),
]
_hp = os.path.join(os.path.dirname(os.path.abspath(__file__)), "heldout.json")
if os.path.exists(_hp): HELD = [tuple(x) for x in json.load(open(_hp))]
HELD = [(a, b, c, [b]) for a, b, c in HELD]

def chat2(prompt, model, max_tokens):
    r = post(CHAT_URL, {"model": model, "temperature": 0, "max_tokens": max_tokens,
                        "messages": [{"role": "user", "content": prompt}]})
    return r["choices"][0]["message"]["content"]

_rr = {}
def rr_call(row, q):
    if (row, q) in _rr: return _rr[(row, q)]
    model, nc, mt = RR_CFG[row]
    cand = rrf([dense_rank(q), bm25_rank(q)])[:nc]
    lines = "\n".join("%s: %s" % (IDS[i], ALL[i][1]) for i in cand)
    prompt = ("Below are stored memories. Pick every memory needed to answer the question. "
              "Prefer exact matches on model names, ports and versions over loosely related ones. "
              "Reply with only a JSON array of memory IDs, best first.\n\nMemories:\n"
              + lines + "\n\nQuestion: " + q + "\n")
    picked = []; t0 = time.time()
    try:
        txt = chat2(prompt, model, mt)
        by_id = {IDS[i]: i for i in cand}
        for tid in re.findall(r"\b[MD]\d{2,3}\b", txt):
            if tid in by_id and by_id[tid] not in picked: picked.append(by_id[tid])
    except Exception as e:
        txt = "ERR %r" % (e,)
    dt = time.time() - t0
    order = picked + [i for i in cand if i not in picked]
    _rr[(row, q)] = (order, cand, picked, dt, txt)
    return _rr[(row, q)]

def gap_of(q):
    v = qvec(q)[0]; r = dense_rank(q)
    return cosine(v, VEC[r[0]]) - cosine(v, VEC[r[1]])
def gate_skip(q, g):
    return dense_rank(q)[0] == bm25_rank(q)[0] and gap_of(q) >= g

def eval_set(label, qs, methods):
    nq = len(qs)
    tot = {(m, kk): Counter() for m in methods for kk in KS}
    llm = Counter(); skipped = Counter(); embed = {m: [] for m in methods}
    for qid, q, req, osubs in qs:
        rs = set(req)
        for m in methods:
            for kk in KS:
                k = len(req) if kk == "exact" else kk
                cand = None
                if m.startswith("rerank:"):
                    order, cand, picked, dt, txt = rr_call(m, q)
                    sel, l = order[:k], qvec(q)[1]
                    if kk == "exact": llm[m] += dt
                elif m.startswith("gate:"):
                    if gate_skip(q, float(m[5:])):
                        sel, l = rrf([dense_rank(q), bm25_rank(q)])[:k], qvec(q)[1]
                        if kk == "exact": skipped[m] += 1
                    else:
                        order, cand, picked, dt, txt = rr_call("rerank:e4b10", q)
                        sel, l = order[:k], qvec(q)[1]
                        if kk == "exact": llm[m] += dt
                else:
                    sel, l = run_method(m, q, osubs if ":" in m else None, k)
                got = {IDS[i] for i in sel}
                c = tot[(m, kk)]
                c["hits"] += len(got & rs); c["req"] += len(req); c["sel"] += k
                c["complete"] += int(rs <= got)
                if kk == "exact":
                    embed[m].append(l)
                    if m.startswith("rerank:") and not rs <= got:
                        inc = rs <= {IDS[i] for i in cand}
                        print(qid, m, "CAND-MISS" if not inc else "JUDGE-MISS", "req=", req,
                              "cand=", [IDS[i] for i in cand], "picked=", [IDS[i] for i in picked],
                              "raw=", repr(txt[:60]))
    print("\n===== %s: complete (all required facts retrieved) =====" % label)
    print("%-20s %-10s %-10s %-10s %-11s %-9s %s" % ("method", "exact-k", "@3", "@5", "embed ms/q", "LLM ms/q", "skipped"))
    for m in methods:
        cells = ["%2d/%d %3.0f%%" % (tot[(m, kk)]["complete"], nq, 100*tot[(m, kk)]["complete"]/nq) for kk in KS]
        print("%-20s %-10s %-10s %-10s %9.1f %9.0f %s" % (
            m, cells[0], cells[1], cells[2], 1000*sum(embed[m])/nq, 1000*llm[m]/nq,
            ("%d/%d" % (skipped[m], nq)) if m.startswith("gate:") else ""))
    print("\n===== %s: fact recall =====" % label)
    print("%-20s %-10s %-10s %-10s %s" % ("method", "exact-k", "@3", "@5", "precision@exact"))
    for m in methods:
        cells = ["%2d/%d %3.0f%%" % (tot[(m, kk)]["hits"], tot[(m, kk)]["req"], 100*tot[(m, kk)]["hits"]/tot[(m, kk)]["req"]) for kk in KS]
        e = tot[(m, "exact")]
        print("%-20s %-10s %-10s %-10s %5.1f%%" % (m, cells[0], cells[1], cells[2], 100*e["hits"]/e["sel"]))

RR_CFG = {
    "rerank:e4b10": ("gemma-4-e4b-it", 10, 80),
    "rerank:e4b6":  ("gemma-4-e4b-it", 6, 40),
    "rerank:e2b10": ("gemma-4-e2b-litert", 10, 40),
}
FLAGMAP = {"--rr10": "rerank:e4b10", "--rr6": "rerank:e4b6", "--rre2b": "rerank:e2b10"}
USE_GATE = "--gate" in sys.argv
USE_HELD = "--heldout" in sys.argv
RR_ROWS = [v for f, v in FLAGMAP.items() if f in sys.argv]
if USE_GATE and "rerank:e4b10" not in RR_ROWS: RR_ROWS.insert(0, "rerank:e4b10")
GATES = ["gate:0.02", "gate:0.05", "gate:0.08", "gate:0.12"] if USE_GATE else []
KS = ["exact", 3, 5]

HELD = [
 ("H01", "Which port do I hit for the embeddings endpoint?", ["M08"]),
 ("H02", "what's the context limit for e4b on gpu", ["M14"]),
 ("H03", "Is rustc on stable or nightly here?", ["M15"]),
 ("H04", "Which Gemma variants can I call on the chat server?", ["M11", "M12"]),
 ("H05", "Where does the repo live and what's its architecture target?", ["M06", "M01"]),
 ("H06", "How big are the vectors from the embedder and what is the model called?", ["M10", "M09"]),
 ("H07", "Do I need to start another Gemma process?", ["M20"]),
 ("H08", "What's the max token setting for e2b on gpu, and which port is chat on?", ["M13", "M07"]),
 ("H09", "which android build and shell environment is on the S23", ["M04", "M05"]),
 ("H10", "What's the clang/LLVM release?", ["M03"]),
]
_hp = os.path.join(os.path.dirname(os.path.abspath(__file__)), "heldout.json")
if os.path.exists(_hp): HELD = [tuple(x) for x in json.load(open(_hp))]
HELD = [(a, b, c, [b]) for a, b, c in HELD]

def chat2(prompt, model, max_tokens):
    r = post(CHAT_URL, {"model": model, "temperature": 0, "max_tokens": max_tokens,
                        "messages": [{"role": "user", "content": prompt}]})
    return r["choices"][0]["message"]["content"]

_rr = {}
def rr_call(row, q):
    if (row, q) in _rr: return _rr[(row, q)]
    model, nc, mt = RR_CFG[row]
    cand = rrf([dense_rank(q), bm25_rank(q)])[:nc]
    lines = "\n".join("%s: %s" % (IDS[i], ALL[i][1]) for i in cand)
    prompt = ("Below are stored memories. Pick every memory needed to answer the question. "
              "Prefer exact matches on model names, ports and versions over loosely related ones. "
              "Reply with only a JSON array of memory IDs, best first.\n\nMemories:\n"
              + lines + "\n\nQuestion: " + q + "\n")
    picked = []; t0 = time.time()
    try:
        txt = chat2(prompt, model, mt)
        by_id = {IDS[i]: i for i in cand}
        for tid in re.findall(r"\b[MD]\d{2,3}\b", txt):
            if tid in by_id and by_id[tid] not in picked: picked.append(by_id[tid])
    except Exception as e:
        txt = "ERR %r" % (e,)
    dt = time.time() - t0
    order = picked + [i for i in cand if i not in picked]
    _rr[(row, q)] = (order, cand, picked, dt, txt)
    return _rr[(row, q)]

def gap_of(q):
    v = qvec(q)[0]; r = dense_rank(q)
    return cosine(v, VEC[r[0]]) - cosine(v, VEC[r[1]])
def gate_skip(q, g):
    return dense_rank(q)[0] == bm25_rank(q)[0] and gap_of(q) >= g

def eval_set(label, qs, methods):
    nq = len(qs)
    tot = {(m, kk): Counter() for m in methods for kk in KS}
    llm = Counter(); skipped = Counter(); embed = {m: [] for m in methods}
    for qid, q, req, osubs in qs:
        rs = set(req)
        for m in methods:
            for kk in KS:
                k = len(req) if kk == "exact" else kk
                cand = None
                if m.startswith("rerank:"):
                    order, cand, picked, dt, txt = rr_call(m, q)
                    sel, l = order[:k], qvec(q)[1]
                    if kk == "exact": llm[m] += dt
                elif m.startswith("gate:"):
                    if gate_skip(q, float(m[5:])):
                        sel, l = rrf([dense_rank(q), bm25_rank(q)])[:k], qvec(q)[1]
                        if kk == "exact": skipped[m] += 1
                    else:
                        order, cand, picked, dt, txt = rr_call("rerank:e4b10", q)
                        sel, l = order[:k], qvec(q)[1]
                        if kk == "exact": llm[m] += dt
                else:
                    sel, l = run_method(m, q, osubs if ":" in m else None, k)
                got = {IDS[i] for i in sel}
                c = tot[(m, kk)]
                c["hits"] += len(got & rs); c["req"] += len(req); c["sel"] += k
                c["complete"] += int(rs <= got)
                if kk == "exact":
                    embed[m].append(l)
                    if m.startswith("rerank:") and not rs <= got:
                        inc = rs <= {IDS[i] for i in cand}
                        print(qid, m, "CAND-MISS" if not inc else "JUDGE-MISS", "req=", req,
                              "cand=", [IDS[i] for i in cand], "picked=", [IDS[i] for i in picked],
                              "raw=", repr(txt[:60]))
    print("\n===== %s: complete (all required facts retrieved) =====" % label)
    print("%-20s %-10s %-10s %-10s %-11s %-9s %s" % ("method", "exact-k", "@3", "@5", "embed ms/q", "LLM ms/q", "skipped"))
    for m in methods:
        cells = ["%2d/%d %3.0f%%" % (tot[(m, kk)]["complete"], nq, 100*tot[(m, kk)]["complete"]/nq) for kk in KS]
        print("%-20s %-10s %-10s %-10s %9.1f %9.0f %s" % (
            m, cells[0], cells[1], cells[2], 1000*sum(embed[m])/nq, 1000*llm[m]/nq,
            ("%d/%d" % (skipped[m], nq)) if m.startswith("gate:") else ""))
    print("\n===== %s: fact recall =====" % label)
    print("%-20s %-10s %-10s %-10s %s" % ("method", "exact-k", "@3", "@5", "precision@exact"))
    for m in methods:
        cells = ["%2d/%d %3.0f%%" % (tot[(m, kk)]["hits"], tot[(m, kk)]["req"], 100*tot[(m, kk)]["hits"]/tot[(m, kk)]["req"]) for kk in KS]
        e = tot[(m, "exact")]
        print("%-20s %-10s %-10s %-10s %5.1f%%" % (m, cells[0], cells[1], cells[2], 100*e["hits"]/e["sel"]))

RR_CFG = {
    "rerank:e4b10": ("gemma-4-e4b-it", 10, 80),
    "rerank:e4b6":  ("gemma-4-e4b-it", 6, 40),
    "rerank:e2b10": ("gemma-4-e2b-litert", 10, 40),
}
FLAGMAP = {"--rr10": "rerank:e4b10", "--rr6": "rerank:e4b6", "--rre2b": "rerank:e2b10"}
USE_GATE = "--gate" in sys.argv
USE_HELD = "--heldout" in sys.argv
RR_ROWS = [v for f, v in FLAGMAP.items() if f in sys.argv]
if USE_GATE and "rerank:e4b10" not in RR_ROWS: RR_ROWS.insert(0, "rerank:e4b10")
GATES = ["gate:0.02", "gate:0.05", "gate:0.08", "gate:0.12"] if USE_GATE else []
KS = ["exact", 3, 5]

HELD = [
 ("H01", "Which port do I hit for the embeddings endpoint?", ["M08"]),
 ("H02", "what's the context limit for e4b on gpu", ["M14"]),
 ("H03", "Is rustc on stable or nightly here?", ["M15"]),
 ("H04", "Which Gemma variants can I call on the chat server?", ["M11", "M12"]),
 ("H05", "Where does the repo live and what's its architecture target?", ["M06", "M01"]),
 ("H06", "How big are the vectors from the embedder and what is the model called?", ["M10", "M09"]),
 ("H07", "Do I need to start another Gemma process?", ["M20"]),
 ("H08", "What's the max token setting for e2b on gpu, and which port is chat on?", ["M13", "M07"]),
 ("H09", "which android build and shell environment is on the S23", ["M04", "M05"]),
 ("H10", "What's the clang/LLVM release?", ["M03"]),
]
_hp = os.path.join(os.path.dirname(os.path.abspath(__file__)), "heldout.json")
if os.path.exists(_hp): HELD = [tuple(x) for x in json.load(open(_hp))]
HELD = [(a, b, c, [b]) for a, b, c in HELD]

def chat2(prompt, model, max_tokens):
    r = post(CHAT_URL, {"model": model, "temperature": 0, "max_tokens": max_tokens,
                        "messages": [{"role": "user", "content": prompt}]})
    return r["choices"][0]["message"]["content"]

_rr = {}
def rr_call(row, q):
    if (row, q) in _rr: return _rr[(row, q)]
    model, nc, mt = RR_CFG[row]
    cand = rrf([dense_rank(q), bm25_rank(q)])[:nc]
    lines = "\n".join("%s: %s" % (IDS[i], ALL[i][1]) for i in cand)
    prompt = ("Below are stored memories. Pick every memory needed to answer the question. "
              "Prefer exact matches on model names, ports and versions over loosely related ones. "
              "Reply with only a JSON array of memory IDs, best first.\n\nMemories:\n"
              + lines + "\n\nQuestion: " + q + "\n")
    picked = []; t0 = time.time()
    try:
        txt = chat2(prompt, model, mt)
        by_id = {IDS[i]: i for i in cand}
        for tid in re.findall(r"\b[MD]\d{2,3}\b", txt):
            if tid in by_id and by_id[tid] not in picked: picked.append(by_id[tid])
    except Exception as e:
        txt = "ERR %r" % (e,)
    dt = time.time() - t0
    order = picked + [i for i in cand if i not in picked]
    _rr[(row, q)] = (order, cand, picked, dt, txt)
    return _rr[(row, q)]

def gap_of(q):
    v = qvec(q)[0]; r = dense_rank(q)
    return cosine(v, VEC[r[0]]) - cosine(v, VEC[r[1]])
def gate_skip(q, g):
    return dense_rank(q)[0] == bm25_rank(q)[0] and gap_of(q) >= g

def eval_set(label, qs, methods):
    nq = len(qs)
    tot = {(m, kk): Counter() for m in methods for kk in KS}
    llm = Counter(); skipped = Counter(); embed = {m: [] for m in methods}
    for qid, q, req, osubs in qs:
        rs = set(req)
        for m in methods:
            for kk in KS:
                k = len(req) if kk == "exact" else kk
                cand = None
                if m.startswith("rerank:"):
                    order, cand, picked, dt, txt = rr_call(m, q)
                    sel, l = order[:k], qvec(q)[1]
                    if kk == "exact": llm[m] += dt
                elif m.startswith("gate:"):
                    if gate_skip(q, float(m[5:])):
                        sel, l = rrf([dense_rank(q), bm25_rank(q)])[:k], qvec(q)[1]
                        if kk == "exact": skipped[m] += 1
                    else:
                        order, cand, picked, dt, txt = rr_call("rerank:e4b10", q)
                        sel, l = order[:k], qvec(q)[1]
                        if kk == "exact": llm[m] += dt
                else:
                    sel, l = run_method(m, q, osubs if ":" in m else None, k)
                got = {IDS[i] for i in sel}
                c = tot[(m, kk)]
                c["hits"] += len(got & rs); c["req"] += len(req); c["sel"] += k
                c["complete"] += int(rs <= got)
                if kk == "exact":
                    embed[m].append(l)
                    if m.startswith("rerank:") and not rs <= got:
                        inc = rs <= {IDS[i] for i in cand}
                        print(qid, m, "CAND-MISS" if not inc else "JUDGE-MISS", "req=", req,
                              "cand=", [IDS[i] for i in cand], "picked=", [IDS[i] for i in picked],
                              "raw=", repr(txt[:60]))
    print("\n===== %s: complete (all required facts retrieved) =====" % label)
    print("%-20s %-10s %-10s %-10s %-11s %-9s %s" % ("method", "exact-k", "@3", "@5", "embed ms/q", "LLM ms/q", "skipped"))
    for m in methods:
        cells = ["%2d/%d %3.0f%%" % (tot[(m, kk)]["complete"], nq, 100*tot[(m, kk)]["complete"]/nq) for kk in KS]
        print("%-20s %-10s %-10s %-10s %9.1f %9.0f %s" % (
            m, cells[0], cells[1], cells[2], 1000*sum(embed[m])/nq, 1000*llm[m]/nq,
            ("%d/%d" % (skipped[m], nq)) if m.startswith("gate:") else ""))
    print("\n===== %s: fact recall =====" % label)
    print("%-20s %-10s %-10s %-10s %s" % ("method", "exact-k", "@3", "@5", "precision@exact"))
    for m in methods:
        cells = ["%2d/%d %3.0f%%" % (tot[(m, kk)]["hits"], tot[(m, kk)]["req"], 100*tot[(m, kk)]["hits"]/tot[(m, kk)]["req"]) for kk in KS]
        e = tot[(m, "exact")]
        print("%-20s %-10s %-10s %-10s %5.1f%%" % (m, cells[0], cells[1], cells[2], 100*e["hits"]/e["sel"]))

RR_CFG = {
    "rerank:e4b10": ("gemma-4-e4b-it", 10, 80),
    "rerank:e4b6":  ("gemma-4-e4b-it", 6, 40),
    "rerank:e2b10": ("gemma-4-e2b-litert", 10, 40),
}
FLAGMAP = {"--rr10": "rerank:e4b10", "--rr6": "rerank:e4b6", "--rre2b": "rerank:e2b10"}
USE_GATE = "--gate" in sys.argv
USE_HELD = "--heldout" in sys.argv
RR_ROWS = [v for f, v in FLAGMAP.items() if f in sys.argv]
if USE_GATE and "rerank:e4b10" not in RR_ROWS: RR_ROWS.insert(0, "rerank:e4b10")
GATES = ["gate:0.02", "gate:0.05", "gate:0.08", "gate:0.12"] if USE_GATE else []
KS = ["exact", 3, 5]

HELD = [
 ("H01", "Which port do I hit for the embeddings endpoint?", ["M08"]),
 ("H02", "what's the context limit for e4b on gpu", ["M14"]),
 ("H03", "Is rustc on stable or nightly here?", ["M15"]),
 ("H04", "Which Gemma variants can I call on the chat server?", ["M11", "M12"]),
 ("H05", "Where does the repo live and what's its architecture target?", ["M06", "M01"]),
 ("H06", "How big are the vectors from the embedder and what is the model called?", ["M10", "M09"]),
 ("H07", "Do I need to start another Gemma process?", ["M20"]),
 ("H08", "What's the max token setting for e2b on gpu, and which port is chat on?", ["M13", "M07"]),
 ("H09", "which android build and shell environment is on the S23", ["M04", "M05"]),
 ("H10", "What's the clang/LLVM release?", ["M03"]),
]
_hp = os.path.join(os.path.dirname(os.path.abspath(__file__)), "heldout.json")
if os.path.exists(_hp): HELD = [tuple(x) for x in json.load(open(_hp))]
HELD = [(a, b, c, [b]) for a, b, c in HELD]

def chat2(prompt, model, max_tokens):
    r = post(CHAT_URL, {"model": model, "temperature": 0, "max_tokens": max_tokens,
                        "messages": [{"role": "user", "content": prompt}]})
    return r["choices"][0]["message"]["content"]

_rr = {}
def rr_call(row, q):
    if (row, q) in _rr: return _rr[(row, q)]
    model, nc, mt = RR_CFG[row]
    cand = rrf([dense_rank(q), bm25_rank(q)])[:nc]
    lines = "\n".join("%s: %s" % (IDS[i], ALL[i][1]) for i in cand)
    prompt = ("Below are stored memories. Pick every memory needed to answer the question. "
              "Prefer exact matches on model names, ports and versions over loosely related ones. "
              "Reply with only a JSON array of memory IDs, best first.\n\nMemories:\n"
              + lines + "\n\nQuestion: " + q + "\n")
    picked = []; t0 = time.time()
    try:
        txt = chat2(prompt, model, mt)
        by_id = {IDS[i]: i for i in cand}
        for tid in re.findall(r"\b[MD]\d{2,3}\b", txt):
            if tid in by_id and by_id[tid] not in picked: picked.append(by_id[tid])
    except Exception as e:
        txt = "ERR %r" % (e,)
    dt = time.time() - t0
    order = picked + [i for i in cand if i not in picked]
    _rr[(row, q)] = (order, cand, picked, dt, txt)
    return _rr[(row, q)]

def gap_of(q):
    v = qvec(q)[0]; r = dense_rank(q)
    return cosine(v, VEC[r[0]]) - cosine(v, VEC[r[1]])
def gate_skip(q, g):
    return dense_rank(q)[0] == bm25_rank(q)[0] and gap_of(q) >= g

def eval_set(label, qs, methods):
    nq = len(qs)
    tot = {(m, kk): Counter() for m in methods for kk in KS}
    llm = Counter(); skipped = Counter(); embed = {m: [] for m in methods}
    for qid, q, req, osubs in qs:
        rs = set(req)
        for m in methods:
            for kk in KS:
                k = len(req) if kk == "exact" else kk
                cand = None
                if m.startswith("rerank:"):
                    order, cand, picked, dt, txt = rr_call(m, q)
                    sel, l = order[:k], qvec(q)[1]
                    if kk == "exact": llm[m] += dt
                elif m.startswith("gate:"):
                    if gate_skip(q, float(m[5:])):
                        sel, l = rrf([dense_rank(q), bm25_rank(q)])[:k], qvec(q)[1]
                        if kk == "exact": skipped[m] += 1
                    else:
                        order, cand, picked, dt, txt = rr_call("rerank:e4b10", q)
                        sel, l = order[:k], qvec(q)[1]
                        if kk == "exact": llm[m] += dt
                else:
                    sel, l = run_method(m, q, osubs if ":" in m else None, k)
                got = {IDS[i] for i in sel}
                c = tot[(m, kk)]
                c["hits"] += len(got & rs); c["req"] += len(req); c["sel"] += k
                c["complete"] += int(rs <= got)
                if kk == "exact":
                    embed[m].append(l)
                    if m.startswith("rerank:") and not rs <= got:
                        inc = rs <= {IDS[i] for i in cand}
                        print(qid, m, "CAND-MISS" if not inc else "JUDGE-MISS", "req=", req,
                              "cand=", [IDS[i] for i in cand], "picked=", [IDS[i] for i in picked],
                              "raw=", repr(txt[:60]))
    print("\n===== %s: complete (all required facts retrieved) =====" % label)
    print("%-20s %-10s %-10s %-10s %-11s %-9s %s" % ("method", "exact-k", "@3", "@5", "embed ms/q", "LLM ms/q", "skipped"))
    for m in methods:
        cells = ["%2d/%d %3.0f%%" % (tot[(m, kk)]["complete"], nq, 100*tot[(m, kk)]["complete"]/nq) for kk in KS]
        print("%-20s %-10s %-10s %-10s %9.1f %9.0f %s" % (
            m, cells[0], cells[1], cells[2], 1000*sum(embed[m])/nq, 1000*llm[m]/nq,
            ("%d/%d" % (skipped[m], nq)) if m.startswith("gate:") else ""))
    print("\n===== %s: fact recall =====" % label)
    print("%-20s %-10s %-10s %-10s %s" % ("method", "exact-k", "@3", "@5", "precision@exact"))
    for m in methods:
        cells = ["%2d/%d %3.0f%%" % (tot[(m, kk)]["hits"], tot[(m, kk)]["req"], 100*tot[(m, kk)]["hits"]/tot[(m, kk)]["req"]) for kk in KS]
        e = tot[(m, "exact")]
        print("%-20s %-10s %-10s %-10s %5.1f%%" % (m, cells[0], cells[1], cells[2], 100*e["hits"]/e["sel"]))

RR_CFG = {
    "rerank:e4b10": ("gemma-4-e4b-it", 10, 80),
    "rerank:e4b6":  ("gemma-4-e4b-it", 6, 40),
    "rerank:e2b10": ("gemma-4-e2b-litert", 10, 40),
}
FLAGMAP = {"--rr10": "rerank:e4b10", "--rr6": "rerank:e4b6", "--rre2b": "rerank:e2b10"}
USE_GATE = "--gate" in sys.argv
USE_HELD = "--heldout" in sys.argv
RR_ROWS = [v for f, v in FLAGMAP.items() if f in sys.argv]
if USE_GATE and "rerank:e4b10" not in RR_ROWS: RR_ROWS.insert(0, "rerank:e4b10")
GATES = ["gate:0.02", "gate:0.05", "gate:0.08", "gate:0.12"] if USE_GATE else []
KS = ["exact", 3, 5]

HELD = [
 ("H01", "Which port do I hit for the embeddings endpoint?", ["M08"]),
 ("H02", "what's the context limit for e4b on gpu", ["M14"]),
 ("H03", "Is rustc on stable or nightly here?", ["M15"]),
 ("H04", "Which Gemma variants can I call on the chat server?", ["M11", "M12"]),
 ("H05", "Where does the repo live and what's its architecture target?", ["M06", "M01"]),
 ("H06", "How big are the vectors from the embedder and what is the model called?", ["M10", "M09"]),
 ("H07", "Do I need to start another Gemma process?", ["M20"]),
 ("H08", "What's the max token setting for e2b on gpu, and which port is chat on?", ["M13", "M07"]),
 ("H09", "which android build and shell environment is on the S23", ["M04", "M05"]),
 ("H10", "What's the clang/LLVM release?", ["M03"]),
]
_hp = os.path.join(os.path.dirname(os.path.abspath(__file__)), "heldout.json")
if os.path.exists(_hp): HELD = [tuple(x) for x in json.load(open(_hp))]
HELD = [(a, b, c, [b]) for a, b, c in HELD]

def chat2(prompt, model, max_tokens):
    r = post(CHAT_URL, {"model": model, "temperature": 0, "max_tokens": max_tokens,
                        "messages": [{"role": "user", "content": prompt}]})
    return r["choices"][0]["message"]["content"]

_rr = {}
def rr_call(row, q):
    if (row, q) in _rr: return _rr[(row, q)]
    model, nc, mt = RR_CFG[row]
    cand = rrf([dense_rank(q), bm25_rank(q)])[:nc]
    lines = "\n".join("%s: %s" % (IDS[i], ALL[i][1]) for i in cand)
    prompt = ("Below are stored memories. Pick every memory needed to answer the question. "
              "Prefer exact matches on model names, ports and versions over loosely related ones. "
              "Reply with only a JSON array of memory IDs, best first.\n\nMemories:\n"
              + lines + "\n\nQuestion: " + q + "\n")
    picked = []; t0 = time.time()
    try:
        txt = chat2(prompt, model, mt)
        by_id = {IDS[i]: i for i in cand}
        for tid in re.findall(r"\b[MD]\d{2,3}\b", txt):
            if tid in by_id and by_id[tid] not in picked: picked.append(by_id[tid])
    except Exception as e:
        txt = "ERR %r" % (e,)
    dt = time.time() - t0
    order = picked + [i for i in cand if i not in picked]
    _rr[(row, q)] = (order, cand, picked, dt, txt)
    return _rr[(row, q)]

def gap_of(q):
    v = qvec(q)[0]; r = dense_rank(q)
    return cosine(v, VEC[r[0]]) - cosine(v, VEC[r[1]])
def gate_skip(q, g):
    return dense_rank(q)[0] == bm25_rank(q)[0] and gap_of(q) >= g

def eval_set(label, qs, methods):
    nq = len(qs)
    tot = {(m, kk): Counter() for m in methods for kk in KS}
    llm = Counter(); skipped = Counter(); embed = {m: [] for m in methods}
    for qid, q, req, osubs in qs:
        rs = set(req)
        for m in methods:
            for kk in KS:
                k = len(req) if kk == "exact" else kk
                cand = None
                if m.startswith("rerank:"):
                    order, cand, picked, dt, txt = rr_call(m, q)
                    sel, l = order[:k], qvec(q)[1]
                    if kk == "exact": llm[m] += dt
                elif m.startswith("gate:"):
                    if gate_skip(q, float(m[5:])):
                        sel, l = rrf([dense_rank(q), bm25_rank(q)])[:k], qvec(q)[1]
                        if kk == "exact": skipped[m] += 1
                    else:
                        order, cand, picked, dt, txt = rr_call("rerank:e4b10", q)
                        sel, l = order[:k], qvec(q)[1]
                        if kk == "exact": llm[m] += dt
                else:
                    sel, l = run_method(m, q, osubs if ":" in m else None, k)
                got = {IDS[i] for i in sel}
                c = tot[(m, kk)]
                c["hits"] += len(got & rs); c["req"] += len(req); c["sel"] += k
                c["complete"] += int(rs <= got)
                if kk == "exact":
                    embed[m].append(l)
                    if m.startswith("rerank:") and not rs <= got:
                        inc = rs <= {IDS[i] for i in cand}
                        print(qid, m, "CAND-MISS" if not inc else "JUDGE-MISS", "req=", req,
                              "cand=", [IDS[i] for i in cand], "picked=", [IDS[i] for i in picked],
                              "raw=", repr(txt[:60]))
    print("\n===== %s: complete (all required facts retrieved) =====" % label)
    print("%-20s %-10s %-10s %-10s %-11s %-9s %s" % ("method", "exact-k", "@3", "@5", "embed ms/q", "LLM ms/q", "skipped"))
    for m in methods:
        cells = ["%2d/%d %3.0f%%" % (tot[(m, kk)]["complete"], nq, 100*tot[(m, kk)]["complete"]/nq) for kk in KS]
        print("%-20s %-10s %-10s %-10s %9.1f %9.0f %s" % (
            m, cells[0], cells[1], cells[2], 1000*sum(embed[m])/nq, 1000*llm[m]/nq,
            ("%d/%d" % (skipped[m], nq)) if m.startswith("gate:") else ""))
    print("\n===== %s: fact recall =====" % label)
    print("%-20s %-10s %-10s %-10s %s" % ("method", "exact-k", "@3", "@5", "precision@exact"))
    for m in methods:
        cells = ["%2d/%d %3.0f%%" % (tot[(m, kk)]["hits"], tot[(m, kk)]["req"], 100*tot[(m, kk)]["hits"]/tot[(m, kk)]["req"]) for kk in KS]
        e = tot[(m, "exact")]
        print("%-20s %-10s %-10s %-10s %5.1f%%" % (m, cells[0], cells[1], cells[2], 100*e["hits"]/e["sel"]))

RR_CFG = {
    "rerank:e4b10": ("gemma-4-e4b-it", 10, 80),
    "rerank:e4b6":  ("gemma-4-e4b-it", 6, 40),
    "rerank:e2b10": ("gemma-4-e2b-litert", 10, 40),
}
FLAGMAP = {"--rr10": "rerank:e4b10", "--rr6": "rerank:e4b6", "--rre2b": "rerank:e2b10"}
USE_GATE = "--gate" in sys.argv
USE_HELD = "--heldout" in sys.argv
RR_ROWS = [v for f, v in FLAGMAP.items() if f in sys.argv]
if USE_GATE and "rerank:e4b10" not in RR_ROWS: RR_ROWS.insert(0, "rerank:e4b10")
GATES = ["gate:0.02", "gate:0.05", "gate:0.08", "gate:0.12"] if USE_GATE else []
KS = ["exact", 3, 5]

HELD = [
 ("H01", "Which port do I hit for the embeddings endpoint?", ["M08"]),
 ("H02", "what's the context limit for e4b on gpu", ["M14"]),
 ("H03", "Is rustc on stable or nightly here?", ["M15"]),
 ("H04", "Which Gemma variants can I call on the chat server?", ["M11", "M12"]),
 ("H05", "Where does the repo live and what's its architecture target?", ["M06", "M01"]),
 ("H06", "How big are the vectors from the embedder and what is the model called?", ["M10", "M09"]),
 ("H07", "Do I need to start another Gemma process?", ["M20"]),
 ("H08", "What's the max token setting for e2b on gpu, and which port is chat on?", ["M13", "M07"]),
 ("H09", "which android build and shell environment is on the S23", ["M04", "M05"]),
 ("H10", "What's the clang/LLVM release?", ["M03"]),
]
_hp = os.path.join(os.path.dirname(os.path.abspath(__file__)), "heldout.json")
if os.path.exists(_hp): HELD = [tuple(x) for x in json.load(open(_hp))]
HELD = [(a, b, c, [b]) for a, b, c in HELD]

def chat2(prompt, model, max_tokens):
    r = post(CHAT_URL, {"model": model, "temperature": 0, "max_tokens": max_tokens,
                        "messages": [{"role": "user", "content": prompt}]})
    return r["choices"][0]["message"]["content"]

_rr = {}
def rr_call(row, q):
    if (row, q) in _rr: return _rr[(row, q)]
    model, nc, mt = RR_CFG[row]
    cand = rrf([dense_rank(q), bm25_rank(q)])[:nc]
    lines = "\n".join("%s: %s" % (IDS[i], ALL[i][1]) for i in cand)
    prompt = ("Below are stored memories. Pick every memory needed to answer the question. "
              "Prefer exact matches on model names, ports and versions over loosely related ones. "
              "Reply with only a JSON array of memory IDs, best first.\n\nMemories:\n"
              + lines + "\n\nQuestion: " + q + "\n")
    picked = []; t0 = time.time()
    try:
        txt = chat2(prompt, model, mt)
        by_id = {IDS[i]: i for i in cand}
        for tid in re.findall(r"\b[MD]\d{2,3}\b", txt):
            if tid in by_id and by_id[tid] not in picked: picked.append(by_id[tid])
    except Exception as e:
        txt = "ERR %r" % (e,)
    dt = time.time() - t0
    order = picked + [i for i in cand if i not in picked]
    _rr[(row, q)] = (order, cand, picked, dt, txt)
    return _rr[(row, q)]

def gap_of(q):
    v = qvec(q)[0]; r = dense_rank(q)
    return cosine(v, VEC[r[0]]) - cosine(v, VEC[r[1]])
def gate_skip(q, g):
    return dense_rank(q)[0] == bm25_rank(q)[0] and gap_of(q) >= g

def eval_set(label, qs, methods):
    nq = len(qs)
    tot = {(m, kk): Counter() for m in methods for kk in KS}
    llm = Counter(); skipped = Counter(); embed = {m: [] for m in methods}
    for qid, q, req, osubs in qs:
        rs = set(req)
        for m in methods:
            for kk in KS:
                k = len(req) if kk == "exact" else kk
                cand = None
                if m.startswith("rerank:"):
                    order, cand, picked, dt, txt = rr_call(m, q)
                    sel, l = order[:k], qvec(q)[1]
                    if kk == "exact": llm[m] += dt
                elif m.startswith("gate:"):
                    if gate_skip(q, float(m[5:])):
                        sel, l = rrf([dense_rank(q), bm25_rank(q)])[:k], qvec(q)[1]
                        if kk == "exact": skipped[m] += 1
                    else:
                        order, cand, picked, dt, txt = rr_call("rerank:e4b10", q)
                        sel, l = order[:k], qvec(q)[1]
                        if kk == "exact": llm[m] += dt
                else:
                    sel, l = run_method(m, q, osubs if ":" in m else None, k)
                got = {IDS[i] for i in sel}
                c = tot[(m, kk)]
                c["hits"] += len(got & rs); c["req"] += len(req); c["sel"] += k
                c["complete"] += int(rs <= got)
                if kk == "exact":
                    embed[m].append(l)
                    if m.startswith("rerank:") and not rs <= got:
                        inc = rs <= {IDS[i] for i in cand}
                        print(qid, m, "CAND-MISS" if not inc else "JUDGE-MISS", "req=", req,
                              "cand=", [IDS[i] for i in cand], "picked=", [IDS[i] for i in picked],
                              "raw=", repr(txt[:60]))
    print("\n===== %s: complete (all required facts retrieved) =====" % label)
    print("%-20s %-10s %-10s %-10s %-11s %-9s %s" % ("method", "exact-k", "@3", "@5", "embed ms/q", "LLM ms/q", "skipped"))
    for m in methods:
        cells = ["%2d/%d %3.0f%%" % (tot[(m, kk)]["complete"], nq, 100*tot[(m, kk)]["complete"]/nq) for kk in KS]
        print("%-20s %-10s %-10s %-10s %9.1f %9.0f %s" % (
            m, cells[0], cells[1], cells[2], 1000*sum(embed[m])/nq, 1000*llm[m]/nq,
            ("%d/%d" % (skipped[m], nq)) if m.startswith("gate:") else ""))
    print("\n===== %s: fact recall =====" % label)
    print("%-20s %-10s %-10s %-10s %s" % ("method", "exact-k", "@3", "@5", "precision@exact"))
    for m in methods:
        cells = ["%2d/%d %3.0f%%" % (tot[(m, kk)]["hits"], tot[(m, kk)]["req"], 100*tot[(m, kk)]["hits"]/tot[(m, kk)]["req"]) for kk in KS]
        e = tot[(m, "exact")]
        print("%-20s %-10s %-10s %-10s %5.1f%%" % (m, cells[0], cells[1], cells[2], 100*e["hits"]/e["sel"]))

RR_CFG = {
    "rerank:e4b10": ("gemma-4-e4b-it", 10, 80),
    "rerank:e4b6":  ("gemma-4-e4b-it", 6, 40),
    "rerank:e2b10": ("gemma-4-e2b-litert", 10, 40),
}
FLAGMAP = {"--rr10": "rerank:e4b10", "--rr6": "rerank:e4b6", "--rre2b": "rerank:e2b10"}
USE_GATE = "--gate" in sys.argv
USE_HELD = "--heldout" in sys.argv
RR_ROWS = [v for f, v in FLAGMAP.items() if f in sys.argv]
if USE_GATE and "rerank:e4b10" not in RR_ROWS: RR_ROWS.insert(0, "rerank:e4b10")
GATES = ["gate:0.02", "gate:0.05", "gate:0.08", "gate:0.12"] if USE_GATE else []
KS = ["exact", 3, 5]

HELD = [
 ("H01", "Which port do I hit for the embeddings endpoint?", ["M08"]),
 ("H02", "what's the context limit for e4b on gpu", ["M14"]),
 ("H03", "Is rustc on stable or nightly here?", ["M15"]),
 ("H04", "Which Gemma variants can I call on the chat server?", ["M11", "M12"]),
 ("H05", "Where does the repo live and what's its architecture target?", ["M06", "M01"]),
 ("H06", "How big are the vectors from the embedder and what is the model called?", ["M10", "M09"]),
 ("H07", "Do I need to start another Gemma process?", ["M20"]),
 ("H08", "What's the max token setting for e2b on gpu, and which port is chat on?", ["M13", "M07"]),
 ("H09", "which android build and shell environment is on the S23", ["M04", "M05"]),
 ("H10", "What's the clang/LLVM release?", ["M03"]),
]
_hp = os.path.join(os.path.dirname(os.path.abspath(__file__)), "heldout.json")
if os.path.exists(_hp): HELD = [tuple(x) for x in json.load(open(_hp))]
HELD = [(a, b, c, [b]) for a, b, c in HELD]

def chat2(prompt, model, max_tokens):
    r = post(CHAT_URL, {"model": model, "temperature": 0, "max_tokens": max_tokens,
                        "messages": [{"role": "user", "content": prompt}]})
    return r["choices"][0]["message"]["content"]

_rr = {}
def rr_call(row, q):
    if (row, q) in _rr: return _rr[(row, q)]
    model, nc, mt = RR_CFG[row]
    cand = rrf([dense_rank(q), bm25_rank(q)])[:nc]
    lines = "\n".join("%s: %s" % (IDS[i], ALL[i][1]) for i in cand)
    prompt = ("Below are stored memories. Pick every memory needed to answer the question. "
              "Prefer exact matches on model names, ports and versions over loosely related ones. "
              "Reply with only a JSON array of memory IDs, best first.\n\nMemories:\n"
              + lines + "\n\nQuestion: " + q + "\n")
    picked = []; t0 = time.time()
    try:
        txt = chat2(prompt, model, mt)
        by_id = {IDS[i]: i for i in cand}
        for tid in re.findall(r"\b[MD]\d{2,3}\b", txt):
            if tid in by_id and by_id[tid] not in picked: picked.append(by_id[tid])
    except Exception as e:
        txt = "ERR %r" % (e,)
    dt = time.time() - t0
    order = picked + [i for i in cand if i not in picked]
    _rr[(row, q)] = (order, cand, picked, dt, txt)
    return _rr[(row, q)]

def gap_of(q):
    v = qvec(q)[0]; r = dense_rank(q)
    return cosine(v, VEC[r[0]]) - cosine(v, VEC[r[1]])
def gate_skip(q, g):
    return dense_rank(q)[0] == bm25_rank(q)[0] and gap_of(q) >= g

def eval_set(label, qs, methods):
    nq = len(qs)
    tot = {(m, kk): Counter() for m in methods for kk in KS}
    llm = Counter(); skipped = Counter(); embed = {m: [] for m in methods}
    for qid, q, req, osubs in qs:
        rs = set(req)
        for m in methods:
            for kk in KS:
                k = len(req) if kk == "exact" else kk
                cand = None
                if m.startswith("rerank:"):
                    order, cand, picked, dt, txt = rr_call(m, q)
                    sel, l = order[:k], qvec(q)[1]
                    if kk == "exact": llm[m] += dt
                elif m.startswith("gate:"):
                    if gate_skip(q, float(m[5:])):
                        sel, l = rrf([dense_rank(q), bm25_rank(q)])[:k], qvec(q)[1]
                        if kk == "exact": skipped[m] += 1
                    else:
                        order, cand, picked, dt, txt = rr_call("rerank:e4b10", q)
                        sel, l = order[:k], qvec(q)[1]
                        if kk == "exact": llm[m] += dt
                else:
                    sel, l = run_method(m, q, osubs if ":" in m else None, k)
                got = {IDS[i] for i in sel}
                c = tot[(m, kk)]
                c["hits"] += len(got & rs); c["req"] += len(req); c["sel"] += k
                c["complete"] += int(rs <= got)
                if kk == "exact":
                    embed[m].append(l)
                    if m.startswith("rerank:") and not rs <= got:
                        inc = rs <= {IDS[i] for i in cand}
                        print(qid, m, "CAND-MISS" if not inc else "JUDGE-MISS", "req=", req,
                              "cand=", [IDS[i] for i in cand], "picked=", [IDS[i] for i in picked],
                              "raw=", repr(txt[:60]))
    print("\n===== %s: complete (all required facts retrieved) =====" % label)
    print("%-20s %-10s %-10s %-10s %-11s %-9s %s" % ("method", "exact-k", "@3", "@5", "embed ms/q", "LLM ms/q", "skipped"))
    for m in methods:
        cells = ["%2d/%d %3.0f%%" % (tot[(m, kk)]["complete"], nq, 100*tot[(m, kk)]["complete"]/nq) for kk in KS]
        print("%-20s %-10s %-10s %-10s %9.1f %9.0f %s" % (
            m, cells[0], cells[1], cells[2], 1000*sum(embed[m])/nq, 1000*llm[m]/nq,
            ("%d/%d" % (skipped[m], nq)) if m.startswith("gate:") else ""))
    print("\n===== %s: fact recall =====" % label)
    print("%-20s %-10s %-10s %-10s %s" % ("method", "exact-k", "@3", "@5", "precision@exact"))
    for m in methods:
        cells = ["%2d/%d %3.0f%%" % (tot[(m, kk)]["hits"], tot[(m, kk)]["req"], 100*tot[(m, kk)]["hits"]/tot[(m, kk)]["req"]) for kk in KS]
        e = tot[(m, "exact")]
        print("%-20s %-10s %-10s %-10s %5.1f%%" % (m, cells[0], cells[1], cells[2], 100*e["hits"]/e["sel"]))

RR_CFG = {
    "rerank:e4b10": ("gemma-4-e4b-it", 10, 80),
    "rerank:e4b6":  ("gemma-4-e4b-it", 6, 40),
    "rerank:e2b10": ("gemma-4-e2b-litert", 10, 40),
}
FLAGMAP = {"--rr10": "rerank:e4b10", "--rr6": "rerank:e4b6", "--rre2b": "rerank:e2b10"}
USE_GATE = "--gate" in sys.argv
USE_HELD = "--heldout" in sys.argv
RR_ROWS = [v for f, v in FLAGMAP.items() if f in sys.argv]
if USE_GATE and "rerank:e4b10" not in RR_ROWS: RR_ROWS.insert(0, "rerank:e4b10")
GATES = ["gate:0.02", "gate:0.05", "gate:0.08", "gate:0.12"] if USE_GATE else []
KS = ["exact", 3, 5]

HELD = [
 ("H01", "Which port do I hit for the embeddings endpoint?", ["M08"]),
 ("H02", "what's the context limit for e4b on gpu", ["M14"]),
 ("H03", "Is rustc on stable or nightly here?", ["M15"]),
 ("H04", "Which Gemma variants can I call on the chat server?", ["M11", "M12"]),
 ("H05", "Where does the repo live and what's its architecture target?", ["M06", "M01"]),
 ("H06", "How big are the vectors from the embedder and what is the model called?", ["M10", "M09"]),
 ("H07", "Do I need to start another Gemma process?", ["M20"]),
 ("H08", "What's the max token setting for e2b on gpu, and which port is chat on?", ["M13", "M07"]),
 ("H09", "which android build and shell environment is on the S23", ["M04", "M05"]),
 ("H10", "What's the clang/LLVM release?", ["M03"]),
]
_hp = os.path.join(os.path.dirname(os.path.abspath(__file__)), "heldout.json")
if os.path.exists(_hp): HELD = [tuple(x) for x in json.load(open(_hp))]
HELD = [(a, b, c, [b]) for a, b, c in HELD]

def chat2(prompt, model, max_tokens):
    r = post(CHAT_URL, {"model": model, "temperature": 0, "max_tokens": max_tokens,
                        "messages": [{"role": "user", "content": prompt}]})
    return r["choices"][0]["message"]["content"]

_rr = {}
def rr_call(row, q):
    if (row, q) in _rr: return _rr[(row, q)]
    model, nc, mt = RR_CFG[row]
    cand = rrf([dense_rank(q), bm25_rank(q)])[:nc]
    lines = "\n".join("%s: %s" % (IDS[i], ALL[i][1]) for i in cand)
    prompt = ("Below are stored memories. Pick every memory needed to answer the question. "
              "Prefer exact matches on model names, ports and versions over loosely related ones. "
              "Reply with only a JSON array of memory IDs, best first.\n\nMemories:\n"
              + lines + "\n\nQuestion: " + q + "\n")
    picked = []; t0 = time.time()
    try:
        txt = chat2(prompt, model, mt)
        by_id = {IDS[i]: i for i in cand}
        for tid in re.findall(r"\b[MD]\d{2,3}\b", txt):
            if tid in by_id and by_id[tid] not in picked: picked.append(by_id[tid])
    except Exception as e:
        txt = "ERR %r" % (e,)
    dt = time.time() - t0
    order = picked + [i for i in cand if i not in picked]
    _rr[(row, q)] = (order, cand, picked, dt, txt)
    return _rr[(row, q)]

def gap_of(q):
    v = qvec(q)[0]; r = dense_rank(q)
    return cosine(v, VEC[r[0]]) - cosine(v, VEC[r[1]])
def gate_skip(q, g):
    return dense_rank(q)[0] == bm25_rank(q)[0] and gap_of(q) >= g

def eval_set(label, qs, methods):
    nq = len(qs)
    tot = {(m, kk): Counter() for m in methods for kk in KS}
    llm = Counter(); skipped = Counter(); embed = {m: [] for m in methods}
    for qid, q, req, osubs in qs:
        rs = set(req)
        for m in methods:
            for kk in KS:
                k = len(req) if kk == "exact" else kk
                cand = None
                if m.startswith("rerank:"):
                    order, cand, picked, dt, txt = rr_call(m, q)
                    sel, l = order[:k], qvec(q)[1]
                    if kk == "exact": llm[m] += dt
                elif m.startswith("gate:"):
                    if gate_skip(q, float(m[5:])):
                        sel, l = rrf([dense_rank(q), bm25_rank(q)])[:k], qvec(q)[1]
                        if kk == "exact": skipped[m] += 1
                    else:
                        order, cand, picked, dt, txt = rr_call("rerank:e4b10", q)
                        sel, l = order[:k], qvec(q)[1]
                        if kk == "exact": llm[m] += dt
                else:
                    sel, l = run_method(m, q, osubs if ":" in m else None, k)
                got = {IDS[i] for i in sel}
                c = tot[(m, kk)]
                c["hits"] += len(got & rs); c["req"] += len(req); c["sel"] += k
                c["complete"] += int(rs <= got)
                if kk == "exact":
                    embed[m].append(l)
                    if m.startswith("rerank:") and not rs <= got:
                        inc = rs <= {IDS[i] for i in cand}
                        print(qid, m, "CAND-MISS" if not inc else "JUDGE-MISS", "req=", req,
                              "cand=", [IDS[i] for i in cand], "picked=", [IDS[i] for i in picked],
                              "raw=", repr(txt[:60]))
    print("\n===== %s: complete (all required facts retrieved) =====" % label)
    print("%-20s %-10s %-10s %-10s %-11s %-9s %s" % ("method", "exact-k", "@3", "@5", "embed ms/q", "LLM ms/q", "skipped"))
    for m in methods:
        cells = ["%2d/%d %3.0f%%" % (tot[(m, kk)]["complete"], nq, 100*tot[(m, kk)]["complete"]/nq) for kk in KS]
        print("%-20s %-10s %-10s %-10s %9.1f %9.0f %s" % (
            m, cells[0], cells[1], cells[2], 1000*sum(embed[m])/nq, 1000*llm[m]/nq,
            ("%d/%d" % (skipped[m], nq)) if m.startswith("gate:") else ""))
    print("\n===== %s: fact recall =====" % label)
    print("%-20s %-10s %-10s %-10s %s" % ("method", "exact-k", "@3", "@5", "precision@exact"))
    for m in methods:
        cells = ["%2d/%d %3.0f%%" % (tot[(m, kk)]["hits"], tot[(m, kk)]["req"], 100*tot[(m, kk)]["hits"]/tot[(m, kk)]["req"]) for kk in KS]
        e = tot[(m, "exact")]
        print("%-20s %-10s %-10s %-10s %5.1f%%" % (m, cells[0], cells[1], cells[2], 100*e["hits"]/e["sel"]))

def main():
    global VEC
    print("===== HYBRID RETRIEVAL v5 =====")
    print("Corpus:", N, "memories; rerank rows:", RR_ROWS, "gates:", GATES, "held-out:", USE_HELD)
    VEC = embed_many([x[1] for x in ALL])
    base = ["fixed", "bm25", "rrf"]
    sets = [("DEV (30)", QUESTIONS, base + ["adaptive:oracle", "adaptive_rrf:oracle"] + RR_ROWS + GATES)]
    if USE_HELD: sets.append(("HELD-OUT (%d)" % len(HELD), HELD, base + RR_ROWS + GATES))
    allq = [x[1] for _, qs, _ in sets for x in qs]
    for row in RR_ROWS:
        try: chat2("Reply OK", RR_CFG[row][0], 5)      # warm-up, untimed
        except Exception as e: print("warm-up failed for", row, repr(e))
        print("prefetch", row, end=" ", flush=True)
        for q in allq:
            rr_call(row, q); print(".", end="", flush=True)
        errs = sum(1 for (r, _), v in _rr.items() if r == row and v[4].startswith("ERR"))
        print(" done, errors:", errs)
    if GATES:
        g = sorted(gap_of(q) for q in allq)
        print("dense top1-top2 cosine gap: min %.3f median %.3f max %.3f" % (g[0], g[len(g)//2], g[-1]))
    for label, qs, methods in sets: eval_set(label, qs, methods)
    print("\nLLM ms/q = rerank generation time per question; gate rows count only non-skipped queries.")

try:
    main()
except Exception as e:
    sys.exit("failed (is the embed server on :9380 up?): %r" % e)
