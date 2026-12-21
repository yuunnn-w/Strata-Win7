#!/usr/bin/env python3
"""Run the real-machine regression pass against a running server.

This is the check a release round ends with: load the model on the test card and re-test the
things that have broken in the past - the version facts the page reads, loading, text output,
prefix reuse, the conversation-cache counters in /metrics, a picture, decode speed, and the
tuning round-trip (preview / apply / rollback, including that rollback puts the config file back
byte for byte).

    python tools/smoke_test.py --base http://127.0.0.1:8097
    python tools/smoke_test.py --skip agent,image          # text only

Exits 0 when every check that ran passed. Nothing here is a unit test: it talks to the same
endpoints the web page does.
"""
from __future__ import annotations

import argparse
import json
import re
import struct
import sys
import time
import urllib.error
import urllib.request
import zlib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
MODEL = ""                                   # the model name the server reports, read from /props
LONG_REPEAT = "The quarterly operations review covers warehouse safety, supplier lead times, " \
    "shift rotation, and the maintenance backlog for the cold-storage line. "
IMG_QUESTION = "Name the colours you can see in this image, in one short line."


class Check:
    def __init__(self) -> None:
        self.rows: list[tuple[bool, str, str]] = []

    def add(self, ok: bool, name: str, detail: str = "") -> bool:
        self.rows.append((ok, name, detail))
        print(f"{'ok  ' if ok else 'FAIL'} {name}" + (f"  {detail}" if detail else ""))
        return ok

    def failed(self) -> list[str]:
        return [name for ok, name, _ in self.rows if not ok]


def call(base: str, method: str, path: str, body: dict | None = None, timeout: int = 600):
    data = None if body is None else json.dumps(body).encode("utf-8")
    req = urllib.request.Request(base + path, data=data, method=method)
    if data:
        req.add_header("Content-Type", "application/json")
    try:
        with urllib.request.urlopen(req, timeout=timeout) as r:
            raw = r.read().decode("utf-8", "replace")
            try:
                return r.status, json.loads(raw)
            except json.JSONDecodeError:
                return r.status, raw
    except urllib.error.HTTPError as e:
        raw = e.read().decode("utf-8", "replace")
        try:
            return e.code, json.loads(raw)
        except json.JSONDecodeError:
            return e.code, raw


def png_red_blue(w: int = 64, h: int = 64) -> bytes:
    """A two-colour test picture: left half red, right half blue."""
    raw = bytearray()
    for _ in range(h):
        raw.append(0)                                   # filter: none
        for x in range(w):
            raw += b"\xd0\x14\x14" if x < w // 2 else b"\x14\x2a\xd0"
    def chunk(tag: bytes, payload: bytes) -> bytes:
        return struct.pack(">I", len(payload)) + tag + payload + struct.pack(">I", zlib.crc32(tag + payload))
    body = chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0)) + chunk(b"IDAT", zlib.compress(bytes(raw), 6))
    return b"\x89PNG\r\n\x1a\n" + body + chunk(b"IEND", b"")


