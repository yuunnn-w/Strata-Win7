# OpenAI API 与引擎协议

版本：2.0（0.1.0 契约）  
日期：2026-12-08  
上游：Strata `v0.2.29` / engine `0.1.77`

本文是 `strata-server.exe` 的**权威契约**。`docs/SERVER_PARITY.md` 说明为什么这样设计；`docs/WEBUI.md` 说明网页如何消费这些字段。

---

## 1. 端点

默认监听 `127.0.0.1:8080`。对外监听必须配置 API key（可用 `--allow-no-key` 显式关闭）。

| 端点 | 方法 | 0.1.0 | 说明 |
|---|---|---|---|
| `/v1/chat/completions` | POST | ✅ | OpenAI Chat Completions，流式/非流式 |
| `/v1/completions`、`/completion` | POST | ✅ | OpenAI legacy text completion；字符串 prompt |
| `/v1/models`、`/v1/models/{id}`、`/models` | GET | ✅ | 模型与上下文/输出上限 |
| `/health`、`/api/health` | GET | ✅ | 轻量健康状态 |
| `/props` | GET | ✅ | 默认采样、chat template、caps、模态 |
| `/slots` | GET | ✅ | 槽位/上下文占用（llama.cpp 命名） |
| `/status`、`/v1/status` | GET | ✅ | 当前/最近请求、硬件、能力 |
| `/metrics` | GET | ✅ | 监控 JSON；`?requests=all`；Accept text/plain 时 Prometheus |
| `/metrics/prometheus` | GET | ✅ | llama.cpp 风格指标 |
| `/v1/telemetry` | GET | P1 | 版本化遥测快照 |
| `/api/requests` | GET | ✅ | 请求日志列表/详情（`?id=`） |
| `/load`、`/unload`、`/v1/load`、`/v1/unload` | POST | ✅ | 加载/卸载模型 |
| `/v1/vram` | POST | P1 | 调整 VRAM reserve / 专家缓存 |
| `/settings` | GET/POST | ✅ | 网页共享采样默认值（内存 + `state/settings.json`） |
| `/config` | GET/POST | 0.2.0 | 模型运行配置编辑（0.1.0 返回 404） |
| `/slots/{id}?action=save\|restore` | POST | 0.2.0 | 会话文件保存/恢复 |
| `/v1/messages`、`/v1/messages/count_tokens` | POST | 0.2.0 可选 | Anthropic Messages |
| `/v1/responses` | POST | 0.2.0 可选 | OpenAI Responses API |
| `/mcp` | GET | 不做 | MCP 服务器/工具 |
| `/v1/images/generations` | POST | 不做 | 图像生成 |
| `/`、`/monitor`、`/web/*`、`/fonts/*`、`/locales/*` | GET | ✅ | 静态网页 |

---

## 2. `/v1/chat/completions`

### 2.1 请求

```json
{
  "model": "qwen4-35b-a3b",
  "messages": [
    {"role": "system", "content": "You are a helpful assistant."},
    {"role": "user", "content": "用一句话解释 MoE。"}
  ],
  "stream": true,
  "stream_options": {"include_usage": true},
  "temperature": 0.7,
  "top_p": 0.95,
  "top_k": 20,
  "min_p": 0.0,
  "presence_penalty": 0.0,
  "frequency_penalty": 0.0,
  "repetition_penalty": 1.0,
  "penalty_last_n": 64,
  "seed": 123,
  "max_tokens": 512,
  "stop": ["<|im_end|>"],
  "reasoning_effort": "high",
  "tools": [],
  "tool_choice": "auto"
}
```

### 2.2 字段映射

