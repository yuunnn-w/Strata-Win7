# 模型与权重

本项目只支持一个模型：Qwen4-35B-A3B（Strata 里的 `qwen4exp` 架构、`q4_lite` 形状）。
这里写清楚它需要哪种文件、怎么准备、怎么选量化，以及不同显存下的预算。
具体的运行时参数在 [CONFIG.md](CONFIG.md) 和 [AGENT_GUIDE.md](AGENT_GUIDE.md) 里。

## 1. 模型的形状

- 40 个 trunk 层，加上文件里自带的 MTP 块 `blk.40`（发布文件是 41 块）。
- 每层 256 个路由专家，`n_embd` 2048，专家 FF 512。
- 只有 10 层是 full-attention（2 个 KV head），其余走 GDN / 线性注意力，所以 KV 的实际占用比看着小。
- 有一张独立的 PLE / n-gram 表（`per_layer_token_embd.weight`），IQ4_NL 是 11.5 GB，Q8_0 是 21.76 GB。
- 原生支持 1M 上下文，实际能开多大由显存决定。

引擎必须用 `-DSTRATA_GEOMETRY=q4_lite` 编译。默认的 `flash_next` 形状是 Qwen3.8-Flash-Next，
跑不了 Qwen4；`tools/build-engine.ps1` 里已经写死。

## 2. 两条格式路径

| 路径 | 引擎 | 权重 | 本项目 |
|---|---|---|---|
| GGUF | `strata`（q4_lite 几何），需要离线转换 | llama.cpp 的 GGUF + Strata 原生 pack | 交付 |
| `.strata` 官方包 | 上游 v0.2.30 起也能走主引擎（v3 布局），旧版走 `strata-q4-lite` | Compact / Balanced / Ultra | 不交付 |

不选 `.strata` 的原因就是实测结果：官方 Compact-v3 在同样的测量条件下
KL 0.1433 nats/token、top-1 87.0%，而交付的 GSQ-RCO IQ3_S 是 0.0868 和 92.1%；
磁盘上 Compact-v3 也要 20.6 GB，比 IQ3_S 的 18.0 GB 更大。两头都不划算。

## 3. 支持哪些 GGUF

上游能读的文件族（大小是主干 + PLE 两片合计，来自上游文档，未在本机重测）：

| 提供方 | 文件 | 合计 |
|---|---|---:|
| Unsloth | UD-Q8_K_XL / UD-Q6_K_XL / UD-Q5_K_XL / UD-Q4_K_XL | 40 GB 级 |
| Unsloth | UD-Q4_K_M | 35.2 GB |
| Unsloth | UD-IQ4_XS | 32.0 GB |
| Unsloth | UD-IQ3_XXS | 28.7 GB |
| ISTA-DASLab | GSQ-RCO-IQ3_S | 16.6 GB + PLE |
| ISTA-DASLab | GSQ-RCO-IQ3_XXS | 15.5 GB + PLE |
| ISTA-DASLab | GSQ-RCO-IQ2_S | 13.4 GB + PLE |

发布文件都是两片：`00001` 是主干，`00002` 是 PLE 表。每层具体是什么量化以文件头为准，
上游的 `terminal/tools/quant_formats.py` 只用 HTTP Range 读文件头就能列出来，不必下载权重。

## 4. 离线准备

下载到的 GGUF 不能直接给引擎用，需要三步（工具都在上游仓库里）：

```bash
# 1. 41 块切成 40 块的 trunk view，并拆开 merged tensors
python terminal/tools/qwen4_split_gguf.py \
    --gguf Qwen4-35B-A3B-GSQ-RCO-IQ3_S-00001-of-00002.gguf --out trunk40.gguf

# 2. 生成原生 pack（专家 blob + 布局 + tokenizer）
python terminal/tools/iq_pack.py --gguf trunk40.gguf --out pack-trunk40 --compat-bf16

# 3. 专家热度表（40 层 × 256 专家，expert-cache auto 需要）
python terminal/tools/make_profile.py --no-base --n-layer 40 --n-expert 256 --out expert-profile.bin
```

两个容易踩的点：

- `native_dense_gguf` 必须也指向 trunk view。只给 `--native` 时引擎会把 `--ple-gguf` 也当成 dense 来源，
  重复张量会被拒绝。
- `ple_gguf` 是第二片（含 `per_layer_token_embd.weight`），不是第一片。

