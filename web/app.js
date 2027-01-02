// serve/web/app.js - the Strata web app: Chat, Monitor, About. No framework, no network beyond this server.
// The Monitor tab rebuilds PR #22's dashboard idea (code-martin) on the server's own /metrics.
"use strict";

const $ = (id) => document.getElementById(id);
const SPRITE = "web/sprite.svg";
const icon = (name, cls = "st-icon") => `<svg class="${cls}" aria-hidden="true"><use href="${SPRITE}#i-${name}"/></svg>`;
const esc = (s) => String(s).replace(/[&<>"']/g, (c) => ({"&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;"}[c]));
const fmt = (n, d = 0) => (n == null || Number.isNaN(n) ? "–" : Number(n).toLocaleString(undefined, {maximumFractionDigits: d, minimumFractionDigits: d}));
const kfmt = (n) => (n == null ? "–" : n >= 1000 ? `${fmt(n / 1000, n >= 10000 ? 0 : 1)}k` : fmt(n));
// a context size: 32768 -> "32K" (powers of two), else like kfmt
const ctxfmt = (n) => (n && n % 1024 === 0 ? `${fmt(n / 1024)}K` : kfmt(n));
const gb = (b, d = 1) => (b == null ? "–" : fmt(b / 1073741824, d));   // memory: binary GB, as Windows shows it

const store = {
  get(k, d) { try { const v = localStorage.getItem("strata." + k); return v === null ? d : JSON.parse(v); } catch (e) { return d; } },
  set(k, v) { try { localStorage.setItem("strata." + k, JSON.stringify(v)); return true; } catch (e) { return false; } },
};
const DEFAULT_LANG = "zh";                   // About > Settings keeps the reader's choice

// ------------------------------------------------------------------ toasts
function toast(kind, title, text = "", ms = 3500, action = null) {
  const names = {info: "info", success: "check", warn: "warning", error: "error"};
  const el = document.createElement("div");
  el.className = `st-toast st-toast--${kind}`;
  el.innerHTML = `${icon(names[kind] || "info")}<div><div class="st-toast__title"></div><div class="t-text"></div></div>`;
  el.querySelector(".st-toast__title").textContent = title;
  el.querySelector(".t-text").textContent = text;
  if (action) {
    const b = document.createElement("button");
    b.className = "st-btn st-btn--secondary";
    b.style.height = "32px";
    b.style.marginLeft = "auto";
    b.textContent = action.label;
    b.onclick = () => { action.run(); el.remove(); };
    el.appendChild(b);
  }
  $("toasts").appendChild(el);
  setTimeout(() => el.remove(), ms);
}

async function copyText(text, btn) {
  try {
    await navigator.clipboard.writeText(text);
  } catch (e) {                                   // http on another host: no async clipboard
    const ta = document.createElement("textarea");
    ta.value = text; document.body.appendChild(ta); ta.select(); document.execCommand("copy"); ta.remove();
  }
  if (btn) {
    const use = btn.querySelector("use");
    use.setAttribute("href", `${SPRITE}#i-check`);
    setTimeout(() => use.setAttribute("href", `${SPRITE}#i-copy`), 1500);
  }
  toast("success", tr("toast.copied", "Copied to clipboard"), "", 1800);
}

// ------------------------------------------------------------------ theme and tabs
// the system's theme until the user picks one (only a click is saved)
function setTheme(t, save) {
  document.documentElement.dataset.theme = t;
  if (save) try { localStorage.setItem("strata.theme", t); } catch (e) { /* ignore */ }
  $("theme-icon").setAttribute("href", `${SPRITE}#i-${t === "dark" ? "sun" : "moon"}`);
  $("dark-toggle").setAttribute("aria-checked", String(t === "dark"));
  refreshPreviews();                                  // the preview frames carry the page's colours
}
const flipTheme = () => setTheme(document.documentElement.dataset.theme === "dark" ? "light" : "dark", true);
$("theme-btn").onclick = flipTheme;
$("dark-toggle").onclick = flipTheme;
setTheme(document.documentElement.dataset.theme || "light", false);
matchMedia("(prefers-color-scheme: dark)").addEventListener("change", (e) => {
  let saved = null;
  try { saved = localStorage.getItem("strata.theme"); } catch (err) { /* ignore */ }
  if (!saved) setTheme(e.matches ? "dark" : "light", false);
});

let tab = "chat";
const bootHash = location.hash;                       // the tab asked for in the address, kept for a tab that shows later (Experts)
function showTab(name) {
  tab = ["chat", "images", "monitor", "experts", "about"].includes(name) ? name : "chat";
  if (tab === "experts" && $("tab-btn-experts").hidden) tab = "chat";          // only when the model saves its expert profile (#5723)
  for (const b of document.querySelectorAll(".st-tab")) b.setAttribute("aria-selected", String(b.dataset.tab === tab));
  for (const v of ["chat", "images", "monitor", "experts", "about"]) $(`view-${v}`).hidden = v !== tab;
  if (tab === "experts") StrataExperts.start($("view-experts")); else StrataExperts.stop();
  if (tab === "images") $("img-prompt").focus();
  if (location.hash.slice(1) !== tab) history.replaceState(null, "", tab === "chat" ? location.pathname : `#${tab}`);
  if (tab === "chat") $("input").focus();
  if (tab === "monitor") loadMcp();
  if (tab === "about") loadConfig();
  if (lastMetrics) render(lastMetrics);
}
for (const b of document.querySelectorAll(".st-tab")) b.onclick = () => showTab(b.dataset.tab);
window.addEventListener("hashchange", () => showTab(location.hash.slice(1)));

// ------------------------------------------------------------------ server access
function normalizeApiKey(raw) {
  return String(raw || "")
    .replace(/[\r\n\t]+/g, "")
    .trim()
    .replace(/^bearer\s+/i, "")
    .replace(/^["']+|["']+$/g, "")
    .trim();
}
let apiKey = normalizeApiKey(store.get("apikey", ""));
function headers(json = false) {
  const h = {};
  if (apiKey) h.Authorization = "Bearer " + apiKey;
  if (json) h["Content-Type"] = "application/json";
  return h;
}
$("api-key").value = apiKey;
function saveApiKey(notify = false) {
  apiKey = normalizeApiKey($("api-key").value);      // usable even when browser storage is blocked or full
  if ($("api-key").value !== apiKey) $("api-key").value = apiKey;
  keyWarned = false;
  const saved = store.set("apikey", apiKey);
  if (notify) {
    if (saved) toast("success", tr("toast.apiKeySaved", "API key saved"), tr("toast.apiKeySavedHint", "Kept in this browser only."));
    else toast("warn", tr("toast.apiKeyPageOnly", "API key used for this page only"), tr("toast.apiKeyNoStore", "Browser storage is unavailable. Enter it again after reloading."));
    if (typeof tab !== "undefined" && tab === "about" && typeof loadConfig === "function") loadConfig();
  }
}
$("api-key").oninput = () => saveApiKey();
$("api-key").onchange = () => saveApiKey(true);

let health = {model: "strata", family: null, images: false, max_context: 0};
const healthContext = () => (health.engine && health.engine.context) || health.max_context || 0;
// Qwen4 completed reasoning is part of the assistant turn. Replay it only for an unchanged,
// completed, tool-free reply from this in-memory session, to keep the next prompt on the cache path.
const qwen4CacheReplies = new WeakMap();
function qwen4CacheKey(family, model, effort) {
  return family === "qwen4" && model && ["low", "high", "xhigh"].includes(effort) ? JSON.stringify([model, effort]) : "";
}
function canReplayQwen4Reply(m) {
  const prev = qwen4CacheReplies.get(m);
  const key = qwen4CacheKey(health && health.family, health && health.model, thinkingForFamily(settings.thinking));
  return !!prev && !!key && prev.key === key && prev.text === m.text && prev.reasoning === m.reasoning &&
         !m.stopped && !m.interrupted && !m.error && !m.fromThinking && !(m.tools || []).length;
}
function thinkingForFamily(v, family = health && health.family) {
  const off = v === "none" || v === "no_think" || v === "off";
  const max = v === "max" || v === "xhigh";
  if (family === "hy4") {
    if (off) return "none";
    return max ? "max" : "high";
  }
  if (family === "inkling2") return max ? "high" : (v || "low");     // the model's own levels: none (0), low (0.2), medium (0.7), high (0.9)
  // Qwen4's template and this server take off / low / high / xhigh: the "max" button is xhigh, medium folds into high.
  if (family === "qwen4") return off ? "off" : v === "low" ? "low" : max ? "xhigh" : "high";
  return max ? "high" : (v || "high");
}
// the radio button for a stored effort: xhigh is the "max" button, off is the "none" button
function thinkingRadioValue(v, family = health && health.family) {
  const eff = thinkingForFamily(v, family);
  return eff === "xhigh" ? "max" : eff === "off" ? "none" : eff;
}
const THINKING_LEVELS = {qwen4: ["none", "low", "high", "max"], hy4: ["none", "high", "max"]};
function syncThinkingUI() {
  const fam = health && health.family;
  const levels = THINKING_LEVELS[fam] || null;
  if ($("thinking-field")) $("thinking-field").hidden = false;
  if ($("show-thinking-row")) $("show-thinking-row").hidden = false;
  const seg = $("s-thinking");
  if (seg) {
    seg.classList.toggle("seg--2", !!levels && levels.length === 2);
    seg.classList.toggle("seg--3", !!levels && levels.length === 3);
    for (const b of seg.children) {
      const v = b.dataset.v;
      if (levels) b.hidden = !levels.includes(v);
      else { b.hidden = v === "max"; }
    }
    // A level this family does not offer must not leave no radio checked.
    const cur = thinkingRadioValue(settings.thinking);
    const shown = [...seg.children].filter((b) => !b.hidden);
    const pick = shown.find((b) => b.dataset.v === cur) || shown.find((b) => b.getAttribute("aria-checked") === "true") || shown[0];
    if (pick) for (const b of seg.children) b.setAttribute("aria-checked", String(b === pick));
  }
}
// the texts that depend on what this server offers: the empty chat's line and the attach button's hint
const SUGGESTIONS = [
  {title: "chat.suggest.explain.title", titleText: "Explain a concept",
   text: "chat.suggest.explain.text", textText: "A hard idea, in plain language.",
   prompt: "chat.suggest.explain.prompt", promptText: "Explain how attention works in a large language model, step by step, in plain language."},
  {title: "chat.suggest.code.title", titleText: "Write or review code",
   text: "chat.suggest.code.text", textText: "A function, a fix, or a second pair of eyes.",
   prompt: "chat.suggest.code.prompt", promptText: "Write a Rust function that retries a fallible async call with exponential backoff, and explain the edge cases."},
  {title: "chat.suggest.summarize.title", titleText: "Summarize a document",
   text: "chat.suggest.summarize.text", textText: "Key points and next actions from a file.",
   prompt: "chat.suggest.summarize.prompt", promptText: "Summarize the key points of the text I attach, then list the concrete next actions."},
  {title: "chat.suggest.plan.title", titleText: "Plan a task",
   text: "chat.suggest.plan.text", textText: "Milestones, risks, and the first step.",
   prompt: "chat.suggest.plan.prompt", promptText: "Turn this goal into a concrete plan with milestones, risks, and the first step: "},
];
function renderSuggestions() {
  const box = $("chat-suggestions");
  if (!box) return;
  box.innerHTML = "";
  for (const s of SUGGESTIONS) {
    const b = document.createElement("button");
    b.type = "button";
    b.className = "chat-suggestion";
    const title = document.createElement("strong");
    title.textContent = tr(s.title, s.titleText);
    const text = document.createElement("span");
    text.textContent = tr(s.text, s.textText);
    b.append(title, text);
    b.onclick = () => {
      $("input").value = tr(s.prompt, s.promptText);
      autosize();
      $("input").focus();
    };
    box.appendChild(b);
  }
}
function renderEmptyChat() {
  $("attach-btn").title = health.images ? tr("composer.attachPictures", "Attach a text file or a picture (or drop it here)")
                                        : tr("composer.attach", "Attach a text file (or drop it here). Pictures are not available with this model.");
  $("chat-empty-sub").textContent = tr("chat.emptyModel", "{model} runs on this PC. Nothing leaves it.", {model: health.model});
  const chips = $("chat-empty-chips");
  if (chips) {
    chips.innerHTML = "";
    const add = (label) => { const s = document.createElement("span"); s.textContent = label; chips.appendChild(s); };
    if (healthContext()) add(tr("chat.chip.context", "{n} context", {n: ctxfmt(healthContext())}));
    add(tr("chat.chip.local", "Local inference"));
    if (health.images) add(tr("chat.chip.vision", "Pictures"));
    if (health.thinking) add(tr("chat.chip.thinking", "Thinking"));
  }
  renderSuggestions();
}
async function loadHealth() {
  try {
    const result = await (await fetch("health")).json();
    if (!result || typeof result !== "object" || Array.isArray(result) || result.error) throw new Error("No model information");
    health = result;
    // Inkling-2-Mini: a page that never saved a thinking level starts at the server's own default level (low), not at the Qwen default (high)
    if (health.family === "inkling2" && typeof settings !== "undefined" && !(store.get("sampling", {}) || {}).thinking) settings.thinking = "low";
    renderEmptyChat();
    syncThinkingUI();
    $("tab-btn-images").hidden = !health.image_generation;
    if (location.hash === "#images" && health.image_generation) showTab("images");
    StrataExperts.init({headers, timeStr});
    StrataExperts.probe().then((on) => { $("tab-btn-experts").hidden = !on; if (on && bootHash === "#experts" && tab === "chat") showTab("experts"); fitHeader(); });
  } catch (e) {
    setTimeout(loadHealth, 2000);
  }
}

// ------------------------------------------------------------------ Monitor
// The label text is marked with data-i18n (the nested span keeps the icon), so the cards follow the
// language chosen in About > Settings, whatever order the page loads in.
const METRICS = [
  {key: "model", label: "Model", i18n: "monitor.labelModel", icon: "info", unit: ""},
  {key: "speed", label: "Speed", i18n: "monitor.labelSpeed", icon: "gauge", unit: "t/s", series: "tok_s"},
  // #5484: what the load is (NVML, amdgpu and the Mac report time busy, not compute in use)
  {key: "gpu", label: "GPU load", i18n: "monitor.labelGpu", icon: "gpu", unit: "%", series: "gpu_util", max: 100,
   hint: "Share of the time the GPU had work to do. It does not say how much of its compute is in use.", hintI18n: "monitor.hintGpu"},
  {key: "vram", label: "VRAM", i18n: "monitor.labelVram", icon: "layers", unit: "GB", series: "gpu_mem_used"},
  {key: "temp", label: "GPU temp", i18n: "monitor.labelTemp", icon: "thermometer", unit: "°C", series: "gpu_temp", tone: "warn"},
  {key: "power", label: "Power", i18n: "monitor.labelPower", icon: "bolt", unit: "W", series: "gpu_power"},
  {key: "pcie", label: "PCIe", i18n: "monitor.labelPcie", icon: "link", unit: "", series: "gpu_pcie_rx_mb", tone: "info"},
  {key: "cpu", label: "CPU", i18n: "monitor.labelCpu", icon: "cpu", unit: "%", series: "cpu", max: 100},
];
$("metrics").innerHTML = METRICS.map((m) => `
  <div class="st-card metric-card${m.key === "model" ? " model-card" : ""}"><div class="st-metric">
    <span class="st-metric__label" id="ml-${m.key}"${m.hintI18n ? ` data-i18n-title="${m.hintI18n}"` : ""}${m.hint ? ` title="${esc(m.hint)}"` : ""}>${icon(m.icon, "st-icon st-icon--sm")}<span data-i18n="${m.i18n}">${esc(m.label)}</span></span>
    ${m.key === "speed" ? `<div class="speed-values">
      <div><span class="st-metric__value" id="mv-speed">-</span><span class="st-metric__sub" id="ms-speed">Decode</span><span class="st-metric__sub speed-range" id="sr-speed"></span></div>
      <div class="speed-prefill"><span class="st-metric__value" id="mv-prefill">-</span><span class="st-metric__sub" id="ms-prefill">Prefill</span><span class="st-metric__sub speed-range" id="sr-prefill"></span></div>
    </div>` : m.key === "model" ? `<span class="st-metric__value model-card__name" id="mv-model">–</span>
    <span class="st-metric__sub" id="ms-model"></span>` : `<span class="st-metric__value" id="mv-${m.key}">–</span>
    <span class="st-metric__sub" id="ms-${m.key}"></span>${m.key === "temp" || m.key === "power" ? `<span class="st-metric__sub speed-range" id="sr-${m.key}"></span>` : ""}`}
    ${m.key === "model" ? `<div class="model-card__facts" id="model-facts"></div>` : `<svg class="st-metric__spark" id="sp-${m.key}" viewBox="0 0 100 32" preserveAspectRatio="none"${m.tone ? ` data-tone="${m.tone}"` : ""}>
      <path class="area" fill="currentColor" opacity=".12"/><path class="line" fill="none" stroke="currentColor"
      stroke-width="1.6" stroke-linejoin="round" stroke-linecap="round" vector-effect="non-scaling-stroke"/>
      ${m.key === "speed" ? `<g id="sp-prefill" class="speed-prefill"><path class="area" fill="currentColor" opacity=".12"/>
      <path class="line" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linejoin="round"
      stroke-linecap="round" vector-effect="non-scaling-stroke"/></g>` : ""}</svg>`}</div></div>`).join("");

function spark(id, values, max) {
  const svg = $(id);
  const v = (values || []).map((x) => (x == null ? 0 : x));
  if (v.length < 2) { svg.querySelector(".line").setAttribute("d", ""); svg.querySelector(".area").setAttribute("d", ""); return; }
  const top = Math.max(max || 0, ...v, 1);
  const pts = v.map((x, i) => [(i / (v.length - 1)) * 100, 30 - (x / top) * 26]);
  const line = pts.map((p, i) => `${i ? "L" : "M"}${p[0].toFixed(2)},${p[1].toFixed(2)}`).join("");
  svg.querySelector(".line").setAttribute("d", line);
  svg.querySelector(".area").setAttribute("d", `${line}L100,32L0,32Z`);
}
function setMetric(key, value, unit, sub, why) {
  $(`mv-${key}`).innerHTML = value == null ? "–" : `${esc(value)}${unit ? `<small>${esc(unit)}</small>` : ""}`;
  $(`ms-${key}`).textContent = sub || "";
  // why a card has no reading (the server's gpu_note), on its line and as its tooltip (#5457)
  $(`ms-${key}`).title = why || "";
}

let lastMetrics = null, metricsFailures = 0, keyWarned = false, mcpTick = 0;
let metricsEpoch = 0;
// After Load or Unload returns, a poll that started earlier can still say the opposite. Hold the POST's state until a later
// poll agrees, or until the first poll that started after the POST arrives. (PR #3550 by sakuumomo)
let metricsHold = null;
let reqShowAll = false;   // the Monitor's request table: the last 12, or every one the server keeps (issue #35)
function metricsAgree(live, state) {
  const s = (live && live.state) || "";
  if (state === "unloaded") return s === "unloaded";
  return s !== "" && s !== "unloaded";
}
// #7063: the 401 messages say where the key comes from, in one more sentence
const keyFrom = () => tr("toast.keyFrom", "That is the key the server was started with: --api-key, STRATA_API_KEY, the run config's api_key, or the sk-strata- key that strata launch made when sharing beyond this computer.");
async function poll() {
  const epoch = ++metricsEpoch;
  try {
    const r = await fetch(reqShowAll ? "metrics?requests=all" : "metrics", {headers: headers()});
    if (r.status === 401) {
      setPill("error", tr("pill.keyNeeded", "API key needed"));
      if (!keyWarned) { keyWarned = true; toast("warn", tr("pill.keyNeeded", "API key needed"), tr("toast.keyAbout", "This server needs a key: add it under About > Settings.") + " " + keyFrom(), 12000); }
    } else if (r.ok) {
      const m = await r.json();
      if (metricsHold && epoch <= metricsHold.after && !metricsAgree(m.live, metricsHold.state)) {
        setTimeout(poll, 1000);
        return;
      }
      if (metricsHold && (metricsAgree(m.live, metricsHold.state) || epoch > metricsHold.after)) metricsHold = null;
      lastMetrics = m;
      metricsFailures = 0;
      render(lastMetrics);
    } else {
      throw new Error(`HTTP ${r.status}`);
    }
  } catch (e) {
    if (++metricsFailures === 3) setPill("error", tr("pill.unreachable", "Server not reachable"));
  }
  if (tab === "monitor" && ++mcpTick % 10 === 0) loadMcp();       // server states change rarely: every 10 s
  setTimeout(poll, 1000);
}

function setPill(state, text) {
  $("pill").dataset.state = state === "error" ? "queued" : state;
  $("pill-text").textContent = text;
  // a poll re-sets the sentence every second; refit only when its text changed
  if (text !== lastPillText) { lastPillText = text; fitHeader(); }
}
let lastPillText = null;
// The pill's sentence is the first thing the header row can spare when it runs out of room.
function fitHeader() {
  const header = document.querySelector(".st-header");
  if (!header) return;
  header.classList.remove("st-header--clip");
  if (header.scrollWidth > header.clientWidth) header.classList.add("st-header--clip");
}
window.addEventListener("resize", fitHeader);

// ------------------------------------------------------------------ Load / Unload (POST /load, /unload: the header button)
// Metrics stay "unloaded" until the engine is READY, so a turn or an image job on this page has to paint Loading itself.
// modelOp covers the button's own POST, which returns before the next poll can agree.
let modelOp = null;
let imageBusy = false;
function pageBusy() { return busy != null || imageBusy; }
// "generating an image" is the job a refresh can see. imageBusy is this page's POST before that phase is published. A chat
// phase already on the metrics wins, because Stop still stops that reply.
function imageLive(live) {
  if (live && live.phase === "generating an image") return true;
  const state = live && live.state;
  if (state === "reading" || state === "generating") return false;
  return imageBusy;
}
function paintLive() { if (lastMetrics) render(lastMetrics); }
function turnBlocksUnload(live) {
  const state = (live && live.state) || "";
  return pageBusy() || state === "reading" || state === "generating" || (live && live.queued > 0);
}
function setModelButton(text, title, disabled) {
  const btn = $("unload-btn");
  btn.textContent = text; btn.title = title; btn.disabled = disabled;
  fitHeader();
}
function modelButton(live) {
  if (modelOp === "load") return setModelButton(tr("model.loading", "Loading…"), tr("model.loadingTitle", "The model is loading"), true);
  if (modelOp === "unload") return setModelButton(tr("model.unloading", "Unloading…"), tr("model.unloadingTitle", "The model is unloading"), true);
  const state = (live && live.state) || "";
  const metricsBusy = state === "reading" || state === "generating" || (live && live.queued > 0);
  const imageNow = imageLive(live);
  const unload = tr("model.unload", "Unload");
  if (state === "unloaded") {
    if (imageNow) return setModelButton(tr("model.loading", "Loading…"), tr("model.imageLoading", "An image is already loading the model"), true);
    if (pageBusy()) return setModelButton(tr("model.loading", "Loading…"), tr("model.replyLoading", "A reply is already loading the model"), true);
    return setModelButton(tr("model.load", "Load"), tr("model.loadTitle", "Load the model now. A message also loads it."), false);
  }
  if (imageNow) return setModelButton(unload, tr("model.imageBusy", "An image is generating. It finishes on its own."), true);
  if (!state) return setModelButton("…", tr("model.waiting", "Waiting for the server"), true);
  if (metricsBusy || pageBusy()) return setModelButton(unload, tr("model.stopFirst", "Stop the reply, then unload"), true);
  return setModelButton(unload, tr("model.unloadTitle", "Unload the model and free the GPU"), false);
}
$("unload-btn").onclick = async () => {
  if (modelOp) return;
  const live = (lastMetrics && lastMetrics.live) || {};
  const loading = live.state === "unloaded";
  const busyCopy = (sample, stillLoading) => stillLoading
    ? (imageLive(sample) ? tr("model.imageLoadingDot", "An image is already loading the model.") : tr("model.replyLoadingDot", "A reply is already loading the model."))
    : (imageLive(sample) ? tr("model.imageBusy", "An image is generating. It finishes on its own.") : tr("model.stopFirstDot", "Stop the reply, then unload."));
  if (loading ? pageBusy() : turnBlocksUnload(live)) {
    toast("warn", tr("model.busy", "Model is busy"), busyCopy(live, loading));
    return;
  }
  if (!loading && !confirm(tr("model.confirmUnload", "Unload the model and free the GPU? Load, or the next message, brings it back."))) return;
  // confirm() blocks the poll. Yield so a sample that arrived during the dialog is applied. A confirmed Unload stays an unload.
  if (!loading) {
    modelOp = "unload";
    modelButton(live);
    await new Promise((resolve) => setTimeout(resolve, 0));
  }
  const now = (lastMetrics && lastMetrics.live) || {};
  const loadingNow = loading;
  if (loadingNow ? pageBusy() : turnBlocksUnload(now)) {
    modelOp = null;
    if (lastMetrics) render(lastMetrics); else modelButton(now);
    toast("warn", tr("model.busy", "Model is busy"), busyCopy(now, loadingNow));
    return;
  }
  modelOp = loadingNow ? "load" : "unload";
  modelButton(now);
  if (loadingNow) toast("info", tr("model.loadingToast", "Loading the model"), tr("model.fewMinutes", "This can take a few minutes."));
  const remember = (state) => {
    if (!lastMetrics) lastMetrics = {};
    lastMetrics.live = Object.assign({}, lastMetrics.live, {state, queued: 0});
    metricsHold = {state, after: metricsEpoch};
  };
  try {
    const r = await fetch(loadingNow ? "load" : "unload", {method: "POST", headers: headers(true), body: "{}"});
    let body = {};
    try { body = await r.json(); } catch (e) { /* the connection dropped */ }
    const status = body.status || "";
    const msg = (body.error && body.error.message) ||
                (r.status === 401 ? tr("toast.keyAbout2", "API key needed: add it under About > Settings.") + " " + keyFrom() : tr("toast.httpAnswer", "The server answered HTTP {code}.", {code: r.status}));
    const failTitle = loadingNow ? tr("model.loadFailed", "Load failed") : tr("model.unloadFailed", "Unload failed");
    if (loadingNow) {
      if (r.ok && status === "loaded") {
        remember("idle");
        toast("success", tr("model.loaded", "Model loaded"), tr("model.gpuInUse", "The GPU is in use."));
      } else {
        toast("error", failTitle, msg);
      }
    } else if (status === "unloaded" || status === "not loaded") {
      remember("unloaded");
      toast(status === "unloaded" ? "success" : "info",
            status === "unloaded" ? tr("model.unloaded", "Model unloaded") : tr("model.alreadyUnloaded", "Already unloaded"),
            tr("model.gpuFree", "The GPU is free. Load, or the next message, brings it back."));
    } else if (r.status === 409 || status === "busy") {
      let sample = (lastMetrics && lastMetrics.live) || {};
      try {
        const mr = await fetch("metrics", {headers: headers()});
        if (mr.ok) {
          const m = await mr.json();
          if (m && m.live) { sample = m.live; lastMetrics = m; }
        }
      } catch (e) { /* the 409 body has no phase */ }
      toast("warn", tr("model.busy", "Model is busy"), imageLive(sample)
        ? tr("model.imageBusy", "An image is generating. It finishes on its own.") : tr("model.stopFirstDot", "Stop the reply, then unload."));
    } else if (status === "unsupported") {
      toast("error", tr("model.unsupported", "Unload is not available"), "");
    } else {
      toast("error", failTitle, msg);
    }
  } catch (e) {
    toast("error", loadingNow ? tr("model.loadFailed", "Load failed") : tr("model.unloadFailed", "Unload failed"), tr("model.noAnswer", "The server did not answer."));
  } finally {
    modelOp = null;
    if (lastMetrics) render(lastMetrics); else modelButton({});
  }
};

function render(m) {
  const live = m.live || {}, hw = m.hardware || {}, st = m.hardware_static || {}, eng = m.engine || {}, h = m.history || {};
  const last = (m.requests || [])[0];
  // the header pill. modelOp and a local load win over "N queued": with parallel requests, queued stays up through
  // ensure_loaded(), and metrics stay "unloaded" until the engine is READY. An image POST in that window is still a load.
  const localLoad = live.state === "unloaded" && (busy != null || imageBusy);
  if (modelOp === "load") {
    setPill("idle", tr("model.loading", "Loading…"));
  } else if (modelOp === "unload") {
    setPill("idle", tr("model.unloading", "Unloading…"));
  } else if (localLoad) {
    setPill("idle", tr("model.loading", "Loading…"));
  } else if (imageLive(live)) {
    setPill("reading", tr("pill.image", "Generating image…"));
  } else if (live.state === "reading") {
    const pct = live.prompt_total ? Math.round((100 * live.prompt_read) / live.prompt_total) : null;
    setPill("reading", pct != null ? tr("pill.readingPct", "Reading prompt · {pct}%", {pct}) : tr("pill.reading", "Reading prompt"));
  } else if (live.state === "generating") {
    setPill("generating", live.tok_s > 0
      ? tr("pill.generating", "Generating · {rate} tok/s", {rate: fmt(live.tok_s, 1)})
      : tr("pill.generatingShort", "Generating"));
  } else if (live.state === "unloaded") {
    setPill("idle", tr("pill.unloaded", "Unloaded"));
  } else {
    setPill("idle", tr("pill.idle", "Idle"));
  }
  modelButton(live);
  if (!modelOp && !localLoad && live.queued > 0) setPill("queued", tr("pill.queued", "{n} queued", {n: live.queued}));
  renderChatHead();
  renderContextChip(live, eng, last);
  renderComposerLive(live);
  if (tab === "monitor") renderMonitor(live, hw, st, eng, h, last, m.requests || [], m.totals, m.requests_kept);
  if (tab === "monitor") renderConvCache(m.conversation_cache);
  if (tab === "about") renderAbout(eng, hw, st);
}

// #596: the conversation cache - the prompt's state the engine keeps between requests (always), and the whole
// conversations it parks in RAM when "--conversation-cache-mib N" is in the run config's args (opt-in)
function since(t) {
  if (!t) return "";
  const s = Math.max(0, Date.now() / 1000 - t);
  return s < 60 ? "just now" : s < 3600 ? `${fmt(s / 60)} min ago` : `${fmt(s / 3600, 1)} h ago`;
}
function renderConvCache(c) {
  $("cc-card").hidden = !c;
  if (!c) return;                                  // an older server
  const pct = (a, b) => (b ? `${Math.min(100, (100 * a) / b)}%` : "0%");
  $("cc-bars").hidden = !c.enabled;
  if (c.enabled) {
    $("cc-slots-text").textContent = `${fmt(c.parked)} / ${fmt(c.slots)}`;
    $("cc-slots-bar").style.width = pct(c.parked, c.slots);
    const budget = c.budget_mib * 1048576;
    $("cc-mem-text").textContent = `${gb(c.bytes)} / ${gb(budget)} GB`;
    $("cc-mem-bar").style.width = pct(c.bytes, budget);
  }
  $("cc-sum").textContent = c.requests ? tr("cc.sum", "{reused} of {total} requests reused part of their prompt", {reused: fmt(c.requests_reused), total: fmt(c.requests)}) : "";
  const share = c.prompt_tokens ? tr("cc.share", " ({p}% of all prompt tokens)", {p: fmt((100 * c.reused_tokens) / c.prompt_tokens)}) : "";
  const event = c.last_event ? `${c.last_event === "parked" ? tr("cc.parked", "Parked") : tr("cc.restored", "Restored")} ${fmt(c.last_tokens)} ${tr("cc.tokens", "tokens")}, ${since(c.last_at)}` : null;
  facts($("cc-facts"), [
    [tr("cc.lastRequest", "Last request"), c.last_prompt != null ? tr("cc.lastReused", "{reused} of {total} prompt tokens reused", {reused: fmt(c.last_reused || 0), total: fmt(c.last_prompt)}) : null],
    [tr("cc.reusedSince", "Reused since start"), c.requests ? `${fmt(c.reused_tokens)} ${tr("cc.tokens", "tokens")}${share}` : null],
    [tr("cc.parkedRestored", "Parked / restored"), c.enabled ? `${fmt(c.parks)} / ${fmt(c.restores)}${c.evictions ? ` · ${fmt(c.evictions)} ${tr("cc.evicted", "evicted")}` : ""}` : null],
    [tr("cc.lastSwitch", "Last switch"), c.enabled ? event : null],
  ]);
  $("cc-note").textContent = c.enabled
    ? tr("cc.noteOn", "A request that continues a parked conversation gets its state back instead of reading it again; the oldest goes when the slots or the memory are full.")
    : tr("cc.noteOff", "The engine keeps the last conversation's state, so a follow-up reads only what is new. To keep several conversations (agents taking turns), add \"--conversation-cache-mib\", \"8192\" to the run config's args (docs/DETAILS.md).");
}

const atSpeed = (r, d = 0) => tr("state.atSpeed", " at {r} tok/s", {r: fmt(r, d)});
function renderTotals(t) {
  if (!t || !t.requests) return "";
  const since = new Date(t.since * 1000).toLocaleString([], {weekday: "short", hour: "2-digit", minute: "2-digit"});
  const read = t.prompt_tokens - t.reused;
  const pSpeed = t.prompt_ms > 0 && read > 0 ? atSpeed(read / (t.prompt_ms / 1000)) : "";
  const oSpeed = t.decode_ms > 0 && t.output_tokens > 0 ? atSpeed(t.output_tokens / (t.decode_ms / 1000), 1) : "";
  return tr("req.totals", "Since {since}: {requests} requests · {read} prompt tokens read{pSpeed} ({reused} reused) · {written} written{oSpeed}",
            {since, requests: fmt(t.requests), read: fmt(read), pSpeed, reused: fmt(t.reused), written: fmt(t.output_tokens), oSpeed});
}
/* The machine's PCIe link for the PCIe card: with several cards the one with the slowest link (gpu_pcie_bottleneck, which the server names
   from ONE card: its generation, width and the generation it can reach), else the top-level fields (one card, or a server from before it).
   gen is the generation the link can reach (NVML reports a lower one while a card is idle), cur the one it runs at now. */
function pcieLink(hw) {
  const b = hw && hw.gpu_pcie_bottleneck;
  if (b && (b.gen || b.gen_max) && b.width) return { gen: b.gen_max || b.gen, cur: b.gen || null, width: b.width, card: b.card };
  if (!hw) return { gen: null, cur: null, width: null, card: null };
  return { gen: hw.gpu_pcie_gen_max || hw.gpu_pcie_gen || null, cur: hw.gpu_pcie_gen || null, width: hw.gpu_pcie_width || null, card: null };
}

// The Speed card's min and max (#4968, from PR #4968 by noahark): the slowest and the fastest of the newest SPEED_KEPT requests, the same
// window the server keeps (GET /metrics?requests=all, newest last in its deque of 500). The page adds every polled request to its own
// map and drops the oldest past SPEED_KEPT, so an extreme the server has let go of is gone here too. A new totals window (a server
// restart) starts the map afresh from one full pull.
const SPEED_KEPT = 500;
let speedWin = new Map(), speedWinSince = null;
function keepNewest(map, cap) {
  if (map.size <= cap) return map;
  const rows = [...map.values()].sort((a, b) => (a.time || 0) - (b.time || 0));
  return new Map(rows.slice(-cap).map((r) => [r.id, r]));
}
const prefillOf = (r) => (r.prompt_ms > 0 && r.prompt_tokens != null && r.prompt_tokens - (r.reused || 0) > 0
                          ? (r.prompt_tokens - (r.reused || 0)) / (r.prompt_ms / 1000) : null);
function speedRange(rows) {
  const out = {};
  for (const [key, get] of [["decode", (r) => r.decode_tok_s], ["prefill", prefillOf]]) {
    const v = rows.map(get).filter((x) => x != null && x > 0);
    out[key] = v.length ? {min: Math.min(...v), max: Math.max(...v), n: v.length} : null;
  }
  return out;
}
async function pullSpeedWindow() {
  try {
    const r = await fetch("metrics?requests=all", {headers: headers()});
    if (r.ok) for (const q of ((await r.json()).requests || [])) if (q.id != null) speedWin.set(q.id, q);
    speedWin = keepNewest(speedWin, SPEED_KEPT);
    fillSpeedRange();
  } catch { /* the window stays as it is; the next polls add to it */ }
}
function fillSpeedRange() {
  const range = speedRange([...speedWin.values()]);
  for (const [id, key, d] of [["sr-speed", "decode", 1], ["sr-prefill", "prefill", 0]]) {
    const r = range[key], el = $(id);
    el.textContent = r ? tr("speed.minMax", "min {min} · max {max}", {min: fmt(r.min, d), max: fmt(r.max, d)}) : "";
    el.title = r ? tr("speed.rangeTitle", "The slowest and the fastest of the last {n} requests. The server keeps up to 500.", {n: fmt(r.n)}) : "";
  }
}
// Power and temperature averages (#4968): a sample is taken at each poll while the server is working (queued, reading or generating;
// idle time is left out) and weighs the seconds since the poll before it, at most HW_GAP_S, so a page that polled less often (a
// background tab, another tab of this page) neither drops that time nor lets one sample stand for minutes. A new totals window or
// another model starts the averages afresh. They cover what this page has watched, and their tooltip says how long that was.
const HW_GAP_S = 2;
let hwWin = [], hwKey = null, hwLast = null;
function hwAverages(samples) {
  let secs = 0, pw = 0, ps = 0;
  const cols = samples.reduce((n, s) => Math.max(n, s.t.length), 0), tw = Array(cols).fill(0), ts = Array(cols).fill(0);
  for (const s of samples) {
    secs += s.w;
    if (s.p != null) { pw += s.w; ps += s.w * s.p; }
    s.t.forEach((x, c) => { if (x != null) { tw[c] += s.w; ts[c] += s.w * x; } });
  }
  return {seconds: secs, power: pw ? ps / pw : null, temps: tw.map((w, c) => (w ? ts[c] / w : null))};
}
function hwSample(win, last, now, hw, working) {
  const w = last == null ? 1 : Math.min(Math.max(now - last, 0), HW_GAP_S);
  if (!working || !w) return win;
  const g = [...(hw.gpus || [])].sort((a, b) => (a.index || 0) - (b.index || 0));
  if (!g.length && hw.gpu_power == null) return win;
  win.push({w, t: g.map((x) => x.temp), p: hw.gpu_power, names: g.map((x) => x.name)});
  return win.length > 21600 ? win.slice(-18000) : win;
}
const spanText = (s) => (s < 90 ? `${fmt(s)} ${tr("unit.seconds", "s")}`
                    : s < 5400 ? `${fmt(s / 60)} ${tr("unit.minutes", "min")}`
                    : `${fmt(s / 3600, 1)} ${tr("unit.hours", "h")}`);
function sampleHw(hw, working, key) {
  const now = Date.now() / 1000;
  if (hwKey !== key) { hwWin = []; hwKey = key; hwLast = null; }
  hwWin = hwSample(hwWin, hwLast, now, hw, working);
  hwLast = now;
  const avg = hwAverages(hwWin), span = spanText(avg.seconds);
  const pe = $("sr-power");
  if (pe) {
    pe.textContent = avg.power != null ? `${tr("metric.avg", "avg")} ${fmt(avg.power)} W` : "";
    pe.title = avg.power != null ? tr("metric.avgPowerTitle", "Average power while the server was working, over the {span} this page has watched. Idle time is left out.", {span}) : "";
  }
  const te = $("sr-temp");
  if (te) {
    const any = avg.temps.some((x) => x != null);
    te.textContent = any ? `${tr("metric.avg", "avg")} ${avg.temps.map((x) => (x == null ? "–" : fmt(x))).join(" / ")}` : "";
    const names = hwWin.length ? hwWin[hwWin.length - 1].names : [];
    const detail = avg.temps.map((x, i) => (x == null || !names[i] ? null : `${names[i]}: ${fmt(x)} °C`)).filter(Boolean).join(" · ");
    te.title = any ? `${detail ? detail + "\n" : ""}${tr("metric.avgTempTitle", "Average temperature of each card while the server was working, over the {span} this page has watched. Idle time is left out.", {span})}` : "";
  }
}

// The Context fill gauge (#4636, from PR #4636 by thisisspartan): the window split into what the engine already had cached, what is
// being read, the answer so far and what is free. While a request runs it reads the live row (reused is the RESUME prefix; prompt_read
// counts the reused part too); idle, the last request's prompt and answer show as cached, but only while that request's engine
// process is the one running now (after a restart the cache is gone). A request larger than the window scales the parts down and turns
// the percent red; 85 % and above is amber. `on` is the Model-state key: reading and generating light their row, a queued request says so.
function contextParts(live, eng, last, on) {
  const ctx = eng.max_context || 0;
  let cached = 0, read = 0, answer = 0;
  if (live.state === "reading" || live.state === "generating") {
    const p = live.prompt_tokens || 0;
    cached = Math.min(live.reused || 0, p);
    read = live.state === "generating" ? p - cached
         : Math.min(Math.max(0, (live.prompt_read || 0) - cached), p - cached);
    answer = live.state === "generating" ? Math.max(0, live.generated || 0) : 0;
  } else if (live.state === "idle" && last && !(eng.gen != null && last.gen != null && last.gen !== eng.gen)) {
    cached = (last.prompt_tokens || 0) + (last.output_tokens || 0);
  }
  const used = cached + read + answer, scale = ctx > 0 && used > ctx ? ctx / used : 1;
  const pct = ctx ? Math.round(Math.min(1, used / ctx) * 100) : null;
  return {ctx, cached, read, answer, used, free: Math.max(0, ctx - used), scale, pct,
          tone: ctx > 0 && used > ctx ? "danger" : pct != null && pct >= 85 ? "warn" : "",
          now: on === "reading" ? "read" : on === "generating" ? "answer" : null, queued: on === "queued"};
}
function renderContext(live, eng, last, on) {
  const c = contextParts(live, eng, last, on), ARC = 235.6;
  let at = 0;
  for (const k of ["cached", "read", "answer"]) {
    const len = c.ctx ? ARC * c[k] * c.scale / c.ctx : 0, el = $(`ctx-seg-${k}`);
    el.setAttribute("stroke-dasharray", `${len.toFixed(1)} 314.2`);
    el.setAttribute("stroke-dashoffset", `${(-at).toFixed(1)}`);
    el.style.opacity = len >= 1 ? "1" : "0";
    at += len;
  }
  $("ctx-pct").textContent = c.pct == null ? "–" : `${c.pct}%`;
  $("ctx-pct").dataset.tone = c.tone;
  $("ctx-sub").textContent = c.ctx ? `${kfmt(c.used)} / ${kfmt(c.ctx)}` : "–";
  for (const k of ["cached", "read", "answer", "free"]) {
    $(`ctx-leg-${k}`).textContent = c.ctx || k !== "free" ? kfmt(c[k]) : "–";
    $(`ctx-row-${k}`).classList.toggle("is-now", c.now === k);
  }
  $("ctx-note").hidden = !c.queued;
}
// #10010: the "Experts in VRAM" bar is the share of the model's experts held in VRAM (expert_slots / experts), as `strata monitor`
// draws it; only an engine that does not report its expert count falls back to the cache's share of the card's memory.
function expertsInVramPct(eng, hw) {
  if (eng.expert_slots > 0 && eng.experts > 0) return Math.min(100, (100 * eng.expert_slots) / eng.experts);
  const cacheBytes = (eng.expert_cache_mib || 0) * 1048576;
  return hw.gpu_mem_total ? Math.min(100, (100 * cacheBytes) / hw.gpu_mem_total) : 0;
}
function renderMonitor(live, hw, st, eng, h, last, requests, totals, kept) {
  // A one-token answer's "decode" time is prefill bookkeeping, not a decode rate (#8545).
  const lastDecode = last && last.output_tokens > 1 && Number.isFinite(last.decode_tok_s) ? last.decode_tok_s : null;
  // model state
  // A local turn keeps metrics on "unloaded" for the whole engine start.
  const imageNow = imageLive(live);
  const starting = modelOp === "load" || imageNow || (busy != null && live.state === "unloaded");
  const on = !modelOp && live.queued > 0 ? "queued" : live.state;
  for (const b of document.querySelectorAll("#state-badges .st-badge")) {
    const lit = (b.dataset.s === on || b.dataset.s === live.state) && !(starting && b.dataset.s === "unloaded");
    b.classList.toggle("on", lit);
  }
  const prog = $("state-progress");
  let label = tr("state.waiting", "Waiting for a request"), detail = "", pct = 0;
  if (modelOp === "load" || (busy != null && live.state === "unloaded" && !imageNow)) {
    label = tr("state.loading", "Loading");
    delete prog.dataset.tone;
    detail = tr("state.loadingModel", "The model is loading.");
  } else if (imageNow && (live.state === "unloaded" || live.state === "reading" || live.state === "generating" || live.state === "idle")) {
    label = live.state === "unloaded" ? tr("state.loading", "Loading") : tr("state.image", "Generating image");
    delete prog.dataset.tone;
    detail = live.state === "unloaded" ? tr("state.loadingModel", "The model is loading.")
                                       : tr("state.imageNote", "An image is generating. It finishes on its own.");
  } else if (modelOp === "unload") {
    label = tr("state.unloading", "Unloading");
    delete prog.dataset.tone;
    detail = tr("state.freeing", "Freeing the GPU.");
  } else if (live.state === "reading") {
    label = tr("state.reading", "Reading prompt");
    prog.dataset.tone = "info";
    if (live.prompt_total) {
      pct = (100 * live.prompt_read) / live.prompt_total;
      detail = tr("state.readingDetail", "{read} / {total} tokens · {pct}%",
                  {read: fmt(live.prompt_read), total: fmt(live.prompt_total), pct: fmt(pct)});
    } else {
      detail = tr("state.readingCount", "{n} tokens", {n: fmt(live.prompt_tokens)});
    }
  } else if (live.state === "generating") {
    label = live.phase === "decode" ? tr("state.decoding", "Decoding")
          : live.phase === "prefill" ? tr("state.prefilling", "Reading prompt")
          : tr("state.generating", "Generating");
    delete prog.dataset.tone;
    pct = live.max_tokens ? Math.min(100, (100 * live.generated) / live.max_tokens) : 0;
    detail = tr("state.generatingDetail", "{n} tokens · {rate} tok/s", {n: fmt(live.generated), rate: fmt(live.tok_s, 1)});
  } else if (live.state === "unloaded") {
    label = tr("state.unloaded", "Unloaded");
    delete prog.dataset.tone;
    detail = tr("state.unloadedNote", "Load brings it back. A message does too.");
  } else if (last) {
    delete prog.dataset.tone;
    detail = tr("state.lastRequest", "last: {n} tokens{speed}",
                {n: fmt(last.output_tokens), speed: lastDecode != null ? tr("state.atSpeed", " at {r} tok/s", {r: fmt(lastDecode, 1)}) : ""});
  }
  $("state-label").textContent = label;
  $("state-detail").textContent = detail;
  $("state-bar").style.width = `${pct}%`;

  // the eight cards
  // Idle: not the last request's speed (one request is noisy) but the run's average from the server's totals
  // (token-weighted, the same figure the engine's DONE lines and Prometheus report). Live stays live.
  // #8545: when every request produced one token, the "average" would be a few milliseconds of
  // bookkeeping reading as thousands of tok/s — then there is no run average (lastDecode is ignored the same way).
  const avgDecode = totals && totals.decode_ms > 0 && totals.output_tokens > Math.max(1, totals.requests || 0) ? totals.output_tokens / (totals.decode_ms / 1000) : null;
  const readTokens = totals ? totals.prompt_tokens - (totals.reused || 0) : 0;
  const avgPrefill = totals && totals.prompt_ms > 0 && readTokens > 0 ? readTokens / (totals.prompt_ms / 1000) : null;
  const speed = live.state === "generating" ? live.tok_s : avgDecode != null ? avgDecode : lastDecode;
  setMetric("speed", speed == null ? null : fmt(speed, 1), "t/s",
            live.state === "generating" ? tr("metric.decodeNow", "Decode now")
            : avgDecode != null ? tr("metric.decodeRun", "Decode · run average")
            : lastDecode != null ? tr("metric.decodeLast", "Decode last request") : tr("metric.decode", "Decode"));
  const prefill = live.state !== "idle" ? live.prefill_tok_s_mean
                : avgPrefill != null ? avgPrefill : last && last.prompt_ms > 0 ? Math.max(0, last.prompt_tokens - (last.reused || 0)) / (last.prompt_ms / 1000) : null;
  setMetric("prefill", prefill == null ? null : fmt(prefill), "t/s",
            live.state === "reading" ? tr("metric.prefillNow", "Prefill now")
            : live.state === "generating" ? tr("metric.prefillThis", "Prefill this request")
            : avgPrefill != null ? tr("metric.prefillRun", "Prefill · run average")
            : last ? tr("metric.prefillLast", "Prefill last request") : tr("metric.prefill", "Prefill"));
  spark("sp-speed", h.tok_s);
  spark("sp-prefill", h.prefill_tok_s_mean);
  if (speedWinSince !== (totals && totals.since)) { speedWin = new Map(); speedWinSince = totals && totals.since; pullSpeedWindow(); }
  for (const r of requests) if (r.id != null) speedWin.set(r.id, r);
  speedWin = keepNewest(speedWin, SPEED_KEPT);
  fillSpeedRange();
  // a model split across several cards (issue #112): the cards show their total / mean / hottest, and each card's own
  const per = (f) => (hw.gpus || []).map((g) => `GPU ${g.index} ${f(g)}`).join(" · ");
  const multi = (hw.gpus || []).length > 1;
  const notAvailable = () => tr("metric.notAvailable", "not available");
  setMetric("gpu", hw.gpu_util == null ? null : fmt(hw.gpu_util), "%",
            multi ? per((g) => (g.util == null ? "–" : `${fmt(g.util)}%`)) : st.gpu_name || (st.gpu_note ? notAvailable() : ""));
  spark("sp-gpu", h.gpu_util, 100);
  setMetric("vram", hw.gpu_mem_used == null ? null : gb(hw.gpu_mem_used), hw.gpu_mem_total ? `/ ${gb(hw.gpu_mem_total, 0)} GB` : "GB",
            multi ? per((g) => (g.mem_used == null ? "–" : `${gb(g.mem_used)} GB`))
                  : eng.expert_slots ? tr("metric.expertsCached", "{slots}{all} experts cached",
                                          {slots: fmt(eng.expert_slots), all: eng.experts ? ` / ${fmt(eng.experts)}` : ""})
                                     : (st.gpu_note ? notAvailable() : ""));
  spark("sp-vram", h.gpu_mem_used, hw.gpu_mem_total);
  // #5457: a card the server cannot read (a Mac has no temperature or power without root and no PCIe link; a Windows AMD card)
  // says so, with the server's own reason, whether or not the GPU has a name
  const unread = (v) => v == null && !multi && !!st.gpu_note;
  setMetric("temp", hw.gpu_temp == null ? null : fmt(hw.gpu_temp), "°C",
            multi ? per((g) => (g.temp == null ? "–" : `${fmt(g.temp)}°`)) : unread(hw.gpu_temp) ? notAvailable() : "",
            unread(hw.gpu_temp) ? st.gpu_note : "");
  spark("sp-temp", h.gpu_temp, 90);
  const powerLimit = (n) => tr("metric.powerLimit", "of {n} W limit", {n: fmt(n)});
  setMetric("power", hw.gpu_power == null ? null : fmt(hw.gpu_power), "W",
            multi ? per((g) => (g.power == null ? "–" : `${fmt(g.power)} W` + (g.power_limit ? ` ${powerLimit(g.power_limit)}` : "")))
                  : hw.gpu_power_limit ? powerLimit(hw.gpu_power_limit) : unread(hw.gpu_power) ? notAvailable() : "",
            unread(hw.gpu_power) ? st.gpu_note : "");
  spark("sp-power", h.gpu_power, hw.gpu_power_limit);
  // each card trains its own link: with several cards the big number is the weakest card's and the line under it
  // names every card, because one card's "Gen5 x8" said nothing about a second card trained down to x4
  // (the per-card words follow the big number's rule: the link the card trained, not the lower one it idles at)
  // a card that runs narrower than it could - capped to x8 in a x16 slot, or trained down by the board - says both,
  // because the narrow number alone reads as a link someone chose
  const link = (g) => { const v = g.pcie_gen_max || g.pcie_gen;
                        return v ? `Gen${v}${g.pcie_width ? ` x${g.pcie_width}` +
                               (g.pcie_width_max > g.pcie_width ? ` of x${g.pcie_width_max}` : "") : ""}` : "–"; };
  // the big number with several cards: the one card whose link carries the least (gpu_pcie_bottleneck); the top-level fields are card 0's
  const slow = multi && hw.gpu_pcie_bottleneck ? hw.gpu_pcie_bottleneck : null;
  const one = slow ? { gen: slow.gen, gen_max: slow.gen_max, width: slow.width, width_max: slow.width_max }
                   : { gen: hw.gpu_pcie_gen, gen_max: hw.gpu_pcie_gen_max, width: hw.gpu_pcie_width, width_max: hw.gpu_pcie_width_max };
  const gen = one.gen_max || one.gen;
  const width = one.width ? `x${one.width}` + (one.width_max > one.width ? tr("metric.pcieOf", " of x{n}", {n: one.width_max}) : "") : "";
  const rx = hw.gpu_pcie_rx_mb == null ? ""
           : `${fmt(hw.gpu_pcie_rx_mb, hw.gpu_pcie_rx_mb < 10 ? 1 : 0)} MB/s`;
  setMetric("pcie", gen ? `Gen${gen}` : null, width,
            multi ? `${per(link)}${rx ? ` · ${rx} ${tr("metric.total", "total")}` : ""}`
                  : rx === "" ? (unread(gen || null) ? notAvailable() : "") : `${tr("metric.toGpu", "to GPU")} ${rx}` +
                  (hw.gpu_pcie_gen && gen && hw.gpu_pcie_gen < gen ? ` · ${tr("metric.idleGen", "idle Gen{n}", {n: hw.gpu_pcie_gen})}` : ""),
            unread(gen || null) ? st.gpu_note : "");
  spark("sp-pcie", h.gpu_pcie_rx_mb);
  setMetric("cpu", hw.cpu == null ? null : fmt(hw.cpu), "%",
            st.threads ? `${st.cores ? tr("metric.cores", "{n} cores · ", {n: st.cores}) : ""}${tr("metric.threads", "{n} threads", {n: st.threads})}` : "");
  spark("sp-cpu", h.cpu, 100);
  // power and temperature averages (#4968); after the cards block above so that block stays self-contained
  sampleHw(hw, !!live.state && live.state !== "idle" && live.state !== "unloaded", `${totals && totals.since}|${eng.model || ""}`);

  // the model card (#4968, from PR #4968 by noahark): which model this is (the name appears nowhere else on this tab) and the averages of
  // the server's own totals since it started. Tooltips are plain title= text, like the rest of this tab.
  $("ml-model").title = tr("modelCard.title", "Which model this server runs. Apps ask for it by this exact name.");
  $("mv-model").textContent = eng.model || "–";
  $("mv-model").title = eng.model || "";
  $("ms-model").textContent = [eng.max_context ? tr("modelCard.context", "{n} context", {n: ctxfmt(eng.max_context)}) : null,
                               eng.version ? `engine v${eng.version}` : null].filter(Boolean).join(" · ");
  $("ms-model").title = tr("modelCard.contextTitle", "The context window this model runs with, and the engine's version.");
  const avg = [];
  if (totals && totals.requests) {
    const read = totals.prompt_tokens - totals.reused;
    avg.push([tr("modelCard.decodeAvg", "Decode avg"), totals.decode_ms > 0 && totals.output_tokens > Math.max(1, totals.requests || 0) ? `${fmt(totals.output_tokens / (totals.decode_ms / 1000), 1)} t/s` : "–",
              tr("modelCard.decodeAvgTitle", "Average answer speed since the server started: answer tokens divided by the time spent writing them. Waiting in the queue and reading the prompt are not counted.")]);
    avg.push([tr("modelCard.prefillAvg", "Prefill avg"), totals.prompt_ms > 0 && read > 0 ? `${fmt(read / (totals.prompt_ms / 1000))} t/s` : "–",
              tr("modelCard.prefillAvgTitle", "Average prompt speed since the server started, counting only the tokens that were really read. What came from the cache is left out.")]);
    avg.push([tr("modelCard.perRequest", "Per request"), `${fmt(totals.prompt_tokens / totals.requests)} ${tr("modelCard.in", "in")} · ${fmt(totals.output_tokens / totals.requests, 1)} ${tr("modelCard.out", "out")}`,
              tr("modelCard.perRequestTitle", "The average prompt and answer length of one request.")]);
    avg.push([tr("modelCard.reused", "Prompt reused"), totals.prompt_tokens ? `${fmt((100 * totals.reused) / totals.prompt_tokens)}%` : "–",
              tr("modelCard.reusedTitle", "How much of each prompt came from the engine's cache instead of being read again. High means follow-ups are fast.")]);
    const t0 = new Date(totals.since * 1000).toLocaleTimeString([], {hour: "2-digit", minute: "2-digit"});
    avg.push([tr("modelCard.since", "Since"), `${t0} · ${tr("modelCard.requests", "{n} requests", {n: fmt(totals.requests)})}`,
              tr("modelCard.sinceTitle", "When this server began counting, and how many requests it has served. Loading or unloading the model does not reset it.")]);
  }
  $("model-facts").innerHTML = avg.length
    ? avg.map(([k, v, tip]) => `<span class="mf-k" title="${esc(tip)}">${esc(k)}</span><span class="mf-v">${esc(v)}</span>`).join("")
    : `<span class="mf-k mf-k--wide">${esc(tr("modelCard.none", "Averages start with the first request."))}</span>`;

  // context fill (#4636): the running request in its parts, else the last one
  renderContext(live, eng, last, on);
  const cacheBytes = (eng.expert_cache_mib || 0) * 1048576;
  $("slots-text").textContent = eng.expert_slots ? `${fmt(eng.expert_slots)} · ${gb(cacheBytes)} GB` : "–";
  $("slots-bar").style.width = `${expertsInVramPct(eng, hw)}%`;
  $("ram-text").textContent = hw.ram_total ? `${gb(hw.ram_used)} / ${gb(hw.ram_total, 0)} GB` : "–";
  const ramPct = hw.ram_total ? (100 * hw.ram_used) / hw.ram_total : 0;
  $("ram-bar").style.width = `${ramPct}%`;
  if (ramPct > 92) $("ram-progress").dataset.tone = "danger"; else delete $("ram-progress").dataset.tone;
  $("temp-text").textContent = hw.gpu_temp == null ? "–" : `${fmt(hw.gpu_temp)} °C`;
  $("temp-bar").style.width = hw.gpu_temp == null ? "0%" : `${Math.min(100, hw.gpu_temp)}%`;

  // recent requests
  const body = $("req-body");
  // #5484: the VRAM hit rate column only when a request has one (a Mac and a model wholly in VRAM have no expert cache to hit)
  const anyHit = requests.some((r) => r.hit_rate != null);
  $("req-hit").hidden = !anyHit;
  if (!requests.length) {
    body.innerHTML = `<tr><td colspan="${anyHit ? 9 : 8}" class="muted">${esc(tr("req.none", "No requests yet"))}</td></tr>`;
  } else {
    const badge = {stop: ["", tr("req.done", "Done")], length: ["", tr("req.length", "Max tokens")],
                   cancel: ["st-badge--queued", tr("req.stopped", "Stopped")],
                   disconnect: ["st-badge--queued", tr("req.closed", "Closed")], error: ["st-badge--error", tr("req.error", "Error")],
                   timeout: ["st-badge--queued", tr("req.timeout", "Timeout")]};
    body.innerHTML = requests.slice(0, reqShowAll ? requests.length : 12).map((r) => {
      const [cls, text] = badge[r.finish] || ["", r.finish || "–"];
      const t = new Date(r.time * 1000).toLocaleTimeString([], {hour: "2-digit", minute: "2-digit", second: "2-digit"});
      const proj = r.projection == null ? "" : ` <span class="st-badge${r.projection ? " st-badge--reading" : ""}" title="${esc(tr("req.espTitle", "experimental speed projection {state}", {state: r.projection ? tr("on", "on") : tr("off", "off")}))}">${r.projection ? "ESP" : esc(tr("req.stock", "stock"))}</span>`;
      // #588: the VRAM share; the PCIe share (--pcie-frac) beside it when there is one
      const hit = r.hit_rate == null ? "–" : `${(r.hit_rate * 100).toFixed(1)}%` +
        (r.pcie_share ? ` <span class="muted" title="${esc(tr("req.pcieTitle", "routed experts the GPU read over PCIe (--pcie-frac) or another GPU computed"))}">+${(r.pcie_share * 100).toFixed(1)}% PCIe</span>` : "");
      // Reused tokens are not prefetched again. Match the Monitor's existing Prefill metric.
      const fresh = r.prompt_tokens == null ? null : Math.max(0, r.prompt_tokens - (r.reused || 0));
      const prefillRate = fresh > 0 && r.prompt_ms > 0 ? fresh / (r.prompt_ms / 1000) : null;
      return `<tr><td>${esc(t)}</td><td><span class="st-badge ${cls}">${esc(text)}</span>${proj}</td><td class="num">${fmt(r.prompt_tokens)}</td>
        <td class="num">${fmt(r.reused)}</td><td class="num">${fmt(r.output_tokens)}</td><td class="num">${fmt(prefillRate)}</td><td class="num">${fmt(r.decode_tok_s, 1)}</td>
        ${anyHit ? `<td class="num">${hit}</td>` : ""}<td class="num">${fmt(r.duration_s, 1)} s</td></tr>`;
    }).join("");
  }
  const all = $("req-all");
  kept = kept == null ? requests.length : kept;
  all.hidden = kept <= 12;
  all.textContent = reqShowAll ? tr("req.showFewer", "Show fewer") : tr("req.showAll", "Show all ({n})", {n: kept});
  $("req-wrap").classList.toggle("all", reqShowAll);
  $("req-totals").textContent = renderTotals(totals);
}

function facts(el, rows) {
  el.innerHTML = rows.filter((r) => r[1] != null && r[1] !== "").map(([k, v, copy]) =>
    `<dt>${esc(k)}</dt><dd>${copy ? `<code>${esc(v)}</code><button class="st-btn st-btn--icon" data-copy="${esc(v)}" aria-label="${esc(tr("chat.copy", "Copy"))}">${icon("copy")}</button>` : esc(v)}</dd>`).join("");
}
// INFO cvec=project:4-44[:singleL] | add:A-B | 0
function projectionText(c) {
  if (!c || c === "0" || c === 0) return null;
  const [mode, range, single] = String(c).split(":");
  const [a, b] = (range || "").split("-");
  return `${mode === "project" ? "Projection" : "Additive"} control vector on layers ${a}–${b}` +
         `${single ? ` (layer ${single.replace("single", "")}'s direction)` : ""}. Per chat in Sampling. Its package ` +
         "describes the vector as a refusal-direction projection; measure the speed yourself";
}
function renderAbout(eng, hw, st) {
  const kv = {int8: "8-bit", q4_0: "4-bit (Hadamard-rotated)", fp16: "16-bit"}[eng.kv] || eng.kv;
  facts($("facts-engine"), [
    [tr("about.model", "Model"), eng.model],
    [tr("about.engine", "Engine"), eng.version ? `v${eng.version}` : tr("about.engineBuilt", "built from source")],
    [tr("about.context", "Context"), eng.max_context ? `${fmt(eng.max_context)} ${tr("about.tokens", "tokens")}` : null],
    [tr("about.kv", "KV cache"), kv ? `${kv}${eng.kv_resident ? tr("about.kvStreamed", ", streamed: {n} positions per layer in VRAM, the rest in RAM", {n: fmt(eng.kv_resident)}) : tr("about.kvVram", ", all in VRAM")}` : null],
    [tr("about.experts", "Experts in VRAM"), eng.expert_slots ? `${fmt(eng.expert_slots)} (${gb((eng.expert_cache_mib || 0) * 1048576)} GB)` : null],
    // #5080: the MTP line only when the MTP is the drafter (eng.drafting, strata_control/drafting.py engine_info; an engine too old to say had only the MTP)
    // #8052: q4-lite's INFO can say spec=mtp|off (a word, no mtp_max) — then name the layer, never a "NaN" count
    [tr("about.speculation", "Speculation"), eng.spec && eng.spec !== "off" ? (
        Number.isFinite(Number(eng.mtp_max || eng.spec))
          ? tr("about.specDetail", "draft window of {n} tokens{lookup}",
              {n: eng.mtp_max || eng.spec, lookup: eng.lookup ? tr("about.lookupOn", ", prompt lookup on") : ""})
          : tr("about.specLayerOn", "MTP draft layer on") + (eng.lookup ? tr("about.lookupOn", ", prompt lookup on") : "")) : null],
    [tr("about.images", "Images"), eng.images ? tr("on", "on") : tr("off", "off")],
    [tr("about.projection", "Experimental speed projection"), projectionText(eng.cvec)],
  ]);
  facts($("facts-hw"), [
    // #5457: the server's reason for the readings it lacks is shown beside a named GPU too (a Mac always has a name)
    ["GPU", st.gpu_name ? `${st.gpu_name}${hw.gpu_mem_total ? `, ${gb(hw.gpu_mem_total, 0)} GB` : ""}${st.gpu_note ? ` · ${st.gpu_note}` : ""}` : (st.gpu_note || tr("about.gpuUnreadable", "not readable (NVML)"))],
    ["CPU", st.cpu_name ? `${st.cpu_name}${st.threads ? tr("about.threads", ", {n} threads", {n: st.threads}) : ""}` : null],
    ["RAM", hw.ram_total ? `${gb(hw.ram_total, 0)} GB` : null],
  ]);
  const base = location.origin;
  facts($("facts-api"), [
    ["OpenAI base URL", `${base}/v1`, true],
    [tr("about.modelName", "Model name"), eng.model, true],
  ]);
}
document.addEventListener("click", (e) => {
  const b = e.target.closest("[data-copy]");
  if (b) copyText(b.dataset.copy, b);
});
$("req-all").addEventListener("click", () => { reqShowAll = !reqShowAll; if (lastMetrics) render(lastMetrics); });

// ------------------------------------------------------------------ MCP servers (GET /mcp)
// Tools from the MCP servers in the run config: the chat offers them to the model (opt-in per request,
// "strata_mcp": true, which only this page sends); the Monitor lists the servers and what they offer.
let mcpInfo = {servers: [], tools: 0}, mcpRetry = null;
async function loadMcp() {
  try {
    const r = await fetch("mcp", {headers: headers()});
    if (!r.ok) return;
    mcpInfo = await r.json();
  } catch (e) { return; /* an older server: no MCP */ }
  renderMcp();
  clearTimeout(mcpRetry);                          // right after the start, servers may still be starting (npx downloads)
  if ((mcpInfo.servers || []).some((s) => s.status === "starting")) mcpRetry = setTimeout(loadMcp, 3000);
}
const MCP_STATE = {ready: ["st-badge--generating", tr("mcp.connected", "Connected")], starting: ["st-badge--reading", tr("mcp.starting", "Starting")],
                   failed: ["st-badge--error", tr("mcp.failed", "Failed")], stopped: ["st-badge--queued", tr("mcp.stopped", "Stopped")], idle: ["", tr("mcp.waiting", "Waiting")]};
function renderMcp() {
  const servers = mcpInfo.servers || [];
  $("mcp-card").hidden = !servers.length;
  $("mcp-row").hidden = !servers.length;
  const ready = servers.filter((s) => s.status === "ready" || s.status === "stopped");
  $("mcp-sum").textContent = servers.length ? `${fmt(mcpInfo.tools)} tools · ${ready.length} of ${servers.length} servers connected` : "";
  $("mcp-row-sub").textContent = mcpInfo.tools ? `${fmt(mcpInfo.tools)} tools from ${ready.map((s) => s.name).join(", ")}; the model calls them when it decides to`
                                               : "no server is connected yet (see the Monitor)";
  $("mcp-list").innerHTML = servers.map((s) => {
    const [cls, text] = MCP_STATE[s.status] || ["", s.status];
    const info = s.info && s.info.name ? ` · ${s.info.name}${s.info.version ? ` ${s.info.version}` : ""}` : "";
    return `<div class="mcp-server"><div class="mcp-server__head"><span class="st-badge ${cls}">${esc(text)}</span>` +
      `<strong>${esc(s.name)}</strong><span class="muted small">${esc(s.transport)} · ${fmt(s.tools.length)} tools${esc(info)}</span></div>` +
      (s.error ? `<div class="msg-error">${esc(s.error)}</div>` : "") +
      (s.tools.length ? `<div class="mcp-server__tools">${s.tools.map((t) => `<span class="chip" title="${esc(t.description || "")}">${esc(t.tool)}</span>`).join("")}</div>` : "") +
      `</div>`;
  }).join("");
}

// ------------------------------------------------------------------ Model settings (GET / POST /config, #564)
// A few documented keys of the run config (strata-<model>.json), for every client, from the next start on.  The
// server lists them, checks every value and keeps every other key of the file as it is.
let cfgKeys = [];
async function loadConfig() {
  let r;
  try { r = await fetch("config", {headers: headers()}); } catch (e) { return; }
  if (!r.ok) { $("cfg-card").hidden = true; return; }       // no run config, an older server, or no key yet
  const c = await r.json();
  cfgKeys = c.keys || [];
  $("cfg-file").textContent = c.file || "";
  $("cfg-form").innerHTML = cfgKeys.map((k, i) => {
    const id = `cfg-${i}`, v = k.value;
    let input;
    if (k.kind === "bool" || k.kind === "enum") {
      const opts = k.kind === "bool" ? [["true", "on"], ["false", "off"]] : k.choices.map((x) => [x, x]);
      const cur = v == null ? "" : String(v);
      input = `<select class="st-input" id="${id}"><option value=""${cur === "" ? " selected" : ""}>default</option>` +
        opts.map(([val, text]) => `<option value="${esc(val)}"${cur === val ? " selected" : ""}>${esc(text)}</option>`).join("") + `</select>`;
    } else {
      const text = v == null ? "" : Array.isArray(v) ? v.join(", ") : String(v);
      input = `<input class="st-input" id="${id}" ${k.kind === "number" ? 'type="number" step="any" min="0"' : 'type="text"'} ` +
        `value="${esc(text)}" placeholder="default" autocomplete="off">`;
    }
    return `<label for="${id}" title="${esc(k.help)}">${esc(k.help)}<code>${esc(k.key)}</code></label>${input}`;
  }).join("");
  $("cfg-card").hidden = false;
}
function configValue(k, el) {
  const s = el.value.trim();
  if (s === "") return null;
  if (k.kind === "bool") return s === "true";
  if (k.kind === "number") return Number(s);
  return s;                                         // enum, or names (the server splits them at commas)
}
$("cfg-save").addEventListener("click", async () => {
  const set = {};
  cfgKeys.forEach((k, i) => {
    const v = configValue(k, $(`cfg-${i}`));
    const old = Array.isArray(k.value) ? k.value.join(", ") : k.value;
    if (JSON.stringify(v) !== JSON.stringify(old ?? null)) set[k.key] = v;
  });
  if (!Object.keys(set).length) { $("cfg-msg").textContent = "Nothing changed."; return; }
  try {
    const r = await fetch("config", {method: "POST", headers: headers(true), body: JSON.stringify({set})});
    const b = await r.json();
    if (!r.ok) throw new Error((b.error || {}).message || `HTTP ${r.status}`);
    $("cfg-msg").textContent = b.changed.length
      ? `Saved (${b.changed.join(", ")}); the earlier file is ${b.file}.bak. Start the model again to use it.` : "Nothing changed.";
    loadConfig();
  } catch (e) {
    $("cfg-msg").textContent = "";
    toast("error", "Not saved", String(e.message || e), 6000);
  }
});

// ------------------------------------------------------------------ Markdown (escaped first, then formatted)
// Inline runs on escaped text, so every construct that must not see the others (code, links, autolinks,
// backslash escapes) is taken out to `keep` and put back after emphasis has been applied.
const safeHref = (u) => /^(https?:|mailto:|#|\/|data:image\/)/i.test(String(u).trim());
function referenceKey(label) { return label.trim().replace(/\s+/g, " ").toLowerCase(); }
// Index only explicit top-level definitions: [label]: url and footnotes [^label]: text.
function definition(line) {
  const match = line.match(/^ {0,3}\[([^\[\]]{1,999})\]:[ \t]+(\S.*)$/);
  if (!match || !match[1].trim() || match[1].includes("STRATAMATHPLACEHOLDER")) return;
  const label = match[1], body = match[2].trimEnd();
  if (label.startsWith("^") && label.length > 1) return {label: label.slice(1), body};
  if (!/^https?:\/\/[^\s"'<>`\\\x00-\x1f]+$/i.test(body) || body.includes("STRATAMATHPLACEHOLDER")) return;
  try { new URL(body); } catch { return; }
  return {label, url: body};
}
function inline(s, refs) {
  const keep = [];
  const stash = (html) => { keep.push(html); return `\u0000${keep.length - 1}\u0000`; };
  let t = esc(s);
  t = t.replace(/`([^`\n]+)`/g, (_, c) => stash(`<code class="inline">${c}</code>`));
  t = t.replace(/\\([-`*_{}[\]()#+.!&~|>])/g, (_, c) => stash(esc(c)));
  t = t.replace(/!\[([^\]]*)\]\(\s*([^\s)]+)(?:\s+&quot;[^&]*&quot;)?\s*\)/g,
                (_, alt, src) => stash(safeHref(src) ? `<img src="${src}" alt="${alt}" loading="lazy">`
                                                     : `[${alt}](${src})`));
  t = t.replace(/\[([^\]]+)\]\(\s*([^\s)]+)(?:\s+&quot;[^&]*&quot;)?\s*\)/g,
                (all, text, href) => stash(safeHref(href) ? `<a href="${href}" target="_blank" rel="noopener noreferrer">${text}</a>` : all));
  t = t.replace(/&lt;((?:https?:\/\/|mailto:)[^\s<>]+)&gt;/g, (_, u) => stash(`<a href="${u}" target="_blank" rel="noopener noreferrer">${u}</a>`));
  t = t.replace(/(^|[\s(（【])(https?:\/\/[^\s<>()\[\]{}"'，。；：！？、]+[^\s<>()\[\]{}"'.,;:!?，。；：！？、])/g,
                (all, pre, u) => pre + stash(`<a href="${u}" target="_blank" rel="noopener noreferrer">${u}</a>`));
  if (refs && refs.size) t = t.replace(/\[([^\[\]\u0000]+)\](?!\()(?:\[([^\[\]\u0000]*)\])?/g, (raw, title, id) => {
    const ref = refs.get(referenceKey(id || title));
    if (!ref) return raw;
    if (ref.url) {
      ref.used = true;
      return stash(`<a href="${esc(ref.url)}" target="_blank" rel="noopener noreferrer">${title}</a>`);
    }
    if (id !== undefined) return raw;
    const name = esc(tr("note.visit", "Footnote {n}", {n: ref.label}));
    return stash(`<sup><a data-note-link id="${ref.note}-ref-${++ref.count}" href="#${ref.note}" aria-label="${name}">${esc(ref.label)}</a></sup>`);
  });
  t = t.replace(/\*\*\*([^*\n]+)\*\*\*/g, "<strong><em>$1</em></strong>")
       .replace(/(\*\*|__)(?=\S)([\s\S]*?\S)\1/g, "<strong>$2</strong>")
       .replace(/(^|[^*\w])\*(?=\S)([^*\n]*\S)\*(?![*\w])/g, "$1<em>$2</em>")
       .replace(/(^|[^_\w])_(?=\S)([^_\n]*\S)_(?![\w])/g, "$1<em>$2</em>")
       .replace(/~~(?=\S)([\s\S]*?\S)~~/g, "<del>$1</del>")
       .replace(/==(?=\S)([\s\S]*?\S)==/g, "<mark>$1</mark>");
  return t.replace(/\u0000(\d+)\u0000/g, (_, i) => keep[+i]);
}
// A light syntax colouring for completed code blocks: comments, strings, numbers, keywords, function names.
// An unknown language is left as it is; a half-written block is never coloured.
const HL_FAMILY = (() => {
  const map = {js: ["js","javascript","jsx","ts","typescript","tsx","mjs","cjs"],
               py: ["py","python","ipython"],
               rust: ["rs","rust"],
               c: ["c","h","cpp","cc","cxx","c++","hpp","hh","cu","cuh","cuda"],
               go: ["go"],
               java: ["java","kt","kts","scala","cs","csharp","swift","m"],
               sh: ["sh","bash","zsh","fish","ps1","psm1","bat","cmd"],
               sql: ["sql"],
               data: ["json","jsonl","yaml","yml","toml","ini","cfg","conf","env"],
               html: ["html","htm","xml","svg","vue","svelte"],
               css: ["css","scss","less"]};
  const out = new Map();
  for (const [fam, names] of Object.entries(map)) for (const n of names) out.set(n.toLowerCase(), fam);
  return out;
})();
const HL_KEYWORDS = {
  js: "async await break case catch class const continue debugger default delete do else export extends finally for from function get if import in instanceof interface let new of return set static super switch this throw try typeof var void while with yield enum implements public private protected type namespace readonly true false null undefined NaN",
  py: "and as assert async await break class continue def del elif else except finally for from global if import in is lambda nonlocal not or pass raise return try while with yield True False None self cls",
  rust: "as async await break const continue crate dyn else enum extern fn for if impl in let loop match mod move mut pub ref return self Self static struct trait type unsafe use where while true false Some None Ok Err Vec String",
  c: "auto break case char const continue default do double else enum extern float for goto inline int long register restrict return short signed sizeof static struct switch typedef union unsigned void volatile while bool true false nullptr NULL new delete class template typename public private protected namespace using operator this virtual override final",
  go: "break case chan const continue default defer else fallthrough for func go goto if import interface map package range return select struct switch type var nil true iota string int int64 float64 byte rune error fmt",
  java: "abstract boolean break byte case catch char class const continue default do double else enum extends final finally float for goto if implements import instanceof int interface long native new package private protected public return short static super switch synchronized this throw throws transient try void volatile while var record sealed true false null",
  sh: "if then else elif fi for while until do done case esac function in select time return break continue export local readonly declare set source alias echo printf cd pushd popd exit sudo test Get-Set Write-",
  sql: "select from where insert into values update set delete create drop alter table add column primary key foreign references join left right inner outer full cross on group by order having limit offset union all distinct as begin end commit rollback savepoint grant revoke index view with like between is not null and or count sum avg min max case when then else end",
  data: "true false null",
};
const HL_COMMENT = {
  js: "\\/\\/[^\\n]*|\\/\\*[\\s\\S]*?\\*\\/",
  c: "\\/\\/[^\\n]*|\\/\\*[\\s\\S]*?\\*\\/",
  rust: "\\/\\/[^\\n]*|\\/\\*[\\s\\S]*?\\*\\/",
  go: "\\/\\/[^\\n]*|\\/\\*[\\s\\S]*?\\*\\/",
  java: "\\/\\/[^\\n]*|\\/\\*[\\s\\S]*?\\*\\/",
  py: "\#[^\\n]*",
  sh: "\#[^\\n]*",
  sql: "--[^\\n]*|\\/\\*[\\s\\S]*?\\*\\/",
  html: "\\<!--[\\s\\S]*?--\\>",
  css: "\\/\\*[\\s\\S]*?\\*\\/",
};
function hl(code, lang) {
  const fam = HL_FAMILY.get(String(lang || "").toLowerCase());
  if (!fam) return esc(code);
  const words = (HL_KEYWORDS[fam] || "").split(/\s+/).filter(Boolean).map((w) => w.replace(/[.*+?^${}()|[\]\\]/g, "\\$&"));
  const parts = [];
  if (HL_COMMENT[fam]) parts.push(`(?<c>${HL_COMMENT[fam]})`);
  parts.push('(?<s>"(?:[^"\\\\\\n]|\\\\.)*"|\'(?:[^\'\\\\\\n]|\\\\.)*\'|`(?:[^`\\\\\\n]|\\\\.)*`)');
  if (fam === "html") parts.push('(?<t><\\/?[A-Za-z][\\w:.-]*|\\/?>)');
  if (words.length) parts.push(`(?<k>\\b(?:${words.join("|")})\\b)`);
  parts.push('(?<n>\\b\\d[\\d_]*(?:\\.\\d+)?(?:[eE][+-]?\\d+)?\\b|\\b0[xXbB][0-9a-fA-F_]+\\b)');
  parts.push('(?<f>\\b[A-Za-z_$][\\w$]*(?=\\s*\\())');
  const re = new RegExp(parts.join("|"), "g");
  const CLASS_ORDER = ["c", "s", "t", "k", "n", "f"];
  let out = "", last = 0, m;
  while ((m = re.exec(code))) {
    if (m.index > last) out += esc(code.slice(last, m.index));
    const kind = CLASS_ORDER.find((g) => m.groups && m.groups[g] != null);
    out += kind ? `<span class="tk-${kind}">${esc(m[0])}</span>` : esc(m[0]);
    last = m.index + m[0].length;
    if (!m[0].length) re.lastIndex++;                                // never stall on an empty match
  }
  return out + esc(code.slice(last));
}
// An ```svg or ```html block that is complete gets a Preview button (serve/web/preview.js): the block's own code in a sandboxed
// frame, built when it is first opened and again when the theme changes. The state lives on the box (data-preview), so it
// resets if the answer is rebuilt. A page (html) can also be run WITH scripts, after a warning, one block at a time.
function pageTheme() {
  const root = document.documentElement;
  return {dark: root.dataset.theme === "dark", ink: getComputedStyle(root).getPropertyValue("--st-ink").trim()};
}
function fillPreview(fr, scripts, blank) {
  const box = fr.closest(".st-code");
  const doc = blank ? null : StrataPreview.previewDoc(fr.dataset.lang, box.querySelector("pre").textContent, scripts, pageTheme(), window);
  const nf = StrataPreview.makeFrame(doc, {scripts, title: fr.title, lang: fr.dataset.lang});
  fr.replaceWith(nf);
  box.classList.toggle("st-code--run", !!(doc && scripts));
  const rb = box.querySelector("[data-preview-scripts]");
  if (rb) {
    rb.setAttribute("aria-pressed", String(!!(doc && scripts)));
    rb.setAttribute("aria-label", doc && scripts ? tr("preview.stopScripts", "Stop scripts") : tr("preview.runScripts", "Run scripts"));
  }
}
function refreshPreviews() { for (const fr of document.querySelectorAll("iframe[data-opened]")) fillPreview(fr, fr.dataset.scripts === "1"); }
function codeBlock(lang, code, complete, streaming) {
  const ok = complete && StrataPreview.canPreview(lang || "", code);
  const kind = ok ? StrataPreview.kindOf(lang) : null;
  const label = kind === "svg" ? tr("preview.showSvg", "Preview the picture") : tr("preview.showPage", "Preview the page");
  const copy = complete ? tr("code.copy", "Copy code") : streaming ? tr("code.copySoFar", "Copy code so far") : tr("code.copyPartial", "Copy partial code");
  const status = complete ? "" : streaming ? tr("code.writing", "Writing…") : tr("code.partial", "Partial");
  const head = `<div class="st-code__head"><span>${esc(lang || tr("code.label", "code"))}</span>` +
    (status ? `<span class="st-code__status">${esc(status)}</span>` : "") + '<span class="st-code__btns">' +
    (kind === "page" ? `<button class="st-btn st-btn--icon" data-preview-scripts aria-label="${esc(tr("preview.runScripts", "Run scripts"))}" aria-pressed="false" title="${esc(tr("preview.runScripts", "Run scripts"))}">${icon("warning")}</button>` : "") +
    (ok ? `<button class="st-btn st-btn--icon" data-preview-toggle data-preview-label="${esc(label)}" aria-label="${esc(label)}" title="${esc(label)}" aria-pressed="false">${icon("image")}</button>` : "") +
    `<button class="st-btn st-btn--icon" data-code-copy aria-label="${esc(copy)}" title="${esc(copy)}">${icon("copy")}</button></span></div>`;
  const prev = ok ? `<div class="st-code__preview"><iframe sandbox="" title="${esc(kind === "svg" ? tr("preview.titleSvg", "Picture preview") : tr("preview.titlePage", "Page preview"))}" data-lang="${esc(lang)}"></iframe></div>` : "";
  return `<div class="st-code">${head}<pre><code>${hl(code, lang)}</code></pre>${prev}</div>`;
}
// Blocks: headings (h1-h6), thematic breaks, blockquotes, ordered/unordered lists with nesting and
// task items, tables with alignment, and paragraphs. Fenced code is taken out by markdown() first.
const RE_LIST = /^(\s*)([-*+]|\d{1,9}[.)])\s+(.*)$/;
const RE_HEAD = /^ {0,3}(#{1,6})\s+(.*?)\s*#*\s*$/;
const RE_HR = /^ {0,3}([-*_])(?:[ \t]*\1){2,}[ \t]*$/;
const RE_QUOTE = /^ {0,3}>\s?(.*)$/;
const indentOf = (l) => String(l).match(/^\s*/)[0].replace(/\t/g, "  ").length;
const isBlockStart = (l) => RE_LIST.test(l) || RE_HEAD.test(l) || RE_HR.test(l) || RE_QUOTE.test(l);
// a table row split at the pipes that are not escaped
function rowCells(row) {
  const s = String(row).trim().replace(/^\|/, "").replace(/\|$/, "");
  const cells = [];
  let cur = "";
  for (let i = 0; i < s.length; i++) {
    if (s[i] === "\\" && s[i + 1] === "|") { cur += "|"; i++; continue; }
    if (s[i] === "|") { cells.push(cur); cur = ""; continue; }
    cur += s[i];
  }
  cells.push(cur);
  return cells.map((c) => c.trim());
}
const looksLikeRow = (l) => /^\s*\|.*\|/.test(l) || (String(l).includes("|") && String(l).trim());
const isTableAt = (lines, i) => i + 1 < lines.length && looksLikeRow(lines[i]) &&
  /^[\s|:-]+$/.test(lines[i + 1]) && (lines[i + 1].includes("|") || lines[i].includes("|")) &&
  rowCells(lines[i + 1]).length >= 1 && rowCells(lines[i + 1]).every((c) => /^:?-{1,}:?$/.test(c));
function readTable(lines, i, refs) {
  const head = rowCells(lines[i]);
  const align = rowCells(lines[i + 1]).map((c) => (/^:(.*):$/.test(c) ? "center" : /:$/.test(c) ? "right" : ""));
  let html = `<table><thead><tr>${head.map((c, k) => `<th${align[k] ? ` class="al-${align[k]}"` : ""}>${inline(c, refs)}</th>`).join("")}</tr></thead><tbody>`;
  i += 2;
  while (i < lines.length && looksLikeRow(lines[i]) && lines[i].trim() && !RE_HEAD.test(lines[i])) {
    const cells = rowCells(lines[i]);
    html += `<tr>${head.map((_, k) => `<td${align[k] ? ` class="al-${align[k]}"` : ""}>${inline(cells[k] || "", refs)}</td>`).join("")}</tr>`;
    i++;
  }
  return {html: html + "</tbody></table>", next: i};
}
function readList(lines, i, refs) {
  const base = indentOf(lines[i]);
  const first = lines[i].match(RE_LIST);
  const ordered = /\d/.test(first[2]);
  const start = ordered ? parseInt(String(first[2]).replace(/[.)]/g, ""), 10) || 1 : 1;
  const items = [];
  const pushItem = (text) => {
    const task = text.match(/^\[([ xX])\]\s+([\s\S]*)$/);
    items.push(task ? {text: task[2], checked: task[1] !== " ", children: []} : {text, checked: null, children: []});
  };
  while (i < lines.length) {
    const l = lines[i];
    if (!l.trim()) {
      const nx = lines[i + 1];
      if (nx && nx.trim() && (RE_LIST.test(nx) && indentOf(nx) >= base || indentOf(nx) > base)) { i++; continue; }
      break;
    }
    const ind = indentOf(l);
    const m = l.match(RE_LIST);
    if (m && ind === base) {
      if (/\d/.test(m[2]) !== ordered) break;                     // another list type ends this one
      pushItem(m[3]); i++; continue;
    }
    if (m && ind > base && items.length) { const sub = readList(lines, i, refs); items[items.length - 1].children.push(sub.html); i = sub.next; continue; }
    if (!m && items.length && ind > base) { items[items.length - 1].text += " " + l.trim(); i++; continue; }   // lazy continuation
    if (!m && items.length && ind === base && !isBlockStart(l)) { items[items.length - 1].text += " " + l.trim(); i++; continue; }
    break;
  }
  const lis = items.map((it) => {
    const body = `${inline(it.text, refs)}${it.children.join("")}`;
    return it.checked === null ? `<li>${body}</li>`
         : `<li class="task"><input type="checkbox"${it.checked ? " checked" : ""} disabled aria-hidden="true">${body}</li>`;
  }).join("");
  const tag = ordered ? "ol" : "ul";
  return {html: `<${tag}${ordered && start !== 1 ? ` start="${start}"` : ""}>${lis}</${tag}>`, next: i};
}
function blockLines(lines, refs, top) {
  const out = [];
  const para = [];
  const flush = () => { if (para.length) { out.push(`<p>${para.map((l) => inline(l, refs)).join("<br>")}</p>`); para.length = 0; } };
  let i = 0;
  while (i < lines.length) {
    const l = lines[i];
    if (!l.trim()) { flush(); i++; continue; }
    let m;
    // A reference definition is consumed where it stands (it was indexed before the blocks ran).
    if (top && refs && l.includes("]:") && definition(l)) { flush(); i++; continue; }
    if ((m = l.match(RE_HEAD))) { flush(); const n = m[1].length; out.push(`<h${n}>${inline(m[2], refs)}</h${n}>`); i++; continue; }
    if (RE_HR.test(l)) { flush(); out.push("<hr>"); i++; continue; }
    if ((m = l.match(RE_QUOTE))) {
      flush();
      const buf = [];
      while (i < lines.length) {
        const q = String(lines[i]).match(RE_QUOTE);
        if (q) { buf.push(q[1]); i++; continue; }
        if (buf.length && lines[i].trim() && !isBlockStart(lines[i])) { buf.push(lines[i].trim()); i++; continue; }  // lazy quote
        break;
      }
      out.push(`<blockquote>${blockLines(buf, refs, false)}</blockquote>`);
      continue;
    }
    if (isTableAt(lines, i)) { flush(); const t = readTable(lines, i, refs); out.push(t.html); i = t.next; continue; }
    if (RE_LIST.test(l)) { flush(); const r = readList(lines, i, refs); out.push(r.html); i = r.next; continue; }
    para.push(l); i++;
  }
  flush();
  return out.join("");
}
function blocks(text, refs, top) { return blockLines(String(text).split("\n"), refs, top !== false); }
function markdown(text, opts = {}) {
  const src = String(text);
  let refs = null;
  if (/^ {0,3}\[[^\[\]\n]+\]:[ \t]/m.test(src)) {
    refs = new Map();
    let inFence = null;
    for (const line of src.split("\n")) {
      if (inFence) {
        const close = line.match(/^ {0,3}(`{3,}|~{3,})[ \t]*$/);
        if (close && close[1][0] === inFence[0] && close[1].length >= inFence.length) inFence = null;
        continue;
      }
      const fence = line.match(/^ {0,3}(`{3,}|~{3,})[^\n]*$/);
      if (fence) { inFence = fence[1]; continue; }
      if (!line.includes("]:")) continue;
      const def = definition(line);
      if (!def) continue;
      const key = referenceKey(def.body ? "^" + def.label : def.label);
      if (refs.has(key)) continue;
      if (def.body) { def.note = `answer-${opts.index || 0}-note-${refs.size}`; def.count = 0; }
      refs.set(key, def);
    }
    if (!refs.size) refs = null;
  }
  let html = "", rest = src;
  for (;;) {
    const m = rest.match(/(^|\n)( {0,3})(`{3,}|~{3,})([^\n`]*)\n/);
    if (!m) { html += blocks(rest, refs, true); break; }
    html += blocks(rest.slice(0, m.index + m[1].length), refs, true);
    rest = rest.slice(m.index + m[0].length);
    const marker = m[3][0] === "`" ? "`" : "~", len = m[3].length, lang = (m[4] || "").trim();
    const end = rest.match(new RegExp("^ {0,3}" + marker + "{" + len + ",}[ \\t]*(?:\\n|$)", "m"));
    if (!end) { html += codeBlock(lang, rest, false, !!opts.streaming); break; }      // still streaming: no preview of a half-written block
    html += codeBlock(lang, rest.slice(0, end.index), true);
    rest = rest.slice(end.index + end[0].length);
  }
  if (refs) for (const ref of refs.values()) {
    if (ref.url) {
      if (!ref.used) html += `<p>[${esc(ref.label)}]: <a href="${esc(ref.url)}" target="_blank" rel="noopener noreferrer">${esc(ref.url)}</a></p>`;
      continue;
    }
    const back = esc(tr("note.return", "Back to reference {n}", {n: ref.label}));
    const link = ref.count ? ` <a data-note-link href="#${ref.note}-ref-1" aria-label="${back}">↩</a>` : "";
    html += `<p class="answer-note" tabindex="-1" id="${ref.note}">${esc(ref.label)}. ${inline(ref.body, refs)}${link}</p>`;
  }
  return html;
}

// ------------------------------------------------------------------ Chat
// The sampling shown until the user changes it is the model card's thinking set. Untouched, the page sends NO sampling
// fields: the server picks the card's set for the request's thinking state (thinking 1.0 / 0.95 / 20, not thinking
// 0.7 / 0.8 / 20 with a presence penalty). Before 0.1.45 the page sent 0.6 itself; a stored 0.6 with the other two
// values untouched counts as "not set" too.
const DEFAULTS = {thinking: "high", temperature: 1.0, top_p: 0.95, top_k: 20, max: "", seed: "", show: true, esp: true, mcp: true, math: true,
                  chatList: true, chatEdit: true, whileBusy: "wait", agentTuning: false};
const OLD_DEFAULT_TEMPERATURE = 0.6;
function samplingUntouched(s) {
  const t = +s.temperature;
  return (t === DEFAULTS.temperature || t === OLD_DEFAULT_TEMPERATURE) && +s.top_p === DEFAULTS.top_p && +s.top_k === DEFAULTS.top_k;
}
let settings = {...DEFAULTS, ...store.get("sampling", {})};
if (samplingUntouched(settings)) settings.temperature = DEFAULTS.temperature;
// The saved-chats list and the edit actions are on by default: they are the baseline of this
// page, and a reader who wants the single-chat page can still switch them off.
const UI_REV = 4;
if ((store.get("uiRev", 0) || 0) < 2) {
  settings.chatList = true;
  settings.chatEdit = true;
  store.set("sampling", settings);
}
if ((store.get("uiRev", 0) || 0) < 3) {
  store.set("lang", DEFAULT_LANG);            // the page's language is Chinese unless the reader changes it
}
if ((store.get("uiRev", 0) || 0) < 4) {
  settings.math = true;                      // answers carry LaTeX: equations are drawn, offline
  store.set("sampling", settings);
  store.set("uiRev", UI_REV);
}
let messages = store.get("chat", []);   // the open chat's messages (chats-ui.js: with the saved-chats list on, also that chat's own)
let attachments = [];                 // {name, url}
let busy = null;                      // {controller, msg, cut, cutAfterTool}
let pending = null;                   // a message parked while an answer is written: {text, images, files, mode}
function timeStr(t) { return new Date(t).toLocaleTimeString([], {hour: "2-digit", minute: "2-digit"}); }

function msgEl(m, i) {
  const el = document.createElement("div");
  el.className = `st-msg st-msg--${m.role}`;
  el.dataset.i = i;
  if (m.role === "user") {
    if (m.files && m.files.length) {
      const wrap = document.createElement("div");
      wrap.className = "msg-images";
      for (const f of m.files) {
        const c = document.createElement("span");
        c.className = "chip";
        c.innerHTML = icon("attach", "st-icon st-icon--sm");
        c.append(f.name);
        wrap.appendChild(c);
      }
      el.appendChild(wrap);
    }
    if (m.images && m.images.length) {
      const wrap = document.createElement("div");
      wrap.className = "msg-images";
      for (const im of m.images) {
        const shownSrc = im.url || (StrataHistory.validThumb(im.thumb) ? im.thumb : "");   // a stored preview only when it is one this page makes
        if (shownSrc) { const img = document.createElement("img"); img.src = shownSrc; img.alt = im.name || tr("chat.image", "image"); wrap.appendChild(img); }  // the session keeps the original, a reloaded chat shows the small preview
        else { const c = document.createElement("span"); c.className = "chip"; c.innerHTML = icon("image", "st-icon st-icon--sm"); c.append(im.name || tr("chat.image", "image")); wrap.appendChild(c); }
      }
      el.appendChild(wrap);
    }
    const b = document.createElement("div");
    b.className = "st-bubble";
    b.textContent = m.text;
    el.appendChild(b);
    const meta = document.createElement("div");
    meta.className = "st-msg__meta";
    meta.textContent = `${tr("chat.you", "You")} · ${timeStr(m.time)}`;
    el.appendChild(meta);
  } else {
    el.innerHTML = `<details class="st-collapse think" hidden><summary>${icon("thinking", "st-icon st-icon--sm")}<span class="think-title"></span>` +
      `${icon("chevron", "st-icon st-icon--sm st-chev")}</summary><div class="st-collapse__body thinking"></div></details>` +
      `<div class="st-bubble"></div><div class="st-msg__meta"><span class="meta-text"></span>` +
      `<button class="st-btn st-btn--secondary msg-finish" type="button" data-msg-finish hidden ` +
      `title="${esc(tr("chat.finishFromThinkingTitle", "Write an answer from what the model worked out before you stopped it. It doesn't think any further."))}">` +
      `${esc(tr("chat.finishFromThinking", "Answer from this thinking"))}</button></div>`;
    // the thinking text is followed while it streams, and left alone once the reader scrolls it by hand
    const thinkBody = el.querySelector(".thinking");
    thinkBody.addEventListener("scroll", () => {
      const atBottom = thinkBody.scrollHeight - thinkBody.scrollTop - thinkBody.clientHeight < 24;
      thinkBody.dataset.userScrolled = atBottom ? "" : "1";
    }, {passive: true});
  }
  const actions = msgActions(m, i);                 // copy always; edit / regenerate / rewind when switched on
  if (actions) el.appendChild(actions);
  if (m.role !== "user") updateAssistant(el, m, false);
  return el;
}
// One MCP tool call in the answer: a compact block (name, state, a one-line preview) that opens to the arguments and
// the result as the model read it.  Its body is built only while open: a result can be 20,000 characters.
const TOOL_STATE = {writing: ["st-badge--reading", () => tr("tool.writing", "Writing")], running: ["st-badge--generating", () => tr("tool.running", "Running")],
                    done: ["", () => tr("tool.done", "Done")], error: ["st-badge--error", () => tr("tool.error", "Error")],
                    skipped: ["st-badge--queued", () => tr("tool.skipped", "Not run")]};
function toolHtml(t, k) {
  if (t.agent) return agentToolHtml(t, k);
  const [cls, labelOf] = TOOL_STATE[t.state] || ["", () => t.state];
  const label = labelOf();
  const args = t.arguments == null ? "" : JSON.stringify(t.arguments, null, 2);
  const preview = t.result != null ? t.result : args.replace(/\s+/g, " ");
  let body = "";
  if (t.open) {
    body = `<div class="tool-call__label">${esc(tr("tool.arguments", "Arguments"))}</div><pre class="tool-call__pre">${esc(args || tr("tool.beingWritten", "(being written)"))}</pre>`;
    if (t.result != null) {
      body += `<div class="tool-call__label">${esc(t.ok ? tr("tool.result", "Result") : tr("tool.error", "Error"))}${t.chars ? ` · ${esc(tr("tool.chars", "{n} characters", {n: fmt(t.chars)}))}` : ""}` +
              `${t.truncated ? esc(tr("tool.cut", ", cut for the model")) : ""}</div><pre class="tool-call__pre">${esc(t.result)}</pre>`;
    }
  }
  return `<details class="st-collapse tool-call" data-tool="${k}" data-state="${esc(t.state)}"${t.open ? " open" : ""}>` +
    `<summary>${icon("tool", "st-icon st-icon--sm")}<span class="tool-call__name" title="${esc(t.name || "")}">${esc(t.tool || t.name || "tool")}</span>` +
    (t.server ? `<span class="muted small">${esc(t.server)}</span>` : "") +
    `<span class="tool-call__preview muted">${esc(preview.slice(0, 200))}</span>` +
    `<span class="st-badge ${cls}">${esc(label)}</span>${t.ms != null && t.state !== "skipped" ? `<span class="muted small">${fmt(t.ms / 1000, 1)} s</span>` : ""}` +
    `${icon("chevron", "st-icon st-icon--sm st-chev")}</summary><div class="st-collapse__body">${body}</div></details>`;
}
// Raster tool results are same-origin cached files; credentials stay in request headers.
const mediaBlobs = new Map();
let mediaEpoch = 0;
function clearToolMedia() {
  mediaEpoch++;
  for (const pending of mediaBlobs.values()) pending.then((url) => URL.revokeObjectURL(url), () => {});
  mediaBlobs.clear();
}
window.addEventListener("pagehide", clearToolMedia);
window.addEventListener("pageshow", (event) => { if (event.persisted) hydrateToolImages(document); });
function safeToolMedia(url) { return typeof url === "string" && /^tool-media\/[0-9a-f]{64}\.(png|jpg|webp)$/.test(url); }
function toolImages(t) {
  return (t.images || []).filter((im) => safeToolMedia(im.url)).map((im) =>
    `<figure class="tool-image"><img data-tool-image="${esc(im.url)}" alt="Tool image" loading="lazy">` +
    `<figcaption><a class="st-btn" data-tool-download="${esc(im.url)}" download="${esc(im.name || "generated-image.png")}">Download image</a></figcaption></figure>`).join("");
}
function hydrateToolImages(root) {
  root.querySelectorAll("[data-tool-image]").forEach((img) => {
    const url = img.dataset.toolImage, epoch = mediaEpoch;
    if (!safeToolMedia(url)) return;
    if (!mediaBlobs.has(url)) mediaBlobs.set(url, fetch(url, {headers: headers()}).then((r) => {
      if (!r.ok) throw new Error("Image unavailable");
      return r.blob();
    }).then((b) => URL.createObjectURL(b)).catch((e) => {if (epoch === mediaEpoch) mediaBlobs.delete(url); throw e;}));
    mediaBlobs.get(url).then((blob) => {
      if (epoch !== mediaEpoch || !img.isConnected) return;
      img.src = blob;
      const a = img.closest("figure").querySelector("[data-tool-download]");
      a.href = blob;
    }).catch(() => { img.alt = "Image unavailable; try refreshing"; });
  });
}
// the answer's text with the tool blocks where the model called them
// math (opt-in, serve/web/math.js): formulas become placeholders before the Markdown runs and are drawn after it
function answerMarkdown(text, streaming = false) {
  return settings.math ? StrataMath.markdown(text, (part) => markdown(part, {streaming}))
                       : markdown(text, {streaming});
}
function answerHtml(m, live = false) {
  const segs = answerSegments(m, live);
  return segs.map((seg) => seg.kind === "text" ? answerMarkdown(seg.text, live) : seg.html).join("");
}

// In an agent turn each round's reasoning is its own collapsible block, interleaved with the tool
// calls and narration text in the order they happened (thinking, then text, then tools, per round).
function thinkChunkHtml(text, start, m) {
  const key = String(start);
  const open = m.thinkOpen && m.thinkOpen[key] !== undefined ? !!m.thinkOpen[key] : !!settings.show;
  return `<details class="st-collapse st-think-chunk" data-think="${key}"${open ? " open" : ""}>` +
    `<summary>${icon("thinking", "st-icon st-icon--sm")}<span class="think-chunk__title">${esc(tr("think.chunk", "思考"))}</span>` +
    `${icon("chevron", "st-icon st-icon--sm st-chev")}</summary>` +
    `<div class="think-chunk__body">${esc(text)}</div></details>`;
}

// Assistant answers are rendered as segments (thinking / text / card / group). Each segment keeps
// its DOM node while its HTML is unchanged, so token streaming only touches the trailing segment
// (no flicker, expanded details stay open, scroll does not jump).
function answerSegments(m, live) {
  const tools = m.tools || [];
  const reason = m.agentMode ? (m.reasoning || "") : "";
  if (!tools.length && !m.agentMode) return [{key: "seg0", kind: "text", text: m.text || ""}];
  const segs = [];
  const clamp = (v, lo, hi) => Math.min(Math.max(v || 0, lo), hi);
  const pushThink = (from, to) => {
    if (to <= from) return;
    const text = reason.slice(from, to).trim();
    if (!text) return;
    segs.push({key: `seg${segs.length}`, kind: "think", html: thinkChunkHtml(text, from, m)});
  };
  let pos = 0, rpos = 0;
  for (let k = 0; k < tools.length; k++) {
    const t = tools[k];
    const at = clamp(t.at, pos, m.text.length);
    const rat = clamp(t.rat, rpos, reason.length);
    const group = [t];
    let j = k + 1;
    if (t.agent && t.round != null) {
      while (j < tools.length) {
        const u = tools[j];
        if (u.agent && u.round != null && clamp(u.at, pos, m.text.length) === at && clamp(u.rat, rpos, reason.length) === rat) { group.push(u); j++; } else break;
      }
    }
    pushThink(rpos, rat);
    rpos = rat;
    if (at > pos) segs.push({key: `seg${segs.length}`, kind: "text", text: m.text.slice(pos, at)});
    pos = at;
    const tail = live && j === tools.length && m.text.length <= at && reason.length <= rat;
    const html = (t.agent && t.round != null && group.length > 1) ? agentGroupHtml(group, k, tail) : toolHtml(t, k) + toolImages(t);
    segs.push({key: `seg${segs.length}`, kind: "tool", html});
    k = j - 1;
  }
  pushThink(rpos, reason.length);
  if (pos < m.text.length || !segs.length) segs.push({key: `seg${segs.length}`, kind: "text", text: m.text.slice(pos)});
  return segs;
}

function renderAssistantContent(bubble, m, live) {
  bubble.dataset.segmented = "1";
  const segs = answerSegments(m, live);
  const old = new Map();
  for (const child of Array.from(bubble.children)) {
    if (child.dataset && child.dataset.segk !== undefined) old.set(child.dataset.segk, child);
    else child.remove();
  }
  const nodes = [];
  for (const seg of segs) {
    const html = seg.kind === "text" ? answerMarkdown(seg.text, live) : seg.html;
    let node = old.get(seg.key);
    if (node) old.delete(seg.key);
    if (!node || node._segHtml !== html) {
      const fresh = document.createElement("div");
      fresh.className = "st-seg";
      fresh.dataset.segk = seg.key;
      fresh._segHtml = html;
      fresh.innerHTML = html;
      hydrateToolImages(fresh);
      if (settings.math) StrataMath.hydrate(fresh);
      if (seg.kind === "think") {
        for (const body of fresh.querySelectorAll(".think-chunk__body")) {
          const atBottom = body.scrollHeight - body.scrollTop - body.clientHeight < 24;
          if (body.dataset.holdBottom === "1" && atBottom) body.scrollTop = body.scrollHeight;
        }
      }
      if (node) node.replaceWith(fresh);
      node = fresh;
    }
    nodes.push(node);
  }
  for (const gone of old.values()) gone.remove();
  let ref = bubble.firstElementChild;
  for (const node of nodes) {
    if (node === ref) { ref = ref.nextElementSibling; continue; }
    bubble.insertBefore(node, ref || null);
  }
  while (ref) {
    if (!nodes.includes(ref)) { const next = ref.nextElementSibling; ref.remove(); ref = next; }
    else ref = ref.nextElementSibling;
  }
}

// The live elapsed label of a running tool group ticks once a second without re-rendering.
let agentTickTimer = null;
function ensureAgentTicker() {
  if (agentTickTimer) return;
  agentTickTimer = setInterval(() => {
    let any = false;
    for (const el of document.querySelectorAll(".agent-group .agent-elapsed")) {
      const start = +el.dataset.start || 0;
      if (start > 0) { el.textContent = agentFmtDuration(performance.now() - start); any = true; }
    }
    if (!any) { clearInterval(agentTickTimer); agentTickTimer = null; }
  }, 1000);
}
function stopAgentTicker() {
  if (agentTickTimer) { clearInterval(agentTickTimer); agentTickTimer = null; }
}
// a tool event from the stream (the `strata_mcp` field of a chunk)
function onTool(m, x) {
  if (x.event === "limit") { m.limit = x.max_rounds; return; }
  m.tools = m.tools || [];
  let t = m.tools.find((y) => y.id === x.id);
  if (!t) { t = {id: x.id, name: x.name, at: m.text.length, rat: m.reasoning.length, state: "writing"}; m.tools.push(t); }
  if (x.event === "call") {
    Object.assign(t, {name: x.name, server: x.server, tool: x.tool, arguments: x.arguments, round: x.round, state: "running"});
  } else if (x.event === "result") {
    Object.assign(t, {result: x.text, ok: x.ok, chars: x.chars, truncated: x.truncated, ms: x.ms, images: x.images || [], vision: x.vision === true,
                      state: x.skipped ? "skipped" : x.ok ? "done" : "error"});
  }
}
function updateAssistant(el, m, streaming) {
  const det = el.querySelector("details.think");
  if (!streaming) {
    // A saved chat from a turn that was cut off mid-call: nothing is running any more.
    for (const t of m.tools || []) if (t.state === "running" || t.state === "writing") {
      t.state = "error"; t.ok = false; t.result = t.result || AGENT_ABORTED_RESULT;
      t.finishedAt = t.finishedAt || t.startedAt || performance.now();
    }
  }
  const toolsRunning = (m.tools || []).some((t) => t.state === "running");
  if (m.agentMode) {
    det.hidden = true;
  } else if (m.reasoning) {
    det.hidden = false;
    const thinkingNow = streaming && !toolsRunning && !m.text && !m.fromThinking;   // finishing a stopped reply thinks no further (#5508)
    el.querySelector(".think-title").textContent = thinkingNow ? tr("think.now", "Thinking…") :
      m.thinkSecs != null ? tr("think.for", "Thought for {s} s", {s: fmt(m.thinkSecs, 1)}) : tr("think.done", "Thoughts");
    const body = el.querySelector(".thinking");
    if (det.open || thinkingNow) {
      body.textContent = m.reasoning;
      if (thinkingNow && (det.open || settings.show) && !body.dataset.userScrolled) body.scrollTop = body.scrollHeight;
    } else body.dataset.pending = "1";
    // open while it streams (if wanted), closed once the answer starts - unless the user toggled it themselves
    if (thinkingNow && settings.show && !det.dataset.touched && !det.open) { det._auto = true; det.open = true; }
    if (!thinkingNow && det.open && !det.dataset.touched) { det._auto = true; det.open = false; }
  }
  const bubble = el.querySelector(".st-bubble");
  const live = streaming && busy && busy.msg === m;
  if (m.error) {
    if (m.text || (m.tools && m.tools.length)) {
      bubble.innerHTML = "";
      renderAssistantContent(bubble, m, false);
      const err = document.createElement("div");
      err.className = "msg-error";
      err.textContent = m.error;
      bubble.appendChild(err);
    } else {
      bubble.innerHTML = `<div class="msg-error"></div>`;
      bubble.firstChild.textContent = m.error;
    }
    bubble.classList.remove("cursor");
  } else if (!m.agentMode && !m.text && streaming && !(m.tools && m.tools.length)) {
    bubble.innerHTML = m.reasoning ? `<span class="muted cursor">${esc(tr("chat.writing", "Writing"))}</span>` : `<span class="cursor"></span>`;
  } else if ((m.tools && m.tools.length) || m.agentMode) {
    renderAssistantContent(bubble, m, live);
    if (streaming && !toolsRunning) bubble.classList.add("cursor"); else bubble.classList.remove("cursor");
    if (toolsRunning) ensureAgentTicker();
  } else {
    if (bubble.dataset.segmented) { bubble.innerHTML = ""; delete bubble.dataset.segmented; }
    bubble.innerHTML = answerHtml(m, streaming);
    hydrateToolImages(bubble);
    if (settings.math) StrataMath.hydrate(bubble);
    if (streaming) bubble.classList.add("cursor"); else bubble.classList.remove("cursor");
  }
  el.querySelector(".meta-text").textContent = m.meta || (streaming ? "" : m.stopped ? tr("chat.stopped", "Stopped") : "");
  el.querySelectorAll("[data-msg-copy]").forEach((b) => { b.hidden = streaming || !m.text; b.disabled = streaming || !m.text; });
  const finish = el.querySelector("[data-msg-finish]");
  if (finish) finish.hidden = streaming || !canFinishFromThinking(m);
}
function currentTitle() {
  return H.chatTitle(chat || {title: "", messages}, tr("chat.untitled", "New chat"));
}
function renderChatHead() {
  const title = $("chat-title"), sub = $("chat-sub");
  if (title) title.textContent = currentTitle();
  if (sub) {
    const ctx = (lastMetrics && lastMetrics.engine && lastMetrics.engine.max_context) || healthContext();
    sub.textContent = [health.model || "Strata", ctx ? tr("chat.subContext", "{n} context", {n: ctxfmt(ctx)}) : null,
                       tr("chat.subLocal", "local")].filter(Boolean).join(" · ");
  }
  renderContextChip((lastMetrics && lastMetrics.live) || null, (lastMetrics && lastMetrics.engine) || null);
}
function renderContextChip(live, eng) {
  const el = $("chat-ctx");
  if (!el) return;
  // Only our own turn's live counters, or the last turn this conversation's messages actually ran;
  // m.requests[0] belongs to whatever client made the last request on the server.
  let used = 0;
  if (busy != null && live && (live.state === "reading" || live.state === "generating")) used = (live.prompt_tokens || 0) + (live.generated || 0);
  else for (let i = messages.length - 1; i >= 0; i--) {
    const m = messages[i];
    if (m && m.role === "assistant" && m.ctxTokens) { used = m.ctxTokens; break; }
  }
  const ctx = (eng && eng.max_context) || healthContext();
  el.textContent = used && ctx
    ? tr("chat.ctxChip", "上下文 {used} / {ctx}", {used: kfmt(used), ctx: kfmt(ctx)})
    : tr("chat.ctxChipEmpty", "上下文 –");
  el.title = tr("chat.ctxTitle", "{used} of {ctx} tokens in this conversation, as the server counted them.", {used: fmt(used), ctx: fmt(ctx)});
}
function renderComposerLive(live) {
  const el = $("composer-live");
  if (!el) return;
  const state = live && live.state;
  if (state === "reading") {
    el.hidden = false;
    el.textContent = live.prompt_total ? `${kfmt(live.prompt_read || 0)} / ${kfmt(live.prompt_total)} tok` : tr("composer.reading", "reading…");
  } else if (state === "generating") {
    el.hidden = false;
    el.textContent = `${kfmt(live.generated || 0)} tok · ${fmt(live.tok_s, 1)} t/s`;
  } else {
    el.hidden = true;
  }
}
function renderChat() {
  const chat = $("chat");
  chat.querySelectorAll(".st-msg").forEach((e) => e.remove());
  $("chat-empty").hidden = messages.length > 0;
  messages.forEach((m, i) => chat.appendChild(msgEl(m, i)));
  renderSidebar();
  renderParent();
  renderUndoBar();
  renderChatHead();
  scrollDown(true);
}
// Follow the answer while the reader has not left (#4014). Asking "am I within 120 px of the bottom?" on every frame pulled
// the view back after every wheel notch (a notch is about 100 px), so scrolling up during a long answer only worked by
// dragging the scrollbar. Now the reader's own input lets go (wheel up, a finger or a key moving up, the scrollbar), and a
// scroll back to the bottom follows again.
let stickToBottom = true, lastReaderInput = 0;
const FOLLOW_SLACK = 24, FAR_AWAY = 400, INPUT_WINDOW_MS = 400;
function followAfterScroll(distance, wasFollowing, msSinceInput) {
  if (distance <= FOLLOW_SLACK) return true;
  if (msSinceInput <= INPUT_WINDOW_MS || distance > FAR_AWAY) return false;
  return wasFollowing;
}
function updateScrollBtn() {
  const s = $("chat-scroll"), b = $("scroll-bottom");
  if (!s || !b) return;
  const away = s.scrollHeight - s.scrollTop - s.clientHeight;
  b.hidden = stickToBottom || away < 240;
}
function scrollDown(force) {
  const s = $("chat-scroll");
  if (force) stickToBottom = true;
  if (stickToBottom) s.scrollTop = s.scrollHeight;
  updateScrollBtn();
}
(function watchReader() {
  const s = $("chat-scroll");
  const touch = () => { lastReaderInput = Date.now(); };
  s.addEventListener("wheel", (e) => { touch(); if (e.deltaY < 0 && s.scrollTop > 0) stickToBottom = false; }, {passive: true});
  s.addEventListener("touchmove", touch, {passive: true});
  s.addEventListener("pointerdown", touch, {passive: true});
  s.addEventListener("keydown", (e) => {
    touch();
    if (["PageUp", "ArrowUp", "Home"].includes(e.key) && e.target === s && s.scrollTop > 0) stickToBottom = false;
  });
  s.addEventListener("scroll", () => {
    stickToBottom = followAfterScroll(s.scrollHeight - s.scrollTop - s.clientHeight, stickToBottom, Date.now() - lastReaderInput);
    updateScrollBtn();
  }, {passive: true});
})();
$("scroll-bottom").onclick = () => { scrollDown(true); $("input").focus(); };

$("chat").addEventListener("click", (e) => {
  const note = e.target.closest("[data-note-link]");
  if (note) {
    e.preventDefault();
    const target = document.getElementById(note.hash.slice(1));
    if (!target || !note.closest(".st-bubble").contains(target)) return;
    if (note.id) { const back = target.querySelector("[data-note-link]"); if (back) back.setAttribute("href", "#" + note.id); }
    stickToBottom = false;
    lastReaderInput = Date.now();
    target.focus({preventScroll: true});
    target.scrollIntoView({block: "nearest"});
    return;
  }
  const cc = e.target.closest("[data-code-copy]");
  if (cc) { copyText(cc.closest(".st-code").querySelector("pre").textContent, cc); return; }
  // an svg/html block: flip between its code and its sandboxed preview. Closing the preview also turns scripts off.
  const pv = e.target.closest("[data-preview-toggle]");
  if (pv) {
    const box = pv.closest(".st-code");
    const on = box.dataset.preview === "true";
    if (on) delete box.dataset.preview; else box.dataset.preview = "true";
    pv.setAttribute("aria-pressed", String(!on));
    pv.setAttribute("aria-label", on ? pv.dataset.previewLabel : tr("preview.showCode", "Show the code"));
    const fr = box.querySelector("iframe");
    if (on) fillPreview(fr, false, true);
    else if (!fr.dataset.opened) fillPreview(fr, false);
    return;
  }
  const rs = e.target.closest("[data-preview-scripts]");
  if (rs) {
    const fr = rs.closest(".st-code").querySelector("iframe");
    const run = fr.dataset.scripts !== "1";
    if (run && !confirm(tr("preview.confirm", "Run this code with scripts?\n\nIt runs in your browser, cut off from this chat and from the network, but it can still freeze the tab, and it is code the model wrote.\n\nOnly this block, and only until you close the preview."))) return;
    fillPreview(fr, run);
    return;
  }
  const mc = e.target.closest("[data-msg-copy]");
  if (mc) { const i = +mc.closest(".st-msg").dataset.i; copyText(messages[i].text, mc); return; }
  const mf = e.target.closest("[data-msg-finish]");
  if (mf) { const m = messages[+mf.closest(".st-msg").dataset.i]; if (m) finishFromThinking(m); return; }
  // a tool block: its open state lives in the message (the answer is rebuilt while it streams), so the click sets it
  const thSum = e.target.closest(".st-think-chunk > summary");
  if (thSum) {
    e.preventDefault();
    const el = thSum.closest(".st-msg"), m = messages[+el.dataset.i];
    if (!m) return;
    m.thinkOpen = m.thinkOpen || {};
    m.thinkOpen[thSum.parentElement.dataset.think] = !thSum.parentElement.open;
    updateAssistant(el, m, !!busy && busy.msg === m);
    return;
  }
  const grpSum = e.target.closest(".agent-group > summary");
  if (grpSum) {
    e.preventDefault();
    const el = grpSum.closest(".st-msg"), m = messages[+el.dataset.i], t = m && m.tools && m.tools[+grpSum.parentElement.dataset.group];
    if (!t) return;
    t.groupOpen = !grpSum.parentElement.open;
    updateAssistant(el, m, !!busy && busy.msg === m);
    return;
  }
  const sum = e.target.closest(".tool-call > summary");
  if (sum) {
    e.preventDefault();
    const el = sum.closest(".st-msg"), m = messages[+el.dataset.i], k = +sum.parentElement.dataset.tool;
    const t = m && m.tools && m.tools[k];
    if (!t) return;
    t.open = !t.open;
    if (t.agent && t.round != null && m.tools.length) {
      let lead = k;
      while (lead > 0) {
        const u = m.tools[lead - 1], cur = m.tools[lead];
        if (u.agent && u.round === cur.round && u.at === cur.at) lead -= 1; else break;
      }
      if (m.tools[lead]) m.tools[lead].groupOpen = true;
    }
    updateAssistant(el, m, !!busy && busy.msg === m);
  }
});
$("chat").addEventListener("toggle", (e) => {
  const d = e.target;
  if (d.tagName !== "DETAILS" || !d.classList.contains("think")) return;
  if (d._auto) { d._auto = false; return; }          // our own open/close, not the user's
  d.dataset.touched = "1";
  const body = d.querySelector(".thinking");
  if (d.open && body.dataset.pending) { body.textContent = messages[+d.closest(".st-msg").dataset.i].reasoning; delete body.dataset.pending; }
}, true);

function apiMessages() {
  const out = [];
  for (const m of messages) {
    if (m.role === "user") {
      const imgs = (m.images || []).filter((i) => i.url);
      const text = userText(m);
      out.push({role: "user", content: imgs.length ? [{type: "text", text},
        ...imgs.map((i) => ({type: "image_url", image_url: {url: i.url}}))] : text});
    } else if (!(busy && busy.msg === m)) {            // the answer being asked for now is not history yet
      out.push(...assistantMessages(m));
    }
  }
  return out;
}
// An answer that used MCP tools goes back as the model wrote it: per round the text before the calls, the calls and
// their results (as the model read them), then the rest - so the next question can build on what the tools found.
function assistantMessages(m) {
  const ran = (m.tools || []).filter((t) => t.round != null && t.result != null && t.state !== "skipped");
  // #1392: a turn with no answer text (only reasoning, a stop before the first content token, or an error) still goes
  // back as an assistant turn, so the history keeps alternating and a reasoning model sees that it already answered.
  // The server leaves such a turn out of the prompt itself (serve/frontend.py, #843); reasoning_content rides along.
  if (!ran.length) {
    const msg = {role: "assistant", content: m.text || ""};
    if (m.reasoning && (!m.text || canReplayQwen4Reply(m))) msg.reasoning_content = m.reasoning;
    return [msg];
  }
  const out = [];
  let pos = 0;
  for (const r of [...new Set(ran.map((t) => t.round))]) {
    const calls = ran.filter((t) => t.round === r);
    const at = Math.min(Math.max(pos, calls[0].at || 0), m.text.length);
    out.push({role: "assistant", content: m.text.slice(pos, at).trim(),
              tool_calls: calls.map((t) => ({id: t.id, type: "function", function: {name: t.name, arguments: JSON.stringify(t.arguments || {})}}))});
    for (const t of calls) {
      const pictures = t.vision ? (t.images || []).filter((im) => safeToolMedia(im.url)) : [];
      const text = agentResultForModel(t);
      const content = pictures.length ? [{type: "text", text}, ...pictures.map((im) =>
        ({type: "image_url", image_url: {url: "strata-tool-media:" + im.url.split("/").pop()}}))] : text;
      out.push({role: "tool", tool_call_id: t.id, content});
    }
    pos = at;
  }
  const rest = m.text.slice(pos).trim();
  if (rest) out.push({role: "assistant", content: rest});
  elideOldToolResults(out);
  return out;
}

// K-1: every round used to resend every tool result at full length, so eight rounds filled the
// context of a 4–8K model. Keep the newest two results whole and cap the whole message at ~8K
// characters; older ones become one line, so the role/tool_call_id pairs stay intact.
function elideOldToolResults(out) {
  const tools = out.filter((msg) => msg.role === "tool" && typeof msg.content === "string");
  let total = tools.reduce((n, msg) => n + msg.content.length, 0);
  if (total <= 8000) return;
  for (let i = 0; i < tools.length - 2 && total > 8000; i++) {
    if (tools[i].content.length <= 300) continue;
    total -= tools[i].content.length - 300;
    tools[i].content = `${tools[i].content.slice(0, 300)}…[结果已省略]`;
  }
}

function busyHint() {
  const mode = settings.whileBusy;
  return mode === "queue" ? tr("composer.hintQueue", "Enter sends when the answer is done")
       : mode === "interject" ? tr("composer.hintInterject", "Enter stops the answer here and sends now") : "";
}
// While an answer is written, Send is off ("wait", as always) or parks the message ("queue", "interject": Chat settings)
const parksWhileBusy = () => settings.whileBusy === "queue" || settings.whileBusy === "interject";
function setBusy(on) {
  $("stop-btn").hidden = !on;
  $("send-btn").disabled = (on && !parksWhileBusy()) || !!panel;
  $("input").disabled = !!panel;
  $("composer-hint").textContent = panel ? tr("composer.finishOpen", "Save or cancel what is open above to continue")
                                         : on ? busyHint() : tr("composer.newline", "Shift+Enter: new line");
  if (settings.chatEdit) syncActions();                 // the buttons follow the state: none under the answer being written
  $("s-list").disabled = $("s-edit").disabled = !!busy || !!panel;      // they change the messages on the screen
  const sAgent = $("s-agent");
  if (sAgent) sAgent.disabled = !!busy;
  renderUndoBar();
  renderPending();
}

// A message sent while an answer is being written (#4004). "queue": it waits and goes when the answer is done. "interject": the
// answer stops where it is (what is written stays, marked interrupted) and the message goes at once; if a write tool is
// running, that write finishes first. Only one message waits. Off by default: with "wait" the page does nothing, as before.
function park(p, own) {
  if (!parksWhileBusy()) return;
  if (pending) { toast("warn", tr("pending.one", "A message is already waiting"), tr("pending.oneText", "Take it back or wait until it is sent.")); return; }
  pending = {...p, mode: settings.whileBusy};
  if (own) { attachments = []; renderAttachments(); $("input").value = ""; autosize(); }
  if (pending.mode === "interject") requestCut();
  setBusy(!!busy);
}
function requestCut() {
  if (!busy || busy.cut) return;
  // K-3: a write (apply/restart/rollback) is not cancelled; the answer stops as soon as it ends.
  if (busy.writeInFlight) { busy.cutAfterTool = true; busy.interject = true; return; }
  busy.cut = true;
  busy.controller.abort();
}
function renderPending() {
  let el = $("pending");
  if (!pending) { if (el) el.remove(); return; }
  if (!el) {
    el = node("div", "pending");
    el.id = "pending";
    el.setAttribute("role", "status");
    el.innerHTML = "<span class=\"pending__text\"></span><span class=\"pending__actions\"><button type=\"button\" class=\"st-btn st-btn--secondary\" data-pending-now></button>" +
      "<button type=\"button\" class=\"st-btn st-btn--secondary\" data-pending-back></button></span>";
    el.querySelector("[data-pending-now]").onclick = pendingNow;
    el.querySelector("[data-pending-back]").onclick = releasePending;
    $("composer").before(el);
  }
  const quote = (pending.text || (pending.files[0] || pending.images[0] || {}).name || "").replace(/\s+/g, " ").slice(0, 70);
  const text = !busy ? tr("pending.ready", "Not sent yet: “{text}”", {text: quote})
    : pending.mode === "queue" ? tr("pending.queued", "Sends when this answer is done: “{text}”", {text: quote})
    : busy.cutAfterTool ? tr("pending.afterTool", "Waiting for the tool to finish, then sending: “{text}”", {text: quote})
    : tr("pending.cutting", "Stopping the answer, then sending: “{text}”", {text: quote});
  el.querySelector(".pending__text").textContent = text;
  const now = el.querySelector("[data-pending-now]");
  now.textContent = busy ? tr("pending.sendNow", "Send now") : tr("pending.send", "Send");
  now.hidden = !!busy && pending.mode === "interject";            // already on its way
  el.querySelector("[data-pending-back]").textContent = tr("pending.takeBack", "Take back");
}
function pendingNow() {
  if (!pending) return;
  if (busy) { pending.mode = "interject"; requestCut(); setBusy(true); return; }
  const p = pending;
  pending = null;
  setBusy(false);
  send(p);
}
// the waiting message goes back into the message box (a chat switch or a new chat must not lose it)
function releasePending() {
  if (!pending) return;
  const p = pending;
  pending = null;
  returnToComposer(p);
  setBusy(!!busy);
}
function returnToComposer(p) {
  if (!$("input").value.trim()) $("input").value = p.text;
  else $("input").value = `${p.text}\n\n${$("input").value}`;
  attachments = [...p.images, ...p.files, ...attachments];
  renderAttachments(); autosize();
}
// after an answer: an interrupted one sends an interjection, a finished one sends a queued message
function settlePending(cut, finished) {
  if (!pending) return;
  if ((pending.mode === "interject" && cut) || (pending.mode === "queue" && finished)) {
    const p = pending;
    pending = null;
    setBusy(false);
    send(p);
  }
}

// the message box (or a parked message, `payload`) becomes a user turn and a reply is asked for
async function send(payload) {
  const own = !payload;
  const p = payload || {text: $("input").value.trim(), images: attachments.filter((a) => a.kind !== "file"),
                        files: attachments.filter((a) => a.kind === "file")};
  if (!p.text && !p.images.length && !p.files.length) return;
  if (panel) return;                                  // something is open above (an edit): finish it first
  if (busy) { park(p, own); return; }
  clearUndo();
  const user = {role: "user", text: p.text, images: p.images, files: p.files, time: Date.now()};
  messages.push(user);
  if (own) {
    attachments = [];
    renderAttachments();
    $("input").value = "";
    autosize();
  }
  return generateReply({user});
}
// #5508: Stop stays a plain stop. When it left thinking but no answer, the reply offers "Answer from this thinking": one new request,
// with thinking off, that hands the model what it worked out and asks for the answer only (history.js finishTurn).
const canFinishFromThinking = (m) => StrataHistory.canFinishFromThinking(messages, m, !!busy);
const finishMessages = (m) => [...apiMessages(), StrataHistory.finishTurn(m.reasoning)];
function finishFromThinking(m) {
  if (!canFinishFromThinking(m)) return;
  clearUndo();
  return generateReply({into: m});
}
let agentCtx = {schema: null, status: null, prompt: null, warned: false};
async function ensureAgentContext(force = false) {
  if (!settings.agentTuning) return null;
  if (!force && agentCtx.prompt) return agentCtx.prompt;
  const ctl = new AbortController();
  const timer = setTimeout(() => ctl.abort(), 10000);
  try {
    const [sr, st] = await Promise.all([
      fetch("/api/agent/schema", {headers: headers(true), signal: ctl.signal}),
      fetch("/api/agent/status", {headers: headers(true), signal: ctl.signal}),
    ]);
    if (!sr.ok || !st.ok) {
      const code = !sr.ok ? sr.status : st.status;
      const why = code === 404 ? tr("agent.err.disabled", "调参工具未启用（[agent] enabled = false）")
        : (code === 401 || code === 403) ? tr("agent.err.auth", "调参工具需要 API 密钥或 [agent] token")
        : `HTTP ${code}`;
      if (!agentCtx.warned) { agentCtx.warned = true; toast("error", tr("toast.requestFailed", "请求失败"), why, 6000); }
      agentCtx.prompt = null;
      return null;
    }
    const [schema, status] = await Promise.all([sr.json(), st.json()]);
    if (!Array.isArray(schema.entries) || !status.engine) { agentCtx.prompt = null; return null; }
    agentCtx = {schema, status, prompt: agentBasePrompt(schema.entries, status), warned: false};
    return agentCtx.prompt;
  } catch (e) {
    agentCtx.prompt = null;
    return null;
  } finally {
    clearTimeout(timer);
  }
}
async function runAgentRound(el, m, calls, round) {
  m.tools = m.tools || [];
  // One card per call before anything runs, so every tool_call in the history has a result even
  // when the round is stopped half way (K-6).
  const now = performance.now();
  const prev = m.tools.length ? m.tools[m.tools.length - 1] : null;
  const groupStart = prev && prev.agent && prev.round != null && prev.at === m.text.length && prev.startedAt ? prev.startedAt : now;
  const started = calls.map((c, i) => {
    const parsed = agentParseArguments(c.arguments);
    const t = {agent: true, id: c.id || `agent_${round}_${i}`, name: c.name,
               arguments: parsed.ok ? parsed.args : {}, at: m.text.length, rat: m.reasoning.length, round, state: "running",
               startedAt: groupStart};
    m.tools.push(t);
    return {call: c, t, parsed};
  });
  updateAssistant(el, m, true); scrollDown(); ensureAgentTicker();
  const run = async (s) => {
    if (!s.parsed.ok) {                 // P1-7: a broken argument string is reported, not executed as {}
      s.t.state = "error";
      s.t.ok = false;
      s.t.finishedAt = performance.now();
      s.t.error = s.parsed.error;
      s.t.report = {ok: false, code: "invalid_arguments", error: s.parsed.error, received: s.parsed.received};
      s.t.result = JSON.stringify(s.t.report);
      updateAssistant(el, m, true); scrollDown();
      return;
    }
    const write = !agentToolReadOnly(s.call.name);
    if (write) busy.writeInFlight = (busy.writeInFlight || 0) + 1;
    // Stop aborts a read-only request; a write always runs to completion (the server would finish
    // it anyway, so cancelling only loses the report).
    const signal = write ? undefined : busy && busy.controller ? busy.controller.signal : undefined;
    const r = await runAgentTool({name: s.call.name, arguments: s.parsed.args}, headers, signal);
    if (write) busy.writeInFlight = Math.max(0, (busy.writeInFlight || 1) - 1);
    s.status = r.status;
    s.t.ms = r.ms;
    s.t.report = r.report;
    s.t.ok = r.ok;
    s.t.finishedAt = performance.now();
    s.t.state = r.ok ? "done" : "error";
    s.t.result = r.report ? JSON.stringify(r.report) : String(r.error || "工具执行失败");
    if (r.error && !r.report) s.t.error = r.error;
    else if (r.report && r.report.error && !r.ok) s.t.error = typeof r.report.error === "string" ? r.report.error : JSON.stringify(r.report.error);
    updateAssistant(el, m, true); scrollDown(); saveChat();
  };
  // K-5: a round of read-only calls goes out together; any write serializes the round.
  if (started.every((s) => agentToolReadOnly(s.call.name))) {
    await Promise.all(started.map(run));
  } else {
    for (const s of started) {
      if (busy.cutAfterTool) {
        // Stop arrived while a previous write ran: finish that one, do not start another tool.
        s.t.state = "error";
        s.t.ok = false;
        s.t.ms = null;
        s.t.finishedAt = performance.now();
        s.t.result = AGENT_ABORTED_RESULT;
        continue;
      }
      await run(s);
    }
  }
  if (!busy.cutAfterTool && calls.some((c) => AGENT_WRITE_TOOLS.includes(c.name))) await ensureAgentContext(true);
  if (busy && busy.controller && busy.controller.signal.aborted) return false;
  const blocked = started.find((s) => s.status === 401 || s.status === 403 || s.status === 404);
  if (blocked) { m.error = `调参工具不可用（HTTP ${blocked.status}）`; return false; }
  return true;
}

// an answer for the messages as they are: the last one is a user turn (opts.into: the stopped reply to finish, see finishFromThinking)
// The tool loop is a loop, not recursion: one `busy` covers the whole turn, and one `finally` clears it however the turn ends.
async function generateReply(opts = {}) {
  const finishing = !!opts.into;
  const m = opts.into || {role: "assistant", text: "", reasoning: "", time: Date.now()};
  if (finishing) { delete m.stopped; delete m.meta; m.fromThinking = true; }
  else messages.push(m);
  renderChat();
  const el = $("chat").lastElementChild;
  busy = {controller: new AbortController(), msg: m, cut: false, cutAfterTool: false, interject: false, writeInFlight: 0};
  setBusy(true);
  paintLive();

  const agentOn = !!settings.agentTuning;
  if (agentOn) m.agentMode = true;
  let round = 0, turnTokens = 0;
  let final = false;                                   // tools are done: answer from what the tools returned
  let wasCut = false, cleaned = false, frame = 0;
  const paint = () => { frame = 0; updateAssistant(el, m, true); scrollDown(); };
  // #11229: a streaming answer is checkpointed to the chat list while it is written, so a reload or a closed tab keeps it.
  let checkpointTimer = 0, checkpointed = 0, changed = false;
  const checkpoint = () => {
    if (!changed || busy?.msg !== m) return;
    clearTimeout(checkpointTimer); checkpointTimer = 0;
    changed = false;
    checkpointed++;
    saveChat({interrupted: true});
  };
  const onHidden = () => { if (document.hidden) checkpoint(); };
  window.addEventListener("beforeunload", checkpoint);   // pagehide is too late for the chat list: it reads before it writes
  window.addEventListener("pagehide", checkpoint);
  document.addEventListener("visibilitychange", onHidden);
  try {
    for (;;) {
      const controller = new AbortController();
      busy.controller = controller;                    // Stop ends this request; the next round gets a fresh controller
      let history = finishing && round === 0 ? finishMessages(m)
        : round > 0 ? [...apiMessages(), ...assistantMessages(m)]
        : apiMessages();
      let agentReady = false;
      if (agentOn) {
        const prompt = await ensureAgentContext();
        if (prompt) { history = [{role: "system", content: prompt}, ...history]; agentReady = true; }
      }
      if (agentOn && final) {
        // K-2: the system prompt gets the closing instruction; a message after the tool results
        // would leave the templates that expect `system` first without one.
        const note = "工具轮次已用完，请基于已有结果作答。";
        history = history.length && history[0].role === "system" && typeof history[0].content === "string"
          ? [{role: "system", content: `${history[0].content}\n\n${note}`}, ...history.slice(1)]
          : [{role: "system", content: note}, ...history];
      }
      const body = {model: health.model, messages: history, stream: true,
                    reasoning_effort: round > 0 ? settings.thinking : finishing ? "off" : settings.thinking};
      if (agentReady && !final) body.tools = agentToolDecls(agentCtx.schema && agentCtx.schema.entries);
      if (!finishing) body.reasoning_effort = thinkingForFamily(settings.thinking);
      if (!(settings.temperature > 0)) {
        body.temperature = 0;
      } else if (!samplingUntouched(settings)) {
        Object.assign(body, {temperature: +settings.temperature, top_p: +settings.top_p, top_k: +settings.top_k});
      }
      if (settings.seed) body.seed = +settings.seed;
      if (settings.max) body.max_tokens = +settings.max;
      if (finishing && round === 0) {                  // low and fixed: the answer is read off what was worked out (#5508)
        body.temperature = 0.2;
        delete body.top_p; delete body.top_k;
      }
      if (projectionLoaded()) body.experimental_speed_projection = !!settings.esp;
      if (settings.mcp !== false && mcpInfo.tools > 0) body.strata_mcp = true;   // this server may run MCP tools for it

      const cacheKey = qwen4CacheKey(health.family, body.model, body.reasoning_effort);
      let firstAt = null, thinkStart = null, usage = null;
      let toolCalls = [], finishReason = null, streamDone = false;
      try {
        const r = await fetch("v1/chat/completions", {method: "POST", headers: headers(true), body: JSON.stringify(body),
                                                       signal: controller.signal});
        if (!r.ok) {
          let msg = `HTTP ${r.status}`, code = "";
          try { const j = await r.json(); msg = j.error.message || msg; code = j.error.code || ""; } catch (e) { /* not json */ }
          const user = opts.user;
          if (r.status === 400 && user?.images.length && messages.at(-2) === user &&
              (code === "invalid_image" || (typeof msg === "string" && msg.startsWith("the image could not be read")))) {
            // The rejected turn will block later requests if its picture stays in the history (#8447).
            // This server marks the failure with error.code = invalid_image; the message prefix is the upstream one.
            messages.splice(-2);
            busy = null;
            setBusy(false);
            returnToComposer(user);
            renderChat();
            paintLive();
            saveChat();
            cleaned = true;
            toast("error", tr("toast.requestFailed", "The request failed"),
                  tr("toast.pictureDraft", "Remove the unreadable picture from the message box, then send again."), 6000);
            return;
          }
          if (r.status === 401) msg = tr("toast.keyNeeded", "This server needs an API key: add it under About > Settings.") + " " + keyFrom();
          throw new Error(msg);
        }
        const reader = r.body.getReader(), dec = new TextDecoder();
        let buf = "";
        for (;;) {
          const {value, done} = await reader.read();
          if (done) break;
          buf += dec.decode(value, {stream: true});
          let nl;
          while ((nl = buf.indexOf("\n")) >= 0) {
            const line = buf.slice(0, nl).trim();
            buf = buf.slice(nl + 1);
            if (!line.startsWith("data:")) continue;              // ": keep-alive" comments while a long prompt is read
            const data = line.slice(5).trim();
            if (data === "[DONE]") { streamDone = true; continue; }
            let j;
            try { j = JSON.parse(data); } catch (e) { continue; }
            if (j.error) throw new Error(j.error.message || tr("toast.engineError", "the engine reported an error"));
            if (j.usage) usage = j.usage;
            if (j.strata_mcp) {
              onTool(m, j.strata_mcp);
              // an interjection waited for a running tool: it has its result now, so the answer can stop
              if (busy.cutAfterTool && !busy.cut && !(m.tools || []).some((t) => t.state === "running")) { busy.cut = true; controller.abort(); }
            }
            const choice = j.choices && j.choices[0];
            if (choice && choice.finish_reason) finishReason = choice.finish_reason;
            const d = (choice && choice.delta) || {};
            const lastTool = m.tools && m.tools.length ? m.tools[m.tools.length - 1] : null;   // a new round after a tool
            if (d.tool_calls) {
              for (const tc of d.tool_calls) {
                const at = tc.index ?? toolCalls.length;
                toolCalls[at] = {id: tc.id || `call_${at}`, name: tc.function && tc.function.name,
                                 arguments: (tc.function && tc.function.arguments) || "{}"};
              }
            }
            if (d.reasoning_content) {
              if (!firstAt) firstAt = performance.now();
              if (!thinkStart) thinkStart = performance.now();
              if (lastTool && m.reasoning && lastTool.rat === m.reasoning.length) m.reasoning += "\n\n";
              m.reasoning += d.reasoning_content;
            }
            if (d.content) {
              if (!firstAt) firstAt = performance.now();
              if (thinkStart && m.thinkSecs == null) m.thinkSecs = (performance.now() - thinkStart) / 1000;
              if (lastTool && m.text && lastTool.at === m.text.length) m.text += "\n\n";
              m.text += d.content;
            }
            if (d.content || d.reasoning_content) {
              changed = true;
              if (!checkpointed) checkpoint();
              else if (!checkpointTimer) checkpointTimer = setTimeout(checkpoint, checkpointed === 1 ? 180 : 2500);
            }
            if (!frame) frame = requestAnimationFrame(paint);
          }
        }
      } catch (e) {
        if (e.name === "AbortError") m.stopped = true;
        else { m.error = e.message || String(e); toast("error", tr("toast.requestFailed", "The request failed"), m.error, 6000); }
      }
      const cut = busy.cut;                              // an interjection ended it: kept as written, marked interrupted
      if (cut) wasCut = true;
      if (finishReason === "length" && !m.stopped && !m.error && !cut) {
        m.error = tr("chat.replyLimit", "Reply limit reached. The answer may be incomplete.");
      } else if (streamDone && !m.stopped && !m.error && !cut && !wasCut && finishReason !== "tool_calls" &&
                 !m.text?.trim() && !m.reasoning?.trim() && !(m.tools || []).length) {
        m.error = tr("chat.noAnswer", "The model returned an empty reply. Try sending your message again.");
      }
      if (cacheKey && round === 0 && !finishing && streamDone && finishReason === "stop" &&
          !m.stopped && !m.error && !cut && !wasCut && m.text && m.reasoning && !(m.tools || []).length) {
        qwen4CacheReplies.set(m, {key: cacheKey, text: m.text, reasoning: m.reasoning});
      }
      if (agentOn && !final && finishReason === "tool_calls" && toolCalls.length && !m.stopped && !m.error && !cut) {
        if (round >= AGENT_MAX_ROUNDS) {
          // K-2: one last round without tools, so the model finishes the answer from what it has.
          m.agentLimit = true;
          final = true;
          round += 1;
          continue;
        }
        const proceed = await runAgentRound(el, m, toolCalls, round);
        if (!proceed || busy.cutAfterTool) {
          // K-3: a stop asked during a write waits for that write, then ends the turn here.
          if (busy.cut || busy.interject) wasCut = true;
          else if (!m.error) m.stopped = true;
          break;
        }
        round += 1;
        continue;
      }
      if (thinkStart && m.thinkSecs == null) m.thinkSecs = (performance.now() - thinkStart) / 1000;
      const n = usage ? usage.completion_tokens : null;
      if (usage && usage.prompt_tokens) m.ctxTokens = usage.prompt_tokens;
      if (n) turnTokens += n;
      const ended = cut ? tr("chat.interruptedLower", "interrupted") : tr("chat.stoppedLower", "stopped");
      if (turnTokens && firstAt) {
        const secs = (performance.now() - firstAt) / 1000;
        const parts = [];
        if (health.model) parts.push(health.model);
        parts.push(tr("chat.tokens", {one: "{n} token", other: "{n} tokens"}, {n: fmt(turnTokens), count: turnTokens}) + (round === 0 && secs > 0.25 ? ` · ${fmt(turnTokens / secs, 1)} tok/s` : ""));
        if (m.stopped) parts.push(ended);
        if (projectionLoaded()) parts.push(settings.esp ? tr("chat.projectionOn", "projection on") : tr("chat.projectionOff", "projection off"));
        m.meta = parts.join(" · ");
      } else if (m.stopped) {
        m.meta = cut ? tr("chat.interrupted", "Interrupted") : tr("chat.stopped", "Stopped");
      }
      break;
    }
    if (wasCut) m.interrupted = true;
    // K-6: a tool that never finished still gets a paired result, so the next round is not a call
    // without an answer (the old `skipped` state dropped both from the history).
    stopAgentTicker();
    for (const t of m.tools || []) if (t.state === "writing" || t.state === "running") {
      t.state = "error"; t.ms = null; t.result = AGENT_ABORTED_RESULT; t.finishedAt = performance.now();
    }
    const ran = (m.tools || []).filter((t) => t.state === "done" || t.state === "error").length;
    if (ran) m.meta = `${m.meta ? `${m.meta} · ` : ""}${tr("chat.toolCalls", {one: "{n} tool call", other: "{n} tool calls"}, {n: ran})}`;
    if (m.agentLimit) m.meta = `${m.meta ? `${m.meta} · ` : ""}${tr("chat.agentLimit", "已达工具轮次上限")}`;
    if (m.limit) m.meta = `${m.meta || ""} · ${tr("chat.toolLimit", "stopped at the limit of {n} tool rounds (mcp.max_rounds)", {n: m.limit})}`;
    if (m.fromThinking) m.meta = `${m.meta ? `${m.meta} · ` : ""}${tr("chat.fromStoppedThinking", "answer from the stopped thinking")}`;
  } catch (e) {
    // An unexpected error must end up in the bubble, not leave the turn half shown with the composer idle.
    if (!m.error) m.error = (e && e.message) || String(e);
    if (typeof console !== "undefined") console.error("agent turn failed", e);
  } finally {
    clearTimeout(checkpointTimer);
    window.removeEventListener("beforeunload", checkpoint);
    window.removeEventListener("pagehide", checkpoint);
    document.removeEventListener("visibilitychange", onHidden);
    // K-4: however the turn ended (even an exception in a render), the composer and the scroll lock
    // are released; the loop above means this runs once per turn, after the last tool round.
    if (!cleaned) {
      busy = null;
      setBusy(false);
      paintLive();
      if (frame) cancelAnimationFrame(frame);
      updateAssistant(el, m, false);
      saveChat();
      scrollDown();
      settlePending(wasCut, !m.stopped && !m.error);
    }
  }
}

$("composer").onsubmit = (e) => { e.preventDefault(); send(); };
$("stop-btn").onclick = () => {
  if (!busy) return;
  if (busy.writeInFlight) { busy.cutAfterTool = true; return; }   // a write cannot be cancelled: stop after it
  busy.controller.abort();
};
const composerIme = StrataIme.watch($("input"));    // the Enter that commits an IME conversion does not send (#5071; Safari)
$("input").addEventListener("keydown", (e) => {
  if (composerIme(e)) return;
  if (e.key === "Enter" && !e.shiftKey) { e.preventDefault(); send(); }
});
function autosize() { const t = $("input"); t.style.height = "auto"; t.style.height = `${Math.min(t.scrollHeight, innerHeight * 0.4)}px`; }
$("input").addEventListener("input", autosize);

// one chat, as before: New chat clears it, with an Undo (with the saved-chats list on, its own New chat button does this job)
$("new-btn").onclick = () => {
  if (busy) { stillWriting(); return; }
  if (panel) { closePanel(); }
  clearUndo();
  releasePending();
  if (!messages.length) return;
  const backup = messages;
  clearToolMedia();
  messages = [];
  saveChat();
  renderChat();
  toast("info", tr("chat.newToast", "New chat"), tr("chat.clearedToast", "The last one was cleared."), 6000, {label: tr("undo", "Undo"), run: () => {
    if (busy || messages.length) return;                         // a new question since: the cleared chat is not put back over it
    messages = backup; saveChat(); renderChat();
  }});
};
// A modal choice dialog (native <dialog>: focus trap and Escape included).
function markdownDialog(title, content, action, opener) {
  const dialog = node("dialog", "snapshot snapshot-text");
  dialog.setAttribute("aria-label", title);
  dialog.onkeydown = (e) => e.stopPropagation();
  const head = node("div", "snapshot-head");
  head.append(node("h2", "", title));
  const buttons = node("div", "snapshot-actions");
  const cancel = node("button", "st-btn st-btn--secondary", tr("cancel", "Cancel"));
  const accept = node("button", "st-btn snapshot-primary", action);
  cancel.type = "button"; accept.type = "button";
  cancel.onclick = () => dialog.close();
  accept.onclick = () => dialog.close("accept");
  buttons.append(cancel, accept);
  dialog.append(head, content, buttons);
  document.body.append(dialog);
  return new Promise((resolve) => {
    dialog.onclose = () => {
      dialog.remove();
      opener.focus({preventScroll: true});
      resolve(dialog.returnValue === "accept");
    };
    dialog.showModal();
  });
}
// Older Markdown files use headings for speakers and sections. Let the reader check each heading before importing.
async function reviewLegacyChat(c) {
  const content = node("div");
  content.append(node("p", "", c.title), node("p", "", tr("import.check",
    "Older files use headings for speakers and sections. Check each heading before importing.")));
  const choices = [
    ["user", tr("chat.you", "You")],
    ["assistant", tr("import.assistant", "Assistant")],
    ["section", tr("import.section", "Keep in previous message")]
  ];
  for (const [i, section] of c.review.entries()) {
    const label = node("label");
    label.style.display = "block";
    const role = node("select", "st-input");
    role.style.width = "100%";
    for (const [value, text] of choices) {
      if (i || value !== "section") role.add(new Option(text, value));
    }
    role.value = section.role;
    role.onchange = () => { section.role = role.value; };
    const heading = node("p", "", section.heading);
    heading.dir = "auto";
    label.append(heading, role);
    const body = node("p", "", section.body.trim());
    body.dir = "auto";
    body.style.whiteSpace = "pre-wrap";
    content.append(label, body);
  }
  if (!await markdownDialog(tr("import.review", "Review speakers"), content,
      tr("import.confirm", "Import chat"), $("sidebar-import"))) return false;
  c.messages = H.legacyMessages(c.review, c.time);
  delete c.review;
  return true;
}
async function exportChat() {
  if (!messages.length) { toast("info", tr("export.nothing", "Nothing to save yet")); return; }
  // Freeze the transcript at the click even if a reply is still arriving during the choice.
  const snapshot = messages.map((m) => m === busy?.msg
    ? {...m, stopped: true, interrupted: true, tools: m.tools?.map((t) => ({...t}))} : m);
  const model = health.model;
  let includeDetails = false;
  if (snapshot.some((m) => m.reasoning || m.tools?.length)) {
    const content = node("div");
    for (const [details, text] of [[false, tr("export.messages", "Messages only")],
        [true, tr("export.details", "Include thinking and tool inputs and results")]]) {
      const label = node("label");
      const radio = node("input");
      radio.type = "radio";
      radio.name = "export-scope";
      radio.checked = !details;
      radio.onchange = () => { includeDetails = details; };
      label.append(radio, text);
      content.append(label);
    }
    content.append(node("p", "", tr("export.privacy",
      "These details may contain private data. Import restores messages only. The download excludes attachments.")));
    if (!await markdownDialog(tr("composer.saveLabel", "Save this chat"), content,
        tr("export.download", "Download Markdown"), $("export-btn"))) return;
  }
  const md = H.chatMarkdown(snapshot, model, includeDetails);
  const a = document.createElement("a");
  a.href = URL.createObjectURL(new Blob([md], {type: "text/markdown"}));
  a.download = `strata-chat-${new Date().toISOString().slice(0, 16).replace(/[:T]/g, "-")}.md`;
  a.click();
  setTimeout(() => URL.revokeObjectURL(a.href), 5000);
}
$("export-btn").onclick = exportChat;
$("chat-export").onclick = exportChat;

// pictures and text files: the attach button, dropping them on the chat, or pasting a picture (issue #30)
const TEXT_EXT = /\.(txt|md|markdown|rst|tex|py|pyi|ipynb|js|mjs|cjs|ts|tsx|jsx|vue|svelte|json|jsonl|csv|tsv|log|ya?ml|toml|ini|cfg|conf|env|xml|html?|css|scss|less|c|cc|cpp|cxx|h|hh|hpp|cu|cuh|mq4|mq5|mqh|rs|go|java|kt|kts|swift|rb|php|pl|lua|r|jl|scala|sql|sh|bash|zsh|fish|ps1|psm1|bat|cmd|diff|patch|gradle|cmake|mk|dockerfile|gitignore|proto|graphql)$/i;
const MAX_TEXT_FILE = 512 * 1024;
function isTextFile(f) {
  return f.type.startsWith("text/") || /json|xml|javascript|yaml|toml|x-sh|x-python/.test(f.type) ||
         TEXT_EXT.test(f.name) || /(^|[\\/])(makefile|dockerfile|readme|license)$/i.test(f.name);
}
// a small preview kept next to the name: the full data URL would fill the browser's store, the thumbnail does not. The rule is in
// history.js (StrataHistory.makeThumb, #5998 review): it never rejects and nothing waits for it, so a picture the browser cannot draw keeps its original.
const thumbDeps = {makeImage: () => new Image(), makeCanvas: () => document.createElement("canvas")};

function addFiles(files) {
  for (const f of files) {
    if (f.type.startsWith("image/")) {
      if (!health.images) { toast("warn", tr("file.picturesOff", "Pictures are off"), tr("file.picturesOffText", "This model can't read pictures. You can still attach text files.")); continue; }
      if (f.size > 20e6) { toast("warn", tr("file.pictureBig", "Picture too large"), tr("file.pictureBigText", "{name} is over 20 MB.", {name: f.name})); continue; }
      const r = new FileReader();
      r.onload = () => {
        const url = r.result;
        // the original goes in at once; the preview is added to the same entry when it is ready (a message sent before that keeps none)
        const entry = {kind: "image", name: f.name || tr("file.pasted", "pasted image"), url};
        attachments.push(entry);
        renderAttachments();
        StrataHistory.makeThumb(url, thumbDeps).then((thumb) => { if (thumb) entry.thumb = thumb; });
      };
      r.readAsDataURL(f);
      continue;
    }
    if (!isTextFile(f)) { toast("warn", tr("file.notText", "Not a text file"), health.images ? tr("file.notTextPictures", "{name}: attach text files (code, notes, logs, data) or pictures.", {name: f.name})
                                                              : tr("file.notTextOnly", "{name}: attach text files (code, notes, logs, data).", {name: f.name})); continue; }
    if (f.size > MAX_TEXT_FILE) { toast("warn", tr("file.big", "File too large"), tr("file.bigText", "{name} is over 512 KB.", {name: f.name})); continue; }
    const r = new FileReader();
    r.onload = () => {
      // Match FileReader's BOM handling but reject malformed input instead of inserting replacement characters.
      const bytes = new Uint8Array(r.result);
      const encoding = bytes[0] === 255 && bytes[1] === 254 ? "utf-16le"
        : bytes[0] === 254 && bytes[1] === 255 ? "utf-16be" : "utf-8";
      let text;
      try { text = new TextDecoder(encoding, {fatal: true}).decode(bytes); }
      catch (e) { toast("warn", tr("file.encoding", "Save {name} as UTF-8 and attach it again.", {name: f.name})); return; }
      if (text.includes("\u0000")) { toast("warn", tr("file.notText", "Not a text file"), tr("file.binaryText", "{name} looks like a binary file.", {name: f.name})); return; }
      attachments.push({kind: "file", name: f.name, text});
      renderAttachments();
    };
    r.readAsArrayBuffer(f);
  }
}
// a file's text in the message, fenced with more backticks than it contains itself
function fileBlock(f) {
  const longest = Math.max(2, ...(f.text.match(/`+/g) || []).map((s) => s.length));
  const fence = "`".repeat(longest + 1);
  return `File: ${f.name}\n${fence}\n${f.text}\n${fence}`;
}
function userText(m) {
  const files = (m.files || []).filter((f) => f.text != null);
  return [m.text, ...files.map(fileBlock)].filter((s) => s).join("\n\n");
}
function renderAttachments() {
  const box = $("attachments");
  box.hidden = !attachments.length;
  box.innerHTML = "";
  attachments.forEach((a, i) => {
    const c = document.createElement("span");
    c.className = "chip";
    c.innerHTML = icon(a.kind === "file" ? "attach" : "image", "st-icon st-icon--sm");
    c.append(a.name);
    const x = document.createElement("button");
    x.type = "button"; x.className = "st-btn st-btn--icon"; x.setAttribute("aria-label", tr("file.remove", "Remove"));
    x.innerHTML = icon("trash");
    x.onclick = () => { attachments.splice(i, 1); renderAttachments(); };
    c.appendChild(x);
    box.appendChild(c);
  });
}
$("attach-btn").onclick = () => $("file").click();
// drop files on the chat or the message box
for (const id of ["chat", "composer"]) {
  const el = $(id);
  el.addEventListener("dragover", (e) => {
    if (![...(e.dataTransfer || {}).types || []].includes("Files")) return;
    e.preventDefault();
    $("composer").classList.add("dragging");
  });
  el.addEventListener("dragleave", () => $("composer").classList.remove("dragging"));
  el.addEventListener("drop", (e) => {
    $("composer").classList.remove("dragging");
    if (!e.dataTransfer || !e.dataTransfer.files.length) return;
    e.preventDefault();
    addFiles(e.dataTransfer.files);
    $("input").focus();
  });
}
$("file").onchange = () => { addFiles($("file").files); $("file").value = ""; };
$("input").addEventListener("paste", (e) => {
  if (!health.images) return;
  const files = [...(e.clipboardData || {}).files || []].filter((f) => f.type.startsWith("image/"));
  if (files.length) { e.preventDefault(); addFiles(files); }
});

// ------------------------------------------------------------------ the chat settings drawer
function openDrawer(open) {
  $("drawer").dataset.open = String(open);
  $("drawer").setAttribute("aria-hidden", String(!open));
  $("scrim").hidden = !open;
  if (open) { loadDrawer(); loadShared(); loadMcp(); }
}
const checked = (id) => $(id).getAttribute("aria-checked") === "true";
const segValue = (id) => { const b = [...$(id).children].find((x) => x.getAttribute("aria-checked") === "true"); return b ? b.dataset.v : null; };
function loadDrawer(s = settings) {
  syncThinkingUI();
  fetch("/api/agent/schema", {headers: headers(true)}).then((r) => {
    const row = $("agent-row");
    if (row) row.hidden = !r.ok;
  }).catch(() => {});
  const curThink = thinkingRadioValue(s.thinking);
  for (const b of $("s-thinking").children) b.setAttribute("aria-checked", String(b.dataset.v === curThink));
  $("s-temp").value = s.temperature; $("s-topp").value = s.top_p; $("s-topk").value = s.top_k;
  $("s-max").value = s.max; $("s-seed").value = s.seed;
  $("s-math").setAttribute("aria-checked", String(!!s.math));
  $("s-show").setAttribute("aria-checked", String(!!s.show));
  $("s-esp").setAttribute("aria-checked", String(s.esp !== false));
  $("esp-row").hidden = !projectionLoaded();
  $("s-mcp").setAttribute("aria-checked", String(s.mcp !== false));
  $("s-agent").setAttribute("aria-checked", String(!!s.agentTuning));
  $("s-share").setAttribute("aria-checked", String(sharedOn));
  $("s-list").setAttribute("aria-checked", String(!!s.chatList));
  $("s-edit").setAttribute("aria-checked", String(!!s.chatEdit));
  for (const b of $("s-busy").children) b.setAttribute("aria-checked", String(b.dataset.v === (s.whileBusy || "wait")));
  outputs();
}
// "Use for other apps too": the server keeps these settings as every client's defaults (GET/POST /settings)
let sharedOn = false;
async function loadShared() {
  try {
    const r = await fetch("settings", {headers: headers()});
    if (r.ok) sharedOn = !!(await r.json()).shared;
  } catch (e) { /* an older server: the switch just stays off */ }
  $("s-share").setAttribute("aria-checked", String(sharedOn));
}
function sharedDefaults(s) {
  const fam = typeof health !== "undefined" && health ? health.family : null;
  const eff = typeof thinkingForFamily === "function" ? thinkingForFamily(s.thinking, fam)
    : (s.thinking === "max" ? "high" : s.thinking);
  const d = {reasoning_effort: eff};
  if (!(+s.temperature > 0)) d.temperature = 0;
  else if (!samplingUntouched(s)) Object.assign(d, {temperature: +s.temperature, top_p: +s.top_p, top_k: +s.top_k});
  if (s.seed) d.seed = +s.seed;
  if (s.max) d.max_tokens = +s.max;
  if (projectionLoaded()) d.experimental_speed_projection = s.esp !== false;
  return d;
}
async function saveShared(on, s) {
  const r = await fetch("settings", {method: "POST", headers: headers(true),
                                      body: JSON.stringify({defaults: on ? sharedDefaults(s) : null})});
  if (!r.ok) {
    let msg = `HTTP ${r.status}`;
    try { msg = (await r.json()).error.message || msg; } catch (e) { /* not json */ }
    throw new Error(msg);
  }
  sharedOn = !!(await r.json()).shared;
}
// the engine was started with the experimental-speed-projection control vector (INFO cvec=...)
function projectionLoaded() {
  const c = lastMetrics && lastMetrics.engine ? lastMetrics.engine.cvec : 0;
  return !!c && c !== "0";
}
function outputs() {
  const t = +$("s-temp").value;
  $("o-temp").textContent = t === 0 ? tr("drawer.greedy", "0 · greedy") : t.toFixed(2);
  $("o-topp").textContent = (+$("s-topp").value).toFixed(2);
  $("o-topk").textContent = $("s-topk").value;
  const sel = segValue("s-thinking");
  $("o-thinking").textContent = sel ? {none: tr("drawer.thinkNone", "answers right away"), low: tr("drawer.thinkLow", "short"),
    medium: tr("drawer.thinkMedium", "medium"), high: tr("drawer.thinkHigh", "thorough (default)"),
    max: tr("drawer.thinkMax", "maximum")}[sel] : "";
  const busyMode = segValue("s-busy");
  $("o-busy").textContent = {wait: tr("drawer.busyWaitNote", "Send is off until the answer is done, as before."),
    queue: tr("drawer.busyQueueNote", "Your message waits and goes as soon as the answer is done."),
    interject: tr("drawer.busyInterjectNote", "The answer stops where it is (what is written stays) and your message goes at once. A tool that is running finishes first.")}[busyMode] || "";
  for (const id of ["s-topp", "s-topk"]) $(id).disabled = t === 0;
}
for (const b of $("s-thinking").children) b.onclick = () => { for (const x of $("s-thinking").children) x.setAttribute("aria-checked", String(x === b)); outputs(); };
for (const b of $("s-busy").children) b.onclick = () => { for (const x of $("s-busy").children) x.setAttribute("aria-checked", String(x === b)); outputs(); };
for (const id of ["s-temp", "s-topp", "s-topk"]) $(id).oninput = outputs;
for (const id of ["s-math", "s-show", "s-esp", "s-mcp", "s-share", "s-list", "s-edit", "s-agent"]) {
  $(id).onclick = () => $(id).setAttribute("aria-checked", String($(id).getAttribute("aria-checked") !== "true"));
}
$("s-reset").onclick = () => loadDrawer(DEFAULTS);
$("s-apply").onclick = async () => {
  const prev = settings;
  // the list and the edit controls change the messages on the screen: not while an answer is written or something is open
  const locked = !!busy || !!panel;
  settings = {thinking: segValue("s-thinking") || "high", temperature: +$("s-temp").value, top_p: +$("s-topp").value,
              top_k: +$("s-topk").value, max: $("s-max").value.trim(), seed: $("s-seed").value.trim(),
              math: checked("s-math"), show: checked("s-show"), esp: checked("s-esp"), mcp: checked("s-mcp"),
              agentTuning: checked("s-agent"),
              chatList: locked ? !!prev.chatList : checked("s-list"), chatEdit: locked ? !!prev.chatEdit : checked("s-edit"),
              whileBusy: segValue("s-busy") || "wait"};
  store.set("sampling", settings);
  StrataMath.reset();                                  // math on or off: every answer is drawn again
  if (settings.chatList !== !!prev.chatList) await setChatList(settings.chatList, true);
  if (settings.chatEdit !== !!prev.chatEdit) { clearUndo(); syncActions(); }
  if (settings.whileBusy === "wait" && pending) releasePending();    // "wait" parks nothing: a waiting message goes back to the box
  setBusy(!!busy);
  for (const el of $("chat").querySelectorAll(".st-msg--assistant")) {
    const m = messages[+el.dataset.i];
    updateAssistant(el, m, !!busy && busy.msg === m);  // the element send() holds stays the same while an answer streams
  }
  const share = checked("s-share");
  openDrawer(false);
  if (share || sharedOn) {
    try {
      await saveShared(share, settings);
      toast("success", tr("drawer.saved", "Chat settings saved"), share ? tr("drawer.savedShared", "Other apps (omp, API clients) use these settings from their next request.")
                                                                         : tr("drawer.savedOwn", "Other apps use their own settings again."));
    } catch (e) {
      toast("error", tr("drawer.savedHere", "Saved here, but not for other apps"), e.message, 6000);
    }
    return;
  }
  toast("success", tr("drawer.saved", "Chat settings saved"), settings.temperature === 0 ? tr("drawer.savedGreedy", "Greedy: the same question gives the same answer.") : "");
};
$("sampling-btn").onclick = () => openDrawer(true);
$("drawer-close").onclick = () => openDrawer(false);
$("scrim").onclick = () => openDrawer(false);
document.addEventListener("keydown", (e) => { if (e.key === "Escape" && $("drawer").dataset.open === "true") openDrawer(false); });

// ------------------------------------------------------------------ language (serve/web/i18n.js)
// The user's own choice, kept in this browser: English until they pick another. /?lang=de shows one for this visit only.
const urlLang = new URLSearchParams(location.search).get("lang");
$("lang").innerHTML = StrataI18n.LANGUAGES.map(([code, name]) => `<option value="${esc(code)}">${esc(name)}</option>`).join("");
function showLanguage() {
  $("lang").value = StrataI18n.lang;
  renderEmptyChat();
  setSidebar(sidebarOpen, false);
  outputs();
  renderChat();
  setBusy(!!busy);
  if (lastMetrics) render(lastMetrics);
}
$("lang").onchange = async () => {
  store.set("lang", $("lang").value);
  await StrataI18n.setLanguage($("lang").value);
  showLanguage();
};

// ------------------------------------------------------------------ shortcuts
// Ctrl/Cmd+K searches the chats, Ctrl/Cmd+Shift+O starts one, Ctrl/Cmd+/ opens Chat settings,
// Escape closes what is open or stops the answer.
window.addEventListener("keydown", (e) => {
  const mod = e.ctrlKey || e.metaKey, key = e.key.toLowerCase();
  if (mod && !e.shiftKey && key === "k") {
    e.preventDefault();
    if (listOn) { setSidebar(true, true); $("sidebar-search").focus(); $("sidebar-search").select(); }
    else $("input").focus();
    return;
  }
  if (mod && e.shiftKey && key === "o") {
    e.preventDefault();
    if (listOn) startChat(); else $("new-btn").click();
    return;
  }
  if (mod && key === "/") {
    e.preventDefault();
    openDrawer(true);
    return;
  }
  if (e.key === "Escape") {
    if ($("drawer").dataset.open === "true") { openDrawer(false); return; }
    if (panel) { closePanel(); return; }
    if (busy) { busy.controller.abort(); return; }
  }
});

// ------------------------------------------------------------------ start
async function start() {
  await StrataI18n.setLanguage(urlLang || store.get("lang", DEFAULT_LANG));
  $("lang").value = StrataI18n.lang;
  renderEmptyChat();
  initChats();
  if (settings.chatList) await setChatList(true, false);       // the saved-chats list is read before the first draw
  setBusy(false);
  renderChat();
  // /?q=... fills the question in and focuses the box; it is never sent from the address (#4221): any page can link here,
  // and a send would go out with the API key and the MCP tools saved in this browser. The person presses Send.
  const startQuestion = new URLSearchParams(location.search).get("q");
  if (startQuestion) {
    history.replaceState(null, "", location.pathname + location.hash);
    $("input").value = startQuestion;
    autosize();
  }
  loadHealth().then(loadMcp);
  showTab(location.hash.slice(1) || "chat");
  if (startQuestion && tab === "chat") $("input").focus();
  poll();
  requestAnimationFrame(fitHeader);
}
start();

// ------------------------------------------------------------------ images (POST /v1/images/generations)
$("img-form").onsubmit = async (ev) => {
  ev.preventDefault();
  const prompt = $("img-prompt").value.trim();
  if (!prompt) return;
  const body = {prompt, size: $("img-size").value, response_format: "b64_json"};
  if ($("img-seed").value !== "") body.seed = Number($("img-seed").value);
  imageBusy = true;
  $("img-go").disabled = true;
  paintLive();
  const t0 = performance.now();
  $("img-hint").textContent = "Generating\u2026 (a minute or more on a small GPU)";
  try {
    const r = await fetch("v1/images/generations", {method: "POST", headers: headers(true), body: JSON.stringify(body)});
    const j = await r.json();
    if (!r.ok) throw new Error((j.error && j.error.message) || r.statusText);
    for (const d of j.data) {
      const fig = document.createElement("figure");
      const img = document.createElement("img");
      img.src = "data:image/png;base64," + d.b64_json;
      img.alt = prompt;
      const cap = document.createElement("figcaption");
      cap.textContent = `${j.size}, seed ${d.seed}, ${((performance.now() - t0) / 1000).toFixed(0)} s: ${prompt}`;
      fig.append(img, cap);
      $("img-results").prepend(fig);
    }
    $("img-hint").textContent = "Done. Right-click an image to save it.";
  } catch (e) {
    $("img-hint").textContent = "";
    toast("error", "No image", String(e.message || e), 8000);
  } finally {
    imageBusy = false;
    $("img-go").disabled = false;
    paintLive();
  }
};
