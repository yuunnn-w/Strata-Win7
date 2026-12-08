# Web UI 设计：对话页与监控页

版本：1.0  
日期：2026-12-08  
范围：0.1.0  
目标浏览器：Windows 7 上的 Chrome 109（最后支持 Win7 的版本）、Firefox 115 ESR；构建机上的现代 Chromium 仅用于测试。  
上游基线：Strata `v0.2.29` 的 `terminal/serve/web/`（MIT）。

---

## 1. 目标

1. **对话测试页**：在浏览器里完成 ChatGPT 风格的对话，覆盖文本、图片、思考、工具调用、停止、重新生成、编辑、分支、导出。
2. **监控页**：实时看到引擎状态、上下文占用、吞吐、显存/RAM/GPU、最近请求和每个请求的输入/输出/耗时。
3. **调试能力**：每个回答可以展开请求详情（usage、timings、finish_reason、原始 JSON、请求 id），并能跳到监控页对应请求。
4. **零运行时依赖**：纯静态 HTML/CSS/JS，离线可用，不引用 CDN，不需要 Node 运行时；Win7 目标浏览器可打开。
5. **可维护**：以 MIT 上游页面为基线改编；与本项目服务器的端点契约固定；上游更新时可评估 diff，而不是从零重写。

非目标：

- 云端账户、跨设备同步、分享链接；
- 图像生成、MCP 工具执行、专家热度（0.1.0 不做）；
- 富文本编辑器（消息是 Markdown）；
- 移动端原生 App；移动端只做响应式布局；
- 多模型切换（0.1.0 一个服务器一个模型；0.2.0 多引擎时再加）。

### 1.1 与 ChatGPT / 上游 Strata 的对照

| 能力 | ChatGPT | 上游 Strata 对话页 | 本项目 0.1.0 |
|---|---|---|---|
| 会话侧栏、搜索、重命名、删除 | ✅ | ✅ | ✅ |
| 置顶、文件夹/标签 | ✅ | ❌ | ✅ 置顶；文件夹 0.2 |
| 导入/导出会话 | ✅（导出） | ✅ Markdown 导入/导出 | ✅ Markdown/JSON |
| 流式回答、停止 | ✅ | ✅ | ✅ |
| 重新生成 | ✅ | ✅ | ✅ |
| 编辑用户消息并重发 | ✅ | 🟡 编辑回答/回退 | ✅ |
| 分支/从某条消息分叉 | ✅ | ✅ | ✅ |
| 继续生成（continue） | ✅ | ❌ | 0.2.0（需要引擎 raw continuation） |
| Markdown/表格/任务列表 | ✅ | ✅ | ✅ |
| 代码语法高亮、复制、下载 | ✅ | 🟡 复制/预览，无高亮 | ✅ Prism + 复制/下载 |
| 数学公式 KaTeX | ✅ | ✅（开关） | ✅ |
| 思考过程折叠 | ✅ | ✅ | ✅ Qwen4 effort |
| 工具调用卡片/流式参数 | ✅ | ✅（MCP/工具） | ✅ 工具卡片 + mock 回填 |
| 图片附件/视觉 | ✅ | ✅ | ✅ 0.1.0 视觉 |
| 文本文件附件 | ✅ | ✅ | ✅ |
| 上下文仪表/token 计数 | ✅ | 🟡 Monitor 有，composer 无 | ✅ composer + 消息 meta |
| 每消息耗时/tok/s/TTFT | 🟡 | 🟡 meta 文本 | ✅ 请求详情 |
| 系统提示词/人格预设 | ✅ | 🟡 仅模型配置 | ✅ 系统提示词 + 预设 |
| 采样参数面板 | ✅ | ✅ | ✅ Qwen4 专用等级 |
| 工具实验室（mock 工具回填） | ❌（真实工具） | ❌ | ✅ 测试用 |
| 请求调试详情（usage/timings/raw） | 🟡 | ✅ Monitor 页 | ✅ 消息详情 + `/monitor` |
| 暗/亮主题 | ✅ | ✅ | ✅ |
| 中文/英文 | ✅ | ✅（含中文） | ✅ |
| 移动端响应式 | ✅ | ✅ | ✅ |
| 键盘快捷键 | ✅ | 🟡 | ✅ 见 §4.12 |
| 分享链接、账户、云同步 | ✅ | ❌ | ❌ 本地优先 |
| 语音、网页浏览、图像生成 | ✅ | ❌/部分 | ❌ 0.1.0 不做 |

