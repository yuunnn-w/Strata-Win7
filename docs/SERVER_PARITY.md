# Rust OpenAI Server 与上游 Strata Server 的对照分析

版本：1.0  
日期：2026-12-08  
上游：Strata `v0.2.29` / engine `0.1.77`，commit `3f72fa282604d2405e00a73c928c5076bc0c0df0`  
上游服务器：`terminal/serve/`（Python，MIT），核心 `server.py` 10,616 行、`frontend.py` 3,237 行、`server_parts/` 约 3,300 行；网页在 `terminal/serve/web/`。

---

## 1. 结论

**当前 0.1.0 方案借鉴了上游的“推理路径”，但没有完整借鉴“服务器层”。**

已经借鉴的部分：

- 引擎 `--serve` 行协议、`GEN`/`GENI` 请求、`READY`/`T`/`DONE` 输出；
- GGUF tokenizer、chat template、Qwen4 的 thinking/tools/vision 概念；
- `strata.toml` 参数透传、175 个引擎 flag 的暴露；
- 视觉 `strata-vision` 的 `READY`/`ENC`/SVE1 协议；
- 多文件交付、子进程隔离、Win7 构建。

没有借鉴、但对“像 llama-server 一样可用”很重要的部分：

1. **SSE 流式契约的细节**：role chunk 的发送时机、`stream_options.include_usage`、keep-alive 注释、`prompt_progress`、错误帧后仍发 `[DONE]`、`X-Accel-Buffering: no`。
2. **取消与排队的完整语义**：客户端断开 → `STOP` → 排空到 `DONE`；没有 `STOP` 才杀进程；队列上限、429、`Retry-After`、draining。
3. **工具调用的流式协议**：`tool_start`/`tool_args`/`tool_call` 三段、`finish_reason: tool_calls`、未声明工具不调用、工具结果排序、常见漂移形式的恢复。
4. **推理/思考的 API 语义**：`reasoning_content`、Qwen4 的 `off/low/high/xhigh`、`enable_thinking`、`preserve_thinking`、budget/hold。
5. **结构化输出**：`response_format` 的 `json_object`/`json_schema`、prompt+validate、502 `structured_output_failed`、流式缓冲。
6. **logprobs / top_logprobs / allowed_token_ids / logit_bias**。
7. **模型元数据**：`/v1/models` 的上下文/输出上限、`/props` 的 chat template/caps、`/slots` 的上下文占用。
8. **引擎生命周期**：延迟加载、`/load`、`/unload`、`/v1/vram`、崩溃重启与 crash-loop 熔断、draining。
9. **prompt cache / conversation cache / session files** 的可见性和 API。
10. **可观测性**：`/metrics`、`/metrics/prometheus`、`/v1/status`、`/api/requests`、硬件采样、监控页。
11. **鉴权与网络安全**：多 key、`x-api-key`、CORS、Host 白名单、Origin/own-page 防护、CSP。
12. **Web UI**：对话页、监控页、设置/关于页；ChatGPT 风格的会话管理、消息操作、附件、思考/工具展示。

0.1.0 的目标不是复刻上游 17,000 行 Python 服务器，而是**补齐“OpenAI 兼容 + 可运维 + 可监控 + 可对话测试”所必需的最小集合**，并把批处理、Anthropic、Responses、MCP 等推迟。

---

## 2. 上游服务器盘点

### 2.1 代码地图

| 文件/目录 | 作用 |
|---|---|
| `terminal/serve/server.py` | HTTP 服务、端点、引擎进程、请求准备、SSE、工具解析、队列、指标、监控 |
| `terminal/serve/frontend.py` | OpenAI/Anthropic 请求 → 模板消息、工具→模板、OutputParser（增量工具/思考解析）、chat template caps |
| `terminal/serve/server_parts/http_api.py` | HTTP 辅助：鉴权、Host/Origin、CORS、key 限制、配置读取 |
| `terminal/serve/server_parts/core.py` | stop 匹配、logprobs、token 限制、slot 文件名等 |
| `terminal/serve/server_parts/openai_api.py` | logprobs 收集、SSE chunk 汇总、结构化 logprobs |
| `terminal/serve/qwen4_dialect.py` | Qwen4 的 effort、EOS、采样默认值、工具格式 |
| `terminal/serve/qwen4_kind.py` | Qwen4 `.strata`/q4-lite 的图片与引擎差异 |
| `terminal/serve/responses.py` | OpenAI Responses API（0.2.0 参考） |
| `terminal/serve/anthropic_api.py` | Anthropic Messages（0.2.0 参考） |
| `terminal/serve/prometheus.py` | vLLM/llama.cpp 指标名 |
| `terminal/serve/telemetry.py` | GPU/RAM/CPU/磁盘采样 |
| `terminal/serve/expert_heat.py` | 专家热度视图 |
| `terminal/serve/mcp.py` | MCP 工具（0.1.0 不做） |
| `terminal/serve/images.py` | 图像生成（0.1.0 不做） |
| `terminal/serve/web/` | 对话页、监控页、i18n、KaTeX、字体、样式 |

**关键证据位置**（上游 `terminal/serve/`）：

| 行为 | 位置 |
|---|---|
| `GEN`/`GENI` 请求行、逗号 id | `server.py` 约 2938–2945 |
| `DONE` 位置参数解析 | `server.py` 约 1419–1439 |
| `T`/`LP`/`PP`/`RESUME` 读取 | `server.py` 约 2999–3042 |
| OpenAI 流式 chunk/工具三段 | `server.py` 约 7400–7500 |
| 工具/思考增量解析 | `frontend.py` 约 1838 起（`OutputParser`） |
| 健康/模型/props/slots/status | `server.py` 约 8258–8362 |
| 请求监控 `/api/requests` | `server.py` 约 8217–8232、5736–5765 |
| 网页基线 | `terminal/serve/web/index.html`、`app.js`、`monitor.html`、`monitor.js` |

