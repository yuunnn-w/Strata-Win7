//! HTTP routing: OpenAI endpoints, admin/monitor endpoints, the static web page.

use std::convert::Infallible;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{DefaultBodyLimit, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::json;

use strata_chat::{render, ChatMessage, RenderOptions};

use crate::api::*;
use crate::generation::{now_unix, queue_permit, spawn_generation, GenSettings, OutEvent};
use crate::inference::{Finish, Sampling};
use crate::state::AppState;

pub fn router(state: Arc<AppState>) -> Router {
    let api = Router::new()
        .route("/health", get(health))
        .route("/v1/health", get(health))
        .route("/v1/models", get(models))
        .route("/props", get(props))
        .route("/v1/status", get(status))
        .route("/metrics", get(metrics))
        .route("/metrics/prometheus", get(prometheus))
        .route("/slots", get(slots))
        .route("/api/requests", get(requests))
        .route("/settings", get(settings_get).post(settings_post))
        .route("/mcp", get(mcp))
        .route("/load", post(load))
        .route("/unload", post(unload))
        .route("/v1/vram", post(vram))
        .route("/v1/load", post(load))
        .route("/v1/unload", post(unload))
        .route("/api/agent/status", get(agent_status))
        .route("/api/agent/config", get(agent_config))
        .route("/api/agent/schema", get(agent_schema))
        .route("/api/agent/performance", get(agent_performance))
        .route("/api/agent/log", get(agent_log))
        .route("/api/agent/last_report", get(agent_last_report))
        .route("/api/agent/preview", post(agent_preview))
        .route("/api/agent/apply", post(agent_apply))
        .route("/api/agent/restart", post(agent_restart))
        .route("/api/agent/rollback", post(agent_rollback))
        .route("/api/agent/benchmark", post(agent_benchmark))
        .route("/v1/chat/completions", post(chat_completions))
        .route("/v1/completions", post(completions));

    // A 4 MB photo is ~5.4 MB as a base64 data URL; axum's 2 MB default would reject it.
    let api = api.layer(DefaultBodyLimit::max(64 * 1024 * 1024));
    let mut app = api;
    if let Some(web) = state.web_dir() {
        if web.is_dir() {
            // The page's links are written as `web/...` (the upstream server serves the project root),
            // so the same directory is mounted at /web and at / for `/` and `/monitor.html`.
            let index = web.join("index.html");
            let root = tower_http::services::ServeDir::new(&web)
                .append_index_html_on_directories(true)
                .fallback(tower_http::services::ServeFile::new(index));
            // no-cache on the page's own files: the browser revalidates with the ETag tower-http
            // sends, so a new build's CSS/JS/translations are used at once instead of a stale copy.
            let statics = axum::Router::new()
                .nest_service("/web", tower_http::services::ServeDir::new(&web))
                .fallback_service(root)
                .layer(axum::middleware::from_fn(no_store_cache));
            app = app.merge(statics);
        }
    }
    let guard_state = Arc::clone(&state);
    app.with_state(state)
        .layer(axum::middleware::from_fn_with_state(guard_state, host_guard))
}

/// Force the browser to ask whether a page file changed before using its copy.
async fn no_store_cache(
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    let mut response = next.run(request).await;
    response.headers_mut().insert(
        axum::http::header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-cache"),
    );
    response
}

/// DNS-rebinding protection: when `[server] allowed_hosts` is set, every request must carry one
/// of those host names, whatever endpoint it asks for.
async fn host_guard(
    State(state): State<Arc<AppState>>,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    if !state.settings.allowed_hosts.is_empty() {
        let host = request
            .headers()
            .get(axum::http::header::HOST)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        let hostname = host.split(':').next().unwrap_or("");
        if !state.settings.allowed_hosts.iter().any(|h| h == hostname) {
            return err(
                StatusCode::FORBIDDEN,
                "invalid_request_error",
                "host not allowed",
                Some("host_not_allowed"),
            );
        }
    }
    next.run(request).await
}

fn err(status: StatusCode, kind: &'static str, message: impl Into<String>, code: Option<&str>) -> Response {
    (status, Json(ErrorBody::new(kind, message, code))).into_response()
}

fn authorize(state: &AppState, headers: &HeaderMap) -> Result<(), Response> {
    if state.settings.api_keys.is_empty() {
        return Ok(());
    }
    let bearer = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::to_string);
    let xkey = headers
        .get("x-api-key")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let given = bearer.or(xkey);
    match given {
        Some(key) if state.settings.api_keys.iter().any(|k| k == &key) => Ok(()),
        Some(_) => Err(err(StatusCode::UNAUTHORIZED, "authentication_error", "invalid API key", None)),
        None => Err(err(
            StatusCode::UNAUTHORIZED,
            "authentication_error",
            "missing API key: send Authorization: Bearer <key> or x-api-key",
            None,
        )),
    }
}

fn info_u64(info: &std::collections::BTreeMap<String, String>, key: &str) -> Option<u64> {
    info.get(key).and_then(|v| v.parse().ok())
}

fn engine_health(state: &AppState) -> EngineHealth {
    let st = state.engine.state();
    let info_version = state.engine.version();
    let info = state.engine.info();
    EngineHealth {
        mode: match state.settings.engine_kind {
            crate::engine::EngineKind::Q4Lite => "strata",
            crate::engine::EngineKind::Strata => "gguf",
        },
        state: match st {
            crate::engine::EngineState::Unloaded => "unloaded",
            crate::engine::EngineState::Loading => "loading",
            crate::engine::EngineState::Ready => "ready",
            crate::engine::EngineState::Failed => "failed",
        },
        ready: st == crate::engine::EngineState::Ready,
        context: state.ctx(),
        queue_depth: (state.settings.max_queue - state.queue.available_permits()) as u32,
        version: info_version,
        last_error: None,
        generation: state.engine.generation(),
        expert_slots: info_u64(&info, "expert_slots"),
        experts: info_u64(&info, "experts"),
        expert_cache_mib: info_u64(&info, "expert_cache_mib"),
        vram_free_mib: info_u64(&info, "vram_free_mib"),
        spec: info_u64(&info, "spec"),
        mtp_max: info_u64(&info, "mtp_max"),
        lookup: info_u64(&info, "lookup"),
    }
}

async fn health(State(state): State<Arc<AppState>>) -> Json<HealthResponse> {
    let mut engine = engine_health(&state);
    if state.is_restarting() {
        engine.state = "restarting".into();
        engine.ready = false;
    }
    engine.last_error = state.engine.last_error().await;
    let vision_on = state.live().vision_enabled
        && state.live().mmproj.is_some()
        && state.live().vision_exe.as_ref().is_some_and(|p| p.is_file());
    Json(HealthResponse {
        status: if engine.ready { "ok" } else { "degraded" },
        model: state.settings.model_name.clone(),
        family: "qwen4",
        images: vision_on,
        image_generation: false,
        thinking: true,
        engine,
        vision: VisionHealth {
            enabled: vision_on,
            reader: "cpu",
            mmproj: state.live().mmproj.as_ref().map(|p| p.display().to_string()),
            gpu: state.live().vision_gpu,
        },
        uptime_s: state.started.elapsed().as_secs(),
    })
}

async fn settings_get() -> Json<serde_json::Value> {
    // The page only needs to know whether its per-client settings are shared server-wide; they are not.
    Json(json!({"shared": false}))
}

async fn settings_post(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(_body): Json<serde_json::Value>,
) -> Response {
    if let Err(r) = authorize(&state, &headers) {
        return r;
    }
    Json(json!({"shared": false})).into_response()
}

