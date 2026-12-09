# Strata-Win7 0.2.0

Windows 7 SP1 x64 / CUDA 11.4.2 / sm_86 上的 Qwen4-35B-A3B 推理交付版。

## 新增

- **真正的多槽并行**：`parallel > 1` 时，Rust 服务器用引擎的 `--batch N` 和
  `BGEN/BT/BDONE` 协议分发请求；提示词逐个准入，槽内解码并行，`BSTOP` 按槽停止。
  `parallel = 1` 仍走原来的 `GEN/T/DONE`。
- **四档显存配置**：`profiles/strata-{6g,8g,12g,16g}.toml`。12 GB 实测选择 1 槽 + DFlash2；
  16 GB 生产配置用 2 槽 + DFlash2；6/8 GB 用 1 槽。
- **Qwen4 DFlash2**：`RadixArk/Qwen4-35B-A3B-Dflash2` 打包为 222.7 MB 的
  `qwen4-35b-a3b-dflash2.q4_0-selq4.pack`，配 `draft_vocab.bin`；
  `--draft-tap block-input --spec 8 --draft-conf 0.35`（12/16 GB 档；`spec=8` 在说明/代码 prompt 的稳态
  略优于 6，`draft_conf=0.35` 比 0.5 更适合代码）。
- **长上下文 Agent 配置**：256K 上下文、`kv=int8`、`kv-resident=32768`（KV 流式），
  `ple_io=direct`（PLE 始终从 SSD 读），会话缓存 + SSD spill + prompt cache。
- **版本升级**：项目与服务器版本 0.2.0；Rust workspace 零警告。

## 实测（RTX 3060 12 GB）

| 项 | 结果 |
|---|---|
| 12 GB 配置冷启动 | 约 16–18 s（含 256K KV/专家规划） |
| 12 GB 单请求 | 64-token 中文回答约 0.5–1.6 s（DFlash2） |
| DFlash2 单请求 | 52.0 → **68.4 tok/s**（同一 128-token 回答） |
| DFlash2 参数扫描 | `spec=8/conf=0.35` 稳态 104–114（说明）/155–160（代码）tok/s；已写入 12/16 档 |
| 12 GB 两并发 | 1 槽 0.51/1.56 s；2 槽 2.44/2.77 s；**12 GB 选 1 槽** |
| 2 槽批处理 | 已在 12 GB 上验证 `--batch 2` + DFlash2，输出正确；专家缓存 3,700 槽 |
| 显存 | 12 GB 配置约 10.55/12 GiB，893 MiB 空闲 |
| 视觉 | GSQ IQ3_S 交付包已验证图片问答 |

16 GB、8 GB、6 GB **没有对应实机**；配置按显存/RAM 预算给出，需在目标机复测。
16 GB 的 `parallel = 2` 收益也需在 A4000 上确认。

## 交付物

Release 附件**不含模型权重**（`trunk40.gguf`、`pack-trunk40/`、`ple-Q8_0.gguf`、`mmproj-BF16.gguf`、
DFlash2 pack）。权重来源：

- Qwen4-35B-A3B GSQ-RCO IQ3_S：
  <https://www.modelscope.cn/models/ISTA-DASLab/Qwen4-35B-A3B-GSQ-RCO-GGUF>
- PLE Q8_0：
  <https://www.modelscope.cn/models/strata-engine/Qwen4-35B-A3B-Strata>
- DFlash2：
  <https://www.modelscope.cn/models/RadixArk/Qwen4-35B-A3B-Dflash2>

Release 附件包含 exe、CUDA DLL、web、四档配置、`draft_vocab.bin`、`expert-profile.bin`、
文档和 `SHA256SUMS`。把权重放进解压目录后，按显存双击 `start-6g.bat` / `start-8g.bat` /
`start-12g.bat` / `start-16g.bat`。

## 已知限制

- Win7 SP1 真机未执行；导入表与 API 审计已通过。
- A4000 16 GB、8 GB、6 GB 未实测。
- 16 GB 的 `parallel = 2` 未实测；12 GB 已实测 2 槽可用但比 1 槽慢。
- 6 GB 的 256K 上下文速度可能不可接受，必要时降到 128K。
- `.strata` 官方格式不在 0.2.0 交付范围内。
- CI 工作流已就绪，但需要 self-hosted Win7/CUDA 11.4 runner。
