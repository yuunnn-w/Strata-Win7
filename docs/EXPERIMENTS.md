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

## 0.2.0 KL 对比（Qwen4-35B-A3B，RTX 3060 12 GB）

参考模型是 Unsloth `UD-Q8_K_XL`（主文件 40.53 GB），不是 BF16；因此下表是“对 Q8_K_XL”的 KL，
绝对值会小于“对 BF16”的 KL，只用于同表内比较。上游 `qwen4_family.py` 的 BF16 数据可作锚点：
`UD-Q8_K_XL` KL 0.0120 / top-1 97.97%，`UD-IQ3_XXS` KL 0.0337 / top-1 96.44%。

方法：

- 两段 128-token 文本（中文/英文/代码/数学），共 254 个 next-token 位置。
- `strata --serve` + `STRATA_DUMP_FIRST_LOGITS`；对每个前缀发 `GEN 1 <ids[:k]>`，前缀复用，
  每个请求只预填充 1 个 token。**native IQ pack 在 `generate` 模式下不会走 per-token dump 点，
  `--dump-logits` 只会得到空文件；`STRATA_DUMP_FIRST_LOGITS` 是 native pack 唯一可用的出口。**
- `--expert-cache 1 --expert-cache-cpu-order` 固定专家计算路径；同一 Q8 两次运行 KL = 0、top-1 31/31，
  证明剩余差异不是缓存舍入噪声。
- `STRATA_PREFILL_CPU_SHARE=0`、`STRATA_ADAPT_FETCH=0`；KL 在完整 248,320 词表上计算。
- 所有模型共用同一 `Qwen4-35B-A3B-PLE-Q8_0.gguf`（21.76 GB），不计入下表大小。

| 模型 | 源主文件 | 转换后 trunk+pack | KL(ref‖model) nats | bits/token | median KL | top-1 vs Q8 | PPL 文本 A/B |
|---|---:|---:|---:|---:|---:|---:|---:|
| UD-Q8_K_XL（参考） | 40.53 GB | 42.44 GB | 0 | 0 | 0 | 100% | 7.18 / 2.84 |
| GSQ-RCO IQ3_S | 16.61 GB | 18.01 GB | 0.0868 ± 0.0109 | 0.125 | 0.0246 | 92.1% | 6.42 / 2.83 |
| GSQ-RCO IQ3_XXS | 15.54 GB | 16.93 GB | 0.1079 ± 0.0112 | 0.156 | 0.0350 | 84.6% | 6.59 / 2.85 |
| UD-IQ3_XXS | 17.21 GB | 17.55 GB | **0.0777 ± 0.0092** | 0.112 | 0.0239 | 89.4% | 6.79 / 2.82 |
| UD-IQ2_M | 15.09 GB | 15.43 GB | 0.1021 ± 0.0110 | 0.147 | 0.0303 | 87.8% | 6.95 / 2.68 |

- 所有量化相对 Q8 都在 0.078–0.108 nats/token（0.11–0.16 bits/token），差距不大。
- 同尺寸对 1：GSQ IQ3_S（18.01 GB）vs UD-IQ3_XXS（17.55 GB）。UD 的 mean KL 低 0.0091，
  但配对 95% bootstrap CI 为 [-0.027, +0.009]（t=-1.01），**不显著**；GSQ 的 top-1 更高
  （92.1% vs 89.4%）。
- 同尺寸对 2：GSQ IQ3_XXS（16.93 GB）vs UD-IQ2_M（15.43 GB）。KL 0.108 vs 0.102，
  CI [-0.022, +0.011]（t=-0.71），**不显著**；UD 小 1.5 GB，空间效率更好。
- PPL 只在 127-token 单文本上统计，噪声大，且 Q8 参考的 PPL 不是最低；不要用 PPL 排序，以 KL 为准。
- `--compat-bf16` 会把少量非原生 dense 张量舍入到 BF16（Q8 max |err| 0.0039；IQ 0.0156），
  对五个模型一致；专家和 PLE 字节不变。

结论：**没有统计显著的赢家**。Unsloth 的 mean KL 略低、空间效率更好；GSQ 的 top-1 略高。