async fn mcp() -> Json<serde_json::Value> {
    // No MCP servers here; the page hides its tool lab when the list is empty.
    Json(json!({"servers": [], "tools": []}))
}

async fn models(State(state): State<Arc<AppState>>) -> Json<ModelList> {
    let created = now_unix();
    let mut data = vec![ModelCard {
        id: state.settings.model_name.clone(),
        object: "model",
        created,
        owned_by: "strata-win7",
    }];
    for alias in &state.settings.model_aliases {
        data.push(ModelCard {
            id: alias.clone(),
            object: "model",
            created,
            owned_by: "strata-win7",
        });
    }
    Json(ModelList {
        object: "list",
        data,
    })
}

async fn props(State(state): State<Arc<AppState>>) -> Json<PropsResponse> {
    Json(PropsResponse {
        model_name: state.settings.model_name.clone(),
        model_dir: state.settings.model_dir.as_ref().map(|p| p.display().to_string()),
        context: state.ctx(),
        server_version: env!("CARGO_PKG_VERSION"),
        strata_version: crate::UPSTREAM_VERSION,
        engine_version: state.engine.version(),
        cuda: "11.4",
        arch: "sm_75/sm_80/sm_86",
        thinking: true,
        vision: state.live().vision_enabled && state.live().mmproj.is_some(),
        config: state.settings.config_path.as_ref().map(|p| p.display().to_string()),
        engine_args: state.settings.engine_args,
        tokenizer: state.tokenizer.as_ref().map(|t| TokenizerInfo {
            pre: t.pre().to_string(),
            vocab: t.len(),
            eos: t.eos_ids().to_vec(),
        }),
    })
}

async fn status(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if let Err(r) = authorize(&state, &headers) {
        return r;
    }
    let mut engine = engine_health(&state);
    engine.last_error = state.engine.last_error().await;
    let loaded = engine.ready;
    let active = state.metrics.active.load(Ordering::Relaxed);
    Json(json!({
        "model": state.settings.model_name,
        "loaded": loaded,
        "auto_load": true,
        "activity": {"in_flight": active, "queued": 0},
        "engine": engine,
        "queue": {
            "capacity": state.settings.max_queue,
            "available": state.queue.available_permits(),
            "waiting": (state.settings.max_queue - state.queue.available_permits()) as usize,
        },
        "metrics": metrics_snapshot(&state),
    }))
    .into_response()
}

fn metrics_snapshot(state: &AppState) -> MetricsSnapshot {
    let m = &state.metrics;
    let prompt = m.prompt_tokens.load(Ordering::Relaxed);
    let completion = m.completion_tokens.load(Ordering::Relaxed);
    let prefill_ms = m.prefill_ms.load(Ordering::Relaxed);
    let decode_ms = m.decode_ms.load(Ordering::Relaxed);
    MetricsSnapshot {
        requests_total: m.requests_total.load(Ordering::Relaxed),
        requests_ok: m.requests_ok.load(Ordering::Relaxed),
        requests_failed: m.requests_failed.load(Ordering::Relaxed),
        cancelled: m.cancelled.load(Ordering::Relaxed),
        rejected: m.rejected.load(Ordering::Relaxed),
        active: m.active.load(Ordering::Relaxed),
        prompt_tokens: prompt,
        completion_tokens: completion,
        cached_tokens: m.cached_tokens.load(Ordering::Relaxed),
        decode_ms,
        prefill_ms,
        decode_tok_s: if decode_ms > 0 { completion as f64 * 1000.0 / decode_ms as f64 } else { 0.0 },
        prefill_tok_s: if prefill_ms > 0 { prompt as f64 * 1000.0 / prefill_ms as f64 } else { 0.0 },
    }
}

async fn metrics(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if let Err(r) = authorize(&state, &headers) {
        return r;
    }
    Json(metrics_body(&state).await).into_response()
}

async fn metrics_body(state: &AppState) -> serde_json::Value {
    let m = metrics_snapshot(&state);
    let loaded = state.engine.state() == crate::engine::EngineState::Ready;
    let active = state.metrics.active.load(Ordering::Relaxed);
    let log = state.requests.lock().await;
    let requests: Vec<serde_json::Value> = log
        .iter()
        .take(12)
        .map(|r| {
            json!({
                "id": r.id, "time": r.started, "path": r.endpoint, "stream": r.stream,
                "state": r.state, "finish": r.finish,
                "prompt_tokens": r.prompt_tokens, "reused": r.cached_tokens,
                "output_tokens": r.completion_tokens,
                "prompt_ms": r.prompt_ms, "decode_ms": r.decode_ms,
                "decode_tok_s": r.tok_s,
                "duration_s": (r.prompt_ms + r.decode_ms) / 1000.0,
                "error": r.error,
            })
        })
        .collect();
    let info = state.engine.info();
    let busy = active > 0;
    let generated = state.metrics.active_tokens.load(Ordering::Relaxed);
    let prompt = state.metrics.active_prompt.load(Ordering::Relaxed);
    let prompt_read = state.metrics.active_read.load(Ordering::Relaxed);
    let reused = state.metrics.active_reused.load(Ordering::Relaxed);
    let prefill_rate = state.metrics.prefill_tok_s();
    let generating = busy && loaded && generated > 0;
    let reading = busy && loaded && !generating;
    // The page knows these four states; "starting" is a request waiting for the engine to load.
    let live_state = if busy && !loaded {
        "starting"
    } else if generating {
        "generating"
    } else if reading {
        "reading"
    } else if loaded {
        "idle"
    } else {
        "unloaded"
    };
    let live = json!({
        "state": live_state,
        "queued": (state.settings.max_queue - state.queue.available_permits()) as u64,
        "phase": if !busy { "idle" } else if !loaded { "loading" } else if generating { "decode" } else { "prefill" },
        "prompt_tokens": if busy { json!(prompt) } else { json!(null) },
        "prompt_read": if reading { json!(prompt_read) } else { json!(null) },
        "prompt_total": if reading { json!(prompt.max(prompt_read)) } else { json!(null) },
        "reused": if busy { json!(reused) } else { json!(null) },
        "generated": if busy { json!(generated) } else { json!(null) },
        "max_tokens": if busy { json!(state.metrics.active_max.load(Ordering::Relaxed)) } else { json!(null) },
        "tok_s": if generating { json!(live_tok_s(state)) } else { json!(null) },
        "tok_s_mean": if generating { json!(live_tok_s(state)) } else { json!(null) },
        "prefill_tok_s_mean": if busy { json!(prefill_rate) } else { json!(null) },
        "elapsed_s": if busy { json!(live_elapsed_s(state)) } else { json!(null) },
    });
    state.hardware.record_speed(
        if generating { Some(live_tok_s(state)) } else { None },
        if busy && prefill_rate > 0.0 { Some(prefill_rate) } else { None },
    );
    let mut engine = json!({
        "model": state.settings.model_name,
        "max_context": state.ctx(),
        "images": state.live().vision_enabled && state.live().mmproj.is_some(),
        "version": crate::UPSTREAM_VERSION,
        "state": if loaded { "loaded" } else { "unloaded" },
        "kind": state.settings.engine_kind.as_str(),
        "gen": state.engine.generation(),
    });
    for (key, value) in [
        ("expert_slots", info_u64(&info, "expert_slots")),
        ("experts", info_u64(&info, "experts")),
        ("expert_cache_mib", info_u64(&info, "expert_cache_mib")),
        ("vram_free_mib", info_u64(&info, "vram_free_mib")),
        ("spec", info_u64(&info, "spec")),
        ("mtp_max", info_u64(&info, "mtp_max")),
        ("lookup", info_u64(&info, "lookup")),
    ] {
        if let Some(v) = value {
            engine[key] = json!(v);
        }
    }
    let cc_mib = info_u64(&info, "conversation_cache_mib").unwrap_or(0);
    let cc_slots = info_u64(&info, "conversation_cache_slots").unwrap_or(0);
    let cc = state.engine.conv_cache();
    let requests_reused = log.iter().filter(|r| r.cached_tokens > 0).count() as u64;
    let last = log.front();
    let conversation_cache = json!({
        "enabled": cc_mib > 0 && cc_slots > 0,
        "slots": cc_slots,
        "budget_mib": cc_mib,
        "parked": cc.parked,
        "bytes": cc.bytes,
        "requests": m.requests_total,
        "requests_reused": requests_reused,
        "reused_tokens": m.cached_tokens,
        "prompt_tokens": m.prompt_tokens,
        "last_prompt": last.map(|r| r.prompt_tokens),
        "last_reused": last.map(|r| r.cached_tokens),
        "last_event": cc.last_event,
        "last_at": cc.last_at,
        "last_tokens": cc.last_tokens,
        "parks": cc.parks,
        "restores": cc.restores,
        "evictions": cc.evictions,
        "refused": cc.refused,
        "refused_total": cc.refused_total,
        "last_refused": cc.last_refused,
    });
    json!({
        "time": now_unix(),
        "engine": engine,
        "live": live,
        "requests": requests,
        "requests_kept": log.len(),
        "totals": {
            "since": state.since_epoch(),
            "requests": m.requests_total,
            "prompt_tokens": m.prompt_tokens,
            "reused": m.cached_tokens,
            "output_tokens": m.completion_tokens,
            "prompt_ms": m.prefill_ms,
            "decode_ms": m.decode_ms,
        },
        "hardware": state.hardware.latest(),
        "hardware_static": state.hardware.static_info(),
        "history": state.hardware.history_json(),
        "conversation_cache": conversation_cache,
        "metrics": m,
    })
}

