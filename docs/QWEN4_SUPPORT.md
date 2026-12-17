# Qwen4-35B-A3B 在 Strata 中的支持现状

本文根据上游 `v0.2.33` / engine `0.1.83` 的文档与源码整理，是模型与量化选型的依据。
文中的 `docs/…`、`terminal/…`、`engine/…` 指**上游 Strata 仓库**的路径，本项目的文件在 `Strata-Win7/` 下。

结论先说：**支持，但分两条引擎/格式路径；GGUF 需要转换，`.strata` 原生包需要另一个引擎。**
当前交付走 GGUF + `q4_lite` 几何的 `strata` 引擎，权重为 **GSQ-RCO IQ3_S + PLE-Q8_0**：
运行参数以 [`profiles/`](../profiles) 与 [PROFILES.md](PROFILES.md) 为准，实测数据以
[EXPERIMENTS.md](EXPERIMENTS.md) 为准；`.strata` 原生路径不在当前交付范围。

---

## 1. 模型与引擎路径

Qwen4-35B-A3B 是 `qwen4exp` 架构在 `q4_lite` 形状上的首个公开模型：

- 40 个 trunk 层 + 文件内的 MTP 块 `blk.40`（41 块）；
- MoE：每层 256 个专家；
- 10 个 full-attention 层（2 个 KV head × 256），其余为 GDN/线性注意力路径；
- `n_embd` 2048，专家 FF 512；
- 独立的 PLE/engram 表（`per_layer_token_embd.weight`，约 11.5 GB）；
- 原生支持 1M 上下文（按显存/配置而定）。

两条路径：

| 路径 | 引擎 | 权重格式 | 说明 |
|---|---|---|---|
| A. GGUF | `strata`，编译时 `-DSTRATA_GEOMETRY=q4_lite` | llama.cpp 风格 GGUF + Strata 原生 pack | 上游 `docs/QWEN4_35B.md` 的配方；需要转换 |
| B. 原生包 | `strata-q4-lite`（独立 CMake 工程，`src/q4lite`） | `.strata` v1.1（Compact / Balanced / Ultra） | 面向 12/24/32 GiB 卡；无需 GGUF 转换 |

> 注意：默认的 `strata` 构建是 `flash_next` 形状（Qwen3.8-Flash-Next），**不能**直接跑 Qwen4。  
> Qwen4 必须用 `-DSTRATA_GEOMETRY=q4_lite` 构建（`flash_next` 形状不适用）；`tools/build-engine.ps1` 已默认 `q4_lite`。真实权重推理在 RTX 3060 12 GB 上的端到端结果见 [EXPERIMENTS.md](EXPERIMENTS.md)。

---

## 2. GGUF 路径（`strata` 引擎）

### 2.1 支持的 GGUF 文件族

上游 README / 文档列出：

| 提供方 | 文件 | 主干 + PLE（两片合计） | 说明 |
|---|---|---:|---|
| Unsloth | `UD-Q4_K_XL` | 24.72 + 11.52 = 36.24 GB | 质量最高档；需较多 offload |
| Unsloth | `UD-Q4_K_M` | 23.66 + 11.52 = 35.18 GB | `docs/QWEN4_35B.md` 的示例文件 |
| Unsloth | `UD-IQ4_XS` | 20.52 + 11.52 = 32.04 GB | 4-bit 附近的折中 |
| Unsloth | `UD-IQ3_XXS` | 17.21 + 11.52 = 28.74 GB | **本项目使用**；12 GB 可跑 |
| ISTA-DASLab | `GSQ-RCO-IQ2_S` | 13.39 + PLE | 2.75 bpw；最小；PLE 另计 |
| ISTA-DASLab | `GSQ-RCO-IQ3_XXS` | 15.54 + PLE | 3.25 bpw；PLE 另计 |
| ISTA-DASLab | `GSQ-RCO-IQ3_S` | 16.61 + PLE | 3.50 bpw；质量更好；PLE 另计 |

