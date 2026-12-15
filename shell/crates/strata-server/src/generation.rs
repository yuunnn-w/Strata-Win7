//! Running one generation: queue, engine, decoding, splitting, stop sequences.
//!
//! The work happens in a task that feeds an mpsc channel; an SSE response forwards the items and
//! a non-streaming response collects them.  Dropping the receiver (the client went away) makes the
//! next send fail, which stops the engine with `STOP` instead of decoding to `max_new`.

use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axum::http::StatusCode;
use strata_engine::{EngineEvent, GenerateRequest};
use strata_tokenizer::Tokenizer;
use tokio::sync::mpsc;

use crate::api::{ResponseToolCall, Usage};
use crate::inference::{Finish, Sampling, StopMatcher, StreamItem, StreamSplitter};
use crate::state::AppState;

#[derive(Debug, Clone)]
pub struct GenSettings {
    pub max_new: u32,
    pub sampling: Sampling,
    pub thinking: bool,
    pub stops: Vec<String>,
    pub cache_prompt: bool,
    /// A combined `SVE1` file for `GENI`; deleted when the request ends.
    pub embeddings: Option<std::path::PathBuf>,
    /// q4lite: pictures the engine encodes itself, passed as `image=<path>` keys.
    pub image_paths: Vec<std::path::PathBuf>,
    /// The rendered prompt, for the monitor's request detail (truncated on record).
    pub prompt_text: String,
}

#[derive(Debug)]
pub enum OutEvent {
    Reasoning(String),
    Content(String),
    ToolCall(ResponseToolCall),
    Done {
        finish: Finish,
        usage: Usage,
        prompt_ms: f64,
        decode_ms: f64,
    },
    Error {
        status: StatusCode,
        kind: &'static str,
        message: String,
        code: Option<&'static str>,
    },
}

pub fn now_unix() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Start one generation: text uses the batch path when `parallel > 1`; Qwen4 pictures always use GEN.
pub fn spawn_generation(
    state: Arc<AppState>,
    ids: Vec<u32>,
    settings: GenSettings,
    request_id: String,
    endpoint: &'static str,
    stream: bool,
) -> mpsc::Receiver<OutEvent> {
    let picture_solo = state.engine.parallel() > 1 && !settings.image_paths.is_empty();
    if state.engine.parallel() > 1 && !picture_solo {
        crate::generation_batch::spawn_batch_generation(state, ids, settings, request_id, endpoint, stream)
    } else {
        spawn_single_generation(state, ids, settings, request_id, endpoint, stream, picture_solo)
    }
}