结论：上游对话页已经接近 ChatGPT；本项目在此基础上补“编辑用户消息、置顶、代码高亮/下载、上下文仪表、消息级调试、工具实验室、系统提示词预设”，并裁剪不支持的功能。

---

## 2. 来源、许可证与目录

### 2.1 基线

上游 `terminal/serve/web/` 已经实现了大部分所需能力：

- `index.html` + `app.js`：Chat / Monitor / About 视图，会话侧栏、流式、Markdown、KaTeX、思考、工具卡片、附件、分支/回退、编辑、导入/导出、采样抽屉、主题、i18n（含 `zh.json`）。
- `monitor.html` + `monitor.js`：独立的 API 请求监控页（`/v1/status` + `/api/requests`）。
- `history.js` / `chatstore.js` / `chats-ui.js`：会话模型与列表。
- `tokens.css` / `components.css` / `app.css`：设计系统。
- `vendor/`：离线 KaTeX；`fonts/`：Outfit（OFL）。
- `sprite.svg`、`favicon.svg`。

上游为 MIT。本项目：

- 在 `web/UPSTREAM.md` 记录来源 commit、文件清单、修改摘要；
- 在 `NOTICE` 增加 “Web UI derived from Strata (MIT), Copyright (c) 2026 Niko1221 and the Strata contributors”；
- 保留 `web/fonts/OFL.txt` 与 `web/vendor/` 的许可证文件。

### 2.2 目录（发布包内）

```text
web/
├─ UPSTREAM.md              # 来源、基线 commit、修改说明
├─ index.html               # 对话页（/）
├─ monitor.html             # 监控页（/monitor）
├─ tokens.css
├─ components.css
├─ app.css
├─ monitor.css              # 监控页样式（从 upstream monitor.html 内联样式拆出）
├─ i18n.js
├─ preview.js               # 代码块 HTML/SVG 沙箱预览（可选）
├─ math.js / math-adapter.js
├─ history.js
├─ chatstore.js
├─ ime.js
├─ chats-ui.js
├─ app.js
├─ monitor.js
├─ sprite.svg
├─ favicon.svg
├─ fonts/
│  ├─ OFL.txt
│  ├─ outfit-latin-wght.woff2
│  └─ outfit-latin-ext-wght.woff2
├─ locales/
│  ├─ en.json
│  └─ zh.json
└─ vendor/
   ├─ katex/...             # 离线 KaTeX（含 LICENSE）
   └─ prism/...             # 离线语法高亮（MIT，含 LICENSE）
```

发布包根目录同时包含 `strata.toml`、三个 exe、CUDA DLL；`web/` 与 `strata-server.exe` 同级。

### 2.3 服务路由

| 路径 | 文件 |
|---|---|
| `GET /` | `web/index.html` |
| `GET /monitor` | `web/monitor.html` |
| `GET /web/{file}` | `web/{file}`（脚本/样式/sprite） |
| `GET /fonts/{file}` | `web/fonts/{file}` |
| `GET /locales/{file}` | `web/locales/{file}` |
| `GET /favicon.svg` | `web/favicon.svg` |
| `GET /vendor/{file}` | `web/vendor/{file}` |

约束：只允许白名单扩展名（`.html/.css/.js/.svg/.woff2/.json/.png`）；拒绝 `..`；`Content-Type` 正确；HTML 加 CSP；静态资源 `Cache-Control: no-cache`（便于替换 UI），字体/KaTeX 可 `max-age=86400`。

---

## 3. 设计系统与兼容性

### 3.1 视觉

沿用上游设计系统：

- 字体：Outfit（标题/正文），等宽 `ui-monospace/Consolas`；
- 颜色：`tokens.css` 的 CSS 变量，亮/暗两套；
- 圆角、阴影、间距、焦点环；
- 布局：顶部 header + 主视图；对话页左侧会话栏（可折叠）+ 中间消息流 + 底部 composer；监控页卡片网格。

### 3.2 Win7 浏览器兼容

目标 Chrome 109 / Firefox 115 ESR。必须避免：

