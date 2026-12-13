# Strata-Win7 0.2.2

上游基线：**Strata v0.2.30**（commit `68d642db5`），引擎 **0.1.79**（0.2.1 为 v0.2.29 / 0.1.77）。
交付权重不变：**GSQ-RCO IQ3_S + PLE-Q8_0**（四档 6/8/12/16 GB 配置、256K 上下文、DFlash2、视觉输入同 0.2.1）。

## 上游升级

- 181 个上游提交：`.strata` v3（Q4S v6 布局）与主引擎转换路线、Qwen4 架构套件（开关默认全关）、
  q4lite/Control 0.1.78 → 0.1.79、若干网页修复。SYCL/HIP/Metal 改动与本项目无关。
- 升级后引擎与 0.1.77 的 logits **逐位一致**（同一 GSQ 权重、2×128 个前缀位置），
  稳态解码同日同 prompt A/B **快约 7%**（137.0 vs 128.3 tok/s，DFlash2 spec=8）。
- `strata-vision` 上游源码未变，沿用 0.2.1 的二进制。

## 补丁：通用性重构

- `cuda11_compat.hpp` 新增两个**重载 shim**：三参 `cudaGraphInstantiate`（转发 `WithFlags`）与
  四参 `cudaGetDriverEntryPoint`（含 `cudaDriverEntryPointQueryResult` 枚举）。
  上游的 CUDA 12 调用写法原样编译；未来上游新增同类调用点**不再需要逐处打补丁**。
- 宿主 `.cpp`（session/mtp/verify/vmm/expert_cache）各只加一行兼容头 include；
  `q36_engine.cu`、`q4_engine.cu`、`q4_mtp.cu` 的调用点补丁全部删除。
  0001 现为 12 个文件、0006 现为 4 个文件。
- launch-attribute 声明改为只在 `__CUDACC__` 下可见，宿主 include 不再暴露 nvcc 语法。
- 0006 跟随上游 `q4lite/CMakeLists.txt` 的新尾部；`patch_doctor.py` 修正重复运行时的工作区重置顺序
  （直接 `reset --hard <commit>`），守卫标记随重构更新。

## 网页

- 合并上游 v0.2.30 的五项修复：单 token 请求不再产生虚假解码速度（#8545，含 run average 与
  last request 两处）、About 的推测行在词值 `spec` 下不再显示异常计数（#8052）、
  不可读图片的用户轮次退回输入框并提示（#8447，按本服务器的 `error.code = invalid_image` 判定）、
  附件支持 `.mq4/.mq5/.mqh`。
- 补齐三个漏翻的悬停提示（`cc.noteOff`、`modelCard.contextTitle`、`modelCard.reusedTitle`），
  新增 `toast.pictureDraft`、`about.specLayerOn`；中文目录 560 键，扫描无缺失。
- 网页基线说明见 `web/UPSTREAM.md`（v0.2.30）。

## 服务器

- `/metrics`、`/props` 等处的上游版本标识更新为 0.2.30（`UPSTREAM_VERSION`）。
- `strata-engine` 协议测试的 INFO 样例版本更新为 0.1.79。

## 精度评估：官方 Compact-v3 vs 交付权重（不更换权重）

同一引擎、同一 Q8 c1 参考、两段文本共 254 个 next-token 位置：

| 权重 | 合计 KL | top-1 vs Q8 | 磁盘（不含 PLE） |
|---|---:|---:|---:|
| GSQ-RCO IQ3_S（交付） | **0.0868** | **92.13%** | 18.01 GB |
| 官方 Compact-v3（Q4S v6） | 0.1433 | 87.01% | 约 20.6 GB |

配对差 +0.0565 nats（95% CI [0.0340, 0.0796]），Compact-v3 显著更差且不占空间优势。
**本发布包继续使用 GSQ-RCO IQ3_S + PLE-Q8_0**；测量过程见 `docs/EXPERIMENTS.md`。

## 验证

- `cargo build --workspace --release --locked`、`tools/build-shell.ps1 -Win7`：零警告；
  `cargo test --workspace --locked` 全绿；`node tools/mdcheck.mjs` 21 用例通过。
- 引擎与设备程序 Win7 导入审计 0 findings；`python tools/patch_doctor.py --check` 六个补丁全部 OK。
- 12 GB 实测：文本（DFlash2）、视觉问答、监控指标、对话页与独立监控页（默认中文）。

## 未验证

- Windows 7 SP1 真机、6/8/16 GB 实机（16 GB 的 `parallel = 2` 仍为推算）。
- CI 需要 self-hosted runner 实跑；上游漂移熔断逻辑未在真实 runner 上演练。