/// Start one generation on the serial engine path.  `ids` are the encoded prompt.
fn spawn_single_generation(
    state: Arc<AppState>,
    ids: Vec<u32>,
    settings: GenSettings,
    request_id: String,
    endpoint: &'static str,
    stream: bool,
    picture_solo: bool,
) -> mpsc::Receiver<OutEvent> {
    let (tx, rx) = mpsc::channel::<OutEvent>(64);
    let tokenizer = state.tokenizer.clone();
    tokio::spawn(async move {
        let queue_timeout = Duration::from_secs(state.settings.queue_timeout_s.max(1));
        // The fair write lock drains running batch requests and stops later ones from overtaking
        // the picture. It stays held until the GEN connection is released below.
        let _picture_guard = if picture_solo {
            match tokio::time::timeout(queue_timeout, state.picture_gate.clone().write_owned()).await {
                Ok(guard) => Some(guard),
                Err(_) => {
                    let _ = tx.send(OutEvent::Error {
                        status: StatusCode::SERVICE_UNAVAILABLE,
                        kind: "queue_timeout",
                        message: "the picture request waited too long for batch requests; retry later".into(),
                        code: Some("queue_timeout"),
                    }).await;
                    state.metrics.rejected.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    return;
                }
            }
        } else {
            None
        };
        // A request may wait for the engine behind a long generation; the queue timeout bounds it.
        let acquire = tokio::time::timeout(queue_timeout, async {
            if picture_solo {
                state.engine.acquire_solo().await
            } else {
                state.engine.acquire().await
            }
        })
        .await;
        let mut guard = match acquire {
            Err(_) => {
                let _ = tx
                    .send(OutEvent::Error {
                        status: StatusCode::SERVICE_UNAVAILABLE,
                        kind: "queue_timeout",
                        message: "the request waited too long for the engine; retry later".into(),
                        code: Some("queue_timeout"),
                    })
                    .await;
                state.metrics.rejected.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                return;
            }
            Ok(Err(e)) => {
                let _ = tx
                    .send(OutEvent::Error {
                        status: StatusCode::SERVICE_UNAVAILABLE,
                        kind: "engine_unavailable",
                        message: e.to_string(),
                        code: None,
                    })
                    .await;
                state.metrics.requests_failed.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                return;
            }
            Ok(Ok(g)) => g,
        };
        let tokenizer: Arc<Tokenizer> = match tokenizer {
            Some(t) => t,
            None => {
                let _ = tx
                    .send(OutEvent::Error {
                        status: StatusCode::SERVICE_UNAVAILABLE,
                        kind: "server_error",
                        message: "no tokenizer is loaded (set model.tokenizer_gguf)".into(),
                        code: None,
                    })
                    .await;
                return;
            }
        };
        let prompt_text = settings.prompt_text.clone();
        let prompt_tokens_est = ids.len() as u64;
        let mut keys = settings.sampling.engine_keys();
        for path in &settings.image_paths {
            keys.push(("image".to_string(), pct_encode(&path.to_string_lossy())));
        }
        let request = GenerateRequest {
            max_new: settings.max_new,
            sampling: keys,
            ids,
            embeddings: settings.embeddings.clone(),
            prefill_only: false,
        };
        let started = Instant::now();
        state.metrics.begin_active(
            prompt_tokens_est,
            settings.max_new as u64,
            (started_at(started) * 1000.0) as u64,
        );
        let send_err = match guard.client.as_mut() {
            Some(c) => c.send(&request).await.err(),
            None => Some(strata_engine::EngineError::Died),
        };
        if let Some(e) = send_err {
            let message = e.to_string();
            // Release the engine lock before the supervisor takes it, or the two deadlock.
            drop(guard);
            state.engine.note_dead(&e).await;
            let _ = tx
                .send(OutEvent::Error {
                    status: StatusCode::BAD_GATEWAY,
                    kind: "engine_error",
                    message,
                    code: None,
                })
                .await;
            return;
        }
        let client = guard.client.as_mut().expect("the engine was just used");

        let mut splitter = StreamSplitter::new(settings.thinking);
        let mut stop = StopMatcher::new(settings.stops.clone());
        let mut pending_utf8: Vec<u8> = Vec::new();
        let mut completion_tokens: u64 = 0;
        let mut finished: Option<(Finish, Usage, f64, f64)> = None;
        let mut disconnected = false;
        let mut logged_output = String::new();
        let mut logged_reasoning = String::new();

        while let Some(event) = client.next_event().await {
            match event {
                EngineEvent::Token(id) => {
                    // The engine may emit its EOS id as the last T before DONE; it is a stop
                    // marker, not text (decoding it would append "<|im_end|>" to the answer).
                    if tokenizer.eos_ids().contains(&id) {
                        continue;
                    }
                    if std::env::var_os("STRATA_DEBUG_TOKEN_IDS").is_some() {
                        tracing::debug!(id, token = ?tokenizer.token(id), special = tokenizer.is_special(id), "token");
                    }
                    completion_tokens += 1;
                    state.metrics.active_tokens.store(completion_tokens, std::sync::atomic::Ordering::Relaxed);
                    let text = tokenizer.decode_incremental(&[id], &mut pending_utf8, false);
                    for item in splitter.push(&text) {
                        match &item {
                            StreamItem::Content(t) => logged_output.push_str(t),
                            StreamItem::Reasoning(t) => logged_reasoning.push_str(t),
                            _ => {}
                        }
                        if !emit(&tx, &mut stop, item).await {
                            disconnected = true;
                            break;
                        }
                    }
                    if disconnected {
                        break;
                    }
                }
                EngineEvent::Done(d) => {
                    let tail = tokenizer.decode_incremental(&[], &mut pending_utf8, true);
                    if !tail.is_empty() {
                        for item in splitter.push(&tail) {
                            if !emit(&tx, &mut stop, item).await {
                                disconnected = true;
                                break;
                            }
                        }
                    }
                    let had_calls = !splitter.calls.is_empty();
                    if !disconnected {
                        for item in splitter.finish() {
                            if !emit(&tx, &mut stop, item).await {
                                disconnected = true;
                                break;
                            }
                        }
                        let rest = stop.flush();
                        if !rest.is_empty() && !disconnected {
                            disconnected = !tx.send(OutEvent::Content(rest)).await.is_ok();
                        }
                    }
                    let finish = match d.finish.as_str() {
                        "length" => Finish::Length,
                        "cancel" => Finish::Cancel,
                        _ if had_calls => Finish::ToolCalls,
                        _ => Finish::Stop,
                    };
                    let usage = Usage::new(
                        d.prompt_tokens,
                        if d.generated > 0 { d.generated } else { completion_tokens },
                        d.cached_tokens(),
                    );
                    state.metrics.finish_active(d.prompt_tokens, d.cached_tokens());
                    finished = Some((finish, usage, d.prompt_ms, d.decode_ms));
                    break;
                }
                EngineEvent::PromptProgress {
                    read,
                    total,
                    prefill_tok_s,
                    ..
                } => state.metrics.note_prompt_progress(read, total, prefill_tok_s),
                EngineEvent::Resume(reused) => state.metrics.note_resume(reused),
                EngineEvent::Err(message) => {
                    let _ = tx
                        .send(OutEvent::Error {
                            status: StatusCode::BAD_REQUEST,
                            kind: "engine_error",
                            message,
                            code: None,
                        })
                        .await;
                    break;
                }
                EngineEvent::BadModel(message) => {
                    let _ = tx
                        .send(OutEvent::Error {
                            status: StatusCode::BAD_REQUEST,
                            kind: "invalid_request_error",
                            message,
                            code: None,
                        })
                        .await;
                    break;
                }
                _ => {}
            }
        }

        let mut engine_died = false;
        if disconnected || finished.is_none() {
            // The client went away (or the engine died mid-request): stop the decode, drain to DONE.
            client.cancel().await;
            engine_died = finished.is_none() && !disconnected;
            if disconnected {
                state.metrics.cancelled.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
        }
        drop(guard);
        if engine_died {
            // Only after the guard is gone: note_dead takes the same supervisor lock.
            state.engine.note_dead(&strata_engine::EngineError::Died).await;
            let _ = tx
                .send(OutEvent::Error {
                    status: StatusCode::BAD_GATEWAY,
                    kind: "engine_error",
                    message: "the engine exited in the middle of the request; retry".into(),
                    code: None,
                })
                .await;
        }

        state.metrics.active_started_ms.store(0, std::sync::atomic::Ordering::Relaxed);
        state.metrics.clear_active();
        if let Some(path) = settings.embeddings.clone() {
            let _ = tokio::fs::remove_file(path).await;
        }
        for path in &settings.image_paths {
            let _ = tokio::fs::remove_file(path).await;
        }

        if let Some((finish, usage, prompt_ms, decode_ms)) = finished {
            use std::sync::atomic::Ordering::Relaxed;
            state.metrics.requests_ok.fetch_add(1, Relaxed);
            state.metrics.prompt_tokens.fetch_add(usage.prompt_tokens, Relaxed);
            state.metrics.completion_tokens.fetch_add(usage.completion_tokens, Relaxed);
            state.metrics.cached_tokens.fetch_add(usage.prompt_tokens_details.as_ref().map_or(0, |d| d.cached_tokens), Relaxed);
            state.metrics.prefill_ms.fetch_add(prompt_ms as u64, Relaxed);
            state.metrics.decode_ms.fetch_add(decode_ms as u64, Relaxed);
            let usage_for_log = usage.clone();
            let _ = tx
                .send(OutEvent::Done {
                    finish,
                    usage,
                    prompt_ms,
                    decode_ms,
                })
                .await;
            let usage = usage_for_log;
            state
                .record(crate::state::RequestRecord {
                    id: request_id.clone(),
                    started: started_at(started),
                    endpoint: endpoint.to_string(),
                    model: state.settings.model_name.clone(),
                    state: "done",
                    stream,
                    prompt_tokens: usage.prompt_tokens,
                    completion_tokens: usage.completion_tokens,
                    cached_tokens: usage.prompt_tokens_details.as_ref().map_or(0, |d| d.cached_tokens),
                    prompt_ms,
                    decode_ms,
                    tok_s: if decode_ms > 0.0 { usage.completion_tokens as f64 * 1000.0 / decode_ms } else { 0.0 },
                    finish: finish.as_str().to_string(),
                    error: None,
                    input: truncate_log(&prompt_text),
                    output: truncate_log(&logged_output),
                    reasoning: truncate_log(&logged_reasoning),
                    response: String::new(),
                })
                .await;
        }
    });
    rx
}

/// The q4lite protocol writes picture paths with `%20`/`%25`; the engine decodes any `%XX`.
pub(crate) fn pct_encode(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for c in path.chars() {
        match c {
            ' ' => out.push_str("%20"),
            '%' => out.push_str("%25"),
            _ => out.push(c),
        }
    }
    out
}

pub(crate) fn truncate_log(text: &str) -> String {
    const MAX: usize = 256 * 1024;
    if text.len() <= MAX {
        return text.to_string();
    }
    let mut end = MAX;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &text[..end])
}