**交付选型（2026-12-09）**：最终采用 **GSQ-RCO IQ3_S + PLE-Q8_0**。理由：top-1 92.1% 最高，
关键 token 的误差更低；mean KL 0.0868 略高于 UD-IQ3_XXS 的 0.0777，但配对差异不显著。
交付包已切换到该权重（`trunk40.gguf` 16.13 GB + `pack-trunk40/` 1.88 GB + `ple-Q8_0.gguf` 21.76 GB）。

## 0.2.0 多槽并行（RTX 3060 12 GB 实测）

引擎用 `--batch N`；Rust 服务器按槽发 `BGEN`、收 `BT`/`BDONE`，提示词逐个准入、槽内解码并行。
12 GB 上对比了 1 槽和 2 槽（都带 DFlash2、256K、`kv int8 --kv-resident 32768`）：

| 配置 | 两条并发请求的完成时间 | expert cache | VRAM 空闲 |
|---|---|---|---:|---:|
| `parallel = 1` + DFlash2 | 0.51 s / 1.56 s（串行） | 5,029 槽（49.1%） | 893 MiB |
| `parallel = 2` + DFlash2 | 2.44 s / 2.77 s（并行） | 3,700 槽（36.1%） | 871 MiB |

12 GB 上 **1 槽 + DFlash2 更快**：并行两个槽各分走约 0.77 GiB 会话 VRAM，专家缓存从 49% 掉到
36%，抵消了并行的吞吐收益。因此 12 GB 配置用 `parallel = 1`，2 槽批处理路径仍保留并已实测可用。
16 GB 有约多 4 GiB 专家缓存，配置用 `parallel = 2`，但**没有 16 GB 实机，需在 A4000 上复测**。
6/8 GB 配置保持 1 槽。

## DFlash2（Qwen4，RTX 3060 12 GB 实测）

Qwen4 的 DFlash2 **不是不可用**；它需要单独的 draft pack，且服务端配置此前有一个路径解析 bug。

- 草稿模型：`RadixArk/Qwen4-35B-A3B-Dflash2`（790 MB BF16）→
  `dflash2_pack.py --q4_0 --q4_0-selector` → **222.7 MB** pack。
- 引擎参数：`--draft dflash2 --draft-model <pack> --draft-tap block-input --mtp-draft-vocab <draft_vocab.bin> --spec 6 --draft-conf 0.35`。
- 之前“用不了”的两个原因：
  1. `draft = "dflash2"` 被配置层当成了路径，实际传成 `--draft <configdir>/dflash2`，引擎报
     `--draft takes mtp, dflash2 or auto`；已修复（`draft` 是 kind，`draft_model`/`mtp_draft_vocab` 才是路径）。
  2. 没有 `draft_vocab.bin`；即使有 pack，引擎也会拒绝启动。
- CUDA 11.4 不是阻塞项：`dflash2.cu` 在补丁 0004 后编译成功（`dflash2.cu.obj` 存在），
  交付的 `strata-engine.exe` 实际加载了 drafter；`dflash2_absent.cpp` 只是可选的 no-DFlash2 profile，未启用。

实测（同一 128-token 中文回答，thinking off）：

| 配置 | 解码 | expert cache | drafter 显存 |
|---|---:|---:|---:|
| `--spec 2` lookup | 52.0 tok/s | 5,563 slots | 0 |
| DFlash2, `--spec 6` | **68.4 tok/s** | 5,307 slots | 399 MiB + 170 MiB head + 338 MiB buffers |

- DFlash2 用约 0.9 GiB 显存换 +31% 解码；12 GB 上仍净赚，但 expert cache 少约 4.6%。
- 引擎日志提示：在 12 GB NVIDIA 卡上 MTP drafter 在多数测量中更快（code prompt、窗口 6 约 +3%）；
  Qwen4 的 MTP 运行时尚未支持，所以 DFlash2 是当前唯一可用的投机解码路径。
