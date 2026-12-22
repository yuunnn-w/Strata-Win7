// Agent tuning: tool declarations, the base prompt, tool cards and the executor.
// Everything runs against strata-server's /api/agent/*; this file never touches a config file.
"use strict";

// The `changes` schema is generated from /api/agent/schema (all whitelisted paths), so a wrong key or type is
// rejected while the model decodes instead of after a round trip.
const AGENT_TOOLS = [
  {
    name: "get_system_status",
    method: "GET", path: "/api/agent/status",
    description: "返回本机状态：显存/内存占用、引擎状态与关键指标（ctx、专家驻留、空闲显存）。",
    schema: {type: "object", properties: {}, additionalProperties: false},
  },
  {
    name: "get_engine_config",
    method: "GET", path: "/api/agent/config",
    description: "返回配置文件全文、全部可调项的当前值、hash 与 last_good_exists。",
    schema: {type: "object", properties: {}, additionalProperties: false},
  },
  {
    name: "get_config_schema",
    method: "GET", path: "/api/agent/schema",
    description: "查可调参数的说明与取值范围。省略 q 返回全部可调项简表；传 q（如 spec、kv、cache、会话、env.STRATA）返回匹配项的完整中文说明与注意事项。记不清参数名、范围或含义时先查它。",
    schema: {type: "object", properties: {
      q: {type: "string", description: "可选过滤词：匹配 path 或中文说明的子串，例如 spec、kv_resident、env.STRATA。"},
    }, additionalProperties: false},
  },
  {
    name: "get_recent_performance",
    method: "GET", path: "/api/agent/performance",
    description: "返回最近 12 次请求的预填充/解码耗时与累计均值。",
    schema: {type: "object", properties: {}, additionalProperties: false},
  },
  {
    name: "get_engine_log",
    method: "GET", path: "/api/agent/log",
    description: "返回引擎日志末尾 N 行（默认 120，最多 500），用于诊断启动失败。",
    schema: {type: "object", properties: {max_lines: {type: "integer", minimum: 1, maximum: 500, description: "行数，默认 120。"}}, additionalProperties: false},
  },
  {
    name: "preview_config_changes",
    method: "POST", path: "/api/agent/preview", changes: true,
    description: "预演一次配置修改：返回逐行 diff、逐项校验错误与将要启动的引擎参数；不写文件、不重启。",
  },
  {
    name: "apply_config_and_restart",
    method: "POST", path: "/api/agent/apply", changes: true, expectedHash: true,
    description: "写入配置、重启引擎并做健康检查（READY + 1 token 冒烟）；失败时自动恢复修改前的配置并重启。通常 <60 秒，上限 10 分钟。",
  },
  {
    name: "rollback_config",
    method: "POST", path: "/api/agent/rollback",
    description: "恢复最近一次成功 apply 之前的配置并重启；没有备份时用 last-good。",
    schema: {type: "object", properties: {}, additionalProperties: false},
  },
  {
    name: "restart_engine",
    method: "POST", path: "/api/agent/restart",
    description: "不修改配置，重启引擎并等待健康检查通过（上限 300 秒）。",
    schema: {type: "object", properties: {}, additionalProperties: false},
  },
  {
    name: "run_benchmark",
    method: "POST", path: "/api/agent/benchmark",
    description: "用固定 prompt 测速：第 1 次为预热、不计入均值；返回逐次与平均解码速度。",
    schema: {type: "object", properties: {
      prompt: {type: "string", description: "测速提示词；与基线对比时必须相同，不确定就省略。"},
      max_output_tokens: {type: "integer", minimum: 1, maximum: 1024, description: "生成 token 数，默认 128。"},
      runs: {type: "integer", minimum: 1, maximum: 5, description: "计分次数，默认 2（另有 1 次预热）。"},
    }, additionalProperties: false},
    body: (a) => ({prompt: a.prompt, max_output_tokens: a.max_output_tokens || a.max_tokens || 128, runs: a.runs || 2}),
  },
];

// Writes touch the config file and restart the engine: they are not cancelled by Stop and are
// never sent with an abort signal (a cancelled apply used to leave the engine half-restarted).
const AGENT_WRITE_TOOLS = ["apply_config_and_restart", "rollback_config", "restart_engine"];
const AGENT_ABORTED_RESULT = "已中止，未执行";

