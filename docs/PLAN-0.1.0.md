# Strata-Win7 0.1.0 实施方案（GGUF + 视觉 + 网页，多文件）

版本：0.4（服务器/网页补齐稿）  
日期：2026-12-08  
范围：0.1.0 = **GGUF 推理 + 视觉 + OpenAI 兼容服务 + 对话/监控网页**；0.2.0 = **Strata 官方 `.strata` 格式**。  
目标硬件：Windows 7 SP1 x64 + NVIDIA RTX A4000 16GB（sm_86），开发验证卡 RTX 3060 12GB。  
引擎：CUDA 11.4 + MSVC 14.29 + C++17；Rust 外壳用最新 stable / nightly。  
配套文档：[SERVER_PARITY.md](SERVER_PARITY.md)（与上游服务器对照）、[WEBUI.md](WEBUI.md)（对话/监控页）、[API.md](API.md)（权威契约）。

---

## 1. 版本目标与边界

### 1.1 0.1.0（本次实施）

必须做到：

1. **GGUF 路径**：`strata` 引擎，`-DSTRATA_GEOMETRY=q4_lite`；Qwen4-35B-A3B 的 GGUF（Unsloth UD / ISTA GSQ-RCO）经转换后推理。
2. **多文件交付**：`strata-server.exe` + `strata-engine.exe` + `strata-vision.exe` + `web/` + CUDA DLL；用户解压即用。不再做单文件 bundle/自解压。
3. **视觉支持**：`strata-vision` 图像编码器 + 引擎 `--vision`/`GENI`；OpenAI `image_url`（base64/data URL/本地文件）输入。
4. **OpenAI API**：`/v1/chat/completions`（流式/非流式）、`/v1/completions`、`/v1/models`、`/health`、`/props`、`/slots`、`/status`、`/metrics`、`/metrics/prometheus`、`/api/requests`、`/load`、`/unload`；tools、thinking、stop、sampling、usage、图片；SSE 契约按 `docs/API.md` §2.4。
5. **浏览器 UI**：`/` 对话页（ChatGPT 风格）+ `/monitor` 监控页；改编上游 MIT 网页，离线可用，支持中文/英文、暗/亮、流式、停止、重新生成、编辑、分支、附件、思考/工具展示、请求详情。
6. **引擎参数全量暴露**：175 个 `--flag` 都能从 Rust 侧到达引擎；常用参数类型化，其余透传/配置/环境变量。
7. **关键功能保留**：expert cache、KV 格式/上下文、MTP/DFlash2、PLE、批处理/槽位（0.2.0 真正并发）、多 GPU（透传）、RoPE/YaRN、控制向量、Loop、调试/统计。
8. **Win7 兼容**：VC-LTL5 + YY-Thunks；CPU Sets 回退；CUDA 11.4 DLL；474.11 驱动。
9. **可观测性**：请求日志环形缓冲 100 条、NVML/RAM/CPU 采样、Prometheus、监控页。
10. **CI/发布**：周更上游漂移熔断；release 带 Strata 版本号；最多保留 4 个 release；发布包含 `web/`。

不做（0.2.0 或以后）：

- `.strata` Compact/Balanced/Ultra + `strata-q4-lite`。
- 单进程 C ABI 嵌入。
- Anthropic API、Responses API、MCP、图像生成。
- 多机/多节点。

### 1.2 0.2.0（后续）

- 增加 `strata-q4-lite` 引擎与 `.strata` 官方包；
- 多文件包内同时提供 `strata-engine.exe`（GGUF）和 `strata-q4-lite.exe`（`.strata`），按模型格式选择；
- 视觉在 `.strata` 引擎上使用 `strata-vision` + `--vision`/`GENI`；
- A4000 16GB 上 Compact 默认。

---

## 2. 结论

