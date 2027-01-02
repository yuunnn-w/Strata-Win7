# HTTP 接口

`strata-server.exe` 提供 OpenAI 兼容接口、管理与监控端点，并同源提供网页。
默认监听 `127.0.0.1:8080`，不带密钥；绑定非回环地址时必须设置（`--api-key`、`[server] api_keys`
或 `api_key_env`）。鉴权用 `Authorization: Bearer <key>` 或 `x-api-key: <key>`。

## 1. 端点

| 端点 | 方法 | 说明 |
|---|---|---|
| `/v1/chat/completions` | POST | 对话补全，流式与非流式 |
| `/v1/completions` | POST | 文本补全 |
| `/v1/models` | GET | 模型列表与别名 |
| `/health`、`/v1/health` | GET | 服务与引擎状态、图片能力 |
| `/props` | GET | 版本、上下文、显卡架构、引擎参数数量、tokenizer 信息 |
| `/v1/status` | GET | 引擎、队列、指标快照 |
| `/metrics` | GET | 监控页读的完整指标 |
| `/metrics/prometheus` | GET | Prometheus 文本格式 |
| `/slots` | GET | 单槽状态（llama.cpp 的命名） |
| `/api/requests` | GET | 请求日志（`?limit=`、`?id=`） |
| `/load`、`/unload`（另有 `/v1/load`、`/v1/unload`） | POST | 加载 / 卸载引擎 |
| `/v1/vram` | POST | 运行时调整显存预留，需要引擎以 `--vram-elastic` 启动 |
| `/settings` | GET POST | 兼容端点：每项客户端设置存在浏览器本地，所以只回 `{"shared": false}` |
| `/mcp` | GET | 兼容端点：没有 MCP 服务，返回空列表 |
| `/`、`/monitor.html`、`/web/*` | GET | 对话页、独立监控页与静态资源 |
| `/api/agent/*` | GET POST | 调参工具，见第 7 节 |

## 2. Chat Completions

`messages` 的 `role` 支持 `system` / `developer` / `user` / `assistant` / `tool`。
`content` 可以是字符串，也可以是分段数组：`{"type":"text"}`、
`{"type":"image_url","image_url":{"url":…}}`（`data:` URL、`file://` 或本地路径）。

| 字段 | 说明 |
|---|---|
| `model` | 模型名或别名，不匹配返回 404 |
| `stream` | 用 SSE |
| `stream_options.include_usage` | 最后一个 chunk 带 usage |
| `max_tokens` / `max_completion_tokens` | 输出上限；不给就用剩余上下文（最多 8192） |
| `temperature` | `<= 0` 按贪心处理 |
| `top_p` / `top_k` / `min_p` | `top_k` 为 0 或大于 64 时按 64 |
| `presence_penalty` / `frequency_penalty` / `repetition_penalty` | 出现任一个时自动带 `penalty_last_n=64`，可显式覆盖 |
| `seed` | 大于 0 才发给引擎 |
| `stop` | 字符串或数组；匹配在服务器端做 |
| `tools` / `tool_choice` | OpenAI function 工具；`tool_choice="none"` 时不发工具 |
| `reasoning_effort` | `xhigh` / `high` / `low` / `off`，默认 `high` |
| `enable_thinking` | 与 `reasoning_effort` 同时给出且矛盾时返回 400 |
| `preserve_thinking` | 历史里的思考是否保留，默认 true |
| `logprobs` / `top_logprobs` / `n>1` / `response_format`（非 text） | 不支持，返回 400 `unsupported_parameter` |

未列出的字段被忽略。图片请求只用单请求路径；配置了 `parallel > 1` 时，服务器会等已有批处理请求结束、
暂停后续文本，独占执行图片，完成后恢复批处理。四档交付配置都是单流，不会发生这种切换。

非流式响应：

```json
{
  "id": "chatcmpl-…",
  "object": "chat.completion",
  "created": 1796760000,
  "model": "qwen4-35b-a3b",
  "choices": [{
    "index": 0,
    "message": {
      "role": "assistant",
      "content": "…",
      "reasoning_content": "…",
      "tool_calls": [{"id": "call_0", "type": "function",
                      "function": {"name": "get_weather", "arguments": "{\"city\":\"Paris\"}"}}]
    },
    "finish_reason": "stop"
  }],
  "usage": {"prompt_tokens": 128, "completion_tokens": 64, "total_tokens": 192,
            "prompt_tokens_details": {"cached_tokens": 0}}
}
```

`finish_reason` 取 `stop`、`length`、`tool_calls`。