const AGENT_TOOL_NAMES_EN = {
  get_system_status: "System status",
  get_engine_config: "Read engine config",
  get_config_schema: "Config schema",
  get_recent_performance: "Recent performance",
  get_engine_log: "Read engine log",
  preview_config_changes: "Preview config changes",
  apply_config_and_restart: "Apply config and restart",
  rollback_config: "Undo last change",
  restart_engine: "Restart engine",
  run_benchmark: "Run benchmark",
};

function agentToolName(name) {
  return tr(`agent.${name}`, AGENT_TOOL_NAMES_EN[name] || name);
}

function agentToolReadOnly(name) {
  const t = AGENT_TOOLS.find((x) => x.name === name);
  return !!t && t.method === "GET";
}

function agentToolDecl(t, schemaEntries) {
  const parameters = t.changes ? agentChangesSchema(schemaEntries, !!t.expectedHash) : t.schema;
  return {type: "function", function: {name: t.name, description: t.description, parameters}};
}

function agentToolDecls(schemaEntries) {
  return AGENT_TOOLS.map((t) => agentToolDecl(t, schemaEntries));
}

function agentChangesSchema(schemaEntries, withHash) {
  const paths = (schemaEntries || []).map((e) => e.path).filter(Boolean);
  const path = {type: "string", description: "可调项的 path，例如 engine.spec。"};
  if (paths.length) path.enum = paths;
  const properties = {
    changes: {
      type: "array", minItems: 1, maxItems: 3,
      description: "要修改的配置项，一次 1–2 项；范围见 get_config_schema。",
      items: {
        type: "object",
        properties: {
          path,
          value: {anyOf: [{type: "number"}, {type: "string"}, {type: "boolean"}], description: "新值：数字、布尔或枚举字符串；可 auto 的项传 \"auto\"；engine.env.* 必须传字符串（如 \"0\"）。"},
        },
        required: ["path", "value"], additionalProperties: false,
      },
    },
  };
  if (withHash) properties.expected_hash = {type: "string", description: "get_engine_config 返回的 hash，防止与其他页面互相覆盖。"};
  return {type: "object", properties, required: ["changes"], additionalProperties: false};
}

function agentRangeShort(e, isEnv) {
  const k = e.kind || {};
  if (Array.isArray(k.enum)) return k.enum.map((v) => (isEnv ? JSON.stringify(v) : String(v))).join("|");
  if (k.minimum != null && k.maximum != null) return `${k.minimum}..${k.maximum}` + (k.anyOf ? "|auto" : "");
  if (k.type === "boolean") return "bool";
  return "";
}

function agentMetaStr(v, isEnv) {
  if (v === undefined || v === null) return "";
  if (isEnv) return JSON.stringify(String(v));
  return String(v);
}

function agentGroupOf(e) {
  const k = e.key || "";
  if (k.startsWith("env.")) return "引擎环境变量（值必须写字符串）";
  if (e.section === "vision" || k === "vision") return "视觉";
  if (/^(spec|draft|mtp|suffix|lookup)/.test(k)) return "投机解码与草稿";
  if (/^(kv|max_context|vram|ram_keep|parallel)/.test(k)) return "KV、上下文与显存";
  if (/^(expert|ple_io|pcie|cpu_experts|adapt|pool|host_core)/.test(k)) return "专家缓存、内存与 CPU";
  if (/^prefill/.test(k)) return "预填充";
  return "会话缓存与提示词缓存";
}

