# 验证记录

本页只记录**实际执行过**的测量：在什么环境、用什么命令、得到什么结果。功能与版本变更请看
[RELEASE_NOTES_0.2.1.md](RELEASE_NOTES_0.2.1.md)；配置档位的选择依据见
[PROFILES.md](PROFILES.md)。

## 环境

| 项 | 值 |
|---|---|
| 构建机 | Windows 11 x64 |
| 目标系统 | Windows 7 SP1 x64 |
| GPU | NVIDIA GeForce RTX 3060 12 GB（sm_86），驱动 621.47（开发机）/ 474.11（目标） |
| CUDA | 11.4.2（V11.4.120） |
| MSVC | VS2019 Build Tools 16.11 / 14.29.30133 |
| CMake / Ninja | 4.4.5 / 独立副本 |
| Rust | stable + `nightly-2026-11-28`（`-Z build-std`，Win7 目标） |
| 上游 | Strata v0.2.33，commit `4f07a6b18`，engine 0.1.83（此前为 v0.2.31 / 0.1.80） |

## 构建

- **引擎**：`-DSTRATA_GEOMETRY=q4_lite`、C++17、CUDA 11.4；多架构 fatbin 包含 `sm_75/sm_80/sm_86` cubin 与 `sm_86` PTX，`strata.exe` 链接成功。
- **视觉**：`strata-vision.exe` 以 `/MT` + VC-LTL5 + YY-Thunks 链接成功。
- **Rust 外壳**：`x86_64-win7-windows-msvc` + `-Z build-std=std,panic_abort`，链接 VC-LTL5 + YY-Thunks，零警告。
- **q4-lite 工具链**（`.strata` 引擎，未交付）：`strata-q4-lite.exe` 在 CUDA 11.4 / MSVC 19.29 下编译、链接、启动成功。

## Windows 7 导入审计

`dumpbin /imports` 与 `YY.Depends.Analyzer /Target:6.1.7600`（`tools/win7_audit.py`）：

| 二进制 | 导入 DLL |
|---|---|
| `strata.exe` | KERNEL32, ADVAPI32, cublas64_11, cudart64_110, msvcrt |
| `strata-vision.exe` | KERNEL32, msvcrt |
| `strata-server.exe` | KERNEL32, ADVAPI32, WS2_32, ntdll, msvcrt |
| `strata-q4-lite.exe` | KERNEL32, cudart64_110 |

四者都没有 `api-ms-win-*`、UCRT、`VCRUNTIME140`/`MSVCP140`，findings 为空。
Win7 真机上的运行验证仍未做（见文末）。

## 自动化测试

```powershell
cd shell
$env:STRATA_QWEN4_TOKENIZER = "…/.research/fixtures/qwen4-tokenizer/qwen4-tokenizer.gguf"
cargo test --workspace --locked      # 6 chat / 2 golden / 13 engine / 30 server / 12 HTTP e2e / 10 tokenizer / 3 golden，全部通过
```

- Tokenizer：上游 `qwen4/golden.json` 的 15 组模板字符串逐字节一致，分段编码的 token id 全部一致。
- HTTP：非流式、SSE 帧序、思考/正文分离、工具调用、图片 → SVE1 → `GENI`、health/models、鉴权与 400 语义。
- 并行图片：真实行协议 mock 验证文本 `BGEN` 活跃时图片等待、图片只走 `GEN`、完成后文本恢复批处理；
  正常 `BDONE` 后不再多发 `BSTOP` 或占用槽位等待。
- 页面规则：`node tools/mdcheck.mjs` —— 21 个用例（标题层级、嵌套/任务列表、表格对齐、图片、
  自动链接、转义、HTML 转义、代码着色、流式半截代码块）。
- 页面冒烟：`node tools/web_smoke.js` —— 对话页默认中文与 `?lang=en`、`/monitor.html` 渲染、
  控制台无错误（需要 Playwright，在 CI 的 ubuntu job 中安装 chromium 后执行）。
- 翻译完整性：从代码与 HTML 提取的全部 `tr()` / `data-i18n` 键都在 `web/locales/zh.json` 中有条目。

## 推理（RTX 3060 12 GB，Qwen4-35B-A3B UD-IQ3_XXS）

模型准备（ModelScope 直连，两片共约 29.6 GB）：`trunk40.gguf`（1021 张量、40 块）、
`pack-trunk40/`（dense.bin 809 MB）、`expert-profile.bin`、`mmproj-BF16.gguf`。

