# 架构

## 1. 总览

```text
                     ┌────────────────────────────────────────────┐
  浏览器 ──HTTP──▶   │ strata-server.exe (Rust)                   │
  OpenAI 客户端 ──▶  │  · OpenAI API / 管理 / 监控 / 静态网页      │
                     │  · tokenizer + chat 模板 + 流式解析         │
                     └───────┬───────────────────────┬────────────┘
                             │ stdin/stdout 行协议    │ stdin/stdout
                     ┌───────▼──────────┐   ┌────────▼───────────┐
                     │ strata-engine.exe│   │ strata-vision.exe  │
                     │ (C++/CUDA 11.4)  │   │ (mmproj 编码器)     │
                     └───────┬──────────┘   └────────────────────┘
                             │ CUDA
                     ┌───────▼──────────┐
                     │ RTX 3060 / A4000 │
                     └──────────────────┘
```

四个进程各司其职，补丁面尽量小：

- **引擎**是上游 Strata 的 C++/CUDA 程序，本项目只以补丁系列修改其构建兼容性，不改推理逻辑。
- **视觉编码器**独立进程，只在有图片时启动/使用；`strata`（GGUF）引擎走 `GENI`，`q4-lite` 引擎走 `image=` 键。
- **服务器**不链接 CUDA，不加载权重；它做 tokenizer、模板、协议、HTTP 和静态资源。
- **网页**是纯静态文件，由服务器同源提供，离线可用。

## 2. 请求路径

```text
messages + 参数
  │
  ├─ strata-chat：Qwen4 模板渲染 → 分段（协议 / 数据）
  ├─ strata-tokenizer：分段编码（协议段识别特殊 token，数据段不识别）
  ├─ strata-engine：GEN <max_new> key=value ... id,id
  │     引擎 → PP / RESUME / T / LP / DONE
  ├─ 流式拆分：思考内容 → 正文 → 工具调用
  ├─ stop 序列（UTF-8 安全）与 detokenizer
  └─ SSE / JSON
```

关键约定：

- **数据段不识别特殊 token**。用户在消息里输入 `<|im_end|>` 只会得到普通文本；这是 Qwen4 参考编码器的语义，由 golden 测试锁定。
- **`GEN` 的 token id 用逗号分隔**，`DONE` 是位置参数（不是 `key=value`）。
- **停止词由服务器匹配**：引擎没有 stop 参数；匹配到后发送 `STOP` 并排空到 `DONE`。
- **多槽并行**：`parallel = 1` 走 `GEN/T/DONE`；`parallel > 1` 走引擎 `--batch N` 的 `BGEN/BT/BDONE`。提示词逐个准入，槽内解码并行，`BSTOP` 按槽停止。正常 `BDONE` 后立即释放槽位。
- **图片独占**：Qwen4 的 `image=` 请求不能进入 `BGEN`。并行模式下，文本请求持 `picture_gate` 读锁，图片请求持写锁并切换到单请求 `GEN`；读写锁保证图片等待已有文本完成且不被后续文本越过，完成后恢复批处理。

## 3. Rust workspace

```text
shell/crates/
├─ strata-server/      HTTP、状态、引擎监理、生成流水线、视觉客户端
│  ├─ main.rs          CLI、配置解析、启动
│  ├─ config.rs        strata.toml（路径相对配置文件解析）
│  ├─ state.rs         设置、指标、请求日志
│  ├─ engine.rs        引擎进程生命周期（懒加载、崩溃计数、load/unload）
│  ├─ generation.rs    队列、GEN 驱动、解码、停止、记录
│  ├─ inference.rs     采样键、stop、思考/正文/工具拆分
│  ├─ vision.rs        strata-vision 客户端、data URL、SVE1
│  └─ routes.rs        OpenAI / 管理 / 监控 / 静态文件
├─ strata-engine/      行协议解析与子进程客户端
├─ strata-tokenizer/   GGUF 读取 + 字节级 BPE
└─ strata-chat/        Qwen4 模板渲染（分段）
```

## 4. 引擎进程

- 首次请求或 `POST /load` 时启动，等待 `READY`（默认 900 秒）。
- 一个 stdout pump 任务持有引擎输出，解析后转发给当前请求。
- 引擎崩溃：计数 3 次/10 分钟进入 `failed`，停止自动重启；`/unload` + `/load` 可复位。
- `STOP` 取消当前生成；`QUIT` 用于卸载。
- stderr 写入 `logs/engine.log`（与服务器同目录）。

