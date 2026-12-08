# 架构决策记录（ADR）

## ADR-001：Rust 外壳 + 引擎子进程

**状态**：已接受  
**日期**：2026-12-08

**背景**：上游 Strata 引擎是一个 C++/CUDA 可执行程序，带 `--serve` 行协议；没有稳定的 C ABI。Rust 需要提供 OpenAI API。

**决策**：Rust 进程负责 HTTP、tokenizer、chat template、请求调度；引擎作为子进程运行，通过 stdin/stdout 行协议通信。

**理由**：

- 补丁面最小，不需要修改引擎的推理逻辑或导出 C ABI。
- 引擎崩溃不会拖垮 HTTP 服务；可重启/降级。
- 上游更新时，协议边界比 C++ ABI 更稳定。
- Win7 链接和 VC-LTL5/YY-Thunks 可以分别处理。

**后果**：

- 需要实现 tokenizer/chat template/OpenAI 端点。
- 两进程带来少量 IPC 开销（一行 token id 约几字节，可忽略）。
- 需要处理引擎生命周期、取消、重启。

**备选**：静态库 C ABI、DLL、Python 包装；均因补丁面/运行时而拒绝。

---

## ADR-002：CUDA 11.4 + C++17 + sm_86

**状态**：已接受  
**日期**：2026-12-08

**背景**：Win7 + 474.11 驱动限制在 CUDA 11.4；CUDA 11.4 的 nvcc 不支持 C++20；上游默认 CUDA 12/13 + C++20。

**决策**：为 win7-cuda114 profile 使用 C++17，关闭非目标引擎，固定 arch 86。

**理由**：

- 474.11 是 Win7 最后可用驱动；CUDA 12+ 不可用。
- nvcc 11.4 的 `-std=c++20` 不存在；C++20 特性在上游中使用有限，可局部改写。
- sm_86 是 RTX 3060；不需要 sm_90+ 的 cluster/PDL 代码，运行期不会走这些路径。

**后果**：

- 需要维护 CUDA 12 API 兼容头、C++17 lambda/constexpr 改写、`movmatrix` 回退。
- 新上游若大量使用 C++20，补丁成本会上升；CI 的 patch doctor/compile 会提前暴露。
- 现代 CUDA 构建仍保留，作为 compile-only 验证。

---

## ADR-003：上游 submodule + 补丁系列

**状态**：已接受  
**日期**：2026-12-08

**背景**：项目需要依赖上游源码，同时支持未来更新；直接 fork 全部代码会导致同步困难。

**决策**：上游作为 git submodule 固定 commit；本项目维护按主题拆分的补丁系列和少量兼容层文件。

**理由**：

- 上游代码不进入本仓库历史，许可证和更新路径清晰。
- 补丁可单独 review、rebase、删除。
- `UPSTREAM.lock` 保证可复现；CI 从 lock 重新克隆。

**后果**：

- 用户/CI 需要 `git submodule update` 或构建脚本自动克隆。
- 补丁冲突需要人工解决；周更熔断机制保证不会自动发布坏版本。
- 新文件（兼容头、stub）通过补丁添加，保持“从上游可重建”。

---

## ADR-004：DFlash2 作为实验性 opt-in

**状态**：已接受  
**日期**：2026-12-08

**背景**：DFlash2 的 CUDA 源文件触发 nvcc 11.4 `cicc` 崩溃；Qwen4 默认 drafter 是 MTP。

**决策**：先修复可编译性（静态 lambda 改写），让 DFlash2 随主程序编译；运行时作为 opt-in，默认 MTP；保留 `STRATA_WIN7_NO_DFLASH2` 回退。

**理由**：

- DFlash2 可提升解码，但需要额外 ~1.2GB 显存，12GB 卡上会挤压 expert cache。
- MTP 是 Qwen4 的默认路径，稳定性优先。
- 编译成功不等于运行时正确；需要真实 pack 和一致性测试。

**后果**：

- 发布包包含 DFlash2 代码；用户可显式启用。
- 若运行时出现问题，可切回 MTP 或用 `STRATA_WIN7_NO_DFLASH2=1` 构建。
- 需要额外的 DFlash2 测试/文档。

---

## ADR-005：周更上游漂移熔断

**状态**：已接受  
**日期**：2026-12-08

**背景**：上游更新可能破坏补丁；自动 rebase 风险高，可能发布坏二进制。

**决策**：周更只检查，不自动改代码；上游版本变化时立即失败、设置 `WIN7_CI_ENABLED=false`、创建 issue；人工更新并 push 后由 `resume` 工作流恢复。

**理由**：

- 补丁冲突需要人工判断；自动合并可能产生静默错误。
- 熔断保证不会在未验证的新上游上发布。
- 恢复流程可审计：lock、补丁、构建、审计全部通过才重新启用。

**后果**：

- 上游更新后，周更会暂停，直到维护者处理。
- 需要 PAT 权限来写仓库变量和创建 issue。
- 文档必须清楚说明恢复步骤。

---

## ADR-006：最多保留 4 个 release

**状态**：已接受  
**日期**：2026-12-08

**背景**：周更/多次构建会产生大量 release；用户要求最多 4 个。

**决策**：每次发布后删除第 5 个及更旧的 release 及其 tag。

**理由**：

- 控制仓库体积和用户选择成本。
- 保留最近 4 个版本足够回滚。

**后果**：