- `color-mix()`（Chrome 111+）→ 用预计算颜色或 `rgba()` 变量；
- `:has()`（Firefox 121+）→ 用 JS 加 class；
- `@container`（Chrome 105+ 但 Firefox 110+；保守不用）；
- `dvh/svh`（Firefox 101+；Chrome 108+；可用 `vh` 回退）；
- CSS 嵌套（Chrome 112+）→ 不写；
- `Array.prototype.toSorted/toReversed`（Chrome 110+）→ 用 `slice().sort()`；
- `structuredClone` 可用（Chrome 98+），但为稳妥用 JSON 深拷贝；
- `AbortSignal.timeout` 可用（Chrome 103+），保留；
- `navigator.clipboard` 在非 HTTPS/localhost 可能不可用 → 回退 `document.execCommand("copy")`。

### 3.3 响应式

- ≥1200px：三栏（侧栏 280px、消息流、右侧无）；
- 768–1199px：侧栏可折叠为抽屉；
- <768px：侧栏覆盖层、composer 固定底部、按钮 44px 触控目标；
- 使用 `env(safe-area-inset-bottom)` 仅在支持的浏览器；回退 0。

### 3.4 可访问性

- 所有图标按钮有 `aria-label`/`title`；
- 焦点可见（`outline`）；
- 消息流 `aria-live="polite"`（流式时避免每 token 朗读：只在完成时更新）；
- 键盘可达：Tab 顺序、Esc 关闭抽屉/停止、Enter 发送、Shift+Enter 换行；
- `prefers-reduced-motion` 关闭动画；
- 对比度 ≥ 4.5:1。

---

## 4. 对话页（`/`）

### 4.1 布局

```text
┌─────────────────────────────────────────────────────────────────────────┐
│ Header: Strata-Win7 | Chat Monitor About | 状态 pill | 卸载 | 主题      │
├──────────────┬──────────────────────────────────────────────────────────┤
│ Sidebar      │ Chat scroll                                              │
│ + New chat   │  ┌ user message ─────────────────────────────────────┐   │
│ [search]     │  └───────────────────────────────────────────────────┘   │
│ Today        │  ┌ assistant message ────────────────────────────────┐   │
│  · Chat A    │  │ [thinking ▸]                                      │   │
│  · Chat B    │  │ markdown answer ...                                │   │
│ Yesterday    │  │ [tool call card]                                  │   │
│  · Chat C    │  │ meta: 1,234 tok · 18.2 t/s · TTFT 0.8s · Stop     │   │
│              │  └───────────────────────────────────────────────────┘   │
│ [import]     │  ...                                                     │
├──────────────┴──────────────────────────────────────────────────────────┤
│ Composer: [attach] [image] [system prompt] [params chip] [thinking]      │
│ [textarea................................................] [Stop] [Send] │
│ hint: ctx 12.3k / 32k · 38%                                               │
└─────────────────────────────────────────────────────────────────────────┘
```

### 4.2 会话管理

数据存在浏览器 `localStorage`（隐私：不上传）。结构：

```js
// key: "sw7.chats.v1" -> { version: 1, chats: Chat[] }
Chat = {
  id: "c<base36>",
  title: "New chat",
  createdAt: 1760000000000,
  updatedAt: 1760000000000,
  pinned: false,
  folder: null,                 // 0.2.0
  system: "",                   // 系统提示词（空 = 服务器/模板默认）
  settings: {                   // 本会话的采样覆盖；null = 用全局
    thinking: "high", temperature: 1.0, topP: 0.95, topK: 20,
    minP: 0, presencePenalty: 0, frequencyPenalty: 0, seed: null, maxTokens: null
  },
  messages: Message[]
}

Message = {
  id: "m<base36>",
  role: "user" | "assistant",
  text: "",
  reasoning: "",
  tools: [ToolCall],
  images: [{ name, thumb, url }],   // thumb 是压缩后的 data:image/jpeg
  files: [{ name, text, truncated }],
  meta: { model, usage, timings, finish, requestId, error, stopped },
  at: 1760000000000
}
```

规则：

- 首条用户消息的前 40 字自动成为标题；可手动重命名。
- 侧栏按 `Today / Yesterday / Previous 7 days / Older` 分组；支持搜索（标题 + 消息文本）、置顶、重命名、删除、导出/导入。
- 删除有撤销（5 秒 toast）。
- 会话数上限 200；单会话消息上限 500；超出提示导出并清旧。
- 存储满（QuotaExceeded）时提示“导出并删除旧会话”，不丢当前输入。

### 4.3 消息操作（ChatGPT 风格）

每条消息 hover/聚焦显示：