| OpenAI 字段 | 处理 |
|---|---|
| `model` | 宽松匹配；只用于响应/日志；`/v1/models` 是事实来源 |
| `messages` | 渲染 chat template；`system/developer`（developer→system）、`user`、`assistant`、`tool` |
| `messages[].content` | 字符串或分段数组：`{"type":"text","text":...}`、`{"type":"image_url","image_url":{"url":...}}`、`{"type":"image","source":...}` |
| `messages[].tool_calls` | assistant 历史调用；写入模板 |
| `messages[].tool_call_id` | tool 结果对应调用；按 id 排序 |
| `messages[].reasoning_content` | 历史思考；Qwen4 `preserve_thinking` |
| `temperature` | 引擎 `temperature=`；`0` = greedy（不传惩罚） |
| `top_p` | 引擎 `top_p=`；`1.0` 不传 |
| `top_k` | 引擎 `top_k=`（1–64；0/更大 → 64） |
| `min_p` | 引擎 `min_p=`（0–1） |
| `presence_penalty` | `penalty_present=` |
| `frequency_penalty` | `penalty_freq=` |
| `repetition_penalty` / `repeat_penalty` | `penalty_repeat=` |
| `penalty_last_n` / `repeat_last_n` | `penalty_last_n=`；有惩罚且未给 → 64 |
| `seed` | `seed=`；`>0` 才传 |
| `max_tokens` / `max_completion_tokens` / `max_output_tokens` | `GEN` 的第一个参数；`-1/0/缺省` = 剩余上下文；超过余量时按 `fit_max_tokens` 截短或 400 |
| `stop` / `stop_sequences` | Rust 侧增量匹配；命中后截断并 `STOP` |
| `stream` | SSE 或完整 JSON |
| `stream_options.include_usage` | 单独发一个 `choices:[]` 的 usage chunk |
| `logprobs` / `top_logprobs` | P1：引擎 `logprobs=N`；解析 `LP` 行 |
| `logit_bias` | P1：引擎 `logit_bias=id:bias,...` |
| `allowed_token_ids` | P1：`allowed=id,...` |
| `reasoning_effort` / `reasoning.effort` | Qwen4：`off/low/high/xhigh`；`none/minimal/disabled`→off；`medium`→high；`max`→xhigh |
| `chat_template_kwargs.enable_thinking` | `false` = off；与 `reasoning_effort` 冲突时 400 |
| `chat_template_kwargs.preserve_thinking` | 历史思考保留（0.2.0） |
| `response_format` | P1：`json_object` / `json_schema` |
| `return_progress` | P1：流中带 `prompt_progress` |
| `strata_prefix` | 0.2.0：固定共享前缀 |
| `strata_min_completion_tokens` | P1：上下文不足时的最小回答 |
| `strata_checkpoint` | P1：`false` 不写会话检查点 |
| `user` / `metadata` | 只记录，不影响推理 |

### 2.3 非流式响应

```json
{
  "id": "chatcmpl-...",
  "object": "chat.completion",
  "created": 1760000000,
  "model": "qwen4-35b-a3b",
  "choices": [{
    "index": 0,
    "message": {
      "role": "assistant",
      "content": "MoE 是……",
      "reasoning_content": "先解释稀疏激活……",
      "tool_calls": [
        {"id": "call_...", "type": "function",
         "function": {"name": "get_weather", "arguments": "{\"city\":\"Paris\"}"}}
      ]
    },
    "finish_reason": "stop"
  }],
  "usage": {
    "prompt_tokens": 42,
    "completion_tokens": 128,
    "total_tokens": 170,
    "prompt_tokens_details": {"cached_tokens": 32},
    "completion_tokens_details": {"reasoning_tokens": 64}
  },
  "timings": {
    "prompt_n": 42, "prompt_ms": 120.0,
    "predicted_n": 128, "predicted_ms": 2000.0,
    "predicted_per_second": 64.0
  }
}
```