流式：先 `delta.role`，然后 `delta.reasoning_content` 与 `delta.content` 分开增量发送；
工具调用的 `arguments` 在该调用完整解析后一次性发出；最后是带 `finish_reason` 的 chunk，
`include_usage` 时再跟一个只有 `usage` 的 chunk，然后 `data: [DONE]`。
客户端断开时服务器向引擎发 `STOP` 并把输出排空到 `DONE`。

错误体与 OpenAI 一致：

```json
{"error": {"message": "…", "type": "invalid_request_error", "param": null, "code": null}}
```

状态码：401 鉴权、404 模型不存在、400 参数或模板错误、429 队列已满、503 引擎不可用、500/502 内部或引擎错误。

`/v1/completions` 接受 `prompt` 字符串，采样与流式字段同上，返回 `text_completion`。

## 3. 元数据

`GET /v1/models`：

```json
{"object": "list", "data": [{"id": "qwen4-35b-a3b", "object": "model", "created": 0, "owned_by": "strata-win7"}]}
```

`GET /props`：`model_name`、`model_dir`、`context`、`server_version`、`strata_version`、`cuda`、`arch`、
`thinking`、`vision`、`config`、`engine_args`、`tokenizer{pre,vocab,eos}`。

`GET /health`：

```json
{
  "status": "ok",
  "model": "qwen4-35b-a3b",
  "family": "qwen4",
  "images": true,
  "image_generation": false,
  "thinking": true,
  "engine": {"mode": "gguf", "state": "ready", "ready": true, "context": 262144,
             "queue_depth": 0, "version": "0.2.49", "last_error": null, "gen": 1,
             "expert_slots": 4801, "experts": 10240, "expert_cache_mib": 5865,
             "vram_free_mib": 1147, "spec": 8, "mtp_max": 8, "lookup": 3},
  "vision": {"enabled": true, "reader": "cpu", "mmproj": "mmproj-BF16.gguf", "gpu": false},
  "uptime_s": 42
}
```

`engine.state` 取 `unloaded` / `loading` / `ready` / `failed` / `restarting`。
`expert_slots` 等字段来自引擎的 `INFO` 行，引擎没报告时为 null。

## 4. 监控

`GET /metrics` 的顶层键：`time`、`engine`、`live`、`requests`、`requests_kept`、`totals`、
`hardware`、`hardware_static`、`history`、`conversation_cache`、`metrics`。

- `engine`：模型名、`max_context`、`images`、引擎版本、`state`、`kind`，加上 `INFO` 里的事实
  （`expert_slots`、`experts`、`expert_cache_mib`、`vram_free_mib`、`spec`、`mtp_max`、`lookup`）。
  注意 `INFO.spec` 是草稿上限，实际生效的验证窗口看 `mtp_max`。
  `gen` 每启动一次引擎加一，页面用它判断“上一次请求的上下文是不是现在这个引擎”。
- `live`：`state`（`starting` / `reading` / `generating` / `idle` / `unloaded`）、`phase`、`queued`、
  `prompt_tokens` / `prompt_read` / `prompt_total`（来自 `PP`）、`reused`（来自 `RESUME`）、
  `generated` / `max_tokens` / `tok_s` / `tok_s_mean` / `prefill_tok_s_mean` / `elapsed_s`。
  不在生成中时这些是 null。
- `hardware`：一次 `nvidia-smi` 采样（利用率、显存、温度、功耗与上限、PCIe 代数与宽度，
  以及 `nvidia-smi dmon` 的 `rx` / `tx` MB/s）加上 sysinfo 的 CPU 与内存。
  读不到 GPU 时 `hardware_static.gpu_note` 说明原因，页面对应卡片显示 `—`。
- `history`：与 `hardware` / `live` 同名键的时间序列，供页面画曲线。
- `conversation_cache`：引擎的会话缓存。`enabled` / `slots` / `budget_mib` 来自引擎的 `INFO`；
  `parked`（当前缓存会话数）、`bytes`（占用字节）、`parks` / `restores` / `evictions`、
  `last_event` / `last_tokens` / `last_at` 与 `refused` / `refused_total` / `last_refused`
  来自引擎日志里的 `conversation cache:` 行，引擎重启后重新计数。`requests` / `requests_reused` /
  `reused_tokens` / `last_prompt` / `last_reused` 是服务器的请求统计。
  `/metrics/prometheus` 同时输出 `strata:conversation_cache_{parked,parks_total,restores_total,evictions_total,refused_total}`。