上游是 **MIT**，可以合法借鉴/改编；本项目在 `NOTICE` 和 `web/UPSTREAM.md` 保留版权声明。

### 2.2 端点清单

| 端点 | 方法 | 说明 | 0.1.0 |
|---|---|---|---|
| `/v1/chat/completions` | POST | OpenAI Chat Completions，流式/非流式，文本/图片/工具/思考/结构化/logprobs | **做** |
| `/v1/completions`、`/completion` | POST | OpenAI 旧版 text completion；上游 `/completion` 只是 Hy4-Flash 的 raw 扩展，本项目提供标准 OpenAI 形状 | **做** |
| `/v1/models`、`/v1/models/{id}`、`/models` | GET | 已加载模型、上下文/输出上限、模态、别名 | **做** |
| `/health`、`/api/health` | GET | 状态、上下文、模型、视觉、是否加载 | **做** |
| `/props` | GET | 默认采样、chat template、caps、模态、模型路径 | **做** |
| `/slots` | GET | 槽位/上下文占用（llama.cpp 命名） | **做**（0.1.0 单槽） |
| `/status`、`/v1/status` | GET | 当前请求/最近请求/硬件/能力快照 | **做** |
| `/metrics` | GET | 监控页 JSON；`?requests=all`；Accept text/plain 时 Prometheus | **做** |
| `/metrics/prometheus` | GET | llama.cpp 风格指标 | **做** |
| `/v1/telemetry` | GET | 版本化遥测快照 | P1 |
| `/api/requests` | GET | 请求日志列表/详情（`?id=`） | **做** |
| `/api/expert-heat` | GET | 专家热度（引擎日志解析） | 0.2.0 |
| `/load`、`/unload`、`/v1/load`、`/v1/unload` | POST | 加载/卸载模型 | **做** |
| `/v1/vram` | POST | 调整 VRAM reserve / 专家缓存 | P1 |
| `/slots/{id}?action=save\|restore` | POST | 会话文件保存/恢复 | 0.2.0 |
| `/settings` | GET/POST | 网页共享采样默认值 | **做**（内存 + 状态文件） |
| `/config` | GET/POST | 模型运行配置编辑 | 0.2.0（0.1.0 返回 404 隐藏卡片） |
| `/mcp` | GET | MCP 服务器/工具 | 不做 |
| `/v1/messages`、`/v1/messages/count_tokens` | POST | Anthropic Messages | 0.2.0 可选 |
| `/v1/responses` | POST | OpenAI Responses API（Codex CLI） | 0.2.0 可选 |
| `/v1/images/generations` | POST | 图像生成 | 不做 |
| `/tool-media/*`、`/v1/images/files/*` | GET | MCP/图像生成媒体 | 不做 |
| `/web/*`、`/fonts/*`、`/locales/*` | GET | 网页静态资源 | **做** |

### 2.3 Chat Completions 请求字段

上游实际支持的字段（`frontend.py` + `server.py`）：

| 字段 | 语义 | 0.1.0 |
|---|---|---|
| `model` | 不强制匹配；`/v1/models` 才是事实来源 | 做（宽松匹配 + 别名） |
| `messages` | `system/developer/user/assistant/tool`；content 字符串或分段数组 | 做 |
| `messages[].content[].type=text` | 文本 | 做 |
| `messages[].content[].type=image_url/image` | 图片：`data:`、本地路径、http(s)（默认关闭） | 做（视觉） |
| `messages[].tool_calls` | assistant 历史工具调用 | 做 |
| `messages[].tool_call_id` | tool 结果对应调用 | 做 |
| `messages[].reasoning_content` | 历史思考 | 做（Qwen4 preserve_thinking） |
| `tools` | OpenAI function 工具，`type=function` | 做 |
| `tool_choice` | `auto/none/required/{type:function,...}` | 做 |
| `parallel_tool_calls` | 允许并行调用 | 做（模板/解析支持） |
| `max_tokens` / `max_completion_tokens` / `max_output_tokens` | 输出上限；`-1/0/缺省` = 剩余上下文 | 做 |
| `temperature/top_p/top_k/min_p/seed` | 采样 | 做 |
| `presence_penalty/frequency_penalty/repetition_penalty/penalty_last_n` | 惩罚 | 做 |
| `stop` / `stop_sequences` | 字符串停止序列 | 做 |
| `stream` | SSE | 做 |
| `stream_options.include_usage` | 最后一个独立 usage chunk | 做 |
| `logprobs` / `top_logprobs` | 每 token 概率 | P1 |
| `logit_bias` | token 偏置（引擎 `logit_bias=`） | P1（引擎支持时） |
| `allowed_token_ids` | top_logprobs 过滤 | P1 |
| `reasoning_effort` / `reasoning.effort` | Qwen4：`off/low/high/xhigh`；`medium`→`high` | 做 |
| `chat_template_kwargs.enable_thinking` | 关闭思考 | 做 |
| `response_format` | `json_object` / `json_schema` | P1 |
| `return_progress` | 流中带 `prompt_progress` | P1 |
| `strata_prefix` | 固定共享前缀 | 0.2.0 |
| `strata_mcp` | MCP 工具 | 不做 |
| `strata_min_completion_tokens` | 上下文不足时的最小回答 | P1 |
| `strata_checkpoint` | 不写会话检查点 | P1 |
| `user/metadata` | 透传/记录 | P2 |