- `content` 与 `reasoning_content` 分离；无思考时不出现 `reasoning_content`。
- `tool_calls` 只在完整调用时出现；`finish_reason` 为 `tool_calls` 时 `content` 可为空。
- `finish_reason`：`stop`、`length`、`tool_calls`；客户端取消时内部记录 `cancel`，但 OpenAI 响应映射为 `stop`（避免严格客户端拒绝未知值）。
- `usage` 一定存在；`cached_tokens` 来自引擎 `RESUME`/`DONE` 的 `reused`。
- `timings` 是 llama.cpp 兼容扩展；没有时省略。

### 2.4 流式响应

```text
data: {"id":"chatcmpl-...","object":"chat.completion.chunk","created":1760000000,"model":"...","choices":[{"index":0,"delta":{"role":"assistant","content":""},"finish_reason":null}]}

data: {"id":"...","object":"chat.completion.chunk","choices":[{"index":0,"delta":{"reasoning_content":"先解释"},"finish_reason":null}]}

data: {"id":"...","object":"chat.completion.chunk","choices":[{"index":0,"delta":{"content":"MoE"},"finish_reason":null}]}

data: {"id":"...","object":"chat.completion.chunk","choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"call_...","type":"function","function":{"name":"get_weather","arguments":""}}]},"finish_reason":null}]}

data: {"id":"...","object":"chat.completion.chunk","choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"function":{"arguments":"{\"city\":"}}]},"finish_reason":null}]}

data: {"id":"...","object":"chat.completion.chunk","choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}],"usage":{"prompt_tokens":42,"completion_tokens":128,"total_tokens":170}}

data: {"id":"...","object":"chat.completion.chunk","choices":[],"usage":{"prompt_tokens":42,"completion_tokens":128,"total_tokens":170}}

data: [DONE]
```

规则：

1. **role chunk 在第一个真实数据块之前发**；prefill 期间只发注释 `: keep-alive`。
2. `delta.reasoning_content` 先于 `delta.content`；两者可交错但通常思考在前。
3. 工具调用三段：`name/id` → `arguments` 片段 → 完成时 `finish_reason: tool_calls`。
4. 最后 chunk 带 `finish_reason`；`stream_options.include_usage` 时再发一个 `choices:[]` 的 usage chunk。
5. 流开始后出错：`data: {"error":{"message":"...","type":"server_error","code":"..."}}`，然后 `data: [DONE]`。
6. 响应头：`Content-Type: text/event-stream`、`Cache-Control: no-cache`、`X-Accel-Buffering: no`。
7. 客户端断开 → 引擎 `STOP`；无 `STOP` 能力 → 杀进程并重启；当前请求记为 `cancel`。
8. `return_progress` 时 chunk 带 `prompt_progress`：
   ```json
   {"prompt_progress":{"total":1200,"cache":800,"processed":400,"time_ms":120}}
   ```

### 2.5 工具调用

模板格式（Qwen4）：

```text
<tool_call>
<function=get_weather>
<parameter=city>
Paris
</parameter>
</function>
</tool_call>
```

- 只有请求声明过的工具才算调用；未声明工具保持文本，并可在顶层带 `strata_rejected_tool_calls`。
- 参数按工具 schema 转换：字符串/数字/布尔/对象/数组；无 schema 时按字符串。
- 支持流式 `tool_calls`；不完整的调用不发给客户端（或标记为文本）。
- 历史 tool 消息：
  ```json
  {"role":"tool","tool_call_id":"call_...","content":"{\"temperature\":18}"}
  ```
- `tool_choice`：`auto`（默认）、`none`、`required`、`{"type":"function","function":{"name":"..."}}`；非法值 400。
- 与 `response_format` 同时使用：400（0.1.0 不支持组合）。

### 2.6 思考

- Qwen4 默认 `high`；`off` 时模板以 `<think></think>` 结尾，正文直接开始。
- 流式时 `reasoning_content` 在 `content` 之前；正文开始后仍可能有零散思考，按 token 顺序输出。
- 历史思考默认保留；`preserve_thinking=false` 时只保留最后一条 user 之后的思考（0.2.0）。
- 0.1.0 不做思考预算/循环恢复；`reasoning_budget_tokens` 可透传给引擎（若支持）。

