# 部署与调参手册

这份文件随发布包分发，写给在目标机器上部署、运维、调参的人（包括代你干活的 Agent）。
它说明包里每个文件是什么、配置文件里每一项是什么意思、四档配置的差别、
以及怎么用内置的调参工具把参数调到合适为止。

## 1. 这是什么

一个能在 Windows 7 SP1 x64 上跑的本地大模型推理服务：

- 推理内核是上游开源项目 [Strata](https://github.com/Niko1221/Strata)（本包锁定 v0.2.49，
  引擎 0.1.101）。本仓库用一组补丁让它能在 CUDA 11.4 + 驱动 474.11 + sm_75/sm_80/sm_86 上编译，
  推理逻辑没有改动。
- `strata-server.exe` 是外壳：OpenAI 兼容 API、对话页与监控页、托管引擎和图片编码器进程。
- 模型固定为 Qwen4-35B-A3B：GSQ-RCO IQ3_S 权重 + Q8_0 的 PLE 表 + DFlash2 草稿模型 +
  视觉编码器 `mmproj-BF16.gguf`（CPU 运行）。上游其他模型家族（如 Hy4.1-Flash、Muse-Glimmer、DeepSeek-V4.1、
  Inkling、NemoChonk）的代码没有编进来（`STRATA_BUILD_*` 全部显式 OFF），只认 Qwen4-35B-A3B 的权重。
- 能力：256K 上下文（16 GB 档 512K）、KV 用 int8、PLE 从 SSD 直读不占内存、图片输入、
  多会话缓存与磁盘落盘、监控指标、内置调参 Agent。

## 2. 目录里的东西

```text
strata-server.exe        外壳：HTTP、网页、进程管理
strata-engine.exe        推理引擎（Strata 0.1.101，GGUF 路线，sm_75/sm_80/sm_86）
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
| `prefill` | 预填充分块大小（token），`auto` 或 512–32768（引擎硬上限 65280，调参白名单收到 32768） |
| `max_context` | 上下文窗口（token）。KV 和验证缓冲随它增大 |
| `kv` | `int8`（默认）/ `fp16` / `fp8` / `q4_0` / `k8v4`。3060 实测 13K 全新提示预填充：`int8` 约 1,727 tok/s 最快，`q4_0` 约 1,530（-11%，多约 120 专家槽）、`k8v4` 约 1,433（-17%，多约 60 槽），`fp8` 只有约 1,187（-31%）且槽数不变 |
| `kv_resident` | 每层常驻显存的 KV 位置数，其余在锁页内存里换入换出；0 表示全部驻留 |
| `kv_grow` | 布尔开关：KV 显存按需增长。上游只在 `kv_resident = 0` 时采用它，配 `kv_resident = 32768` 时写了也不生效 |
| `vram_reserve_mib` | 给系统和驱动预留的显存，自动专家缓存按它收缩。6g/8g 档故意不写它：不写才启用上游的小卡自适应（自动下调预留或给提示路径配小块缓冲），显式写数值会关掉这套逻辑 |
| `parallel` | 并发解码槽数。四档都是 1，见 §5 |
| `spec` | 投机验证窗口：一轮最多验证多少草稿 token（2–16）；启用草稿查找时引擎报告窗口常是它 +2，见 §6.2。12/16 GB 档取 8，6/8 GB 小缓存档取 4 |
| `draft` | 投机类型：`dflash2` / `auto` / `mtp`。Qwen4 原生 pack 只实测过 `dflash2`；`mtp` 要另配 MTP 目录；没有草稿模型时 `auto` 回退 prompt lookup |
| `draft_model` | DFlash2 草稿模型 pack |
| `draft_tap` | 草稿模型读取特征的位置，Qwen4 必须是 `block-input` |
| `mtp_draft_vocab` | 草稿词表文件，缺了引擎拒绝启动 |
| `draft_conf` | DFlash2 置信度阈值：低了更激进，高了更保守。0.35 是实测最优 |
| `vision` | 引擎允许图片输入（无参开关）。要和 §4.4 一起开 |
| `conversation_cache_mib` | 多会话 KV 缓存的内存预算，0 表示只留上一轮 |
| `conversation_cache_slots` | 缓存的会话槽数 |
| `conversation_cache_min_tokens` | 短于此长度的会话不进缓存 |
| `conversation_cache_min_free_mib` | 往内存放会话缓存前要求系统至少还剩这么多空闲物理内存（MiB），不够就先不缓存或落盘（默认 2560，四档统一写 4096） |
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
| DFlash2 | 开（`spec = 4`、`draft_conf = 0.35`） | 开（同 6 GB） | 开（`spec = 8`、`draft_conf = 0.35`） | 开（同 12 GB） |
| `vram_reserve_mib` | 不写（自适应） | 不写（自适应） | 384 | 700 |
| 会话缓存 | 2048 MiB / 4 槽 | 4096 / 8 | 4096 / 8 | 8192 / 16 |
| 会话落盘 | 8 GiB | 16 GiB | 32 GiB | 32 GiB |
| `prompt_cache` | 4 | 6 | 6 | 6 |
| 需要的内存 | 24–32 GB | 24–32 GB | 32 GB | 32–64 GB |

四档都把 `cpu_experts = "auto"`、`conversation_spill_idle_s = 20`、`conversation_cache_min_free_mib = 4096` 显式写出，
方便网页和调参 Agent 直接读到当前值（数值与上游默认一致）。

12 GB 档在 RTX 3060 上实测（上游引擎 0.1.90，IQ3_S + Q8_0 PLE，`vram_reserve_mib = 384`）：
专家驻留约 5,263 / 10,240（51.4%），加载后引擎侧报告空闲显存约 571 MiB；26K 全新提示 + 256 token 输出期间整卡最低剩余物理显存约 1,373 MiB。
短请求 160 token 带预热的逐次解码均值
约 124–128 tok/s（`reserve = 700` 基线为 116–121 tok/s，提升约 6–8%），代码型提示更高；13K 全新提示预填充约 1,720 tok/s。
为什么 6g/8g 也开 DFlash2 且用 `spec = 4`：在 3060 上固定专家槽模拟小卡实测，8g 规模下开 DFlash2（`spec = 4`）
在 1,055–1,372 槽时解码均值约 67.6–91.2 tok/s，而不开 DFlash2 即使在更多槽（1,372–1,688 槽）也只有约 39.1–57.7 tok/s；
同一 1,372 槽下 `spec = 4`（88.0 tok/s）优于 `spec = 8`（69.1 tok/s）。6g 规模下（370–474 槽）开 DFlash2 约 62.9–69.9 tok/s，
不开只有约 34.3 tok/s。窗口小验证开销小，草稿接受率依然很高。

为什么 6g/8g 不写 `vram_reserve_mib`：上游源码对未显式传 `--vram-reserve-mib` 的情况有专门的小卡保护
（专家槽不足以借出提示缓冲时自动把预留从 700 下调到最低 300 MiB，或按 1024/512/256 小块提示缓冲的实际字节数先留缓冲再分专家槽，
并把借用保留槽数降到 16），手写 `vram_reserve_mib` 会让这套保护失效。layer-major 预填充在运行时也只会在
`cudaMemGetInfo` 空闲显存减去安全余量内分配超块，用完即释放；小专家缓存长提示越界缺陷上游自 v0.2.40 起已原生修复。

6 GB / 8 GB / 16 GB 没有对应物理机：上述结论来自源码规则核对加 3060 固定槽位代理实测，换到目标机器上务必先按 §6.2 跑
`run_benchmark` 和一次长提示复测；16g 的 `vram_reserve_mib` 取上游默认 700 未做压缩。若 6 GB 真机特别吃紧，可把 `max_context` 降到 131072。
为什么 12 GB 不开 `parallel = 2`：每个槽要独占约 0.77 GiB 会话显存，专家驻留从 49% 掉到 36%，
两条并发请求反而更慢（1.56 s 变 2.77 s）。

## 6. 调参

### 6.1 速度由什么决定

1. 专家缓存命中率是第一因素。只有约一半专家能留在显存里，未命中的从内存或 SSD 读
   （监控页的 PCIe 流量就是这个）。显存越紧张，解码越慢。
2. 投机解码对 12 GB 档贡献巨大：关掉 DFlash2（退回 lookup）实测均值只有约 73 tok/s，开 DFlash2 约 124–128 tok/s。
   窗口与阈值在引擎 0.1.90 上复测：`spec = 8` 优于 `spec = 4`（约 124.5 对 119.1 tok/s），`draft_conf = 0.35` 优于 0.25 / 0.50
   （后两者约 112.5 / 114.0 tok/s）。所以 12g/16g 保持 `spec = 8`、`draft_conf = 0.35`；6g/8g 专家槽少，用小窗口 `spec = 4` 更划算。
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
| 解码慢、专家槽少 | 先看是否有别的程序占显存，或把 `kv_resident` 调小腾槽；6g/8g 不要随手写死 `vram_reserve_mib`（会关掉小卡自适应）；也可降 `spec` 缩小验证窗口 |
| 长上下文（>64K）变慢 | 检查 `kv_resident` 是否太小，以及 `max_context` 是否真的需要那么大 |
| 预填充慢 | `prefill` 保持 `auto`；手动加大会挤压专家缓存，往往更差 |
| 想同时服务多个客户端 | 不要开 `parallel`，用 `conversation_cache_mib` / `conversation_spill_*` 复用会话；是否真的在复用，看监控页的“对话缓存”卡片或 `/metrics` 的 `conversation_cache.parks / restores / parked`（引擎重启后重新计数） |
| 启动失败或被自动回退 | 降 `max_context` 或 `spec`；`kv` 保持 `int8`；6g/8g 删掉 `vram_reserve_mib` 恢复自适应，12g/16g 调回默认预留 |
| 不需要图片 | `vision.enabled = false` 且 `[engine] vision = false`（除非用户要求，默认别关） |

上游 0.2.49（引擎 0.1.101）在 sm_86（RTX 30 / A4000）上默认打开一批内核开关，例如 `STRATA_KQP_CUDA=1`、
`STRATA_KQP_CUDA_FAST=1`、`STRATA_ATTN_PF`、`STRATA_MMVQ_IL_86Q`、`STRATA_UC_SWZ`、`STRATA_PF_FUSE_COMBINE_WRITE=1`、
`STRATA_PF_FUSE_INJECT=1`、`STRATA_SPEC_COST=1`（v0.2.45 起的投机窗口代价自适应），显存 ≤13 GiB 的 sm_86/sm_89 默认
`STRATA_ADAPT_FETCH=2`，以及 W8A8 预填充权重缓存（最多 3072 MiB，但只在空闲显存扣掉这部分后还剩 3 GiB 以上时才分配，小显存卡不会因此超用）。
`STRATA_RTX30_Q4` 自 v0.2.45 起在 sm_86 上不再默认开启（需显式 `"1"` 才走 RTX30 Q4 优化路径，`STRATA_RTX30_Q4_EXACT=1` 为位级一致的精确模式）；
`STRATA_PF_GEMM_W8A8` 自 0.2.44 起在 sm_86 上不再默认开启（上游 #10804：自动开启会掉 128K 深上下文召回），其他卡型仍默认开。
启动时默认走统一启动通道（`STRATA_UNIFIED_STARTUP`，一次整层读取同时填 GPU 缓存和内存补集），设 `"0"` 可退回旧流程对照。
KV 默认自动驻留/溢出（`STRATA_KV_AUTO_RESIDENT=1`）；稠密矩阵默认放进单块显存（`STRATA_NATIVE_DENSE_ARENA=1`）。
DFlash2 Tree-16 校准
（`STRATA_DF2_TREE16_CAL=1`）只在 ≥20 GiB 的 Ampere/Ada 卡上默认开，12/16 GiB 卡默认不设（可手动试）；
QSA 选块 H16 核（`STRATA_QSA_SELECT_H16`）、QSA 索引融合（`STRATA_QSA_INDEX_FUSE`）、L2 预取（`STRATA_L2_LOADER`）、
路由融合（`STRATA_ROUTER_FUSE`）、late-Z、gate 低优先级等只在 sm_120 上默认开，sm_86 默认不设。
觉得升级后变慢或行为不对，可以在 `[engine.env]` 里设 `STRATA_DEFAULTS = "026"` 把这一组默认全部退回 0.2.6 的行为做对照，
也可以用 `STRATA_PF_W8A8_CACHE = "0"` 单独关掉 W8A8 权重缓存。
调参 Agent 可以直接改上面 §6.5 列出的 34 个白名单环境变量（`engine.env.STRATA_*`，值必须是字符串），其余环境变量手动改配置文件。
在 3060 12g（IQ3_S）上实测过把这套环境变量照搬进配置：`STRATA_PF_GEMM_W8A8=0` + `STRATA_RTX30_Q4=0` 会让 13K 预填充从约 1,727 掉到约 1,511 tok/s，
只开三个 `STRATA_KQP_*` 会让解码均值从约 117 掉到 110 tok/s。所以默认四档不设这些覆盖，保持引擎默认。
会话落盘文件带有引擎版本号：从旧版本引擎升上来后，`sessions/` 里旧版本写的会话不会复用（直接删掉旧文件即可）。


### 6.5 安全边界

- 工具能改的键共 97 项，机器可读列表与每项中文说明、范围、默认值见 `GET /api/agent/schema`
  （支持 `?q=关键词` 过滤查详细说明）。按用途分：
  - 投机解码与草稿（17 项）：`spec`、`draft`、`draft_conf`、`draft_cap`、`draft_tap`、`draft_fallback`、
    `draft_rule`、`draft_mtp_spec`、`draft_mtp_min_p`、`spec_min_p`、`mtp_max_t`、`mtp_hnorm`、
    `suffix_draft`、`lookup_chain`、`lookup_chain_min`、`lookup_max_t`、`spec_long_ctx`。
  - 并发、KV、上下文与显存（9 项）：`parallel`、`max_context`、`kv`、`kv_resident`、`kv_grow`、
    `vram_reserve_mib`、`vram_elastic`、`vram_segment_mib`、`ram_keep_gib`。
  - 专家缓存、内存与 CPU（13 项）：`expert_cache`、`ple_io`、`expert_cache_per_layer`、`pcie_frac`、
    `cpu_experts`、`adapt_min_gain`、`adapt_swaps`、`adapt_every`、`adapt_async`、`pool_workers`、
    `pool_tasks`、`pool_affinity`、`host_core`。
  - 预填充（2 项）：`prefill`、`prefill_head_alias`。
  - 会话缓存与落盘（17 项）：`conversation_cache_*`（`mib`/`slots`/`min_tokens`/`min_free_mib`/`park_gain`/
    `rewind_keep`/`swap_block_mib`）、`conversation_spill_*`（`mib`/`persist`/`idle_s`）、
    `session_min_free_mib`、`session_save_reclaim`、`prompt_cache`、`prompt_cache_every`、
    `prompt_cache_tail`、`prompt_cache_spread`、`short_read`。
  - 引擎环境变量（34 项，`engine.env.STRATA_*`）：`STRATA_ADAPT_FETCH`、`STRATA_PF_GEMM_W8A8`、
    `STRATA_PF_W8A8_CACHE`、`STRATA_RTX30_Q4`、`STRATA_RTX30_Q4_EXACT`、`STRATA_KQP_CUDA`、`STRATA_KQP_CUDA_EXACT`、
    `STRATA_KQP_CUDA_FAST`、`STRATA_KQP_PARALLEL`、`STRATA_DEFAULTS`、`STRATA_ADAPT_PROMPT_WARM`、`STRATA_PF_ALIAS`、
    `STRATA_UNIFIED_STARTUP`、`STRATA_KV_AUTO_RESIDENT`、`STRATA_RESIDENT_HEADROOM_GIB`、`STRATA_PREFILL_CPU_SHARE`、
    `STRATA_NATIVE_DENSE_ARENA`、`STRATA_Q8_PACKED`、`STRATA_SPEC_COST`；v0.2.49 新增 15 个：
    `STRATA_QSA_SELECT_H16`、`STRATA_DF2_HEAD_Q4`、`STRATA_DF2_TREE16_CAL`、
    `STRATA_PLE_BATCH_FUSED`、`STRATA_PLE_DEDUP`、`STRATA_AMPERE_I8_WCACHE_MIB`、`STRATA_MMVQ_IL_75_PF`、
    `STRATA_EXPERT_CACHE_BANKED`、`STRATA_FILE_CACHE_MIB`、`STRATA_HC_TRIGGER`、
    `STRATA_QSA_INDEX_FUSE`、`STRATA_L2_LOADER`、`STRATA_ROUTER_FUSE`、`STRATA_LATE_Z`、`STRATA_GATE_LOW`。
  - 视觉（5 项）：`engine.vision` 与 `vision` 的 `enabled`、`gpu`、`threads`、`max_tokens`。
  模型路径、草稿/pack 路径、`extra_args`、引擎程序、`kind`、端口、密钥、网页目录都不在白名单里。
- 取值注意：`engine.env.*` 的值**必须是字符串**（例如 `"0"`、`"1"`、`"026"`），传给整数会报类型错误；
  `bool` 项 `true`/`false` 对应开关的开启/关闭。`kv` 允许 `int8` / `fp16` / `fp8` / `q4_0` / `k8v4`，`parallel` 1–4，`spec` 2–16，
  `draft` 允许 `dflash2` / `auto` / `mtp`（`mtp` 需要额外配 `--mtp` 目录，DFlash2 档没配，别直接切），
  `ple_io` 允许 `direct` / `mmap` / `ram` / `anon`（后三种会大量占内存，慎用）。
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
