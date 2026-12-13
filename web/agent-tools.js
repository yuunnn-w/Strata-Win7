// Agent tuning: tool declarations, the base prompt, tool cards and the executor.
// Everything runs against strata-server's /api/agent/*; this file never touches a config file.
"use strict";

const AGENT_TOOLS = [
  {
    name: "get_system_status",
    method: "GET", path: "/api/agent/status",
    description: "查看当前系统状态：GPU 型号、显存占用与空闲、内存、引擎状态、当前配置的关键值与监控指标。调参前必看。",
    schema: {type: "object", properties: {}, additionalProperties: false},
  },
  {
    name: "get_engine_config",
    method: "GET", path: "/api/agent/config",
    description: "读取当前生效的配置文件全文、可调项的当前值与 last-good 是否存在。",
    schema: {type: "object", properties: {}, additionalProperties: false},
  },
  {
    name: "get_config_schema",
    method: "GET", path: "/api/agent/schema",
    description: "获取所有允许调整的配置项：类型、范围、默认值、逐项详细解释与当前值。",
    schema: {type: "object", properties: {}, additionalProperties: false},
  },
  {
    name: "get_recent_performance",
    method: "GET", path: "/api/agent/performance",
    description: "最近请求的解码/预填充速度与运行均值，用于评估当前配置的性能。",
    schema: {type: "object", properties: {}, additionalProperties: false},
  },
  {
    name: "get_engine_log",
    method: "GET", path: "/api/agent/log",
    description: "读取引擎日志末尾（默认 120 行），用于诊断启动失败原因（如显存不足）。",
    schema: {type: "object", properties: {lines: {type: "integer", minimum: 1, maximum: 500, description: "行数"}}, additionalProperties: false},
    body: (a) => ({lines: a.lines || 120}),
  },
  {
    name: "preview_config_changes",
    method: "POST", path: "/api/agent/preview",
    description: "预览配置修改：返回逐行 diff、参数校验与引擎 argv，不写文件不重启。修改前先用它确认。",
    schema: {type: "object", properties: {set: {type: "object", description: "键值对，必须是嵌套的 JSON 对象（不要序列化成字符串），如 {\"engine.spec\": 6}", additionalProperties: true}}, required: ["set"], additionalProperties: false},
    body: (a) => ({set: a.set || {}}),
  },
  {
    name: "apply_config_and_restart",
    method: "POST", path: "/api/agent/apply",
    description: "写入配置并重启引擎：自动备份、健康检查，失败自动回退到原配置并重启。返回 diff、重启报告与（失败时）引擎日志。",
    schema: {type: "object", properties: {
      set: {type: "object", description: "要修改的键值对（嵌套 JSON 对象，不要序列化成字符串），一次最多 1-2 项", additionalProperties: true},
      base_hash: {type: "string", description: "可选：读取配置时的哈希，防止并发覆盖"},
    }, required: ["set"], additionalProperties: false},
    body: (a) => ({set: a.set || {}, base_hash: a.base_hash}),
  },
  {
    name: "rollback_config",
    method: "POST", path: "/api/agent/rollback",
    description: "回退到最近一次能正常启动的配置（last-good）并重启引擎。调参效果变差时使用。",
    schema: {type: "object", properties: {}, additionalProperties: false},
    body: () => ({}),
  },
  {
    name: "restart_engine",
    method: "POST", path: "/api/agent/restart",
    description: "不修改配置，直接重启引擎（清除异常状态、释放并重新加载）。",
    schema: {type: "object", properties: {}, additionalProperties: false},
    body: () => ({}),
  },
  {
    name: "run_benchmark",
    method: "POST", path: "/api/agent/benchmark",
    description: "用固定 prompt 测速：返回每次的解码 tok/s 与均值。调参前后各跑一次对比效果。",
    schema: {type: "object", properties: {
      prompt: {type: "string", description: "可选，自定义测速提示词"},
      max_tokens: {type: "integer", minimum: 1, maximum: 1024, default: 128},
      runs: {type: "integer", minimum: 1, maximum: 5, default: 2},
    }, additionalProperties: false},
    body: (a) => ({prompt: a.prompt, max_tokens: a.max_tokens || 128, runs: a.runs || 2}),
  },
];

const AGENT_TOOL_NAMES_EN = {
  get_system_status: "System status",
  get_engine_config: "Read engine config",
  get_config_schema: "Config schema",
  get_recent_performance: "Recent performance",
  get_engine_log: "Read engine log",
  preview_config_changes: "Preview config changes",
  apply_config_and_restart: "Apply config and restart",
  rollback_config: "Roll back to last-good",
  restart_engine: "Restart engine",
  run_benchmark: "Run benchmark",
};

function agentToolName(name) {
  return tr(`agent.${name}`, AGENT_TOOL_NAMES_EN[name] || name);
}

function agentToolDecl(t) {
  return {type: "function", function: {name: t.name, description: t.description, parameters: t.schema}};
}