### 2.7 结构化输出（P1）

`response_format`：

```json
{"type":"json_object"}
{"type":"json_schema","json_schema":{"name":"weather","schema":{...}}}
```

行为：

- `json_object`：要求一个 JSON object；解析失败 502 `structured_output_failed`。
- `json_schema`：根必须 object；支持本地 `$ref`；远程 `$ref` 拒绝；schema 非法 400。
- 方法：在 prompt 中加入 schema 指令 + 服务端校验；不是 grammar-constrained decoding。
- 流式：缓冲到结束，校验后一次性发出；工具调用开始后不再缓冲。
- 失败：502 `structured_output_failed`；与 tools 组合 400。

### 2.8 logprobs / logit_bias（P1）

- `"logprobs": true, "top_logprobs": 5` → `choices[0].logprobs.content[]`：
  ```json
  {"token":"MoE","logprob":-0.12,"bytes":[77,111,69],
   "top_logprobs":[{"token":"MoE","logprob":-0.12,"bytes":[...]}]}
  ```
- `allowed_token_ids` 只影响 top_logprobs；不改变生成。
- 引擎不支持时 400，并说明 `INFO logit_bias`。
- 批处理槽位（0.2.0）只支持 `max_tokens=1` 的 logprobs。

---

## 3. `/v1/completions`（legacy）

请求：

```json
{
  "model": "qwen4-35b-a3b",
  "prompt": "Once upon a time",
  "max_tokens": 128,
  "temperature": 0.8,
  "stream": false
}
```

响应：

```json
{
  "id": "cmpl-...",
  "object": "text_completion",
  "created": 1760000000,
  "model": "qwen4-35b-a3b",
  "choices": [{"index":0,"text":"...","finish_reason":"stop"}],
  "usage": {"prompt_tokens":5,"completion_tokens":128,"total_tokens":133}
}
```

- `prompt` 为字符串；数组 0.2.0 支持（按单条处理或 400）。
- 不做 chat template；直接 tokenize 原始 prompt；`add_special` 按模型配置。
- `stop`/采样字段与 chat 相同。
- 说明：上游 `/completion` 是 Hy4-Flash 专用的 raw 端点（返回 `content/tokens_predicted`），不是 OpenAI `text_completion`。本项目把 `/completion` 作为 `/v1/completions` 的别名，返回标准 OpenAI 形状；不实现 Hy4 raw 语义。

---

## 4. `/health`

```json
{
  "status": "ok",
  "max_context": 32768,
  "model": "qwen4-35b-a3b",
  "family": "qwen4",
  "images": true,
  "api_key": false,
  "loaded": true,
  "service": "strata-win7",
  "engine": {
    "state": "ready",
    "version": "0.1.77",
    "pid": 1234,
    "uptime_s": 123
  },
  "vision": {
    "enabled": true,
    "reader": "strata-vision",
    "state": "ready",
    "mmproj": "mmproj-BF16.gguf",
    "gpu": false
  },
  "queue": {"depth": 0, "max": 64},
  "version": {"server": "0.1.0", "strata": "0.2.29", "engine": "0.1.77"}
}
```

- `status`：`ok` / `loading` / `error`；`loaded=false` 时 chat 返回 503（除非正在加载）。
- `images`：视觉是否可用；`vision.enabled` 与 `images` 一致。
- 兼容上游网页：`max_context/model/family/images/api_key/loaded` 必须在顶层。

---

## 5. `/v1/models`

