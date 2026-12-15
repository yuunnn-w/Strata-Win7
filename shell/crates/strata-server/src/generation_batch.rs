//! Batch generation: one `--parallel N` engine process, one `BGEN` per text request.
//!
//! Prompt admissions are serialized by `BatchHub::admit`; active slots decode concurrently.  Each
//! request owns a slot guard until its `BDONE`, so a slot is never reused while the engine still
//! has its conversation.

use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::http::StatusCode;
use strata_engine::{BatchEvent, DoneInfo, GenerateRequest};
use strata_tokenizer::Tokenizer;
use tokio::sync::mpsc;

use crate::api::Usage;
use crate::generation::{emit, pct_encode, started_at, truncate_log, GenSettings, OutEvent};
use crate::inference::{Finish, StopMatcher, StreamItem, StreamSplitter};
use crate::state::AppState;

pub(crate) fn spawn_batch_generation(
    state: Arc<AppState>,
    ids: Vec<u32>,
    settings: GenSettings,
    request_id: String,
    endpoint: &'static str,
    stream: bool,
) -> mpsc::Receiver<OutEvent> {
    let (tx, rx) = mpsc::channel::<OutEvent>(64);
    let tokenizer = state.tokenizer.clone();
    tokio::spawn(async move {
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
        let queue_timeout = Duration::from_secs(state.settings.queue_timeout_s.max(1));
        let (_picture_guard, hub) = match tokio::time::timeout(queue_timeout, async {
            let picture_guard = state.picture_gate.clone().read_owned().await;
            let hub = state.engine.acquire_batch().await?;
            Ok::<_, strata_engine::EngineError>((picture_guard, hub))
        }).await {
            Err(_) => {
                let _ = tx
                    .send(OutEvent::Error {
                        status: StatusCode::SERVICE_UNAVAILABLE,
                        kind: "queue_timeout",
                        message: "the request waited too long for a batch engine".into(),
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
            Ok(Ok(queued)) => queued,
        };
        let slot_guard = match tokio::time::timeout(queue_timeout, hub.acquire_slot()).await {
            Err(_) => {
                let _ = tx
                    .send(OutEvent::Error {
                        status: StatusCode::SERVICE_UNAVAILABLE,
                        kind: "queue_timeout",
                        message: "the request waited too long for a free batch slot".into(),
                        code: Some("queue_timeout"),
                    })
                    .await;
                state.metrics.rejected.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                return;
            }
            Ok(g) => g,
        };
        let slot = slot_guard.slot;
        let mut events = hub.subscribe(slot);

        let prompt_text = settings.prompt_text.clone();
        let mut keys = settings.sampling.engine_keys();
        for path in &settings.image_paths {
            keys.push(("image".to_string(), pct_encode(&path.to_string_lossy())));
        }
        let prompt_tokens_est = ids.len() as u64;
        let request = GenerateRequest {
            max_new: settings.max_new,
            sampling: keys,
            ids: ids.clone(),
            embeddings: settings.embeddings.clone(),
            prefill_only: false,
        };
        let started = Instant::now();
        state.metrics.begin_active(
            prompt_tokens_est,
            settings.max_new as u64,
            (started_at(started) * 1000.0) as u64,
        );

        let admit_guard = hub.admit.lock().await;
        if let Err(e) = hub.send_bgen(slot, &request).await {
            drop(admit_guard);
            state.engine.note_dead(&e).await;
            let _ = tx
                .send(OutEvent::Error {
                    status: StatusCode::BAD_GATEWAY,
                    kind: "engine_error",
                    message: e.to_string(),
                    code: None,
                })
                .await;
            return;
        }

        let mut admission = DoneInfo::default();
        let admitted: bool;
        let mut early_tokens: Vec<u32> = Vec::new();
        let admission_timeout = Duration::from_secs(1800);
        loop {
            let event = tokio::time::timeout(admission_timeout, events.recv()).await;
            match event {
                Err(_) => {
                    let _ = hub.stop_slot(slot).await;
                    let _ = tx
                        .send(OutEvent::Error {
                            status: StatusCode::SERVICE_UNAVAILABLE,
                            kind: "engine_timeout",
                            message: "the engine did not admit the batch request in time".into(),
                            code: None,
                        })
                        .await;
                    return;
                }
                Ok(None) => {
                    state.engine.note_dead(&strata_engine::EngineError::Died).await;
                    let _ = tx
                        .send(OutEvent::Error {
                            status: StatusCode::BAD_GATEWAY,
                            kind: "engine_error",
                            message: "the engine exited while admitting the request".into(),
                            code: None,
                        })
                        .await;
                    return;
                }
                Ok(Some(BatchEvent::Admission(d))) => {
                    state.metrics.finish_active(d.prompt_tokens, d.cached_tokens());
                    admission = d;
                }
                Ok(Some(BatchEvent::PromptProgress {
                    read,
                    total,
                    tok_s,
                    ..
                })) => state.metrics.note_prompt_progress(read, total, tok_s),
                Ok(Some(BatchEvent::Resume(reused))) => state.metrics.note_resume(reused),
                Ok(Some(BatchEvent::Admit(ok))) => {
                    admitted = ok;
                    break;
                }
                Ok(Some(BatchEvent::Token(id))) => early_tokens.push(id),
                Ok(Some(BatchEvent::Err(message))) => {
                    let _ = hub.stop_slot(slot).await;
                    let _ = tx
                        .send(OutEvent::Error {
                            status: StatusCode::BAD_REQUEST,
                            kind: "engine_error",
                            message,
                            code: None,
                        })
                        .await;
                    return;
                }
                Ok(Some(BatchEvent::Died)) => {
                    state.engine.note_dead(&strata_engine::EngineError::Died).await;
                    let _ = tx
                        .send(OutEvent::Error {
                            status: StatusCode::BAD_GATEWAY,
                            kind: "engine_error",
                            message: "the engine exited while admitting the request".into(),
                            code: None,
                        })
                        .await;
                    return;
                }
                Ok(Some(_)) => {}
            }
        }
        drop(admit_guard);

        let mut splitter = StreamSplitter::new(settings.thinking);
        let mut stop = StopMatcher::new(settings.stops.clone());
        let mut pending_utf8: Vec<u8> = Vec::new();
        let mut completion_tokens: u64 = 0;
        let mut done: Option<strata_engine::BatchDone> = None;
        let mut disconnected = false;
        let mut engine_died = false;
        let mut logged_output = String::new();
        let mut logged_reasoning = String::new();

        if !admitted {
            let finish = match admission.finish.as_str() {
                "length" => Finish::Length,
                "cancel" => Finish::Cancel,
                _ => Finish::Stop,
            };
            let usage = Usage::new(
                admission.prompt_tokens,
                admission.generated,
                admission.cached_tokens(),
            );
            let _ = tx
                .send(OutEvent::Done {
                    finish,
                    usage,
                    prompt_ms: admission.prompt_ms,
                    decode_ms: 0.0,
                })
                .await;
        } else {
            // Tokens can arrive in the same stdout burst as BADM; process them first.
            let early = std::mem::take(&mut early_tokens);
            for id in early {
                if tokenizer.eos_ids().contains(&id) {
                    continue;
                }
                completion_tokens += 1;
                state
                    .metrics
                    .active_tokens
                    .store(completion_tokens, std::sync::atomic::Ordering::Relaxed);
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

            while !disconnected {
                match events.recv().await {
                    Some(BatchEvent::Token(id)) => {
                        if tokenizer.eos_ids().contains(&id) {
                            continue;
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
                    }
                    Some(BatchEvent::Done(info)) => {
                        done = Some(info);
                        break;
                    }
                    Some(BatchEvent::Err(message)) => {
                        let _ = tx
                            .send(OutEvent::Error {
                                status: StatusCode::BAD_REQUEST,
                                kind: "engine_error",
                                message,
                                code: None,
                            })
                            .await;
                        let _ = hub.stop_slot(slot).await;
                        break;
                    }
                    Some(BatchEvent::Died) | None => {
                        engine_died = true;
                        break;
                    }
                    _ => {}
                }
            }

            if let Some(info) = &done {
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
                let finish = match info.finish.as_str() {
                    "length" => Finish::Length,
                    "cancel" => Finish::Cancel,
                    _ if had_calls => Finish::ToolCalls,
                    _ => Finish::Stop,
                };
                let completion = if info.generated > 0 { info.generated } else { completion_tokens };
                let usage = Usage::new(
                    admission.prompt_tokens,
                    completion,
                    admission.cached_tokens(),
                );
                state.metrics.active_started_ms.store(0, std::sync::atomic::Ordering::Relaxed);
                state
                    .metrics
                    .finish_active(admission.prompt_tokens, admission.cached_tokens());
                if let Some(path) = settings.embeddings.clone() {
                    let _ = tokio::fs::remove_file(path).await;
                }
                for path in &settings.image_paths {
                    let _ = tokio::fs::remove_file(path).await;
                }
                if disconnected {
                    state.metrics.cancelled.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                } else {
                    use std::sync::atomic::Ordering::Relaxed;
                    state.metrics.requests_ok.fetch_add(1, Relaxed);
                    state.metrics.prompt_tokens.fetch_add(usage.prompt_tokens, Relaxed);
                    state.metrics.completion_tokens.fetch_add(usage.completion_tokens, Relaxed);
                    state.metrics.cached_tokens.fetch_add(
                        usage.prompt_tokens_details.as_ref().map_or(0, |d| d.cached_tokens),
                        Relaxed,
                    );
                    state.metrics.prefill_ms.fetch_add(admission.prompt_ms as u64, Relaxed);
                    state.metrics.decode_ms.fetch_add(info.ms as u64, Relaxed);
                    let usage_for_log = usage.clone();
                    let _ = tx
                        .send(OutEvent::Done {
                            finish,
                            usage,
                            prompt_ms: admission.prompt_ms,
                            decode_ms: info.ms,
                        })
                        .await;
                    state
                        .record(crate::state::RequestRecord {
                            id: request_id.clone(),
                            started: started_at(started),
                            endpoint: endpoint.to_string(),
                            model: state.settings.model_name.clone(),
                            state: "done",
                            stream,
                            prompt_tokens: usage_for_log.prompt_tokens,
                            completion_tokens: usage_for_log.completion_tokens,
                            cached_tokens: usage_for_log
                                .prompt_tokens_details
                                .as_ref()
                                .map_or(0, |d| d.cached_tokens),
                            prompt_ms: admission.prompt_ms,
                            decode_ms: info.ms,
                            tok_s: if info.ms > 0.0 {
                                usage_for_log.completion_tokens as f64 * 1000.0 / info.ms
                            } else {
                                0.0
                            },
                            finish: finish.as_str().to_string(),
                            error: None,
                            input: truncate_log(&prompt_text),
                            output: truncate_log(&logged_output),
                            reasoning: truncate_log(&logged_reasoning),
                            response: String::new(),
                        })
                        .await;
                }
            }
        }

        if done.is_none() && (disconnected || admitted) {
            let _ = hub.stop_slot(slot).await;
            let drain = async {
                while let Some(ev) = events.recv().await {
                    if matches!(ev, BatchEvent::Done(_) | BatchEvent::Died) {
                        break;
                    }
                }
            };
            let _ = tokio::time::timeout(Duration::from_secs(30), drain).await;
            if disconnected {
                state.metrics.cancelled.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
            if engine_died {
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
        }
        state.metrics.active_started_ms.store(0, std::sync::atomic::Ordering::Relaxed);
        state.metrics.clear_active();
        if let Some(path) = settings.embeddings.clone() {
            let _ = tokio::fs::remove_file(path).await;
        }
        for path in &settings.image_paths {
            let _ = tokio::fs::remove_file(path).await;
        }
        drop(slot_guard);
    });
    rx
}