> Unsloth 的 UD 文件固定两片：`00001` 是主干，`00002` 是 PLE/engram 表。≤Q4_K 的 PLE 为 IQ4_NL
> 11.52 GB，Q5 为 Q5_1 15.36 GB，Q6/Q8 为 Q8_0 21.76 GB；GSQ-RCO 的 PLE 也是单独文件，
> 表中大小不含 PLE。`.strata` Balanced 的 22.64 GB 与 `UD-Q4_K_XL` 无关。

> 具体每个文件的每层类型以 GGUF 头为准。上游 `terminal/tools/quant_formats.py` 可以只用 HTTP Range 读取 GGUF 头，列出每层类型，不需要下载全部权重。

### 2.2 GSQ-RCO 文件的量化类型

`docs/QWEN4_35B.md` 第 14 节给出：

| 文件 | 路由 gate/up 类型（40 层） | 路由 down 类型（40 层） |
|---|---|---|
| IQ2_S | IQ1_S 3, IQ1_M 3, IQ2_XXS 15, IQ2_XS 9, IQ2_S 3, IQ3_S 7 | IQ2_XXS 3, IQ2_XS 10, IQ2_S 9, IQ3_XXS 2, IQ3_S 16 |
| IQ3_XXS | IQ1_M 1, IQ2_XXS 5, IQ2_XS 4, IQ2_S 9, IQ3_XXS 3, IQ3_S 18 | IQ2_XXS 1, IQ2_XS 1, IQ2_S 4, IQ3_XXS 4, IQ3_S 30 |
| IQ3_S | IQ1_M 1, IQ2_XXS 2, IQ2_XS 1, IQ2_S 2, IQ3_XXS 7, IQ3_S 27 | IQ2_S 1, IQ3_XXS 2, IQ3_S 37 |

其他张量：

- attention / shared-expert：`IQ4_XS / Q4_K / Q5_K / Q6_K / Q8_0`；
- token embedding：BF16；
- PLE/engram 表：Q8_0 或 BF16（GSQ-RCO 的 n-gram 表 Q8_0 为 21.76 GB）；
- gate 与 up 在同一层总是同类型。

### 2.3 Unsloth UD 文件的类型（按文件）

上游 `docs/QUANTS.md` 的逐层表是针对 Qwen3.8-Flash-Next 的，不应直接套到 Qwen4；Qwen4 的 UD 文件以 GGUF 头为准。已知：

- `UD-Q4_K_XL`：gate/up 以 Q4_K 为主（部分层 Q5_K），down 以 Q5_1 为主（部分层 Q8_0）；attention/shared-expert 为 Q8_0，PLE 表 IQ4_NL；
- `UD-IQ4_XS`：gate/up 以 IQ3_S 为主（部分层 IQ4_XS），down 以 IQ4_NL 为主（部分层 Q8_0）；
- `UD-IQ3_XXS`：更小的 i-quant 组合，具体以文件头为准。

### 2.4 必须的转换

发布的 GGUF 是 41 块（40 trunk + `blk.40`），且使用 llama.cpp 的 merged tensors。`strata` 的 q4_lite 引擎需要：

```bash
# 1. 切成 40 块 trunk view，并拆分 merged tensors
python terminal/tools/qwen4_split_gguf.py \
    --gguf Qwen4-35B-A3B-UD-Q4_K_M-00001-of-00002.gguf \
    --out  qwen4-35b-a3b-trunk40.gguf

# 2. 生成原生 pack（专家 blob + 布局）
python terminal/tools/iq_pack.py \
    --gguf qwen4-35b-a3b-trunk40.gguf --out pack-trunk40 --compat-bf16

# 3. 专家 profile（40 层 x 256 专家；可选，--expert-cache auto 需要）
python tools/make_profile.py --no-base --n-layer 40 --n-expert 256
```

运行参数（关键）：

```text
--pack pack-trunk40
--native qwen4-35b-a3b-trunk40.gguf
--native-dense-gguf qwen4-35b-a3b-trunk40.gguf
--ple-gguf Qwen4-35B-A3B-UD-Q4_K_M-00002-of-00002.gguf
--expert-profile expert-profile.bin
--expert-cache auto --prefill 4096
--max-context 32768 --kv int8
--spec 2
```

注意：