- 参数扫描（12 GB，1 槽，DFlash2，256K，`draft_tap=block-input`；每组先预热，再取稳态 3–5 次）：

  | spec / draft_conf | 说明型 prompt 稳态 | 代码型 prompt 稳态 |
  |---|---|---:|---:|
  | 4 / 0.35 | 96–103 tok/s | — |
  | 6 / 0.35（上游默认） | 99–108 | 148–152 |
  | 8 / 0.35 | **104–114** | **155–160** |
  | 8 / 0.50 | 108–112 | 142–144 |
  | 6 / 0.20 / 0.50 | 89–107 / 96–110 | — |

  `spec=8` 在两类 prompt 上略优于 6，`draft_conf=0.35` 比 0.50 更适合代码；12/16 GB 配置用
  **`spec=8, draft_conf=0.35`**。spec8 比 spec6 多约 86 MiB 验证缓冲（12 GB 上仍余约 807 MiB）。
  首次请求仍受 cold prompt 影响，不计入稳态。
- 6/8 GB 不建议默认开（expert cache 太小，可能得不偿失）；16 GB 建议作为可选优化并实测。
- 多槽：引擎支持每槽 drafting；服务器已实现 `--batch N`/`BGEN` 路径，但 12 GB 上 2 槽实测更慢（见上）。

## 0.2.1 监控与界面验证（RTX 3060 12 GB，交付目录）

- 指标补全：`/metrics` 的 `live`（`prompt_read/prompt_total/reused/prefill_tok_s_mean`）、`engine`
  （`expert_slots=5029`、`experts=10240`、`spec=8`、`gen`）、`hardware`（`ram_used/ram_total`、
  `gpu_power_limit=170`、`gpu_pcie_rx_mb`）与 `history` 的速度/PCIe 数组全部实测有值。
  6,029 token 的长 prompt 观察到 `state=reading`、`prompt_read` 递增、预填充 1.6k tok/s；
  解码期间 PCIe 接收 0.7–4.3 GB/s，与专家缓存未命中的读取一致。
- 页面：`tools/mdcheck.mjs` 21 个 Markdown/转义/流式用例通过；`tools/web_smoke.js` 检查默认中文、
  `?lang=en` 与 `/monitor.html`（需要 Playwright，在 CI 的 ubuntu runner 上执行）。
- 翻译：从代码与 HTML 中提取的全部 `tr()`/`data-i18n` 键在 `locales/zh.json` 中都有条目（555 键），
  脚本按同一规则重新扫描后仅剩注释里的示例键，不属于界面文本。
- 视觉回归：四档 profile 之前 `[engine] vision = false` + `[vision] enabled = false`，图片请求返回
  `this engine was started without --vision`。修正为 `vision = true`（不带参数的引擎 flag）并在
  `[vision]` 里给出 `strata-vision.exe`/`mmproj-BF16.gguf`。12 GB 实测 `/health.images = true`，
  监控页截图被正确描述（prompt 308 token，含图片占位），页面的能力标记出现“图片”。
- 构建：Rust workspace（含 Win7 目标 `x86_64-win7-windows-msvc`）零警告；`cargo test --workspace --locked`
  全绿；`win7_audit.py` 对新的 `strata-server.exe` 仍为 0 findings。
- 交付目录：0.2.1 的 `strata-server.exe` + 同步后的 `web/`、`profiles/`，`SHA256SUMS`（95 个文件，
  排除运行时 `logs/` 与会话缓存内容）全部校验通过；`/props` 报 `server_version=0.2.1`，
  非流式与流式请求、思考内容、监控页与对话页在交付目录上实测可用。

## 已知限制

- Win7 真机尚未执行；导入表与 API 审计已完成。
- A4000 16 GB 的显存/速度未测（3060 12 GB 上 IQ3_XXS 常驻约 10.4 GiB）。
- `.strata` 权重已在 ModelScope 公开；Balanced 实测后因 12 GB 上仅 35.6% 专家驻留被删除，Compact 未下载；q4-lite 仍缺长期真实权重验证。
- GPU 监控依赖 `nvidia-smi`；无 NVIDIA 驱动的机器上这些卡片显示 “—”。