```json
{
  "object": "list",
  "data": [{
    "id": "qwen4-35b-a3b",
    "object": "model",
    "created": 1760000000,
    "owned_by": "strata-win7",
    "status": {"value": "loaded"},
    "max_model_len": 32768,
    "context_length": 32768,
    "max_context_length": 32768,
    "limit": {"context": 32768, "output": 32256},
    "meta": {"n_ctx": 32768, "llamaswap": {"max_output_tokens": 32256}},
    "architecture": {
      "input_modalities": ["text", "image"],
      "output_modalities": ["text"]
    },
    "aliases": []
  }]
}
```

- `limit.output` = 上下文 - 引擎 margin（默认 512）。
- 未加载且懒加载时仍列出，`status.value="unloaded"`。
- `GET /v1/models/{id}` 返回单个对象；未知 id 404 `model_not_found`。
- 模型别名来自 `strata.toml` 的 `[model] aliases`。

---

## 6. `/props`

```json
{
  "default_generation_settings": {
    "n_ctx": 32768,
    "params": {
      "temperature": 1.0,
      "top_p": 0.95,
      "top_k": 20,
      "min_p": 0.0,
      "seed": null,
      "repetition_penalty": 1.0,
      "presence_penalty": 0.0,
      "frequency_penalty": 0.0,
      "penalty_last_n": 64,
      "n_predict": -1
    }
  },
  "total_slots": 1,
  "model_alias": "qwen4-35b-a3b",
  "chat_template": "<|im_start|>...",
  "chat_template_caps": {
    "supports_tools": true,
    "supports_tool_calls": true,
    "supports_parallel_tool_calls": true,
    "supports_system_role": true,
    "supports_preserve_reasoning": true
  },
  "modalities": {"vision": true},
  "models_autoload": true,
  "is_sleeping": false,
  "model_path": "D:/models/Qwen4-35B-A3B",
  "build_info": "Strata 0.2.29 / engine 0.1.77 / Win7 CUDA 11.4 / sm_86"
}
```

- `chat_template` 是 GGUF `tokenizer.chat_template` 原文；没有时是内置 Qwen4 ChatML。
- `chat_template_caps` 通过渲染小请求探测；不支持的 feature 为 `false`。
- `default_generation_settings.params` 是模型卡默认值；网页未改的字段不要发送。

---

## 7. `/slots`

```json
[
  {"id": 0, "n_ctx": 32768, "is_processing": false, "n_prompt_tokens": 0}
]
```

- 0.1.0 单槽；`is_processing` 表示当前请求；`n_prompt_tokens` 是当前/最近请求的 prompt 大小。
- 未加载时返回 `[]`（懒加载仍列出，`is_processing=false`）。

---

## 8. `/status`、`/v1/status`

`/status` 是轻量当前状态：

```json
{
  "state": "idle|reading|generating|unloaded|starting|error",
  "busy": false,
  "queued": 0,
  "phase": null,
  "prompt_tokens": null,
  "generated": null,
  "max_tokens": null,
  "elapsed_s": null,
  "tokens_per_s": null,
  "first_token": null,
  "finish": null,
  "error": null
}
```

`/v1/status` 是较完整的快照：

```json
{
  "service": "strata-win7",
  "model": "qwen4-35b-a3b",
  "loaded": true,
  "auto_load": true,
  "structured_output": {
    "formats": ["json_object", "json_schema"],
    "method": "prompt_and_validate",
    "constrained_decoding": false,
    "stream_buffered": true
  },
  "engine": "0.1.77",
  "started": 1760000000,
  "uptime_s": 123,
  "cache_max_tokens": 32768,
  "context": {"native": 32768, "max_positions": 32768},
  "concurrency": {"serving": 1, "requested": 1},
  "dialects": ["/v1/chat/completions", "/v1/completions"],
  "vision": {"enabled": true, "available": true, "error": null},
  "image_generation": {"enabled": false},
  "activity": {"requests": 0, "in_flight": 0, "last_request_at": null},
  "last_timings": null,
  "vram": {"elastic": false},
  "machine": {
    "at": 1760000000,
    "gpu": {"name": "NVIDIA RTX A4000", "used_mib": 0, "total_mib": 16376,
            "util_pct": 0, "temp_c": 0, "power_w": 0},
    "ram": {"used_gib": 8.0, "total_gib": 32.0}
  }
}
```