`GET /api/requests?limit=N` 返回 `{loaded, auto_load, requests:[…]}`，`?id=` 取单条。
每条含 `id`、`path`、`model`、`state`、`started_at`、`wallclock_s`、`usage`、`timings`
（`predicted_n` / `predicted_ms` / `predicted_per_second` / `prompt_*`）、`finish_reason`、`error`、
`input`、`output`、`reasoning`。`input` 是实际送进引擎的渲染后文本，调参与排错时可以直接对照。

`POST /load` 会等引擎到 `READY`；`POST /unload` 发 `QUIT` 并释放显存。

## 5. 引擎行协议

服务器与引擎之间是 stdin/stdout 行协议，调试和二次开发时会用到：

```text
INFO <key=value …>                        启动信息
READY <max_context> [stop] [hold] [holdb] 就绪
GEN <max_new> [key=value …] <id,id,…>     文本请求
GENI <max_new> [keys] <embeddings> <ids>  图片请求（SVE1 文件）
PP <read> <total> [ms] [tok_s]            预填充进度
RESUME <n>                                复用的前缀 token 数
T <id>                                    一个 token
LP <logprob> [id:logprob …]               logprob（当前外壳未接）
DONE <generated> <prompt_tokens> <prompt_ms> <decode_ms> <finish> [位置字段] [k=v]
ERR <message>
STOP / QUIT
VRAM [<reserve_mib> [<device>]]
BGEN <slot> … / BT <slot> <id> / BDONE <slot> … / BSTOP <slot>   多槽批处理
```

`.strata` 引擎（q4lite）用同一套 `GEN` / `T` / `DONE`，图片改成 `image=<path>` 键。

## 6. 调参工具 `/api/agent/*`

服务器进程自己读写配置文件并重启引擎，供网页里的调参 Agent 或本机任何程序调用。
由 `[agent]` 节控制，与网页上的注入开关无关：

```toml
[agent]
enabled = true      # false 时所有 /api/agent/* 返回 404
# token = "…"      # 设置后这些端点要求 Authorization: Bearer <token>，否则沿用通用 API key 鉴权
```

所有响应都是 JSON，`ok` 表示请求层面是否成功。写操作（`apply` / `restart` / `rollback` / `benchmark`）
共用一把锁，第二个请求直接返回 `busy`（409）；`preview` 取读锁，会等正在进行的写操作结束。
写操作在独立任务里执行，客户端断开不会取消它，报告仍能从 `/api/agent/last_report` 取回。
写端点还要求请求的 `Host` 是回环地址，或在 `[server] allowed_hosts` 里，否则 403。

| 端点 | 说明 |
|---|---|
| `GET /api/agent/status` | `restarting`、引擎状态与 `INFO`、运行期的 ctx / parallel / vision、配置路径与 `hash`、完整指标 |
| `GET /api/agent/config` | 配置全文 `text`、路径、`hash`（apply 时作为 `expected_hash`）、解析出的 `values`、是否存在 last-good |
| `GET /api/agent/schema?q=` | 97 个可调项：`path` / `kind` / `unit` / `default` / `brief` / `zh` / `en` / `note` / `current`。可选 `?q=词` 按 path 或中文说明子串过滤；响应带 `query` 与 `total`（总白名单数） |
| `GET /api/agent/performance` | 最近请求、累计值、`live` |
| `GET /api/agent/log?max_lines=N` | 引擎日志尾部（只读最后 256 KB，默认 120 行，最多 500） |
| `GET /api/agent/last_report` | 最近一次写操作的报告与 `phase`（`stopping` / `starting` / `rolling_back`） |
| `POST /api/agent/preview` | `{"changes":[{"path":"engine.spec","value":6}]}`：行级 diff、校验错误、最终 argv，无副作用 |
| `POST /api/agent/apply` | 同上再加 `expected_hash`：按新配置重启并通过健康门，成功才写盘 |
| `POST /api/agent/restart` | 重新读配置文件后重启（健康门最多 300 秒） |
| `POST /api/agent/rollback` | 恢复最近一次成功 apply 之前的备份并重启 |
| `POST /api/agent/benchmark` | `{"runs":2,"max_output_tokens":128}`：真实 chat 路径测速，先做一次 16 token 预热 |

`apply` 的顺序是：校验 → 用新配置在内存里重启 → 健康门（`READY` 加一个 token 的冒烟请求）→
通过后备份原文件、temp+rename 原子写入、更新 `*.last-good`。失败只把运行期恢复成原配置并重启，
磁盘从未改动。返回里看 `applied` / `rolled_back` / `fatal` / `error` / `engine_log` / `diff` / `backup` / `hash`。