1. **多文件交付**：用户接受多 exe 后，直接复用上游 `strata`/`strata-vision` 构建，不再维护单文件自解压、payload 格式、解压缓存和 AV 兼容层。发布物是 zip/folder，包含引擎、视觉、Rust Server、`web/`、CUDA DLL。
2. **Rust 外壳仍通过 `--serve` 行协议驱动引擎**，这是补丁项目最小侵入的边界。
3. **视觉是 0.1.0 的正式功能**，不是可选演示：`strata-vision` 常驻、`ENC` 协议、SVE1 嵌入、引擎 `GENI`、OpenAI 图片消息全链路。
4. **参数全量暴露用“注册表 + 透传”**，不手写 175 个 clap 字段。
5. **0.1.0 的引擎构建已走通**：`strata` 的 `q4_lite` 几何在 CUDA 11.4 下编译/链接成功（约 98.6 MB，`--help` 正常）。

---

## 3. 进程与组件

```text
┌──────────────────────────────────────────────────────────────┐
│                    strata-server.exe (Rust)                  │
│                                                              │
│  CLI/配置 → HTTP (axum)                                      │
│    /v1/chat/completions  /v1/completions  /v1/models         │
│    /health /props /slots /status /metrics /api/requests      │
│    /  /monitor  /web/*（静态网页）                            │
│                                                              │
│  Tokenizer (GGUF BPE) + ChatTemplate (minijinja/Qwen4)       │
│  VisionClient ── ENC ──► strata-vision.exe                  │
│  EngineSupervisor ── GEN/GENI ──► strata-engine.exe         │
└───────────────┬──────────────────────────────┬───────────────┘
                │                              │
                ▼                              ▼
┌────────────────────────────┐   ┌─────────────────────────────┐
│ strata-engine.exe (C++/CUDA)│   │ strata-vision.exe (C++)     │
│ Qwen4 MoE/GDN/QSA/MTP/DFlash│   │ mmproj-BF16.gguf, own tower │
│ --serve；--vision 时收 GENI │   │ READY / ENC / SVE1          │
└────────────────────────────┘   └─────────────────────────────┘

浏览器（Win7 Chrome 109 / Firefox 115 ESR）
  ├─ /          对话页：会话/流式/停止/重新生成/编辑/分支/附件/思考/工具
  └─ /monitor   监控页：状态/请求列表/请求详情/加载卸载
```

启动顺序：

1. Rust Server 读配置/模型目录；
2. 启动 `strata-vision.exe`（若启用视觉），等待 `READY <n_embd> own`；
3. 启动 `strata-engine.exe --serve ... --vision`，等待 `READY <ctx> stop`；
4. 开始接收 HTTP。

关闭顺序：停止 HTTP → 等待在途 → 发 `QUIT`/终止引擎 → 终止视觉 → 清理临时图片/嵌入文件。

---

## 4. 发布物（多文件）

```text
strata-win7-<version>-x64/
├─ strata-server.exe          # Rust Server
├─ strata-engine.exe          # 补丁后的 Strata 引擎（GGUF）
├─ strata-vision.exe          # 图像编码器（CPU 优先）
├─ cudart64_110.dll
├─ cublas64_11.dll
├─ cublasLt64_11.dll
├─ web/                       # 对话页 + 监控页（离线，无 CDN）
├─ mmproj-BF16.gguf           # 可选：模型目录提供，不强制随包
├─ strata-model.example.json
├─ strata.toml
├─ README-WIN7.txt
├─ LICENSE
├─ NOTICE
└─ SHA256SUMS
```

- 模型权重、`mmproj-BF16.gguf`（0.9 GB）通常放模型目录，不随发布包重复分发；发布包只带程序、网页与 CUDA DLL。
- 用户解压后直接运行 `strata-server.exe --model-dir ...`，浏览器打开 `http://127.0.0.1:8080/`。
- 可选 `strata-win7-<version>-x64.zip` 单压缩包分发；无需自解压。

---

## 5. 视觉支持（0.1.0）

### 5.1 组件与协议

`strata-vision.exe` 来自 `terminal/tools/vision`，构建目标 `strata-vision`：