function agentBasePrompt(schemaEntries, status) {
  const values = (status && status.config && status.config.values) || {};
  const profile = (status && status.config && status.config.path) || "strata.toml";
  const info = (status && status.engine && status.engine.info) || {};
  const lines = schemaEntries.map((e) => {
    const cur = values[e.path] !== undefined ? `（当前值：${values[e.path]}）` : "";
    const range = e.kind.type === "integer" || e.kind.type === "number" ? `范围 ${e.kind.min}~${e.kind.max}` :
      e.kind.type === "integer_or_auto" ? `范围 ${e.kind.min}~${e.kind.max} 或 auto` :
      e.kind.enum ? `可选 ${e.kind.enum.join(" / ")}` : e.kind.type === "boolean" ? "true/false" : "";
    return `- ${e.path}：${e.zh}${range ? `（${range}）` : ""}${e.default != null ? `，默认 ${e.default}` : ""}${cur}${e.note ? `。注意：${e.note}` : ""}`;
  });
  return `你是本机 Strata 推理服务器的调参 Agent。你的任务是帮助用户优化推理性能（解码速度、显存/内存占用、长上下文与并发能力）。
当前配置文件：${profile}；引擎版本 ${info.engine || "未知"}；当前上下文 ${info.context || "?"} tokens；KV ${info.kv || "?"}；专家驻留 ${info.expert_slots || "?"}/${info.experts || "?"}；显存空闲约 ${info.vram_free_mib || "?"} MiB。

你可以调用以下工具：get_system_status、get_engine_config、get_config_schema、get_recent_performance、get_engine_log、preview_config_changes、apply_config_and_restart、rollback_config、restart_engine、run_benchmark。
工具由本机服务器直接读写配置文件并重启引擎，你不需要（也不能）自己修改文件。

允许调整的配置项（只允许修改这些；其余配置一律不许改）：
${lines.join("\n")}

工作方式（务必遵守）：
1. 先用 get_system_status 和 get_recent_performance 了解现状，再决定改什么；需要配置项解释时用 get_config_schema。
2. 一次只改 1 项（最多 2 项），先 preview_config_changes 检查 diff，再 apply_config_and_restart。
3. 修改后用 run_benchmark 跑 2 次测速，与修改前对比；如果没有提升或更差，用 rollback_config 回退，并向用户说明。
4. 每次修改都要用中文向用户解释：改了哪几项（旧值→新值）、为什么、重启是否成功、测速对比结果。
5. 若重启失败，工具会自动回退；你要读取返回的 engine_log，用通俗语言解释原因（如显存不足），并给出下一步建议。
6. 不要修改模型、路径、端口、密钥类配置（工具已禁止）；不要关闭视觉功能，除非用户明确要求；不要执行与调参无关的操作。
7. 不要编造测速数字：所有性能结论必须来自 run_benchmark 或 get_recent_performance 的真实返回值。
8. set 参数必须是嵌套的 JSON 对象（例如 {"engine.spec": 6}），不要把它写成 JSON 字符串。`;
}

// ---------------------------------------------------------------------------
// Execution
// ---------------------------------------------------------------------------

async function runAgentTool(call, headersFn) {
  const decl = AGENT_TOOLS.find((t) => t.name === call.name);
  if (!decl) return {ok: false, error: `未知工具: ${call.name}`};
  const url = decl.path + (decl.method === "GET" && call.name === "get_engine_log" && call.arguments.lines ? `?lines=${call.arguments.lines}` : "");
  const init = {method: decl.method, headers: headersFn(true)};
  if (decl.method === "POST") init.body = JSON.stringify(decl.body ? decl.body(call.arguments || {}) : {});
  const started = performance.now();
  try {
    const r = await fetch(url, init);
    const text = await r.text();
    let data;
    try { data = JSON.parse(text); } catch (e) { data = {ok: false, error: text.slice(0, 500)}; }
    return {ok: r.ok && data.ok !== false, status: r.status, report: data, ms: performance.now() - started};
  } catch (e) {
    return {ok: false, error: e.name === "AbortError" ? "已中止" : String(e), ms: performance.now() - started};
  }
}

// ---------------------------------------------------------------------------
// Cards
// ---------------------------------------------------------------------------

function agentSummary(t) {
  const a = t.arguments || {};
  if (a.set) return Object.entries(a.set).map(([k, v]) => `${k}=${v}`).join(", ");
  if (t.name === "run_benchmark") return `runs=${a.runs || 2}, max_tokens=${a.max_tokens || 128}`;
  if (t.name === "get_engine_log") return `lines=${a.lines || 120}`;
  return "";
}

function agentDiffHtml(diff) {
  if (!diff || !diff.length) return `<div class="muted small">（配置无变化）</div>`;
  return `<pre class="agent-diff">${diff.map((d) =>
    `<span class="agent-diff-${d.kind}">${d.kind === "add" ? "+" : "-"} ${esc(d.text)}</span>`).join("\n")}</pre>`;
}