### 2.4 流式契约（必须精确）

上游 `openai_chunks` 的行为：

1. **role chunk 不在请求开始时发**，而是在第一个真实数据块之前发；避免客户端把 prefill 当 0 ms。长 prompt 期间只发 SSE 注释 `: keep-alive`。
2. `delta.content` 与 `delta.reasoning_content` 分开；思考先于正文。
3. 工具调用分三段：`tool_start`（name/id）、`tool_args`（参数片段）、`tool_call`（完整调用）；未知/未声明工具不进入 `tool_calls`。
4. 最后一个 chunk 带 `finish_reason`，取值 `stop/length/tool_calls`；引擎的 `cancel` 在 OpenAI 响应中映射为 `stop`（`/api/requests` 记录内部 `cancel`）。
5. `usage` 默认在最后一个 chunk；`stream_options.include_usage=true` 时单独再发一个 `choices: []` 的 usage chunk（LiteLLM 等网关依赖）。
6. `usage.prompt_tokens_details.cached_tokens`、`usage.completion_tokens_details.reasoning_tokens`。
7. `timings` 字段（llama.cpp 风格）：`prompt_n/prompt_ms/predicted_n/predicted_ms/predicted_per_second`。
8. 流开始后出错：发 `{"error":{...}}` 再发 `[DONE]`，不要发一个伪造的 `finish_reason`。
9. `X-Accel-Buffering: no`，避免反向代理缓冲。
10. 客户端断开：`STOP`；没有 `stop` 能力则杀引擎并重启；排空到 `DONE`，不把残留行给下一个请求。
11. `return_progress` 时 chunk 带 `prompt_progress`（`total/cache/processed/time_ms`）。

### 2.5 工具调用

- 模板格式（Qwen4）：
  ```text
  <tool_call>
  <function=NAME>
  <parameter=K>
  V
  </parameter>
  </function>
  </tool_call>
  ```
- 只有请求声明过的工具才算调用；未声明的同名/漂移名保持文本，并可在回复顶层带 `strata_rejected_tool_calls`。
- 支持常见恢复：`<parameter=...>` 作为 opener、`<tool_call>` 内 JSON、裸 `<function=...>`、一个 `<tool_call>` 内多个调用；参数 JSON 的尾逗号/单引号/未闭合括号可修复（按 schema 类型）。
- 历史工具结果按 `tool_call_id` 排序（Qwen4 模板自己会处理）；模板要求 tool 消息是独立 turn。
- `finish_reason`：所有流式调用都完整结束时为 `tool_calls`；否则 `stop`。
- 强制 `tool_choice`：无思考时把调用前缀拼到 prompt 末尾；有思考时在思考结束后写。

0.1.0 实现一个**简化但严格**的增量解析器：Qwen4 形式 + 声明名检查 + 流式三段 + 常见漂移恢复；不追求上游 1,000 行的全部边角。

### 2.6 思考/推理

- Qwen4 effort：`off/low/high/xhigh`，默认 `high`；`medium`/`max` 映射到 `high`/`xhigh`；`enable_thinking=false` = `off`。
- 生成提示以 `<think>`（思考开）或 `<think></think>`（思考关）结尾。
- 历史思考：`preserve_thinking` 默认 true；工具轮次可保留。
- API 输出：`reasoning_content`；Anthropic 是 thinking block（0.2.0）。
- 思考预算：`reasoning_budget_tokens`/`thinking_budget` 等；引擎 `hold=N:M` 在预算处收尾；0.1.0 可先不做预算，只做开关/等级。
- 思考循环恢复、`</think>` 重试：0.1.0 不做，记录为 known gap。

### 2.7 结构化输出

- `json_object`：要求一个 JSON object。
- `json_schema`：根必须是 object；支持本地 `$ref`；远程 `$ref` 拒绝。
- 方法：在 prompt 中加 schema 指令 + 服务端校验；不是 grammar-constrained decoding。
- 流式：缓冲到结束，校验后一次性发出；工具调用开始后不再缓冲。
- 失败：502 `structured_output_failed`；schema 非法：400。
- 与 tools/MCP 组合：上游拒绝；0.1.0 同样拒绝。
- LaTeX 转义修复：`repair_latex_escapes`，0.2.0。

### 2.8 logprobs / logit_bias

- 引擎每个 `T <id>` 后可跟 `LP <logprob> [id:logprob ...]`；Rust 必须按行读取，不能只读 `T`。
- `logprobs=true` + `top_logprobs=0..20`；`allowed_token_ids` 过滤并重归一。
- `logit_bias` 通过 `logit_bias=<id>:<bias>,...` 传给引擎；引擎 `INFO logit_bias=1` 才支持。
- 批处理槽位的 `BT` 行不带 LP；0.1.0 串行，无此限制。

### 2.9 视觉

- `strata-vision` 常驻：`READY <n_embd> own`；`ENC <img> <out>` → `OK <n_tokens> <nx> <ny> <ms>`；输出 SVE1。
- 引擎 `--vision` 收 `GENI <max_new> [keys] <embeddings> <id,id,...>`。
- 每个图片在 prompt 中一个 `<|image_pad|>`；SVE1 顺序一致。
- 图片请求串行；文本请求可继续（0.1.0 整体串行，0.2.0 槽位）。
- 图片输入：`data:`、本地路径、http(s)（默认关闭）；EXIF 旋转；超大图缩放；临时文件清理。
- 视觉编码器生命周期：常驻、启动超时、崩溃重启；`--gpu` 可选，0.1.0 CPU 优先。
- `INFO images=1` 才接受图片；否则 400。