function agentBasePrompt(schemaEntries, status) {
  const values = (status && status.config && status.config.values) || {};
  const profile = (status && status.config && status.config.path) || "strata.toml";
  const info = (status && status.engine && status.engine.info) || {};
  const groups = [];
  const seen = new Map();
  for (const e of schemaEntries) {
    const g = agentGroupOf(e);
    if (!seen.has(g)) { seen.set(g, []); groups.push(g); }
    const isEnv = (e.key || "").startsWith("env.");
    const meta = [];
    const r = agentRangeShort(e, isEnv);
    if (r) meta.push(r);
    if (e.default !== undefined && e.default !== null) meta.push("默认" + agentMetaStr(e.default, isEnv));
    if (values[e.path] !== undefined && values[e.path] !== null) meta.push("当前" + agentMetaStr(values[e.path], isEnv));
    seen.get(g).push(`- ${e.path}(${meta.join(",")})：${e.brief || e.zh}`);
  }
  const body = groups.map((g) => `【${g}】\n` + seen.get(g).join("\n")).join("\n");
  return `你是本机 Strata 推理服务器的调参助手。目标：在显存/内存预算内提升解码速度与长上下文表现。

当前：配置 ${profile}；引擎 ${info.engine || "?"}；上下文 ${info.context || "?"}；KV ${info.kv || "?"}；专家 ${info.expert_slots || "?"}/${info.experts || "?"}；显存空闲 ${info.vram_free_mib || "?"} MiB。

可调参数总表（path(取值,默认,当前)：简义；完整解释和注意事项用 get_config_schema 传 q 查询）：
${body}

参数约定：
1. path 对应引擎 --参数（_ 换 -）。engine.env.* 是引擎环境变量，值必须是字符串（如 "0"、"1"、"026"）。bool 项 true=开启、false=关闭。
2. 常用抓手：显存紧先看 engine.expert_cache、engine.kv_resident（kv_grow 仅 kv_resident=0 时生效）；12g 可微调 engine.vram_reserve_mib（6g/8g 默认不写它以保持小卡自适应）；长会话交替慢看 conversation_cache_*；DFlash2 速度调 draft_conf、spec（小缓存档用 4，12g 用 8）；CPU/PCIe 分担调 cpu_experts、pcie_frac。

工作规则：
1. 只在用户问性能、显存或调参时先调 get_system_status；其他问题直接回答。
2. 一次改 1 项（最多 2 项），用 changes: [{"path": "...", "value": ...}]；先 preview_config_changes，再 apply_config_and_restart。
3. apply 时把 get_engine_config 的 hash 作为 expected_hash；返回 stale_config 就先重读配置再改。
4. 改完用 run_benchmark（runs=2，第一次为预热、不计入均值）对比；无提升或更差就用 rollback_config 并说明。
5. 引擎生效值与配置请求值可能不同（例如 suffix / lookup 草稿开启时验证窗口会加宽）。以 apply / get_engine_config 返回的引擎信息为准判断是否生效，不要为抵消它再加减同一值。
6. 只读工具（get_*）可以在同一轮一起调用；有写操作时一次只做一件事。
7. 每次修改向用户说明：改动（旧值→新值）、重启是否成功（耗时）、测速对比。
8. 重启失败会自动回退；读返回的 engine_log 解释原因（如显存不足）并给建议。
9. 模型路径、端口、密钥不在白名单（工具会拒绝）；不要关闭视觉，除非用户明确要求。
10. 不要编造数字：所有性能结论来自工具返回值。`;
}

// ---------------------------------------------------------------------------
// Execution
// ---------------------------------------------------------------------------

// Tool loop bound per user turn (K-2: the model gets one final tool-free round at the limit).
const AGENT_MAX_ROUNDS = 100;

// Small models send arguments as a JSON string; a parse failure is reported to the model instead
// of being executed as `{}` (which used to surface as an unrelated server error).
function agentParseArguments(raw) {
  if (raw == null || raw === "") return {ok: true, args: {}};
  if (typeof raw === "object") return Array.isArray(raw) ? {ok: false, error: "参数必须是 JSON 对象", received: ""} : {ok: true, args: raw};
  const text = String(raw);
  if (!text.trim()) return {ok: true, args: {}};
  try {
    const value = JSON.parse(text);
    if (!value || typeof value !== "object" || Array.isArray(value)) return {ok: false, error: "参数必须是 JSON 对象", received: text.slice(0, 200)};
    return {ok: true, args: value};
  } catch (e) {
    return {ok: false, error: `参数不是合法 JSON（${e.message}）`, received: text.slice(0, 200)};
  }
}