- `--native-dense-gguf` 必须是 trunk view；只给 `--native` 会把 `--ple-gguf` 也加入 dense 列表，重复张量被拒绝。
- `--ple-gguf` 是**第 2 个分片**（含 `per_layer_token_embd.weight` 的那个），不是第 1 个。
- 量化行是自包含的，trunk 切分是字节级切片，不会重新量化。

### 2.5 MTP / DFlash2

- **MTP**：发布的 `MTP/mtp-Qwen4-35B-A3B-Q8_0.gguf` 是 41 块 `qwen4exp`，布局是 `nextn.*`，不是 Flash-Next 的 `fc_*`。需要：
  ```bash
  python terminal/tools/mtp_qwen4_rt.py --gguf MTP/mtp-Qwen4-35B-A3B-Q8_0.gguf --out mtp/rt
  # 然后 --mtp mtp/rt --spec 4
  ```
  GSQ-RCO 文件自带 `blk.40`（Q4_K，0.49 GB），可用 `qwen4_mtp_rt.py --experts native` 打包；推荐 `--spec 3`。
- **DFlash2**：NVIDIA `sm_75+` 可选（`RadixArk/Qwen4-35B-A3B-Dflash2`，405.4 MB / 222.7 MB pack），默认仍是 MTP；`--spec 6 --draft-conf 0.35`，约 0.9 GiB 额外显存。12 GB 实测 52 → 68.4 tok/s，但 expert cache 少约 4.6%；需要 `--draft-tap block-input` 和 `draft_vocab.bin`。见 `docs/EXPERIMENTS.md`。
- **无 MTP 也能跑**：`--spec 2` 的 lookup drafting 可用，只是速度低一些。

### 2.6 KV 缓存格式

`--kv fp16|int8|fp8|k8v4|q4_0`。Qwen4 只有 10 个 full-attention 层有 KV：

| 格式 | 每 token | 32K | 256K |
|---|---:|---:|---:|
| fp16 | 20,480 B | 0.62 GiB | 5.0 GiB |
| int8 | 10,560 B | 0.32 GiB | 2.6 GiB |
| fp8 (E4M3) | 10,560 B | 0.32 GiB | 2.6 GiB |
| k8v4 | 8,160 B | 0.25 GiB | 2.0 GiB |
| q4_0 | 5,760 B | 0.18 GiB | 1.4 GiB |

上游对该路径的推荐默认是 **int8**（prompt 处理最快，decode 与 fp16 在噪声内）。

---

## 3. 原生 `.strata` 路径（`strata-q4-lite` 引擎）

### 3.1 它是什么

`.strata` 是 Strata 自己的模型容器，不是 GGUF。Qwen4 的官方 `.strata` 文件是 **v1.1/v1.2 的 Page16K 布局**：文件头 + 段表 + manifest JSON + 权重段。权重不是 llama.cpp 的 Q4_K/IQ3_S 块，而是 Strata 的 S_K superblock：

- `S1.5`：base-3 三值，58 B / 256 权重；
- `S2_K` / `S3_K` / `S4_K` / `S5_K` / `S6_K`：2/3/4/5/6-bit；
- `E8P`：8 值码本 + 符号位；
- `S8_K`：int8。

每个张量在 manifest 里指定自己的格式，所以“Compact/Balanced/Ultra”不是单一 bpw，而是逐张量分配的结果。路由专家的 slab 按 16 KiB 对齐，CPU/GPU 解码到相同整数，保证 bit-exact。

三个官方包（来自 `terminal/strata_control/qwen4_family.py`，带固定 SHA-256）：

| 包 | 字节数 | 大小 | 面向显存 |
|---|---:|---:|---:|
| Compact | 11,489,329,152 | 11.49 GB | 12–16 GB |
| Balanced | 22,636,199,936 | 22.64 GB | 24 GB |
| Ultra | 28,078,309,376 | 28.08 GB | 32 GB+ |

**PLE/engram 表是单独的 GGUF**：`Qwen4-35B-A3B-PLE-Q4.gguf`（11.52 GB）或 `-PLE-Q8_0.gguf`（21.76 GB）。MTP drafter 也是单独的 `Qwen4-35B-A3B-MTP.strata`。所以 Compact 的 11.49 GB **不包含** PLE；总磁盘约 11.49 + 11.52 = 23 GB（再加 MTP）。A4000 16GB 上 PLE 应放 RAM/SSD，不能全放 VRAM。