### 2.10 生命周期、队列、缓存

- 引擎状态：`unloaded → starting → ready → busy → ready`；`error`/`crashed`。
- 延迟加载：`lazy_load`；首个请求或 `/load` 启动。
- `/unload`：等待在途请求，发 `QUIT`，释放 VRAM；`/load` 重新启动。
- `/v1/vram`：调用引擎 `VRAM <reserve_mib>`，返回 `expert_slots/expert_cache_mib/vram_free_mib`。
- 队列：默认单请求；队列上限（如 64）；满载 429；`queue_timeout`；客户端断开取消；draining 503。
- 崩溃：重启；3 次/10 分钟 crash-loop 熔断，返回 503 和最后错误。
- prompt cache：引擎自动复用；`RESUME <n>` 报告复用 tokens；`usage.cached_tokens`。
- conversation cache：`--conversation-cache-mib/slots` 在引擎内 park/restore；`SAVE/RESTORE` 会话文件（0.2.0）。
- 会话文件：`/slots/0?action=save|restore`（0.2.0）。

### 2.11 可观测性

`/metrics` 顶层（网页监控页消费）：

```json
{
  "engine": {"model": "...", "max_context": 32768, "images": true, "version": "0.1.77",
             "kv": "int8", "expert_slots": 0, "expert_cache_mib": 0},
  "live": {"state": "idle|reading|generating|unloaded|starting",
           "queued": 0, "phase": null, "prompt_tokens": null, "generated": null,
           "max_tokens": null, "elapsed_s": null, "tok_s": null, "tok_s_mean": null,
           "prefill_tok_s_mean": null, "reused": null, "prompt_read": null, "prompt_total": null},
  "requests": [/* 最近 12 条，`?requests=all` 全部，最多 500 */],
  "conversation_cache": {"enabled": false, "parked": 0, "slots": 0, "...": "..."},
  "requests_kept": 0,
  "totals": {"requests": 0, "prompt_tokens": 0, "reused": 0, "output_tokens": 0,
             "prompt_ms": 0, "decode_ms": 0, "since": 1760000000,
             "drafts_offered": 0, "drafts_accepted": 0},
  "hardware": {"gpu_name": "...", "gpu_mem_used": 0, "gpu_mem_total": 0, "gpu_util": 0,
               "gpu_temp": 0, "gpu_power": 0, "gpu_power_limit": 0,
               "gpu_pcie_gen": 4, "gpu_pcie_gen_max": 4, "gpu_pcie_width": 16,
               "gpu_pcie_width_max": 16, "gpu_pcie_rx_mb": 0,
               "ram_used": 0, "ram_total": 0, "cpu": 0, "disk_read_mb": 0, "disk_write_mb": 0,
               "gpus": []},
  "hardware_static": {"gpu_name": "...", "gpu_note": null, "cores": 8, "threads": 16},
  "history": {"tok_s": [], "prefill_tok_s_mean": [], "gpu_util": [], "gpu_mem_used": [],
              "gpu_temp": [], "gpu_power": [], "gpu_pcie_rx_mb": [], "cpu": [], "disk_read_mb": []},
  "time": 1760000000
}
```

`/v1/status` 顶层：

```json
{
  "service": "strata-win7", "model": "...", "loaded": true, "auto_load": true,
  "structured_output": {"formats": ["json_object", "json_schema"], "method": "prompt_and_validate",
                        "constrained_decoding": false, "stream_buffered": true},
  "engine": "0.1.77", "started": 1760000000, "uptime_s": 123,
  "cache_max_tokens": 32768, "context": {"native": 32768, "max_positions": 32768},
  "concurrency": {"serving": 1, "requested": 1},
  "dialects": ["/v1/chat/completions"],
  "vision": {"enabled": true, "available": true, "error": null},
  "image_generation": {"enabled": false},
  "activity": {"requests": 0, "in_flight": 0, "last_request_at": null},
  "last_timings": null,
  "vram": {"elastic": false},
  "machine": {"at": 1760000000, "gpu": {"name": "...", "used_mib": 0, "total_mib": 0,
               "util_pct": 0, "temp_c": 0, "power_w": 0},
              "ram": {"used_gib": 0, "total_gib": 0}}
}
```

`/api/requests`：

```json
{"requests": [{"id": "a1b2c3", "path": "/v1/chat/completions", "model": "...",
               "started_at": 1760000000, "state": "completed|error|queued|...",
               "stream": true, "response_format": null, "queue_s": 0.0, "load_s": 0.0,
               "first_token_s": 0.4, "wallclock_s": 2.1, "usage": {}, "timings": {},
               "finish": "stop", "error": null}],
 "retention": 100, "persistent": false, "loaded": true, "auto_load": true}
```

`?id=` 返回单条，并带 `input/output/reasoning/response`（字符串，截断 256 KiB）。

硬件采样：NVML（`nvml.dll`，Win7 驱动自带）读显存/利用率/温度/功耗/PCIe；`GlobalMemoryStatusEx` 读 RAM；`GetSystemTimes` 读 CPU；磁盘 I/O 可选（PDH 复杂，0.1.0 可空）。NVML 不可用时用引擎 `VRAM` 命令/`INFO` 的 `vram_free_mib` 兜底。

### 2.12 鉴权与网络安全