```text
strata-vision --mmproj <mmproj-BF16.gguf> [--model <text.gguf>] [--gpu] [--threads N] [--max-tokens N] [--min-tokens N]
```

常驻协议：

```text
stdout 启动: READY <n_embd> own
stdin:       ENC <image path> <output path>
stdout:      OK <n_tokens> <nx> <ny> <ms>  或  ERR <message>
输出文件:    int32 'SVE1', n_tokens, nx, ny, n_embd, 然后 float32 [n_tokens][n_embd]
```

引擎：

```text
strata-engine --serve ... --vision
stdin:  GENI <max_new> [sampling keys] <embeddings-file> <id,id,...>
stdout: T/DONE/ERR 与普通 GEN 相同
```

- `ids` 里每个图片对应一个 `<|image_pad|>`（Qwen4 tokenizer 的特殊 token），按 prompt 顺序。
- `embeddings-file` 是一个或多个 `SVE1` 记录，顺序与 `<|image_pad|>` 一致。
- 引擎把图片 token 展开为 n_tokens 个图像 token；`--vision` 会分配 M-RoPE 表/reader 预留。

### 5.2 Rust 侧流程

```text
OpenAI message content:
  {"type":"text","text":"..."}
  {"type":"image_url","image_url":{"url":"data:image/png;base64,..."}}
        │
        ├─ 解析 base64 / data URL / 本地路径（可选 http(s)）
        ├─ 解码为图片文件（JPEG/PNG/BMP/GIF；WebP/TIFF 用 image crate 转换；AVIF 视支持）
        ├─ 写入临时文件 <work>/img-<id>.<ext>
        ├─ VisionClient.encode(img) → ENC → OK + SVE1 文件
        ├─ prompt 中该位置插入 <|image_pad|>
        ├─ Tokenizer 编码
        └─ EngineClient.generate_images(embeddings, ids, ...) → GENI
```

- 图片在 prompt 中的顺序必须与 `SVE1` 记录顺序一致；每个图片一个记录。
- 同一请求多图：`SVE1` 文件按顺序拼接记录；引擎按 `<|image_pad|>` 顺序消费。
- 视觉请求串行：引擎 `--vision` 的 M-RoPE 表是单请求的；Rust 侧对带图请求加全局锁（与上游 `image_solo` 一致）。
- 视觉编码器常驻，避免每张图重新加载 0.9GB mmproj；启动超时/崩溃重启。
- `--gpu` 视觉：0.1.0 先 CPU（文档实测 916MB RSS、四象限图约 1s）；GPU 版作为可选，避免与引擎抢 VRAM。
- 临时文件：`%TEMP%\StrataWin7\vision\<pid>\`；请求结束/取消后清理；限制单图大小和总像素，防止 OOM。

### 5.3 OpenAI 输入格式

支持：

```json
{
  "role": "user",
  "content": [
    {"type": "text", "text": "描述这张图"},
    {"type": "image_url", "image_url": {"url": "data:image/png;base64,..."}}
  ]
}
```

也支持 `image_url.url` 为本地文件路径（`file://` 可选）或 http(s) URL（0.1.0 可先禁用远程 URL，避免 SSRF；`--allow-remote-images` 开启）。

### 5.4 健康与能力

- `/health` / `/props` 增加：

```json
{
  "vision": {
    "enabled": true,
    "reader": "strata-vision",
    "mmproj": "mmproj-BF16.gguf",
    "gpu": false,
    "max_tokens": 300
  }
}
```

- 引擎 `INFO` 行含 `images=1`；Rust 侧据此决定是否接受图片。
- 无 mmproj/视觉未启用时，带图请求返回 400，错误信息明确。

### 5.5 视觉构建

```powershell
cmake -S terminal/tools/vision -B build-vision -G Ninja `
  -DCMAKE_BUILD_TYPE=Release -DSTRATA_PORTABLE=OFF
