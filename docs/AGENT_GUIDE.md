# Strata-Win7 部署与调参手册

给部署在机器上的运维/调参 Agent 阅读：项目全貌、全部配置项的含义，以及一套实测依据充分的调参方法。

## 1. 项目是什么

Strata-Win7 是 **Windows 7 SP1 x64** 上的本地大模型推理发行版：

- 推理内核来自上游开源项目 [Strata](https://github.com/Niko1221/Strata)（锁定 v0.2.33 / engine 0.1.83），
  本项目通过补丁系列（`patches/`）让它能在 **CUDA 11.4 / 驱动 474.11 / sm_75 + sm_80 + sm_86** 上编译运行；
- `strata-server.exe`（Rust）是外壳：OpenAI 兼容 API（`/v1/chat/completions`、`/v1/completions`、
  `/v1/models`）与网页界面（对话页 + 监控页），并托管引擎进程；
- 模型：**Qwen4-35B-A3B**，交付权重为 **GSQ-RCO IQ3_S**（`trunk40.gguf` + `pack-trunk40/`）+
  **PLE-Q8_0**（`ple-Q8_0.gguf`，始终从 SSD 直读不占内存）+ DFlash2 草稿 pack + 视觉编码器
  `mmproj-BF16.gguf`（CPU 运行）；
- 特性：256K 上下文（16 GB 档 512K）、DFlash2 投机解码（12/16 GB 档）、KV int8、图片输入、
  多会话缓存/spill、监控指标与**调参 Agent**（见第 5 节）。

### 目录

```text
strata-server.exe        外壳：HTTP + 网页 + 托管引擎/视觉进程
strata-engine.exe        推理引擎（strata 0.1.83，GGUF 路线）
strata-device.exe        设备辅助程序
strata-vision.exe        图片编码器（CPU）
cudart64_110.dll cublas64_11.dll cublasLt64_11.dll   CUDA 11.4 运行库
profiles/strata-{6g,8g,12g,16g}.toml   四档硬件配置
strata.toml              默认配置（= 16 GB 档）
start.bat / start-{6g,8g,12g,16g}.bat  启动脚本
web/                     网页（对话/监控）
logs/ engine.log         引擎日志（stderr）
sessions/                会话 spill 目录（运行期生成）
trunk40.gguf             权重主干（GGUF，含 40 层）
pack-trunk40/            引擎原生 pack（dense.bin、index、tokenizer）
ple-Q8_0.gguf            PLE/engram 表（21.76 GB，direct 读取）
expert-profile.bin       专家热度表（40 层 × 256 专家）
qwen4-35b-a3b-dflash2.q4_0-selq4.pack  DFlash2 草稿模型
draft_vocab.bin          DFlash2 词表
mmproj-BF16.gguf         视觉编码器权重
VERSION / MODEL.txt / WIN7-README.txt / AGENT_GUIDE.md / SHA256SUMS
```

### 启动

```bat
start-12g.bat
:: 等价于：
strata-server.exe --config profiles/strata-12g.toml
```

服务默认只监听 `127.0.0.1:8080`；`GET /health` 看状态，`GET /metrics` 看指标，`GET /props` 看服务信息。
引擎**首次请求或 `POST /load` 时启动**（加载约 10–20 s），`POST /unload` 释放显存。
Web 页面地址：`http://127.0.0.1:8080/`（监控页 `/monitor.html`）。

## 2. 配置文件的全部参数

配置是 TOML，`profiles/strata-*.toml`。相对路径都相对**配置文件所在目录**解析
（交付包里 profile 在 `profiles/` 下，所以写 `../trunk40.gguf`）。命令行 > 环境变量 > 配置文件 > 默认值。

### 2.1 `[server]`

| 键 | 含义 |
|---|---|
| `host` / `port` | 监听地址与端口（默认 `127.0.0.1:8080`）。非回环地址必须配置 API key |
| `request_log` | 内存里保留的最近请求记录条数（`/metrics.requests`、`/api/requests`） |
| `max_queue` | 等待队列上限（超出返回 429/503） |
| `queue_timeout_s` | 排队超时秒数 |
| `api_keys` / `api_key_env` | API key 列表或读取 key 的环境变量；空 = 本机免鉴权 |
| `cors_origins` | 允许的跨域来源 |
| `allowed_hosts` | 允许的 Host 头（DNS rebinding 防护） |
| `web_dir` | 网页静态目录（默认随可执行文件） |

### 2.2 `[model]`

| 键 | 含义 |
|---|---|
| `name` | 对外模型名（`/v1/models`、请求的 `model` 字段） |
| `aliases` | 额外可接受的模型别名 |
| `dir` | 模型目录（未指定 tokenizer 时从这里找第一个 `.gguf`） |
| `tokenizer_gguf` | 提供 `tokenizer.ggml.*` 的 GGUF（这里指向 `trunk40.gguf`） |

### 2.3 `[engine]`

键名即引擎参数（`_` 对应 `-`）；`true` 转成无参开关，`false` 省略；路径类键相对配置文件解析。

| 键 | 当前值（各档） | 含义 |
|---|---|---|
| `pack` | `../pack-trunk40` | 引擎原生 pack 目录（dense 张量、index、tokenizer） |
| `native` | `../trunk40.gguf` | 原生内核的权重主干 GGUF（40 层） |
| `native_dense_gguf` | `../trunk40.gguf` | dense 投影的 GGUF 来源 |
| `ple_gguf` | `../ple-Q8_0.gguf` | PLE/engram 表（必须提供，否则第 1 层 PLE 被静默跳过） |
| `ple_io` | `direct` | PLE 读取方式：`direct` 直接从 SSD 读不占内存；`mmap` 映射进内存（表 21.76 GB） |
| `expert_profile` | `../expert-profile.bin` | 专家热度表，VRAM 缓存优先预取热点专家 |
| `expert_cache` | `auto` | 驻留显存的专家槽数（共 10240 个）；`auto` 按空闲显存自动定，也可写整数 |
| `prefill` | `auto` | 预填充分块大小（token）；`auto` 或 512–16384 |
| `max_context` | 256K（16 GB 档 512K） | 上下文窗口（token）；KV 与验证缓冲随之增长 |
| `kv` | `int8` | KV cache 精度：`int8`（近无损、省一半显存）或 `fp16`（精确、显存翻倍） |
| `kv_resident` | 32768（6 GB 档 16384） | 每层驻留显存的 KV 位置数，其余放 pinned 内存；0 = 全部驻留显存 |
| `parallel` | 1 | 并发槽位数（引擎 `--batch N`）。**四档均为单流 1**；>1 会摊薄专家缓存。并行时图片请求会等待文本槽空闲并独占执行，随后恢复文本批处理 |
| `spec` | 8（6/8 GB 档无此项，投机关闭） | DFlash2 验证窗口：每轮最多验证的草稿 token 数（2–16） |
| `draft` | `dflash2`（12/16 GB） | 投机类型：`dflash2` 需要 `draft_model` 与 `mtp_draft_vocab`；`auto` 无草稿模型时回退 prompt lookup |
| `draft_model` | dflash2 pack | DFlash2 草稿模型 pack |
| `draft_tap` | `block-input` | 草稿模型读取特征的位置，Qwen4 必须 `block-input` |
| `mtp_draft_vocab` | `../draft_vocab.bin` | 草稿词表（缺它引擎拒绝启动） |
| `draft_conf` | 0.35 | DFlash2 置信度阈值：越低越激进，越高越保守；0.35 实测综合最好 |
| `vram_reserve_mib` | 700（6 GB 档 512） | 为系统预留的显存；自动专家缓存会相应缩小 |
| `conversation_cache_mib` | 4096（6 GB 2048，16 GB 8192） | 多会话 KV 缓存预算（主机内存）；0 = 只留上一轮 |
| `conversation_cache_slots` | 8（6 GB 4，16 GB 16） | 缓存会话槽位数 |
| `conversation_cache_min_tokens` | 2048 | 低于该 token 数的会话不进缓存 |
| `conversation_cache_rewind_keep` | 4096 | 回退会话时保留的前缀 token 数 |
| `conversation_cache_park_gain` | 256 | 会话被换出/收回的收益阈值 |
| `conversation_spill_mib` | 32768（6 GB 8192，8 GB 16384） | 会话状态溢出到磁盘的容量（MiB） |
| `conversation_spill_dir` | `../sessions` | spill 目录 |
| `conversation_spill_persist` | `true` | spill 跨重启保留 |
| `prompt_cache` | 6（6 GB 档 4） | 保留的对话检查点份数（每份约百余 MiB 内存） |
| `prompt_cache_every` | 16384 | 每隔多少 token 存一个检查点 |
| `prompt_cache_tail` / `prompt_cache_spread` | `true` | 检查点覆盖尾部/分散保存 |
| `vision` | `true` | 引擎允许图片输入（`--vision` 无参开关）；关掉后图片请求被拒绝 |

### 2.4 `[vision]`

| 键 | 当前值 | 含义 |
|---|---|---|
| `enabled` | `true` | 启用图片编码器；与 `[engine] vision` 都开启图片才可用 |
| `exe` | `../strata-vision.exe` | 编码器程序 |
| `mmproj` | `../mmproj-BF16.gguf` | 视觉编码器权重 |
| `model` | （未设） | 可选，仅打开词表 |
| `gpu` | `false` | `true` 时编码器用 GPU（更快，约多占 1 GB 显存） |
| `threads` | 8 | CPU 编码线程数 |
| `max_tokens` | 300 | 视觉编码器输出 token 上限 |
| `allow_remote` | `false` | 是否抓取远程 http(s) 图片（默认关，避免 SSRF） |

### 2.5 `[agent]`

| 键 | 默认 | 含义 |
|---|---|---|
| `enabled` | `true` | 是否开放 `/api/agent/*` 调参工具端点（`false` 时全部 404） |
| `token` | 无 | 可选 Bearer token；设置后工具端点要求 `Authorization: Bearer <token>`，否则沿用通用 API key 鉴权 |

### 2.6 四档硬件配置

| 项 | 6 GB 生产 | 8 GB Win7 测试 | 12 GB 本机 | 16 GB 生产 |
|---|---|---|---|---|
| `max_context` | 262144 | 262144 | 262144 | **524288** |
| `kv_resident` | 16384 | 32768 | 32768 | 32768 |
| `parallel` | 1 | 1 | 1 | 1 |
| DFlash2 | 关 | 关 | 开（spec 8 / conf 0.35） | 开（spec 8 / conf 0.35） |
| 会话缓存 | 2048 MiB / 4 槽 | 4096 / 8 | 4096 / 8 | 8192 / 16 |
| 会话 spill | 8 GiB | 16 GiB | 32 GiB | 32 GiB |
| prompt cache | 4 | 6 | 6 | 6 |
| `vram_reserve_mib` | 512 | 700 | 700 | 700 |
| 约需 RAM | 24–32 GB | 24–32 GB | 32 GB | 32–64 GB |

实测锚点（RTX 3060 12 GB）：12 GB 档稳态解码约 128–137 tok/s（代码类）、104–114 tok/s（说明类），
256K 上下文预填充约 1.6k tok/s；`parallel=2` 曾是 12 GB 的对比实验（更慢），现已全档单流。
6/8/16 GB 档为按预算推算，在对应实机上应复测。

## 3. 调参指南（给调参 Agent）

### 3.1 速度由什么决定

1. **专家缓存命中率**是第一因素：10240 个专家里只有约 4,800–5,500 个能驻留 VRAM（auto），
   未命中的专家从 RAM/SSD 读取（监控页的 PCIe 流量）。显存越紧命中率越低，解码越慢。
2. **DFlash2 投机窗口 `spec`**：在 12 GB 上实测 `spec=8` 最快（说明型 104–114、代码型 155–160 tok/s），
   `spec=6` 约慢 5%，`draft_conf` 0.35 综合最好、0.50 在代码型更差。
3. **KV 显存占用**：`max_context` 变大或 `kv=fp16` 会抬高 KV 占用、挤占专家缓存；
   `kv_resident` 只影响resident窗口，超出部分在 pinned RAM 里。
4. **`parallel`**：>1 每个槽都要一份会话显存并摊薄专家缓存，单请求会变慢（本项目全档单流）。
5. **`prefill`**：大块吞吐高但显存峰值大；`auto` 通常足够。

### 3.2 用工具测量，不要猜

- `run_benchmark`（`POST /api/agent/benchmark`）：真实 chat 路径，固定 prompt。
  先跑一次 16 token 的预热（响应里的 `warmup`，不计入均值），再按 `runs` 计分；
  返回逐次 `usage`、`decode_tok_s`、`prompt_ms`、`decode_ms` 与 `mean_decode_tok_s`。
  默认 `runs=2, max_output_tokens=128`；如需长输出对比可改 `max_output_tokens=256`。
  某次失败时 `failed_run` 指出第几次，已完成的 runs 仍保留。
- `get_system_status` / `get_recent_performance`：`vram_free_mib`、`expert_slots`、`expert_cache_mib`、
  `spec`/`mtp_max`（**有效窗口看 `mtp_max`；`INFO.spec` 是 draft cap**）与最近请求速度。
- 网页监控页（`/monitor.html`）与 `/metrics`：历史曲线、PCIe、功耗、`live` 状态。

### 3.3 标准调参循环

1. **看现状**：`get_system_status` + `get_recent_performance`，记下 `vram_free_mib`、`expert_slots`
   与基准解码速度（先 `run_benchmark`）。
2. **提假设**：一次只改 1 项（最多 2 项），写清预期收益与代价。
3. **预览**：`preview_config_changes {"changes": [{"path": "engine.<键>", "value": 值}]}`，
   核对 `diff` 与校验结果（旧的 `set` 对象仍兼容）。
4. **应用**：`apply_config_and_restart`，把 `get_engine_config` 返回的 `hash` 作为 `expected_hash` 传入；
   返回 `stale_config` 说明文件已被别的窗口改过，先重读再改。工具会先按新配置重启并做健康门
   （READY + 1-token 冒烟），**成功后才写文件**；失败自动恢复原配置并重启，磁盘不变。
   返回里看 `applied / rolled_back / fatal / engine_log`。
5. **复测**：`run_benchmark`（runs=2，另有一次预热）与基准对比。
6. **结论**：有提升则保留并告知用户；无提升或更差 → `rollback_config` 恢复修改前配置并说明。

### 3.4 常见决策

| 现象 | 先试 |
|---|---|
| 解码慢、`vram_free_mib` 很少 | 调大 `vram_reserve_mib` 先解围；或降 `spec` 释放验证缓冲（约 86 MiB/档） |
| 长上下文（>64K）慢 | 看 `kv_resident`（增大驻留窗口）与 `max_context` 是否真的需要那么大 |
| 预填充慢 | 检查 `prefill`；`auto` 之外可试 4096–8192，太大反而挤压专家缓存 |
| 想开多会话并发 | 不建议：`parallel` 1→2 在 12 GB 实测更慢；多会话用 `conversation_cache_mib` |
| 显存不够（启动失败/自动回退） | 降 `max_context`、`spec` 或 `vram_reserve_mib` 回调；`kv` 保持 `int8` |
| 图片功能不需要 | `vision.enabled=false` + `engine.vision=false` 释放视觉相关资源（除非用户要求，默认别关） |

### 3.5 安全边界

- 工具白名单只有 17 项（精确列表见 `GET /api/agent/schema`），**不能**改模型路径、引擎程序、
  端口、密钥、web 目录。
- 新配置通过健康门后才写盘：旧配置文本先备份到 `profiles/.agent-backups/`（带毫秒时间戳，保留最近 20 个），
  再 temp+rename 原子写入；`*.last-good` 同样只在启动成功后更新。启动失败时磁盘不变。
  `rollback_config` 恢复最近一次**成功** apply 之前的备份（没有备份时用 `*.last-good`）。
- 重启期间 `GET /health` 的 `engine.state` 为 `restarting`，请求会排队，网页不掉线。
- 如果回退也失败（`fatal: true`），磁盘上仍是原配置；修复后用 `POST /api/agent/restart`
  或 `POST /load` 清除熔断闩锁并重新加载。
- 不要同时发起多个写操作：服务器有一把写锁，第二个请求直接返回 `busy`；但仍建议一次只做一件事；
  读取配置后可把 `get_engine_config` 返回的 `hash` 作为 `expected_hash` 传给 `apply` 防止并发覆盖。
- 写端点只接受本机 Host（`127.0.0.1`/`localhost`/`[::1]`）或 `[server] allowed_hosts` 里的地址；
  远程调用请配 `[agent] token` 并用反向代理把 Host 加进允许列表。
- 开发期验证回退分支：设置 `STRATA_AGENT_TEST_HOOKS=1` 后 apply 才接受
  `simulate_failure` / `simulate_rollback_failure`；生产环境这两个字段无效。

## 4. 调参 Agent 在网页里的用法

- 网页「聊天设置 → Agent 调参」开关（**默认关**）：打开后请求注入工具列表与基础提示词
  （角色、当前快照、17 项一行摘要与规则），模型可自主调用工具；关闭时与普通对话完全一致。
- 页面的 Agent Loop 最多 **100 轮**工具调用；到上限后会再发一轮**不带工具**的请求，让模型基于已有结果收尾
  （meta 里注明「已达工具轮次上限」）。同一轮的只读工具并发执行，有写操作则串行。
  卡片展示 diff、重启/回退报告、benchmark 表与引擎日志。
- Stop 不会取消正在执行的 `apply` / `restart` / `rollback`：写操作在服务器端独立任务里跑完，
  Stop 只是等它结束后停止本轮回答；只读工具与生成则立即中止。重启中的阶段可在
  `/api/agent/last_report` 的 `phase` 里看到（`stopping`/`starting`/`rolling_back`）。
- 展示：按真实时间顺序交错「思考块 → 文本 → 工具组」，每组工具在运行中保持展开并显示计时，回合结束或后续出现正文后折叠为一行摘要（点击可展开）；左侧会话列表显示相对时间。
- 工具声明风格与 OpenAI Codex 一致：短句描述 + JSON Schema。`changes` 是数组
  `[{"path": "engine.spec", "value": 6}]`，`path` 的 enum 由 `/api/agent/schema` 的 17 项动态生成；
  `expected_hash` 来自 `get_engine_config`。旧的 `set` 对象/双重编码字符串仍兼容。

## 5. 边界与已知限制

- 仅支持文本与图片**输入**；不提供图片生成、`logprobs`、`n>1`、JSON schema 输出（返回 400）。
- 不支持 `.strata` 原生格式（已实测精度/体积不如交付权重）；权重固定为 GSQ IQ3_S + PLE Q8_0。
- 控制向量（`experimental_speed_projection`）尚未接入，页面相关开关不显示。
- Windows 7 SP1 真机、6/8/16 GB 实机、多 GPU 未验证；16 GB 的 512K 上下文预算需在 A4000 复测。
- WebUI 的 Agent 调参开关只影响本浏览器；`/api/agent/*` 的开关是 `[agent] enabled`。
