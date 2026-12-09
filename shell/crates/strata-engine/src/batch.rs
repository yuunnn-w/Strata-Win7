//! Multi-slot (`--parallel N`) engine driver: one `strata --serve` process, `BGEN` per slot.
//!
//! The engine's batch protocol reads one prompt at a time (`BGEN`), then decodes up to N slots in
//! its batch windows.  A hub owns the process, routes `BT`/`BDONE`/`BADM` by slot, and exposes one
//! event channel per request.  Prompt admissions are serialized by `admit`; decoding is concurrent.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex as StdMutex};

use tokio::sync::{mpsc, Mutex, Notify};

use crate::client::{EngineClient, EngineError, GenerateRequest, StopHandle};
use crate::protocol::{DoneInfo, EngineEvent};

#[derive(Debug, Clone)]
pub struct BatchDone {
    pub generated: u64,
    pub finish: String,
    pub ms: f64,
    pub drafts_accepted: Option<u64>,
    pub drafts_offered: Option<u64>,
}

#[derive(Debug, Clone)]
pub enum BatchEvent {
    /// The admission's `DONE`: prompt tokens and their timing.
    Admission(DoneInfo),
    /// `BADM <slot> <1/0>`: the admission continues in the slot, or ended.
    Admit(bool),
    Token(u32),
    PromptProgress {
        read: u64,
        total: u64,
        ms: Option<f64>,
        tok_s: Option<f64>,
    },
    Resume(u64),
    Done(BatchDone),
    Err(String),
    Died,
}

pub struct BatchHub {
    stop: StopHandle,
    subs: StdMutex<HashMap<u32, mpsc::Sender<BatchEvent>>>,
    admitting: AtomicU32,
    free: StdMutex<Vec<u32>>,
    notify: Notify,
    alive: AtomicBool,
    pub slots: u32,
    pub version: String,
    pub max_context: u32,
    /// Held across one `BGEN` until its `BADM`; active slots keep decoding.
    pub admit: Mutex<()>,
}

impl BatchHub {
    /// Take an already-started client and start routing its lines.
    pub fn from_client(client: EngineClient, slots: u32) -> Arc<Self> {
        let stop = client.stop_handle();
        let version = client.info().get("engine").cloned().unwrap_or_default();
        let max_context = client.max_context();
        let hub = Arc::new(Self {
            stop,
            subs: StdMutex::new(HashMap::new()),
            admitting: AtomicU32::new(0),
            free: StdMutex::new((0..slots).collect()),
            notify: Notify::new(),
            alive: AtomicBool::new(true),
            slots,
            version,
            max_context,
            admit: Mutex::new(()),
        });
        let h = Arc::clone(&hub);
        tokio::spawn(async move { dispatcher(client, h).await });
        hub
    }

    pub fn alive(&self) -> bool {
        self.alive.load(Ordering::Relaxed)
    }

    pub fn subscribe(&self, slot: u32) -> mpsc::Receiver<BatchEvent> {
        let (tx, rx) = mpsc::channel(256);
        self.subs.lock().unwrap_or_else(|e| e.into_inner()).insert(slot, tx);
        rx
    }

    /// Write `BGEN <slot> ...`; the caller holds [`Self::admit`] until `BADM`.
    pub async fn send_bgen(&self, slot: u32, request: &GenerateRequest) -> Result<(), EngineError> {
        if !self.alive() {
            return Err(EngineError::Died);
        }
        self.admitting.store(slot + 1, Ordering::SeqCst);
        let line = request.to_bgen_line(slot);
        if let Err(e) = self.stop.write_line(&line).await {
            self.admitting.store(0, Ordering::SeqCst);
            return Err(e);
        }
        Ok(())
    }

    pub async fn stop_slot(&self, slot: u32) -> Result<(), EngineError> {
        self.stop.write_line(&format!("BSTOP {slot}")).await
    }

    /// Wait for a free slot.  The returned guard returns it on drop.
    pub async fn acquire_slot(self: &Arc<Self>) -> SlotGuard {
        loop {
            {
                let mut free = self.free.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(slot) = free.pop() {
                    return SlotGuard {
                        hub: Arc::clone(self),
                        slot,
                    };
                }
            }
            self.notify.notified().await;
        }
    }

    pub async fn shutdown(&self) {
        self.alive.store(false, Ordering::Relaxed);
        let _ = self.stop.quit().await;
    }

    async fn send_to(&self, slot: u32, event: BatchEvent) {
        let tx = self
            .subs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&slot)
            .cloned();
        if let Some(tx) = tx {
            let _ = tx.send(event).await;
        }
    }

    async fn send_admission(&self, event: BatchEvent) {
        let slot = self.admitting.load(Ordering::SeqCst);
        if slot > 0 {
            self.send_to(slot - 1, event).await;
        }
    }

    async fn broadcast(&self, event: BatchEvent) {
        let senders: Vec<_> = self
            .subs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .cloned()
            .collect();
        for tx in senders {
            let _ = tx.send(event.clone()).await;
        }
    }
}

pub struct SlotGuard {
    hub: Arc<BatchHub>,
    pub slot: u32,
}

impl Drop for SlotGuard {
    fn drop(&mut self) {
        self.hub
            .free
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(self.slot);
        self.hub.notify.notify_one();
    }
}

async fn dispatcher(mut client: EngineClient, hub: Arc<BatchHub>) {
    while let Some(event) = client.next_event().await {
        match event {
            EngineEvent::BatchToken { slot, id } => hub.send_to(slot, BatchEvent::Token(id)).await,
            EngineEvent::BatchAdmit { slot, ok } => {
                if hub.admitting.load(Ordering::SeqCst) == slot + 1 {
                    hub.admitting.store(0, Ordering::SeqCst);
                }
                hub.send_to(slot, BatchEvent::Admit(ok)).await;
            }
            EngineEvent::BatchDone {
                slot,
                generated,
                finish,
                ms,
                drafts_accepted,
                drafts_offered,
            } => {
                if hub.admitting.load(Ordering::SeqCst) == slot + 1 {
                    hub.admitting.store(0, Ordering::SeqCst);
                }
                hub.send_to(
                    slot,
                    BatchEvent::Done(BatchDone {
                        generated,
                        finish,
                        ms,
                        drafts_accepted,
                        drafts_offered,
                    }),
                )
                .await;
            }
            EngineEvent::Done(info) => hub.send_admission(BatchEvent::Admission(info)).await,
            EngineEvent::PromptProgress {
                read,
                total,
                ms,
                prefill_tok_s,
            } => {
                hub.send_admission(BatchEvent::PromptProgress {
                    read,
                    total,
                    ms,
                    tok_s: prefill_tok_s,
                })
                .await
            }
            EngineEvent::Resume(n) => hub.send_admission(BatchEvent::Resume(n)).await,
            EngineEvent::Err(message) => {
                if hub.admitting.load(Ordering::SeqCst) > 0 {
                    hub.send_admission(BatchEvent::Err(message)).await;
                } else {
                    hub.broadcast(BatchEvent::Err(message)).await;
                }
            }
            EngineEvent::BadModel(message) => {
                hub.broadcast(BatchEvent::Err(message)).await;
            }
            EngineEvent::BatchYield { .. } | EngineEvent::Unknown(_) | EngineEvent::Stat(_) => {}
            _ => {}
        }
    }
    hub.alive.store(false, Ordering::Relaxed);
    hub.broadcast(BatchEvent::Died).await;
}
