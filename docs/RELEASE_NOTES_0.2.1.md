# Strata-Win7 0.2.1

0.2.1 只改外壳与网页：推理内核与补丁系列不变（上游 Strata 0.2.29，`UPSTREAM.lock`）。

## 监控指标补全

之前监控页的若干格子是空的（`–`），原因是外壳没有把引擎已经报出的事实转出去。现在：

- `live` 转发引擎的 `PP`（提示词读取进度）与 `RESUME`（复用的前缀）：正在读取 / 正在解码、
  提示 token 总数与已读数、复用数、预填充速度。上下文环形图、读取进度条、预填充卡片由此恢复。
- `engine` 转发引擎 `INFO` 行的事实：显存中的专家槽数与总数、专家缓存大小、空闲显存、
  推测窗口、prompt lookup、以及 `gen`（引擎启动次数，用于判断上下文缓存是否属于当前进程）。
- `hardware` 增加：系统内存使用/总量、GPU 功率上限、PCIe 实时收发（`nvidia-smi dmon -s t`）；
  读不到 GPU 时给出 `gpu_note` 说明原因。
- `history` 增加解码与预填充速度、PCIe 收发的走势图数组。
- `conversation_cache` 不再是假的 `enabled: false`，而是引擎报告的槽位数与预算加上本次运行的复用统计。
- 请求日志增加 `requests_kept`；`/metrics` 与 `/health` 的字段见 `docs/API.md`。

## 网页界面

- **默认中文**：聊天、监控、关于、独立监控页 `/monitor.html` 全部有完整中文词条（550+）；
  语言仍可在“关于 → 设置”里切换。
- 会话列表与消息编辑（重新生成 / 编辑 / 回到此处 / 分支）默认开启，可在“聊天设置”里关掉。
- 会话可置顶并单独分组；顶部显示当前会话标题、模型与上下文窗口、本轮上下文占用。
- 消息操作条（复制 / 重新生成 / 编辑 / 回到此处）改为图标按钮，鼠标移到消息上出现。
- 生成时在输入区显示实时 token 数与速度；新增“跳到最新”按钮；思考过程自动向下跟随，
  读者手动上翻后不再打扰。
- 空对话给出可点的示例提示与能力标记。
- 快捷键：`Ctrl/Cmd+K` 搜索会话、`Ctrl/Cmd+Shift+O` 新建会话、`Ctrl/Cmd+/` 打开聊天设置、`Esc` 停止或关闭。

## Markdown 渲染

重写页面内的 Markdown 处理：

- 标题保留 1–6 级；嵌套列表按缩进递归；任务列表渲染为复选框；有序列表保留起始编号。
- 表格支持 `:---:` 对齐；支持图片、自动链接、`~~删除~~`、`==高亮==`、反斜杠转义。
- 代码块按语言着色（注释、字符串、数字、关键字、函数名、标签）；未知语言与写到一半的代码块不着色，
  行为与原来一致。
- 公式默认渲染（KaTeX 离线，`$…$`、`$$…$$`、`\(…\)`、`\[…\]`），可在“聊天设置”里关掉。
- 规则由 `tools/mdcheck.mjs` 覆盖 21 个用例（含流式写到一半的代码块）。

## 视觉输入回归修复

四档 `profiles/strata-*.toml` 与交付包根目录的 `strata.toml` 此前把视觉关掉了：
`[engine] vision = false` 让引擎不带 `--vision` 启动，`[vision] enabled = false` 又让
`strata-vision` 不启动，图片请求会得到 `this engine was started without --vision`。
现在两者都开启：`[engine] vision = true`（该 flag 不带参数，mmproj 属于 `[vision]`），
`[vision]` 指向 `strata-vision.exe` 与 `mmproj-BF16.gguf`，CPU 编码、8 线程、
`max_tokens = 300`、`allow_remote = false`。12 GB 实测：`/health` 报 `images: true`，
一张监控页截图能被正确描述；页面在能力标记里显示“图片”。

## 其它

- 静态资源（页面、CSS、JS、翻译目录）改为 `Cache-Control: no-cache` 并带上版本迁移，
  升级后不会读到旧文件；浏览器里的旧设置在首次打开时一次性迁移到新默认值。
- Rust workspace、Win7 目标构建与测试保持零警告；`x86_64-win7-windows-msvc` 导入表审计无新增缺口。

## 兼容性

- API 契约不变（新增字段只增不改）。
- 配置文件与四档 `profiles/*.toml` 不变；补丁系列 `patches/series` 不变。
- `.strata` 官方格式仍不在交付范围内。