cmake --build build-vision --target strata-vision -j 8
```

Win7 同样注入 VC-LTL5/YY-Thunks；先做 CPU 版，`--gpu` 另测。

---

## 6. 引擎参数全量暴露

### 6.1 现状

`strata --help` 当前有 **175 个 `--flag`**，另有大量 `STRATA_*` 环境变量。

### 6.2 三层入口

1. **类型化常用参数（约 50 个）**：模型、上下文/KV、expert cache、MTP/DFlash2、GPU、服务、视觉。
2. **全量透传**：

```text
--engine-arg <ARG>        可重复
--engine-args "<STRING>"  原样追加
--engine-env KEY=VALUE    可重复
--engine-env-file <FILE>
```

3. **`strata.toml` 的 `[engine]` 表 + `[engine.env]`**；未知 key 透传；CLI > env > 配置 > 引擎默认。

示例：

```powershell
strata-server.exe --model-dir D:\models\qwen4 `
  --engine-arg --expert-cache --engine-arg 12000 `
  --engine-arg --no-prefill-borrow `
  --engine-env STRATA_SPEC_COST=1
```

### 6.3 默认配置文件 `strata.toml`

项目根目录提供 `strata.toml`，`strata-server.exe` **默认自动读取**，不需要每次填参数。

搜索顺序：

1. `--config <path>` 指定的文件；
2. 当前工作目录的 `strata.toml`；
3. exe 同目录的 `strata.toml`；
4. 都没有则只用 CLI/默认值。

`--no-config` 完全跳过配置文件。

配置分节：

```toml
[server]
host = "127.0.0.1"
port = 8080
# api_key_env = "STRATA_API_KEY"

[model]
name = "qwen4-35b-a3b"
dir = "models/Qwen4-35B-A3B"

[engine]
exe = "strata-engine.exe"
pack = "pack"
native = "qwen4-35b-a3b-trunk40.gguf"
ple_gguf = "..."
expert_profile = "expert-profile.bin"
expert_cache = "auto"
prefill = 4096
max_context = 32768
kv = "int8"
spec = 2
no_prefill_borrow = true
extra_args = ["--lookup-chain", "4"]

[engine.env]
STRATA_SPEC_COST = "1"

[vision]
enabled = true
exe = "strata-vision.exe"
mmproj = "mmproj-BF16.gguf"
gpu = false
max_tokens = 300
threads = 8
```

规则：

- `[engine]` 中除 `exe`/`env`/`extra_args` 外的 key 都转成引擎 flag：`snake_case` → `--kebab-case`；`true` → 只加 flag；`false` → 不加；数组 → 逗号连接。
- `extra_args` 原样追加，处理特殊/新参数。
- `[engine.env]` 全量注入子进程环境变量。
- 相对路径相对于 `strata.toml` 所在目录解析。
- 优先级：**CLI > 环境变量 > strata.toml > 内置默认**。
- `package.ps1` 会把根目录 `strata.toml` 复制进发布包，用户解压后只需改模型路径即可。
- 根目录 `strata.toml` 不含密钥；`api_key_env` 只写环境变量名。

### 6.4 注册表与帮助

构建时 `tools/engine_params.py` 从 `strata --help` 生成 `engine_params.json`；提供：

```text
strata-server --list-engine-params [--json]
strata-server --print-engine-help
strata-server --print-effective-args
strata-server --dry-run
```

CI 检查：新增 flag 未分类 warning（透传仍可用）；类型化 flag 被上游删除则失败。

### 6.4 关键功能保留