| 操作 | 用户消息 | 助手消息 | 说明 |
|---|---|---|---|
| 复制 | 是 | 是 | 复制 Markdown 原文 |
| 编辑 | 是 | 是 | 编辑后从该消息重新生成；用户消息编辑后截断后续 |
| 重新生成 | 否 | 是 | 同参数重发；可换 seed |
| 从这里分支 | 是 | 是 | 复制到新会话 |
| 删除 | 是 | 是 | 删除该消息及之后（可撤销） |
| 继续 | 否 | 是 | 0.2.0：把已有回答作为前缀继续（需要引擎支持 raw continuation；0.1.0 用“请继续”提示） |
| 详情 | 是 | 是 | 请求 id、usage、timings、finish、原始 JSON |
| 停止 | — | 流式中 | 同 composer 的 Stop |

### 4.4 流式客户端

请求：

```js
POST /v1/chat/completions
{
  model, messages, stream: true,
  stream_options: { include_usage: true },
  temperature, top_p, top_k, min_p, presence_penalty, frequency_penalty,
  seed, max_tokens, stop,
  reasoning_effort,               // "off" | "low" | "high" | "xhigh"
  tools, tool_choice,
  response_format                 // P1
}
```

实现：

- 用 `fetch` + `ReadableStream` 解析 SSE；不要用 `EventSource`（不能 POST）。
- 解析 `data:` 行，忽略注释 `:`；`[DONE]` 结束；`{"error":...}` 显示错误并结束。
- 每个 chunk 更新内存中的 assistant message；**渲染用 `requestAnimationFrame` 节流**（约 16ms），不要每 token 重排整个消息。
- `delta.reasoning_content` → thinking 区域；`delta.content` → 正文；`delta.tool_calls` → 工具卡片。
- `usage`/`timings` 在最后更新 meta。
- `AbortController` 用于 Stop 和组件卸载；断开后服务端应取消引擎。
- 错误：保留已生成内容，显示可重试的错误条；不要清空。
- 自动滚动：只有用户接近底部时跟随；用户上滚后显示“回到底部”按钮。
- 首 token 前显示“正在读取提示词…”（`PP` 进度可通过 `return_progress` 在 0.1.x 显示）。
- 请求超时：前端 10 分钟无数据提示；服务端负责引擎超时。

### 4.5 Markdown / 代码 / 数学 / 安全

渲染顺序：先转义 HTML，再解析 Markdown；禁止原始 HTML（可用白名单标签）。

支持：

- 标题、段落、粗体/斜体、删除线、链接（仅 `http(s)`，`rel=noopener noreferrer`）、引用、分隔线；
- 有序/无序列表、嵌套列表、任务列表（`- [ ]`）；
- GFM 表格；
- 代码块：语言标签、复制、下载、换行切换；语法高亮用**本地 vendored Prism**（MIT，约 20KB + 常用语言），不用 CDN；
- 行内代码；
- KaTeX（开关，默认关；上游 `math.js`）；
- 图片：仅 `data:`/同源；不加载远程图片（隐私）；
- 流式中的半截代码块：不预览，只显示代码；
- 代码块 HTML/SVG 预览：保留上游 `preview.js` 的 sandbox iframe，默认不自动运行脚本；
- 链接点击：外部链接 `target=_blank`；不打开 `javascript:`/`data:`。

安全：

- 不使用 `innerHTML` 渲染模型原文，除非经过 `markdown()` 的转义；
- 工具参数/结果也转义；
- CSP 禁止内联脚本（页面自身脚本用外链文件；主题初始化的一行内联脚本可用 nonce 或移到 `theme.js`）；
- 图片 `onerror` 不执行任意代码。

### 4.6 思考（thinking）

- Qwen4 等级：`off / low / high / xhigh`；UI 显示 `Off / Low / High / Max`，`Max` 映射 `xhigh`；`medium` 不显示（映射 high）。
- 默认 `high`（与 Qwen4 模型卡一致）。
- 流式时 thinking 区域自动展开（可在设置关闭）；正文开始后自动折叠，标题显示“思考了 12.3 秒”。
- 历史思考：默认保留（`preserve_thinking=true`）；设置里可关闭（发送 `chat_template_kwargs: {preserve_thinking:false}`，0.2.0）。
- 关闭思考时发送 `reasoning_effort: "off"`（不要同时发 `enable_thinking` 冲突组合）。

### 4.7 工具调用

