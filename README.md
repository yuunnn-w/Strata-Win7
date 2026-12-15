# Strata-Win7

在 **Windows 7 SP1 x64** 上运行 [Strata](https://github.com/Niko1221/Strata) 的 Qwen4-35B-A3B 推理引擎，并附带一个 Rust 实现的 OpenAI 兼容服务器、对话页和监控页。

交付引擎是 **sm_75 / sm_80 / sm_86** 多架构 fatbin，参考硬件为 RTX 3060 12 GB（开发验证）与 RTX A4000 16 GB（目标）。使用 474.11 驱动与 CUDA 11.4.2；sm_75 / sm_80 已编译但尚未实机验证。

> 许可证：**GPL-3.0-only**。上游 Strata 为 MIT；VC-LTL5、YY-Thunks、网页组件等第三方许可见 [`NOTICE`](NOTICE)。

## 特性

- **OpenAI 兼容 API**：`/v1/chat/completions`（流式/非流式、工具调用、思考内容、停止词、usage）、`/v1/completions`、`/v1/models`。
- **多槽并行**：`parallel = N` 时用引擎的 `--batch N` 与 `BGEN/BT/BDONE`，提示词逐个准入、解码并行；Qwen4 图片请求等待批槽空闲后独占执行；`parallel = 1` 保持单请求路径。
- **长上下文 Agent**：256K 上下文、`kv=int8`、`kv_resident=32768`（KV 在 RAM/VRAM 流式）、PLE 始终从 SSD 读（`ple_io="direct"`）。
- **四档显存配置**：6 / 8 / 12 / 16 GB 的 `profiles/strata-*.toml`，12 GB 与 16 GB 默认带 DFlash2 草稿。
- **视觉输入**：`image_url` 的 data URL 或本地路径，由 `strata-vision` 编码后交给引擎；也支持 q4-lite 引擎自带的 `image=` 路径。
- **对话页与监控页**：默认中文、离线可用、无 CDN、无 Node 运行时；适配 Win7 的 Chrome 109 / Firefox 115 ESR。
- **引擎参数全量可达**：类型化参数 + `[engine]` 表 + `--engine-arg` 透传，覆盖上游全部 flag。
- **可复现的补丁系列**：上游固定 commit + `patches/series`，逐个补丁可审查、可重放。
- **周更 CI**：上游漂移立即失败并熔断，发布最多保留 4 个 release。

## 运行要求

| 组件 | 版本 |
|---|---|
| 系统 | Windows 7 SP1 x64（开发机 Windows 10/11 亦可） |
| 显卡 | sm_75 / sm_80 / sm_86；参考 RTX 3060 12 GB / RTX A4000 16 GB |
| 驱动 | 474.11（Win7 最后的 R470 分支） |
| 运行库 | 随包提供 CUDA 11.4 的 `cudart64_110.dll`、`cublas64_11.dll`、`cublasLt64_11.dll` |
| 构建 | VS2019 16.11（MSVC 14.29）、CUDA 11.4.2、CMake、Ninja、Rust（nightly 用于 Win7 目标） |

## 快速开始（发布包）

1. 解压发布包到任意目录（路径不要有中文也可以，但建议短路径）。
2. 把模型文件放进同一目录（`MODEL.txt` 列出需要的文件和来源）；发布包本身不含权重。
3. 双击 `start.bat`（默认 16 GB 配置），或按显存选 `start-6g.bat` / `start-8g.bat` / `start-12g.bat` / `start-16g.bat`。

4. 打开 <http://127.0.0.1:8080/>（对话）与 <http://127.0.0.1:8080/monitor.html>（监控）。
5. OpenAI 客户端把 base URL 指向 `http://127.0.0.1:8080/v1`；默认不需要 API key，绑定非回环地址时必须设置。

## 从源码构建

```powershell
# 1. 取上游并应用补丁（也可直接运行 build-engine.ps1，它会读 UPSTREAM.lock）
git clone https://github.com/Niko1221/Strata.git vendor/strata
git -C vendor/strata checkout 3f72fa282604d2405e00a73c928c5076bc0c0df0
Get-Content patches/series | ForEach-Object { git -C vendor/strata apply "patches/$_" }

# 2. 引擎（q4_lite 几何，CUDA 11.4，Win7 CRT）
.\tools\build-engine.ps1

# 3. 视觉编码器
.\tools\build-vision.ps1

# 4. Rust 服务器（Win7 目标；不加 -Win7 则构建普通 Windows 版本）
.\tools\build-shell.ps1 -Win7

# 5. 打包
.\tools\package.ps1 -EngineBuild build\engine `
  -VisionExe build\vision\bin\strata-vision.exe `
  -ShellExe shell\target\x86_64-win7-windows-msvc\release\strata-server.exe `
  -Out dist
```

详细步骤与已知坑见 [`docs/BUILD.md`](docs/BUILD.md)。

## 配置

项目根目录的 [`strata.toml`](strata.toml) 是默认配置，服务器启动时自动读取（`--config` 指定其他文件，`--no-config` 关闭）。路径类引擎参数相对于配置文件所在目录解析，因此整个目录可以整体搬移。

```toml
[model]
name = "qwen4-35b-a3b-gsq-iq3s"
dir = "."
tokenizer_gguf = "trunk40.gguf"

[engine]
pack = "pack-trunk40"
native = "trunk40.gguf"
native_dense_gguf = "trunk40.gguf"
ple_gguf = "ple-Q8_0.gguf"
expert_profile = "expert-profile.bin"
expert_cache = "auto"
prefill = 4096
max_context = 32768
kv = "int8"
spec = 2            # native IQ pack 必需

[server]
host = "127.0.0.1"
port = 8080

[vision]
enabled = true
exe = "strata-vision.exe"
mmproj = "mmproj-BF16.gguf"
```

优先级：命令行 > 环境变量 > `strata.toml` > 引擎默认值。所有参数与透传方式见 [`docs/ENGINE_PARAMS.md`](docs/ENGINE_PARAMS.md)。

## 模型

当前版本支持 Qwen4-35B-A3B 的 GGUF 量化（Unsloth UD 系列、ISTA-DASLab GSQ-RCO），需要先做一次离线转换。
交付包选用 **GSQ-RCO IQ3_S + PLE-Q8_0**：

```bash
python terminal/tools/qwen4_split_gguf.py   --gguf Qwen4-35B-A3B-GSQ-RCO-IQ3_S-00001-of-00002.gguf --out trunk40.gguf
python terminal/tools/iq_pack.py --gguf trunk40.gguf --out pack-trunk40 --compat-bf16
python terminal/tools/make_profile.py --no-base --n-layer 40 --n-expert 256 --out expert-profile.bin
```

PLE 表使用 `Qwen4-35B-A3B-PLE-Q8_0.gguf`（21.76 GB）。

量化选择、显存估算与 A4000 16 GB 的建议见 [`docs/QWEN4_SUPPORT.md`](docs/QWEN4_SUPPORT.md)，四档配置见 [`docs/PROFILES.md`](docs/PROFILES.md)。`.strata` 官方格式暂不在交付范围内。

## 网页界面

`strata-server.exe` 启动后打开 `http://127.0.0.1:8080/`：

- **对话**：会话列表（置顶、改名、删除、搜索、导入/导出 Markdown）、编辑与重新生成、回到某条消息或从那里分支、
  思考过程折叠与自动跟随、消息操作条（复制 / 重新生成 / 编辑 / 回到此处）、生成时的实时 token 与速度、
  上下文占用指示、图片与文本文件附件（拖放或粘贴）。
- **渲染**：标题层级、嵌套列表与任务列表、表格对齐、图片、删除线、自动链接、代码块语法高亮与预览，
  公式用 KaTeX 离线渲染（可在“聊天设置”里关掉）。
- **监控**：模型状态、解码/预填充速度、GPU 占用、显存、温度、功耗、PCIe 链路与流量、CPU 与内存、
  上下文占用环形图、显存中的专家、请求日志与本次运行的合计。独立页面 `/monitor.html` 同样可用。
- **快捷键**：`Ctrl/Cmd+K` 搜索会话、`Ctrl/Cmd+Shift+O` 新建会话、`Ctrl/Cmd+/` 打开聊天设置、`Esc` 停止或关闭。

界面文字默认中文，可在“关于 → 设置 → 语言”里切换（英文等其他语言同样完整）。

## 仓库结构

```text
patches/          上游补丁系列（series 为顺序）
shell/            Rust workspace：server / engine / tokenizer / chat
web/              对话页与监控页（改编自上游 MIT 网页）
tools/            构建、打包、审计、补丁检查脚本
docs/             架构、API、构建、补丁、Win7、CI、参数、模型文档
strata.toml       默认配置
UPSTREAM.lock     上游 repo / tag / commit 锁定
```

## 文档

- [架构](docs/ARCHITECTURE.md)
- [API 契约](docs/API.md)
- [构建](docs/BUILD.md)
- [补丁与上游更新](docs/PATCHING.md)
- [Windows 7 兼容](docs/WIN7.md)
- [CI 与发布](docs/CI.md)
- [引擎参数](docs/ENGINE_PARAMS.md)
- [Qwen4 支持](docs/QWEN4_SUPPORT.md)
- [验证记录](docs/EXPERIMENTS.md)

## 许可证与致谢

本项目以 **GPL-3.0-only** 发布。它链接并打包了以下第三方组件：

- [Strata](https://github.com/Niko1221/Strata)（MIT）：推理引擎与网页基线。
- [VC-LTL5](https://github.com/Chuyu-Team/VC-LTL5)、[YY-Thunks](https://github.com/Chuyu-Team/YY-Thunks)（MIT）：Windows 7 CRT 与 API 回退。
- [KaTeX](https://katex.org/)（MIT）、Outfit 字体（SIL OFL 1.1）：网页离线资源。
- NVIDIA CUDA 11.4 运行时 DLL：按 CUDA Toolkit EULA 随应用再分发。

完整声明见 [`NOTICE`](NOTICE)。