- 旧版本不可从 Releases 下载；需要归档可另存。
- 删除操作必须在新 release 创建成功之后执行。

---

## ADR-007：GGUF 原生 tokenizer，而非 Python/tokenizers 依赖

**状态**：已接受（设计）  
**日期**：2026-12-08

**背景**：引擎只接受 token id；上游 Python 服务器用 `tools/strata_tokenizer.py`；Rust 需要等价实现。

**决策**：实现纯 Rust 的 GGUF 元数据读取 + byte-level BPE + Qwen 预分词 + 特殊 token；`tokenizer.json` 作为回退。

**理由**：

- 避免 Python 运行时和 C++/onig 依赖，简化 Win7 链接。
- GGUF 是模型的事实来源；不需要额外文件。
- 可以用上游 Python 生成 golden vectors 做对齐。

**后果**：

- 需要实现并测试 Qwen 的预分词/合并规则。
- 特殊 token/工具调用需要仔细处理。
- 如果实现差异导致 token 不一致，回退到 `tokenizer.json` 或引擎 `--export-tokenizer`。

---

## ADR-008：依赖最新版本，但用 lockfile 固定

**状态**：已接受  
**日期**：2026-12-08

**背景**：用户要求所有库尽量用最新版，包括 Rust；但 Win7 构建需要可复现。

**决策**：开发时使用最新 stable/nightly 和最新 crate；提交 `Cargo.lock`、`UPSTREAM.lock`、`assets.lock`；CI 使用 `--locked`；每周检查依赖更新，但不自动升级发布。

**理由**：

- 最新版本获得修复/性能；lockfile 保证构建可复现。
- Win7 目标对 Rust nightly 敏感；固定 nightly 日期，定期升级并测试。

**后果**：

- 需要定期维护 lockfile 和 nightly 版本。
- 最新 crate 可能引入 Win7 不兼容 API；CI 的审计会暴露。

---

## ADR-009：网页以上游 Strata Web UI 为基线改编

**状态**：已接受  
**日期**：2026-12-08

**背景**：上游 `terminal/serve/web/` 已实现会话侧栏、流式、Markdown、KaTeX、思考折叠、工具卡片、附件、分支/回退、i18n（含中文）；从零重写会重复大量工作。上游为 MIT，可合法改编。

**决策**：把上游 `web/` 作为基线复制到本项目 `web/`，按本项目端点裁剪（移除 Images/Experts/MCP），并补 ChatGPT 风格功能（编辑用户消息、置顶、工具实验室、请求详情、上下文仪表）。`web/UPSTREAM.md` 记录来源 commit、文件清单、修改摘要；`NOTICE` 保留版权。

**理由**：

- 功能覆盖快，设计一致，i18n/KaTeX/字体已离线可用。
- 端点契约与上游兼容（`/health`、`/metrics`、`/v1/status`、`/api/requests`），改动集中。
- MIT 许可允许；保留来源记录便于上游更新时评估。

**后果**：

- 需要维护 `UPSTREAM.md` 和一套兼容端点；上游大改时人工合并。
- 需要移除不支持的视图/第三方依赖，避免死代码。
- 目标浏览器是 Win7 Chrome 109 / Firefox 115 ESR，需避免 `color-mix()`/`:has()`。

**备选**：从零写一个更小的 UI；功能覆盖慢，且容易与上游设计脱节。

---

## ADR-010：0.1.0 的 OpenAI 范围只做 Chat Completions + legacy completions

**状态**：已接受  
**日期**：2026-12-08

**背景**：上游同时支持 Anthropic Messages、OpenAI Responses、MCP、图像生成；全部移植会显著扩大 0.1.0 的服务器和测试面。

**决策**：0.1.0 只做 OpenAI Chat Completions（文本/图片/工具/思考/stop/采样/usage）+ `/v1/completions`；Anthropic `/v1/messages`、Responses `/v1/responses`、MCP、图像生成推迟到 0.2.0 或不做。`/v1/status` 明确报告 `structured_output` 能力，避免客户端猜测。

**理由**：

- 目标用户是 OpenAI 协议客户端；Chat Completions 覆盖绝大多数。
- 工具/思考/视觉已经占满 0.1.0 的服务器工作量。
- 先稳定协议层，再扩展方言。

**后果**：

- Claude Code/Codex CLI 不能直接用；文档明确说明。
- 0.2.0 可在同一 `Pipeline` 上增加方言转换，不需要改引擎边界。

---

## ADR-011：0.1.0 串行请求，批处理推迟到 0.2.0

**状态**：已接受  
**日期**：2026-12-08

**背景**：引擎 `--parallel`/`--batch` 使用 `BGEN/BT/BDONE` 协议，涉及槽位、admission、取消、logprobs 限制、会话缓存；实现成本高。

**决策**：0.1.0 Rust 侧单请求串行；`--parallel` 只透传给引擎，不启用 `BGEN`。`EngineWorker` 独占 stdin/stdout，HTTP 层队列。0.2.0 再实现槽位协议。

**理由**：

- 单人对话/测试场景足够；避免在 0.1.0 引入批处理状态机。
- 串行模型让取消/排空/错误处理简单可靠。
- 协议层预留 `EngineClient::generate_batch`，0.2.0 可加。

**后果**：

- 并发 OpenAI 客户端会排队；队列上限 64，满载 429。
- 0.1.0 文档明确“`--parallel` 参数可透传但不并发”，避免误解。
