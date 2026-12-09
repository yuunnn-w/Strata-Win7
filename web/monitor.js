"use strict";
const $ = id => document.getElementById(id);
let selected = null, detail = null, pane = "input", records = [], state = null, operating = false, stamp = "", actionError = "";
let apiKey = sessionStorage.getItem("strata.monitor.key") || "";
document.documentElement.dataset.theme = localStorage.getItem("strata.theme") || "dark";
// the page follows the same language choice as the chat page; Chinese unless the reader picked another
const langOf = () => { try { return JSON.parse(localStorage.getItem("strata.lang") || "") || "zh"; } catch (e) { return "zh"; } };
const seconds = n => typeof n === "number" ? `${n.toFixed(2)} s` : "—";
const speed = n => typeof n === "number" ? n.toFixed(1) : "—";
const gb = n => typeof n === "number" ? (n / 1073741824).toFixed(1) : "—";
const active = r => !["completed", "error", "disconnected"].includes(r.state);
const stateName = s => ({completed: tr("reqState.completed", "completed"), error: tr("reqState.error", "error"),
                         generating: tr("reqState.generating", "generating"), reading: tr("reqState.reading", "reading"),
                         queued: tr("reqState.queued", "queued"), loading: tr("reqState.loading", "loading"),
                         disconnected: tr("reqState.disconnected", "disconnected"), idle: tr("reqState.idle", "idle"),
                         unloaded: tr("reqState.unloaded", "unloaded"), starting: tr("reqState.starting", "starting"),
                         done: tr("reqState.completed", "completed")})[s] || s;
