# Strata-Win7

> 交接/恢复记忆文档：`D:\Code\LLM\Strata-Win7\HANDOFF.md`

把 [Strata](https://github.com/Niko1221/Strata) 的 Qwen4 推理引擎带到 **Windows 7 SP1 x64**，并提供一个 Rust 实现的 OpenAI 兼容服务器、ChatGPT 风格的对话页和监控页。

目标运行环境：

```text
Windows 7 SP1 x64
NVIDIA GeForce RTX 3060 12GB（开发验证）/ RTX A4000 16GB（最终目标），均为 sm_86
NVIDIA 474.11（Win7 最后的 R470 驱动）
CUDA 11.4.2
```

> 许可证：**GNU GPL v3.0**（本项目）；上游 Strata 为 MIT，第三方组件许可见 `NOTICE`。

> 当前状态：**0.1.0 实施方案（GGUF + 视觉 + OpenAI 服务 + 网页，多文件）**。0.1.0 只做 GGUF；0.2.0 再做 Strata 官方 `.strata` 格式。交付物是 `strata-server.exe` + `strata-engine.exe` + `strata-vision.exe` + `web/` + CUDA DLL。已验证 CUDA 11.4 构建链、q4_lite 引擎链接、设备探测、依赖审计和 DFlash2 编译；尚未完成 Win7 真机与真实模型推理。方案见 [docs/PLAN-0.1.0.md](docs/PLAN-0.1.0.md)。

---

## 这是什么

- **`strata-server.exe`**：Rust OpenAI Server，含对话页/监控页静态服务。
- **`strata-engine.exe`**：上游 Strata 引擎（C++/CUDA），CUDA 11.4/C++17/Win7 补丁。
- **`strata-vision.exe`**：图像编码器（mmproj + own tower），0.1.0 视觉支持。
- **`web/`**：离线对话页（`/`）+ 监控页（`/monitor`），改编自上游 MIT 网页。
- **CUDA DLL**：`cudart64_110.dll`、`cublas64_11.dll`、`cublasLt64_11.dll`，随包分发。
- **0.1.0**：GGUF 路径（Qwen4-35B-A3B 的 Unsloth UD / ISTA GSQ-RCO）+ 视觉（图片输入）+ OpenAI Chat Completions（流式/工具/思考）+ 监控。
- **0.2.0**：Strata 官方 `.strata` 格式（Compact / Balanced / Ultra）+ `strata-q4-lite`。
  进展：`strata-q4-lite.exe` 已在 CUDA 11.4 / MSVC 19.29 下编译并启动（`patches/0006-q4lite-cuda11.patch`）；真实权重推理与批处理协议待做。
- **`strata.toml`**：项目根目录的默认配置；`strata-server.exe` 自动读取，改模型路径即可，不用每次填引擎参数。
- `patches/`：可复现的补丁系列；上游以固定 commit 引入。
- `.github/workflows/`：CI、周更、上游漂移熔断、release 保留策略。

## 快速开始（构建机）

```powershell
# 1. 工具链：VS2019 16.11 + CUDA 11.4.2 + CMake + Ninja + Rust
#    详见 docs/BUILD.md

# 2. 克隆上游并应用补丁
git clone https://github.com/Niko1221/Strata.git vendor/strata
git -C vendor/strata checkout 3f72fa282604d2405e00a73c928c5076bc0c0df0
Get-Content patches/series | ForEach-Object { git -C vendor/strata apply --3way "patches/$_" }

# 3. 构建引擎
.\tools\build-engine.ps1

# 4. 构建视觉编码器
.\tools\build-vision.ps1

# 5. 构建外壳
.\tools\build-shell.ps1

# 6. 打包
.\tools\package.ps1 -EngineBuild build\engine -VisionExe build\vision\bin\strata-vision.exe -ShellExe shell\target\release\strata-server.exe -Out dist

# 7. 运行（包目录名带 VERSION）
.\dist\strata-win7-<version>-x64\strata-server.exe --model-dir D:\models\Qwen4-35B-A3B --port 8080

# 8. 浏览器
#    对话页：http://127.0.0.1:8080/
#    监控页：http://127.0.0.1:8080/monitor
```

## 已验证

- 上游 `v0.2.29` / engine `0.1.77` 在 CUDA 11.4.2 + MSVC 14.29 + C++17 + sm_86 下配置、编译、链接成功；默认 `flash_next` 几何和 Qwen4 目标 `q4_lite` 几何都已构建成功。
- `strata-device --list-devices` 报告 RTX 3060 / sm_86 / 12 GiB。
- `strata.exe` 仅依赖 `cudart64_110.dll`、`cublas64_11.dll`、`KERNEL32.dll`、`ADVAPI32.dll`。
- CUDA DLL 仅依赖 `KERNEL32.dll`。
- DFlash2 已修复 nvcc 11.4 `cicc` 崩溃并随主程序编译。
- GDN `movmatrix` 已用 warp shuffle 回退。
- Rust `x86_64-win7-windows-msvc` + `-Z build-std` hello world 构建成功；链接 VC-LTL5 + YY-Thunks 后仅依赖 `KERNEL32.dll`、`ntdll.dll`、`msvcrt.dll`，YY.Depends.Analyzer 报告为空。

## 尚未验证

- Win7 真机启动与推理。
- 引擎的 `SetThreadSelectedCpuSets` / `GetSystemCpuSetInformation` / `GetThreadSelectedCpuSets` Win7 回退（Analyzer 已确认前两个为 Win10 API）。
- YY.Depends.Analyzer 零缺失。
- 真实 Qwen4 模型端到端。

## 文档

| 文档 | 内容 |
|---|---|
| [docs/PLAN-0.1.0.md](docs/PLAN-0.1.0.md) | 0.1.0 实施方案（GGUF/视觉/服务器/网页/参数/多文件） |
| [docs/SERVER_PARITY.md](docs/SERVER_PARITY.md) | 与上游 Strata Server 的完整对照、遗漏功能、模块设计 |
| [docs/WEBUI.md](docs/WEBUI.md) | 对话页/监控页设计（ChatGPT 风格、Win7 浏览器兼容） |
| [docs/API.md](docs/API.md) | OpenAI API、监控端点、引擎行协议（权威契约） |
| [docs/ENGINE_PARAMS.md](docs/ENGINE_PARAMS.md) | 引擎 175 个参数的暴露方式与分类 |
| [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) | 完整架构书 |
| [docs/BUILD.md](docs/BUILD.md) | 构建步骤与已知坑 |
| [docs/PATCHING.md](docs/PATCHING.md) | 补丁规则、rebase、上游适配 |
| [docs/WIN7.md](docs/WIN7.md) | Win7 兼容性设计 |
| [docs/CI.md](docs/CI.md) | CI、周更、熔断、release 保留 |
| [docs/QWEN4_SUPPORT.md](docs/QWEN4_SUPPORT.md) | Qwen4-35B-A3B 的格式、量化与引擎路径 |
| [docs/DECISIONS.md](docs/DECISIONS.md) | 架构决策记录 |
| [docs/EXPERIMENTS.md](docs/EXPERIMENTS.md) | 实验记录与证据 |

## 设计要点

- **多文件交付**：`strata-server.exe` + `strata-engine.exe` + `strata-vision.exe` + `web/` + CUDA DLL；引擎/视觉以子进程运行，补丁面最小。
- **0.1.0 做 GGUF + 视觉 + OpenAI 服务 + 网页**；`.strata` 官方格式在 0.2.0。
- **OpenAI 兼容范围**：Chat Completions（流式/工具/思考/图片/stop/usage）+ legacy completions + models/health/props/slots/status/metrics/load/unload。
- **引擎参数全量暴露**：约 50 个类型化参数 + `--engine-arg`/`[engine]`/`[engine.env]` 全量透传；175 个 flag 不丢失。
- **不 fork 上游**：上游作为固定 commit 的 submodule；补丁系列可单独 review/rebuild。
- **补丁带版本保护**：`CUDART_VERSION`、`STRATA_WIN7_*`，不破坏 CUDA 12/13 构建。
- **周更只检查不自动 rebase**：上游变化立即失败并熔断，等待人工更新；恢复后重新启用。
- **最多 4 个 release**：发布后自动清理更旧版本。
- **DFlash2 是 opt-in**：已编译；默认 MTP，DFlash2 需要额外显存和 pack。
- **网页离线**：无 CDN、无 Node 运行时；Win7 Chrome 109 / Firefox 115 ESR 可用。

## 许可证

本项目 MIT。上游 Strata 为 MIT；VC-LTL5、YY-Thunks 为 MIT；CUDA runtime DLL 按 NVIDIA CUDA Toolkit EULA 再分发。详见 `LICENSE` 与 `NOTICE`。

## 评审

请先阅读 `docs/ARCHITECTURE.md` 第 15.4 节的评审检查表。批准后再进入 M2（Win7 CPU Sets 回退与审计）。
