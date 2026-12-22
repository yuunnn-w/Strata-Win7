# 架构

## 1. 进程

```text
浏览器 / OpenAI 客户端
        │ HTTP
        ▼
strata-server.exe（Rust）
   接口、tokenizer、对话模板、流式解析、网页、指标
        │ stdin/stdout 行协议                │ stdin/stdout
        ▼                                   ▼
strata-engine.exe（C++/CUDA 11.4）    strata-vision.exe（CPU 图片编码器）
        │ CUDA
        ▼
   sm_75 / sm_80 / sm_86 显卡
```

服务器不链接 CUDA，也不加载权重；它只做协议、文本处理和进程管理。引擎是上游 Strata 的程序，
引擎程序来自上游 Strata，本仓库的补丁主要做 CUDA 11.4 / C++17 / Win7 兼容适配，另有一处修复上游小缓存预填充越界的缺陷（`0008`，见 [PATCHING.md](PATCHING.md)）。图片编码器是独立进程，只在请求里有图片时使用。
网页是静态文件，由同一个服务器提供，离线可打开。

`strata-device.exe`（也是上游程序）只用来列出显卡，不参与推理路径。

## 2. 一次请求

```text
messages + 参数
  ├─ strata-chat      按 Qwen4 模板渲染，切出协议段和数据段
  ├─ strata-tokenizer 分段编码：协议段识别特殊 token，数据段不识别
  ├─ strata-engine    GEN <max_new> key=value … <id,id,…>
  │                   引擎回 PP / RESUME / T / LP / DONE
  ├─ 拆分             思考内容 / 正文 / 工具调用
  ├─ 停止词           服务器端匹配（引擎没有 stop 参数），命中后发 STOP 并排空到 DONE
  └─ SSE 或 JSON
```

几个固定的约定：

- 数据段不识别特殊 token。用户正文里写 `<|im_end|>` 只会得到普通文本。这是 Qwen4 参考编码器的语义，
  由 golden 测试锁住。
- `GEN` 的 token id 用逗号分隔，`DONE` 的字段是位置参数而不是 `key=value`。
- 单流走 `GEN` / `T` / `DONE`。配置 `parallel > 1` 时服务器带引擎 `--batch N`，走 `BGEN` / `BT` / `BDONE`：
  提示词逐个准入，槽内解码并行，按槽 `BSTOP`，正常 `BDONE` 后立即释放槽。四档交付配置都是单流。
- 图片请求不能进 `BGEN`。并行模式下文本持读写锁的读侧，图片持写侧并切回单请求 `GEN`，结束后恢复批处理。

## 3. 代码结构

```text
shell/crates/
├─ strata-server/     主程序
│   main.rs           命令行、读配置、启动
│   config.rs         strata.toml 的解析，路径相对配置文件解析
│   state.rs          运行期状态、指标、请求日志
│   engine.rs         引擎进程：懒加载、崩溃计数、load/unload、重启换配置
│   generation.rs     队列与单请求路径
│   generation_batch.rs  多槽批处理路径
│   inference.rs      采样参数、停止词、思考/正文/工具拆分
│   vision.rs         strata-vision 客户端、data URL、SVE1 文件
│   agent.rs          调参工具的服务器端实现
│   hardware.rs       nvidia-smi / sysinfo 采样
│   routes.rs         HTTP 路由与静态文件
├─ strata-engine/     行协议解析与子进程客户端（client.rs / batch.rs / protocol.rs）
├─ strata-tokenizer/  GGUF 元数据与字节级 BPE（gguf.rs / bpe.rs）
└─ strata-chat/       Qwen4 模板渲染与分段（render.rs）

patches/      上游补丁系列，series 文件是顺序
web/          对话页与监控页，从上游 MIT 网页改写
profiles/     四档显存配置
tools/        构建、打包、审计、补丁检查脚本
docs/         文档
UPSTREAM.lock 上游 repo / tag / commit / 版本号
```

网页的来源与差异见 [web/UPSTREAM.md](../web/UPSTREAM.md)。

## 4. 引擎进程管理

- 第一次请求或 `POST /load` 时启动引擎，等 `READY`（默认最多 900 秒）。
- 一个后台任务独占引擎的 stdout，解析后转给当前请求；stderr 追加到 `logs/engine.log`。
- 10 分钟内崩溃 3 次进入失败状态，不再自动重启；`/unload` 加 `/load` 或 `/api/agent/restart` 可以清除。
- `STOP` 取消正在生成的内容，`QUIT` 用于卸载。

## 5. 图片输入

支持的来源是 `data:` URL、`file://` 和本地路径；远程 `http(s)` 默认拒绝（防 SSRF），
需要时在 `[vision] allow_remote = true` 打开。

GGUF 引擎的路径：`strata-vision.exe` 用 `ENC` 逐图编码，输出 SVE1 嵌入文件，多图按顺序拼成一个文件，
请求走 `GENI`。视觉参数在 `[vision]` 段里配置，编码器常驻但默认用 CPU，不占显存。

## 6. 配置

