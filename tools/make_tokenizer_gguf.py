#!/usr/bin/env python3
"""Build a tokenizer-only GGUF from a Hugging Face `tokenizer.json`.

The result carries exactly the metadata a real model GGUF carries for its tokenizer
(`tokenizer.ggml.{model,pre,tokens,token_type,merges,eos_token_id}`, plus the chat template),
so the Rust reader is exercised through the same code path a downloaded weight file takes.

Usage:
    python tools/make_tokenizer_gguf.py \
        --tokenizer .research/fixtures/qwen4-tokenizer/tokenizer.json \
        --template .research/fixtures/qwen4-tokenizer/chat_template.jinja \
        --out .research/fixtures/qwen4-tokenizer/qwen4-tokenizer.gguf

This writes a fixture only; it is not part of a release and never downloads anything.
"""
from __future__ import annotations

import argparse
import json
import struct
from pathlib import Path

GGUF_MAGIC = 0x46554747
GGUF_VERSION = 3

# GGUF metadata value types
T_UINT32, T_INT32, T_STRING, T_ARRAY, T_BOOL = 4, 5, 8, 9, 7

# Tokens whose GGUF type llama.cpp's converters set to USER_DEFINED (4): they match with or without
# parse_special.  Everything else that is added and special is CONTROL (3).
USER_DEFINED = {
    "<tool_call>", "</tool_call>", "<tool_response>", "</tool_response>",
    " thinking", "</think>",
}


def s(text: str) -> bytes:
    raw = text.encode("utf-8")
    return struct.pack("<Q", len(raw)) + raw


def kv_string(key: str, value: str) -> bytes:
    return s(key) + struct.pack("<I", T_STRING) + s(value)


def kv_bool(key: str, value: bool) -> bytes:
    return s(key) + struct.pack("<I", T_BOOL) + (b"\x01" if value else b"\x00")


def kv_i32_array(key: str, values: list[int]) -> bytes:
    return (
        s(key)
        + struct.pack("<I", T_ARRAY)
        + struct.pack("<I", T_INT32)
        + struct.pack("<Q", len(values))
        + b"".join(struct.pack("<i", v) for v in values)
    )


def kv_string_array(key: str, values: list[str]) -> bytes:
    return (
        s(key)
        + struct.pack("<I", T_ARRAY)
        + struct.pack("<I", T_STRING)
        + struct.pack("<Q", len(values))
        + b"".join(s(v) for v in values)
    )


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--tokenizer", required=True)
    ap.add_argument("--template", default=None)
    ap.add_argument("--out", required=True)
    ap.add_argument("--pre", default="qwen4")
    args = ap.parse_args()

    data = json.loads(Path(args.tokenizer).read_text(encoding="utf-8"))
    model = data["model"]
    if model.get("type") != "BPE":
        raise SystemExit(f"expected a BPE tokenizer.json, got {model.get('type')!r}")

    vocab: dict[str, int] = dict(model["vocab"])
    added = data.get("added_tokens", [])
    for a in added:
        vocab[a["content"]] = a["id"]
    size = max(vocab.values()) + 1
    tokens: list[str | None] = [None] * size
    for text, i in vocab.items():
        tokens[i] = text
    holes = [i for i, t in enumerate(tokens) if t is None]
    if holes:
        raise SystemExit(f"{len(holes)} ids have no token (first {holes[0]})")

    added_by_id = {a["id"]: a for a in added}
    types: list[int] = []
    for i in range(size):
        a = added_by_id.get(i)
        if a is None:
            types.append(1)  # NORMAL
        elif a.get("special"):
            types.append(4 if a["content"] in USER_DEFINED else 3)
        else:
            types.append(4)  # USER_DEFINED

    merges = [m if isinstance(m, str) else " ".join(m) for m in model["merges"]]

    eos = None
    for a in added:
        if a["content"] == "<|im_end|>":
            eos = a["id"]

    body = b""
    body += kv_string("general.architecture", "qwen4exp")
    body += kv_string("general.name", "Qwen4-35B-A3B tokenizer fixture")
    body += kv_string("tokenizer.ggml.model", "gpt2")
    body += kv_string("tokenizer.ggml.pre", args.pre)
    body += kv_string_array("tokenizer.ggml.tokens", [t or "" for t in tokens])
    body += kv_i32_array("tokenizer.ggml.token_type", types)
    body += kv_string_array("tokenizer.ggml.merges", merges)
    if eos is not None:
        body += s("tokenizer.ggml.eos_token_id") + struct.pack("<I", T_UINT32) + struct.pack("<I", eos)
    body += kv_bool("tokenizer.ggml.add_bos_token", False)
    if args.template:
        body += kv_string("tokenizer.chat_template", Path(args.template).read_text(encoding="utf-8"))

    # One KV for the count above; recompute by counting keys is fragile, so build the block first and
    # write the count by parsing our own headers (every KV starts with a u64 length + key + u32 type).
    kv_count = 0
    pos = 0
    while pos < len(body):
        (klen,) = struct.unpack_from("<Q", body, pos)
        pos += 8 + klen
        (ty,) = struct.unpack_from("<I", body, pos)
        pos += 4
        if ty in (T_UINT32, T_INT32):
            pos += 4
        elif ty == T_BOOL:
            pos += 1
        elif ty == T_STRING:
            (n,) = struct.unpack_from("<Q", body, pos)
            pos += 8 + n
        elif ty == T_ARRAY:
            (elem,) = struct.unpack_from("<I", body, pos)
            (n,) = struct.unpack_from("<Q", body, pos + 4)
            pos += 12
            if elem == T_STRING:
                for _ in range(n):
                    (ln,) = struct.unpack_from("<Q", body, pos)
                    pos += 8 + ln
            elif elem == T_INT32:
                pos += 4 * n
            else:
                raise SystemExit(f"unexpected array element type {elem}")
        else:
            raise SystemExit(f"unexpected value type {ty}")
        kv_count += 1

    out = Path(args.out)
    out.parent.mkdir(parents=True, exist_ok=True)
    with out.open("wb") as f:
        f.write(struct.pack("<I", GGUF_MAGIC))
        f.write(struct.pack("<I", GGUF_VERSION))
        f.write(struct.pack("<Q", 0))  # tensor count
        f.write(struct.pack("<Q", kv_count))
        f.write(body)
    print(f"{out}: {out.stat().st_size} bytes, {len(tokens)} tokens, {len(merges)} merges, {kv_count} keys")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