| 功能 | 参数/机制 |
|---|---|
| Expert cache | `--expert-cache`、`--expert-cache-per-layer`、`--expert-profile`、`--vram-elastic` |
| 上下文/KV | `--max-context`、`--kv fp16/int8/fp8/k8v4/q4_0`、`--kv-resident`、`--kv-grow` |
| Prompt/会话缓存 | `--prompt-cache*`、`--conversation-cache-*`、`--session-*` |
| MTP | `--mtp`、`--spec`、`--spec-min-p`、`--spec-follow` |
| DFlash2 | `--draft dflash2`、`--draft-model`、`--draft-tap block-input`、`--draft-conf` |
| PLE/engram | `--ple-gguf`、`--ple-io`、`--ple-row-cache`、`--ple-inflight` |
| 批处理/槽位 | `--batch`/`--parallel`、`--batch-groups`、`--batch-mtp` |
| 多 GPU | `--gpu`、`--layer-split`、`--pipeline-windows`、`--peer-*` |
| RoPE/YaRN/控制向量 | `--rope-*`、`--yarn-*`、`--control-vector*`、`--cvec-*` |
| Loop | `--loop-adapter`、`--loop-passes`、`--loop-coda` |
| 视觉 | `--vision`、`--vision-reserve-mib`；`strata-vision` 参数 |
| 调试/统计 | `--stats`、`--stage-timing`、`--dump-*`、`--calibrate` |

0.1.0 的 Rust Server 先做串行请求；`--parallel` 参数可透传，但批处理协议在 0.2.0 完善。

---

## 7. Rust Server 功能

### 7.1 端点

| 端点 | 0.1.0 |
|---|---|
| `GET /health`、`/api/health` | 是（含 vision/加载/队列状态） |
| `GET /v1/models`、`/v1/models/{id}`、`/models` | 是（上下文/输出上限/模态/别名） |
| `POST /v1/chat/completions` | 是（文本 + 图片 + 工具 + 思考，流式/非流式） |
| `POST /v1/completions`、`/completion` | 是（文本） |
| `GET /props` | 是（默认采样/模板/caps/模态） |
| `GET /slots` | 是（单槽上下文占用） |
| `GET /status`、`/v1/status` | 是 |
| `GET /metrics`、`/metrics/prometheus` | 是 |
| `GET /api/requests` | 是（最近 100 条，`?id=` 详情） |
| `POST /load`、`/unload`、`/v1/load`、`/v1/unload` | 是 |
| `GET/POST /settings` | 是（共享采样默认值） |
| `POST /v1/vram` | P1 |
| `/v1/messages`、`/v1/responses` | 0.2.0 可选 |
| `GET /`、`/monitor`、`/web/*`、`/fonts/*`、`/locales/*` | 是（对话页/监控页） |

### 7.2 请求管线

```text
messages → chat template（GGUF/内置）→ tokenizer → GEN/GENI
        → T/LP/RESUME/PP/DONE → detokenizer → 工具/思考解析 → SSE/JSON
```

- Tokenizer：GGUF `tokenizer.ggml.*`，byte-level BPE + Qwen2 pre-tokenizer + 特殊 token（含 `<|image_pad|>`）；上游 `terminal/tests/data/qwen4/golden.json` 逐 token 对齐。
- Chat template：GGUF `tokenizer.chat_template` + minijinja；Qwen4 ChatML 回退；`system/developer/user/assistant/tool`、tools、thinking、图片分段。
- 采样默认值：Qwen4 thinking `temperature=1.0/top_p=0.95/top_k=20`；非 thinking `0.7/0.8/20` + `presence_penalty=1.5`；请求未给才用默认，**Rust 不硬编码覆盖**。
- 上下文：prompt + max_tokens 超过上下文时按 `fit_max_tokens` 截短 max_tokens 或 400；prompt 本身绝不截断；错误消息带 prompt/context/可用 max_tokens。
- 停止：Rust 侧增量匹配 `stop`/`stop_sequences`，UTF-8 边界安全；命中后截断并 `STOP`；`<|im_end|>` 等 EOS 由引擎处理。

### 7.3 流式、取消、队列

- SSE 契约见 `docs/API.md` §2.4：role 在第一个数据块前、include_usage 独立 chunk、keep-alive、错误帧 + `[DONE]`、`X-Accel-Buffering: no`。
- 引擎 worker 独占 stdin/stdout；同一时刻一个 `GEN`；HTTP 层排队。
- 取消：`Drop`/`AbortController` → `STOP`；无 `stop` 能力 → kill + restart；排空到 `DONE`，丢弃残留行；超时 30s。
- 队列：默认上限 64；满载 429 `admission_full`；排队超时 300s `queue_wait_timeout`；draining 503。
- 引擎生命周期：后台加载；`/health` loading；启动超时 900s；崩溃重启；3 次/10 分钟 crash-loop 熔断。