一个 TOML 文件，四节：`[server]`、`[model]`、`[engine]`、`[vision]`，调参工具另有 `[agent]`。
路径类参数相对配置文件所在目录解析，因此发布目录整体搬移后仍然可用。
生效顺序：命令行 > 环境变量 > 配置文件 > 引擎默认值。细节见 [CONFIG.md](CONFIG.md)。

## 7. Windows 7 与 CUDA 11.4

三件事让上游能在 Win7 上跑起来：

- 补丁系列（`patches/series`）：CUDA 12 才有的 launch / graph / driver-entry API 用兼容头覆盖，
  C++20 写法改成 C++17，Win10 的 CPU Sets API 换成运行时探测加回退；另有 layer-major 小缓存越界修复（0008）。
- 一个 fatbin 覆盖 sm_75 / sm_80 / sm_86：构建脚本用 `-DCMAKE_CUDA_ARCHITECTURES=75-real;80-real;86-real;86-virtual`，
  结束后用 `cuobjdump` 检查产物里真的有对应 cubin 和 PTX。
- CRT 与 API 回退：引擎和视觉静态链接 CRT（`/MT`）并链接 VC-LTL5 与 YY-Thunks；
  Rust 侧用 `x86_64-win7-windows-msvc` 目标加 `-Z build-std`。

`tools/win7_audit.py` 检查四个程序（引擎、设备工具、视觉、服务器）的导入表，必须没有任何 Win8+ API 与 UCRT 符号。
细节见 [WIN7.md](WIN7.md) 与 [PATCHING.md](PATCHING.md)。

## 8. 发布目录

`tools/package.ps1` 产出的目录就是运行所需的全部程序和配置，不含权重：

```text
strata-win7-<version>-x64/
├─ strata-server.exe  strata-engine.exe  strata-vision.exe  strata-device.exe
├─ cudart64_110.dll  cublas64_11.dll  cublasLt64_11.dll
├─ web/                      对话页、监控页、离线资源
├─ profiles/strata-*.toml    四档显存配置
├─ strata.toml               默认配置（16 GB 档：参数与 profiles/strata-16g.toml 相同，只有路径不带 `../`）
├─ start.bat  start-{6g,8g,12g,16g}.bat
├─ MODEL.txt  WIN7-README.txt  AGENT_GUIDE.md
├─ LICENSE  NOTICE  VERSION  SHA256SUMS
├─ sessions/README.txt         落盘目录的说明；目录本身和里面的会话是运行期生成的
└─ logs/                       引擎 stderr，运行期生成
```

`SHA256SUMS` 覆盖上面每一项（除清单自身）；`logs/`、`sessions/` 里的会话、
`profiles/.agent-backups/` 与 `*.last-good` 是运行期产物，不进清单，可以随时删。
`tools/sync_delivery.py` 用同一批来源刷新本机长期使用的交付目录（权重已经在里面），
只重写与仓库或构建产物不一致的文件，见 [BUILD.md](BUILD.md) 第 7 节。

`web/UPSTREAM.md` 是给维护者看的网页来源与合并记录，只留在源码仓库，打包时会被去掉。
权重和 `mmproj-BF16.gguf` 不分发，按 `MODEL.txt` 取。`-MetadataDir` 指向一个模型目录时，
包里会附带 `expert-profile.bin` 与 `draft_vocab.bin`：它们由权重派生、不是权重本身，
但没有它们 DFlash2 与自动专家缓存会拒绝启动。

## 9. 调参 Agent

三层，工具的实现只在服务器进程里，浏览器只显示和转发。

```text
网页：开关、注入工具与基础提示词、Agent 循环、工具卡片
   │  tool_calls → 执行 → 结果回填（最多 100 轮）
   ▼
strata-server.exe 的 agent.rs
   │  白名单校验 → 保留注释的 TOML 行级补丁 → 备份 → 换 EngineConfig
   │  重启后先过健康门（READY + 一个 token 冒烟），失败就把运行期恢复成原配置
   ▼
profiles/*.toml + strata-engine.exe + strata-vision.exe
```

要点：

- 新配置只有在引擎真的起来并通过健康门之后才写盘；失败时磁盘从未改动，运行期回到原配置。
- 回退也失败时报告 `fatal: true`，服务和页面不死，磁盘仍是原配置。
- 写操作共用一把锁，同时只允许一个；`get_engine_config` 返回的 `hash` 可以作为 `expected_hash`
  防止并发覆盖。
- 可改的键是一个白名单（73 项：引擎/视觉数值、布尔、枚举参数，以及 10 个只允许字符串值的 `engine.env.STRATA_*` 环境变量），
  模型路径、程序路径、`extra_args`、端口、密钥、网页目录都不在其中。环境变量改的是子进程环境，重启后生效；
  前端给模型读的工具结果按紧凑文本拼装，`get_config_schema` 支持传 `q` 过滤查完整说明，避免条目多时被截断。

接口契约见 [API.md](API.md) 第 7 节，用法见 [AGENT_GUIDE.md](AGENT_GUIDE.md)。
