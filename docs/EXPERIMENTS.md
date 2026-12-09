# 验证记录

本页记录在什么硬件/工具链上、用什么命令、得到了什么结果。没有实际执行的测量不写在这里。

## 环境

| 项 | 值 |
|---|---|
| 构建机 | Windows 11 x64 |
| 目标系统 | Windows 7 SP1 x64 |
| GPU | NVIDIA GeForce RTX 3060 12 GB（sm_86），驱动 621.47 |
| CUDA | 11.4.2（V11.4.120） |
| MSVC | VS2019 Build Tools 16.11 / 14.29.30133 |
| CMake / Ninja | 4.4.5 / 独立副本 |
| Rust | stable + nightly（`-Z build-std`） |
| 上游 | Strata v0.2.29，commit `3f72fa2`，engine 0.1.77 |

## 构建

- **引擎**：`-DSTRATA_GEOMETRY=q4_lite`、C++17、`sm_86`、CUDA 11.4，`strata.exe` 链接成功。
- **视觉**：`strata-vision.exe` 以 `/MT` + VC-LTL5 + YY-Thunks 链接成功。
- **Rust 外壳**：`x86_64-win7-windows-msvc` + `-Z build-std=std,panic_abort`，链接 VC-LTL5 + YY-Thunks 成功。
- **q4-lite（0.2.0 预览）**：`strata-q4-lite.exe` 在 CUDA 11.4 / MSVC 19.29 下编译、链接、启动成功。

## Windows 7 导入审计

`dumpbin /imports` 与 `YY.Depends.Analyzer /Target:6.1.7600`：

| 二进制 | 导入 DLL |
|---|---|
| `strata.exe` | KERNEL32, ADVAPI32, cublas64_11, cudart64_110, msvcrt |
| `strata-vision.exe` | KERNEL32, msvcrt |
| `strata-server.exe` | KERNEL32, ADVAPI32, WS2_32, ntdll, msvcrt |
| `strata-q4-lite.exe` | KERNEL32, cudart64_110 |

四者都没有 `api-ms-win-*`、UCRT、`VCRUNTIME140`/`MSVCP140`，`tools/win7_audit.py` 的 findings 为空。

## 推理（RTX 3060 12 GB，Qwen4-35B-A3B UD-IQ3_XXS）

模型准备（ModelScope 直连，两片共约 29.6 GB）：`trunk40.gguf`（1021 张量、40 块）、`pack-trunk40/`
（dense.bin 809 MB）、`expert-profile.bin`、`mmproj-BF16.gguf`。

引擎（`--pack ... --native ... --ple-gguf ... --expert-cache auto --prefill 4096 --max-context 32768
--kv int8 --spec 2`）：

- 启动到 `READY 32768 stop hold holdb`；显存约 **10.4 / 12 GiB**，专家缓存 4,937 slots / 6,516 MiB，
  host-pinned arena 13.5 GB。
- **native IQ pack 必须 `--spec >= 2`**，否则引擎拒绝启动；没有 MTP 文件时 draft 回退 lookup。

实测（经由 `strata-server.exe`，对话页同源）：

| 场景 | 结果 |
|---|---|
| 短问答（35 prompt / 30 output） | 冷启动约 14 s（含加载），热请求 0.3 s |
| 段落生成（160 tokens） | 解码 **55.5 tok/s** |
| 思考 + 回答（233 tokens） | 解码 **64.8 tok/s**，思考 2.2 s |
| 1,600-token prompt | 预填充 **843 tok/s**，首 token 1.9 s |
| 同一 prompt 第二次 | **0.29 s**，缓存 1,595 tokens |
| 图片问答（256×256 四色图） | 颜色全部正确；热请求 1.85 s，解码 73 tok/s，缓存 97 tokens |
| 工具调用 | `finish_reason=tool_calls`，回填 tool 结果后正常续答 |
| 停止 | 客户端断开/停止后引擎收到 `STOP`，记录 76 tokens 后结束 |

## HTTP / 网页

- 真实 Qwen4 tokenizer（从 `tokenizer.json` 生成的 GGUF fixture）：
  - Qwen4 golden：15 组模板字符串逐字节一致；分段编码的 15 组 token id 全部一致。
  - 6 个 axum 端到端测试：非流式、SSE、思考/正文分离、工具调用、图片 → SVE1 → `GENI`、health/models。
- Playwright + 真实 Chrome：对话页可发消息并显示回复；监控页与对话页的 Monitor 标签无 JS 错误。

## 已知限制

- Win7 真机尚未执行；导入表与 API 审计已完成。
- A4000 16 GB 的显存/速度未测（3060 12 GB 上 IQ3_XXS 常驻约 10.4 GiB）。
- `.strata` Compact/Balanced/Ultra 权重不在公开下载中，q4-lite 只验证到编译、启动与 Win7 链接。
- GPU 监控依赖 `nvidia-smi`；无 NVIDIA 驱动的机器上这些卡片显示 “—”。