## 5. 视觉

- 输入：`data:` URL、`file://`、本地路径；远程 URL 默认拒绝。
- `strata`（GGUF）引擎：`strata-vision.exe` 逐图 `ENC`，输出 SVE1，多图按顺序拼接成一个文件，随 `GENI` 传给引擎。
- q4-lite 引擎：图片写成临时文件，以 `image=<path>` 键传入，由引擎自己编码。
- 临时文件在请求结束时删除。

## 6. 配置

`strata.toml` 的 `[server]`、`[model]`、`[engine]`、`[vision]` 四节。路径类引擎参数（`pack`、`native`、`ple_gguf`、`expert_profile` 等）相对配置文件目录解析，因此发布目录可以整体移动。

优先级：命令行 > 环境变量 > 配置文件 > 引擎默认值。

## 7. Windows 7 与 CUDA 11.4

- **补丁系列**（`patches/series`）让上游在 CUDA 11.4 / C++17 / MSVC 14.29 下编译，并替换 Win10 才有的 CPU Sets API。
- **多架构 fatbin**：默认包含 sm_75 / sm_80 / sm_86 原生 cubin 与 sm_86 PTX；构建结束用 `cuobjdump` 验证实际内容。sm_52–70 的上游实验路径不进入稳定包。
- **VC-LTL5 + YY-Thunks**：引擎与视觉静态链接 CRT（`/MT`），服务器用 `-Z build-std` 构建，最终导入仅系统 DLL。
- **q4-lite**：`.strata` 引擎同样在 CUDA 11.4 下编译（`patches/0006`），Rust 侧用 `[engine] kind = "q4lite"` 选择。
- **审计**：`tools/win7_audit.py` 检查导入表；`YY.Depends.Analyzer` 以 6.1.7600 为目标复核。

详见 [WIN7.md](WIN7.md) 与 [PATCHING.md](PATCHING.md)。

## 8. 发布布局

`tools/package.ps1` 产出的目录就是运行所需的全部程序与配置，整目录可原样搬移：

```text
strata-win7-<version>-x64/
├─ strata-server.exe / strata-engine.exe / strata-vision.exe / strata-device.exe
├─ cudart64_110.dll / cublas64_11.dll / cublasLt64_11.dll
├─ web/                       对话页、监控页、独立监控页、离线资源
├─ profiles/strata-*.toml     6 / 8 / 12 / 16 GB 四档配置
├─ strata.toml                默认配置（16 GB），路径相对自身解析
├─ start.bat, start-*.bat     双击启动（按档位选一个）
├─ MODEL.txt                  权重来源、sha256、获取方式
├─ LICENSE / NOTICE / VERSION / WIN7-README.txt / AGENT_GUIDE.md / SHA256SUMS
└─ （运行期）logs/、sessions/  # 不在清单里，可删
```

模型权重与 `mmproj-BF16.gguf` 不随发布包分发，按 `MODEL.txt` 取；
`expert-profile.bin`、`draft_vocab.bin` 由 `-MetadataDir` 指定时附带（它们由权重派生，不是权重本体）。

## 9. 调参 Agent（0.2.3）

自包含的三层协同，工具实现只在服务器进程内；浏览器只显示与转发。

```
WebUI（开关、注入、Agent Loop、工具卡片）
        │  tools[] + 系统提示词；tool_calls → 执行 → 结果回填（≤100 轮）
        ▼
strata-server.exe  agent.rs
        │  schema 白名单 → TOML 行级补丁（保留注释）→ 备份 → EngineConfig/Live 替换
        │  重启健康门（READY + 1-token smoke）→ 失败自动恢复原配置重启；回退失败 = fatal（页面不死）
        ▼
profiles/*.toml + strata-engine.exe + strata-vision.exe
```

关键的可变点：`EngineSupervisor.cfg`（RwLock）与 `parallel`（AtomicU32）在 `reconfigure()` 时整体替换；
`AppState.live`（RwLock<Live>）承载运行期可变的 ctx/vision 等字段，其余 Settings 不变；
`AppState.vision`（RwLock<Option<Arc<VisionService>>>）在视觉配置变化时重建（编码器懒启动）。
`AgentShared.op` 串行化写操作；`agent.restarting` 与 `last_report` 供页面轮询。
`last-good` 只在启动成功后写入；`rollback` 恢复最近一次修改前的备份，而非仅仅“上次能启动的配置”。