上游 v0.2.30 起另有 **v3（Q4S v6 布局）**：`Qwen4-35B-A3B-Compact-v3.strata`（15,262,613,504 B ≈ 15.26 GB）
与 `Qwen4-35B-A3B-Balanced-v3.strata`（24,869,666,816 B ≈ 24.87 GB）。v3 默认走**主 `strata` 引擎**
（dense 半由 `terminal/tools/qwen4_strata_to_gguf.py` 转成 GGUF、专家原位读取，参数见
`qwen4_family.main_engine_args`），v2 文件继续走 `strata-q4-lite`。本项目实测 Compact-v3 的
KL/top-1 与磁盘占用均不如交付的 GSQ-RCO IQ3_S（见 [EXPERIMENTS.md](EXPERIMENTS.md)），
因此 `.strata` 仍不在交付范围。

### 3.2 `strata-q4-lite` 引擎

它是 `engine/src/q4lite` 的 **独立 CMake 工程**（`strata-q4-lite` 可执行文件），不是 `strata` 主目标：

- 自己的 `Q4Engine`、`Q4File`、`Q4Engine` 前向、Q4 注意力/GDN/MoE kernel；
- 编译形状固定为 `q4_lite`；
- 支持 CUDA / HIP；
- 行协议与参数键名取自 `engine/src/q4lite` 源码：`--serve`、`--parallel`、`--mtp`/`--dflash2`、`--vision`、
  `--features`、`--ple-io auto|direct|ram|mmap`、`--ram-budget-mib`、`--vram-budget`、`--vram-reserve-mib`、
  `--kv fp16|int8|fp8|k8v4|q4_0`。**该可执行文件没有 `--help`**（实测：`strata-q4-lite: unknown option --help`），
  所以真要启用这条路径时，参数拼写要按当时的上游源码逐项核对，下面的启动只是概念示例。

典型启动（概念示例）：

```text
strata-q4-lite.exe ^
  --model Qwen4-35B-A3B-Compact.strata ^
  --ple-gguf Qwen4-35B-A3B-PLE-Q4.gguf ^
  --mtp Qwen4-35B-A3B-MTP.strata --spec 2 ^
  --max-ctx 32768 --kv int8 ^
  --serve
```

`--serve` 与 `strata` 一样是 stdin/stdout 行协议（`INFO` → `READY` → `GEN`/`T`/`DONE`；批槽为 `BGEN`/`BT`/`BDONE`），HTTP/tokenizer/chat template 仍由 Rust 外壳负责。

### 3.3 与 GGUF 路径的对比

| 维度 | `.strata` Compact + `strata-q4-lite` | GGUF + `strata`（q4_lite 几何） |
|---|---|---|
| 权重格式 | Strata 原生 `.strata`（S_K/E8P） | llama.cpp GGUF（K-quant/IQ） |
| 转换 | 不需要 | 需要 trunk 切分 + `iq_pack.py` + profile |
| 引擎 | `strata-q4-lite`（独立 CMake） | `strata` 主目标 |
| PLE | 单独 GGUF | 单独 GGUF |
| 大小 | Compact 11.49 GB | UD-Q4_K_XL 通常更大 |
| 12–16GB 适配 | 设计目标 | 需要 offload |
| 可移植性 | 仅 Strata | llama.cpp 生态 |
| 本项目状态 | **已用 CUDA 11.4 编译/启动；Balanced 实测后删除（12 GB 仅 35.6% 专家驻留）** | **已编译并端到端实测** |

### 3.4 对本项目的影响

- `strata` 主目标的 **q4_lite 几何**构建（约 98.4 MB）是 GGUF 路径，已端到端实测。
- `strata-q4-lite` 是另一个 C++20 CMake 工程，已用 `patches/0006` 在 CUDA 11.4 下编译、启动，并接入 Rust 外壳的 `[engine] kind = "q4lite"`；因缺 `.strata` 权重，真实推理未验证。
- 如果目标是 A4000 16GB 上“下载即用、显存最友好”的产品路径，Compact + `strata-q4-lite` 是最合适的；但这是一条独立工作流，不能和当前 GGUF 构建混为一谈。
- 如果优先复用已验证的引擎，则走 GGUF 路径；16GB 上 IQ2_S/IQ3_XXS 仍需 offload。