fn live_elapsed_s(state: &AppState) -> f64 {
    let started = state.metrics.active_started_ms.load(Ordering::Relaxed);
    if started == 0 {
        return 0.0;
    }
    (now_unix() as f64 * 1000.0 - started as f64) / 1000.0
}

fn live_tok_s(state: &AppState) -> f64 {
    let started = state.metrics.active_started_ms.load(Ordering::Relaxed);
    if started == 0 {
        return 0.0;
    }
    let now = now_unix() as f64 * 1000.0;
    let secs = (now - started as f64) / 1000.0;
    let tokens = state.metrics.active_tokens.load(Ordering::Relaxed) as f64;
    if secs > 0.05 {
        tokens / secs
    } else {
        0.0
    }
}

async fn prometheus(State(state): State<Arc<AppState>>, headers: HeaderMap) -> axum::response::Response {
    if let Err(r) = authorize(&state, &headers) {
        return r;
    }
    let m = metrics_snapshot(&state);
    let loaded = state.engine.state() == crate::engine::EngineState::Ready;
    let active = state.metrics.active.load(Ordering::Relaxed);
    let cc = state.engine.conv_cache();
    let refused: String = cc
        .refused
        .iter()
        .map(|(reason, n)| format!("strata:conversation_cache_refused_total{{reason=\"{reason}\"}} {n}\n"))
        .collect();
    let text = format!(
        "# HELP llamacpp:prompt_tokens_total Prompt tokens read
# TYPE llamacpp:prompt_tokens_total counter
llamacpp:prompt_tokens_total {}
# TYPE llamacpp:tokens_predicted_total counter
llamacpp:tokens_predicted_total {}
# TYPE llamacpp:prompt_tokens_seconds gauge
llamacpp:prompt_tokens_seconds {}
# TYPE llamacpp:predicted_tokens_seconds gauge
llamacpp:predicted_tokens_seconds {}
# TYPE llamacpp:requests_processing gauge
llamacpp:requests_processing {}
# TYPE llamacpp:requests_deferred gauge
llamacpp:requests_deferred {}
# TYPE strata:requests_total counter
strata:requests_total {}
# TYPE strata:requests_failed_total counter
strata:requests_failed_total {}
# TYPE strata:cancelled_total counter
strata:cancelled_total {}
# TYPE strata:model_loaded gauge
strata:model_loaded {}
# HELP strata:conversation_cache_parked Conversations parked now
# TYPE strata:conversation_cache_parked gauge
strata:conversation_cache_parked {}
# HELP strata:conversation_cache_parks_total Conversations parked
# TYPE strata:conversation_cache_parks_total counter
strata:conversation_cache_parks_total {}
# HELP strata:conversation_cache_restores_total Parked conversations restored
# TYPE strata:conversation_cache_restores_total counter
strata:conversation_cache_restores_total {}
# HELP strata:conversation_cache_evictions_total Parked conversations evicted
# TYPE strata:conversation_cache_evictions_total counter
strata:conversation_cache_evictions_total {}
# HELP strata:conversation_cache_refused_total Conversations the cache did not park, by reason
# TYPE strata:conversation_cache_refused_total counter
{}",
        m.prompt_tokens,
        m.completion_tokens,
        m.prefill_tok_s,
        m.decode_tok_s,
        active,
        (state.settings.max_queue - state.queue.available_permits()) as u64,
        m.requests_total,
        m.requests_failed,
        m.cancelled,
        if loaded { 1 } else { 0 },
        cc.parked,
        cc.parks,
        cc.restores,
        cc.evictions,
        refused,
    );
    (
        [(axum::http::header::CONTENT_TYPE, "text/plain; version=0.0.4; charset=utf-8")],
        text,
    )
        .into_response()
}

async fn slots(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if let Err(r) = authorize(&state, &headers) {
        return r;
    }
    let loaded = state.engine.state() == crate::engine::EngineState::Ready;
    let active = state.metrics.active.load(Ordering::Relaxed);
    let log = state.requests.lock().await;
    let prompt = log.front().map(|r| r.prompt_tokens).unwrap_or(0);
    Json(json!([{
        "id": 0,
        "n_ctx": state.ctx(),
        "is_processing": loaded && active > 0,
        "n_prompt_tokens": prompt,
    }]))
    .into_response()
}

#[derive(Debug, Deserialize, Default)]
struct RequestsQuery {
    #[serde(default)]
    limit: Option<usize>,
    #[serde(default)]
    id: Option<String>,
}

fn record_state(state: &str) -> &str {
    // Upstream's monitor treats everything except these three as still running.
    match state {
        "done" => "completed",
        other => other,
    }
}

