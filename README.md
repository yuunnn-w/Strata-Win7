# Strata-Win7

在 Windows 7 SP1 x64 上跑 [Strata](https://github.com/Niko1221/Strata) 的 Qwen4-35B-A3B 推理引擎，
外面套一个用 Rust 写的 OpenAI 兼容服务器，带对话页和监控页。

上游引擎需要 CUDA 12 才能编译。Win7 最后可用的驱动是 474.11，对应的最高版本是 CUDA 11.4，
所以引擎在 Win7 上编不出来。这个仓库做三件事：

1. 用一组可重放的补丁（`patches/`）把上游源码搬到 CUDA 11.4 + MSVC 14.29 + C++17，
   并替换掉只有 Win10 才有的 API。除一处上游小缓存预填充越界修复外，不改模型计算逻辑。
2. 写一个不链接 CUDA 的服务器：tokenizer、对话模板、OpenAI API、网页、进程管理。
3. 把上面两步变成一个能双击启动的目录，并用每周 CI 跟着上游走。

引擎编成 sm_75 / sm_80 / sm_86 的单一 fatbin（Turing 到 Ampere 一个包）。开发验证用 RTX 3060 12 GB，
目标机器是 RTX A4000 16 GB。

许可证 GPL-3.0-only。上游 Strata 是 MIT，第三方组件的许可见 [NOTICE](NOTICE)。

## 快速开始

发布包在 [Releases](https://github.com/yuunnn-w/Strata-Win7/releases) 里，不含模型权重。

1. 解压，把权重文件放进同一个目录（需要哪些文件、从哪下载见包里的 `MODEL.txt`）。
2. 按显存选一个启动脚本：`start-6g.bat` / `start-8g.bat` / `start-12g.bat` / `start-16g.bat`
   （`start.bat` 是 16 GB 档）。
3. 打开 <http://127.0.0.1:8080/> 对话，<http://127.0.0.1:8080/monitor.html> 看监控。
4. OpenAI 客户端的 base URL 填 `http://127.0.0.1:8080/v1`。只监听回环地址时不需要 API key，
   绑定其他地址时必须设置。

## 运行要求

| 项目 | 要求 |
|---|---|
| 系统 | Windows 7 SP1 x64（开发机是 Windows 10/11 也可以） |
| 显卡 | sm_75 / sm_80 / sm_86，参考卡 RTX 3060 12 GB、RTX A4000 16 GB |
| 驱动 | 474.11（R470 分支，Win7 的最后一个） |
| 运行库 | 包内已带 CUDA 11.4 的 `cudart64_110.dll`、`cublas64_11.dll`、`cublasLt64_11.dll` |
| 权重 | 约 41 GB 磁盘（模型 18.0 GB + PLE 表 21.76 GB + 视觉与草稿模型 1.1 GB），建议 NVMe |
| 内存 | 32 GB 以上 |

构建需要 VS2019 Build Tools 16.11、CUDA 11.4.2、CMake、Ninja、Rust（Win7 目标用 nightly）、Python 3.11+。

## 能做什么

- OpenAI 接口：`/v1/chat/completions`（流式、工具调用、思考内容、停止词、usage）、`/v1/completions`、`/v1/models`。
- 256K 上下文（16 GB 档 512K），KV cache 用 int8，PLE 表直接从 SSD 读、不占内存。
- DFlash2 投机解码四档默认全开（12/16 GB 档 `spec=8`，6/8 GB 档 `spec=4`；12 GB 实测均值约 125–128 tok/s，见 [docs/MODEL.md](docs/MODEL.md)）。
- 图片输入：由独立的 CPU 版 `strata-vision.exe` 编码，不占显存。
- 多会话的 KV 缓存与磁盘 spill，适合多个 Agent 轮流调用同一个服务。
- 对话页和监控页：默认中文、离线可用、不依赖 Node 或 CDN，能在 Win7 的 Chrome 109 / Firefox 115 上跑。
- 调参 Agent：网页里打开开关后，模型可以通过服务器提供的工具改配置、重启引擎、测速，失败自动回退。

## 从源码构建

```powershell
# 引擎：读 UPSTREAM.lock，取上游源码、打补丁、用 CUDA 11.4 编译
.\tools\build-engine.ps1 -Configuration Release -BuildDir build\engine

# 视觉编码器
.\tools\build-vision.ps1

# Rust 服务器（Win7 目标；不加 -Win7 就是普通 Windows 版）
.\tools\build-shell.ps1 -Win7

# 组装发布目录
.\tools\package.ps1 -EngineBuild build\engine `
  -VisionExe build\vision\bin\strata-vision.exe `
  -ShellExe shell\target\x86_64-win7-windows-msvc\release\strata-server.exe `
  -Out dist
```

命令细节和踩过的坑见 [docs/BUILD.md](docs/BUILD.md)。

## 配置

`strata.toml` 是默认配置文件，服务器启动时自动读取（`--config` 指定别的文件，`--no-config` 关闭）。
配置文件里的相对路径都相对该文件所在目录解析，所以整个目录可以随便搬。
`profiles/strata-{6g,8g,12g,16g}.toml` 是四档显存的现成配置。

```toml
[model]
name = "qwen4-35b-a3b"
tokenizer_gguf = "trunk40.gguf"

[engine]
pack = "pack-trunk40"
native = "trunk40.gguf"
ple_gguf = "ple-Q8_0.gguf"
max_context = 262144
kv = "int8"
spec = 8

[server]
host = "127.0.0.1"
port = 8080
```

生效顺序：命令行 > 环境变量 > 配置文件 > 引擎默认值。引擎的参数都能写进 `[engine]`，
也可以用 `--engine-arg` 原样透传，见 [docs/CONFIG.md](docs/CONFIG.md)。

## 网页界面

`strata-server.exe` 启动后打开 `http://127.0.0.1:8080/`：

- 对话：会话列表（置顶、改名、删除、搜索、导出与导入 Markdown）、编辑与重新生成、回到某条消息或从那里
  分支、思考过程折叠与自动跟随、生成时输入区显示实时 token 与速度、上下文占用指示、图片和文本文件附件。
- 渲染：标题、嵌套列表与任务项、表格对齐、代码块着色、公式（KaTeX，离线打包）。半截的代码块按纯文本流式显示。
- 监控：模型状态、解码与预填充速度、GPU 利用率、显存、温度、功耗、PCIe 链路与流量、CPU 与内存、
  上下文占用、显存里的专家占比、请求日志与本次运行的合计。独立页面 `/monitor.html` 同样可看。
- 明暗主题跟随系统，也可以手动切换；快捷键 `Ctrl/Cmd+K` 搜索会话、`Ctrl/Cmd+Shift+O` 新建、
  `Ctrl/Cmd+/` 打开聊天设置、`Esc` 停止或关闭。

界面默认中文。其他语言是上游留下的翻译，没翻到的文案显示代码里的英文原文。

## 模型

支持 Qwen4-35B-A3B 的 GGUF 量化，需要先做一次离线转换（切 trunk、生成原生 pack、建专家 profile）。
交付权重是 ISTA-DASLab 的 GSQ-RCO IQ3_S 加 Q8_0 的 PLE 表，选它的实测依据在
[docs/MODEL.md](docs/MODEL.md)。上游的 `.strata` 官方格式不在交付范围。

## 文档

| 文档 | 内容 |
|---|---|
| [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) | 进程怎么分、请求怎么走、代码怎么摆 |
| [docs/API.md](docs/API.md) | HTTP 接口、监控字段、引擎行协议 |
| [docs/CONFIG.md](docs/CONFIG.md) | 配置文件与引擎参数的透传 |
| [docs/MODEL.md](docs/MODEL.md) | 模型格式、量化选型、显存预算 |
| [docs/BUILD.md](docs/BUILD.md) | 工具链、构建命令、常见问题 |
| [docs/PATCHING.md](docs/PATCHING.md) | 补丁规则、跟着上游更新 |
| [docs/WIN7.md](docs/WIN7.md) | Windows 7 兼容做法与验证方法 |
| [docs/CI.md](docs/CI.md) | 每周 CI、上游漂移熔断、发布策略 |
| [docs/AGENT_GUIDE.md](docs/AGENT_GUIDE.md) | 交付包里的部署与调参手册 |