---

## 4. 质量与性能参考（上游数据，非 3060）

上游在 R9700 32GB / RTX 5090 上对 GSQ-RCO 的测量（`docs/QWEN4_35B.md` 第 14 节）：

| 文件 | 无 MTP decode | `--spec 3` decode | 显存（无/有 MTP） |
|---|---:|---:|---:|
| IQ2_S | 85.9 tok/s | 128.9 tok/s | 13,170 / 13,892 MiB |
| IQ3_XXS | 84.6 tok/s | 120.5 tok/s | 15,170 / 15,932 MiB |

这是 32GB 卡、全部专家驻留 VRAM 的数字；12GB 3060 不能直接套用。3060 上需要 expert cache/CPU offload，decode 会明显低于这些数字，必须实测。

---

## 5. 本项目的实现状态

1. **GGUF 路径已实现并在 12 GB 上实测**：`-DSTRATA_GEOMETRY=q4_lite` 的 `strata` 引擎 + 真实 IQ3_S 权重，
   见 [EXPERIMENTS.md](EXPERIMENTS.md)。
2. **交付权重**：GSQ-RCO IQ3_S（`trunk40.gguf` + `pack-trunk40/`）、PLE-Q8_0（`ple_io = "direct"`，
   不占 RAM/VRAM）、40 层 × 256 专家的 `expert-profile.bin`。
3. **`.strata` 原生路径**：`strata-q4-lite` 已能在 CUDA 11.4 / MSVC 19.29 下编译启动，但未进入交付；
   缺真实权重下的加载验证与双引擎发布流程，这里只保留研究结论。
4. **投机解码**：Qwen4 不支持 MTP 运行时，DFlash2 是唯一可用的路径（12/16 GB 默认开启）。
5. **性能数字**：上游数据来自 V100 / R9700 / 5090 等卡。3060、A4000 的解码速度、首 token、显存占用
   一律以本项目自己的实测为准；未实测的档位不写数字。

## 6. 快速对照表

| 问题 | 答案 |
|---|---|
| Strata 支持 Qwen4-35B-A3B 吗？ | 支持；`qwen4exp` + `q4_lite` 形状 |
| GGUF 路径引擎？ | `strata`，编译时 `-DSTRATA_GEOMETRY=q4_lite` |
| 原生包引擎？ | `strata-q4-lite`（独立 CMake 工程） |
| GGUF 需要转换吗？ | 需要：trunk 切分 + `iq_pack.py` + expert profile |
| 支持哪些 GGUF？ | Unsloth UD-Q4_K_XL / UD-IQ4_XS / UD-IQ3_XXS / UD-Q4_K_M；GSQ-RCO IQ2_S / IQ3_XXS / IQ3_S |
| 支持哪些专家量化？ | IQ1_S/IQ1_M/IQ2_XXS/IQ2_XS/IQ2_S/IQ3_XXS/IQ3_S，以及 Q4_K/Q5_K/Q5_1/Q6_K/Q8_0 等 K-quant（按文件/层） |
| 原生包有哪些？ | Compact 11.49 GB / Balanced 22.64 GB / Ultra 28.08 GB |
| 12GB 3060 推荐？ | Compact（`.strata`，需 q4-lite 引擎）或 IQ2_S/IQ3_XXS GGUF + offload |
| KV 格式？ | fp16 / int8 / fp8 / k8v4 / q4_0 |
| MTP？ | 支持；sidecar 需 `mtp_qwen4_rt.py`；GSQ-RCO 自带 `blk.40` |
| DFlash2？ | 支持，NVIDIA sm_75+ opt-in；约 1.2 GiB 额外显存 |
| 视觉？ | 已交付：`strata-vision`（上游 0.2.25+）+ `mmproj-BF16.gguf`（0.9 GB），CPU 编码器，不占显存 |


---