回退也失败时 `fatal: true`：引擎进入失败态，服务和页面仍然在线，磁盘是原配置；
之后 `POST /load` 或 `/api/agent/restart` 会清除失败闩锁。

错误码（响应里的 `code`）：`invalid_argument`（400）、`invalid_config`、`stale_config`
（`expected_hash` 与当前文件不符，报告里带 `current_hash`）、`busy`（409）、`forbidden`（403）、
`no_config` / `no_backup`、`fatal`（500）。

可改的键共 97 项（完整机器可读列表与每项 `zh`/`note` 用 `GET /api/agent/schema` 获取）：

```text
engine（投机与草稿）：  spec draft draft_conf draft_cap draft_tap draft_fallback draft_rule draft_mtp_spec draft_mtp_min_p spec_min_p mtp_max_t mtp_hnorm suffix_draft lookup_chain lookup_chain_min lookup_max_t spec_long_ctx
engine（并发/KV/显存）： parallel max_context kv kv_resident kv_grow vram_reserve_mib vram_elastic vram_segment_mib ram_keep_gib
engine（专家/CPU/内存）：expert_cache ple_io expert_cache_per_layer pcie_frac cpu_experts adapt_min_gain adapt_swaps adapt_every adapt_async pool_workers pool_tasks pool_affinity host_core
engine（预填充）：     prefill prefill_head_alias
engine（会话与落盘）：  conversation_cache_mib conversation_cache_slots conversation_cache_min_tokens conversation_cache_min_free_mib conversation_cache_park_gain conversation_cache_rewind_keep conversation_cache_swap_block_mib conversation_spill_mib conversation_spill_persist conversation_spill_idle_s session_min_free_mib session_save_reclaim prompt_cache prompt_cache_every prompt_cache_tail prompt_cache_spread short_read
engine（环境变量，键前缀 env.）：engine.env.STRATA_ADAPT_FETCH engine.env.STRATA_PF_GEMM_W8A8 engine.env.STRATA_PF_W8A8_CACHE engine.env.STRATA_RTX30_Q4 engine.env.STRATA_KQP_CUDA engine.env.STRATA_KQP_CUDA_EXACT engine.env.STRATA_KQP_PARALLEL engine.env.STRATA_DEFAULTS engine.env.STRATA_ADAPT_PROMPT_WARM engine.env.STRATA_PF_ALIAS engine.env.STRATA_UNIFIED_STARTUP engine.env.STRATA_RTX30_Q4_EXACT engine.env.STRATA_KQP_CUDA_FAST engine.env.STRATA_KV_AUTO_RESIDENT engine.env.STRATA_RESIDENT_HEADROOM_GIB engine.env.STRATA_PREFILL_CPU_SHARE engine.env.STRATA_NATIVE_DENSE_ARENA engine.env.STRATA_Q8_PACKED engine.env.STRATA_SPEC_COST
vision 与 engine.vision：vision.enabled vision.gpu vision.threads vision.max_tokens engine.vision
```

约定与范围：`engine.env.*` 是引擎环境变量，键里的 `env.` 前缀保留，值**必须是字符串**（如 `"1"`、`"0"`、`"026"`），
服务器写成 `[engine]` 下的 `env.STRATA_X = "1"`，TOML 解析进 `[engine.env]`。`bool` 项都是引擎无参开关（或 `vision`
布尔项），`true` 开启、`false` 关闭。枚举范围：`kv` 为 `int8` / `fp16` / `fp8` / `q4_0` / `k8v4`，`draft` 为 `dflash2` / `auto` / `mtp`（`mtp` 需另配
`--mtp` 目录，DFlash2 档默认未配），`ple_io` 为 `direct` / `mmap` / `ram` / `anon`（后三个会大量占内存），
`parallel` 1–4，`spec` 2–16，`max_context` 4096–1048576。数值范围与默认值以 `/api/agent/schema` 各项 `kind` / `default` 为准。
模型路径、草稿/pack 路径、`extra_args`、引擎程序、端口、密钥、网页目录都不在白名单里。

备份放在配置目录的 `.agent-backups/`（文件名带毫秒时间戳，只留最近 20 个）。
`*.last-good` 只在启动成功后写，用于崩溃后的兜底。

开发期要验证回退分支：设置环境变量 `STRATA_AGENT_TEST_HOOKS=1` 后 `apply` 才接受
`simulate_failure` 与 `simulate_rollback_failure`，分别让健康门和回退启动失败；不设时这两个字段被忽略。