### 7.4 工具、思考、结构化、logprobs

- 工具：Qwen4 `<tool_call><function=...><parameter=...>`；声明名检查；流式 `tool_start/tool_args/tool_call`；`finish_reason=tool_calls`；历史 tool 结果按 `tool_call_id`。
- 思考：`reasoning_content`；`reasoning_effort` 映射 `off/low/high/xhigh`（`medium`→`high`，`max`→`xhigh`）；`chat_template_kwargs.enable_thinking`；历史思考默认保留。
- 结构化输出（P1）：`json_object`/`json_schema`；prompt+validate；502 `structured_output_failed`；流式缓冲；与 tools 组合 400。
- logprobs/logit_bias（P1）：解析 `LP` 行；`allowed_token_ids`；`logit_bias=` 仅在引擎 `INFO logit_bias=1` 时启用。
- 0.1.0 不做：思考预算/循环恢复、MCP、Anthropic/Responses、图像生成。

### 7.5 可观测性与网页

- `/metrics` JSON + `/metrics/prometheus`：请求、tokens、吞吐、专家缓存、硬件、最近请求；字段与上游网页兼容（见 `docs/SERVER_PARITY.md` §2.11）。
- 请求日志：环形缓冲 100 条；记录 input/output/reasoning/response（截断 256 KiB）、usage、timings、finish、error；监控页消费。
- 硬件采样：NVML（`nvml.dll`）读显存/利用率/温度/功耗/PCIe；`GlobalMemoryStatusEx` 读 RAM；`GetSystemTimes` 读 CPU；NVML 不可用用引擎 `VRAM`/`INFO` 兜底。
- 网页：`/` 对话页 + `/monitor` 监控页；改编上游 MIT `web/`，移除 Images/Experts/MCP；补 ChatGPT 风格功能（编辑用户消息、分支、置顶、工具实验室、请求详情、上下文仪表）。详见 `docs/WEBUI.md`。
- 静态资源：`web/` 与 exe 同级；`--web-dir` 覆盖；CSP/nosniff/no-referrer。

### 7.6 模型目录

```text
model-dir/
├─ strata-model.json
├─ *.gguf（trunk / PLE / mmproj）
├─ pack/
├─ expert-profile.bin
└─ tokenizer.json（可选回退）
```

`strata-model.json` 的 `vision` 段：

```json
{
  "vision": {
    "exe": "strata-vision.exe",
    "mmproj": "mmproj-BF16.gguf",
    "model": "qwen4-35b-a3b-trunk40.gguf",
    "gpu": false,
    "max_tokens": 300,
    "threads": 8
  }
}
```

---

## 8. 构建与打包

### 8.1 构建链

```text
engine:  CUDA 11.4.2 + MSVC 14.29 + CMake 4.4 + Ninja
         strata 目标，STRATA_GEOMETRY=q4_lite，C++17，sm_86
vision:  terminal/tools/vision，strata-vision（CPU 版）
shell:   Rust stable；Win7 用 nightly + build-std + VC-LTL5 + YY-Thunks
web:     静态文件，无需构建；从上游 web/ 改编并提交到 web/
```

### 8.2 步骤

```powershell
.\tools\build-engine.ps1 -Configuration Release
.\tools\build-vision.ps1
.\tools\build-shell.ps1
.\tools\package.ps1 -EngineBuild build\engine -VisionBuild build\vision -ShellExe shell\target\release\strata-server.exe -Out dist
```

`package.ps1` 生成多文件目录 + zip + `SHA256SUMS`，复制 `web/`，不再做自解压。

### 8.3 发布物

见第 4 节。模型权重/mmproj 不强制随包；用户模型目录提供。网页随包，离线可用。

