# Strata-Win7 0.2.3

新特性：**调参 Agent**——让模型通过本机工具直接修改引擎配置并重启，失败自动回退，
用于对话式调参优化。上游基线不变（Strata v0.2.30 / 引擎 0.1.79）；交付权重不变
（GSQ-RCO IQ3_S + PLE-Q8_0）。

## 功能

- **工具全部在 `strata-server.exe` 内实现**（`/api/agent/*`）：状态/配置/schema/性能/日志查询、
  `preview_config_changes`、`apply_config_and_restart`、`rollback_config`、`restart_engine`、
  `run_benchmark`（真实测速）。浏览器与任何本机程序都可调用；不新增可执行文件、不做对外 Agent Harness。
- **改配置 + 热重启**：白名单 17 项（spec、draft_conf、parallel、kv、kv_resident、max_context、
  expert_cache、prefill、ple_io、vram_reserve_mib、conversation_cache_mib、prompt_cache、draft、
  engine.vision，及 vision.enabled/gpu/threads）。TOML 行级补丁**保留注释**；写前备份；
  重启健康门 = READY + 1-token 冒烟（含 batch 路径）；**WebUI 全程在线**，请求经 spawn 锁排队。
- **失败自动回退**：新配置起不来时自动恢复原文件、原 EngineConfig 与视觉服务并重启；
  回退也失败则 `fatal: true`，但服务与页面不死、磁盘为原配置。显式 `/load` 可清除熔断闩锁恢复。
- **回退语义**：`rollback_config` 恢复**最近一次修改前**的配置（`.agent-backups/` 最新备份），
  last-good 仅作崩溃恢复（只在启动成功后写入）。
- **WebUI 开关（聊天设置 → Agent 调参，默认关）**：打开才注入 tools 与基础提示词
  （含 17 项配置的逐项解释与调参 playbook）；关闭时请求与之前逐字节一致。
  Agent Loop（≤8 轮）在页面内运行，工具卡片展示 diff、重启/回退报告、benchmark 表格与引擎日志。
- `[agent]` 配置段：`enabled`（默认 true）、可选 `token`（设置后工具端点要求 Bearer token），
  与网页开关独立。

## 实测（RTX 3060 12 GB）

- 自然语言指令「spec 8 → 6 并测速」：模型自主完成状态查询→预览→应用→测速→解释，
  重启约 17 s，两次测速均值 115.09 → 109.21 tok/s，并据真实数字建议改回 8。
- 测试钩子验证：失败自动回退（文件/配置恢复、引擎健康）、回退也失败的 fatal 分支、
  熔断闩锁的显式恢复。开关关闭后 `/api/requests` 确认无任何注入。

## 配置调整（交付目录）

- 四档全部**单流**（`parallel = 1`，16 GB 不再为 2）；16 GB 的 `max_context` 提至 **512K**。
  说明：随 0.2.3 上传的 zip 仍携带旧的 16 GB 配置（parallel=2 / 256K），新配置以本仓库与交付目录为准。

## 兼容性说明

- `/health` 在重启期间报 `engine.state = "restarting"`；`/metrics`、`/props` 等读取运行期配置
  （ctx/parallel/vision）而非启动快照。`UPSTREAM_VERSION` 不变（0.2.30）。
- 普通 OpenAI 客户端不受影响：不调用 `/api/agent/*` 时行为与 0.2.2 一致。

## 未验证

- Windows 7 SP1 真机、6/8/16 GB 实机（同 0.2.x 既有未验证项）。
- 视觉编码器配置变化后的图片请求链路（仅验证了引擎侧重启；编码器为懒启动）。
- 并行槽位运行时切换（`parallel` 改 2）的长时间稳定性。