fn record_json(r: &crate::state::RequestRecord) -> serde_json::Value {
    let wall = if r.decode_ms + r.prompt_ms > 0.0 {
        (r.decode_ms + r.prompt_ms) / 1000.0
    } else {
        0.0
    };
    json!({
        "id": r.id,
        "path": r.endpoint,
        "model": r.model,
        "state": record_state(&r.state),
        "stream": r.stream,
        "started_at": r.started,
        "wallclock_s": wall,
        "load_s": 0.0,
        "queue_s": 0.0,
        "first_token_s": r.prompt_ms / 1000.0,
        "usage": {
            "prompt_tokens": r.prompt_tokens,
            "completion_tokens": r.completion_tokens,
            "total_tokens": r.prompt_tokens + r.completion_tokens,
        },
        "timings": {
            "predicted_n": r.completion_tokens,
            "predicted_ms": r.decode_ms,
            "predicted_per_second": r.tok_s,
            "prompt_n": r.prompt_tokens,
            "prompt_ms": r.prompt_ms,
            "prompt_per_second": if r.prompt_ms > 0.0 { r.prompt_tokens as f64 * 1000.0 / r.prompt_ms } else { 0.0 },
        },
        "response_format": "text",
        "finish_reason": r.finish,
        "error": r.error.as_ref().map(|m| json!({"message": m})),
        "input": r.input,
        "output": r.output,
        "reasoning": r.reasoning,
    })
}

async fn requests(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<RequestsQuery>,
) -> Response {
    if let Err(r) = authorize(&state, &headers) {
        return r;
    }
    let limit = q.limit.unwrap_or(state.settings.request_log).min(1000);
    let log = state.requests.lock().await;
    if let Some(id) = q.id {
        if let Some(r) = log.iter().find(|r| r.id == id) {
            return Json(record_json(r)).into_response();
        }
        return Json(json!({"error": {"message": "no such request"}})).into_response();
    }
    let loaded = state.engine.state() == crate::engine::EngineState::Ready;
    Json(json!({
        "loaded": loaded,
        "auto_load": true,
        "requests": log.iter().take(limit).map(record_json).collect::<Vec<_>>(),
    }))
    .into_response()
}

async fn load(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if let Err(r) = authorize(&state, &headers) {
        return r;
    }
    match state.engine.load().await {
        Ok(()) => Json(json!({"status": "loaded", "context": state.ctx()})).into_response(),
        Err(e) => err(StatusCode::SERVICE_UNAVAILABLE, "engine_unavailable", e.to_string(), None),
    }
}

#[derive(Debug, serde::Deserialize, Default)]
struct VramRequest {
    reserve_mib: Option<u32>,
    device: Option<u32>,
}

/// `POST /v1/vram`: shrink or grow the engine's expert cache.  Only an engine started with
/// `--vram-elastic` answers; otherwise the engine's own refusal is passed through as 400.
async fn vram(State(state): State<Arc<AppState>>, headers: HeaderMap, body: Option<Json<VramRequest>>) -> Response {
    if let Err(r) = authorize(&state, &headers) {
        return r;
    }
    let req = body.map(|Json(b)| b).unwrap_or_default();
    let acquire = tokio::time::timeout(
        Duration::from_secs(30),
        state.engine.acquire(),
    )
    .await;
    let mut guard = match acquire {
        Ok(Ok(g)) => g,
        Ok(Err(e)) => return err(StatusCode::SERVICE_UNAVAILABLE, "engine_unavailable", e.to_string(), None),
        Err(_) => return err(StatusCode::SERVICE_UNAVAILABLE, "engine_busy", "the engine is busy; retry later", Some("engine_busy")),
    };
    let Some(client) = guard.client.as_mut() else {
        return err(StatusCode::SERVICE_UNAVAILABLE, "engine_unavailable", "the engine is not running", None);
    };
    match client.vram(req.reserve_mib, req.device).await {
        Ok(fields) => {
            let mut out = serde_json::Map::new();
            for (k, v) in fields {
                if k == "_line" {
                    continue;
                }
                if let Ok(n) = v.parse::<i64>() {
                    out.insert(k, json!(n));
                } else {
                    out.insert(k, json!(v));
                }
            }
            Json(serde_json::Value::Object(out)).into_response()
        }
        Err(e) => err(StatusCode::BAD_REQUEST, "invalid_request_error", e.to_string(), None),
    }
}

async fn unload(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if let Err(r) = authorize(&state, &headers) {
        return r;
    }
    state.engine.unload().await;
    Json(json!({"status": "unloaded"})).into_response()
}

fn model_allowed(state: &AppState, model: Option<&str>) -> bool {
    match model {
        None | Some("") => true,
        Some(m) => m == state.settings.model_name || state.settings.model_aliases.iter().any(|a| a == m),
    }
}

fn parse_stop(stop: Option<&serde_json::Value>) -> Vec<String> {
    match stop {
        None | Some(serde_json::Value::Null) => Vec::new(),
        Some(serde_json::Value::String(s)) => vec![s.clone()],
        Some(serde_json::Value::Array(items)) => items
            .iter()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect(),
        _ => Vec::new(),
    }
}

fn sampling_from_chat(req: &ChatRequest) -> Sampling {
    Sampling {
        temperature: req.temperature,
        top_p: req.top_p,
        top_k: req.top_k,
        min_p: req.min_p,
        presence_penalty: req.presence_penalty,
        frequency_penalty: req.frequency_penalty,
        repetition_penalty: req.repetition_penalty,
        penalty_last_n: req.penalty_last_n,
        seed: req.seed,
        logprobs: if req.logprobs.unwrap_or(false) {
            Some(req.top_logprobs.unwrap_or(0).min(20))
        } else {
            None
        },
        allowed_ids: None,
    }
}

/// One `<|image_pad|>` right after `<|vision_start|>` becomes `n` pads, where `n` is what the
/// encoder produced for that picture.  Any other `<|image_pad|>` is literal text.  Mirrors the
/// upstream server, so the engine's row count and the prompt agree.
fn expand_image_pads(
    tokenizer: &strata_tokenizer::Tokenizer,
    ids: Vec<u32>,
    counts: &[u32],
) -> Result<Vec<u32>, String> {
    let pad = tokenizer
        .id_of("<|image_pad|>")
        .ok_or_else(|| "the tokenizer has no <|image_pad|> token".to_string())?;
    let start = tokenizer
        .id_of("<|vision_start|>")
        .ok_or_else(|| "the tokenizer has no <|vision_start|> token".to_string())?;
    let literal = tokenizer.encode_data("<|image_pad|>");
    let mut out = Vec::with_capacity(ids.len());
    let mut k = 0usize;
    for (j, &t) in ids.iter().enumerate() {
        if t == pad && j > 0 && ids[j - 1] == start {
            if k == counts.len() {
                return Err("the prompt and its images do not match".into());
            }
            out.extend(std::iter::repeat_n(pad, counts[k] as usize));
            k += 1;
        } else if t == pad {
            out.extend_from_slice(&literal);
        } else {
            out.push(t);
        }
    }
    if k != counts.len() {
        return Err(format!(
            "{} image placeholder(s) for {} image(s)",
            k,
            counts.len()
        ));
    }
    Ok(out)
}

fn encode_prompt(
    tokenizer: &strata_tokenizer::Tokenizer,
    messages: &[ChatMessage],
    tools: Option<&[serde_json::Value]>,
    options: &RenderOptions,
) -> Result<(Vec<u32>, String), strata_chat::ChatError> {
    let rendered = render(messages, tools, options)?;
    let text = rendered.text();
    let ids = rendered.encode_with(|segment, allow_special| {
        if allow_special {
            tokenizer.encode(segment, true)
        } else {
            tokenizer.encode_data(segment)
        }
    });
    Ok((ids, text))
}