- 工具定义：设置抽屉里的“工具实验室”：
  - 粘贴 OpenAI tools JSON 数组；
  - 定义每个工具的 mock 结果（JSON 或文本）；
  - 开启“自动回填”后，页面在收到 `finish_reason=tool_calls` 时自动把 mock 结果作为 `role:"tool"` 消息发回，最多 N 轮（默认 3）；
  - 适合测试 Qwen4 的工具格式、参数解析、并行调用。
- 渲染：工具卡片显示名称、参数（JSON 美化）、状态（writing/running/done/error）、结果（可折叠）、耗时；工具调用位置与正文交错（与上游 `answerHtml` 一致）。
- 错误：未声明工具/参数 JSON 错误显示红色卡片；不自动执行真实工具（安全）。
- 0.1.0 不做真实 MCP/本地工具执行；只做展示 + mock 回填。

### 4.8 附件与图片

- 文本文件：`.txt/.md/.json/.csv/.log/.py/.js/.ts/.c/.cpp/.h/.rs/.toml/.yaml`，≤1 MiB/个，≤4 个；以 `<file name="...">...</file>` 包裹插入用户消息（上游做法）；超大截断并提示。
- 图片：`.png/.jpg/.jpeg/.webp/.bmp/.gif`，≤10 MiB/张，≤4 张；前端压缩为 JPEG 缩略图存储，原图发送 `data:` URL；显示预览、删除。
- 拖拽/粘贴：整个对话区支持 drop；composer 支持粘贴图片。
- 视觉未启用时：attach 图片按钮禁用，tooltip 说明；服务端 400 在 UI 显示。
- 多图顺序：与消息内容数组顺序一致；UI 不重新排序。

### 4.9 采样与系统提示词

设置抽屉：

- Thinking：Off/Low/High/Max；
- Temperature（0–1.5，0 = greedy）、Top-p、Top-k、Min-p、Presence/Frequency penalty、Seed、Max tokens；
- System prompt（文本框；空 = 使用模型模板默认）；
- “应用到新会话”/“重置”；
- “共享给其它应用”（调用 `/settings`，0.1.0 内存 + `state/settings.json`）；
- 显示当前生效值（来自 `/props.default_generation_settings`），用户未改的字段不发送（让服务器用模型卡默认）。

规则：**用户没动过的采样字段不要发送**，避免 UI 默认值覆盖 Qwen4 模型卡（thinking 1.0/0.95/20，非 thinking 0.7/0.8/20 + presence 1.5）。

### 4.10 上下文与用量

Composer 下方显示：

```text
ctx 12.3k / 32k · 38%   |   last: 1,234 in · 567 out · 18.2 t/s · TTFT 0.8s
```

- 上下文估算：`/props.default_generation_settings.n_ctx`；当前会话消息的 token 数在 0.1.0 用字符估算（真实 tokenizer 在服务端；0.2.0 可加 `/v1/messages/count_tokens` 或 `/tokenize`）。
- 接近 90% 时提示“新建会话或缩短上下文”；超过 100% 时禁用发送并提示。
- 每条 assistant 消息 meta：prompt/completion tokens、cached tokens、reasoning tokens、TTFT、tok/s、finish_reason。
- 点击 meta 打开“请求详情”抽屉：request id、原始 usage/timings、复制 JSON、跳转 `/monitor?id=<id>`。

### 4.11 错误与状态

- 顶部 pill：`Connecting / Loading / Idle / Reading / Generating / Unloaded / Error`，点击跳监控。
- 引擎未加载：发送时显示“正在加载模型…”并等待；`/health` 轮询。
- 401：弹出 API key 对话框（sessionStorage），不丢失输入。
- 400：显示服务端 `error.message`，保留消息可编辑。
- 429：显示“排队已满，请稍后重试”，带 `Retry-After` 倒计时。
- 503：显示引擎启动/崩溃信息，提供“重试”。
- 网络断开：显示离线条，自动重连轮询。

### 4.12 键盘快捷键

| 快捷键 | 动作 |
|---|---|
| `Enter` | 发送 |
| `Shift+Enter` | 换行 |
| `Esc` | 停止生成 / 关闭抽屉 |
| `Ctrl/Cmd+K` | 搜索会话 |
| `Ctrl/Cmd+Shift+O` | 新会话 |
| `Ctrl/Cmd+Shift+E` | 导出当前会话 Markdown |
| `Ctrl/Cmd+/` | 打开设置 |
| `↑`（空 composer） | 编辑上一条用户消息 |