function agentReportHtml(t) {
  const r = t.report || {};
  let html = "";
  if (r.error) html += `<div class="agent-error">${esc(typeof r.error === "string" ? r.error : JSON.stringify(r.error))}</div>`;
  if (r.rollback_error) html += `<div class="agent-error">回退也失败：${esc(r.rollback_error)}</div>`;
  if (r.diff) html += agentDiffHtml(r.diff);
  if (Array.isArray(r.runs)) {
    html += `<table class="agent-table"><tr><th>轮次</th><th>输出 token</th><th>解码 tok/s</th><th>预填充 ms</th><th>解码 ms</th></tr>` +
      r.runs.map((run) => {
        const rec = run.record || {};
        return `<tr><td>${run.run}</td><td>${run.usage ? run.usage.completion_tokens : "?"}</td>` +
          `<td>${rec.decode_tok_s != null ? fmt(rec.decode_tok_s, 1) : "—"}</td>` +
          `<td>${rec.prompt_ms != null ? fmt(rec.prompt_ms, 0) : "—"}</td><td>${rec.decode_ms != null ? fmt(rec.decode_ms, 0) : "—"}</td></tr>`;
      }).join("") + `</table><div class="small">平均解码：<strong>${fmt(r.mean_decode_tok_s || 0, 1)} tok/s</strong></div>`;
  }
  if (r.engine_log && r.engine_log.length) {
    html += `<details class="agent-log"><summary>引擎日志（最后 ${r.engine_log.length} 行）</summary><pre>${esc(r.engine_log.join("\n"))}</pre></details>`;
  }
  if (r.note) html += `<div class="muted small">${esc(r.note)}</div>`;
  return html;
}

function agentResultText(t) {
  const r = t.report || {};
  if (t.name === "apply_config_and_restart") {
    if (r.applied) return "已应用并重启成功";
    if (r.unchanged) return "配置无变化，未重启";
    if (r.fatal) return "新配置启动失败，回退也失败（配置已恢复原文件）";
    if (r.rolled_back) return "新配置启动失败，已自动回退并重启成功";
    return "未应用";
  }
  if (t.name === "rollback_config") return r.unchanged ? "已是 last-good，无需回退" : r.ok ? "已回退并重启成功" : "回退失败";
  if (t.name === "restart_engine") return r.ok ? "重启成功" : "重启失败";
  if (t.name === "preview_config_changes") return r.ok ? "预览通过（未写文件）" : "预览未通过";
  if (t.name === "run_benchmark") return `平均 ${fmt(r.mean_decode_tok_s || 0, 1)} tok/s`;
  if (t.name === "get_system_status") {
    const info = (r.engine && r.engine.info) || {};
    return `空闲显存 ${info.vram_free_mib || "?"} MiB · 专家 ${info.expert_slots || "?"}/${info.experts || "?"}`;
  }
  if (t.name === "get_recent_performance") {
    const totals = r.totals || {};
    return `累计请求 ${totals.requests || 0} · 输出 ${totals.output_tokens || 0} tokens`;
  }
  if (t.name === "get_config_schema") return `${(r.entries || []).length} 个可调项`;
  if (t.name === "get_engine_config") return r.path || "";
  if (t.name === "get_engine_log") return `${(r.lines || []).length} 行日志`;
  return t.ok ? "完成" : "失败";
}

function agentToolHtml(t, k) {
  const stateLabel = t.state === "running" ? "执行中" : t.state === "done" ? "完成" : t.state === "error" ? "失败" : t.state;
  const rolled = t.report && t.report.rolled_back === true;
  const fatal = t.report && t.report.fatal === true;
  const cls = t.state === "done" ? (fatal ? "st-badge--error" : rolled ? "st-badge--queued" : "st-badge--generating") : t.state === "error" ? "st-badge--error" : "";
  const summary = agentSummary(t);
  const result = t.state === "running" ? "" : agentResultText(t);
  return `<details class="st-collapse tool-call agent-tool" data-tool="${k}" data-state="${esc(t.state)}"${t.open ? " open" : ""}>` +
    `<summary>${icon("tool", "st-icon st-icon--sm")}<span class="tool-call__name">${esc(agentToolName(t.name))}</span>` +
    (summary ? `<span class="tool-call__preview muted">${esc(summary)}</span>` : "") +
    `<span class="tool-call__preview">${esc(result)}</span>` +
    `<span class="st-badge ${cls}">${esc(rolled && !fatal ? "已回退" : stateLabel)}</span>${t.ms != null ? `<span class="muted small">${fmt(t.ms / 1000, 1)} s</span>` : ""}` +
    `${icon("chevron", "st-icon st-icon--sm st-chev")}</summary>` +
    `<div class="st-collapse__body">` +
    `<div class="tool-call__label">${esc(tr("tool.arguments", "Arguments"))}</div><pre class="tool-call__pre">${esc(JSON.stringify(t.arguments || {}, null, 2))}</pre>` +
    agentReportHtml(t) +
    (t.error ? `<div class="agent-error">${esc(t.error)}</div>` : "") +
    `</div></details>`;
}