pub(crate) fn started_at(instant: Instant) -> f64 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0);
    now - instant.elapsed().as_secs_f64()
}


pub(crate) async fn emit(tx: &mpsc::Sender<OutEvent>, stop: &mut StopMatcher, item: StreamItem) -> bool {
    match item {
        StreamItem::Reasoning(text) => tx.send(OutEvent::Reasoning(text)).await.is_ok(),
        StreamItem::Content(text) => {
            let safe = stop.push(&text);
            if safe.is_empty() {
                return true;
            }
            tx.send(OutEvent::Content(safe)).await.is_ok()
        }
        StreamItem::ToolCall(call) => tx.send(OutEvent::ToolCall(call)).await.is_ok(),
    }
}

/// The queue: at most `max_queue` requests waiting; a full queue answers 429 immediately.
pub async fn queue_permit(
    state: &Arc<AppState>,
) -> Result<tokio::sync::OwnedSemaphorePermit, (StatusCode, &'static str, String)> {
    let sem = Arc::clone(&state.queue);
    match sem.try_acquire_owned() {
        Ok(p) => Ok(p),
        Err(_) => {
            state.metrics.rejected.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            Err((
                StatusCode::TOO_MANY_REQUESTS,
                "rate_limit_error",
                "the request queue is full; retry when a slot is free".into(),
            ))
        }
    }
}

pub fn queue_wait_if_needed() -> Duration {
    Duration::from_secs(0)
}