async fn chat_completions(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<ChatRequest>,
) -> Response {
    if let Err(r) = authorize(&state, &headers) {
        return r;
    }
    if !model_allowed(&state, req.model.as_deref()) {
        return err(StatusCode::NOT_FOUND, "invalid_request_error", format!("model {:?} not found", req.model.unwrap_or_default()), Some("model_not_found"));
    }
    if let Some(n) = req.n {
        if n > 1 {
            return err(StatusCode::BAD_REQUEST, "invalid_request_error", "n > 1 is not supported; send one request per choice", Some("unsupported_parameter"));
        }
    }
    if req.logprobs.unwrap_or(false) {
        return err(
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            "logprobs are not supported by this server yet",
            Some("unsupported_parameter"),
        );
    }
    if let Some(format) = req.response_format.as_ref().and_then(|v| v.get("type")).and_then(|v| v.as_str()) {
        if format != "text" {
            return err(
                StatusCode::BAD_REQUEST,
                "invalid_request_error",
                format!("response_format {format} is not supported by this server yet"),
                Some("unsupported_parameter"),
            );
        }
    }
    let Some(tokenizer) = state.tokenizer.clone() else {
        return err(StatusCode::SERVICE_UNAVAILABLE, "server_error", "no tokenizer is loaded (set model.tokenizer_gguf)", None);
    };
    let effort = req.reasoning_effort.as_deref().or_else(|| {
        req.chat_template_kwargs
            .as_ref()
            .and_then(|v| v.get("reasoning_effort"))
            .and_then(|v| v.as_str())
    });
    let enable_thinking = req.enable_thinking.or_else(|| {
        req.chat_template_kwargs
            .as_ref()
            .and_then(|v| v.get("enable_thinking"))
            .and_then(|v| v.as_bool())
    });
    let effort = match strata_chat::normalize_effort(enable_thinking, effort) {
        Ok(e) => e,
        Err(e) => {
            return err(StatusCode::BAD_REQUEST, "invalid_request_error", e.to_string(), Some("invalid_value"));
        }
    };
    let thinking = effort != "off";
    let tools = match req.tools.as_ref() {
        Some(serde_json::Value::Array(items)) => Some(items.as_slice()),
        _ => None,
    };
    let options = RenderOptions {
        add_generation_prompt: true,
        enable_thinking,
        reasoning_effort: req.reasoning_effort.clone(),
        preserve_thinking: req.preserve_thinking,
    };
    let (mut ids, prompt_text) = match encode_prompt(&tokenizer, &req.messages, tools, &options) {
        Ok(v) => v,
        Err(e) => return err(StatusCode::BAD_REQUEST, "invalid_request_error", e.to_string(), None),
    };
    let image_urls = crate::vision::collect_image_urls(&req.messages);
    let q4lite = state.settings.engine_kind == crate::engine::EngineKind::Q4Lite;
    let mut image_paths = Vec::new();
    let mut image_counts: Vec<u32> = Vec::new();
    let embeddings = if image_urls.is_empty() {
        None
    } else if q4lite {
        // The .strata engine reads and encodes the pictures itself (image=<path> keys).
        match crate::vision::write_images(&state, &image_urls).await {
            Ok(paths) => {
                image_paths = paths;
                None
            }
            Err(e) => {
                return err(StatusCode::BAD_REQUEST, "invalid_request_error", e.to_string(), Some("invalid_image"));
            }
        }
    } else {
        let Some(vision) = state.vision_snapshot() else {
            return err(StatusCode::BAD_REQUEST, "invalid_request_error", "this server has no vision reader configured", Some("unsupported_parameter"));
        };
        match vision.prepare(&image_urls, state.settings.allow_remote_images).await {
            Ok((path, counts)) => {
                tracing::info!(images = image_urls.len(), tokens = counts.iter().sum::<u32>(), "images encoded");
                image_counts = counts;
                Some(path)
            }
            Err(e) => {
                return err(StatusCode::BAD_REQUEST, "invalid_request_error", e.to_string(), Some("invalid_image"));
            }
        }
    };

    if !image_counts.is_empty() {
        match expand_image_pads(&tokenizer, ids, &image_counts) {
            Ok(expanded) => ids = expanded,
            Err(message) => {
                return err(StatusCode::BAD_REQUEST, "invalid_request_error", message, Some("invalid_image"));
            }
        }
    }

    let prompt_len = ids.len() as u32;
    if prompt_len >= state.ctx() {
        return err(
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            format!("prompt is {prompt_len} tokens, at or beyond the {}-token context", state.ctx()),
            Some("context_length_exceeded"),
        );
    }
    let max_new = req
        .max_completion_tokens
        .or(req.max_tokens)
        .unwrap_or_else(|| (state.ctx() - prompt_len).min(8192))
        .min(state.ctx() - prompt_len)
        .max(1);

    let permit = match queue_permit(&state).await {
        Ok(p) => p,
        Err((status, kind, msg)) => return err(status, kind, msg, Some("queue_full")),
    };
    let request_id = format!("chatcmpl-{}", uuid::Uuid::new_v4().simple());
    let stops = parse_stop(req.stop.as_ref());
    let settings = GenSettings {
        max_new,
        sampling: sampling_from_chat(&req),
        thinking,
        stops,
        cache_prompt: req.strata_checkpoint.unwrap_or(true),
        embeddings,
        image_paths,
        prompt_text,
    };
    let model = state.settings.model_name.clone();
    let stream = req.stream;
    let include_usage = req.stream_options.map(|o| o.include_usage).unwrap_or(false);
    state.metrics.requests_total.fetch_add(1, Ordering::Relaxed);
    state.metrics.active.fetch_add(1, Ordering::Relaxed);
    let mut rx = spawn_generation(
        Arc::clone(&state),
        ids,
        settings,
        request_id.clone(),
        "/v1/chat/completions",
        stream,
    );
    drop(permit);

    if !stream {
        let mut content = String::new();
        let mut reasoning = String::new();
        let mut calls: Vec<ResponseToolCall> = Vec::new();
        let mut finish = Finish::Stop;
        let mut usage = Usage::new(prompt_len as u64, 0, 0);
        while let Some(ev) = rx.recv().await {
            match ev {
                OutEvent::Content(t) => content.push_str(&t),
                OutEvent::Reasoning(t) => reasoning.push_str(&t),
                OutEvent::ToolCall(c) => calls.push(c),
                OutEvent::Done { finish: f, usage: u, .. } => {
                    finish = f;
                    usage = u;
                    break;
                }
                OutEvent::Error { status, kind, message, code } => {
                    state.metrics.requests_failed.fetch_add(1, Ordering::Relaxed);
                    state.metrics.active.fetch_sub(1, Ordering::Relaxed);
                    return err(status, kind, message, code);
                }
            }
        }
        state.metrics.active.fetch_sub(1, Ordering::Relaxed);
        let message = AssistantMessage {
            role: "assistant",
            content: if content.is_empty() && !calls.is_empty() { None } else { Some(content) },
            reasoning_content: if reasoning.is_empty() { None } else { Some(reasoning) },
            tool_calls: if calls.is_empty() { None } else { Some(calls) },
        };
        return Json(ChatResponse {
            id: request_id,
            object: "chat.completion",
            created: now_unix(),
            model,
            choices: vec![ChatChoice {
                index: 0,
                message,
                finish_reason: finish.as_str(),
            }],
            usage,
        })
        .into_response();
    }

    let created = now_unix();
    let id = request_id.clone();
    let model2 = model.clone();
    let event_stream = async_stream::stream! {
        let mut sent_role = false;
        let mut sent_finish: Option<Finish> = None;
        let mut usage = Usage::new(prompt_len as u64, 0, 0);
        let mut tool_index = 0u32;
        while let Some(ev) = rx.recv().await {
            match ev {
                OutEvent::Reasoning(text) => {
                    let mut delta = Delta::default();
                    if !sent_role {
                        delta.role = Some("assistant");
                        sent_role = true;
                    }
                    delta.reasoning_content = Some(text);
                    yield sse_json(&ChatChunk { id: id.clone(), object: "chat.completion.chunk", created, model: model2.clone(), choices: vec![ChunkChoice { index: 0, delta, finish_reason: None }], usage: None });
                }
                OutEvent::Content(text) => {
                    let mut delta = Delta::default();
                    if !sent_role {
                        delta.role = Some("assistant");
                        sent_role = true;
                    }
                    delta.content = Some(text);
                    yield sse_json(&ChatChunk { id: id.clone(), object: "chat.completion.chunk", created, model: model2.clone(), choices: vec![ChunkChoice { index: 0, delta, finish_reason: None }], usage: None });
                }
                OutEvent::ToolCall(call) => {
                    let i = tool_index;
                    tool_index += 1;
                    let delta = Delta {
                        role: if sent_role { None } else { Some("assistant") },
                        tool_calls: Some(vec![ToolCallDelta {
                            index: i,
                            id: Some(call.id),
                            kind: Some("function"),
                            function: Some(FunctionDelta {
                                name: Some(call.function.name),
                                arguments: Some(call.function.arguments),
                            }),
                        }]),
                        ..Delta::default()
                    };
                    sent_role = true;
                    yield sse_json(&ChatChunk { id: id.clone(), object: "chat.completion.chunk", created, model: model2.clone(), choices: vec![ChunkChoice { index: 0, delta, finish_reason: None }], usage: None });
                }
                OutEvent::Done { finish, usage: u, .. } => {
                    usage = u;
                    sent_finish = Some(finish);
                    break;
                }
                OutEvent::Error { message, .. } => {
                    let body = ErrorBody::new("engine_error", message, None);
                    yield Ok::<Event, Infallible>(Event::default().data(serde_json::to_string(&body).unwrap_or_default()));
                    sent_finish = Some(Finish::Error);
                    break;
                }
            }
        }
        if !sent_role {
            yield sse_json(&ChatChunk { id: id.clone(), object: "chat.completion.chunk", created, model: model2.clone(), choices: vec![ChunkChoice { index: 0, delta: Delta { role: Some("assistant"), ..Delta::default() }, finish_reason: None }], usage: None });
        }
        let finish = sent_finish.unwrap_or(Finish::Stop);
        yield sse_json(&ChatChunk { id: id.clone(), object: "chat.completion.chunk", created, model: model2.clone(), choices: vec![ChunkChoice { index: 0, delta: Delta::default(), finish_reason: Some(finish.as_str()) }], usage: None });
        // Always the usage chunk: the web page reads tokens and tok/s from it (an empty-choices
        // chunk is ignored by other clients), and `include_usage` only ever added this same chunk.
        let _ = include_usage;
        yield sse_json(&ChatChunk { id: id.clone(), object: "chat.completion.chunk", created, model: model2.clone(), choices: vec![], usage: Some(usage) });
        yield Ok(Event::default().data("[DONE]"));
        state.metrics.active.fetch_sub(1, Ordering::Relaxed);
    };

    Sse::new(event_stream)
        .keep_alive(KeepAlive::new().interval(Duration::from_secs(10)).text("keep-alive"))
        .into_response()
}

