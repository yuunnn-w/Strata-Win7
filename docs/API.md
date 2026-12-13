# API

`strata-server.exe` 提供 OpenAI 兼容 API、管理/监控端点和静态网页。默认监听 `127.0.0.1:8080`，无 API key；绑定非回环地址时必须设置 key（`--api-key`、`[server] api_keys` 或 `api_key_env`）。

鉴权：`Authorization: Bearer <key>` 或 `x-api-key: <key>`。

## 1. 端点

| 端点 | 方法 | 说明 |
|---|---|---|
| `/v1/chat/completions` | POST | 对话补全，流式/非流式 |
| `/v1/completions` | POST | legacy 文本补全 |
| `/v1/models` | GET | 模型列表（含别名） |
| `/health`、`/v1/health` | GET | 健康状态、引擎状态、视觉状态 |
| `/props` | GET | 模型/上下文/引擎参数数量/tokenizer 信息 |
| `/v1/status` | GET | 引擎、队列、指标快照 |
| `/slots` | GET | 单槽状态（llama.cpp 命名） |
| `/metrics` | GET | 上游兼容指标 JSON |
| `/metrics/prometheus` | GET | Prometheus 文本 |
| `/api/requests` | GET | 请求日志（`?limit=`、`?id=`） |
| `/load`、`/unload` | POST | 加载/卸载引擎 |
| `/v1/vram` | POST | 调整专家缓存预留（引擎需 `--vram-elastic`，否则 400） |
| `/settings` | GET/POST | 兼容端点（当前版本的每客户端设置保存在浏览器本地） |
| `/mcp` | GET | 兼容端点（无 MCP 服务器） |
| `/`、`/monitor.html`、`/web/*` | GET | 对话页、监控页与资源 |

## 2. Chat Completions

请求字段（未列出的字段会被忽略）：

| 字段 | 类型 | 说明 |
|---|---|---|
| `model` | string | 模型名或别名；不匹配返回 404 |
| `messages` | array | `role`：`system`/`developer`/`user`/`assistant`/`tool` |
| `stream` | bool | SSE |
| `stream_options.include_usage` | bool | 最后一个 chunk 带 usage |
| `max_tokens` / `max_completion_tokens` | int | 输出上限；默认取剩余上下文（至多 8192） |
| `temperature` | float | `<= 0` 视为贪心 |
| `top_p` | float | |
| `top_k` | int | `0` 或 `>64` 按 64 处理 |
| `min_p` | float | |
| `presence_penalty`、`frequency_penalty`、`repetition_penalty` | float | 触发时自动带 `penalty_last_n=64`（可覆盖） |
| `penalty_last_n` | int | |
| `seed` | int | `>0` 才发送 |
| `stop` | string 或 string[] | 服务器端匹配，最多 4 个更实用 |
| `tools` | array | OpenAI function 工具 |
| `tool_choice` | string/object | `none` 时不发送工具 |
| `reasoning_effort` | `xhigh`/`high`/`low`/`off` | 默认 `high`；`off` 关闭思考 |
| `enable_thinking` | bool | 与 `reasoning_effort` 冲突时返回 400 |
| `preserve_thinking` | bool | 历史思考是否保留（默认 true） |
| `logprobs`、`top_logprobs` | bool/int | 当前版本不支持；请求会得到 400 `unsupported_parameter` |
| `n` | int | 当前版本只支持 1 |
| `response_format` | object | 只支持 `{"type":"text"}`；JSON 模式未实现，返回 400 |
| `experimental_speed_projection` | bool | 未接（引擎的按请求 `cvec=0\|1` 尚未映射）；当前版本这个字段被忽略。固定启用控制向量请用 `[engine]` 参数，见 [ENGINE_PARAMS.md](ENGINE_PARAMS.md) §7 |

消息内容可以是字符串，也可以是分段数组：`{"type":"text"}`、`{"type":"image_url","image_url":{"url":...}}`。

非流式响应：