## 7. 精度对比：GSQ-RCO-IQ3_S vs UD-Q4_K_XL

### 7.1 标称精度

- `GSQ-RCO-IQ3_S`：平均 3.50 bpw，16.61 GB；gate/up 以 IQ3_S 为主（27/40 层），down 以 IQ3_S 为主（37/40 层），但 attention/shared 张量是 IQ4_XS / Q4_K / Q5_K / Q6_K / Q8_0。
- `UD-Q4_K_XL`：4-bit K-quant 档，文件通常大于 IQ3_S；gate/up 以 Q4_K 为主（部分 Q5_K），down 以 Q5_1 为主（部分 Q8_0）。

**标称上 UD-Q4_K_XL 更高**：更多 bit、更多 Q5/Q8 回退。  
但 GSQ-RCO 是逐张量 RCO 分配，非专家张量保留较高精度，所以实际差距不一定像“3.5 bit vs 4.5 bit”那么大。

### 7.2 上游实测数据（注意：不是 Qwen4）

**Qwen4 本体的实测（来自 `terminal/strata_control/qwen4_family.py` 的 `GGUF_QUANTS`，top-1/KL 对 BF16）：**

| 文件 | 与 BF16 同 top-1 | 平均 KL |
|---|---:|---:|
| UD-Q5_K_XL | 97.92% | 0.0128 |
| UD-Q6_K_XL | 97.83% | 0.0122 |
| UD-Q8_K_XL | 97.97% | 0.0120 |
| UD-Q4_K_XL | 97.69% | 0.0153 |
| UD-IQ4_XS | 97.05% | 0.0207 |
| UD-IQ3_XXS | 96.44% | 0.0337 |
| GSQ-RCO-IQ2_S / IQ3_XXS / IQ3_S | 未测 | 未测 |
| Compact / Balanced / Ultra | 未测 | 未测 |

这组是 Qwen4 本体的数据，比 Qwen3.8 的同族表更直接。它确认：
- UD-Q4_K_XL 明显好于 UD-IQ3_XXS（KL 0.0153 vs 0.0337）；
- GSQ-RCO 三个文件没有官方 top-1/KL；
- `.strata` 三个档位也没有官方 top-1/KL。

另一个参考是 `docs/QUANTS.md` 的同量化族在 **Qwen3.8-Flash-Next** 上的质量表（R9700，4,995 个位置，Q8_0 参考）：

| 量化 | 与 Q8_0 同 top-1 | 平均 KL | KL p99 | 困惑度（Q8_0 4.052） |
|---|---:|---:|---:|---:|
| UD-Q4_K_XL | 93.09% | 0.056 | 0.829 | 4.068 |
| IQ3_S | 87.69% | 0.144 | 1.975 | 4.097 |
| IQ3_XXS | 84.46% | 0.202 | 2.433 | 4.119 |
| UD-IQ4_XS | 88.91% | 0.101 | 1.596 | 4.120 |

这组数据明确显示：在同一模型上，**UD-Q4_K_XL 的质量明显高于 IQ3_S**（KL 0.056 vs 0.144，top-1 93.09% vs 87.69%）。

**但目前没有找到 Qwen4-35B-A3B 上 IQ3_S vs UD-Q4_K_XL 的 KL/困惑度对比**。上游 Qwen4 文档只有：
- GSQ-RCO 的逐层类型、大小、速度、显存；
- “MTP 开/关文本一致”；
- 没有 Qwen4 的 `quant_quality.py` 结果表。

所以对 Qwen4 的结论是：**按量化族和 Qwen3.8 的同族数据推断，UD-Q4_K_XL 精度更高。**
2026-12-09 已用 Q8_K_XL 参考实测 GSQ-RCO 与 Unsloth 的四档 KL，见 7.5。

### 7.3 Compact 档位的精度大概水平

`.strata` 没有公开的 top-1/KL，但可以从文件大小和专家编码估算：