---

## 9. `/metrics` 与 `/metrics/prometheus`

`/metrics` 的完整形状见 `docs/SERVER_PARITY.md` §2.11；字段必须与上游网页兼容：

- `engine`：`model/max_context/images/version/kv/expert_slots/expert_cache_mib/...`；
- `live`：`state/queued/phase/prompt_tokens/generated/max_tokens/elapsed_s/tok_s/tok_s_mean/prefill_tok_s_mean/reused/prompt_read/prompt_total`；
- `requests`：最近 12 条（`?requests=all` 全部，最多 500）；每条含 `id/time/path/stream/state/finish/prompt_tokens/reused/output_tokens/prompt_ms/decode_ms/decode_tok_s/duration_s/hit_rate/pcie_share/projection/error`；
- `totals`：`requests/prompt_tokens/reused/output_tokens/prompt_ms/decode_ms/since/drafts_offered/drafts_accepted`；
- `hardware`/`hardware_static`/`history`：见 §2.11；
- `conversation_cache`：0.1.0 返回 `{enabled:false}` 或从 `INFO` 解析；
- `time`。

`/metrics/prometheus` 使用 llama.cpp/vLLM 兼容名：

```text
# HELP llamacpp:prompt_tokens_total Prompt tokens read
# TYPE llamacpp:prompt_tokens_total counter
llamacpp:prompt_tokens_total 1234
...
llamacpp:prompt_tokens_seconds ...
llamacpp:tokens_predicted_total ...
llamacpp:tokens_predicted_seconds ...
llamacpp:prompt_tokens_seconds ...
llamacpp:predicted_tokens_seconds ...
llamacpp:requests_processing ...
llamacpp:requests_deferred ...
strata:requests_total ...
strata:drafts_offered_total ...
strata:drafts_accepted_total ...
strata:model_loaded ...
```

`/metrics` 在 `Accept: text/plain` 或 `?format=prometheus` 时也返回 Prometheus 文本。

---

## 10. `/api/requests`

列表：

```json
{
  "requests": [{
    "id": "a1b2c3",
    "path": "/v1/chat/completions",
    "model": "qwen4-35b-a3b",
    "started_at": 1760000000,
    "state": "completed|error|queued|loading|generating",
    "stream": true,
    "response_format": null,
    "queue_s": 0.0,
    "load_s": 0.0,
    "first_token_s": 0.4,
    "wallclock_s": 2.1,
    "usage": {"prompt_tokens":42,"completion_tokens":128,"total_tokens":170},
    "timings": {"cache_n":32,"prompt_n":10,"prompt_ms":120.0,"prompt_per_second":83.3,
                "predicted_n":128,"predicted_ms":2000.0,"predicted_per_second":64.0},
    "finish": "stop",
    "error": null
  }],
  "retention": 100,
  "persistent": false,
  "loaded": true,
  "auto_load": true
}
```

详情（`?id=`）：

- 在列表字段上增加 `input`、`output`、`reasoning`、`response`（JSON 字符串，各截断 256 KiB）；
- `input_truncated`/`output_truncated`/`reasoning_truncated`；
- `http_status`、`error`。

请求日志默认开启（网页监控需要）；可用 `[server] request_log = 0` 关闭。

---

## 11. `/settings`

```json
GET  -> {"shared": false, "defaults": null}
POST <- {"defaults": {"reasoning_effort":"high","temperature":1.0,"top_p":0.95,"top_k":20}}
     -> {"shared": true, "defaults": {...}}
POST <- {"defaults": null}  // 关闭共享
```

- 共享值只影响“请求未显式给出的采样字段”；
- 持久化到 `state/settings.json`（原子写；失败只告警）；
- 需要 API key（若配置）。