### 4.13 i18n

- 默认跟随 `localStorage` 语言；首次按浏览器语言（`zh-*` → 中文，否则英文）。
- 只提供 `en` / `zh`；其余上游语言不打包，减小体积。
- 所有静态文本用 `data-i18n`；动态文本用 `tr(key, english, vars)`。
- 服务端错误消息不翻译（保留原文，便于排查）。

### 4.14 主题

- 亮/暗/跟随系统；`data-theme` 在首屏前设置（`theme.js`，避免闪烁）。
- 主题存 `localStorage["sw7.theme"]`。
- 代码高亮主题跟随亮/暗。

---

## 5. 监控页（`/monitor`）

### 5.1 目标

给开发/测试人员看“服务器现在在做什么、刚才每个请求发生了什么”。数据来自：

- `GET /v1/status`：模型/加载/并发/视觉/机器快照；
- `GET /api/requests`：请求列表；`?id=` 详情；
- `GET /health`：轻量状态；
- `POST /load`、`POST /unload`：控制；
- `GET /metrics`：可选完整指标（页面内 Monitor 标签用）。

### 5.2 布局

```text
┌──────────────────────────────────────────────────────────────────────┐
│ Strata-Win7 Monitor | API key | theme | Live · 12:34:56              │
├──────────────────────────────────────────────────────────────────────┤
│ [Model: Loaded] [Requests retained: 42] [Last wall: 2.1s] [Decode avg: 18.2 t/s] │
├──────────────────────────────────────────────────────────────────────┤
│ Requests (search / filter)          │ Detail                          │
│ 12:34:56  completed  POST /v1/...   │ id · path · state               │
│ 12:34:52  error      POST /v1/...   │ Wall / Load / Queue / TTFT      │
│ ...                                 │ Prompt / Output / Decode t/s    │
│                                     │ [Input][Output][Reasoning][API] │
│                                     │ <pre> ... </pre>                │
├──────────────────────────────────────────────────────────────────────┤
│ Footer: last 100 requests in memory · data stays on this machine     │
└──────────────────────────────────────────────────────────────────────┘
```

### 5.3 卡片与图表

| 卡片 | 数据 |
|---|---|
| Model state | `status.loaded` + `activity.in_flight` + requests 的 `loading` |
| Requests retained | `records.length` |
| Last wall-clock | 最后完成请求的 `wallclock_s` |
| Average decode | 完成请求的 `timings.predicted_n/predicted_ms` 加权平均 |
| Context fill（可选） | `/metrics.live` 的 `prompt_tokens/generated/max_tokens/reused` |
| VRAM/RAM/GPU | `/metrics.hardware`（0.1.0 可只在页内 Monitor 标签展示） |
| Queue | `status.activity.in_flight`、`metrics.live.queued` |

监控页 0.1.0 以“请求列表 + 详情”为主；硬件卡片放在对话页的 Monitor 标签（上游已有）。0.2.0 可合并成完整仪表盘。

### 5.4 请求列表

- 保留最近 100 条（服务端环形缓冲；页面可分页/搜索）；
- 列：时间、状态（completed/error/queued/loading）、endpoint、stream/JSON、wall、TTFT、prompt/out tokens、decode t/s；
- 过滤：All / Active / Completed / Error；搜索 id/path/model；
- 点击选中，右侧详情；
- 新请求自动出现（2s 轮询；页面隐藏时暂停，`visibilitychange`）；
- 不覆盖用户正在阅读的详情（选中 id 保持）。

### 5.5 请求详情

- 标题：`id · path`；状态徽章；时间；
- 事实格：wall、load、queue、first token、prompt tokens、output tokens、decode t/s、response format；
- 错误条（若有）：`error.message` + `code`；
- Tabs：Input / Output / Reasoning / API response；`Copy`；
- 截断提示：`input_truncated/output_truncated/reasoning_truncated`；
- JSON 美化；长文本 `pre` 可滚动；
- “在对话页重放”（0.2.0）：把 input 的 messages 填入对话页。

### 5.6 控制

- Load / Unload：请求进行中禁用；显示 503/409 错误；
- API key：`sessionStorage["sw7.monitor.key"]`，不写 localStorage；
- Theme：同对话页；
- 自动刷新开关（默认开，2s）。

### 5.7 告警

- VRAM > 95%、RAM > 92%：卡片变色 + 一行提示；
- 引擎 crash-loop：顶部红条 + 最后错误；
- 队列 > 0 持续 30s：提示“请求在排队”；
- 页面不弹系统通知。