- Compact 11.49 GB；按 35B 参数粗算，**平均约 2.6 bpw**（文件含元数据/对齐和非专家高精度张量，所以路由专家实际更低）。
- `q4_moe.hpp` 的注释给出 Compact 的专家编码混合：`(1,1)` = S1.5、`(7,7)` = S2_E8P、`(4,4)` = S4_K、`(3,4)` = S3_K/S4_K；Balanced/Ultra 才是 `(5,6) (6,8) (4,5) (3,4) (6,6) (8,8)`。
- 因而 Compact 属于 **2–3 bit 档**，质量预期：
  - 低于 `UD-Q4_K_XL`（4-bit K-quant，Qwen4 实测 top-1 97.69%、KL 0.0153）；
  - 低于 `UD-IQ4_XS`（top-1 97.05%、KL 0.0207）；
  - 与 `UD-IQ3_XXS`（3.25 bpw，top-1 96.44%、KL 0.0337）相比，Compact 更小，通常不会更好；可能接近或低于 IQ3_XXS；
  - 与 `GSQ-RCO-IQ2_S`（2.75 bpw）相比，Compact 更小，质量大概率不占优，但 `.strata` 的逐张量分配可能缩小差距。
- 结论：**Compact 是“12–16GB 能装下”的档位，不是质量档位**。日常聊天/摘要可用；硬推理、代码、长文档问答建议 Balanced/Ultra 或 GGUF IQ3_XXS 以上。

### 7.4 建议的实测方法

用上游 `terminal/tools/quant_quality.py`，以 Q8_0 为参考，在同一台 A4000 上跑：

```bash
python terminal/tools/quant_quality.py run --config strata-iq3s.json --out iq3s.tsv
python terminal/tools/quant_quality.py run --config strata-q4kxl.json --out q4kxl.tsv
python terminal/tools/quant_quality.py run --config strata-q8_0.json --out q8_0.tsv
python terminal/tools/quant_quality.py compare q8_0.tsv iq3s.tsv --segments
python terminal/tools/quant_quality.py compare q8_0.tsv q4kxl.tsv --segments
```

记录：同 top-1 比例、平均 KL、KL p99、困惑度；同一组 5 x 1,000 token（代码、文档、英文、德/法/日/中、agent transcript）。这是回答“哪个精度高”的唯一严谨方式。

### 7.5 Qwen4 KL 实测（2026-12-09，RTX 3060 12 GB）

参考是 Unsloth `UD-Q8_K_XL`（不是 BF16）。254 个 next-token 位置，方法、脚本和逐项数据见
`docs/EXPERIMENTS.md`；所有模型共用同一 `PLE-Q8_0` 表。下表“转换后大小”是 trunk+pack，不含共享 PLE（21.76 GB）。

| 模型 | KL(ref‖model) nats | top-1 vs Q8 | 转换后大小 |
|---|---:|---:|---:|
| UD-Q8_K_XL（参考） | 0 | 100% | 42.44 GB |
| GSQ-RCO IQ3_S | 0.0868 ± 0.0109 | 92.1% | 18.01 GB |
| GSQ-RCO IQ3_XXS | 0.1079 ± 0.0112 | 84.6% | 16.93 GB |
| **UD-IQ3_XXS** | **0.0777 ± 0.0092** | 89.4% | 17.55 GB |
| UD-IQ2_M | 0.1021 ± 0.0110 | 87.8% | 15.43 GB |

- 同尺寸对 1（GSQ IQ3_S vs UD-IQ3_XXS）：UD 的 mean KL 低 0.0091，但配对 95% bootstrap CI
  [-0.027, +0.009]，**不显著**；GSQ 的 top-1 更高（92.1% vs 89.4%）。
- 同尺寸对 2（GSQ IQ3_XXS vs UD-IQ2_M）：0.108 vs 0.102，CI [-0.022, +0.011]，**不显著**；
  UD 小 1.5 GB，空间效率更好。
- 上游对 BF16 的数据可作锚点：UD-IQ3_XXS 0.0337 / 96.44% top-1，UD-Q8_K_XL 0.0120 / 97.97%。
  本表是“对 Q8”，绝对值不可与上游直接比，只用于同表排序。
- 结论：**没有统计显著的赢家**；Unsloth 的 mean KL 略低、空间效率更好，GSQ 的 top-1 略高。
- **交付选型：GSQ-RCO IQ3_S + PLE-Q8_0**（top-1 92.1% 最高，关键 token 误差更低）；
  UD-IQ3_XXS 是 mean KL 最低的备选，要省空间可选 UD-IQ2_M。