---

## 12. `/load`、`/unload`、`/v1/load`、`/v1/unload`

```json
POST /load   -> 200 {"status":"loaded"}  | 503 {"error":{"message":"...","type":"server_error"}}
POST /unload -> 200 {"status":"unloaded"} | 409 {"error":{"type":"model_busy","message":"a request is running"}}
```

- `/load` 等待 READY；懒加载时首个请求等价。
- `/unload` 等待在途请求；发 `QUIT`；释放 VRAM；保留 HTTP。
- 控制端点只接受 JSON 或空 body，且只接受本页/可信 Origin/无 Origin（curl）。

`/v1/vram`（P1）：

```json
POST {"reserve_mib": 1024, "device": 0}
-> {"expert_slots": 120, "expert_cache_mib": 10240, "vram_free_mib": 1200}
```

---

## 13. 引擎行协议（必须精确）

### 13.1 启动

```text
INFO version=0.1.77
INFO kv=int8
INFO expert_slots=120
READY 32768 stop hold holdb
```

- `READY` 第一个参数是 `max_context`；后续 flag 可含 `stop`、`hold`、`holdb`；未知 flag 保留。
- 启动超时默认 900s；期间 `/health` 为 `loading`。

### 13.2 文本请求

```text
GEN <max_new> [key=value ...] <id,id,...>
```

**注意**：id 用**逗号**分隔；不是空格。`GEN` 后第一个参数是 `max_new`；`key=value` 可零个或多个；最后是 ids。

采样 keys（按引擎支持）：

```text
temperature=0.7 top_p=0.95 top_k=20 min_p=0.0
penalty_repeat=1.0 penalty_freq=0.0 penalty_present=0.0 penalty_last_n=64
seed=123
logprobs=5 allowed=1,2,3
logit_bias=123:-100,456:20
pin=N hold=N:M ckpt=0
loop_passes=N loop_cd_omega=X loop_cd_thinking=0|1
```

### 13.3 图片请求

```text
GENI <max_new> [key=value ...] <embeddings-file> <id,id,...>
```

- `embeddings-file` 是一个或多个 SVE1 记录，顺序与 `<|image_pad|>` 一致。
- `ids` 中每个图片对应一个 `<|image_pad|>`。
- 图片请求串行；引擎 `--vision` 才接受。

### 13.4 输出

```text
PP <read> <total> [ms] [prefill_tok_s]
RESUME <n>
T <id>
LP <logprob> [id:logprob ...]
DONE <generated> <prompt_tokens> <prompt_ms> <decode_ms> <finish> \
     [<accepted> <offered> <reused> <hits> <lookups> <ram_blobs> <file_blobs> <file_mb> \
      <prompt_read> <offloaded>] [key=value ...]
ERR <message>
```

- `DONE` 是**位置参数**；`generated/prompt_tokens/prompt_ms/decode_ms/finish` 一定存在；后续字段按引擎版本递增。
- `finish`：`stop`、`length`、`cancel`、`admit`、`nonfinite`。
- `LP` 紧跟 `T`，同一 flush；不需要 logprobs 时不会出现。
- `PP` 每次 prefill chunk 一行；`RESUME` 表示复用的 prompt tokens。
- `ERR` 后可能还有 `DONE`；读取方要排空到 `DONE`。

### 13.5 取消/退出

```text
STOP     # 结束当前请求；引擎在下一个窗口停止，随后发 DONE cancel
QUIT     # 退出引擎进程
```

- `READY` 带 `stop` 才能 `STOP`；否则杀进程。
- 取消后必须排空到 `DONE`；超时（默认 30s）则杀进程并重启。

### 13.6 控制

```text
VRAM [<reserve_mib> [<device>]]
-> VRAM expert_slots=... expert_cache_mib=... vram_free_mib=... [cards=0:...:...|1:...:...]
```

### 13.7 会话文件（0.2.0）

