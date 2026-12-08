# Strata-Win7 架构设计

版本：0.3（服务器/网页补齐）  
日期：2026-12-08  
状态：0.1.0 实施方案见 [PLAN-0.1.0.md](PLAN-0.1.0.md)；服务器对照见 [SERVER_PARITY.md](SERVER_PARITY.md)；网页见 [WEBUI.md](WEBUI.md)

---

## 1. 结论摘要

本项目的目标是把上游 [Strata](https://github.com/Niko1221/Strata) 的 Qwen4 推理引擎，带到 **Windows 7 SP1 x64 + CUDA 11.4 + sm_86（RTX A4000 16GB 最终目标；RTX 3060 12GB 开发验证）** 上，并用 Rust 实现一个类似 `llama-server` 的 OpenAI API 服务器。0.1.0 只做 GGUF；0.2.0 做 Strata 官方 `.strata` 格式。

当前已经完成的验证：

- 上游 `v0.2.29` / engine `0.1.77`（commit `3f72fa282604d2405e00a73c928c5076bc0c0df0`）可以用 **CUDA 11.4.2 + MSVC 14.29 + C++17 + sm_86** 配置、编译并链接出 `strata.exe`；默认 `flash_next` 几何与 Qwen4 目标 `q4_lite` 几何都已构建成功。
- 在同一台机器上，`strata-device --list-devices` 正确报告 **RTX 3060、compute capability 8.6、12 GiB**。
- `strata.exe` 的静态依赖只有 `cudart64_110.dll`、`cublas64_11.dll`、`KERNEL32.dll`、`ADVAPI32.dll`；`cudart64_110.dll`、`cublas64_11.dll`、`cublasLt64_11.dll` 自身只依赖 `KERNEL32.dll`。
- DFlash2 的 CUDA 源文件最初会让 nvcc 11.4 的 `cicc` 崩溃；定位到 `df2_attn_tc_env_ok()` 中的静态局部 lambda 后，改写为普通辅助函数，**DFlash2 现已随主程序一起编译并链接成功**。
- GDN 张量核扫描使用的 `movmatrix` PTX 在 CUDA 11.4 中不可用；已用两次 warp shuffle 实现等价的 8x8 b16 转置，保留 sm_86 上的 GDN 张量核路径。
- Rust `x86_64-win7-windows-msvc` + `-Z build-std` 的 hello world 构建成功；链接 VC-LTL5 + YY-Thunks 后只导入 `KERNEL32.dll`、`ntdll.dll`、`msvcrt.dll`，YY.Depends.Analyzer 报告为空。

尚未完成的验证（进入实现阶段后的门禁）：

- Win7 真机启动与推理。
- `SetThreadSelectedCpuSets` / `GetSystemCpuSetInformation` / `GetThreadSelectedCpuSets` 的 Win7 回退（当前引擎静态导入这三个 Win10 API；Analyzer 已确认前两个的 Supported OS 为 10.0.10240）。
- YY.Depends.Analyzer 对最终二进制和 CUDA DLL 的零缺失报告。
- 真实模型权重下的端到端推理、OpenAI API 兼容性和性能。

---

## 2. 目标、非目标与约束

### 2.1 目标

1. **可执行程序**：提供 `strata-server.exe`，接收模型目录/引擎参数后启动 OpenAI 兼容 HTTP 服务，形态类似 `llama-server.exe`。
2. **Win7 原生运行**：不依赖 VxKex、不依赖 UCRT 可再发行包、不依赖 Win8+ API 的兼容性垫片；使用 VC-LTL5 + YY-Thunks + 必要源码补丁。
3. **CUDA 11.4 + sm_86**：在 CUDA 11.4 工具链上编译，针对 RTX 3060（sm_86）。
4. **Qwen4-35B-A3B**：使用 Strata 的 GGUF/推理内核路径，支持其 MoE、GDN、QSA、MTP/DFlash2 等特性。格式、量化与两条引擎路径详见 [QWEN4_SUPPORT.md](QWEN4_SUPPORT.md)。
5. **补丁项目**：上游 Strata 以固定版本依赖引入；本项目只维护补丁、兼容层、Rust 外壳、构建/CI。
6. **可维护的上游适配**：补丁尽量小、带版本保护、与新 CUDA/新 Strata 共存；上游变化时 CI 能快速失败并熔断。
7. **完善的 CI**：每周检查上游、构建、审计、发布；上游版本变化时停止自动流程，等待人工更新；最多保留 4 个 release。

### 2.2 非目标

- 不支持 Win7 32 位、Windows 8/8.1 的专门优化。
- 不支持 CUDA 11.4 以外的旧工具链；不为 Pascal/Volta 等更老架构提供发布包。
- 不重写 Strata 推理内核；不把整个引擎移植到 Rust。
- 不在第一阶段实现 Anthropic API、Responses API、图像生成、MCP 等上游 Python 服务器的全部功能；视觉（图片输入）与对话/监控网页是 0.1.0 的正式功能。
- 不把上游 Python `terminal/serve/server.py` 作为运行时依赖；网页是静态 HTML/CSS/JS，由 Rust 静态文件服务提供。

### 2.3 硬约束

| 约束 | 值 | 说明 |
|---|---|---|
| 操作系统 | Windows 7 SP1 x64 | 目标运行环境 |
| GPU | RTX 3060 12GB（开发验证）/ RTX A4000 16GB（最终目标），sm_86 | 目标硬件 |
| 驱动 | NVIDIA R470 分支，474.11 | Win7 最后可用驱动；用户已确认 |
| CUDA | 11.4.2（V11.4.120） | 与 474.11 匹配；CUDA 12+ 不能用于该驱动 |
| 主机编译器 | MSVC 14.29（VS2019 16.11） | CUDA 11.4 支持的最后一个 MSVC |
| C++ 标准（CUDA 翻译单元） | C++17 | nvcc 11.4 不支持 `-std=c++20` |
| Rust | 最新 stable + 最新 nightly（Win7 目标） | nightly 用于 `-Z build-std` |
| 上游 | Strata v0.2.29 / engine 0.1.77 | 由 `UPSTREAM.lock` 固定 |

---

## 3. 系统总览

### 3.1 进程与组件

```text
┌────────────────────────────────────────────────────────────────────┐
│                        strata-server.exe (Rust)                    │
│                                                                    │
│  CLI / 配置  ──►  EngineSupervisor  ──►  EngineClient (GEN/GENI)   │
│                        │                       │                   │
│  HTTP (axum)  ◄────────┘                       │                   │
│    /health /v1/models /v1/chat/completions      │                   │
│    /v1/completions /props /slots /status        │                   │
│    /metrics /api/requests /load /unload         │                   │
│    /  /monitor  /web/*（静态网页）               │                   │
│                                                                    │
│  Tokenizer (GGUF BPE)   ChatTemplate (minijinja / Qwen4 内置)       │
│  Tool/Thinking 解析   RequestLog/Metrics/Hardware 采样              │
│  VisionClient  ── ENC ──► strata-vision.exe                        │
└───────────────┬──────────────────────────────┬─────────────────────┘
                │ GEN/GENI                     │ ENC
                ▼                              ▼
┌──────────────────────────────────┐  ┌─────────────────────────────┐
│      strata-engine.exe (C++/CUDA)│  │  strata-vision.exe (C++)    │
│ Qwen4 MoE/GDN/QSA/MTP/DFlash2    │  │ mmproj-BF16.gguf, own tower │
│ expert cache/KV/--serve/--vision │  │ READY / ENC / SVE1          │
│ cudart/cublas/cublasLt           │  │ CPU reader (0.1.0)          │
└──────────────────────────────────┘  └─────────────────────────────┘
```

### 3.2 为什么采用“Rust 外壳 + 引擎子进程”

备选方案：

| 方案 | 优点 | 缺点 | 结论 |
|---|---|---|---|
| A. Rust Server + 引擎/视觉子进程（多文件，0.1.0 采用） | 补丁面最小；上游 `--serve`/`ENC` 协议已存在；崩溃隔离；易重启；无需自解压 | 用户需要多文件 | **采用（0.1.0）** |
| A0. 单文件 bundle（自解压） | 单文件交付 | 首次解压、体积、AV 误报；用户已明确不要求 | 不采用 |
| B. 引擎编译为静态库，Rust 通过 C ABI 调用 | 单进程；无 IPC | 上游无稳定 C ABI；需侵入式改造全局状态/CLI；上游更新易破 | 不采用 |
| C. 引擎编译为 DLL，Rust 动态加载 | 单进程；可替换引擎 | 仍需新增 C ABI；DLL 导出/生命周期复杂；崩溃拖垮服务 | 不采用 |
| D. Rust 包装上游 Python 服务器 | 功能最全 | 需要 Python 运行时；Win7 上 Python 3.12+ 不可用；体积大 | 不采用 |
| E. 直接使用上游 `strata.exe --serve`，Rust 仅做反向代理 | 最省事 | 引擎不提供 HTTP/OpenAI；仍需 tokenizer | 不成立 |

选择 A 的核心理由：**上游引擎的 `--serve` 行协议和视觉的 `ENC` 协议是现成的、稳定的、与 CUDA 版本无关的边界**。本项目的补丁只需要让引擎/视觉在 CUDA 11.4/Win7 上编译和运行，不需要修改推理逻辑或对外接口。用户已明确接受多文件交付，因此不再维护单文件自解压层。

### 3.3 请求数据流

```text
HTTP POST /v1/chat/completions
  │
  ├─ 解析 OpenAI JSON（messages、tools、temperature、max_tokens、stream…）
  ├─ 图片：解析 data:/本地路径 → strata-vision ENC → SVE1
  ├─ 选择 chat template（GGUF metadata → minijinja；缺失 → Qwen4 内置）
  │    tools / thinking / preserve_thinking / 图片占位
  ├─ 渲染 prompt 文本 → Tokenizer 编码为 token ids（含特殊 token）
  ├─ EngineSupervisor 取得单请求许可（队列/取消令牌）
  ├─ 写 stdin：GEN <max_new> [key=value ...] <id,id,...>   # 逗号分隔
  │             或 GENI <max_new> [keys] <SVE1> <id,id,...>
  ├─ 读 stdout：T <id> → Detokenizer → 工具/思考解析 → SSE chunk / 累积
  │             LP ... → logprobs（P1）
  │             PP ... → 进度（可选）
  │             RESUME <n> → cached_tokens
  │             DONE <...位置参数...> → usage/finish
  ├─ 结束：finish_reason + usage（+ include_usage 独立 chunk）+ [DONE]
  └─ 客户端断开 → STOP → 排空 DONE；无 stop → kill + restart
```

---

## 4. Rust 外壳设计

### 4.1 工作区与 crate 划分

```text
shell/
├─ Cargo.toml                 # workspace，resolver = "2"
├─ Cargo.lock                 # 锁定依赖，CI 使用 --locked
├─ rust-toolchain.toml        # stable 版本 + nightly 版本（Win7 构建）
├─ crates/
│  ├─ strata-server/          # bin：CLI、axum、路由、SSE、鉴权、静态网页
│  │  ├─ config/              # strata.toml + strata-model.json + 优先级
│  │  ├─ http/                # openai/admin/monitor/settings/static/auth/error/sse
│  │  ├─ engine/              # supervisor/worker/client/protocol
│  │  ├─ inference/           # pipeline/sampling/stop/tools/reasoning/structured/usage
│  │  ├─ vision/              # VisionClient + 图片规范化
│  │  └─ observe/             # request_log/metrics/hardware
│  ├─ strata-engine/          # 引擎行协议、进程监督、重启、取消
│  ├─ strata-tokenizer/       # GGUF 元数据、BPE、特殊 token、流式解码
│  ├─ strata-chat/            # ChatMessage、Qwen4 模板、工具调用、thinking
│  └─ strata-win7/            # Win7 运行时检测、动态 API 加载（可选）
└─ tests/                     # 跨 crate 集成测试、mock engine
```

依赖原则：

- 使用当前最新稳定版本，`Cargo.lock` 固定；CI 使用 `--locked`。
- 避免依赖需要 C++/onig/系统库的 crate（Win7 链接复杂）。tokenizer 优先纯 Rust 实现。
- 所有网络/进程/文件操作使用 `tokio`，HTTP 使用 `axum`，SSE 使用 `axum::response::sse`。
- 模板使用 `minijinja`（纯 Rust，支持 HuggingFace chat template 的常用语法）。
- 日志使用 `tracing` + `tracing-subscriber`，支持 JSON 日志和请求 ID。

### 4.2 CLI 设计

```text
strata-server.exe \
  --model-dir D:\models\Qwen4-35B-A3B \
  --engine D:\strata-win7\strata-engine.exe \
  --host 127.0.0.1 --port 8080 \
  --model-name qwen4-35b-a3b \
  --ctx 32768 --gpu 0 --kv int8 \
  --parallel 1 \
  --api-key-env STRATA_API_KEY \
  [--engine-arg --expert-cache --engine-arg auto] \
  [--log-file ...] [--verbose]
```

默认配置：

- 项目根目录提供 `strata.toml`；`strata-server.exe` 默认读取当前目录或 exe 同目录的该文件。
- `--config <path>` 指定；`--no-config` 跳过；`--print-effective-args`/`--dry-run` 可查看最终引擎 argv。
- 分节：`[server]`、`[model]`、`[engine]`、`[engine.env]`、`[vision]`；`[engine]` 的任意 key 映射为引擎 flag，未知 key 透传。
- 相对路径相对于 `strata.toml` 所在目录；CLI > 环境变量 > 配置 > 引擎默认。

模型目录约定：

```text
model-dir/
├─ strata-model.json          # 可选：引擎参数、上下文、KV、GPU、模板覆盖
├─ *.gguf                     # 原生 GGUF（trunk / PLE / MTP）
├─ pack/                      # 可选：Strata pack
├─ expert-profile.bin         # 可选：专家缓存 profile
└─ tokenizer.json             # 可选：HF tokenizer 回退
```

`strata-model.json` 示例：

```json
{
  "model_name": "qwen4-35b-a3b",
  "engine": {
    "pack": "pack",
    "native": "qwen4-35b-a3b-trunk40.gguf",
    "native_dense_gguf": "qwen4-35b-a3b-trunk40.gguf",
    "ple_gguf": "Qwen4-35B-A3B-UD-Q4_K_M-00002-of-00002.gguf",
    "expert_profile": "expert-profile.bin",
    "expert_cache": "auto",
    "prefill": 4096,
    "max_context": 32768,
    "kv": "int8",
    "spec": 2,
    "vram_reserve_mib": 512
  },
  "server": { "host": "127.0.0.1", "port": 8080 }
}
```

CLI 负责：

- 解析/合并 `strata-model.json`、环境变量、命令行（优先级：命令行 > 环境变量 > JSON > 默认）。
- 定位引擎可执行文件（默认与 `strata-server.exe` 同目录的 `strata-engine.exe`）。
- 启动引擎、等待 `READY`、失败时输出引擎日志尾部并退出。
- 优雅关闭：收到 Ctrl-C/SIGTERM 时先停止接收请求，等待在途请求，再向引擎发送退出信号/终止进程。

### 4.3 引擎监督器

`strata-engine` crate 的职责：

1. **启动**：`Command::new(engine).arg("--serve").args(engine_args)`；stdout 管道、stderr 写日志文件。
2. **就绪**：读取 `INFO` 行并记录；等待 `READY <ctx> [stop] [hold] [holdb]`；超时（默认 600s，可配置）则杀掉并报错。
3. **请求**：串行 FIFO（`--parallel 1`）。每个请求写入一行 `GEN`；从 stdout 流式读取 `T`，直到 `DONE`/`ERR`。
4. **取消**：如果 `READY` 带 `stop`，写 `STOP` 并等待 `DONE`；否则杀掉引擎并按策略重启（默认重启，保留模型加载成本）。
5. **崩溃恢复**：检测到引擎退出时，当前请求返回 502/500；后台按指数退避重启（最多 N 次），并重新等待 `READY`。
6. **健康**：`/health` 返回引擎状态、上下文长度、模型名、版本、队列深度。
7. **背压**：请求队列上限（默认 64）；超过返回 429。
8. **遥测**：记录首 token 延迟、prompt tok/s、decode tok/s、显存（若引擎 `INFO` 提供）、请求 ID。

引擎协议解析使用独立的 `protocol.rs`，枚举所有已知行类型；未知行记录 debug 日志并忽略，保证对上游新增行有容忍度。

### 4.4 Tokenizer

引擎只接受 token id，因此 tokenizer 是 Rust 外壳的核心组件。

数据源优先级：

1. GGUF 元数据（推荐，零外部文件）：
   - `tokenizer.ggml.model`（`gpt2` / `bpe`）
   - `tokenizer.ggml.tokens`、`tokenizer.ggml.merges`
   - `tokenizer.ggml.token_type`、`tokenizer.ggml.pre`
   - `tokenizer.ggml.bos_token_id`、`eos_token_id`、`add_bos_token`
   - `tokenizer.chat_template`
2. 模型目录的 `tokenizer.json`（HF tokenizers 格式）作为回退。
3. 引擎 `--export-tokenizer` 生成的 `tokenizer.hf.json` + `chat_template.jinja` 作为最后手段。

实现要点：

- **GGUF 读取**：`memmap2` 映射文件，解析 header、metadata KV、tensor info；只读取 tokenizer 相关键，不加载权重。
- **Byte-level BPE**：GPT-2 字节编码表、merges 排名、`HashMap<(u32,u32), u32>` 合并；Qwen 的 pre-tokenizer 规则（`qwen2`）。
- **特殊 token**：按 token 文本构建最长匹配 trie；`<|im_start|>`、`<|im_end|>`、`<|endoftext|>`、工具/视觉特殊 token。
- **流式解码**：维护字节缓冲，遇到不完整 UTF-8 序列时暂存；SSE 只在完整字符边界发送。
- **停止序列**：增量解码文本，匹配用户提供的 `stop` 字符串；命中时取消引擎请求并返回 `finish_reason="stop"`。
- **基准测试**：用上游 `terminal/tools/strata_tokenizer.py` 生成 golden vectors（多语言、代码、特殊 token、工具调用），Rust 实现逐 token 对齐。

Qwen4 的 tokenizer 细节以模型 GGUF 为准；不硬编码词表大小或特殊 token id。

### 4.5 Chat Template

- 从 GGUF `tokenizer.chat_template` 读取 Jinja 模板，用 `minijinja` 渲染。
- 上下文包含：`messages`、`tools`、`add_generation_prompt`、`bos_token`、`eos_token`、`enable_thinking`（如模板支持）。
- 如果模板缺失或渲染失败，使用内置 Qwen4 ChatML 回退：
  ```text
  <|im_start|>system
  {system}<|im_end|>
  <|im_start|>user
  {user}<|im_end|>
  <|im_start|>assistant
  ```
- 工具调用：把 OpenAI `tools` 转为模板期望的结构；解析 Qwen4 的
  `<tool_call><function=NAME><parameter=K>V</parameter></function></tool_call>`，
  流式输出 `tool_calls`；只有请求声明过的工具才算调用。
- 思考内容：Qwen4 的生成提示以 `<think>` 或 `<think></think>` 结尾；输出按 `</think>` 分成
  `reasoning_content` 与 `content`。默认保留历史思考（`preserve_thinking=true`）。
- Qwen4 effort：`off/low/high/xhigh`；`medium→high`、`max→xhigh`；`enable_thinking=false` = off。

### 4.6 OpenAI API 范围

0.1.0（M3）实现：

| 端点 | 方法 | 说明 |
|---|---|---|
| `/health`、`/api/health` | GET | 加载状态、模型、上下文、队列、视觉 |
| `/v1/models`、`/v1/models/{id}`、`/models` | GET | 上下文/输出上限、模态、别名 |
| `/v1/chat/completions` | POST | 流式/非流式；文本/图片/tools/thinking/stop/采样/usage |
| `/v1/completions`、`/completion` | POST | 纯文本补全（同一引擎路径） |
| `/props` | GET | 默认采样、chat template、caps、模态 |
| `/slots` | GET | 槽位/上下文占用 |
| `/status`、`/v1/status` | GET | 当前/最近请求、硬件、能力 |
| `/metrics`、`/metrics/prometheus` | GET | 监控 JSON / Prometheus |
| `/api/requests` | GET | 请求日志列表/详情 |
| `/load`、`/unload`、`/v1/load`、`/v1/unload` | POST | 生命周期 |
| `/settings` | GET/POST | 共享采样默认值 |
| `/`、`/monitor`、`/web/*` | GET | 对话页/监控页/静态资源 |

P1：`/v1/vram`、结构化输出、logprobs、logit_bias、多 key。
0.2.0 可选：Anthropic `/v1/messages`、Responses `/v1/responses`、`/slots/{id}?action=save|restore`。
不做：`/v1/embeddings`（引擎不支持，501）、图像生成、MCP、多机。

请求校验：

- `messages` 非空；角色合法；content 为字符串或分段数组（文本/图片）。
- `max_tokens` 不超过上下文减去 prompt 的余量；超出时按 `fit_max_tokens` 截短或 400；prompt 本身绝不截断。
- `temperature=0` 映射为引擎 greedy；`top_p/top_k/min_p/seed/penalty*` 映射到 `GEN` keys。
- 未知/不支持字段：能透传的透传（`logit_bias` P1），不能的返回 400 并说明；不静默改变语义。

### 4.7 并发模型

- 0.1.0 默认单请求串行：与引擎 `--serve` 的单序列行为一致，避免批处理复杂度。
- `--parallel N` 只透传给引擎；Rust 侧仍串行（否则需要 `BGEN`/`BT`/`BDONE`）。0.2.0 再做真正的批处理槽位。
- 引擎 worker 独占 stdin/stdout；HTTP 层用信号量/队列；同一时刻只有一个 `GEN`。
- 读 stdout 由 worker 任务完成，按当前请求分发 `T/PP/RESUME/LP/DONE/ERR`。
- 超时：启动 900s、首 token 600s、请求总超时可选；取消后 30s 内未 `DONE` 则 kill。
- 崩溃重启有退避；3 次/10 分钟熔断。

### 4.8 服务层模块

```text
src/
├─ main.rs / cli.rs
├─ config/         strata.toml、strata-model.json、CLI > env > config > default
├─ state.rs        AppState + EngineHandle + RequestLog + Metrics
├─ http/
│  ├─ auth.rs      Bearer/x-api-key/CORS/Host/Origin
│  ├─ error.rs     OpenAI error envelope
│  ├─ sse.rs       SSE + keep-alive + include_usage
│  ├─ openai/      chat/completions/models
│  ├─ admin.rs     health/props/slots/status/load/unload
│  ├─ monitor.rs   metrics/prometheus/api-requests
│  ├─ settings.rs  /settings（/config 0.2.0）
│  └─ static_files.rs  web/ + CSP
├─ engine/         supervisor/worker/client/protocol
├─ inference/      pipeline/sampling/stop/tools/reasoning/structured/usage
├─ vision/         VisionClient + image normalize
└─ observe/        request_log/metrics/hardware
```

请求状态机：

```text
queued → loading → reading → generating → completed
   │        │         │           │
   ├ 429    ├ 503     ├ cancel    ├ cancel
   └ timeout└ error   └ error     └ error
```

- 请求记录：`id/path/model/stream/response_format/state/queue_s/load_s/first_token_s/wallclock_s/usage/timings/finish/error`。
- 请求日志环形缓冲 100 条；input/output/reasoning/response 各截断 256 KiB。
- 队列：信号量 + 计数；满载 429；排队超时 429；draining 503。

### 4.9 可观测性与网页

- `/metrics` JSON：`engine/live/requests/totals/hardware/hardware_static/history/conversation_cache/time`，字段与上游网页兼容。
- `/metrics/prometheus`：`llamacpp:*` + `strata:*` 指标。
- 硬件：NVML（`nvml.dll`）读显存/利用率/温度/功耗/PCIe；`GlobalMemoryStatusEx` 读 RAM；`GetSystemTimes` 读 CPU；NVML 不可用用引擎 `VRAM`/`INFO` 兜底。
- 静态网页：`web/` 与 exe 同级；`/` 对话页、`/monitor` 监控页、`/web/*` 资源；CSP/nosniff/no-referrer。
- 网页改编自上游 MIT `terminal/serve/web`；设计见 `docs/WEBUI.md`。

---

## 5. 引擎行协议规范

> 以 `terminal/serve/server.py` 的实际读取逻辑为准；以下是 Rust 侧需要实现的最小集合。

### 5.1 启动

```text
INFO version=0.1.77
INFO kv=int8
INFO expert_slots=...
READY 32768 stop hold holdb
```

- `INFO key=value`：可多次，键值以第一个 `=` 分隔；Rust 侧保存为 map。
- `READY <ctx> [flags...]`：`ctx` 为最大上下文；`stop` 表示支持 `STOP` 取消；`hold`/`holdb` 为槽位保持能力。
- 启动失败：进程退出或输出 `ERR <msg>`；Rust 侧读取 stderr 日志尾部并返回明确错误。

### 5.2 生成

```text
GEN <max_new> [key=value ...] <id,id,...>
GENI <max_new> [key=value ...] <embeddings-file> <id,id,...>
```

- `max_new` 为本次最多生成 token 数。
- 采样键位于 `max_new` 与 token ids 之间；键名使用引擎自己的拼写。
- **token ids 以逗号分隔**，最后一个 id 后换行；空格分隔会被引擎拒绝。
- 文本采样 keys：`temperature/top_p/top_k/min_p/penalty_repeat/penalty_freq/penalty_present/penalty_last_n/seed/logprobs/allowed/logit_bias/pin/hold/ckpt/loop_*`。
- 引擎一次只处理一个 `GEN`（除非启用 batch）。

### 5.3 输出

| 行 | 含义 | Rust 处理 |
|---|---|---|
| `T <id>` | 一个新 token | 解码、SSE、停止序列检查 |
| `LP <logprob> [id:logprob ...]` | token 概率（可选） | 收集 logprobs；紧跟 `T` |
| `PP <read> <total> [ms] [prefill_tok_s]` | prompt 读取进度 | 日志/进度事件 |
| `RESUME <n>` | 复用了 n 个前缀 token | `usage.cached_tokens` |
| `DONE <generated> <prompt_tokens> <prompt_ms> <decode_ms> <finish> [...]` | 请求结束 | 解析位置参数 + 可选 key=value |
| `ERR <msg>` | 请求错误 | 返回 500/400，记录日志；排空到 `DONE` |
| `BADM <slot> <1/0>` | 批处理 admission（0.2.0） | 0.1.0 不出现 |

`DONE` 是**位置参数**：第 1 个是 generated，第 2 个 prompt_tokens，第 3 个 prompt_ms，第 4 个 decode_ms，第 5 个 finish；第 6–15 个依次是 accepted/offered/reused/hits/lookups/ram_blobs/file_blobs/file_mb/prompt_read/offloaded（旧引擎可能没有）。未知尾随 `key=value` 保留在 map 中。

### 5.4 取消

- `READY` 含 `stop`：写 `STOP\n`，等待 `DONE`/`ERR`，不杀进程。
- 不含 `stop`：杀掉引擎；后台重启；内部记录 `finish_reason="cancel"`，OpenAI 响应映射为 `stop`。
- 客户端断开 SSE 时触发取消。
- 取消后必须排空到 `DONE`，丢弃残留行；30s 未结束则 kill。

### 5.5 兼容性策略

- 解析器对未知行/未知键宽容；只对 `T`/`DONE`/`ERR`/`READY` 做严格处理。
- 引擎版本变化时，协议测试用录制的 golden transcript 回归。
- 不在 Rust 侧复刻引擎的采样算法；采样在引擎内完成，Rust 只做参数映射。

---

## 6. 补丁项目架构

### 6.1 上游锁定

`UPSTREAM.lock`（TOML）：

```toml
repo = "https://github.com/Niko1221/Strata.git"
ref = "v0.2.29"
commit = "3f72fa282604d2405e00a73c928c5076bc0c0df0"
product_version = "0.2.29"
engine_version = "0.1.77"
checked_at = "2026-12-08"
```

规则：

- 上游源码以 **git submodule** 或 CI 克隆的方式放在 `vendor/strata`，不把上游代码复制进本仓库。
- `UPSTREAM.lock` 是唯一允许的版本来源；构建脚本和 CI 都读取它。
- 本地开发可以用 `STRATA_UPSTREAM_DIR` 指向已有 clone（例如 `D:\Code\LLM\Strata-Win7\Strata`），但发布构建必须从 `UPSTREAM.lock` 的 commit 重新克隆。
- 上游更新必须同时更新 lock、补丁、文档和测试；不允许只改 lock。

### 6.2 补丁分层

```text
patches/
├─ series                         # 应用顺序
├─ 0001-cuda11-api-compat.patch   # CUDA 12 启动 API / PDL / graph / cluster 的 11.4 兼容
├─ 0002-cxx17-compat.patch        # nvcc 11.4 不支持 C++20 的等价改写
├─ 0003-gdn-movmatrix-fallback.patch # movmatrix 的 warp shuffle 回退
├─ 0004-dflash2-enable.patch      # DFlash2 静态 lambda 崩溃修复 + 可选禁用
└─ README.md
```

每个补丁的文件头必须包含：

```text
Subject: ...
Upstream-Area: engine/src/...
Guard: CUDART_VERSION / STRATA_WIN7_* / CMAKE_*
Why: ...
Remove-When: 上游原生支持该组合时
```

补丁规则：

1. **优先兼容层，不改上游逻辑**：新增 `cuda11_compat.hpp`、`dflash2_absent.cpp` 等文件，尽量少改上游源码。
2. **所有改动带版本保护**：`#if CUDART_VERSION < 12000`、`#if defined(STRATA_WIN7_...)`，确保同一份源码在 CUDA 12/13 上仍可编译。
3. **不破坏现代构建**：CI 额外做一次 CUDA 13 的 compile-only（不发布），验证补丁没有把上游锁死。
4. **补丁小而聚焦**：一个补丁只解决一类问题；不要混入格式化、重命名或无关重构。
5. **补丁可丢弃**：上游修复后，删除对应补丁并在 `series` 中移除，不保留死代码。
6. **不修改许可证/版权头**；新增文件使用 MIT，并在 `NOTICE` 中注明。

### 6.3 兼容层文件

| 文件 | 作用 | 是否编译 |
|---|---|---|
| `engine/include/strata/cuda/cuda11_compat.hpp` | CUDA < 12 的 cluster launch 类型与 `cudaLaunchKernelEx` 回退 | 所有 CUDA 翻译单元强制包含 |
| `engine/src/kernels/cuda/dflash2_absent.cpp` | DFlash2 不可用时的链接占位（可选 profile） | 仅在 `STRATA_WIN7_NO_DFLASH2=1` 时替代 `dflash2.cu` |
| `compat/win7_cpu_affinity.hpp` | Win7 CPU Sets 动态加载/回退（实现阶段加入） | 引擎 host 代码 |
| `compat/win7_manifest.xml` | 声明支持 Win7/Win8/Win10，UTF-8 code page（如适用） | 链接资源 |

### 6.4 未来版本适配规则

当上游发布新版本时：

1. CI 的 `upstream-watch` 比较 `UPSTREAM.lock` 与远端 tag/commit；不同则失败并熔断，不自动改代码。
2. 维护者在本地：
   - 更新 `UPSTREAM.lock` 到新 tag/commit；
   - 在干净的上游 checkout 上按 `series` 顺序 `git apply --3way`；
   - 解决冲突，优先把冲突改写成带版本保护的小补丁；
   - 运行 `tools/patch_doctor.py` 和完整构建；
   - 更新 `docs/EXPERIMENTS.md` 的版本/结果；
   - 提交并推送。
3. `resume` 工作流验证 lock 与远端一致、补丁可应用、构建/审计通过后，重新启用周更。
4. 如果上游改动导致某个补丁永久不需要（例如上游原生支持 CUDA 11.4），删除补丁并记录在 `patches/README.md` 的“已合并/已废弃”表。

### 6.5 能力矩阵

| 能力 | win7-cuda114 基线 | 说明 |
|---|---|---|
| Qwen4 GGUF 推理 | 是 | 主路径 |
| MoE / expert cache | 是 | 上游默认 |
| GDN 张量核扫描 | 是 | `movmatrix` 回退 |
| QSA / 长上下文 | 是 | 上游默认 |
| MTP drafting | 是 | 上游默认 |
| DFlash2 drafting | 是（实验性） | 已编译；需 pack 与显存；CI 可开关 |
| Vision / mmproj | 否（第一阶段） | 需要 `strata-vision`，后续评估 |
| Inkling / Hy4 / q4lite | 否 | 非 Qwen4 目标，CMake 禁用 |
| Qwen4 GGUF（`strata` + `q4_lite` 几何） | 是 | 需 trunk/pack 转换；本项目的目标路径 |
| Qwen4 `.strata`（`strata-q4-lite`） | 待评估 | Compact 11.49 GB 最适合 12GB 3060；独立 CMake 工程，尚未移植 CUDA 11.4 |
| 多 GPU | 否（第一阶段） | 单卡 3060 |
| 批处理/多槽位 | 第二阶段 | 引擎支持，Rust 侧待实现 |

---

## 7. CUDA 11.4 兼容性

### 7.1 兼容矩阵

| 上游用法 | 引入版本 | CUDA 11.4 状态 | 处理 |
|---|---|---|---|
| `cudaLaunchConfig_t` / `cudaLaunchAttribute` / `cudaLaunchKernelEx` | 12.0 | 不存在 | `cuda11_compat.hpp` 提供类型与 `<<<>>>` 回退；调用点先检查 sm_90/PTX，sm_86 不会真正走 cluster 路径 |
| `cudaOccupancyMaxActiveClusters` | 12.0 | 不存在 | 兼容头返回 `cudaErrorNotSupported`，调用点回退 |
| PDL（`cudaLaunchAttributeProgrammaticStreamSerialization`） | 12.0 | 不存在 | `pdl.hpp` host 侧 `CUDART_VERSION >= 12000` 保护；设备侧 `__CUDA_ARCH__ >= 900` 已保护 |
| `cudaGraphInstantiate(exec, graph, flags)` 三参数 | 12.0 | 只有五参数 | 改为 `cudaGraphInstantiateWithFlags`（11.4 已有） |
| `cudaGraphInstantiateFlagUseNodePriority` | 12.0 | 不存在 | 条件编译，11.4 下置 0 |
| `cudaKernelNodeAttributePriority` / `cudaKernelNodeAttrValue::priority` | 12.0 | 不存在 | `apply_node_priorities` 整体条件编译 |
| `cudaInitDevice` | 12.0 | 不存在 | `cudaSetDevice` + `cudaSetDeviceFlags` |
| `cudaDriverEntryPointQueryResult` / 四参数 `cudaGetDriverEntryPoint` | 12.0 | 只有三参数 | 版本分支；11.4 不检查 query result |
| `__grid_constant__` | 11.7 | 不存在 | 11.4 下退化为 `const` |
| `movmatrix.sync.aligned.m8n8.trans.b16` | PTX 7.8 / CUDA 11.8 | ptxas 不认识 | 两次 `__shfl_sync` 的等价 8x8 b16 转置 |
| C++20 模板 lambda | C++20 | nvcc 11.4 不支持 | 改为 C++17 泛型 lambda + `s26_expand` |
| C++20 局部 `constexpr` 在 lambda 中使用 | C++20 | nvcc 11.4 报错/崩溃 | `enum : bool` 常量或显式模板参数 |
| 静态局部 lambda 初始化 | C++11 | nvcc 11.4 `cicc` 崩溃 | 改写为普通辅助函数（DFlash2 的 `df2_attn_tc_env_ok`） |

### 7.2 已验证的构建

```text
CUDA 11.4.120
MSVC 19.29.30159（VS2019 16.11）
CMake 4.4.5
Ninja（独立副本，避免 w64devkit 工具链污染）
CMAKE_CUDA_ARCHITECTURES=86
CMAKE_CUDA_STANDARD=17
STRATA_ENABLE_CUDA=ON
STRATA_BUILD_TESTS=OFF
STRATA_NATIVE_EXPERTS=ON
STRATA_PORTABLE=ON
STRATA_BUILD_INKLING=OFF
STRATA_BUILD_INKLING2=OFF
STRATA_BUILD_HY4_FLASH=OFF
STRATA_BUILD_HY4=OFF
```

产物：`strata.exe`（约 95 MB），`strata-device.exe`。  
运行验证：`strata-device --list-devices` → RTX 3060 / sm_86 / 12 GiB。

### 7.3 DFlash2 支持

DFlash2 的 CUDA 源文件最初触发 nvcc 11.4 的 `cicc` 访问违例。通过逐函数启用定位到：

```cpp
bool df2_attn_tc_env_ok() {
    static const bool ok = [] { ... }();   // nvcc 11.4 cicc 崩溃
    return ok;
}
```

改写为：

```cpp
static bool df2_attn_tc_env_read() { ... }
bool df2_attn_tc_env_ok() {
    static const bool ok = df2_attn_tc_env_read();
    return ok;
}
```

之后完整 `dflash2.cu` 编译通过，`strata.exe` 链接成功。DFlash2 的 host 逻辑（`Dflash2Drafter`）保持上游原样；如果未来需要禁用，可定义 `STRATA_WIN7_NO_DFLASH2=1` 并使用 `dflash2_absent.cpp`，`Dflash2Drafter::load()` 会返回明确错误并回退到 MTP/lookup。

DFlash2 运行前提：

- Qwen4 DFlash2 pack（`--draft-model`）；
- `--spec >= 2`；
- Qwen4 使用 `--draft-tap block-input`；
- 约 1.2 GiB 额外显存（pack + buffers + draft head）；12GB 卡上会挤压 expert cache，建议作为 opt-in。

### 7.4 GDN `movmatrix` 回退

`gtc_movm_trans` 在 sm_80+ 上用于 8x8 b16 转置。CUDA 11.4 的 ptxas 不认识 `movmatrix`，回退实现：

- lane `l` 的源寄存器保存行 `l/4`、列 `2*(l%4)` 和 `2*(l%4)+1`；
- 目标 lane `j` 需要行 `2*(j%4)`/`2*(j%4)+1`、列 `j/4` 的两个值；
- 用两次 `__shfl_sync` 取源 lane，再按列奇偶取高/低 16 位拼接。

该实现与 `movmatrix` 的 8x8 转置语义一致，保留 GDN 张量核路径；需要在有模型的机器上做 bitwise/数值一致性验证。

---

## 8. Windows 7 兼容性

### 8.1 两层兼容

| 层 | 问题 | 工具/方案 |
|---|---|---|
| CRT | UCRT/VCRUNTIME 导入在 Win7 缺失 | VC-LTL5 替代库；引擎用 `/MT` 静态 CRT；Rust 用 `x86_64-win7-windows-msvc` + `-Z build-std` |
| Windows API | Win8+ API 静态导入导致加载失败 | YY-Thunks；对未被覆盖的 API 做源码级动态加载/回退 |

### 8.2 当前导入审计

`dumpbin /dependents strata.exe`：

```text
cudart64_110.dll
cublas64_11.dll
KERNEL32.dll
ADVAPI32.dll
```

`cudart64_110.dll`、`cublas64_11.dll`、`cublasLt64_11.dll` 只依赖 `KERNEL32.dll`。  
`strata.exe` 的 Win10-only 静态导入：

```text
SetThreadSelectedCpuSets
GetSystemCpuSetInformation
```

这两个 API 来自 CPU Sets（Windows 10 1607+），用于 CPU worker 的 NUMA/CPU 亲和性；`dumpbin` 另有 `GetThreadSelectedCpuSets`。Win7 加载器会因缺失导入而拒绝启动，必须处理。2026-12-08 的 YY.Depends.Analyzer（Target 6.1.7600）确认这两个条目的 Supported OS 为 `10.0.10240`。

### 8.3 CPU Sets 回退设计

上游位置：

- `engine/src/kernels/cpu/pool_affinity_win.hpp`
- `engine/src/kernels/cpu/pool.cpp`
- `engine/src/program/generate.cpp`

方案：

1. 不再静态调用 `GetSystemCpuSetInformation` / `SetThreadSelectedCpuSets`。
2. 通过 `GetModuleHandleW(L"kernel32.dll")` + `GetProcAddress` 动态解析；解析失败时走 Win7 路径。
3. Win7 回退：
   - 优先 `SetThreadGroupAffinity`（Windows 7 支持处理器组）；
   - 其次 `SetThreadAffinityMask`（单组 ≤64 逻辑处理器）；
   - 查询拓扑用 `GetLogicalProcessorInformationEx`（Vista+）或 `GetNumaHighestNodeNumber` / `GetNumaNodeProcessorMask`（Vista+）。
4. 如果回退也不可用，保持默认调度，不阻止启动；记录一次警告。
5. 增加一个 `STRATA_WIN7_CPU_AFFINITY=0` 开关，便于 A/B 测试。

实现后，`strata.exe` 的导入表不应再出现这三个符号；YY.Depends.Analyzer 目标 `6.1.7600` 应为空报告。

### 8.4 VC-LTL5 / YY-Thunks

- 资产放在 `assets/win7/`，固定版本 + SHA256；CI 下载时校验。
- 引擎 `build.rs`/CMake 注入：
  - `cargo:rustc-link-search=native=assets/win7/vc-ltl/x64`
  - `cargo:rustc-link-arg=assets/win7/yy-thunks/YY_Thunks_for_Win7.obj`
  - `/NODEFAULTLIB:kernel32.lib` + 重新加载 `kernel32.lib`，保证 YY-Thunks 符号优先。
- VC-LTL5 版本：以发布时最新稳定版为准，当前指南参考 v5.3.1；YY-Thunks 参考 v1.2.1。实际版本写入 `assets/win7/assets.lock`。
- 引擎使用 `/MT` 时，VC-LTL5 主要处理可能的 UCRT 残留；Rust 侧必须使用 VC-LTL5，因为 Rust std 默认链接 UCRT。
- 许可证：VC-LTL5、YY-Thunks 均为 MIT；在 `NOTICE` 中保留版权与许可证文本。

### 8.5 CUDA DLL

- 随包分发 `cudart64_110.dll`、`cublas64_11.dll`、`cublasLt64_11.dll`；版本锁定为 CUDA 11.4.2 自带的版本。
- 需要确认 NVIDIA CUDA Toolkit EULA 允许再分发这些运行时 DLL；在 `NOTICE` 中注明来源与许可。
- 不随包分发 `nvcc`、开发头文件、Nsight 等工具。
- 驱动由用户安装 474.11；安装包不包含驱动。

### 8.6 驱动与运行时

- Win7 最后驱动分支 R470；用户已确认 **474.11** 足够。
- CUDA 11.4 运行时要求驱动 >= 471.11；474.11 满足。
- 需要在真实 Win7 SP1 x64 + 474.11 + RTX 3060 上做启动/推理测试；这是发布前的硬门禁。

### 8.7 Win7 验证门禁

1. `dumpbin /imports` 扫描 `strata-server.exe`、`strata-engine.exe`、`cudart64_110.dll`、`cublas64_11.dll`、`cublasLt64_11.dll`，不允许出现 `api-ms-win-*` 或 Win8+ API（白名单除外）。
2. `YY.Depends.Analyzer.exe <binary> /Target:6.1.7600 /IgnoreReady` 报告为空。
3. Win7 VM/真机：启动、`/health`、一次 chat completion、一次流式 completion。
4. 事件查看器无 SxS/加载器错误。
5. 记录驱动版本、CUDA DLL 版本、模型、量化格式、显存占用、首 token/解码速度。

---

## 9. 构建系统

### 9.1 工具链

| 组件 | 版本 | 来源/说明 |
|---|---|---|
| Windows SDK | 10.0.26100 | 仅用于编译；目标子系统 6.01 |
| MSVC | 14.29.30133（VS2019 16.11） | CUDA 11.4 支持 |
| CUDA | 11.4.2（V11.4.120） | nvcc、cudart、cublas |
| CMake | 4.4.x | 固定 minor；避免与 w64devkit 的 CMake 混淆 |
| Ninja | 独立副本 | 不放在 w64devkit 同目录，避免 CMake 推断 MinGW 工具链 |
| Rust stable | 最新 stable | 外壳开发/测试 |
| Rust nightly | 最新 nightly | `-Z build-std` for Win7 |
| Python | 3.11+（仅工具脚本） | patch doctor、版本检查；不进入运行时 |

### 9.2 构建步骤（引擎）

```powershell
# 1. 准备上游
git clone https://github.com/Niko1221/Strata.git vendor/strata
git -C vendor/strata checkout <UPSTREAM.lock.commit>

# 2. 应用补丁
Get-Content patches/series | ForEach-Object {
  git -C vendor/strata apply --3way "patches/$_"
}

# 3. 配置
cmake -S vendor/strata/engine -B build/engine -G Ninja `
  -DCMAKE_BUILD_TYPE=Release `
  -DCMAKE_C_COMPILER=cl -DCMAKE_CXX_COMPILER=cl `
  -DCMAKE_CUDA_COMPILER="$env:CUDA_PATH\bin\nvcc.exe" `
  -DCUDAToolkit_ROOT="$env:CUDA_PATH" `
  -DCMAKE_CUDA_ARCHITECTURES=86 `
  -DCMAKE_CUDA_STANDARD=17 `
  -DCMAKE_CUDA_FLAGS="--pre-include=$PWD/vendor/strata/engine/include/strata/cuda/cuda11_compat.hpp" `
  -DSTRATA_GEOMETRY=q4_lite `
  -DSTRATA_ENABLE_CUDA=ON -DSTRATA_BUILD_TESTS=OFF `
  -DSTRATA_NATIVE_EXPERTS=ON -DSTRATA_PORTABLE=ON `
  -DSTRATA_BUILD_INKLING=OFF -DSTRATA_BUILD_INKLING2=OFF `
  -DSTRATA_BUILD_HY4_FLASH=OFF -DSTRATA_BUILD_HY4=OFF

cmake --build build/engine --target strata -j
```

产物重命名：`strata.exe` → `strata-engine.exe`（发布包内）。

### 9.3 构建步骤（Rust 外壳）

```powershell
cd shell
cargo build --release --locked
```

Win7 构建：

```powershell
rustup toolchain install nightly
rustup component add rust-src --toolchain nightly
cargo +nightly build --release -Z build-std=std,panic_abort `
  --target x86_64-win7-windows-msvc
```

`build.rs` 注入 VC-LTL5/YY-Thunks（见 8.4）。

### 9.4 发布包布局

```text
strata-win7-<version>-x64/
├─ strata-server.exe
├─ strata-engine.exe
├─ strata-vision.exe
├─ cudart64_110.dll
├─ cublas64_11.dll
├─ cublasLt64_11.dll
├─ web/
├─ strata-model.example.json
├─ strata.toml
├─ README-WIN7.txt
├─ LICENSE
├─ NOTICE
└─ SHA256SUMS
```

模型权重与 `mmproj-BF16.gguf` 由模型目录提供，不随程序包重复分发。`web/` 是离线对话页/监控页。

---

## 10. CI/CD

### 10.1 工作流总览

| 工作流 | 触发 | 作用 |
|---|---|---|
| `ci.yml` | push / PR / manual | 补丁检查、引擎构建、外壳构建、测试、Win7 审计、打包 |
| `weekly.yml` | 每周 cron | 上游漂移检查；无变化则构建/审计/按需发布；有变化则失败并熔断 |
| `resume.yml` | push 到 `main` / manual | 验证新 lock + 补丁；成功后重新启用周更并发布 |
| `release.yml` | 被调用 | 创建 release、上传资产、保留最近 4 个 |

### 10.2 上游漂移与熔断

周更开始：

1. 读取 `UPSTREAM.lock`。
2. `git ls-remote --tags --heads` 获取上游最新 tag/commit（treat `v*` 为版本 tag）。
3. 比较：
   - 如果远端最新与 lock 不同 → **失败并熔断**：
     - 输出明确错误：`Upstream Strata changed: lock=<...>, remote=<...>`；
     - 创建/更新 issue（标题带 `[CI]`）；
     - 设置仓库变量 `WIN7_CI_ENABLED=false`；
     - 退出，不构建、不发布。
   - 如果相同 → 继续构建/审计。
4. 所有工作流的第一个 job 检查 `vars.WIN7_CI_ENABLED`：
   - `false` → 跳过（除 `workflow_dispatch` 的显式恢复）。
   - 未设置/`true` → 正常运行。

熔断后如何恢复：

1. 维护者在本地更新 `UPSTREAM.lock`、补丁、文档、测试。
2. push 到 `main`，触发 `resume.yml`。
3. `resume.yml`：
   - 检查 lock 与远端一致；
   - 应用补丁并构建；
   - 运行 Win7 审计；
   - 全部通过后 `gh variable set WIN7_CI_ENABLED --body true`；
   - 可选：立即发布一个 release。
4. 如果失败：保持 `false`，输出日志，等待下一次修复。

权限：

- `GITHUB_TOKEN` 不能写仓库变量；使用 fine-grained PAT 存在 secret `CI_ADMIN_TOKEN`，权限：`Actions: read/write`（variables）、`Contents: write`、`Issues: write`、`Releases: write`。
- 工作流中通过 `GH_TOKEN: ${{ secrets.CI_ADMIN_TOKEN }}` 调用 `gh variable set`。
- PAT 只保存在 secret 中，不写入日志/仓库。

### 10.3 周更的发布策略

- 上游未变、补丁未变：周更只做验证，不重复发布；如果当前 lock 没有对应 release，则发布一次。
- 上游未变、补丁有变化（本地推送后）：`resume.yml` 构建并发布。
- 上游变化：不自动发布，等待人工更新（见 10.2）。
- 发布版本号：
  - Tag：`v<product_version>-win7.<build>`，例如 `v0.2.29-win7.1`。
  - Title：`Strata 0.2.29 (Win7 / CUDA 11.4 / sm_86) build 1`。
  - Notes：上游 commit、engine 版本、CUDA/MSVC/Rust 版本、补丁列表摘要、SHA256、验证结果。
- Release 资产：发布 zip + `SHA256SUMS`。
- 保留策略：创建新 release 后，列出所有 release，按创建时间/版本排序，删除第 5 个及更旧的 release 及其 tag：
  ```bash
  gh release list --limit 100 --json tagName,createdAt \
    | jq -r 'sort_by(.createdAt) | reverse | .[4:] | .[].tagName' \
    | xargs -r -n1 gh release delete --yes --cleanup-tag
  ```
- 最多保留 **4** 个 release。

### 10.4 构建矩阵

| Job | Runner | 内容 |
|---|---|---|
| `patch-doctor` | ubuntu-latest | lock 检查、补丁 apply、guard marker、series 完整性 |
| `build-engine` | self-hosted Windows + CUDA 11.4 + VS2019 | 配置、编译、链接、`strata-device` smoke |
| `build-shell` | windows-latest | `cargo test --locked`、`cargo clippy`、`cargo build --release` |
| `win7-audit` | self-hosted Windows | dumpbin 扫描、YY.Depends.Analyzer、导入表白名单 |
| `package` | self-hosted Windows | 复制 DLL、生成 SHA256、zip |
| `runtime-smoke` | self-hosted Windows + RTX 3060 | `strata-device --list-devices`；有模型时做一次 chat 冒烟 |
| `build-modern`（可选） | ubuntu-latest + CUDA 13 | 只编译，验证补丁不破坏新 CUDA |

GitHub 托管 runner 没有 CUDA 11.4/VS2019 组合，建议使用 **self-hosted Windows runner**（同一台 RTX 3060 机器即可）；托管 runner 只跑补丁检查和 Rust 测试。若必须全托管，可用 `Jimver/cuda-toolkit` 安装 CUDA 11.4 + `windows-2019`，但构建时间和可靠性较差，作为备选。

### 10.5 测试

- `patch-doctor`：补丁 apply、`git diff --check`、锁文件、文档链接。
- `strata-engine`：协议解析单元测试（golden lines）、监督器用 mock 进程测试。
- `strata-tokenizer`：golden vectors（多语言/代码/特殊 token）、流式解码、stop 序列。
- `strata-chat`：Qwen4 模板渲染、工具调用、思考内容。
- `strata-server`：`/health`、`/v1/models`、非流式/流式 chat（mock engine）、错误码、取消。
- 引擎：`strata-device --list-devices`、`strata.exe --help`；有模型时做一次真实推理。
- Win7：导入审计 + YY.Depends.Analyzer；真机/VM 冒烟为发布门禁。

---

## 11. 上游更新操作手册

1. 获取上游：
   ```bash
   git -C vendor/strata fetch --tags
   git -C vendor/strata log --oneline <old>..<new>
   ```
2. 更新 `UPSTREAM.lock`（ref/commit/product_version/engine_version）。
3. 创建分支 `upstream/<version>`。
4. 逐个应用补丁：
   ```bash
   while read p; do git -C vendor/strata apply --3way "patches/$p"; done < patches/series
   ```
5. 解决冲突：
   - 优先把新代码包进版本保护；
   - 不要直接删除上游新逻辑；
   - 如果上游已修复某问题，删除对应补丁并在 `patches/README.md` 记录。
6. 更新 `docs/EXPERIMENTS.md`：日期、上游版本、CUDA/MSVC、构建结果、已知差异。
7. 本地完整构建 + Win7 审计 + 至少一次模型冒烟。
8. 更新 `patches/series`、`UPSTREAM.lock`、`VERSION`。
9. 提交 push；`resume.yml` 通过后周更恢复。

失败处理：

- 补丁 apply 失败：不要用 `--reject` 后手工拼接；回到上游对应文件，重新生成最小补丁。
- 构建失败：保留完整日志到 `docs/EXPERIMENTS.md` 的“失败记录”，不要静默跳过。
- Win7 审计出现新 API：评估 YY-Thunks 覆盖；未覆盖则加动态加载/回退补丁。

---

## 12. 安全与许可证

- 上游 Strata：MIT；保留 `LICENSE` 与版权头。
- VC-LTL5、YY-Thunks：MIT；保留版权与许可证文本。
- CUDA runtime DLL：NVIDIA CUDA Toolkit EULA；确认允许随应用再分发，`NOTICE` 注明版本与来源。
- 模型权重：Qwen4 的许可证由模型发布方决定；本项目不分发权重，只提供加载器。
- API Key：默认只监听 `127.0.0.1`；对外监听时要求 `--api-key` 或环境变量；日志不打印 key。
- 供应链：`Cargo.lock`、`UPSTREAM.lock`、`assets.lock`（DLL/工具 SHA256）；CI 校验。
- 发布物签名（可选）：Windows Authenticode；至少提供 SHA256SUMS。

---

## 13. 风险登记

| 风险 | 影响 | 概率 | 缓解 |
|---|---|---|---|
| Win7 真机驱动/运行时行为与 Win10 不同 | 无法启动/崩溃 | 中 | 474.11 真机测试；最小复现；驱动日志 |
| cudart/cublas 内部仍有 Win8+ API | 加载失败 | 低（已见只依赖 KERNEL32） | YY.Depends.Analyzer；必要时替换/补丁 DLL |
| CPU Sets 回退不完整 | 启动失败或性能下降 | 中 | 动态加载 + 组亲和性回退；开关 |
| Rust nightly `build-std` 对 Win7 目标失效 | 外壳无法构建 | 中 | 固定 nightly；每周 CI；备选 `x86_64-pc-windows-msvc` + VC-LTL5 |
| 12GB 显存不足 | 无法加载/频繁换出 | 高 | 推荐 IQ2/IQ3/Q4 量化；expert cache/CPU offload；文档给出显存预算 |
| DFlash2 显存开销 | 挤压 expert cache | 中 | 默认 MTP；DFlash2 opt-in；可禁用 |
| 上游快速变化 | 补丁频繁冲突 | 高 | 小补丁 + 版本保护 + 周更熔断 + 人工 rebase |
| CI runner 不可用 | 无法周更 | 中 | self-hosted 为主；托管 runner 备选 |
| 模型许可证/分发 | 法律风险 | 低 | 不分发权重；文档说明 |

---

## 14. 里程碑与当前状态

| 阶段 | 内容 | 状态 |
|---|---|---|
| M0 | CUDA 11.4 构建可行性、设备探测、依赖审计、DFlash2 编译 | **已完成** |
| M1 | 架构书、项目骨架、补丁系列、CI 设计 | **已完成** |
| M2 | 0.1.0：Win7 CPU Sets 回退、审计归零、Rust 外壳 Win7 构建 | 待开始 |
| M3 | 0.1.0：协议重写、tokenizer/chat template/OpenAI 文本 API（SSE/tools/thinking）、真实 GGUF 端到端 | 待开始 |
| M3b | 0.1.0：视觉链路（strata-vision/ENC/SVE1/GENI + 图片 API） | 待开始 |
| M4 | 0.1.0：生命周期/监控/鉴权、引擎参数注册表/透传 | 待开始 |
| M5 | 0.1.0：Web UI（对话页/监控页）、多文件打包、Win7 真机、release | 待开始 |
| M6 | 0.2.0：`strata-q4-lite` 移植、`.strata` Compact/Balanced/Ultra | 待开始 |
| M7 | 0.3+：单进程 C ABI、GPU 视觉、更多 API（评估） | 待开始 |

当前验证记录见 `docs/EXPERIMENTS.md`。

---

## 15. 附录

### 15.1 已验证命令与环境

见 `docs/EXPERIMENTS.md` 的“2026-12-08”记录。

### 15.2 项目目录

```text
Strata-Win7/
├─ .github/workflows/        # CI
├─ docs/                     # 架构书与运维文档
├─ patches/                  # 补丁系列
├─ compat/                   # 新增兼容层（实现阶段）
├─ assets/win7/              # VC-LTL5 / YY-Thunks（锁定版本）
├─ tools/                    # 构建、补丁、审计脚本
├─ shell/                    # Rust workspace
├─ web/                      # 对话页/监控页（静态、离线）
├─ vendor/strata/            # 上游 submodule（固定 commit）
├─ UPSTREAM.lock
├─ VERSION
├─ README.md
├─ LICENSE
└─ NOTICE
```

### 15.3 设计决策索引

见 `docs/DECISIONS.md`。

### 15.4 评审检查表

- [ ] 接受“Rust 外壳 + 引擎子进程”而非 C ABI/DLL 嵌入。
- [ ] 接受第一阶段做 Qwen4 文本推理 + 视觉 + OpenAI chat/completions + 对话/监控网页。
- [ ] 接受 DFlash2 作为实验性 opt-in（已编译，运行时待验证）。
- [ ] 接受周更“上游变化即熔断、人工恢复”的策略。
- [ ] 接受最多保留 4 个 release。
- [ ] 接受 self-hosted Windows runner 作为主力构建环境。
- [ ] 接受网页以 MIT 上游 `terminal/serve/web` 为基线改编，离线、无 Node 运行时。
- [ ] 批准后进入 M2：Win7 CPU Sets 回退与审计。
