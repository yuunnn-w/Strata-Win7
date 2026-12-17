# Strata-Win7 0.2.6

跟进上游 Strata v0.2.33 / engine 0.1.83，维护 CUDA 11.4 / MSVC 14.29 补丁，并合并上游的 Qwen4
多轮推理缓存修复。交付引擎保持 sm_75 / sm_80 / sm_86 多架构与 GSQ-RCO IQ3_S + PLE-Q8_0 权重。

## 上游更新

- v0.2.31 → v0.2.33：新增 sm_86 / RTX 30 的 Q4S 优化路径（默认关闭，20 GB 以上 RTX 30 才启用
  EXACT 默认档，本项目 12/16 GB 配置保持原默认路径）、DFlash2/MTP 与长上下文调度修复、
  Q4S 分页/共享 KV/并发与多项正确性修复。
- 上游 WebUI：仅 `app.js` 增加 Qwen4 后续消息缓存修复。本项目将其适配到本地重构后的单层 Agent
  对话循环：只对本次会话内、未修改、正常结束且无工具调用的回复回放 `reasoning_content`，
  同一模型与思考档位下让下一轮提示词继续命中常驻缓存；恢复的旧会话不回放。

## 补丁维护

- `0001-cuda11-api-compat`：`verify.cpp` 上下文适配上游新 include；`dflash2.cpp` 增加兼容头
  include，覆盖 v0.2.33 新出现的三参数 `cudaGraphInstantiate` 调用。
- `0002-cxx17-compat`：移除已被上游重构掉的旧 `moe_fused_iq.cu` 段，改为适配共享
  `moe_fused_iq_body.inc`（同时覆盖主引擎与 Qwen3.6 形状副本）及新增 `native_ws_kernel`；
  `r9700_q4_draft.hpp` 修正 MSVC 14.29 在 lambda 内求值外层 `constexpr` 数组界的问题。
- `0003`–`0006` 在 v0.2.33 上保持严格重放通过；六个补丁均无模糊应用。

## 验证

- `patch_doctor.py` 六补丁全部 OK；`upstream_check.py` 锁定 v0.2.33 与远端一致。
- `cargo check --workspace --all-targets` 零警告；`cargo test --workspace --locked` 全部通过。
- `node tools/mdcheck.mjs` 21 用例与全部网页脚本语法检查通过。
- Win7 目标 Rust 构建、engine/device/server 导入审计、CUDA 11.4 多架构 fatbin 检查及 12 GB 实测结果见交付记录。

## 未验证

- Windows 7 SP1 真机、6/8/16 GB 实机、sm_75/sm_80 实机仍未验证。
- RTX 30 20 GB 以上卡的 `STRATA_RTX30_Q4` 默认档不适用于本交付的 12/16 GB 配置，未启用。