引擎参数：`--pack … --native … --ple-gguf … --expert-cache auto --prefill 4096 --max-context 32768 --kv int8 --spec 2`。

- 启动到 `READY 32768 stop hold holdb`；显存约 **10.4 / 12 GiB**，专家缓存 4,937 slots / 6,516 MiB，
  host-pinned arena 13.5 GB。
- **native IQ pack 需要 `--spec >= 2`**，否则引擎拒绝启动；没有 MTP 文件时 draft 回退 lookup。

经由 `strata-server.exe`（对话页同源）：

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

## 量化选择：KL 对比（Qwen4-35B-A3B，RTX 3060 12 GB）

参考模型是 Unsloth `UD-Q8_K_XL`（主文件 40.53 GB），不是 BF16；下表是“对 Q8_K_XL”的 KL，
绝对值小于“对 BF16”，只在同表内比较。上游 `qwen4_family.py` 的 BF16 数据可作锚点：
`UD-Q8_K_XL` KL 0.0120 / top-1 97.97%，`UD-IQ3_XXS` KL 0.0337 / top-1 96.44%。

方法：

- 两段 128-token 文本（中文/英文/代码/数学），共 254 个 next-token 位置。
- `strata --serve` + `STRATA_DUMP_FIRST_LOGITS`；对每个前缀发 `GEN 1 <ids[:k]>`，前缀复用，
  每个请求只预填充 1 个 token。**native IQ pack 在 `generate` 模式下不经过 per-token dump 点，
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
  但配对 95% bootstrap CI 为 [-0.027, +0.009]（t = -1.01），**不显著**；GSQ 的 top-1 更高（92.1% vs 89.4%）。
- 同尺寸对 2：GSQ IQ3_XXS（16.93 GB）vs UD-IQ2_M（15.43 GB）。KL 0.108 vs 0.102，
  CI [-0.022, +0.011]（t = -0.71），**不显著**；UD 小 1.5 GB，空间效率更好。
- PPL 只在 127-token 单文本上统计，噪声大，且 Q8 参考的 PPL 不是最低；排序以 KL 为准。
- `--compat-bf16` 会把少量非原生 dense 张量舍入到 BF16（Q8 max |err| 0.0039；IQ 0.0156），
  对五个模型一致；专家和 PLE 字节不变。

结论：没有统计显著的赢家。Unsloth 的 mean KL 略低、空间效率更好；GSQ 的 top-1 略高。
**交付选择 GSQ-RCO IQ3_S + PLE-Q8_0**：top-1 最高（关键 token 误差更低），mean KL 的差异不显著。
对应文件：`trunk40.gguf` 16.13 GB + `pack-trunk40/` 1.88 GB + `ple-Q8_0.gguf` 21.76 GB。

## 上游 v0.2.33 升级验证（RTX 3060 12 GB）

- 六个补丁在 v0.2.33 上全部严格重放：更新 `0001` 的 `verify.cpp`/`dflash2.cpp`，更新 `0002` 的
  `moe_fused_iq_body.inc`、`moe_fused_iq.cu`、`kernels.cu` 与 `r9700_q4_draft.hpp` 以适配 CUDA 11.4 /
  MSVC 14.29；`0003`–`0006` 不变。
- 多架构构建成功，fatbin 含 180 个 cubin 条目（仅 sm_75 / sm_80 / sm_86）与 60 个 PTX 条目（仅 sm_86）；
  `strata.exe` 约 201 MiB，engine/device Win7 导入审计均 0 findings。
- 12 GB 档启动成功，256K、DFlash2 spec=8，专家缓存 4,807 / 10,240，空闲显存约 1,145 MiB。
  文本返回 `V033_OK`，双色图回答 red and blue；64-token 短基准两次 69.3 / 115.4 tok/s，均值 92.3 tok/s
  （16-token 预热 56.9 tok/s），与此前 92.5 tok/s 同量级。
- WebUI 缓存修复实测：首轮正常结束的 Qwen4 回复在第二轮请求中携带完整 `reasoning_content`，
  后续问答正确；恢复的旧会话不回放。
- `cargo check` 零警告，`cargo test --workspace --locked` 全绿（server 30 + HTTP e2e 12 等），
  `node tools/mdcheck.mjs` 21 用例通过；sm_75 / sm_80 仍只有编译验证。

## 上游 v0.2.31 与多架构交付验证（RTX 3060 12 GB）