| 能力 | 上游 | 0.1.0 |
|---|---|---|
| Bearer token | 是 | 是 |
| `x-api-key` | 是（Anthropic） | 是（兼容客户端） |
| 多 key | 是（`api_key` 列表） | P1 |
| 每 key 并发/保留槽 | 是 | 不做 |
| 非回环必须 key | 上游只警告，可显式关闭 | 本项目默认强制（安全优先） |
| CORS | `cors_origins` | 是（默认关闭） |
| Host 白名单（DNS rebinding） | 是 | 是 |
| Origin/own-page 防护 | 是 | 是（`/load`/`/unload`/`/settings` 只接受本页/可信 Origin） |
| 网页 CSP | 是（预览 iframe sandbox） | 是 |
| 请求体上限 | 是 | 是（默认 32 MiB，图片另限） |
| 日志脱敏 | 是 | 是 |

### 2.13 Web UI

上游 `terminal/serve/web/`：

- `index.html` + `app.js`（115 KB）：Chat、Images、Monitor、Experts、About 五个视图；
- `monitor.html` + `monitor.js`：API 请求监控；
- `history.js`、`chatstore.js`、`chats-ui.js`：会话列表、分支、回退、编辑、导入/导出、搜索；
- `i18n.js` + `locales/*.json`：含 `zh.json`；
- `math.js` + `vendor/`：离线 KaTeX；
- `tokens.css`、`components.css`、`app.css`：设计系统；
- 字体 Outfit（OFL）。

对话页已有：会话侧栏、搜索、重命名、删除、导入/导出、Markdown/表格/代码块、KaTeX、思考折叠、工具卡片、图片附件、文件附件、分支/回退、编辑回答、重新生成、停止、忙碌时排队/插话、采样设置、主题、中文。

缺 ChatGPT 常见能力（本项目要补）：置顶/文件夹、编辑用户消息、继续生成、消息级 token/耗时、上下文仪表、代码高亮/下载、系统提示词预设、工具实验室、请求调试详情、更完整的快捷键与移动端。

---

## 3. 差距矩阵

图例：`✅` 已有且可用；`🟡` 有骨架但为 mock/不完整；`❌` 没有；`⏭` 推迟；`🚫` 不做。

| # | 能力 | 上游 | 当前 Rust | 0.1.0 决策 |
|---|---|---|---|---|
| 1 | Chat Completions 非流式 | ✅ | 🟡 mock | ✅ 必做 |
| 2 | Chat Completions 流式 | ✅ | 🟡 mock 字符流 | ✅ 必做，按 §2.4 |
| 3 | 真实 tokenizer | ✅ Python | ❌ `NotImplemented` | ✅ 必做 |
| 4 | GGUF chat template | ✅ | 🟡 仅 ChatML 回退 | ✅ 必做 |
| 5 | Qwen4 effort/thinking | ✅ | ❌ | ✅ 必做 |
| 6 | 工具调用（流式） | ✅ | ❌ | ✅ 必做（简化解析器） |
| 7 | 视觉图片输入 | ✅ | ❌ | ✅ 必做（CPU 视觉） |
| 8 | stop 序列 | ✅ | 🟡 字段存在但未实现 | ✅ 必做 |
| 9 | 采样参数映射 | ✅ | 🟡 部分字段 | ✅ 必做 |
| 10 | usage/timings/cached | ✅ | ❌ | ✅ 必做 |
| 11 | `stream_options.include_usage` | ✅ | ❌ | ✅ 必做 |
| 12 | 取消/断开 | ✅ | 🟡 有 `stop()` 未接 | ✅ 必做 |
| 13 | 队列/429/超时 | ✅ | ❌ | ✅ 必做 |
| 14 | 引擎生命周期/重启 | ✅ | 🟡 spawn/READY | ✅ 必做 |
| 15 | `/health` `/props` `/slots` `/status` | ✅ | 🟡 固定值 | ✅ 必做 |
| 16 | `/v1/models` 元数据 | ✅ | 🟡 最小 | ✅ 必做 |
| 17 | `/metrics` + Prometheus | ✅ | ❌ | ✅ 必做 |
| 18 | `/api/requests` 请求日志 | ✅ | ❌ | ✅ 必做 |
| 19 | 硬件采样（VRAM/RAM/GPU） | ✅ | ❌ | ✅ 必做（NVML 兜底） |
| 20 | 结构输出 | ✅ | ❌ | P1 |
| 21 | logprobs/top_logprobs | ✅ | ❌ | P1 |
| 22 | logit_bias/allowed_token_ids | ✅ | ❌ | P1 |
| 23 | prompt cache 可见性 | ✅ | ❌ | ✅ 必做（解析 `RESUME`） |
| 24 | conversation cache 视图 | ✅ | ❌ | 0.2.0 |
| 25 | session save/restore | ✅ | ❌ | 0.2.0 |
| 26 | `/load` `/unload` `/v1/vram` | ✅ | ❌ | ✅ `/load`/`/unload`；`/v1/vram` P1 |
| 27 | 多 key / 每 key 限制 | ✅ | ❌ | P1 / 🚫 |
| 28 | CORS/Host/Origin 防护 | ✅ | 🟡 permissive CORS | ✅ 必做 |
| 29 | Web 对话页 | ✅ | ❌ | ✅ 必做（改编上游） |
| 30 | Web 监控页 | ✅ | ❌ | ✅ 必做（改编上游） |
| 31 | 批处理 `BGEN/BT/BDONE` | ✅ | ❌ | ⏭ 0.2.0 |
| 32 | Anthropic `/v1/messages` | ✅ | ❌ | ⏭ 0.2.0 可选 |
| 33 | Responses `/v1/responses` | ✅ | ❌ | ⏭ 0.2.0 可选 |
| 34 | MCP 工具 | ✅ | ❌ | 🚫 |
| 35 | 图像生成 | ✅ | ❌ | 🚫 |
| 36 | 专家热度 | ✅ | ❌ | ⏭ 0.2.0 |
| 37 | 多 GPU/副本/split | ✅ | ❌ | 🚫（引擎参数可透传） |