量化行本身是自包含的，trunk 切分是字节级切片，不会重新量化。
`--compat-bf16` 会把少量不是原生的 dense 张量舍入到 BF16（对 Q8 的最大误差 0.0039，对 IQ 是 0.0156），
专家字节和 PLE 不变。

DFlash2 的草稿模型也要打包：

```bash
python terminal/tools/dflash2_pack.py model.safetensors config.json \
    qwen4-35b-a3b-dflash2.q4_0-selq4.pack --q4_0 --q4_0-selector
```

需要哪些文件、来源、校验和，发布包里的 `MODEL.txt` 列得比这里全。

## 5. 量化怎么选（本机实测）

方法：以 Unsloth `UD-Q8_K_XL` 为参考，两段各 128 token 的文本（中英、代码、数学），
共 254 个 next-token 位置。用 `strata --serve` 加 `STRATA_DUMP_FIRST_LOGITS`，
对每个前缀发一个 `GEN 1`，只预填充一个 token；`--expert-cache 1 --expert-cache-cpu-order`
固定专家路径，`STRATA_ADAPT_FETCH=0`；KL 在完整 248,320 词表上算。
所有模型共用同一张 `PLE-Q8_0` 表，所以表里的“大小”不含 PLE。
同一张 Q8 跑两次的 KL 为 0、top-1 31/31，说明下面的差异不是缓存噪声。

RTX 3060 12 GB，参考是 Q8_K_XL（不是 BF16），绝对值不能和上游对 BF16 的数字直接比：

| 量化 | 转换后 trunk + pack | KL nats/token | top-1 与 Q8 一致 |
|---|---:|---:|---:|
| UD-Q8_K_XL（参考） | 42.44 GB | 0 | 100% |
| GSQ-RCO IQ3_S | 18.01 GB | 0.0868 ± 0.0109 | 92.1% |
| UD-IQ3_XXS | 17.55 GB | 0.0777 ± 0.0092 | 89.4% |
| GSQ-RCO IQ3_XXS | 16.93 GB | 0.1079 ± 0.0112 | 84.6% |
| UD-IQ2_M | 15.43 GB | 0.1021 ± 0.0110 | 87.8% |

两两对比（同尺寸）的配对差都在 95% 置信区间内跨零，没有统计显著的赢家：
UD-IQ3_XXS 的平均 KL 略低、体积小 0.5 GB；GSQ-RCO IQ3_S 的 top-1 高 2.7 个百分点。

交付选 GSQ-RCO IQ3_S + PLE-Q8_0：top-1 最高，关键 token 上的错误最少，体积可接受。
想再省空间可以换 UD-IQ2_M（15.4 GB），精度差在噪声范围内。

### 2027-01 复测：Unsloth Dynamic v3.5 与 engram Q8_0（引擎 0.1.101）

上游 v0.2.49 的 golden probe（vs BF16）里，UD-IQ3_XXS v3.5 是 KL 0.0337 / top-1 96.44%，
GSQ-RCO IQ3_S 是 0.045 / 95.87%，UD-IQ3_XXS 两项都更好；上游也把 UD-IQ3_XXS 列为 12–16 GB 卡的推荐档。

本机复测（RTX 3060 12 GB，同样的 254 位点，没有 Q8 参考，只比各臂自身的 PPL 与两两 KL；
`--expert-cache 1 --expert-cache-cpu-order` 固定专家路径，`--spec 2 --lookup-max-t 0`）：

| 臂 | 主干 | PLE 表 | PPL | 与 gsq 的 NLL 差 (t) | KL(gsq‖arm) | top-1 一致 |
|---|---|---:|---:|---:|---:|---:|
| gsq | GSQ-RCO IQ3_S | 旧 `ple-Q8_0`（160,003,086 行） | 4.354 | 0 | — | 100% |
| ud | UD-IQ3_XXS v3.5 | unsloth engram Q8_0（160,003,584 行） | 4.435 | +0.0185 (0.59) | 0.082 | 86.6% |
| ud_gspple | UD-IQ3_XXS v3.5 | 旧 `ple-Q8_0` | 4.474 | +0.0273 (0.91) | 0.083 | 88.2% |
| gsq_udple | GSQ-RCO IQ3_S | unsloth engram Q8_0 | 4.337 | −0.0039 (−0.29) | 0.023 | 95.7% |

结论：254 位点上两副主干 PPL 打平（|t|<1，噪声内），点估计略偏 GSQ；新的 engram Q8_0 比旧 PLE 表略好
（同一主干换表后 PPL 4.354 → 4.337，KL 0.023）。官方数据（vs BF16，36 探针）认为 UD-IQ3_XXS 更好，
两者不矛盾：这个 PPL 测试分辨不出 0.5 个百分点的差别。