- fatbin 目标 `75-real;80-real;86-real;86-virtual`：`cuobjdump` 实测 177 个 cubin 条目只含
  sm_75 / sm_80 / sm_86，59 个 PTX 条目只含 sm_86；`strata.exe` 约 183 MiB。
- 12 GB 档启动成功，256K、DFlash2 spec=8，专家缓存 4,813 / 10,240，空闲显存约 1,155 MiB。
  文本请求准确返回 `MULTI_ARCH_OK`；双色测试图准确回答 red and blue。
- 64-token 固定 prompt 短基准（另有 16-token 预热）：两次 71.7 / 113.3 tok/s，均值 92.5 tok/s；
  预热 59.0 tok/s。短输出波动大，不与长输出历史数字直接比较。
- engine/device/server 的 Win7 导入审计均 0 findings；交付目录 SHA256SUMS 98 项全部通过。
  sm_75 / sm_80 只有编译与 fatbin 内容验证，没有对应实机。

## 上游 v0.2.30 升级验证（RTX 3060 12 GB，同一 GSQ 权重）

- 引擎 0.1.77 → 0.1.79：同一 GSQ-RCO IQ3_S、同一 c1 测量条件（`--expert-cache 1
  --expert-cache-cpu-order`），两段文本各 128 个前缀位置的 logits 与 0.1.77 **逐位一致**
  （KL = 0、top-1 100%）。
- 稳态解码 A/B（DFlash2 spec=8，"快速排序"代码 prompt，256 tokens，预热后 3 次）：
  0.1.77 平均 **128.3 tok/s**（125.3 / 126.7 / 133.0），0.1.79 平均 **137.0 tok/s**
  （141.9 / 133.4 / 135.7），约 **+7%**。
- 视觉：监控页截图问答 prompt 308 tokens，描述正确；`/health.images = true`。
- Win7 导入审计：`strata-engine.exe` / `strata-device.exe` 均 0 findings；
  `strata-vision` 上游源码未变（diff 为空），沿用既有二进制。

## 官方 .strata Compact-v3 与交付权重的精度对比（engine 0.1.79）

方法与"量化选择"一节相同：Q8 c1 参考、两段文本各 127 个 next-token 位置。
Compact-v3 走上游 v0.2.30 的主路线：`qwen4_strata_to_gguf.py`（`Q4S_ROT=0`）把 dense 半转成 GGUF、
路由专家留在 `.strata` 原位（Q4S v6），`iq_pack --compat-bf16` + `qwen4_strata_pack_fix --q4s`，
PLE 与交付臂共用同一张 Q8_0 表。GSQ 臂用交付权重在同一引擎重跑，数值与上表完全一致
（0.0868 / 92.1%），对比有效。

| 权重 | KL(ref‖model) 文本 A / B | 合计 KL | bits/token | top-1 vs Q8 |
|---|---:|---:|---:|---:|
| GSQ-RCO IQ3_S（交付） | 0.1155 / 0.0581 | **0.0868** | 0.125 | **92.13%** |
| 官方 Compact-v3（Q4S v6） | 0.1791 / 0.1076 | **0.1433** | 0.207 | 87.01% |

- 配对差（Compact − GSQ）= **+0.0565 nats**，95% bootstrap CI [0.0340, 0.0796]；254 个位置中仅 68 个 Compact 更好。
- 磁盘占用（不含 PLE）：Compact-v3 = `.strata` 15.26 GB + dense GGUF 3.59 GB + pack 约 1.8 GB ≈ **20.6 GB**；
  GSQ = trunk 16.13 GB + pack 1.88 GB = **18.01 GB**。Compact-v3 既更不准也不更小。
- 上游 README 的 v2 Compact top-1 89.3% 是对 BF16、36 条生成式 prompt 的另一套测量，不能与上表直接比较。
- 结论：**继续交付 GSQ-RCO IQ3_S + PLE-Q8_0**（已定稿）。Compact-v3 实验文件已删除，从未进入交付包。

## 多槽并行（RTX 3060 12 GB）

引擎用 `--batch N`；服务器按槽发 `BGEN`、收 `BT`/`BDONE`，提示词逐个准入、槽内解码并行。
1 槽与 2 槽（都带 DFlash2、256K、`kv int8`、`kv_resident 32768`）对比两条并发请求：