---

## 4. 遗漏的重要功能（按优先级）

### P0：0.1.0 不做就不算“可用服务器”

1. **正确的引擎协议解析**（见 §6.1）：当前 `GEN` 用空格拼 id、`DONE` 按 `key=value` 解析，都是错的。
2. **SSE 契约**：role 时机、include_usage、keep-alive、错误帧、断开取消。
3. **工具调用流式协议**：没有它，OpenAI 工具客户端（OpenCode、Cline、Continue、Zed）不可用。
4. **思考输出**：没有 `reasoning_content`，Qwen4 的默认思考会把 `<think>` 混进正文。
5. **视觉链路**：0.1.0 的正式功能。
6. **引擎生命周期与崩溃恢复**：35B 模型加载几分钟，不能一个崩溃把 HTTP 服务带走。
7. **队列/429/取消**：并发 OpenAI 客户端必须有序。
8. **模型元数据**：`/v1/models` 的上下文/输出上限，ChatGPT 风格客户端的上下文仪表依赖它。
9. **监控与请求日志**：没有 `/metrics`、`/api/requests`，监控页无法工作。
10. **鉴权/网络安全**：对外监听、Origin 防护，避免任意网页 unload 模型。
11. **prompt cache 统计**：多轮对话的首 token 体验；至少要解析 `RESUME` 并报告 `cached_tokens`。

### P1：0.1.0 尽量，或 0.1.x

- 结构化输出 `json_object`/`json_schema`；
- `logprobs`/`top_logprobs`/`allowed_token_ids`；
- `logit_bias`；
- `/v1/vram`；
- 多 API key；
- `return_progress`；
- `strata_min_completion_tokens`；
- 模型别名；
- `prevent_sleep`（Windows `SetThreadExecutionState`）；
- 会话文件保存/恢复；
- 专家热度/专家缓存曲线。

### P2 / 0.2.0+

- `BGEN/BT/BDONE` 批处理、`--parallel` 真正并发；
- Anthropic `/v1/messages`；
- OpenAI Responses `/v1/responses`（Codex CLI）；
- `strata_prefix` 共享前缀 API；
- conversation cache 视图/磁盘会话；
- `.strata` 引擎（`strata-q4-lite`）；
- GPU 视觉；
- MCP（如需要）。

### 明确不做

- 图像生成；
- 多机/多节点/副本路由；
- 用户账户/云端同步/分享链接；
- MCP 工具执行（0.1.0 网页隐藏）。

---

## 5. 0.1.0 采纳范围（冻结）

### 5.1 做

**HTTP/API**

- `/v1/chat/completions`：文本、图片、工具、思考、stop、采样、流式/非流式、usage/timings、取消。
- `/v1/completions` + `/completion`（字符串 prompt；数组 0.2.0）。
- `/v1/models`、`/v1/models/{id}`、`/models`。
- `/health`、`/props`、`/slots`、`/status`、`/v1/status`。
- `/metrics`、`/metrics/prometheus`、`/api/requests`。
- `/load`、`/unload`、`/v1/load`、`/v1/unload`。
- `/settings`（内存 + `state/settings.json`）。
- `/`、`/monitor`、`/web/*`、`/fonts/*`、`/locales/*`（静态网页）。

**服务器**

- 引擎 supervisor：启动、READY、INFO、崩溃重启、crash-loop、unload/load、draining。
- 单请求队列（上限 64，超时 300s），429/503/`Retry-After`。
- 请求日志环形缓冲 100 条，截断 256 KiB。
- NVML/GlobalMemoryStatusEx/GetSystemTimes 采样，1s 一次，60 点历史。
- 鉴权：Bearer + `x-api-key`；非回环必须 key（可 `--allow-no-key` 显式关闭）。
- CORS 默认关闭；Host 白名单；`/load` `/unload` `/settings` 的 Origin/own-page 防护。
- 静态文件 CSP、nosniff、no-referrer。

**Web**

- 对话页：改编上游 `web/`，保留 Chat/Monitor/About，移除 Images/Experts/MCP；补 ChatGPT 风格功能（见 `WEBUI.md`）。
- 监控页：改编上游 `monitor.html`，适配本项目 `/v1/status` + `/api/requests`。
- 中文/英文；暗/亮主题；离线资源。

### 5.2 不做（0.1.0）

- `BGEN/BT/BDONE` 批处理；`--parallel` 只透传，Rust 侧串行。
- Anthropic/Responses。
- MCP、图像生成、专家热度。
- `.strata`（0.2.0）。
- GPU 视觉（CPU 优先；`--gpu` 留给 0.2.0 实测）。
- 多 key 限制、副本、split、多机。

---

## 6. Rust 模块设计

### 6.1 先修正协议层（当前代码是错的）

真实引擎协议（来自 `server.py` 与 `terminal/tools/*mock_engine.py`）：

