# 部署与调参手册

这份文件随发布包分发，写给在目标机器上部署、运维、调参的人（包括代你干活的 Agent）。
它说明包里每个文件是什么、配置文件里每一项是什么意思、四档配置的差别、
以及怎么用内置的调参工具把参数调到合适为止。

## 1. 这是什么

一个能在 Windows 7 SP1 x64 上跑的本地大模型推理服务：

- 推理内核是上游开源项目 [Strata](https://github.com/Niko1221/Strata)（本包锁定 v0.2.38，
  引擎 0.1.90）。本仓库用一组补丁让它能在 CUDA 11.4 + 驱动 474.11 + sm_75/sm_80/sm_86 上编译，
  推理逻辑没有改动。
- `strata-server.exe` 是外壳：OpenAI 兼容 API、对话页与监控页、托管引擎和图片编码器进程。
- 模型固定为 Qwen4-35B-A3B：GSQ-RCO IQ3_S 权重 + Q8_0 的 PLE 表 + DFlash2 草稿模型 +
  视觉编码器 `mmproj-BF16.gguf`（CPU 运行）。上游其他模型家族（如 v0.2.38 的 Muse-Glimmer、v0.2.36 的
  NemoChonk）的代码没有编进来（`STRATA_BUILD_GLIMMER=OFF`），只认 Qwen4-35B-A3B 的权重。
- 能力：256K 上下文（16 GB 档 512K）、KV 用 int8、PLE 从 SSD 直读不占内存、图片输入、
  多会话缓存与磁盘落盘、监控指标、内置调参 Agent。

## 2. 目录里的东西

```text
strata-server.exe        外壳：HTTP、网页、进程管理
strata-engine.exe        推理引擎（Strata 0.1.90，GGUF 路线，sm_75/sm_80/sm_86）
strata-vision.exe        图片编码器（CPU）
strata-device.exe        列出显卡用
cudart64_110.dll cublas64_11.dll cublasLt64_11.dll   CUDA 11.4 运行库，必须和 exe 同目录
strata.toml              默认配置（= 16 GB 档）
profiles/strata-{6g,8g,12g,16g}.toml                 四档配置
start.bat / start-{6g,8g,12g,16g}.bat                启动脚本
web/                     对话页与监控页
MODEL.txt                权重来源、大小、SHA256
WIN7-README.txt          现场快速上手
VERSION / LICENSE / NOTICE / SHA256SUMS
logs/engine.log          引擎 stderr
sessions/                会话落盘目录，服务停止后可以整个删掉
trunk40.gguf             40 层主干（GGUF）
pack-trunk40/            引擎的原生 pack（index、dense、专家 blob、tokenizer）
ple-Q8_0.gguf            PLE / n-gram 表（21.76 GB）
expert-profile.bin       专家热度表（40 层 × 256）
qwen4-35b-a3b-dflash2.q4_0-selq4.pack  DFlash2 草稿模型
draft_vocab.bin          草稿词表
mmproj-BF16.gguf         视觉编码器权重
```

所有相对路径都相对配置文件所在目录解析，所以整个目录可以随便搬。校验包是否完整：
`sha256sum -c SHA256SUMS`（`logs/` 与 `sessions/` 的内容不在清单里）。

## 3. 启动

```bat
start-12g.bat
:: 等价于 strata-server.exe --config profiles\strata-12g.toml
```

服务默认只监听 `127.0.0.1:8080`。绑定别的地址必须设置 API key。

| 地址 | 用途 |
|---|---|
| `http://127.0.0.1:8080/` | 对话页（默认中文） |
| `http://127.0.0.1:8080/monitor.html` | 监控页 |
| `http://127.0.0.1:8080/health`、`/metrics`、`/props` | 状态与指标 |
| `http://127.0.0.1:8080/v1` | OpenAI 客户端的 base URL |

引擎是懒加载的：第一次请求或 `POST /load` 时才启动，加载约 15–20 s。
`POST /unload` 释放显存。启动参数是否都到位，可以用
`strata-server.exe --config <文件> --print-effective-args` 打印最终给引擎的命令行。

选哪一档：看显卡的显存（`strata-device.exe --list-devices` 能看到型号与显存量）。

## 4. 配置项

### 4.1 `[server]`

| 键 | 含义 |
|---|---|
| `host` / `port` | 监听地址与端口，默认 `127.0.0.1:8080` |
| `api_key_env` / `api_keys` | API key 的环境变量名 / 直接写列表；留空表示本机免鉴权 |
| `request_log` | 内存里保留的最近请求条数（监控页和 `/api/requests` 用），0 关闭 |
| `max_queue` / `queue_timeout_s` | 等待队列上限与排队超时，超了返回 429 / 503 |
| `cors_origins` | 允许跨域调用 `/v1/*` 的来源 |
| `allowed_hosts` | 允许的 Host 头（防 DNS rebinding），也是写端点的额外白名单 |
| `web_dir` | 网页目录，默认取 exe 同目录的 `web/` |

### 4.2 `[model]`

| 键 | 含义 |
|---|---|
| `name` | 对外模型名，请求里的 `model` 要匹配它 |
| `aliases` | 额外的别名 |
| `dir` | 模型目录；没单独指定 tokenizer 时取该目录里第一个 `.gguf` |
| `tokenizer_gguf` | 提供 `tokenizer.ggml.*` 的 GGUF，交付配置里指向 `trunk40.gguf` |

### 4.3 `[engine]`

键名就是引擎参数，`_` 对应 `-`；值写 `true` 表示只加开关，`false` 表示不加；
数组用逗号连成一个值。上游新加的参数不用改代码也能用，未知参数会原样传给引擎
（但引擎不认识某个 flag 会直接退出，所以别拼错）。

| 键 | 含义与取值 |
|---|---|
| `exe` | 引擎程序路径，默认同目录的 `strata-engine.exe` |
| `pack` | 原生 pack 目录 |
| `native` / `native_dense_gguf` | 40 层 trunk view 的 GGUF。两个都必须指向 trunk view，只给 `native` 会把 PLE 文件也当成 dense 来源而报重复张量 |
| `ple_gguf` | PLE / n-gram 表。缺它的话第一层 PLE 会被静默跳过，输出质量明显变差 |
| `ple_io` | `direct` 从 SSD 直读，不占内存（交付配置用这个）；`mmap` 映射进内存 |
| `expert_profile` | 专家热度表，`expert_cache = "auto"` 需要它 |
| `expert_cache` | 常驻显存的专家槽数（总共 10,240）。`auto` 按空闲显存决定，也可以写整数 |
| `prefill` | 预填充分块大小（token），`auto` 或 512–16384 |
| `max_context` | 上下文窗口（token）。KV 和验证缓冲随它增大 |
| `kv` | `int8`（默认，显存减半）或 `fp16`。上游也提供 `fp8`（本包编进去了），我们没实机验证，交付配置和调参工具仍用 `int8` |
| `kv_resident` | 每层常驻显存的 KV 位置数，其余在锁页内存里换入换出；0 表示全部驻留 |
| `vram_reserve_mib` | 给系统和驱动预留的显存，自动专家缓存会按它收缩 |
| `parallel` | 并发解码槽数。四档都是 1，见 §5 |
| `spec` | 投机验证窗口：一轮最多验证多少草稿 token（2–16）；启用草稿查找时引擎的实际窗口是它 +2，见 §6.2 |
| `draft` | 投机类型：`dflash2` / `auto`（没有草稿模型时回退 prompt lookup） |
| `draft_model` | DFlash2 草稿模型 pack |
| `draft_tap` | 草稿模型读取特征的位置，Qwen4 必须是 `block-input` |
| `mtp_draft_vocab` | 草稿词表文件，缺了引擎拒绝启动 |
| `draft_conf` | DFlash2 置信度阈值：低了更激进，高了更保守。0.35 是实测最优 |
| `vision` | 引擎允许图片输入（无参开关）。要和 §4.4 一起开 |
| `conversation_cache_mib` | 多会话 KV 缓存的内存预算，0 表示只留上一轮 |
| `conversation_cache_slots` | 缓存的会话槽数 |
| `conversation_cache_min_tokens` | 短于此长度的会话不进缓存 |
| `conversation_cache_rewind_keep` | 回退到较早消息时保留的前缀 token 数 |
| `conversation_cache_park_gain` | 换出/换入会话的收益阈值 |
| `conversation_spill_mib` / `conversation_spill_dir` | 会话状态落盘的容量与目录（用落盘必须给目录） |
| `conversation_spill_persist` | 落盘的会话跨重启保留 |
| `conversation_spill_idle_s` | 落盘开启时，空闲多少秒把当前会话和内存缓存里还没落盘的会话写到 SSD（上游默认 20；0 表示只在正常停止或空间不够时写） |
| `prompt_cache` | 保留的对话检查点份数（每份约百余 MiB 内存） |
| `prompt_cache_every` | 每隔多少 token 存一个检查点 |
| `prompt_cache_tail` / `prompt_cache_spread` | 检查点覆盖尾部 / 分散保存 |
| `cpu_experts` | 专家不在显存里时谁算：`auto`（上游默认）让引擎自己测 CPU 和 PCIe 拷贝哪边快并自动调比例，专家 100% 在显存里时不启动任何 CPU 线程；`0` 强制只用 GPU 从内存拷专家；写整数 N 强制用 N 个 CPU 线程 |
| `extra_args` | 原样追加的引擎参数数组，用于上游新参数 |
| `[engine.env]` | 任意 `STRATA_*` 调优变量，原样进引擎进程 |

### 4.4 `[vision]`

| 键 | 含义 |
|---|---|
| `enabled` | 启用图片编码器。要和 `[engine] vision = true` 一起开 |
| `exe` / `mmproj` | 编码器程序与权重 |
| `gpu` | `true` 时编码器用 GPU，快一些但多占约 1 GB 显存 |
| `threads` | CPU 编码线程数 |
| `max_tokens` | 单图输出的 token 上限 |
| `allow_remote` | 远程 `http(s)` 图片。当前版本不会下载远程图片，只影响报错文案；图片请用 `data:` URL 或本地路径 |
| `max_image_mb` / `max_image_pixels` / `max_images` | 图片大小、像素与数量限制 |

### 4.5 `[agent]`

| 键 | 含义 |
|---|---|
| `enabled` | 是否开放 `/api/agent/*` 调参端点，`false` 时全部 404。与网页上的注入开关无关 |
| `token` | 可选 Bearer token；设置后这些端点要求 `Authorization: Bearer <token>` |

## 5. 四档配置的差别

| 项 | 6 GB | 8 GB | 12 GB | 16 GB |
|---|---|---|---|---|
| `max_context` | 262144 | 262144 | 262144 | 524288 |
| `kv_resident` | 16384 | 32768 | 32768 | 32768 |
| `parallel` | 1 | 1 | 1 | 1 |
| DFlash2 | 关 | 关 | 开（`spec = 8`、`draft_conf = 0.35`） | 开（同） |
| `vram_reserve_mib` | 512 | 700 | 700 | 700 |
| 会话缓存 | 2048 MiB / 4 槽 | 4096 / 8 | 4096 / 8 | 8192 / 16 |
| 会话落盘 | 8 GiB | 16 GiB | 32 GiB | 32 GiB |
| `prompt_cache` | 4 | 6 | 6 | 6 |
| 需要的内存 | 24–32 GB | 24–32 GB | 32 GB | 32–64 GB |

12 GB 是实测过的档（RTX 3060）：加载后空闲显存约 1,147 MiB，专家驻留 4,801 / 10,240，
128-token 请求带预热后均值约 100–110 tok/s，代码类 prompt 能到 150 tok/s 以上。
6 GB / 8 GB / 16 GB 没有实机数据，按显存预算推算，换到对应机器上要按 §6 重测一遍。
为什么 12 GB 不开 `parallel = 2`：每个槽要独占约 0.77 GiB 会话显存，专家驻留从 49% 掉到 36%，
两条并发请求反而更慢（1.56 s 变 2.77 s）。

## 6. 调参

### 6.1 速度由什么决定

1. 专家缓存命中率是第一因素。只有约一半专家能留在显存里，未命中的从内存或 SSD 读
   （监控页的 PCIe 流量就是这个）。显存越紧张，解码越慢。
2. `spec` 决定投机窗口。12 GB 上实测 `spec = 8` 最好，`spec = 6` 慢约 5%，
   `draft_conf` 0.35 综合最好、0.50 在代码类任务上更差。
3. `max_context` 或 `kv = fp16` 变大会挤掉专家缓存。
4. `parallel > 1` 会摊薄专家缓存，单请求变慢；本项目所有档都用 1。
5. `prefill` 大了吞吐高但显存峰值也高，`auto` 通常够。

### 6.2 用工具测，别猜

- `run_benchmark`：真实 chat 路径，固定 prompt。先做一次 16 token 预热（结果里的 `warmup`，不计入
  均值），再按 `runs` 计分，返回逐次 `usage`、`decode_tok_s`、`prompt_ms`、`decode_ms` 和均值。
  默认 `runs = 2`、`max_output_tokens = 128`。短请求抖动大，比较时至少 3 次并看区间。
- `get_system_status` / `get_recent_performance`：`vram_free_mib`、`expert_slots/experts`、
  `expert_cache_mib`、`spec` 与 `mtp_max`、最近请求的速度。
  配置里的 `spec` 不等于引擎报告的值：开着 suffix / lookup 草稿时引擎会把验证窗口加宽 2，
  所以 `INFO.spec` 是实际验证窗口（请求值 +2，最多 8），`mtp_max` 才是配置里请求的值。
  例如 `spec = 4` 报告 `spec=6 mtp_max=4`；这不是改动没生效，不要为了抵消它再减一次。
- 监控页与 `/metrics`：历史曲线、PCIe、功耗、显存、`live` 状态；聊天页“监控”视图的「对话缓存」卡片
  和 `/metrics` 的 `conversation_cache` 给出引擎实际缓存/取回了多少会话（引擎重启后重新计数）。

### 6.3 一次调参的标准动作

1. `get_system_status` + `get_recent_performance`，再 `run_benchmark` 记下基线。
2. 一次只改一项（最多两项），写清预期收益和代价。
3. `preview_config_changes {"changes":[{"path":"engine.spec","value":6}]}` 看行级 diff 和校验结果。
4. `apply_config_and_restart`，把 `get_engine_config` 返回的 `hash` 作为 `expected_hash` 传进去
   （返回 `stale_config` 说明文件被别的窗口改过，先重读）。工具会先按新配置重启并过健康门，
   **成功之后才写文件**；失败就自动恢复原配置重启，磁盘不变。看返回里的
   `applied` / `rolled_back` / `fatal` / `engine_log`。
5. `run_benchmark` 复测，和基线比。
6. 有提升就保留；没有或更差就 `rollback_config` 回到改之前的配置，并说明原因。

### 6.4 常见情况的入手点

| 现象 | 先试 |
|---|---|
| 解码慢，`vram_free_mib` 很小 | 加大 `vram_reserve_mib` 先把显存腾出来；或降 `spec`（每档约 86 MiB 验证缓冲） |
| 长上下文（>64K）变慢 | 检查 `kv_resident` 是否太小，以及 `max_context` 是否真的需要那么大 |
| 预填充慢 | `prefill` 保持 `auto`；手动加大会挤压专家缓存，往往更差 |
| 想同时服务多个客户端 | 不要开 `parallel`，用 `conversation_cache_mib` / `conversation_spill_*` 复用会话；是否真的在复用，看监控页的“对话缓存”卡片或 `/metrics` 的 `conversation_cache.parks / restores / parked`（引擎重启后重新计数） |
| 启动失败或被自动回退 | 降 `max_context` 或 `spec`；`kv` 保持 `int8`；`vram_reserve_mib` 调回默认 |
| 不需要图片 | `vision.enabled = false` 且 `[engine] vision = false`（除非用户要求，默认别关） |

上游 0.2.37 给 sm_86（RTX 30 / A4000）和 sm_75（RTX 20 / Quadro RTX）加了一批默认打开的内核开关，例如 sm_86 的
`STRATA_ATTN_PF`、`STRATA_MMVQ_IL_86Q`、`STRATA_UC_SWZ` 和显存 ≤13 GiB 卡上的 `STRATA_ADAPT_FETCH=2`，以及
W8A8 预填充权重缓存（最多 3072 MiB，但只在空闲显存扣掉这部分后还剩 3 GiB 以上时才分配，小显存卡不会因此超用）。
觉得升级后变慢或行为不对，可以在 `[engine.env]` 里设 `STRATA_DEFAULTS = "026"` 把这一组默认全部退回 0.2.6 的行为做对照，
也可以用 `STRATA_PF_W8A8_CACHE = "0"` 单独关掉 W8A8 权重缓存。调参工具的白名单只改 `[engine]` 的普通键，改环境变量要在配置文件里手动改。
会话落盘文件带有引擎版本号：从旧版本引擎升上来后，`sessions/` 里旧版本写的会话不会复用（直接删掉旧文件即可）。


### 6.5 安全边界

- 工具能改的键只有 17 项（完整列表见 `GET /api/agent/schema`）：
  `engine` 的 `spec`、`draft_conf`、`draft`、`parallel`、`kv`、`kv_resident`、`max_context`、
  `expert_cache`、`prefill`、`ple_io`、`vram_reserve_mib`、`conversation_cache_mib`、
  `prompt_cache`、`vision`，以及 `vision` 的 `enabled`、`gpu`、`threads`。
  模型路径、引擎程序、端口、密钥、网页目录都不在其中。
- 范围限制：`kv` 只允许 `int8` / `fp16`，`parallel` 1–4，`spec` 2–16，
  `max_context` 4096–1048576（256K 以上没有实机数据）。
- 新配置只有真的启动成功才写盘。原文件先备份到 `profiles/.agent-backups/`（毫秒时间戳，留最近 20 个），
  再用 temp+rename 原子写入；`*.last-good` 同样只在启动成功后更新。
- 回退也用同一套流程：恢复**最近一次成功 apply 之前**的备份并重启。
- 重启期间 `/health` 的 `engine.state` 是 `restarting`，请求排队，页面不掉线。
- 回退也失败时报告 `fatal: true`，磁盘仍是原配置；修好之后 `POST /api/agent/restart` 或
  `POST /load` 会清除失败状态。
- 写操作共用一把锁，同时只允许一个，第二个直接返回 `busy`。仍然建议一次只做一件事。
- 写端点只接受本机 Host（或 `allowed_hosts` 里的地址）。远程调用请配 `[agent] token`
  并把 Host 加进允许列表。

## 7. 网页里的调参开关

聊天设置 → “Agent 调参”（默认关）。打开后请求里注入工具列表和基础提示词（当前配置快照、
每项一行摘要、规则），模型可以自己调用工具；关掉后与普通对话完全一样。
页面只负责显示和转发，所有读写都由服务器进程完成。

- 工具循环最多 100 轮，到上限会再发一轮不带工具的请求让模型收尾。
- 同一轮的只读工具并发执行，写操作串行。
- 停止按钮不会取消正在执行的 `apply` / `restart` / `rollback`：它们在服务器端的独立任务里跑完。
- 思考内容、正文和工具组按真实顺序交错显示；工具组运行中展开并计时，结束后折成一行。
- 工具声明用 JSON Schema，`changes` 的 `path` 取值由服务器下发的 schema 生成。

## 8. 边界

- 只支持文本与图片**输入**，不做图片生成；`logprobs`、`n > 1`、JSON schema 输出会返回 400。
- 不支持 `.strata` 官方权重格式；权重固定为 GSQ-RCO IQ3_S + PLE-Q8_0（原因见源码仓库 `docs/MODEL.md`）。
- 控制向量（实验性速度投影）的参数可以透传，但按请求切换和观测没有接，页面上不显示这个开关。
- 不会下载远程图片 URL。
- Windows 7 真机、6/8/16 GB 实机、sm_75/sm_80 实机尚未验证；16 GB 的 512K 需要在 A4000 上复测。
