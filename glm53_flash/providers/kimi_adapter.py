"""Kimi K3.1 Pro (NVIDIA NIM) provider adapter for AthenaFusionX.

Handles the reasoning_content fallback: when content is empty,
the answer may be in reasoning_content instead.
"""

import re
import json
import time
import requests
from dataclasses import dataclass


@dataclass
class NormalizedOutput:
    content: str
    reasoning: str
    source: str
    valid: bool
    actions: list
    error: str | None


class KimiAdapter:
    def __init__(self, config: dict):
        self.api_key = config.get("api_key", "")
        self.api_base = config.get("api_base", "https://integrate.api.nvidia.com/v1")
        self.model = config.get("model", "moonshotai/kimi-k3.1-pro")
        self.max_tokens = config.get("max_tokens", 1024)
        self.effort = config.get("effort", "low")
        self.max_retries = config.get("max_retries", 5)

    def call(self, prompt: str) -> NormalizedOutput:
        raw = self._call_raw(prompt)
        return self._normalize(raw)

    def _call_raw(self, prompt: str) -> dict:
        url = f"{self.api_base}/chat/completions"
        headers = {
            "Authorization": f"Bearer {self.api_key}",
            "Content-Type": "application/json",
        }
        payload = {
            "model": self.model,
            "messages": [{"role": "user", "content": prompt}],
            "max_tokens": self.max_tokens,
            "stream": False,
            "reasoning_effort": self.effort,
            "seed": 42,
        }

        for attempt in range(self.max_retries):
            try:
                r = requests.post(url, headers=headers, json=payload, timeout=300)
            except Exception:
                time.sleep(10 * (attempt + 1))
                continue

            if r.status_code == 503:
                time.sleep(15 * (attempt + 1))
                continue
            if r.status_code == 429:
                time.sleep(30 * (attempt + 1))
                continue
            if r.status_code != 200:
                return {"error": f"HTTP {r.status_code}", "content": "", "reasoning": ""}

            data = r.json()
            msg = data["choices"][0]["message"]
            return {
                "error": None,
                "content": msg.get("content") or "",
                "reasoning": msg.get("reasoning_content") or "",
            }

        return {"error": "max_retries", "content": "", "reasoning": ""}

    def _normalize(self, raw: dict) -> NormalizedOutput:
        if raw.get("error"):
            return NormalizedOutput("", "", "error", False, [], raw["error"])

        content = raw["content"].strip()
        reasoning = raw["reasoning"].strip()
        source = "content"

        if not content and reasoning:
            content = reasoning
            source = "reasoning_fallback"

        if content.startswith("```"):
            content = re.sub(r'^```(?:json)?\s*\n?', '', content)
            content = re.sub(r'\n?```\s*$', '', content)

        json_match = re.search(r'$$[\s\S]*$$', content)
        if json_match:
            try:
                actions = json.loads(json_match.group(0))
                if isinstance(actions, dict):
                    actions = [actions]
                return NormalizedOutput(content, raw["reasoning"], source, True, actions, None)
            except json.JSONDecodeError as e:
                return NormalizedOutput(content, raw["reasoning"], source, False, [], str(e))

        return NormalizedOutput(content, raw["reasoning"], source, False, [], "no JSON found")