```text
启动:
  INFO version=0.1.77 kv=int8 ...
  READY <max_context> [stop] [hold] [holdb] ...

文本:
  -> GEN <max_new> [key=value ...] <id,id,...>        # id 用逗号分隔，不是空格
  <- PP <read> <total> [ms] [prefill_tok_s]
  <- RESUME <n>
  <- T <id>
  <- LP <logprob> [id:logprob ...]                    # 可选，紧跟 T
  <- DONE <generated> <prompt_tokens> <prompt_ms> <decode_ms> <finish> \
          <accepted> <offered> <reused> <hits> <lookups> <ram_blobs> <file_blobs> <file_mb> \
          <prompt_read> <offloaded> [key=value ...]   # 位置参数，不是 key=value
  <- ERR <message>

图片:
  -> GENI <max_new> [key=value ...] <embeddings-file> <id,id,...>

取消/退出:
  -> STOP
  -> QUIT

控制:
  -> VRAM [<reserve_mib> [<device>]]
  <- VRAM expert_slots=... expert_cache_mib=... vram_free_mib=... [cards=...]

会话（0.2.0）:
  -> SAVE <path> / RESTORE <path>
```

当前 `shell/crates/strata-engine/src/process.rs` 写的是 `GEN 256 k=v id id`，`protocol.rs` 把 `DONE` 当 `key=value`；**两者都必须重写**，并用上游 mock engine 或真实引擎做 golden test。

### 6.2 crate 与模块

```text
shell/crates/
├─ strata-server/
│  ├─ src/main.rs                 # 组装
│  ├─ src/cli.rs                  # clap 参数
│  ├─ src/config/                 # strata.toml + strata-model.json + 优先级
│  ├─ src/state.rs                # AppState/EngineHandle/RequestLog/Metrics
│  ├─ src/http/
│  │  ├─ mod.rs                   # router
│  │  ├─ auth.rs                  # bearer/x-api-key/CORS/Host/Origin
│  │  ├─ error.rs                 # OpenAI error envelope
│  │  ├─ sse.rs                   # SSE 编码/keep-alive/include_usage
│  │  ├─ static_files.rs          # web/ + CSP
│  │  ├─ openai/chat.rs           # Chat Completions
│  │  ├─ openai/completions.rs    # legacy completions
│  │  ├─ openai/models.rs         # models/props/slots
│  │  ├─ admin.rs                 # health/status/load/unload/vram
│  │  ├─ monitor.rs               # metrics/prometheus/api-requests
│  │  └─ settings.rs              # /settings（/config 0.2.0）
│  ├─ src/engine/
│  │  ├─ supervisor.rs            # 生命周期、重启、crash-loop、drain
│  │  ├─ worker.rs                # 独占 stdin/stdout 的异步 worker
│  │  ├─ protocol.rs              # 事件/位置参数 DONE/LP
│  │  └─ client.rs                # generate() 流 + cancel
│  ├─ src/inference/
│  │  ├─ pipeline.rs              # messages → template → ids → engine → text
│  │  ├─ sampling.rs              # OpenAI → GEN keys（Qwen4 默认值）
│  │  ├─ stop.rs                  # 增量 stop 匹配
│  │  ├─ tools.rs                 # Qwen4 工具解析（流式）
│  │  ├─ reasoning.rs             # think 状态机
│  │  ├─ structured.rs            # 0.1.0 P1
│  │  └─ usage.rs                 # usage/timings
│  ├─ src/vision/                 # VisionClient + 图片规范化/临时文件
│  └─ src/observe/
│     ├─ request_log.rs           # 环形缓冲
│     ├─ metrics.rs               # totals/history/Prometheus
│     └─ hardware.rs              # NVML/RAM/CPU
├─ strata-engine/                 # 行协议客户端（被 server 使用）
├─ strata-tokenizer/              # GGUF BPE
└─ strata-chat/                   # 模板/消息/工具/思考
```

`strata-engine` 是低层协议/进程 crate；`strata-server/src/engine/` 是服务器侧的 supervisor/worker 包装，二者不重复实现解析。

### 6.3 并发模型

```text
HTTP handlers
  └─ EngineHandle::generate(req, cancel_token) -> GenerateStream
       ├─ 取得队列许可（Semaphore + 计数器；满 → 429）
       ├─ 发送 Command::Generate 到 worker
       ├─ 从 mpsc 接收 Event：Token/Progress/Resume/Done/Err
       └─ Drop 时 cancel_token.cancel()

EngineWorker（单任务）
  ├─ 独占 Child/stdin/stdout
  ├─ 写 GEN，读 T/PP/RESUME/LP/DONE/ERR
  ├─ 收到 cancel：写 STOP；无 stop 能力则 kill + restart
  ├─ 排空到 DONE，丢弃残留行
  └─ 把事件转发给当前请求；空闲时保持进程
```

关键点：

- **同一时刻只有一个 GEN**；队列在 HTTP 层排队，worker 不并发。
- SSE 流的 `Drop` 必须触发取消；否则客户端断开后引擎继续跑。
- 取消后必须等 `DONE`（或超时 kill），不能把下一条请求的 `T` 读进上一条。
- 引擎 stderr 重定向到 `logs/engine.log`，按大小轮转；`INFO`/`ERR` 同时进入请求日志。
- `READY` 超时（默认 900s，可配置）；启动期间 `/health` 返回 `loading`，chat 返回 503。
- 崩溃重启有退避；3 次/10 分钟熔断，`/health`/`/v1/status` 显示最后错误。

### 6.4 请求状态机

```text
queued → loading(engine) → reading(prompt) → generating → completed
   │           │                 │               │
   ├─ 429      ├─ 503            ├─ 断开→cancel  ├─ 断开→cancel
   └─ timeout  └─ error          └─ error        └─ error
```