// The run's average decode speed: every token produced over the run divided by the run's decode time, from each
// finished request's engine timings (predicted_n over predicted_ms). Token-weighted, so a short request does not
// outweigh a long one - the same figure the engine's DONE lines and the server's totals report. Not the last request.
function averageDecodeSpeed(rows) {
  let tokens = 0, ms = 0;
  for (const r of rows) {
    const t = r.timings;
    if (!t) continue;
    const n = t.predicted_n, d = t.predicted_ms;
    if (typeof n === "number" && typeof d === "number" && n >= 2 && d > 0) { tokens += n; ms += d; }
  }
  return ms > 0 ? tokens / (ms / 1000) : null;
}
function text(id, value) { const el = $(id); if (el.textContent !== String(value)) el.textContent = value; }
async function api(path, body) {
  const response = await fetch(path, {cache:"no-store", headers:{...(apiKey ? {Authorization:`Bearer ${apiKey}`} : {}), ...(body !== undefined ? {"Content-Type":"application/json"} : {})}, ...(body !== undefined ? {method:"POST", body:JSON.stringify(body)} : {})});
  const value = await response.json();
  if (!response.ok) {
    if (response.status === 401) $("auth").hidden = false;
    throw new Error(value.error?.message || `HTTP ${response.status}`);
  }
  return value;
}
function notice(message) { $("error").hidden = !message; text("error", message || ""); }
function list() {
  const query = $("search").value.toLowerCase(), filter = $("filter").value;
  const visible = records.filter(r => `${r.id} ${r.path} ${r.model}`.toLowerCase().includes(query) && (filter === "all" || (filter === "active" ? active(r) : r.state === filter)));
  const nextStamp = JSON.stringify([visible, selected]);
  if (stamp === nextStamp) return;
  stamp = nextStamp;
  const focusId = document.activeElement?.dataset.request;
  $("requests").replaceChildren();
  if (!visible.length) {
    const empty = document.createElement("div"); empty.className = "empty";
    empty.textContent = records.length ? tr("monitor.noMatch", "No matching requests.")
                                       : tr("monitor.noRequests", "No requests yet. API calls will appear here automatically.");
    $("requests").append(empty);
  }
  for (const r of visible) {
    const button = document.createElement("button"); button.className = `request${selected === r.id ? " selected" : ""}`;
    button.dataset.request = r.id; button.setAttribute("aria-label", `Request ${r.id}`); button.setAttribute("aria-pressed", String(selected === r.id));
    const row = document.createElement("div"); row.className = "row";
    const time = document.createElement("span"); time.textContent = new Date(r.started_at * 1000).toLocaleTimeString();
    const tag = document.createElement("span"); tag.className = `tag ${r.state}`; tag.textContent = stateName(r.state);
    row.append(time, tag);
    const endpoint = document.createElement("div"); endpoint.className = "endpoint"; endpoint.textContent = `POST ${r.path}`;
    const meta = document.createElement("div"); meta.className = "small";
    meta.textContent = `${r.id} · ${seconds(r.wallclock_s)} · ${r.stream ? tr("monitor.stream", "stream") : tr("monitor.jsonResponse", "JSON response")}${r.http_status ? ` · HTTP ${r.http_status}` : ""}`;
    button.append(row, endpoint, meta);
    button.onclick = async () => { selected = r.id; detail = null; list(); await showDetail(); };
    $("requests").append(button);
    if (focusId === r.id) button.focus({preventScroll:true});
  }
}
function content() {
  if (!detail) return;
  let value = detail[pane] || (pane === "response" && detail.stream ? tr("monitor.streamNote", "Streaming response: see Output and the request error, if any.") : tr("monitor.noContent", "No content."));
  if (pane === "output") { try { value = JSON.stringify(JSON.parse(value), null, 2); } catch (_) {} }
  text("content", value);
  const note = pane === "output" && detail.error ? tr("monitor.noteOutputError", "Raw model output retained for diagnosis. The API returned an error.")
             : pane === "input" ? tr("monitor.noteInput", "Original request body.")
             : pane === "output" ? tr("monitor.noteOutput", "Model answer. JSON is formatted here for readability.")
             : pane === "reasoning" ? tr("monitor.noteReasoning", "Separate reasoning content, when enabled.")
             : tr("monitor.noteResponse", "API response body.");
  text("content-note", note + (detail[`${pane}_truncated`] ? tr("monitor.noteTruncated", " Monitor capture truncated at 256K characters; the API response was not shortened.") : ""));
}
async function showDetail() {
  if (!selected) return;
  const id = selected;
  const value = await api(`/api/requests?id=${encodeURIComponent(id)}`);
  if (selected !== id) return;
  detail = value; $("selection").hidden = false; $("no-selection").hidden = true;
  text("detail-title", `${value.id} · ${value.path}`);
  text("detail-status", stateName(value.state)); $("detail-status").className = `tag ${value.state}`;
  text("detail-time", new Date(value.started_at * 1000).toLocaleString());
  text("detail-wall", seconds(value.wallclock_s ?? ((Date.now() / 1000) - value.started_at)));
  text("detail-load", seconds(value.load_s)); text("detail-queue", seconds(value.queue_s)); text("detail-first", seconds(value.first_token_s));
  text("detail-prompt", value.usage?.prompt_tokens ?? value.usage?.input_tokens ?? "—");
  text("detail-tokens", value.usage?.completion_tokens ?? value.usage?.output_tokens ?? "—");
  text("detail-speed", speed(value.timings?.predicted_per_second)); text("detail-format", value.response_format || "text");
  $("detail-error").hidden = !value.error; text("detail-error", value.error?.message || ""); content();
}
async function refresh() {
  try {
    const [status, metrics, reqHistory] = await Promise.all([api("/v1/status"), api("/metrics"), api("/api/requests")]);
    state = status; records = reqHistory.requests;
    status.loaded = reqHistory.loaded; status.auto_load = reqHistory.auto_load;
    const hw = metrics.hardware || {}, live = metrics.live || {}, st = metrics.hardware_static || {};
    text("gpu", hw.gpu_util == null ? "—" : `${hw.gpu_util.toFixed(0)}%`);
    text("gpu-name", st.gpu_name || st.gpu_note || tr("monitor.noNvidia", "nvidia-smi unavailable"));
    text("vram", hw.gpu_mem_used == null ? "—" : gb(hw.gpu_mem_used));
    text("vram-detail", hw.gpu_mem_total ? tr("monitor.vramOfTotal", "of {n} GB total", {n: gb(hw.gpu_mem_total)}) : "");
    text("temp", hw.gpu_temp == null ? "—" : `${hw.gpu_temp.toFixed(0)} °C`);
    text("power", hw.gpu_power == null ? "" : `${hw.gpu_power.toFixed(0)} W${hw.gpu_power_limit ? tr("monitor.powerLimit", " of {n} W", {n: hw.gpu_power_limit.toFixed(0)}) : ""}`);
    const gen = hw.gpu_pcie_gen_max || hw.gpu_pcie_gen;
    text("pcie", gen ? `Gen${gen}` : "—");
    const link = hw.gpu_pcie_width ? `x${hw.gpu_pcie_width}${hw.gpu_pcie_width_max > hw.gpu_pcie_width ? tr("monitor.pcieOf", " of x{n}", {n: hw.gpu_pcie_width_max}) : ""}` : "";
    const rx = hw.gpu_pcie_rx_mb == null ? "" : `RX ${hw.gpu_pcie_rx_mb.toFixed(0)} MB/s`;
    const tx = hw.gpu_pcie_tx_mb == null ? "" : `TX ${hw.gpu_pcie_tx_mb.toFixed(0)} MB/s`;
    text("pcie-detail", [link, rx, tx].filter(Boolean).join(" · ") || tr("monitor.noNvidia", "nvidia-smi unavailable"));
    text("cpu", hw.cpu == null ? "—" : `${hw.cpu.toFixed(0)}%`);
    text("cpu-name", [st.cpu_name, st.cores ? tr("monitor.cores", "{n} cores", {n: st.cores}) : null, st.threads ? tr("monitor.threadsShort", "{n} threads", {n: st.threads}) : null].filter(Boolean).join(" · "));
    if (live.state === "generating") {
      text("live", (live.tok_s || 0).toFixed(1));
      text("live-detail", tr("monitor.liveGenerating", "tokens / second · {n} written", {n: live.generated || 0}));
    } else if (live.state === "reading") {
      text("live", live.prompt_total ? `${Math.round((100 * (live.prompt_read || 0)) / live.prompt_total)}%` : tr("monitor.liveReading", "Reading"));
      text("live-detail", live.prompt_total ? `${live.prompt_read || 0} / ${live.prompt_total} ${tr("monitor.promptTokens", "prompt tokens")}` : "");
    } else {
      text("live", stateName(live.state || "—"));
      text("live-detail", live.queued ? tr("monitor.queuedN", "{n} queued", {n: live.queued}) : tr("monitor.waitingRequest", "Waiting for a request"));
    }
    if (selected && !records.some(r => r.id === selected)) {
      selected = detail = null; $("selection").hidden = true; $("no-selection").hidden = false;
    }
    const inflight = Math.max(status.activity.in_flight, records.filter(active).length);
    const loading = records.some(r => r.state === "loading");
    text("loaded", loading ? tr("monitor.loadingState", "Loading…") : inflight ? tr("monitor.inUse", "In use") : status.loaded ? tr("monitor.loadedState", "Loaded") : tr("monitor.unloadedState", "Unloaded"));
    $("model-state").className = `value ${inflight || loading ? "busy" : status.loaded ? "loaded" : ""}`;
    text("model", status.model); text("count", records.length);
    text("active", inflight ? tr("monitor.activeQueued", "{n} active / queued", {n: inflight})
                            : status.auto_load ? tr("monitor.autoLoad", "Loads automatically on the next request") : tr("monitor.noActive", "No active requests"));
    const last = records.find(r => !active(r));
    text("wall", last ? seconds(last.wallclock_s) : "—"); text("speed", speed(averageDecodeSpeed(records.filter(r => !active(r)))));
    $("load").disabled = operating || Boolean(inflight) || status.loaded; $("unload").disabled = operating || Boolean(inflight) || !status.loaded;
    list(); if (selected) await showDetail();
    text("updated", tr("monitor.liveAt", "Live · updated {time}", {time: new Date().toLocaleTimeString()}));
    if (!operating) notice(actionError);
  } catch (error) { notice(error.message); text("updated", tr("monitor.disconnected", "Disconnected · retrying")); $("load").disabled = $("unload").disabled = true; }
}
async function control(load) {
  actionError = "";
  operating = true; $("load").disabled = $("unload").disabled = true;
  text("loaded", load ? tr("monitor.loadingState", "Loading…") : tr("monitor.unloadingState", "Unloading…"));
  try { await api(load ? "/load" : "/unload", {}); notice(""); }
  catch (error) { actionError = error.message; notice(actionError); }
  finally { operating = false; await refresh(); }
}
$("load").onclick = () => control(true); $("unload").onclick = () => control(false);
$("key").onclick = () => { $("auth").hidden = !$("auth").hidden; if (!$("auth").hidden) $("api-key").focus(); };
$("auth").onsubmit = async event => { event.preventDefault(); apiKey = $("api-key").value.trim(); sessionStorage.setItem("strata.monitor.key", apiKey); $("auth").hidden = true; await refresh(); };
$("theme").onclick = () => { const theme = document.documentElement.dataset.theme === "dark" ? "light" : "dark"; document.documentElement.dataset.theme = theme; localStorage.setItem("strata.theme", theme); };
$("search").oninput = list; $("filter").onchange = list;
document.querySelectorAll("[data-pane]").forEach(button => { button.onclick = () => { pane = button.dataset.pane; document.querySelectorAll("[data-pane]").forEach(b => b.setAttribute("aria-selected", String(b === button))); content(); }; });
$("copy").onclick = async () => { try { await navigator.clipboard.writeText($("content").textContent); text("copy", tr("monitor.copied", "Copied")); setTimeout(() => text("copy", tr("monitor.copy", "Copy")), 1500); } catch (_) { notice(tr("monitor.noClipboard", "Clipboard unavailable; select the text to copy it.")); } };
async function poll() { await refresh(); setTimeout(poll, 2000); }
StrataI18n.setLanguage(langOf()).then(poll);