体积与速度：UD-IQ3_XXS v3.5 转换后 17.62 GB（trunk40 16.82 + pack 0.82），比 GSQ-RCO IQ3_S 的 18.01 GB 小；
12g 档在 3060 上专家槽 5,128（GSQ 为 5,695），冒烟基准解码 121.6 tok/s（GSQ 126.5 tok/s）。
因此 12 GB 以下的机器继续用 GSQ-RCO IQ3_S 更划算；16 GB 及以上用 UD-IQ3_XXS v3.5 精度更好、体积更小。
`交付包2` 就是这一套：UD-IQ3_XXS v3.5 + unsloth engram Q8_0（见 `docs/MODEL-ud-iq3xxs.txt`）。

## 6. KV 缓存

`kv` 可选 `fp16 | int8 | fp8 | k8v4 | q4_0`。Qwen4 只有 10 个 full-attention 层有 KV：

| 格式 | 每 token | 32K | 256K | 512K |
|---|---:|---:|---:|---:|
| fp16 | 20,480 B | 0.62 GiB | 5.0 GiB | 10.0 GiB |
| int8 | 10,560 B | 0.32 GiB | 2.6 GiB | 5.2 GiB |
| fp8 (E4M3) | 10,560 B | 0.32 GiB | 2.6 GiB | 5.2 GiB |
| k8v4 | 8,160 B | 0.25 GiB | 2.0 GiB | 4.0 GiB |
| q4_0 | 5,760 B | 0.18 GiB | 1.4 GiB | 2.8 GiB |

四档配置都用 `int8`：3060（IQ3_S）上五种格式都实机启动过，13K 全新提示预填充 `int8` 约 1,727 tok/s 最快；
`q4_0` 约 1,530（-11%，多 123 个专家槽）、`k8v4` 约 1,433（-17%，多 62 槽）、`fp8` 只有约 1,187（-31%）而且不多给专家槽
（sm_86 没有 FP8 硬件路径）。`q4_0` / `k8v4` 省的显存换来的槽位不多、预填充还更慢，且没有低精度质量证据，所以保持 `int8`。

`kv_resident` 控制有多少个位置的 KV 常驻显存，其余放在锁页内存里按需换入。
长上下文时这个值决定显存里给专家缓存留多少地方。

## 7. 投机解码

Qwen4 不能用 MTP 运行时（上游的 MTP 侧车是 `nextn.*` 布局，需要 `mtp_qwen4_rt.py` 转换，
而 q4_lite 的 native pack 路径不支持），可用的只有 DFlash2：

```text
--draft dflash2 --draft-model <pack> --draft-tap block-input \
--mtp-draft-vocab <draft_vocab.bin> --spec 8 --draft-conf 0.35
```

少了 `draft_vocab.bin` 或 `--draft-tap` 写错，引擎会直接拒绝启动。
`draft` 是类型（`mtp | dflash2 | auto`），不是路径；路径写在 `draft_model` 和 `mtp_draft_vocab` 里。
没有草稿模型时 `auto` 会退回 prompt lookup（`--spec 2`）。

CUDA 11.4 不是障碍：补丁 `0004` 修掉了 nvcc 11.4 在 `dflash2.cu` 里的编译问题，
交付引擎实际加载 drafter（日志里能看到 `DFlash2 drafter on …`）。

参数扫描（RTX 3060 12 GB，引擎 0.1.90，`vram_reserve_mib = 384`，单流，256K，预热后 3 次均值）：

| 配置 | 三次解码均值 (tok/s) |
|---|---|
| `spec = 8`、`draft_conf = 0.35`（定稿） | 124.5–128.1（基线 `reserve=700` 为 115.9–121.0） |
| `spec = 4`（其余同定稿） | 119.1 |
| `draft_conf = 0.25` / `0.50`（`reserve=700`） | 112.5 / 114.0 |
| 关 DFlash2（只用 lookup，`spec = 2`） | 71.9–72.8 |

短请求逐次值在约 96–151 tok/s 之间波动（提示类型影响很大），所以比较时看多次均值。
四档现在全部默认开 DFlash2（`draft_conf = 0.35`）：12 GB 和 16 GB 档取 `spec = 8`，6 GB 和 8 GB 档取 `spec = 4`。
DFlash2 drafter 本体和缓冲约占 470 MiB 显存，在 12 GB 上换来约 +70% 的解码速度；在小显存卡上的取舍见下节实测。