```json
{
  "id": "chatcmpl-...",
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

`finish_reason`：`stop`、`length`、`tool_calls`。

流式（SSE）：

```text
data: {"choices":[{"index":0,"delta":{"role":"assistant"},"finish_reason":null}]}
data: {"choices":[{"index":0,"delta":{"reasoning_content":"…"},"finish_reason":null}]}
data: {"choices":[{"index":0,"delta":{"content":"…"},"finish_reason":null}]}
data: {"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"call_0","type":"function","function":{"name":"…","arguments":"…"}}]},"finish_reason":null}]}
data: {"choices":[{"index":0,"delta":{},"finish_reason":"stop"}]}
data: {"choices":[],"usage":{...}}        # 仅 include_usage
data: [DONE]
```

- 思考内容以 `reasoning_content` 增量发送，与正文分开。
- 工具调用的 `arguments` 在该调用解析完成后一次性发送。
- 客户端断开连接时服务器发送 `STOP` 并排空引擎。

错误响应与 OpenAI 一致：

```json
{"error": {"message": "…", "type": "invalid_request_error", "param": null, "code": null}}
```

状态码：401 鉴权、404 模型不存在、400 参数/模板/上下文错误、429 队列满、503 引擎不可用、500/502 内部或引擎错误。

## 3. Completions

`prompt` 为字符串；`stream`、采样字段同 Chat。返回 `text_completion`。

## 4. 模型与元数据

`GET /v1/models`：

```json
{"object": "list", "data": [{"id": "qwen4-35b-a3b", "object": "model", "created": 0, "owned_by": "strata-win7"}]}
```

`GET /props`：`model_name`、`model_dir`、`context`、`server_version`、`strata_version`、`cuda`、`arch`、`thinking`、`vision`、`config`、`engine_args`、`tokenizer{pre,vocab,eos}`。

## 5. 健康与监控

`GET /health`：

```json
{
  "status": "ok",
  "model": "qwen4-35b-a3b",
  "family": "qwen4",
  "images": true,
  "image_generation": false,
  "thinking": true,
  "engine": {"mode": "gguf", "state": "ready", "ready": true, "context": 32768,
             "queue_depth": 0, "version": null, "last_error": null},
  "vision": {"enabled": true, "reader": "cpu", "mmproj": "mmproj-BF16.gguf", "gpu": false},
  "uptime_s": 42
}
```

`GET /v1/status`：`model`、`loaded`、`auto_load`、`activity{in_flight,queued}`、`engine`、`queue`、`metrics`。

`GET /metrics`：`time`、`engine`、`live`、`requests`、`requests_kept`、`totals`、`hardware`、`hardware_static`、`history`、`conversation_cache`、`metrics`。

- `engine`：`model/max_context/images/version/state/kind/gen`，加上引擎 `INFO` 行里的事实
  （`expert_slots`、`experts`、`expert_cache_mib`、`vram_free_mib`、`spec`、`mtp_max`、`lookup`）。
  `gen` 每启动一次引擎加一，页面用它判断“上一次请求的上下文属于现在这个引擎吗”。
- `live`：`state`（`starting|reading|generating|idle|unloaded`）、`phase`、`queued`、
  `prompt_tokens/prompt_read/prompt_total`（来自引擎 `PP`）、`reused`（来自 `RESUME`）、
  `generated/max_tokens/tok_s/tok_s_mean/prefill_tok_s_mean/elapsed_s`；请求不在进行时这些为 `null`。
- `hardware`：`nvidia-smi` 的一次采样（利用率、显存、温度、功耗与上限、PCIe 代数/宽度与 `dmon` 的
  `rx/tx MB/s`）与 `sysinfo` 的 CPU、内存；读不到 GPU 时 `hardware_static.gpu_note` 说明原因。
- `history`：与 `hardware`/`live` 同样的键，按时间排列的数组，供页面画走势图。
- `conversation_cache`：引擎的对话缓存（`enabled/slots/budget_mib`）与本次运行里的复用统计。

`GET /metrics/prometheus`：`llamacpp:*` 与 `strata:*` 计数器/仪表。

`GET /api/requests`：`{loaded, auto_load, requests:[...]}`；`?id=` 返回单条。每条含 `id/path/model/state/started_at/wallclock_s/usage/timings/finish_reason/error/input/output/reasoning`。

`POST /load` / `POST /unload`：加载等待 `READY`；卸载发 `QUIT` 并释放显存。

`POST /v1/vram`：body `{"reserve_mib": 512, "device": 0}`；只有以 `--vram-elastic` 启动的引擎会执行，
否则把引擎的拒绝原样返回为 400。

## 6. 引擎行协议

服务器与引擎之间的 stdin/stdout 协议（供调试与二次开发）：

```text
INFO <key=value ...>                      启动信息
READY <max_context> [stop] [hold] [holdb] 就绪
GEN <max_new> [key=value ...] <id,id,...> 文本请求
GENI <max_new> [keys] <embeddings> <ids>  图片请求（SVE1 文件）
PP <read> <total> [ms] [tok_s]            预填充进度
RESUME <n>                                复用 token 数
T <id>                                    一个 token
LP <logprob> [id:logprob ...]             logprob（请求时）
DONE <generated> <prompt_tokens> <prompt_ms> <decode_ms> <finish> [更多位置字段] [k=v]
ERR <message>
STOP / QUIT
VRAM [<reserve_mib> [<device>]]
```

`.strata` 引擎（q4-lite）使用同一套 `GEN/T/DONE`，图片改为 `image=<path>` 键；批处理协议（`BGEN/BDONE`）已用于多槽并行。

## 7. 调参工具（`/api/agent/*`）

自包含的调参工具 API：由服务器进程直接读写配置文件并重启引擎，供网页里的调参 Agent 及任何本机程序调用。
`[agent]` 配置段控制它（与网页的注入开关无关）：

```toml
[agent]
enabled = true        # false 时全部 /api/agent/* 返回 404
# token = "…"        # 可选：设置后这些端点要求 `Authorization: Bearer <token>`；未设置时走通用 API key 鉴权
```

所有端点都返回 JSON（`ok` 表示请求层面是否成功）。写操作共用一把全局互斥锁。

| 端点 | 说明 |
|---|---|
| `GET /api/agent/status` | `restarting`、引擎状态/INFO、`live`（ctx/parallel/vision）、`config`（路径、last-good 是否存在、当前值）、`metrics`（同 `/metrics` 全文） |
| `GET /api/agent/config` | 配置文件全文 `text`、路径、`values`（白名单项的当前值）、`last_good_exists` |
| `GET /api/agent/schema` | 17 个可调项的 `path/kind/unit/default/zh/en/note/current` |
| `GET /api/agent/performance` | `requests`（最近请求）、`totals`、`live` |
| `GET /api/agent/log?lines=N` | 引擎日志末尾 N 行（默认 120，≤500） |
| `GET /api/agent/last_report` | 最近一次 apply/restart/rollback 的报告与 `restarting` |
| `POST /api/agent/preview` | body `{"set": {...}}`：返回 `diff`、校验结果、`engine_argv`、`parallel/ctx`，**无副作用** |
| `POST /api/agent/apply` | body `{"set": {...}, "base_hash"?}`：校验→备份→写文件→重启（READY + 1-token 冒烟）→失败自动恢复原配置重启。返回 `applied/rolled_back/fatal/error/engine_log/diff/backup/ms` |
| `POST /api/agent/restart` | 不改配置直接重启，返回 `restarted/error` |
| `POST /api/agent/rollback` | 恢复**最近一次修改前的配置**（`.agent-backups/` 中最新备份；无备份时用 `*.last-good`）并重启 |
| `POST /api/agent/benchmark` | body `{"prompt"?, "max_tokens"?, "runs"?}`（默认 128 tokens、2 次）：真实 chat 路径测速，返回逐次 `usage` 与 `record`（decode_tok_s/prompt_ms/decode_ms/reused）及 `mean_decode_tok_s` |

可调白名单（其余一律拒绝）：`engine.{spec,draft_conf,draft,parallel,kv,kv_resident,max_context,expert_cache,prefill,ple_io,vram_reserve_mib,conversation_cache_mib,prompt_cache,vision}` 与 `vision.{enabled,gpu,threads}`。
`kv` 仅允许 `int8|fp16`，`parallel` 1–4，`spec` 2–16，`max_context` 4096–1048576（>256K 未实测）。

备份与恢复：写文件前在 `profiles/.agent-backups/` 留时间戳副本；`*.last-good` 只在**启动成功后**更新。
重启期间 `/health` 的 `engine.state = "restarting"`，请求经 spawn 锁排队，网页不掉线。
回退也失败时 `fatal: true`，引擎进入失败态，但服务与页面不死、磁盘为原配置；
显式 `/load` 或 `/api/agent/restart` 可清除熔断闩锁恢复。

测试钩子（仅开发用）：apply 额外接受 `simulate_failure` 与 `simulate_rollback_failure`，
分别跳过真实启动并让健康门/回退启动失败，用于验证回退与 fatal 分支。