def long_prompt(tokens: int) -> str:
    """Text of roughly N tokens for this model's tokenizer (measured on the reference text below:
    about six characters a token).  The point is not the exact size - the conversation cache only
    parks a conversation of [engine] conversation_cache_min_tokens, so a short estimate makes the
    reuse checks quietly test nothing."""
    units = max(1, (tokens * 6) // len(LONG_REPEAT) + 1)
    return (LONG_REPEAT * units).strip()


def chat(base: str, content, max_tokens: int = 48):
    return chat_messages(base, [{"role": "user", "content": content}], max_tokens)


def chat_messages(base: str, messages: list, max_tokens: int = 48):
    return call(base, "POST", "/v1/chat/completions", {
        "model": MODEL, "messages": messages,
        "max_tokens": max_tokens, "temperature": 0, "seed": 7, "reasoning_effort": "off",
    })


def content_of(response: dict) -> str:
    return (response.get("choices", [{}])[0].get("message", {}) or {}).get("content", "")


def wait_ready(base: str, ck: Check, name: str, budget: int) -> dict | None:
    deadline = time.time() + budget
    while time.time() < deadline:
        code, health = call(base, "GET", "/health", timeout=20)
        if code == 200 and health.get("engine", {}).get("ready"):
            ck.add(True, name, f"engine {health['engine'].get('version')} gen={health['engine'].get('gen')}")
            return health
        time.sleep(2)
    ck.add(False, name, f"not ready within {budget} s")
    return None


def main() -> int:
    global MODEL
    ap = argparse.ArgumentParser()
    ap.add_argument("--base", default="http://127.0.0.1:8080")
    ap.add_argument("--skip", default="", help="comma separated: load,reuse,cache,image,benchmark,agent")
    ap.add_argument("--unload", action="store_true", help="unload the model at the end")
    args = ap.parse_args()
    skip = {s.strip() for s in args.skip.split(",") if s.strip()}
    base = args.base.rstrip("/")
    ck = Check()

    code, props = call(base, "GET", "/props")
    if code != 200:
        print(f"the server did not answer /props ({code})")
        return 1
    MODEL = props["model_name"]
    want_server = (ROOT / "VERSION").read_text(encoding="utf-8").strip()
    lock = re.search(r'product_version\s*=\s*"([^"]+)"', (ROOT / "UPSTREAM.lock").read_text(encoding="utf-8"))
    want_strata = lock.group(1) if lock else ""
    ck.add(props.get("server_version") == want_server, "props.server_version",
           f"{props.get('server_version')} (want {want_server})")
    ck.add(props.get("strata_version") == want_strata, "props.strata_version",
           f"{props.get('strata_version')} (want {want_strata})")
    print(f"     model={MODEL} context={props.get('context')} cuda={props.get('cuda')} "
          f"arch={props.get('arch')} engine_args={props.get('engine_args')}")

    code, health = call(base, "GET", "/health")
    ck.add(code == 200 and health.get("images") is True, "health", f"state={health.get('engine', {}).get('state')}")

    if "load" not in skip:
        call(base, "POST", "/load")
        if not wait_ready(base, ck, "load", 420):
            return 1

    text = "Reply with exactly one word: what is 17 + 25?"
    code, r1 = chat(base, text)
    out = content_of(r1) if code == 200 else ""
    ck.add(code == 200 and "42" in str(out), "chat.text", f"content={out!r}")

    if "reuse" not in skip:
        # A continuation, the way a chat works: the same conversation with the answer kept, then one
        # more question.  The engine re-reads the shared prefix from its own KV, and the server
        # reports that as usage.prompt_tokens_details.cached_tokens.
        first = long_prompt(3000) + "\nQuestion: summarise the review topics in five words."
        code, a = chat(base, first, 24)
        reply = content_of(a)
        code2, b = chat_messages(base, [{"role": "user", "content": first},
                                        {"role": "assistant", "content": reply},
                                        {"role": "user", "content": "Name two of them."}], 24)
        ua = a.get("usage", {})
        ub = b.get("usage", {})
        cached = ub.get("prompt_tokens_details", {}).get("cached_tokens", 0)
        pt = ub.get("prompt_tokens", 0)
        ck.add(code == 200 and code2 == 200 and pt > 1500 and cached >= pt * 0.9,
               "reuse.prefix", f"prompt={pt} cached={cached} (first call prompt={ua.get('prompt_tokens')})")

    if "cache" not in skip:
        code, c = chat(base, long_prompt(3000) + "\nQuestion: one word only: is this about shipping?", 16)
        code2, a = chat(base, long_prompt(2600) + "\nQuestion: one word only: what is the topic?", 16)
        code3, b = chat(base, long_prompt(3000) + "\nQuestion: one word only: is this about shipping?", 16)
        time.sleep(1)
        mcode, metrics = call(base, "GET", "/metrics")
        cc = metrics.get("conversation_cache", {}) if isinstance(metrics, dict) else {}
        ck.add(cc.get("parks", 0) >= 1 and cc.get("restores", 0) >= 1 and cc.get("parked", 0) >= 1,
               "metrics.conversation_cache",
               f"parked={cc.get('parked')} bytes={cc.get('bytes')} parks={cc.get('parks')} "
               f"restores={cc.get('restores')} last={cc.get('last_event')} refused={json.dumps(cc.get('refused'))}")
        pcode, prom = call(base, "GET", "/metrics/prometheus")
        ck.add(pcode == 200 and "strata:conversation_cache_parks_total" in str(prom), "metrics.prometheus")

    if "image" not in skip:
        import base64
        url = "data:image/png;base64," + base64.b64encode(png_red_blue()).decode("ascii")
        code, r = chat(base, [{"type": "text", "text": IMG_QUESTION},
                              {"type": "image_url", "image_url": {"url": url}}], 32)
        got = content_of(r) if code == 200 else ""
        low = str(got).lower()
        ck.add(code == 200 and "red" in low and ("blue" in low or "navy" in low), "chat.image", f"content={got!r}")

    if "benchmark" not in skip:
        code, rep = call(base, "POST", "/api/agent/benchmark", {"runs": 2, "max_output_tokens": 128})
        mean = rep.get("mean_decode_tok_s") if isinstance(rep, dict) else None
        ran = len(rep.get("runs") or []) if isinstance(rep, dict) else 0
        ck.add(bool(rep.get("ok")) and isinstance(mean, (int, float)) and mean > 1,
               "agent.benchmark", f"mean_decode_tok_s={mean} runs={ran}")

    if "agent" not in skip:
        code, cfg = call(base, "GET", "/api/agent/config")
        original, cfg_hash = cfg.get("text"), cfg.get("hash")
        code, health = call(base, "GET", "/health")
        spec_before = (health.get("engine") or {}).get("mtp_max")
        code, prev = call(base, "POST", "/api/agent/preview", {"changes": [{"path": "engine.spec", "value": 4}]})
        ck.add(bool(prev.get("ok")) and bool(prev.get("diff")), "agent.preview",
               f"{len(prev.get('diff') or [])} changed line(s)")
        code, ap_ = call(base, "POST", "/api/agent/apply",
                        {"changes": [{"path": "engine.spec", "value": 4}], "expected_hash": cfg_hash})
        ck.add(bool(ap_.get("applied")), "agent.apply", f"applied={ap_.get('applied')} error={ap_.get('error')}")
        if ap_.get("applied"):
            code, health = call(base, "GET", "/health")
            ck.add((health.get("engine") or {}).get("mtp_max") == 4, "agent.apply.health",
                   f"mtp_max={(health.get('engine') or {}).get('mtp_max')} (asked 4)")
        code, rb = call(base, "POST", "/api/agent/rollback", {})
        ck.add(bool(rb.get("ok")) and not rb.get("fatal"), "agent.rollback", f"rolled_back={rb.get('rolled_back')}")
        if wait_ready(base, ck, "agent.rollback.ready", 420):
            code, health = call(base, "GET", "/health")
            after = (health.get("engine") or {}).get("mtp_max")
            ck.add(after == spec_before, "agent.rollback.value", f"mtp_max={after} (was {spec_before})")
        code, cfg2 = call(base, "GET", "/api/agent/config")
        ck.add(cfg2.get("text") == original, "agent.config.restored",
               "the config file is byte-identical to what it was before apply")

    if args.unload:
        call(base, "POST", "/unload")

    print()
    if ck.failed():
        print(f"{len(ck.failed())} of {len(ck.rows)} checks failed: {', '.join(ck.failed())}")
        return 1
    print(f"all {len(ck.rows)} checks passed.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