// `changes: [{path, value}]` is what the schema declares; the older `set: {"engine.spec": 6}` is
// still accepted, including when it arrives as a double-encoded JSON string.
function agentChangesArg(a) {
  const out = [];
  let raw = a.changes;
  if (typeof raw === "string") {
    try { raw = JSON.parse(raw); } catch (e) { return {ok: false, error: "changes 不是合法 JSON"}; }
  }
  if (Array.isArray(raw)) {
    for (const item of raw) {
      if (!item || typeof item !== "object" || typeof item.path !== "string" || item.value === undefined) {
        return {ok: false, error: "changes 的每一项都要有 path 与 value"};
      }
      out.push({path: item.path, value: item.value});
    }
  } else if (raw && typeof raw === "object") {
    for (const [path, value] of Object.entries(raw)) out.push({path, value});
  }
  if (!out.length && a.set != null) {
    let set = a.set;
    if (typeof set === "string") {
      try { set = JSON.parse(set); } catch (e) { return {ok: false, error: "set 不是合法 JSON"}; }
    }
    if (set && typeof set === "object" && !Array.isArray(set)) {
      for (const [path, value] of Object.entries(set)) out.push({path, value});
    }
  }
  if (!out.length) return {ok: false, error: "缺少 changes：给出 [{\"path\": \"engine.spec\", \"value\": 6}]"};
  if (out.length > 3) return {ok: false, error: "一次最多改 3 项，建议 1–2 项"};
  return {ok: true, changes: out};
}

const AGENT_TIMEOUTS = {
  default: 20000,
  preview_config_changes: 20000,
  run_benchmark: 240000,
  apply_config_and_restart: 660000,
  rollback_config: 660000,
  restart_engine: 660000,
};

async function runAgentTool(call, headersFn, signal) {
  const decl = AGENT_TOOLS.find((t) => t.name === call.name);
  if (!decl) return {ok: false, error: `未知工具: ${call.name}`};
  const args = call.arguments || {};
  let url = decl.path;
  let body = null;
  if (decl.changes) {
    const parsed = agentChangesArg(args);
    if (!parsed.ok) return {ok: false, report: {ok: false, code: "invalid_arguments", error: parsed.error}};
    body = {changes: parsed.changes};
    if (decl.expectedHash && typeof args.expected_hash === "string") body.expected_hash = args.expected_hash;
  } else if (decl.method === "POST") {
    body = decl.body ? decl.body(args) : {};
  }
  if (call.name === "get_engine_log") {
    const n = Math.max(1, Math.min(500, Math.round(+args.max_lines || +args.lines || 120)));
    url += `?${new URLSearchParams({max_lines: String(n)})}`;
  }
  if (call.name === "get_config_schema" && typeof args.q === "string" && args.q.trim()) {
    url += `?q=${encodeURIComponent(args.q.trim())}`;
  }
  // A hung fetch would leave the card spinning forever; combine the caller's signal with a timer.
  const ctl = new AbortController();
  let timedOut = false;
  const timer = setTimeout(() => { timedOut = true; ctl.abort(); }, AGENT_TIMEOUTS[call.name] || AGENT_TIMEOUTS.default);
  if (signal) {
    if (signal.aborted) ctl.abort();
    else signal.addEventListener("abort", () => ctl.abort(), {once: true});
  }
  const init = {method: decl.method, headers: headersFn(true), signal: ctl.signal};
  if (body) init.body = JSON.stringify(body);
  const started = performance.now();
  try {
    const r = await fetch(url, init);
    const text = await r.text();
    let data;
    try { data = JSON.parse(text); } catch (e) { data = {ok: false, error: text.slice(0, 500)}; }
    return {ok: r.ok && data.ok !== false, status: r.status, report: data, ms: performance.now() - started};
  } catch (e) {
    const aborted = e && (e.name === "AbortError" || (signal && signal.aborted)) && !timedOut;
    return {ok: false, error: aborted ? tr("agent.r.aborted", "Aborted") : timedOut ? tr("agent.r.timeout", "Timed out") : String(e), ms: performance.now() - started};
  } finally {
    clearTimeout(timer);
  }
}

// Model-facing tool text: compact plain lines instead of verbose JSON. get_config_schema returns
// the whole menu in brief lines (no q) or full zh/note explanations for filtered matches (q set),
// so expanding the whitelist never gets its middle entries truncated away. The card keeps t.report.
const AGENT_MODEL_BUDGET = {
  get_system_status: 1800,
  get_engine_config: 10000,
  get_config_schema: 24000,
  get_recent_performance: 3000,
  get_engine_log: 6000,
};