---

## 8. A4000 16GB 目标分析

RTX A4000 16GB 与 RTX 3060 12GB 同为 **sm_86**，本项目二进制不需要改 arch；区别是显存多 4GB、带宽约 448 GB/s（3060 约 360 GB/s），更适合 Qwen4 的 expert cache。

### 8.1 显存预算

Qwen4 的 PLE/engram 表约 11.5 GB（IQ4_NL）或 21.76 GB（Q8_0），不能和 16GB 权重一起全放 VRAM。建议：

- PLE 表放 RAM/SSD：`--ple-io direct`（SSD，默认）或 `--ple-io ram`（RAM 足够时锁定）；
- 用 `--ple-row-cache`、`--ple-inflight` 调读取；
- VRAM 留给专家/dense/KV；`--expert-cache auto`。

### 8.2 16GB 上的选择

| 方案 | 权重大小 | 16GB 适配 | 质量 | 备注 |
|---|---:|---|---|---|
| `.strata` Compact | 11.49 GB（不含 PLE） | 最好，留 ~4.5GB | 中 | 不在当前交付范围；q4-lite 已编译，缺真实权重验证 |
| GSQ-RCO-IQ2_S | 13.39 GB + PLE | 较好，留 ~2.6GB | 较低 | 需转换；PLE 外置 |
| GSQ-RCO-IQ3_XXS | 15.54 GB + PLE | 很紧，需 offload | 中 | 需转换；A4000 可尝试 |
| GSQ-RCO-IQ3_S | 16.61 GB + PLE | 超过 16GB，必须 offload | 中高 | 需转换；A4000 可尝试 |
| UD-IQ3_XXS（本项目） | 28.74 GB（16.73 + 11.52） | 较好，可加大 expert cache | 中 | 已实测；3060 12GB 可跑 |
| UD-Q4_K_XL | 36.24 GB（24.72 + 11.52） | 必须较多 offload | 最高 | 需转换；RAM/SSD 要够 |

### 8.3 当前 16 GB 配置的选择

- **交付配置**：GSQ-RCO IQ3_S + PLE-Q8_0，`expert_cache = "auto"`、`kv = "int8"`、
  `kv_resident = 32768`、2 槽 + DFlash2；与 12 GB 同源，只是专家缓存更宽裕。
- **质量上限**：`UD-Q4_K_XL` 质量更高但体积大、offload 更多，16 GB 上 decode 会明显下降。
- **最低要求**：A4000 16 GB、32 GB 以上 RAM、NVMe（PLE 直读依赖 SSD 带宽）。
- **不建议**：在 16 GB 上同时追求全专家驻留与 PLE 驻留，两者会冲突。
- `.strata` Compact 在显存上最贴合 16 GB，但需要 `strata-q4-lite` 引擎，不在当前交付范围。

### 8.4 性能预期

上游没有 Qwen4 + A4000 的公开数字。可参考的 A4000 数据是 **Qwen3.8-Flash-Next UD-Q4_K_XL**（`docs/QUANTS.md`）：39 GiB 专家在 RAM、其余 NVMe，decode 14-20 tok/s，4K prompt 134-144 tok/s，受 SSD 限制。Qwen4 是 35B/40 层，架构不同，不能直接外推；A4000 上必须实测。

---

## 9. 目标硬件

- 生产目标：**RTX A4000 16 GB（sm_86）**；RTX 3060 12 GB 用于开发与低显存验证。
- 交付 fatbin 包含 `sm_75/sm_80/sm_86` 原生代码及 `sm_86` PTX，两卡直接使用其中的 `sm_86` cubin，不需要为 A4000 重新编译。
- 16 GB 的余量用于更大的专家缓存与 2 槽并行；PLE 外置（`ple_io = "direct"`）是硬约束。
- 待补测：A4000 上 IQ3_S 与 `UD-Q4_K_XL` 的精度/速度对比（`quant_quality.py`），
  以及 `parallel = 2` 相对 1 槽的实际收益。
