# Strata-Win7 0.2.5

跟进上游 Strata v0.2.31 / engine 0.1.80，并修复自定义并行配置下的 Qwen4 图片请求与批槽释放问题。
六个 CUDA 11.4 / Win7 补丁无需修改，均已在 v0.2.31 上无模糊重放通过。上游网页和视觉编码器源码无变化，
本地维护的 WebUI 无需合并。交付权重保持 GSQ-RCO IQ3_S + PLE-Q8_0。

## 服务端修复

- Qwen4 图片请求在 `parallel > 1` 时不再错误地走 `BGEN`。文本批处理共享读门，图片请求取得公平写门，
  等待已有文本完成并阻止后续文本越过，然后使用引擎要求的单请求 `GEN`；图片结束后恢复文本批处理。
- 修复正常批处理完成后仍发送 `BSTOP` 并等待额外 `BDONE` 的问题。此前响应已经返回，但槽位仍可能被占用
  最长 30 秒；现在正常 `BDONE` 后立即释放槽位，也让图片独占等待能够及时完成。
- 新增真实行协议 mock 的 HTTP 端到端回归测试，覆盖「文本批处理 → 图片等待并走 GEN → 文本恢复批处理」，
  同时验证图片不会进入 `BGEN`，且不会越过活跃文本槽。

## 单包多架构

- 默认引擎目标从单一 sm_86 改为 `75-real;80-real;86-real;86-virtual`：同一交付包包含
  Turing、Ampere 的原生 cubin 与 sm_86 PTX，不包含更高架构的原生代码。
- 采用上游正式支持的 sm_75 下限；sm_60/70 等实验性旧卡路径不进入稳定交付。
- 构建脚本会用 `cuobjdump` 检查实际 fatbin，缺少指定 cubin 或 PTX 直接失败；CI 使用同一默认架构列表。
- `/props.arch` 与发布说明同步为 `sm_75/sm_80/sm_86`。sm_75/sm_80 仅有编译验证，仍需对应实机验证。

## 上游与补丁

- `UPSTREAM.lock`：v0.2.31，commit `53f58154dc32c889d34be7ccd2a0985fc4fa97c7`，engine 0.1.80。
- v0.2.30 → v0.2.31 的引擎源码只更新版本号；其他 Qwen4 改动位于安装、下载与 Python 服务端。
- 六个补丁的元数据、兼容守卫和严格应用检查均通过，未收缩既有 CUDA 11.4 / Win7 兼容范围。
- `terminal/serve/web/` 与 `terminal/tools/vision/` 无差异，WebUI 与 `strata-vision.exe` 无需因此重编。

## 验证

- `cargo check --workspace --all-targets` 零警告；`cargo test --workspace --locked` 全部通过
  （server 单测 30、HTTP 端到端 12，以及 workspace 其他测试）。
- `node tools/mdcheck.mjs` 21 用例通过，全部网页 JavaScript 通过 `node --check`。
- Windows 7 目标 Rust 构建、engine/device/server 导入审计均 0 findings；CUDA 11.4 多架构引擎构建成功。
- RTX 3060 12 GB 实测多架构包：文本与双色图片问答正确；64-token 短基准均值 92.5 tok/s。
  交付目录 98 项 SHA256 全部通过。sm_75 / sm_80 未做实机验证。

## 未验证

- Windows 7 SP1 真机、6/8/16 GB 实机仍未验证。
- 自定义 `parallel > 1` 的图片调度由协议级 mock 覆盖；默认四档配置均为单流。