function agentSchemaModelText(report) {
  const entries = Array.isArray(report.entries) ? report.entries : [];
  const query = report.query != null && String(report.query).trim() !== "";
  const total = report.total != null ? report.total : entries.length;
  if (!query) {
    const lines = [`可调参数共 ${total} 项（简表：path(取值,默认,当前)：简义）。查完整说明传 q，例如 q="draft_conf" 或 q="kv"。`];
    for (const e of entries) {
      const isEnv = e.path && e.path.startsWith("engine.env.");
      const meta = [];
      const r = agentRangeShort(e, isEnv);
      if (r) meta.push(r);
      if (e.default !== undefined && e.default !== null) meta.push("默认" + agentMetaStr(e.default, isEnv));
      if (e.current !== undefined && e.current !== null) meta.push("当前" + agentMetaStr(e.current, isEnv));
      lines.push(`- ${e.path}(${meta.join(",")})：${e.brief || ""}`);
    }
    return lines.join("\n");
  }
  const lines = [`匹配 "${report.query}" 的参数 ${entries.length} 项（详细说明）：`];
  for (const e of entries) {
    const isEnv = e.path && e.path.startsWith("engine.env.");
    const r = agentRangeShort(e, isEnv);
    const cur = e.current === undefined || e.current === null ? "未在文件中设置（用默认）" : agentMetaStr(e.current, isEnv);
    const def = e.default === undefined || e.default === null ? "—" : agentMetaStr(e.default, isEnv);
    lines.push(`- ${e.path}${r ? ` [${r}]` : ""} 默认=${def} 当前=${cur}\n  ${e.zh || e.brief || ""}${e.note ? `\n  注意：${e.note}` : ""}`);
  }
  if (!entries.length) lines.push("没有匹配项；换个关键词（如参数英文 key 或中文名词）再试。");
  return lines.join("\n");
}

function agentConfigModelText(r) {
  const vals = r.values && typeof r.values === "object" ? r.values : {};
  const kv = Object.keys(vals).sort().map((k) => `${k}=${vals[k] === null ? "null" : String(vals[k])}`).join(", ");
  return [
    `配置文件: ${r.path || r.config_path || ""}  hash: ${r.hash || ""}  last_good_exists: ${!!r.last_good_exists}`,
    `当前可调值（未列出的用引擎默认）: ${kv || "（无）"}`,
    "配置文件全文:",
    String(r.text || ""),
  ].join("\n");
}

function agentResultForModel(t) {
  const r = t.report;
  if (t.name === "get_config_schema" && r && Array.isArray(r.entries)) return agentSchemaModelText(r).slice(0, AGENT_MODEL_BUDGET.get_config_schema);
  if (t.name === "get_engine_config" && r && typeof r.text === "string") {
    return agentConfigModelText(r).slice(0, AGENT_MODEL_BUDGET.get_engine_config);
  }
  const text = typeof t.result === "string" ? t.result : (r !== undefined ? JSON.stringify(r) : "");
  const budget = AGENT_MODEL_BUDGET[t.name] ?? 5000;
  if (text.length <= budget) return text;
  const head = Math.min(1500, Math.floor(budget / 3));
  const tail = budget - head;
  return `${text.slice(0, head)}\n…[省略 ${text.length - head - tail} 字符]…\n${text.slice(-tail)}`;
}

// ---------------------------------------------------------------------------
// Cards
// ---------------------------------------------------------------------------

function agentSummary(t) {
  const a = t.arguments || {};
  const changes = a.changes || a.set;
  if (Array.isArray(changes)) return changes.map((c) => `${c.path}=${c.value}`).join(", ");
  if (changes && typeof changes === "object") return Object.entries(changes).map(([k, v]) => `${k}=${JSON.stringify(v)}`).join(", ");
  if (t.name === "run_benchmark") return `runs=${a.runs || 2}, max_output_tokens=${a.max_output_tokens || a.max_tokens || 128}`;
  if (t.name === "get_engine_log") return `max_lines=${a.max_lines || a.lines || 120}`;
  return "";
}