```text
SAVE <path>
RESTORE <path>
```

### 13.8 批处理（0.2.0）

```text
BGEN <slot> <max_new> [keys] <ids>
BGENI <slot> <max_new> [keys] <file> <ids>
BADM <slot> <1|0>
BT <slot> <id>
BDONE <slot> <generated> <finish> <ms>
BSTOP <slot>
BYIELD <slot>
YIELDED <slot> <tokens>
INFO ... batch_slots=N
```

0.1.0 Rust 侧不使用；`--parallel` 只透传，服务器串行。

---

## 14. 错误码

| HTTP | 场景 | `error.type` / `code` |
|---|---|---|
| 400 | JSON 非法、messages 为空、content 类型错误、sampling 类型错误、stop 非法、schema 非法、上下文不足且 `fit_max_tokens=false` | `invalid_request_error` |
| 401 | API key 缺失/错误 | `authentication_error` |
| 403 | Origin/Host 不允许 | `permission_error` |
| 404 | 模型/请求记录不存在 | `invalid_request_error` / `not_found` |
| 409 | 模型忙（unload/load） | `model_busy` |
| 413 | 请求体过大 | `invalid_request_error` |
| 429 | 队列满/排队超时/每 key 限制 | `rate_limit_error`（`queue_wait_timeout`/`admission_full`） |
| 499 | 客户端取消（内部记录，不返回） | — |
| 500 | 引擎错误、内部错误 | `server_error` |
| 502 | 结构化输出校验失败 | `structured_output_failed` |
| 503 | 引擎加载中/崩溃/重启中/draining | `server_error`（`server_draining`） |

统一：

```json
{"error":{"message":"...","type":"invalid_request_error","param":"max_tokens","code":"context_length_exceeded"}}
```

流开始后不能改状态码：发 error 对象 + `[DONE]`。

上下文规则：

- prompt + max_tokens 超过上下文：`fit_max_tokens=true`（默认）时截短 max_tokens；剩余空间小于最小回答（默认 256/上下文 1/4 的较小者）→ 400。
- prompt 本身超过上下文 → 400，绝不截断 prompt。
- 错误消息包含 prompt tokens、context、可用 max_tokens，便于客户端压缩。

---

## 15. 鉴权与网络安全

- 默认 `127.0.0.1`，不要求 key。
- 非回环监听必须 key；`--allow-no-key` 显式关闭（会打印警告）。
- 支持 `Authorization: Bearer <key>` 与 `x-api-key: <key>`。
- 多 key：`api_key = "k1,k2"` 或 `[server] api_keys = ["k1","k2"]`（P1）。
- CORS：默认关闭；`[server] cors_origins = ["https://..."]` 开启；`*` 仅在有 key 时允许。
- Host 白名单：无 key 时只接受 `localhost`/IP/监听地址/`allowed_hosts`。
- `/load`、`/unload`、`/settings`、`/config`：只接受 JSON、无 Origin 或本页/可信 Origin。
- 网页 CSP：`default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; connect-src 'self'; font-src 'self'; frame-src 'self' data:; object-src 'none'`。
- 日志不打印 key、完整 prompt（请求日志仅本机内存，截断 256 KiB）。

---

## 16. 兼容性测试

- `curl` 非流式/流式；`-N` 观察 SSE。
- OpenAI Python SDK：`client.chat.completions.create(..., stream=True)`。
- OpenAI Node SDK。
- 工具客户端：OpenCode、Cline、Continue、Zed（按可用性）。
- 取消：客户端中途关闭，引擎下一个请求正常。
- 429：并发 65 个请求，第 65 个 429。
- 视觉：四象限图片（上游 `QWEN4_35B.md` 第 10 节）。
- 长上下文：接近 `max_context` 的 prompt，确认 400/截短行为。
- Win7：Chrome 109 / Firefox 115 打开 `/`、`/monitor`。
