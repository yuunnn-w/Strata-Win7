# 显存配置

交付包在 `profiles/` 下提供四档配置；`strata.toml` 是默认的 16 GB 配置。所有配置都：

- `kv = "int8"`、`kv_resident` 保留 32K（6 GB 为 16K）的 KV 在 VRAM，其余 KV 在 pinned RAM；
- `ple_io = "direct"`：PLE 表始终从 SSD 读，不占 RAM/VRAM；
- `expert_cache = "auto"`、`prefill = "auto"`：按空闲显存自动定缓存/块大小；
- 256K 上下文（16 GB 档 512K）；6/8 GB 先用 256K 验证，过慢再降 `max_context`；
- 视觉默认开启：`[engine] vision = true`（引擎的 `--vision` 是不带参数的 flag，允许 `GENI`/图片占位）
  加 `[vision]` 指向 `strata-vision.exe` + `mmproj-BF16.gguf`（CPU 编码，不占显存，8 线程）。不需要时把两处关掉。

| 项 | 6 GB 生产 | 8 GB Win7 测试 | 12 GB 本机 | 16 GB 生产 |
|---|---|---|---|---|
| 文件 | `strata-6g.toml` | `strata-8g.toml` | `strata-12g.toml` | `strata-16g.toml` |
| `max_context` | 262144 | 262144 | 262144 | **524288** |
| `kv_resident` | 16384 | 32768 | 32768 | 32768 |
| `parallel` | 1 | 1 | 1（实测最优） | 1 |
| DFlash2 | 关 | 关 | **开（spec 8 / conf 0.35）** | **开（spec 8 / conf 0.35）** |
| 会话缓存 | 2048 MiB / 4 槽 | 4096 / 8 | 4096 / 8 | 8192 / 16 |
| 会话 spill | 8 GiB | 16 GiB | 32 GiB | 32 GiB |
| prompt cache | 4 | 6 | 6 | 6 |
| `vram_reserve_mib` | 512 | 700 | 700 | 700 |
| 约需 RAM | 24–32 GB | 24–32 GB | 32 GB | 32–64 GB |

## 选择依据

- **12 GB**：实测 `parallel = 1` + DFlash2 比 `parallel = 2` 更快。两条并发请求：
  - 1 槽 + DFlash2：0.51 s / 1.56 s，expert cache 5,029 槽（49.1%），893 MiB VRAM 空闲；
  - 2 槽 + DFlash2：2.44 s / 2.77 s，expert cache 3,700 槽（36.1%），871 MiB 空闲。
  12 GB 上专家缓存缩水抵消了并行的收益，所以 12 GB 用 1 槽 + 会话缓存。`parallel = 2` 的批处理路径在同一台机器上验证可用。
- **16 GB**：单流（`parallel = 1`，与其他档一致）+ DFlash2，上下文 **512K**（`max_context = 524288`，其余档为 256K）。**没有 16 GB 实机，需在 A4000 上复测（含 512K 显存预算）。**
- **8 GB / 6 GB**：专家缓存更小，2 槽会显著拖慢单请求；保持 1 槽 + 会话缓存，DFlash2 关闭（drafter 约 0.9 GiB 会进一步挤压缓存）。
- 6 GB 的 256K 上下文是“能配”，预填充/解码会明显慢；若实测不可接受，降 `max_context = 131072`。

## 关键参数

| 参数 | 作用 | 建议 |
|---|---|---|
| `expert_cache` | VRAM 专家缓存 | `auto`；不要手填，除非做对照 |
| `prefill` | prompt 块大小 | `auto`；6/8 GB 不要强设 8192 |
| `kv_resident` | VRAM 里的 KV 窗口 | 32K 一般够；6 GB 用 16K |
| `conversation_cache_*` | 多 Agent 轮流时的会话复用 | RAM 紧就减 `mib`/`slots` |
| `conversation_spill_*` | 长会话落 SSD | 必须给 `conversation_spill_dir` |
| `parallel` | 同时解码槽 | **四档全部 1（单流）** |
| `draft = "dflash2"` | 投机解码 | 12/16 GB 开，`spec=8`、`draft_conf=0.35`；需要 pack + `draft_vocab.bin` |
| `vram_reserve_mib` | 驱动/桌面保留 | 700（6 GB 可 512），保持 ≥300 MiB 空闲 |

## 并行协议

`parallel > 1` 时，Rust 服务器启动引擎 `--batch N`，每个请求：

1. 占一个槽（`BGEN <slot> ...`）；
2. 引擎逐个读 prompt，回 `DONE`（prompt tokens/时间）和 `BADM <slot> 1`；
3. 槽内解码，服务器按 `BT <slot> <id>` 分发 token；
4. `BDONE <slot> ...` 结束并释放槽；
5. 客户端断开时发 `BSTOP <slot>`，等 `BDONE` 后再释放槽。

`parallel = 1` 仍走原来的 `GEN/T/DONE` 路径。

## 验证状态

| 档位 | 状态 |
|---|---|
| 12 GB | RTX 3060 12 GB 实测（加载、256K、并发、DFlash2 参数扫描），数据见 [EXPERIMENTS.md](EXPERIMENTS.md) |
| 16 GB | 未实机；按显存预算推算，需要 A4000 16 GB 复测 `parallel = 2` 与 DFlash2 |
| 8 GB | 未实机；需要 Win7 8 GB 测试机验证 256K 预填充速度与 OOM 边界 |
| 6 GB | 未实机；256K 可能过慢，必要时降 `max_context = 131072` |
