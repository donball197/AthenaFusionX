import math
import os
from typing import List

import httpx
import torch
import torch.nn as nn
from fastapi import FastAPI, HTTPException
from pydantic import BaseModel
from transformers import AutoModelForCausalLM, AutoTokenizer

EMBEDDING_URL = os.getenv("NEXUS_EMBEDDING_URL", "http://127.0.0.1:9380/v1/embeddings")
EMBEDDING_MODEL = os.getenv("NEXUS_EMBEDDING_MODEL", "granite-311m-edge")
GEMMA_MODEL_ID = os.getenv("GEMMA_LATENT_MODEL", "google/gemma-4-E4B-it")
PROJECTOR_PATH = os.getenv("LATENT_PROJECTOR_PATH", "weights/granite_to_gemma4_e4b.pt")

DEVICE = "cuda" if torch.cuda.is_available() else "cpu"
DTYPE = torch.bfloat16 if DEVICE == "cuda" else torch.float32


class GraniteToGemmaProjector(nn.Module):
    def __init__(self, d_granite: int = 768, d_gemma: int = 2560, mlp_ratio: int = 2):
        super().__init__()
        hidden = d_gemma * mlp_ratio
        self.norm_in = nn.RMSNorm(d_granite)
        self.fc1 = nn.Linear(d_granite, hidden, bias=False)
        self.act = nn.GELU()
        self.fc2 = nn.Linear(hidden, d_gemma, bias=False)
        self.norm_out = nn.RMSNorm(d_gemma)
        self.embed_scale = nn.Parameter(torch.tensor(math.sqrt(d_gemma)))

    def forward(self, h_granite: torch.Tensor) -> torch.Tensor:
        x = self.norm_in(h_granite)
        x = self.fc2(self.act(self.fc1(x)))
        return self.norm_out(x) * self.embed_scale


app = FastAPI(title="AthenaFusionX Latent Bridge (:9381)")

tokenizer = AutoTokenizer.from_pretrained(GEMMA_MODEL_ID)
model = AutoModelForCausalLM.from_pretrained(
    GEMMA_MODEL_ID,
    torch_dtype=DTYPE,
    low_cpu_mem_usage=True,
).to(DEVICE)
model.eval()
for p in model.parameters():
    p.requires_grad_(False)

d_gemma = model.config.hidden_size
projector = GraniteToGemmaProjector(d_granite=768, d_gemma=d_gemma).to(device=DEVICE, dtype=DTYPE)
if os.path.exists(PROJECTOR_PATH):
    projector.load_state_dict(torch.load(PROJECTOR_PATH, map_location=DEVICE))
projector.eval()


class LatentInferRequest(BaseModel):
    latent_contexts: List[str]
    control_prompt: str
    max_new_tokens: int = 256
    temperature: float = 0.0


async def fetch_granite_vectors(texts: List[str]) -> torch.Tensor:
    async with httpx.AsyncClient(timeout=30.0) as client:
        resp = await client.post(
            EMBEDDING_URL,
            json={"model": EMBEDDING_MODEL, "input": texts},
        )
        if resp.status_code != 200:
            raise HTTPException(status_code=502, detail=f"Granite error {resp.status_code}: {resp.text}")
        data = resp.json()["data"]
        data.sort(key=lambda item: item["index"])
        vecs = [item["embedding"] for item in data]
        return torch.tensor(vecs, dtype=DTYPE, device=DEVICE).unsqueeze(0)


@app.get("/health")
def health():
    return {
        "status": "ok",
        "device": DEVICE,
        "dtype": str(DTYPE),
        "gemma_hidden_size": d_gemma,
        "projector_loaded": os.path.exists(PROJECTOR_PATH),
    }


@app.post("/v1/latent/infer")
async def latent_infer(req: LatentInferRequest):
    if not req.latent_contexts:
        raise HTTPException(status_code=400, detail="latent_contexts must contain at least one chunk")

    h_granite = await fetch_granite_vectors(req.latent_contexts)

    with torch.no_grad():
        latent_prefix_embeds = projector(h_granite)
        prompt_ids = tokenizer(req.control_prompt, return_tensors="pt").input_ids.to(DEVICE)
        text_embeds = model.get_input_embeddings()(prompt_ids) * math.sqrt(d_gemma)
        combined_embeds = torch.cat([latent_prefix_embeds, text_embeds], dim=1)
        attention_mask = torch.ones(combined_embeds.shape[:2], dtype=torch.long, device=DEVICE)

        out_ids = model.generate(
            inputs_embeds=combined_embeds,
            attention_mask=attention_mask,
            max_new_tokens=req.max_new_tokens,
            do_sample=req.temperature > 0.0,
            temperature=req.temperature if req.temperature > 0.0 else None,
        )

    decoded = tokenizer.decode(out_ids[0], skip_special_tokens=True)
    return {
        "latent_tokens_injected": latent_prefix_embeds.shape[1],
        "text_tokens_used": prompt_ids.shape[1],
        "output": decoded,
    }