function agentDiffHtml(diff) {
  if (!diff || !diff.length) return `<div class="muted small">${esc(tr("agent.card.noChange", "（配置无变化）"))}</div>`;
  return `<pre class="agent-diff">${diff.map((d) =>
    `<span class="agent-diff-${d.kind}">${d.kind === "add" ? "+" : "-"} ${esc(d.text)}</span>`).join("\n")}</pre>`;
}

const AGENT_BENCH_COLS = ["agent.bench.run", "agent.bench.out", "agent.bench.decode", "agent.bench.promptMs", "agent.bench.decodeMs"];
const AGENT_BENCH_EN = ["Run", "Output tokens", "Decode tok/s", "Prefill ms", "Decode ms"];

function agentReportHtml(t) {
  const r = t.report || {};
  let html = "";
  if (r.error) html += `<div class="agent-error">${esc(typeof r.error === "string" ? r.error : JSON.stringify(r.error))}</div>`;
  if (r.rollback_error) html += `<div class="agent-error">${esc(tr("agent.card.rollbackFailed", "回退也失败：{msg}", {msg: r.rollback_error}))}</div>`;
  if (r.diff) html += agentDiffHtml(r.diff);
  if (r.ok && t.name === "preview_config_changes") {
    if (r.engine_argv) html += `<details class="agent-log"><summary>${esc(tr("agent.card.argv", "引擎参数"))}</summary><pre>${esc(r.engine_argv.join(" "))}</pre></details>`;
    if (r.base_hash) html += `<div class="muted small">hash: ${esc(String(r.base_hash))}</div>`;
  }
  if (r.text && t.name === "get_engine_config") html += `<details class="agent-log"><summary>${esc(tr("agent.card.configText", "配置文件全文"))}</summary><pre>${esc(r.text)}</pre></details>`;
  if (Array.isArray(r.lines) && t.name === "get_engine_log") html += `<pre class="tool-call__pre agent-log-pre">${esc(r.lines.join("\n"))}</pre>`;
  if (Array.isArray(r.entries) && t.name === "get_config_schema") {
    html += `<table class="agent-table"><tr><th>path</th><th>${esc(tr("agent.card.current", "当前值"))}</th><th>${esc(tr("agent.card.brief", "说明"))}</th></tr>` +
      r.entries.map((e) => `<tr><td>${esc(e.path)}</td><td>${esc(e.current === undefined || e.current === null ? "—" : String(e.current))}</td><td>${esc(e.brief || e.zh || "")}</td></tr>`).join("") +
      `</table>`;
  }
  if (t.name === "get_system_status" && r.engine) {
    const info = r.engine.info || {};
    html += `<table class="agent-table"><tr><td>${esc(tr("agent.card.engine", "引擎"))}</td><td>${esc(String(r.engine.state))}</td></tr>` +
      `<tr><td>context</td><td>${esc(String(info.context || "—"))}</td></tr>` +
      `<tr><td>experts</td><td>${esc(`${info.expert_slots || "?"}/${info.experts || "?"}`)}</td></tr>` +
      `<tr><td>vram_free</td><td>${esc(`${info.vram_free_mib || "?"} MiB`)}</td></tr></table>`;
  }
  if (Array.isArray(r.runs)) {
    const cols = AGENT_BENCH_COLS.map((k, i) => `<th>${esc(tr(k, AGENT_BENCH_EN[i]))}</th>`).join("");
    html += `<table class="agent-table"><tr>${cols}</tr>` +
      r.runs.map((run) => {
        const rec = run.record || {};
        return `<tr><td>${run.run}</td><td>${run.usage ? run.usage.completion_tokens : "?"}</td>` +
          `<td>${rec.decode_tok_s != null ? fmt(rec.decode_tok_s, 1) : "—"}</td>` +
          `<td>${rec.prompt_ms != null ? fmt(rec.prompt_ms, 0) : "—"}</td><td>${rec.decode_ms != null ? fmt(rec.decode_ms, 0) : "—"}</td></tr>`;
      }).join("") + `</table><div class="small">${esc(tr("agent.bench.mean", "平均解码"))}：<strong>${fmt(r.mean_decode_tok_s || 0, 1)} tok/s</strong>` +
      (r.warmup && r.warmup.record && r.warmup.record.decode_tok_s != null
        ? esc(tr("agent.bench.warmup", "（预热 {v} tok/s，不计入）", {v: fmt(r.warmup.record.decode_tok_s, 1)})) : "") +
      (r.failed_run && r.failed_run.run ? ` · ${esc(tr("agent.bench.failed", "第 {n} 次失败", {n: r.failed_run.run}))}` : "") + `</div>`;
  }
  if (r.engine_log && r.engine_log.length) {
    html += `<details class="agent-log"><summary>${esc(tr("agent.card.logTail", "引擎日志（最后 {n} 行）", {n: r.engine_log.length}))}</summary><pre>${esc(r.engine_log.join("\n"))}</pre></details>`;
  }
  if (r.note) html += `<div class="muted small">${esc(r.note)}</div>`;
  return html;
}