fn sse_json<T: serde::Serialize>(value: &T) -> Result<Event, Infallible> {
    let data = serde_json::to_string(value).unwrap_or_else(|_| "{}".into());
    Ok(Event::default().data(data))
}

async fn completions(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<CompletionRequest>,
) -> Response {
    if let Err(r) = authorize(&state, &headers) {
        return r;
    }
    if !model_allowed(&state, req.model.as_deref()) {
        return err(StatusCode::NOT_FOUND, "invalid_request_error", "model not found", Some("model_not_found"));
    }
    let Some(tokenizer) = state.tokenizer.clone() else {
        return err(StatusCode::SERVICE_UNAVAILABLE, "server_error", "no tokenizer is loaded", None);
    };
    let prompt = match &req.prompt {
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Array(items) if items.iter().all(|v| v.is_string()) => {
            items.iter().filter_map(|v| v.as_str()).collect::<Vec<_>>().join("\n")
        }
        _ => {
            return err(StatusCode::BAD_REQUEST, "invalid_request_error", "prompt must be a string (one request per prompt)", Some("unsupported_parameter"));
        }
    };
    let ids = tokenizer.encode(&prompt, true);
    let prompt_len = ids.len() as u32;
    if prompt_len >= state.ctx() {
        return err(StatusCode::BAD_REQUEST, "invalid_request_error", "prompt is longer than the context", Some("context_length_exceeded"));
    }
    let max_new = req.max_tokens.unwrap_or_else(|| (state.ctx() - prompt_len).min(4096)).min(state.ctx() - prompt_len).max(1);
    let permit = match queue_permit(&state).await {
        Ok(p) => p,
        Err((status, kind, msg)) => return err(status, kind, msg, Some("queue_full")),
    };
    let settings = GenSettings {
        max_new,
        sampling: Sampling {
            temperature: req.temperature,
            top_p: req.top_p,
            top_k: req.top_k,
            min_p: req.min_p,
            presence_penalty: req.presence_penalty,
            frequency_penalty: req.frequency_penalty,
            repetition_penalty: req.repetition_penalty,
            penalty_last_n: req.penalty_last_n,
            seed: req.seed,
            logprobs: req.logprobs,
            allowed_ids: None,
        },
        thinking: false,
        stops: parse_stop(req.stop.as_ref()),
        cache_prompt: true,
        embeddings: None,
        image_paths: Vec::new(),
        prompt_text: prompt.clone(),
    };
    let request_id = format!("cmpl-{}", uuid::Uuid::new_v4().simple());
    let stream = req.stream;
    let include_usage = req.stream_options.map(|o| o.include_usage).unwrap_or(false);
    state.metrics.requests_total.fetch_add(1, Ordering::Relaxed);
    state.metrics.active.fetch_add(1, Ordering::Relaxed);
    let mut rx = spawn_generation(Arc::clone(&state), ids, settings, request_id.clone(), "/v1/completions", stream);
    drop(permit);

    if !stream {
        let mut text = String::new();
        let mut finish = Finish::Stop;
        let mut usage = Usage::new(prompt_len as u64, 0, 0);
        while let Some(ev) = rx.recv().await {
            match ev {
                OutEvent::Content(t) => text.push_str(&t),
                OutEvent::Done { finish: f, usage: u, .. } => {
                    finish = f;
                    usage = u;
                    break;
                }
                OutEvent::Error { status, kind, message, code } => {
                    state.metrics.requests_failed.fetch_add(1, Ordering::Relaxed);
                    state.metrics.active.fetch_sub(1, Ordering::Relaxed);
                    return err(status, kind, message, code);
                }
                _ => {}
            }
        }
        state.metrics.active.fetch_sub(1, Ordering::Relaxed);
        return Json(CompletionResponse {
            id: request_id,
            object: "text_completion",
            created: now_unix(),
            model: state.settings.model_name.clone(),
            choices: vec![CompletionChoice {
                index: 0,
                text,
                finish_reason: finish.as_str(),
            }],
            usage,
        })
        .into_response();
    }

    let created = now_unix();
    let id = request_id.clone();
    let model = state.settings.model_name.clone();
    let event_stream = async_stream::stream! {
        let mut usage = Usage::new(prompt_len as u64, 0, 0);
        let mut sent_finish: Option<Finish> = None;
        while let Some(ev) = rx.recv().await {
            match ev {
                OutEvent::Content(text) => {
                    yield sse_json(&CompletionChunk {
                        id: id.clone(), object: "text_completion", created, model: model.clone(),
                        choices: vec![CompletionChunkChoice { index: 0, text, finish_reason: None }], usage: None,
                    });
                }
                OutEvent::Done { finish, usage: u, .. } => {
                    usage = u;
                    sent_finish = Some(finish);
                    break;
                }
                OutEvent::Error { message, .. } => {
                    let body = ErrorBody::new("engine_error", message, None);
                    yield Ok::<Event, Infallible>(Event::default().data(serde_json::to_string(&body).unwrap_or_default()));
                    sent_finish = Some(Finish::Error);
                    break;
                }
                _ => {}
            }
        }
        let finish = sent_finish.unwrap_or(Finish::Stop);
        yield sse_json(&CompletionChunk {
            id: id.clone(), object: "text_completion", created, model: model.clone(),
            choices: vec![CompletionChunkChoice { index: 0, text: String::new(), finish_reason: Some(finish.as_str()) }], usage: None,
        });
        if include_usage {
            yield sse_json(&CompletionChunk { id: id.clone(), object: "text_completion", created, model: model.clone(), choices: vec![], usage: Some(usage) });
        }
        yield Ok(Event::default().data("[DONE]"));
        state.metrics.active.fetch_sub(1, Ordering::Relaxed);
    };
    Sse::new(event_stream)
        .keep_alive(KeepAlive::new().interval(Duration::from_secs(10)).text("keep-alive"))
        .into_response()
}