## 8. 不同显存的预算

`expert_cache = "auto"` 按空闲显存决定能常驻多少个专家（总共 10,240 个槽）。
没驻留的专家按热度从内存或 SSD 取，所以速度主要由这一层命中率决定。

RTX 3060 12 GB、`profiles/strata-12g.toml` 的实测：

| 项 | 实测 |
|---|---|
| 专家驻留 | 5,263 / 10,240（51.4%） |
| 加载完的空闲显存 | 约 571 MiB（引擎侧读数）；26K 提示 + 256 输出峰值时整卡最低剩余约 1,373 MiB |
| 解码（160 token，带预热，3 次均值） | 124.5–128.1 tok/s（逐次约 96–151） |
| 预填充 | 13K 全新提示约 1,720 tok/s（`reserve=384` 前基线约 1,727） |

四档配置的差异（完整文件在 `profiles/`）：

| | 6 GB | 8 GB | 12 GB | 16 GB |
|---|---|---|---|---|
| 上下文 | 256K | 256K | 256K | 512K |
| `kv_resident` | 16K | 32K | 32K | 32K |
| 并发 | 1 | 1 | 1 | 1 |
| DFlash2 | 开（4 / 0.35） | 开（4 / 0.35） | 开（8 / 0.35） | 开（8 / 0.35） |
| `vram_reserve_mib` | 不写（自适应） | 不写（自适应） | 384 | 700 |
| 会话缓存 | 2 GiB / 4 槽 | 4 GiB / 8 槽 | 4 GiB / 8 槽 | 8 GiB / 16 槽 |
| 预计需要的内存 | 24–32 GB | 24–32 GB | 32 GB | 32–64 GB |

为什么 12 GB 上不开并发（`parallel = 2`）：两条并发请求，单槽加 DFlash2 用时 0.51 s / 1.56 s，
双槽是 2.44 s / 2.77 s。每个槽要独占约 0.77 GiB 会话显存，专家驻留从 49% 掉到 36%，
并行的收益被抵消。

6 GB / 8 GB 档的关键结论（在 3060 上用固定 `expert_cache` 模拟小卡槽位实测，引擎 0.1.90）：

- 小缓存下 DFlash2 收益更大：370–474 槽时 `spec=4` 解码均值约 62.9–69.9 tok/s，不开只有 34.3 tok/s；
  1,055–1,372 槽时 `spec=4` 约 67.6–91.2 tok/s，1,372 槽不开只有约 39–58 tok/s。同一 1,372 槽下 `spec=4`（88.0）优于 `spec=8`（69.1）。
- 6g/8g 刻意不写 `vram_reserve_mib`：上游只对未显式传 `--vram-reserve-mib` 的自动缓存启用小卡自适应
  （预留自动下调到最低 300 MiB、按 `bytes_needed_owned` 给提示路径先留小块缓冲再分槽、紧张时借用保留槽降到 16）。
- 小槽（约 <800–900 槽，视 chunk 而定）借不出提示缓冲时，引擎会改用自配提示缓冲（比借用模式多占一些非槽位显存）；
  layer-major 超块大小始终按运行时 `cudaMemGetInfo` 空闲显存收敛并在预填充后释放。上游自 v0.2.40 起在
  `lm_max_grp_staged` 里把每组暂存的专家数限制在 ring 的一半以内并加了空指针检查，这条小槽长提示越界已原生修复。

16 GB 的 512K、6 GB / 8 GB 的 256K 都没有对应物理机实测（3060 只有 12 GB），到目标机器后先跑一次长提示确认不触发共享显存换页；
若 6 GB 真机明显换页变慢，把 `max_context` 降到 131072 或减少 `conversation_cache_mib`。

PLE 表放在 SSD 直读（`ple_io = "direct"`）：这张表 21.76 GB，任何档次的显存和内存都不该被它占掉。
这是硬约束，不是优化选项。

## 9. 上游的性能数字能不能套用

不能直接套。上游公布的速度来自 R9700 32 GB、RTX 5090 这类卡，全部专家驻留显存：
GSQ-RCO IQ2_S 无 MTP 85.9 tok/s、`--spec 3` 128.9 tok/s；IQ3_XXS 84.6 / 120.5。
12 GB 的 3060 有一半专家要外存读，速度取决于 PCIe 和 SSD，只能本机测。
A4000 16 GB 与 3060 同为 sm_86，二进制不用重编，但带宽和显存都不同，也需要实测。