每个请求记录：`id, path, model, stream, response_format, state, queued_at, started_at, first_token_at, finished_at, queue_s, load_s, first_token_s, wallclock_s, usage, timings, finish, error`。

### 6.5 与引擎参数的边界

- `strata.toml` 的 `[engine]` 转 argv 的逻辑保留；
- Rust 只“类型化”约 50 个常用参数，其余通过 `--engine-arg`/`[engine]`/`[engine.env]` 透传；
- 引擎 `INFO` 的 key 全部保留到 `/metrics.engine`，不硬编码白名单；
- 上游新增 flag 不需要改 Rust；上游删除类型化 flag 时 CI 失败。

---

## 7. 测试策略

### 7.1 协议单元测试

- 用 `terminal/tools/*mock_engine.py` 的格式做 fixture：
  - `GEN` 的 id 逗号分隔；
  - `DONE` 位置参数（至少 6 个、9 个、14 个字段三种）；
  - `LP` 行；
  - `PP`/`RESUME`；
  - `ERR`/`BADM`；
  - `READY` 带/不带 `stop`。
- 反向测试：如果 Rust 给引擎发空格分隔的 id，mock engine 必须报错。

### 7.2 Tokenizer/模板 golden

上游 `terminal/tests/data/qwen4/golden.json` 有 15 组：
`plain/system/effort_xhigh/effort_low/effort_off/thinking_false/thinking_true/tools/history_reasoning/history_reasoning_nopreserve/tool_round/tool_round_off_nothink/literal_tags_in_user/image/developer_role`。
Rust `strata-tokenizer` + `strata-chat` 必须逐 token 对齐；这是 0.1.0 的硬门禁。

### 7.3 API 契约测试

- OpenAI Python/Node SDK：非流式、流式、tools、图片、stop、取消。
- SSE 逐帧断言：role 时机、include_usage、错误帧、`[DONE]`。
- 429/503/401/404/400 的形状。
- `/metrics`/`/v1/status`/`/api/requests` 的字段快照。

### 7.4 Web UI 测试

- Playwright（构建机，不要求 Win7）：加载对话页、发送 mock/真实请求、流式渲染、停止、重新生成、附件、监控页轮询、主题、中文。
- 手动 Win7：Chrome 109 / Firefox 115 ESR 打开 `/` 与 `/monitor`，无 JS 错误、无 CDN 请求。

### 7.5 Win7

- 三个 exe + DLL 的 `dumpbin`/YY.Depends.Analyzer 零缺失；
- Win7 真机启动、加载模型、文本、视觉、卸载/加载、崩溃恢复。

---

## 8. 验收清单（0.1.0）

1. `strata-server.exe` 在 Win7 SP1 + 474.11 启动，`/health` 为 `ok`。
2. `GET /v1/models` 返回上下文/输出上限/模态；`GET /props` 返回 Qwen4 模板与 caps。
3. 文本非流式/流式 chat 正常；SSE 有 role、内容、finish_reason、usage、`[DONE]`。
4. `stream_options.include_usage` 产生独立 usage chunk。
5. tools 请求能流式返回 `tool_calls`；未声明工具不调用；`finish_reason=tool_calls`。
6. thinking 请求的 `reasoning_content` 与正文分离；关闭思考后正文正常。
7. 图片请求：`data:`/本地路径 → `strata-vision` → `GENI` → 回答与图相关；临时文件清理。
8. 客户端断开 → 引擎 `STOP` → `DONE`；队列恢复。
9. `/metrics`、`/api/requests`、`/v1/status` 有真实数据；监控页 1s 刷新。
10. `/load`/`/unload` 可用；引擎崩溃后能重启；crash-loop 返回 503。
11. 非回环监听无 key 被拒绝；CORS/Host/Origin 防护生效。
12. 对话页可新建/搜索/重命名/删除/导出会话；流式/停止/重新生成/编辑/分支可用；中文/暗色可用。
13. Win7 审计零缺失；release 最多 4 个。

---

## 9. 风险

| 风险 | 影响 | 缓解 |
|---|---|---|
| 工具解析器复杂度 | 工具客户端不可用 | 先支持 Qwen4 标准形式 + 声明名检查；用真实工具请求做 golden |
| tokenizer 与上游不一致 | 输出偏差 | `golden.json` 逐 token 对齐；`tokenizer.json` 回退 |
| SSE 取消时序 | 引擎卡死/串请求 | worker 独占 + 取消后排空 + 超时 kill |
| 35B 加载时间 | 请求 503 | 后台加载 + `/health` loading + 可配置超时 |
| NVML 在 Win7 不可用 | 监控缺数据 | 引擎 `VRAM`/`INFO` 兜底；页面显示“不可用” |
| 上游 Web UI 与后端耦合 | 改编成本 | 先实现兼容端点（`/health` `/metrics` `/v1/status` `/api/requests`），再裁剪页面 |
| Win7 浏览器旧 | 页面不可用 | 目标 Chrome 109/Firefox 115；避免 `color-mix`/`:has`/容器查询 |
| 结构输出/logprobs 延期 | API 兼容性缺口 | 在 `/v1/status` 明确 `structured_output` 能力；0.1.x 补 |

---

## 10. 与其它文档的关系

- `docs/API.md`：端点/字段/协议的权威契约。
- `docs/WEBUI.md`：对话页/监控页的详细设计。
- `docs/PLAN-0.1.0.md`：里程碑与验收。
- `docs/ARCHITECTURE.md`：进程/模块/数据流。
- `HANDOFF.md`：下一个 Agent 的执行顺序。