### 5.8 Prometheus

页脚链接：

- `/metrics`（JSON）
- `/metrics/prometheus`（llama.cpp 风格）
- `/v1/status`（原始 JSON）
- 引擎日志文件路径（文本，不可点击下载，除非服务端提供 `/logs/engine.log`；0.1.0 提供只读 tail）

---

## 6. 后端契约（UI 依赖）

详细字段见 `docs/API.md`。UI 必须能容忍字段缺失（旧服务器/降级）：

| 端点 | UI 用途 | 关键字段 |
|---|---|---|
| `GET /health` | 状态 pill、模型名、视觉 | `status,max_context,model,family,images,api_key,loaded` |
| `GET /v1/models` | 模型信息、上下文 | `data[].id,limit.context,limit.output,architecture.input_modalities` |
| `GET /props` | 默认采样、模板、caps | `default_generation_settings,chat_template,chat_template_caps,modalities` |
| `GET /v1/status` | 监控页 | `loaded,activity,last_timings,machine,vision,concurrency` |
| `GET /metrics` | 页内 Monitor | `engine,live,requests,totals,hardware,history,conversation_cache` |
| `GET /api/requests` | 监控页列表/详情 | `requests[],retention,loaded,auto_load`；详情含 `input/output/reasoning/response` |
| `POST /v1/chat/completions` | 对话 | SSE/JSON，见 API.md |
| `POST /load` `/unload` | 控制 | `{status}` |
| `GET/POST /settings` | 共享采样 | `{shared,defaults}` |
| `GET /config` | 设置卡片（0.2.0） | 0.1.0 返回 404，页面隐藏 |
| `GET /mcp` | MCP 卡片 | 0.1.0 返回 `{servers:[],tools:0}` 或 404，页面隐藏 |

错误统一：

```json
{"error":{"message":"...","type":"invalid_request_error","param":null,"code":"..."}}
```

---

## 7. 存储与隐私

| key | 位置 | 内容 |
|---|---|---|
| `sw7.chats.v1` | localStorage | 会话列表与消息 |
| `sw7.settings.v1` | localStorage | 采样/thinking/主题/语言/侧栏状态 |
| `sw7.theme` | localStorage | `light/dark/system` |
| `sw7.lang` | localStorage | `en/zh` |
| `sw7.apiKey` | **sessionStorage** | API key（关标签页即清） |
| `sw7.monitor.key` | **sessionStorage** | 监控页 key |

不做：

- 不把对话/图片发送到第三方；
- 不加载远程字体/脚本/图片；
- 不在 URL 放 key；
- 日志不打印 key、完整 prompt（服务端请求日志除外，且只在本机内存）。

---

## 8. 性能

- 首屏：HTML+CSS+JS 本地加载 < 300ms（机械盘 < 1s）；KaTeX 按需加载（只有开启数学时）。
- 流式渲染：rAF 节流；只重绘当前 assistant 消息；长对话用 `DocumentFragment`。
- 会话列表：只渲染最近 50 个，搜索时全量过滤（内存）。
- 图片缩略图：长边 320px，JPEG 0.7；原图只在发送时读取。
- 监控页：2s 轮询；`visibilitychange` 暂停；请求列表 diff 更新，避免整表重绘。
- 静态资源：`Cache-Control: no-cache`；字体/KaTeX 1 天。

---

## 9. 测试计划

### 9.1 自动

- Playwright（构建机 Chromium）：对话页加载、发送 mock/真实请求、流式渲染、停止、重新生成、编辑、分支、导出、附件、监控页轮询、中文/暗色。
- 纯 JS 单元测试（可选 Vitest，仅开发依赖，不进发布包）：
  - Markdown 渲染（XSS 用例：`<img onerror>`、`javascript:`、未闭合代码块）；
  - SSE 解析（分片、注释、错误、`[DONE]`）；
  - 会话迁移/存储上限；
  - 工具解析展示。
- 服务端契约测试：`/health` `/v1/status` `/metrics` `/api/requests` 字段快照。

### 9.2 手动（Win7）

- Chrome 109 / Firefox 115 ESR：
  - 打开 `/`、`/monitor`，控制台无错误；
  - 发送文本、流式、停止、重新生成；
  - 上传图片、视觉回答；
  - 工具调用展示；
  - 中文/暗色/窄窗口；
  - 刷新后会话仍在；
  - API key 401 流程。