| 配置 | 两条请求完成时间 | expert cache | VRAM 空闲 |
|---|---|---|---:|
| `parallel = 1` + DFlash2 | 0.51 s / 1.56 s | 5,029 槽（49.1%） | 893 MiB |
| `parallel = 2` + DFlash2 | 2.44 s / 2.77 s | 3,700 槽（36.1%） | 871 MiB |

12 GB 上 1 槽更快：两个槽各分走约 0.77 GiB 会话 VRAM，专家缓存从 49% 降到 36%，抵消了并行的收益。
因此 12 GB 用 `parallel = 1`；2 槽路径保留并已实测可用。6/8 GB 同样用 1 槽。
16 GB 的 `parallel = 2` 是按显存预算的推断，**尚无 16 GB 实机数据**。

## DFlash2 投机解码（Qwen4，RTX 3060 12 GB）

草稿模型：`RadixArk/Qwen4-35B-A3B-Dflash2`（790 MB BF16）→ `dflash2_pack.py --q4_0 --q4_0-selector`
→ 222.7 MB pack。引擎参数：

```
--draft dflash2 --draft-model <pack> --draft-tap block-input \
--mtp-draft-vocab <draft_vocab.bin> --spec 8 --draft-conf 0.35
```

必要条件（缺一引擎会拒绝启动或报错）：

- `draft` 是 kind（`mtp|dflash2|auto`），不是路径；路径键是 `draft_model` 与 `mtp_draft_vocab`。
- 必须有 `draft_vocab.bin`（草稿词表），否则即使 pack 正确也会退出。
- Qwen4 需要 `--draft-tap block-input`。
- CUDA 11.4 不是阻塞项：补丁 0004 后 `dflash2.cu` 编译通过，交付引擎实际加载 drafter。

同一 128-token 中文回答（thinking off）：

| 配置 | 解码 | expert cache | drafter 显存 |
|---|---:|---:|---:|
| `--spec 2` lookup | 52.0 tok/s | 5,563 slots | 0 |
| DFlash2 `--spec 6` | **68.4 tok/s** | 5,307 slots | 399 MiB + 170 MiB head + 338 MiB 缓冲 |

参数扫描（12 GB，1 槽，256K，`draft_tap=block-input`；每组先预热，取稳态 3–5 次）：

| spec / draft_conf | 说明型 prompt 稳态 | 代码型 prompt 稳态 |
|---|---|---:|
| 4 / 0.35 | 96–103 tok/s | — |
| 6 / 0.35（上游默认） | 99–108 | 148–152 |
| 8 / 0.35 | **104–114** | **155–160** |
| 8 / 0.50 | 108–112 | 142–144 |
| 6 / 0.20 / 0.50 | 89–107 / 96–110 | — |

12/16 GB 配置取 **`spec = 8`、`draft_conf = 0.35`**：两类 prompt 的稳态都最好；`spec=8` 比 `spec=6`
多约 86 MiB 验证缓冲（12 GB 上仍余约 807 MiB）。首次请求受 cold prompt 影响，不计入稳态。
6/8 GB 不默认开启（专家缓存太小，收益不确定）。引擎日志同时提示：在 12 GB 卡上 MTP 在多数测量中更快，
但 Qwen4 的 MTP 运行时不受支持，因此 DFlash2 是当前唯一可用的投机解码路径。

## 监控指标与页面（交付目录，RTX 3060 12 GB）

`/metrics` 实测字段：

- `live`：6,029 token 长 prompt 期间 `state=reading`、`prompt_read` 递增到 6,024、预填充 1.6k tok/s；
  解码期间 `generated/tok_s/reused` 有值（约 90–105 tok/s）。
- `engine`：`expert_slots=5029`、`experts=10240`、`expert_cache_mib=6144`、`vram_free_mib=893`、
  `spec=8`、`mtp_max=8`、`lookup=3`、`gen`（引擎启动计数）。
- `hardware`：`ram_used/ram_total`、`gpu_power_limit=170`、PCIe `gpu_pcie_rx_mb/gpu_pcie_tx_mb`
  —— 解码期间 0.7–4.3 GB/s 接收，与专家缓存未命中的主机读取一致。
- `history`：解码/预填充速度、PCIe 接收、内存的数组（5 s 采样）。
- `conversation_cache`、`requests_kept` 有值。