---

## 9. Win7 兼容

- Rust 外壳：`x86_64-win7-windows-msvc` + `-Z build-std=std,panic_abort` + VC-LTL5 + YY-Thunks。
- 引擎：`/MT` + VC-LTL5 + YY-Thunks；CPU Sets 三个 Win10 API 需回退（M2）。
- 视觉：C++，同样 VC-LTL5/YY-Thunks；CPU 版不引入 CUDA 依赖；`--gpu` 版另测。
- CUDA DLL：cudart/cublas/cublasLt 随包；导入仅 KERNEL32（已见）。
- 驱动：474.11；A4000 需核对 INF；3060 已验证。
- 审计：对 `strata-server.exe`、`strata-engine.exe`、`strata-vision.exe`、CUDA DLL 分别跑 YY.Depends.Analyzer；外层不打包，审计直接。

---

## 10. CI/CD

- `ci.yml`：patch-check、build-engine（q4_lite）、build-vision、build-shell、Web/API 测试、Win7 audit、package（多文件 zip + web/）。
- `weekly.yml`：上游漂移熔断；无变化则构建/审计/按需发布。
- `resume.yml`：本地更新后恢复。
- `release.yml`：发布 zip + SHA256；最多 4 个 release。
- 测试：
  - 引擎 `strata-device --list-devices`、`strata --help`；
  - 视觉 `strata-vision --help`、`READY`、`ENC` 一张测试图；
  - Rust 协议 fixture（真实 `GEN` 逗号 id、位置参数 `DONE`、`LP`）、tokenizer/chat golden（上游 `qwen4/golden.json`）、SSE/取消/API key/图片链路；
  - Web Playwright：对话页/监控页/中文/暗色/XSS 用例；
  - Win7 VM/真机启动 + 文本 chat + 图片 chat + 流式 + 网页。

---

## 11. 0.1.0 验收标准

1. 干净 Win7 SP1 x64 + 474.11 + A4000/3060：解压后 `strata-server.exe --model-dir ...` 启动，无缺失 DLL/入口点；浏览器打开 `/` 与 `/monitor`。
2. `/health` 返回 `ready`，`vision.enabled` 正确；`/v1/models` 返回上下文/输出上限/模态；`/props` 返回 Qwen4 模板与 caps。
3. 文本：一次非流式 chat、一次流式 chat、一次 stop/tools 请求成功；SSE 含 role、finish_reason、usage、`[DONE]`；`include_usage` 独立 chunk。
4. 视觉：一次本地图片/`data:` 图片 chat 成功；返回内容与图片相关；临时文件清理。
5. 引擎参数：
   - `--list-engine-params` 列出 175 个 flag；
   - 任意 flag 可通过 `--engine-arg` 到达引擎（`--print-effective-args` 验证）；
   - 至少 50 个常用参数有类型化 CLI/配置。
6. 关键功能：expert cache、MTP、DFlash2、PLE、KV、`--parallel` 参数透传可用；prompt cache `RESUME`/`cached_tokens` 可见。
7. Win7 审计：三个 exe + DLL 零非白名单 Win8+ API（CPU Sets 修复后）。
8. 监控：`/metrics`、`/api/requests`、`/v1/status` 有真实数据；监控页 2s 刷新；请求详情可看 input/output/reasoning/usage/timings。
9. 网页：新建/搜索/重命名/删除/导出会话；流式/停止/重新生成/编辑/分支；中文/暗色；无 CDN 请求；Win7 Chrome 109/Firefox 115 可用。
10. 生命周期：`/load`/`/unload` 可用；引擎崩溃后重启；crash-loop 返回 503。
11. release 最多 4 个；zip + SHA256；包含 `web/`。

---

## 12. 0.2.0：Strata 官方格式

