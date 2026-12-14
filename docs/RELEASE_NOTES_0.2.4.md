# Strata-Win7 0.2.4

调参 Agent 与网页的**质量修正版**：修掉工具/内核缺陷与实时显示问题，对齐 Codex 的工具声明与参数风格，
工具上限提升到 100 轮，并给交付包补上部署/调参手册。上游基线不变（Strata v0.2.30 / 引擎 0.1.79），
权重不变（GSQ-RCO IQ3_S + PLE-Q8_0）。

## 工具与 Agent 内核

- **取消安全**：apply/restart/rollback 在服务器独立任务里执行（`restarting` 由 Drop guard 清零）；
  Stop 或断连不再把引擎留在半重启状态。写操作不被 Stop 取消，等它结束后停止本轮。
- **先健康门后落盘**：新配置先以内存中的 EngineConfig 重启并通过健康门（READY + 1-token 冒烟），
  成功后才备份并原子写入文件；失败时只恢复运行时并重启原配置，磁盘从未改动。
- **参数风格对齐 Codex**：工具声明改为短句 + 严谨 schema；`changes: [{"path","value"}]` 由
  `/api/agent/schema` 的 17 项动态生成（`path` 为枚举），兼容旧 `set` 与双重编码字符串；
  `expected_hash` 防止并发覆盖（不匹配返回 `stale_config`）；`get_engine_config`/`status` 返回 `hash`；
  `preview` 返回 `base_hash`；参数改名为 `max_lines`、`max_output_tokens`（旧名兼容）；
  benchmark 增加一次 16-token 预热（不计入均值）、记录轮询与失败保留；
  数字字符串参数宽容解析（模型常把数字写成字符串）。
- **安全与健壮**：写端点要求 loopback Host（或 `allowed_hosts`）；写锁 `try_lock` 冲突返回 409 `busy`；
  测试钩子仅在 `STRATA_AGENT_TEST_HOOKS=1` 下生效；日志读取只读尾部 256 KB；备份最多保留 20 个。
- **Agent Kernel**：工具循环改为单层 `for` 循环 + `try/finally`（修掉递归续轮把同一消息重复 push
  导致的多气泡与历史重复）；工具历史按预算裁剪（保留最近 2 条全文，总长约 8 KB）；只读工具并发、
  写操作串行；参数解析失败直接回报模型不执行；到轮次上限自动发一轮不带工具的收尾请求；
  未完成工具仍生成配对的错误结果；`ensureAgentContext` 校验 HTTP 状态并避免注入坏提示词。
- **Agent Loop 轮次上限：8 → 100。**

## 网页显示

- **真实时间顺序的思考/工具交错**：每轮思考渲染为独立可折叠「思考」块，按 `rat/at` 与旁白文本、
  工具组按发生顺序交错，最终回答在最后（与 Kimi Code 的 activity 流一致）。
- **分段增量渲染**：答案按思考/文本/工具组分段并复用 DOM 节点，流式输出只更新尾段，
  运行中的工具组不再被逐帧重建；工具组在运行中保持展开并显示计时，回合结束或后续出现正文后
  折叠为一行摘要（徽标区分 执行中/完成/已回退/失败）。
- **侧栏**：会话行撑满侧栏，右侧显示相对时间（刚刚 / 5m / 3h / 2d / 2w / 3mo / 1y，每 30 s 刷新，
  悬停时操作按钮替换时间，标题带完整时间提示）。
- 其它：工具卡片显示参数/结果/日志/配置预览，错误不再重复显示；错误信息保留已有正文；
  Stop 与插话在工具链上的语义修正；开关打开时若工具不可用（404/401）会明确提示且不注入工具；
  旧版本遗留的重复气泡在加载时自动去重。

## 交付包文档

- 新增 `AGENT_GUIDE.md`（随交付包与发布 zip 发布）：项目全貌、**全部配置项含义**（server/model/engine/vision/agent）、
  四档硬件配置、调参指南（性能模型、测量方法、标准调参循环、常见决策、安全边界）与网页 Agent 用法。
- `docs/API.md` §7、`docs/ARCHITECTURE.md` §9、`docs/PROFILES.md`、`docs/ENGINE_PARAMS.md` §8 同步更新；
  `web/UPSTREAM.md` 记录网页侧的展示改动。

## 配置与版本

- 16 GB 档：`max_context = 524288`（512K），四档全部单流（`parallel = 1`）；随包 profile 版本注释更正为 0.2.4。
- 说明：v0.2.3 上传的 zip 仍携带旧的 16 GB 配置，本版已包含新配置。

## 验证

- `cargo check --workspace --all-targets` 零警告；`cargo test --workspace --locked` 全部通过
  （server 单测 30 + http_e2e 11 等）；`node --check` 全部脚本、`node tools/mdcheck.mjs` 21 用例通过。
- 12 GB 实测：`changes/expected_hash` 应用、`stale_config`、benchmark 预热、失败自动回退、
  fatal 分支、`rollback_config` 恢复修改前备份、100 轮上限配置、自然语言调参全过程（单气泡、
  工具组运行计时与自动折叠、思考块按顺序交错、侧栏相对时间）。
- Win7 目标构建与导入审计（0 findings）。

## 未验证

- Windows 7 SP1 真机、6/8/16 GB 实机（同 0.2.x 既有未验证项）。
- 长回合（接近 100 轮工具调用）在真实任务下的耗时与上下文表现。