页面功能（手动驱动 + 截图核对）：默认中文、会话置顶分组、标题栏与 `ctx 已用/总量`、生成时输入区的
实时 `tok · t/s`、思考面板自动跟随、悬停操作条（复制/重新生成/编辑/回到此处）、示例提示卡片、
浅色与深色主题、`/monitor.html` 的硬件卡片。

## 视觉输入（交付目录，12 GB）

引擎需要 `--vision`（不带参数的 flag），图片编码器由 `[vision]` 段配置（`strata-vision.exe` +
`mmproj-BF16.gguf`，CPU）。两处都开启时：

- `/health` 报 `images: true`、`vision.enabled: true`、`reader: cpu`；
- 一张 1495×1050 的监控页截图（data URL）被正确描述，`prompt_tokens = 308`（含图片占位）；
- 对话页的能力标记出现“图片”，附件按钮允许选图片。

若引擎缺少 `--vision`，图片请求返回 `this engine was started without --vision`。

## 交付包完整性

```powershell
cd 交付包 ; sha256sum -c SHA256SUMS        # 95 个文件全部 OK
```

清单覆盖程序、CUDA 运行库、网页、四档 profile、权重与会话目录说明；不包含运行期生成的
`logs/` 与 `sessions/` 缓存内容。`/props` 报 `server_version` 与 `VERSION` 一致、`cuda=11.4`、`arch=sm_75/sm_80/sm_86`、
`context=262144`。

## 未验证

| 项 | 状态 |
|---|---|
| Windows 7 SP1 真机运行 | 未做（导入表与 API 审计已通过） |
| RTX A4000 16 GB（`parallel = 2`、256K） | 未做 |
| 6 GB / 8 GB 实机（含 Win7 8 GB 测试机） | 未做，配置按预算推算 |
| `.strata`（Compact/Balanced/Ultra）权重 | Compact-v3 已按主路线实测，精度与体积均不如交付权重（见上节）；Balanced 在 12 GB 上实测后放弃（专家驻留仅 35.6%）；q4-lite 引擎不在交付范围 |
| 控制向量 / 实验性速度投影 | 引擎与配置可透传，但本项目的请求级开关与 `cvec` 观测未接；见 [ENGINE_PARAMS.md](ENGINE_PARAMS.md) |
| GPU 监控在没有 NVIDIA 驱动的机器上 | 相应卡片显示 `—`，`hardware_static.gpu_note` 说明原因 |

## 调参 Agent（0.2.3，RTX 3060 12 GB）

API 级验证（`profiles/strata-12g.toml` 实改）：

| 操作 | 结果 |
|---|---|
| `apply {engine.spec: 6}` | `applied: true`，约 17–21 s；`gen` 加一、`mtp_max = 6`，`*.last-good` 生成 |
| `apply` + `simulate_failure` | `applied: false, rolled_back: true`；文件恢复、引擎健康、benchmark 正常 |
| 再加 `simulate_rollback_failure` | `fatal: true, rolled_back: false`，两个错误均返回，页面在线，磁盘为原配置 |
| 熔断后 `/api/agent/restart` | `load()` 显式清除 Failed 闩锁后恢复成功（普通请求仍受熔断保护） |
| `rollback`（语义修正后） | 恢复**修改前**的备份：`spec` 6 → 8、`mtp_max = 8` |
| `benchmark {runs: 1, max_tokens: 64}` | 真实 chat 记录：`decode_tok_s/prompt_ms/decode_ms/reused` 齐全 |

引擎对超大 `expert_cache`/`kv_resident` 会自适应收缩，合法配置无法制造 OOM；
回退与 fatal 用上述测试钩子验证。引擎容忍未知 flag，不会因多写一个键而启动失败。

浏览器端到端（自然语言驱动，Agent 调参开关打开）：

- 模型自主完成 `get_system_status` → `preview` → `apply` → `run_benchmark` → 解释：
  `spec` 8 → 6 重启成功（约 17 s），两次测速均值 115.09 → 109.21 tok/s（-5%），
  模型据真实数字建议改回 8，并指出 last-good 语义问题（已据此把 `rollback` 改为恢复修改前备份）。
- 模型把嵌套 `set` 双重序列化成字符串时服务器返回类型错误；执行层已加兼容解析，
  提示词也明确 `set` 必须是嵌套 JSON 对象。
- 开关关闭后发送普通消息：`/api/requests` 的 `input` 不含调参提示词与工具，行为与 0.2.2 一致。
- 工具卡片（diff、benchmark 表、回退标记）与 `ctx` 统计、思考面板渲染正常。