### 9.3 安全

- CSP 报告无 inline script 违规；
- Markdown XSS 用例不执行；
- `..` 路径不能读文件；
- `/load` `/unload` 从外部 Origin 被拒绝；
- API key 不出现在 URL/日志。

---

## 10. 实施顺序

### W1：静态骨架 + 对话

1. 复制上游 `web/` 为基线，记录 `UPSTREAM.md`；
2. 移除 Images/Experts/MCP；保留 Chat/Monitor/About；
3. 路由 `/`、`/web/*`、`/fonts/*`、`/locales/*`、CSP；
4. 用 mock `/v1/chat/completions` 打通 SSE、Markdown、会话存储、停止；
5. 中文/暗色/响应式。

### W2：真实流式 + 工具/思考/图片

1. 接真实引擎（M3 完成后）；
2. `reasoning_content` 折叠、工具卡片、`finish_reason`；
3. 图片附件/视觉；
4. 请求详情抽屉、usage/timings；
5. 错误/429/503 流程。

### W3：监控页

1. 适配 `/v1/status` + `/api/requests`；
2. 请求列表/详情/过滤/轮询；
3. Load/Unload、API key、主题；
4. 页内 Monitor 标签与 `/metrics`；
5. 告警/日志 tail/Prometheus 链接。

### W4：ChatGPT 风格增强 + 打磨

1. 编辑用户消息、分支、置顶、搜索、导出/导入；
2. 工具实验室（mock 回填）；
3. 上下文仪表、token/耗时 meta；
4. 快捷键、可访问性、空状态、错误文案；
5. Playwright + Win7 手动测试。

---

## 11. 与上游的维护关系

- `web/UPSTREAM.md` 记录：
  ```text
  source: https://github.com/Niko1221/Strata
  commit: 3f72fa282604d2405e00a73c928c5076bc0c0df0
  path: terminal/serve/web
  license: MIT
  files copied: ...
  modifications: ...
  ```
- 上游周更熔断后，人工更新时可：
  1. 取新 `terminal/serve/web`；
  2. 对比 `web/UPSTREAM.md` 的修改清单；
  3. 优先把新功能合入 `app.js`/`chats-ui.js`，不要重写；
  4. 跑 Playwright + Win7 手动；
  5. 更新 `UPSTREAM.md`。
- 不把上游 `experts.js`/`images`/`mcp` 相关代码带进发布包，除非 0.2.0 决定做。

---

## 12. 验收

1. `GET /` 返回对话页；`GET /monitor` 返回监控页；无 CDN/远程请求。
2. 对话页：新建、发送、流式、停止、重新生成、编辑、分支、删除、搜索、重命名、导出/导入。
3. 文本/图片/思考/工具调用都能正确展示；`tool_calls` 不混进正文。
4. 设置抽屉：thinking/temperature/top_p/top_k/min_p/penalties/seed/max；未改字段不发送。
5. 上下文仪表与每条消息的 usage/timings 正确。
6. 监控页：请求列表 2s 刷新、详情 tabs、Load/Unload、API key、错误显示。
7. Win7 Chrome 109 / Firefox 115 ESR 无 JS 错误、布局可用。
8. 安全：XSS 用例不执行；CSP 生效；`/load` 外部 Origin 被拒。
9. 中文/英文、亮/暗主题、窄窗口可用。
10. 发布包含 `web/`，`strata-server.exe` 从 exe 同目录加载。

---

## 13. 风险

| 风险 | 影响 | 缓解 |
|---|---|---|
| 上游 `app.js` 与后端耦合 | 改编成本高 | 先实现兼容端点；按视图裁剪；保留上游函数边界 |
| Win7 浏览器旧 | `color-mix`/`:has` 失效 | 预计算颜色/JS class；CI 用 Chrome 109 快照测试（可选） |
| 流式渲染性能 | 长回答卡顿 | rAF 节流、局部更新、虚拟化 |
| 图片 localStorage 配额 | 会话丢失 | 只存缩略图；原图不持久化；配额提示 |
| Markdown XSS | 安全问题 | 先转义、白名单、CSP、XSS 测试 |
| 工具实验室内置 mock | 误以为真实执行 | 明确标注“只回填测试结果”；不执行本地命令 |
| 上游 UI 更新 | 合并冲突 | UPSTREAM.md + 修改清单 + 人工评估 |