- `strata-q4-lite` 移植到 CUDA 11.4/C++17/Win7；
- `.strata` Compact 11.49 GB / Balanced 22.64 GB / Ultra 28.08 GB；
- PLE Q4 11.52 GB / Q8_0 21.76 GB；MTP sidecar；
- 视觉：`strata-q4-lite --vision` + `GENI`/`BGENI`；
- 多文件包同时提供 `strata-engine.exe` 和 `strata-q4-lite.exe`，按模型选择；
- A4000 16GB 默认 Compact；Balanced/Ultra 按显存；
- 0.1.0 的 GGUF 路径不回归。

---

## 13. 风险与缓解

| 风险 | 影响 | 缓解 |
|---|---|---|
| 视觉编码器与引擎抢 VRAM | 16GB 上 OOM | 0.1.0 CPU 视觉；mmproj 0.9GB 在 RAM/RSS；引擎 `--vision` 预留 |
| 视觉请求不能并发 | 吞吐低 | 图片请求串行（与上游 image_solo 一致）；文本请求继续 |
| 图片格式/大图 | 解码失败/OOM | 限制像素/字节；转 PNG；明确错误 |
| Rust tokenizer 与上游不一致 | 输出偏差 | `qwen4/golden.json` 逐 token；`tokenizer.json` 回退 |
| 引擎协议格式误读 | 引擎拒绝/挂起 | 真实 `GEN` 逗号 id、位置参数 `DONE`、`LP` 行 fixture；mock engine |
| 工具解析复杂 | 工具客户端不可用 | Qwen4 标准形式 + 声明名检查；真实工具请求 golden |
| Win7 CPU Sets 未修 | 引擎无法启动 | M2 先修；审计门禁 |
| A4000 16GB 显存不足 | OOM/offload | Compact/IQ2_S；`--expert-cache auto`；RAM/SSD PLE |
| 参数 175+ 变化 | 类型化字段过期 | 注册表 + 透传兜底 |
| 网页改编耦合 | UI 交付延期 | 先实现兼容端点；裁剪 Images/Experts/MCP；Playwright |
| Win7 浏览器旧 | 页面不可用 | 目标 Chrome 109/Firefox 115；避免 `color-mix`/`:has` |
| `strata-q4-lite` C++20 移植 | 0.2.0 延期 | 先做 compile spike；单独立项 |

---

## 14. 假设

1. 多文件交付：zip/folder 包含 Rust Server、引擎、视觉、CUDA DLL、`web/`；不再做单文件自解压。
2. 0.1.0 只支持 GGUF；`.strata` 在 0.2.0。
3. 0.1.0 视觉先 CPU 版；`--gpu` 视觉可选。
4. 图片请求串行；文本请求可继续（0.1.0 单请求串行整体，0.2 再做批处理）。
5. 模型权重与 mmproj 由用户模型目录提供，不随发布包重复分发。
6. A4000 16GB 为最终目标；3060 12GB 为开发验证；同为 sm_86。
7. 网页以 MIT 上游 `terminal/serve/web` 为基线改编；不引入 Node 运行时。
8. 0.1.0 的 OpenAI 范围是 Chat Completions + legacy completions；Anthropic/Responses 推迟。

---

## 15. 实施顺序

1. **M2**：Win7 CPU Sets 回退 + 审计归零 + Rust/视觉 Win7 构建。
2. **M3**：重写引擎协议层（逗号 id、位置参数 `DONE`、`LP`）；tokenizer/chat template；OpenAI 文本 API（SSE/tools/thinking/stop/usage/取消/队列）；真实 GGUF 模型端到端。
3. **M4**：视觉链路（`strata-vision`/ENC/SVE1/GENI + 图片 API）。
4. **M5**：生命周期（load/unload/crash-loop）、`/metrics`/`/api/requests`/`/v1/status`、鉴权/网络安全、参数注册表、打包。
5. **M6**：Web UI（对话页/监控页，改编上游 + ChatGPT 风格增强）。
6. **M7**：CI（协议/golden/Playwright/Win7）、Win7 真机、0.1.0 release。
7. **0.2.0**：`strata-q4-lite` 移植 + `.strata` + 视觉。