function agentResultText(t) {
  const r = t.report || {};
  if (t.state === "running") return "";
  if (t.result === AGENT_ABORTED_RESULT) return tr("agent.r.abortedResult", "已中止，未执行");
  if (t.name === "apply_config_and_restart") {
    if (r.applied) return tr("agent.r.applied", "已应用并重启成功");
    if (r.unchanged) return tr("agent.r.unchanged", "配置无变化，未重启");
    if (r.fatal) return tr("agent.r.fatal", "新配置启动失败，回退也失败（配置已恢复原文件）");
    if (r.rolled_back) return tr("agent.r.rolledBack", "新配置启动失败，已自动回退并重启成功");
    return tr("agent.r.notApplied", "未应用");
  }
  if (t.name === "rollback_config") return r.unchanged ? tr("agent.r.rollbackUnchanged", "当前配置与上次一致，无需回退") : r.ok ? tr("agent.r.rollbackOk", "已回退并重启成功") : tr("agent.r.rollbackFail", "回退失败");
  if (t.name === "restart_engine") return r.ok ? tr("agent.r.restartOk", "重启成功") : tr("agent.r.restartFail", "重启失败");
  if (t.name === "preview_config_changes") return r.ok ? tr("agent.r.previewOk", "预览通过（未写文件）") : tr("agent.r.previewFail", "预览未通过");
  if (t.name === "run_benchmark") {
    const failed = r.failed_run && r.failed_run.run ? ` · ${tr("agent.bench.failed", "第 {n} 次失败", {n: r.failed_run.run})}` : "";
    return tr("agent.r.avg", "平均 {v} tok/s", {v: fmt(r.mean_decode_tok_s || 0, 1)}) + failed;
  }
  if (t.name === "get_system_status") {
    const info = (r.engine && r.engine.info) || {};
    return tr("agent.r.status", "空闲显存 {vram} MiB · 专家 {slots}/{experts}", {vram: info.vram_free_mib || "?", slots: info.expert_slots || "?", experts: info.experts || "?"});
  }
  if (t.name === "get_recent_performance") {
    const totals = r.totals || {};
    return tr("agent.r.perf", "累计请求 {req} · 输出 {out} tokens", {req: totals.requests || 0, out: totals.output_tokens || 0});
  }
  if (t.name === "get_config_schema") return tr("agent.r.schema", "{n} 个可调项", {n: (r.entries || []).length});
  if (t.name === "get_engine_config") return r.path || "";
  if (t.name === "get_engine_log") return tr("agent.r.log", "{n} 行日志", {n: (r.lines || []).length});
  if (r.code === "invalid_arguments") return tr("agent.r.badArgs", "参数错误");
  return (t.state === "done" || t.ok) ? tr("agent.st.done", "完成") : t.state === "error" ? tr("agent.st.error", "失败") : t.state;
}