// ---------------------------------------------------------------------------
// Tuning tools (`/api/agent/*`): every operation is implemented in agent.rs;
// these handlers only authenticate, take the read/write lock, start the work in
// its own task (a dropped request must not cancel a restart) and shape the JSON.
// ---------------------------------------------------------------------------

fn agent_guard(state: &AppState, headers: &HeaderMap) -> Result<(), Response> {
    if !state.settings.agent_enabled {
        return Err(err(
            StatusCode::NOT_FOUND,
            "not_found",
            "the tuning tools are disabled ([agent] enabled = false)",
            None,
        ));
    }
    if let Some(token) = &state.settings.agent_token {
        let presented = headers
            .get(axum::http::header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer "))
            .map(str::to_string);
        if presented.as_deref() != Some(token.as_str()) {
            return Err(err(
                StatusCode::UNAUTHORIZED,
                "unauthorized",
                "the tuning tools need the [agent] token as a bearer token",
                None,
            ));
        }
        return Ok(());
    }
    authorize(state, headers)
}

/// A write endpoint reaches the config file and the engine: only a page on this machine (or a host
/// the operator listed in `[server] allowed_hosts`) may call it, so a DNS-rebinding page cannot
/// POST `apply` to 127.0.0.1.
fn agent_host_guard(state: &AppState, headers: &HeaderMap) -> Result<(), Response> {
    let host = headers
        .get(axum::http::header::HOST)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let name = if let Some(rest) = host.strip_prefix('[') {
        rest.split(']').next().unwrap_or("")
    } else {
        host.split(':').next().unwrap_or("")
    };
    if matches!(name, "127.0.0.1" | "localhost" | "::1")
        || state.settings.allowed_hosts.iter().any(|h| h == name)
    {
        return Ok(());
    }
    Err((
        StatusCode::FORBIDDEN,
        Json(json!({
            "ok": false,
            "code": "forbidden",
            "error": format!("Host {host:?} 不是本机地址；写操作只接受 loopback 或 [server] allowed_hosts"),
        })),
    )
        .into_response())
}

/// The tool layer reads `code` to tell "retry later" from "the arguments are wrong".
fn agent_error(status: StatusCode, code: &str, message: impl Into<String>) -> Response {
    (status, Json(json!({"ok": false, "code": code, "error": message.into()}))).into_response()
}

fn agent_busy(state: &AppState) -> Response {
    let report = state.last_agent_report();
    let phase = report.as_ref().and_then(|r| r.get("phase")).cloned();
    (
        StatusCode::CONFLICT,
        Json(json!({
            "ok": false,
            "code": "busy",
            "error": "另一个调参操作正在执行（apply/restart/rollback/benchmark 互斥），请稍后再试",
            "restarting": state.is_restarting(),
            "phase": phase,
        })),
    )
        .into_response()
}

async fn agent_status(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if let Err(r) = agent_guard(&state, &headers) {
        return r;
    }
    let read = crate::agent::read_config(&state);
    let (path, hash, values) = match &read {
        Ok((path, text, file)) => (
            Some(path.clone()),
            Some(crate::agent::hash_text(text)),
            Some(crate::agent::current_values(file)),
        ),
        Err(_) => (
            state.settings.config_path.as_ref().map(|p| p.display().to_string()),
            None,
            None,
        ),
    };
    let config_path = state.settings.config_path.clone();
    let last_good = config_path.as_ref().map(|p| p.with_extension("last-good").exists());
    Json(json!({
        "ok": true,
        "restarting": state.is_restarting(),
        "engine": {
            "state": format!("{:?}", state.engine.state()),
            "parallel": state.engine.parallel(),
            "generation": state.engine.generation(),
            "version": state.engine.version(),
            "info": state.engine.info(),
        },
        "live": {
            "ctx": state.ctx(),
            "parallel": state.engine.parallel(),
            "vision_enabled": state.live().vision_enabled,
            "vision_gpu": state.live().vision_gpu,
        },
        "config": {
            "path": path,
            "hash": hash,
            "last_good_exists": last_good,
            "values": values,
        },
        "metrics": metrics_body(&state).await,
    }))
    .into_response()
}

async fn agent_config(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if let Err(r) = agent_guard(&state, &headers) {
        return r;
    }
    match crate::agent::read_config(&state) {
        Ok((path, text, file)) => {
            let last_good = state.settings.config_path.as_ref().map(|p| p.with_extension("last-good").exists());
            Json(json!({
                "ok": true,
                "path": path,
                "hash": crate::agent::hash_text(&text),
                "text": text,
                "values": crate::agent::current_values(&file),
                "last_good_exists": last_good,
            }))
            .into_response()
        }
        Err(e) => agent_error(StatusCode::BAD_REQUEST, "no_config", e),
    }
}

#[derive(Debug, serde::Deserialize)]
struct AgentSchemaQuery {
    q: Option<String>,
}

async fn agent_schema(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    axum::extract::Query(query): axum::extract::Query<AgentSchemaQuery>,
) -> Response {
    if let Err(r) = agent_guard(&state, &headers) {
        return r;
    }
    Json(crate::agent::schema_report(&state, query.q.as_deref())).into_response()
}

#[derive(Debug, serde::Deserialize)]
struct AgentLogQuery {
    max_lines: Option<usize>,
    /// The older name, accepted for one release (`max_lines` is what the tool declares).
    lines: Option<usize>,
}

async fn agent_log(State(state): State<Arc<AppState>>, headers: HeaderMap, Query(q): Query<AgentLogQuery>) -> Response {
    if let Err(r) = agent_guard(&state, &headers) {
        return r;
    }
    let lines = q.max_lines.or(q.lines).unwrap_or(120).clamp(1, 500);
    let path = state.engine.log_path();
    let entries = if path.is_some() { crate::agent::log_tail(&state, lines).await } else { Vec::new() };
    Json(json!({"ok": true, "path": path, "lines": entries})).into_response()
}

async fn agent_performance(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if let Err(r) = agent_guard(&state, &headers) {
        return r;
    }
    let m = metrics_body(&state).await;
    Json(json!({
        "ok": true,
        "requests": m.get("requests").cloned().unwrap_or(json!([])),
        "totals": m.get("totals").cloned().unwrap_or(json!({})),
        "live": m.get("live").cloned().unwrap_or(json!({})),
    }))
    .into_response()
}

async fn agent_last_report(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if let Err(r) = agent_guard(&state, &headers) {
        return r;
    }
    Json(json!({"ok": true, "restarting": state.is_restarting(), "report": state.last_agent_report()})).into_response()
}

/// `changes: [{path, value}]` is the generated schema; `set: {"section.key": value}` is the older
/// shape and is accepted for one release.
#[derive(Debug, serde::Deserialize)]
struct AgentChangesBody {
    #[serde(default)]
    changes: Option<serde_json::Value>,
    #[serde(default)]
    set: Option<serde_json::Map<String, serde_json::Value>>,
}

async fn agent_preview(State(state): State<Arc<AppState>>, headers: HeaderMap, Json(body): Json<AgentChangesBody>) -> Response {
    if let Err(r) = agent_guard(&state, &headers) {
        return r;
    }
    let changes = match crate::agent::parse_request(body.changes.as_ref(), body.set.as_ref()) {
        Ok(c) => c,
        Err(e) => return agent_error(StatusCode::BAD_REQUEST, "invalid_argument", e),
    };
    // A preview must not read the file while an apply is between the restart and the file write.
    let _read = state.agent.op.clone().read_owned().await;
    Json(crate::agent::preview(&state, &changes)).into_response()
}

#[derive(Debug, serde::Deserialize)]
struct AgentApplyBody {
    #[serde(default)]
    changes: Option<serde_json::Value>,
    #[serde(default)]
    set: Option<serde_json::Map<String, serde_json::Value>>,
    /// The `hash` from `GET /api/agent/config`; a mismatch means another client changed the file.
    #[serde(default)]
    expected_hash: Option<String>,
    /// The older name of `expected_hash`, accepted for one release.
    #[serde(default)]
    base_hash: Option<String>,
    /// Test hook: fail the health gate on purpose to exercise the rollback path.
    #[serde(default)]
    simulate_failure: Option<bool>,
    /// Test hook: fail the rollback start too, exercising the fatal branch.
    #[serde(default)]
    simulate_rollback_failure: Option<bool>,
}

/// What a write endpoint is asked to do; it runs in its own task so a dropped HTTP request (Stop,
/// a closed tab) cannot cancel it mid-restart.
enum AgentWrite {
    Apply {
        changes: Vec<crate::agent::Change>,
        expected_hash: Option<String>,
        simulate_failure: bool,
        simulate_rollback_failure: bool,
    },
    Restart,
    Rollback,
}

async fn agent_write(state: &Arc<AppState>, headers: &HeaderMap, op: AgentWrite) -> Response {
    if let Err(r) = agent_guard(state, headers) {
        return r;
    }
    if let Err(r) = agent_host_guard(state, headers) {
        return r;
    }
    // One write at a time, and never silently queued behind the previous one.
    let guard = match Arc::clone(&state.agent.op).try_write_owned() {
        Ok(guard) => guard,
        Err(_) => return agent_busy(state),
    };
    let (tx, rx) = tokio::sync::oneshot::channel();
    let task_state = Arc::clone(state);
    tokio::spawn(async move {
        let _guard = guard; // held for the whole operation, not by the HTTP handler
        let report = match op {
            AgentWrite::Apply {
                changes,
                expected_hash,
                simulate_failure,
                simulate_rollback_failure,
            } => {
                crate::agent::apply_with_hooks(
                    &task_state,
                    changes,
                    expected_hash.as_deref(),
                    simulate_failure,
                    simulate_rollback_failure,
                )
                .await
            }
            AgentWrite::Restart => crate::agent::restart(&task_state).await,
            AgentWrite::Rollback => crate::agent::rollback(&task_state).await,
        };
        task_state.set_agent_report(report.clone());
        let _ = tx.send(report);
    });
    match rx.await {
        Ok(report) => Json(report).into_response(),
        // Only a panic inside the operation reaches this: the report is sent before the task ends.
        Err(_) => agent_error(StatusCode::INTERNAL_SERVER_ERROR, "fatal", "调参操作中断，没有留下报告；请查看引擎日志"),
    }
}

async fn agent_apply(State(state): State<Arc<AppState>>, headers: HeaderMap, Json(body): Json<AgentApplyBody>) -> Response {
    if let Err(r) = agent_guard(&state, &headers) {
        return r;
    }
    if let Err(r) = agent_host_guard(&state, &headers) {
        return r;
    }
    let changes = match crate::agent::parse_request(body.changes.as_ref(), body.set.as_ref()) {
        Ok(c) => c,
        Err(e) => return agent_error(StatusCode::BAD_REQUEST, "invalid_argument", e),
    };
    let expected_hash = body.expected_hash.or(body.base_hash);
    agent_write(
        &state,
        &headers,
        AgentWrite::Apply {
            changes,
            expected_hash,
            simulate_failure: body.simulate_failure.unwrap_or(false),
            simulate_rollback_failure: body.simulate_rollback_failure.unwrap_or(false),
        },
    )
    .await
}

async fn agent_restart(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    agent_write(&state, &headers, AgentWrite::Restart).await
}

async fn agent_rollback(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    agent_write(&state, &headers, AgentWrite::Rollback).await
}

#[derive(Debug, serde::Deserialize)]
struct AgentBenchmarkBody {
    prompt: Option<String>,
    max_output_tokens: Option<serde_json::Value>,
    /// The older name, accepted for one release.
    max_tokens: Option<serde_json::Value>,
    runs: Option<serde_json::Value>,
}

/// Numbers sometimes arrive as strings from a model; accept both.
fn lenient_u32(v: Option<&serde_json::Value>) -> Option<u32> {
    v.and_then(|v| v.as_u64().or_else(|| v.as_str().and_then(|s| s.trim().parse::<u64>().ok())))
        .map(|n| n.min(u32::MAX as u64) as u32)
}

async fn agent_benchmark(State(state): State<Arc<AppState>>, headers: HeaderMap, Json(body): Json<AgentBenchmarkBody>) -> Response {
    if let Err(r) = agent_guard(&state, &headers) {
        return r;
    }
    let _op = match Arc::clone(&state.agent.op).try_write_owned() {
        Ok(guard) => guard,
        Err(_) => return agent_busy(&state),
    };
    let max_tokens = lenient_u32(body.max_output_tokens.as_ref()).or_else(|| lenient_u32(body.max_tokens.as_ref())).unwrap_or(128).clamp(1, 1024);
    let runs = lenient_u32(body.runs.as_ref()).unwrap_or(2).clamp(1, 5);
    Json(crate::agent::benchmark(&state, body.prompt.as_deref(), max_tokens, runs).await).into_response()
}

/// The benchmark tool reuses the real chat path (same validation, tokenizer and request log).
/// `headers` carries the first configured API key: with `api_keys` set, an empty HeaderMap would
/// make the benchmark fail authorization before it ever reaches the engine.
pub(crate) async fn run_chat_for_agent(state: Arc<AppState>, req: crate::api::ChatRequest, headers: HeaderMap) -> Response {
    chat_completions(State(state), headers, Json(req)).await
}