function agentToolHtml(t, k) {
  const fatal = t.report && t.report.fatal === true;
  const rolled = t.report && t.report.rolled_back === true && !fatal;
  const stateLabel = t.state === "running" ? tr("agent.st.running", "执行中") : rolled ? tr("agent.st.rolled", "已回退") :
    t.state === "done" ? tr("agent.st.done", "完成") : tr("agent.st.error", "失败");
  const cls = t.state === "running" ? "st-badge--reading" : fatal || (t.state === "error" && !rolled) ? "st-badge--error" :
    rolled ? "st-badge--queued" : "st-badge--generating";
  const summary = agentSummary(t);
  const result = agentResultText(t);
  return `<details class="st-collapse tool-call agent-tool" data-tool="${k}" data-state="${esc(t.state)}"${t.open ? " open" : ""}>` +
    `<summary>${icon("tool", "st-icon st-icon--sm")}<span class="tool-call__name">${esc(agentToolName(t.name))}</span>` +
    (summary ? `<span class="tool-call__preview muted agent-tool__args">${esc(summary)}</span>` : "") +
    `<span class="tool-call__preview agent-tool__result">${esc(result)}</span>` +
    `<span class="st-badge ${cls}">${esc(stateLabel)}</span>${t.ms != null && t.state !== "running" ? `<span class="muted small">${fmt(t.ms / 1000, 1)} s</span>` : ""}` +
    `${icon("chevron", "st-icon st-icon--sm st-chev")}</summary>` +
    `<div class="st-collapse__body">` +
    `<div class="tool-call__label">${esc(tr("tool.arguments", "Arguments"))}</div><pre class="tool-call__pre">${esc(JSON.stringify(t.arguments || {}, null, 2))}</pre>` +
    agentReportHtml(t) +
    (t.error && !(t.report && t.report.error) ? `<div class="agent-error">${esc(t.error)}</div>` : "") +
    `</div></details>`;
}

// Consecutive tool calls with no answer text between them (the usual agent turn) share one
// collapsible block instead of stacking a card per call.
function agentFmtDuration(ms) {
  if (!(ms > 0)) return "";
  if (ms < 60000) return `${fmt(ms / 1000, 1)} s`;
  return `${Math.floor(ms / 60000)} m ${Math.round((ms % 60000) / 1000)} s`;
}

// Consecutive tool calls with no answer text between them share one collapsible block.
// While the turn is live and this is the trailing group it stays open; once the model writes
// text after it (or the turn settles) it folds to its one-line summary, like an activity run.
function agentGroupHtml(group, firstIndex, liveTail = false) {
  const running = group.some((t) => t.state === "running");
  const rolled = group.some((t) => t.report && t.report.rolled_back && !t.report.fatal);
  const fatal = group.some((t) => t.report && t.report.fatal);
  const errors = group.filter((t) => t.state === "error" && !(t.report && t.report.rolled_back) && !(t.report && t.report.fatal)).length;
  const open = group[0].groupOpen !== undefined ? !!group[0].groupOpen : (running || liveTail);
  const names = [...new Set(group.map((t) => agentToolName(t.name)))].join("、");
  const badge = fatal ? ["st-badge--error", tr("agent.st.fatal", "失败")]
    : rolled ? ["st-badge--queued", tr("agent.st.rolled", "已回退")]
    : running ? ["st-badge--reading", tr("agent.st.running", "执行中")]
    : errors ? ["st-badge--error", tr("agent.st.someFailed", "{n} 个失败", {n: errors})]
    : ["st-badge--generating", tr("agent.st.done", "完成")];
  const dataState = fatal || errors ? "error" : running ? "running" : "done";
  const started = group[0].startedAt || 0;
  let time = "";
  if (running) {
    time = started ? `<span class="muted small agent-elapsed" data-start="${started}">${esc(agentFmtDuration(performance.now() - started))}</span>` : "";
  } else if (started && group.every((t) => t.finishedAt)) {
    const total = Math.max(...group.map((t) => t.finishedAt)) - started;
    time = `<span class="muted small">${esc(agentFmtDuration(total))}</span>`;
  }
  return `<details class="st-collapse tool-call agent-group" data-group="${firstIndex}" data-state="${dataState}"${open ? " open" : ""}>` +
    `<summary>${icon("tool", "st-icon st-icon--sm")}<span class="tool-call__name">${esc(tr("agent.group.title", "工具调用 ×{n}", {n: group.length}))}</span>` +
    `<span class="tool-call__preview muted">${esc(names)}</span>` +
    `<span class="st-badge ${badge[0]}">${esc(badge[1])}</span>${time}${icon("chevron", "st-icon st-icon--sm st-chev")}</summary>` +
    `<div class="st-collapse__body agent-group__body">${group.map((t, i) => agentToolHtml(t, firstIndex + i)).join("")}</div></details>`;
}
