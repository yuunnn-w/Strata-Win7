//! One resident engine process, started on first use and restarted after a crash.
//!
//! Requests are serialized by `AppState::generation`; this type only owns the process and its
//! lifecycle.  A crash-loop (three failures inside ten minutes) stops the automatic restarts and
//! reports the engine as failed, so a broken model cannot spin the CPU forever.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, AtomicU8, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::conv_cache::{ConvCacheStats, ConvCacheTracker};
use strata_engine::{BatchHub, EngineClient, EngineConfig, EngineError};
use tokio::sync::{Mutex, OwnedMutexGuard};

/// Which engine binary serves the model.  `Strata` is the GGUF engine, the one every shipped profile
/// uses; `Q4Lite` is the `.strata` engine, kept for the protocol path but not part of a release.
/// The line protocol is the same for `GEN`/`T`/`DONE`; pictures differ (`GENI` for strata,
/// `image=<path>` keys for q4lite).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EngineKind {
    Strata,
    Q4Lite,
}

impl EngineKind {
    pub fn parse(s: Option<&str>) -> Self {
        match s.map(str::to_ascii_lowercase).as_deref() {
            Some("q4lite") | Some("q4-lite") | Some("strata-q4-lite") => Self::Q4Lite,
            _ => Self::Strata,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Strata => "strata",
            Self::Q4Lite => "q4lite",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EngineState {
    Unloaded,
    Loading,
    Ready,
    Failed,
}

impl EngineState {
    fn as_u8(self) -> u8 {
        match self {
            Self::Unloaded => 0,
            Self::Loading => 1,
            Self::Ready => 2,
            Self::Failed => 3,
        }
    }

    fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Loading,
            2 => Self::Ready,
            3 => Self::Failed,
            _ => Self::Unloaded,
        }
    }
}

pub struct Inner {
    pub client: Option<EngineClient>,
    pub batch: Option<Arc<BatchHub>>,
    pub last_error: Option<String>,
}

pub struct EngineSupervisor {
    cfg: std::sync::RwLock<EngineConfig>,
    inner: Arc<Mutex<Inner>>,
    state: AtomicU8,
    restarts: std::sync::Mutex<Vec<Instant>>,
    version: std::sync::Mutex<Option<String>>,
    /// The engine's `INFO` facts (expert slots, context, spec window), copied when it starts so
    /// `/metrics` never waits behind a request holding the engine.
    info: std::sync::Mutex<BTreeMap<String, String>>,
    /// Counts engine starts: a record from an earlier process has no KV cache in this one.
    generation: AtomicU64,
    /// `/load` and the first request must not race each other into two spawns.
    spawn: Arc<Mutex<()>>,
    parallel: std::sync::atomic::AtomicU32,
    /// Park/restore counters parsed from the engine log of the current process.
    conv_cache: ConvCacheTracker,
}

impl EngineSupervisor {
    pub fn new(cfg: EngineConfig, parallel: u32) -> Arc<Self> {
        Arc::new(Self {
            cfg: std::sync::RwLock::new(cfg),
            inner: Arc::new(Mutex::new(Inner {
                client: None,
                batch: None,
                last_error: None,
            })),
            state: AtomicU8::new(EngineState::Unloaded.as_u8()),
            restarts: std::sync::Mutex::new(Vec::new()),
            version: std::sync::Mutex::new(None),
            info: std::sync::Mutex::new(BTreeMap::new()),
            generation: AtomicU64::new(0),
            spawn: Arc::new(Mutex::new(())),
            parallel: std::sync::atomic::AtomicU32::new(parallel.max(1)),
            conv_cache: ConvCacheTracker::new(),
        })
    }

    /// The running configuration, cloned so a spawn never holds the lock across an `.await`.
    pub fn current_cfg(&self) -> EngineConfig {
        self.cfg.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Point the next spawn at a new configuration (the tuning tools write it after a file edit).
    pub fn reconfigure(&self, cfg: EngineConfig, parallel: u32) {
        *self.cfg.write().unwrap_or_else(|e| e.into_inner()) = cfg;
        self.parallel.store(parallel.max(1), Ordering::Relaxed);
    }

    pub fn parallel(&self) -> u32 {
        self.parallel.load(Ordering::Relaxed)
    }

    /// The engine log of the running configuration (the package's `logs/engine.log`).
    pub fn log_path(&self) -> Option<std::path::PathBuf> {
        self.current_cfg().log_path
    }

    pub fn state(&self) -> EngineState {
        EngineState::from_u8(self.state.load(Ordering::Relaxed))
    }

    /// The last error, without waiting for an in-flight request's lock (health must answer even
    /// while a request holds the engine).
    pub async fn last_error(&self) -> Option<String> {
        match self.inner.try_lock() {
            Ok(inner) => inner.last_error.clone(),
            Err(_) => None,
        }
    }

    /// Take the engine for one request, starting it when needed.  The guard serializes requests.
    pub async fn acquire(self: &Arc<Self>) -> Result<OwnedMutexGuard<Inner>, EngineError> {
        self.acquire_serial(false).await
    }

    /// Run one GEN while the configured engine otherwise uses batch slots. The caller holds the
    /// picture gate's write lock, so every batch request has finished before the hub is stopped.
    pub async fn acquire_solo(self: &Arc<Self>) -> Result<OwnedMutexGuard<Inner>, EngineError> {
        let mut inner = self.inner.lock().await;
        if let Some(hub) = inner.batch.take() {
            hub.shutdown().await;
        }
        drop(inner);
        self.acquire_serial(true).await
    }

    async fn acquire_serial(self: &Arc<Self>, solo: bool) -> Result<OwnedMutexGuard<Inner>, EngineError> {
        if !solo && self.parallel() > 1 {
            return Err(EngineError::Engine("this engine runs batch slots; use the batch path".into()));
        }
        let guard = Arc::clone(&self.inner).lock_owned().await;
        if guard.client.is_some() {
            return Ok(guard);
        }
        drop(guard);
        let _spawn = Arc::clone(&self.spawn).lock_owned().await;
        let mut guard = Arc::clone(&self.inner).lock_owned().await;
        if guard.client.is_some() {
            return Ok(guard);
        }
        if self.state() == EngineState::Failed {
            return Err(EngineError::Engine(
                guard
                    .last_error
                    .clone()
                    .unwrap_or_else(|| "the engine is in a crash loop; fix it and call /load".into()),
            ));
        }
        self.state.store(EngineState::Loading.as_u8(), Ordering::Relaxed);
        let cfg = self.current_cfg();
        match EngineClient::spawn(&cfg).await {
            Ok(client) => {
                if let Some(v) = client.info().get("engine") {
                    *self.version.lock().unwrap_or_else(|e| e.into_inner()) = Some(v.clone());
                }
                *self.info.lock().unwrap_or_else(|e| e.into_inner()) = client.info().clone();
                let generation = self.generation.fetch_add(1, Ordering::Relaxed) + 1;
                self.conv_cache.reset(generation, cfg.log_path.as_deref());
                self.state.store(EngineState::Ready.as_u8(), Ordering::Relaxed);
                guard.last_error = None;
                guard.client = Some(client);
                Ok(guard)
            }
            Err(e) => {
                self.note_failure(&mut guard, &e);
                Err(e)
            }
        }
    }

    /// Start (or reuse) the engine in `--parallel N` mode and return its slot hub.
    pub async fn acquire_batch(self: &Arc<Self>) -> Result<Arc<BatchHub>, EngineError> {
        if self.parallel() <= 1 {
            return Err(EngineError::Engine("parallel is 1; the single-request path is used".into()));
        }
        {
            let inner = self.inner.lock().await;
            if let Some(hub) = &inner.batch {
                if hub.alive() {
                    return Ok(Arc::clone(hub));
                }
            }
        }
        let _spawn = Arc::clone(&self.spawn).lock_owned().await;
        let mut guard = self.inner.lock().await;
        if let Some(hub) = &guard.batch {
            if hub.alive() {
                return Ok(Arc::clone(hub));
            }
        }
        if self.state() == EngineState::Failed {
            return Err(EngineError::Engine(
                guard
                    .last_error
                    .clone()
                    .unwrap_or_else(|| "the engine is in a crash loop; fix it and call /load".into()),
            ));
        }
        self.state.store(EngineState::Loading.as_u8(), Ordering::Relaxed);
        let cfg = self.current_cfg();
        let client = match guard.client.take() {
            Some(client) => client,
            None => match EngineClient::spawn(&cfg).await {
                Ok(client) => client,
                Err(e) => {
                    self.note_failure(&mut guard, &e);
                    return Err(e);
                }
            },
        };
        *self.info.lock().unwrap_or_else(|e| e.into_inner()) = client.info().clone();
        let generation = self.generation.fetch_add(1, Ordering::Relaxed) + 1;
        self.conv_cache.reset(generation, cfg.log_path.as_deref());
        let hub = BatchHub::from_client(client, self.parallel());
        *self.version.lock().unwrap_or_else(|e| e.into_inner()) = Some(hub.version.clone());
        guard.last_error = None;
        guard.batch = Some(Arc::clone(&hub));
        self.state.store(EngineState::Ready.as_u8(), Ordering::Relaxed);
        Ok(hub)
    }

    fn note_failure(&self, guard: &mut Inner, error: &EngineError) {
        guard.last_error = Some(error.to_string());
        let now = Instant::now();
        let mut restarts = self.restarts.lock().unwrap_or_else(|e| e.into_inner());
        restarts.retain(|t| now.duration_since(*t) < Duration::from_secs(600));
        restarts.push(now);
        if restarts.len() >= 3 {
            self.state.store(EngineState::Failed.as_u8(), Ordering::Relaxed);
            tracing::error!(%error, "engine failed three times in ten minutes; automatic restart stopped");
        } else {
            self.state.store(EngineState::Unloaded.as_u8(), Ordering::Relaxed);
        }
    }

    /// Drop a dead client so the next `acquire` starts a fresh process.
    pub async fn note_dead(&self, error: &EngineError) {
        let mut guard = self.inner.lock().await;
        guard.client = None;
        guard.batch = None;
        self.info.lock().unwrap_or_else(|e| e.into_inner()).clear();
        self.note_failure(&mut guard, error);
    }

    /// `/unload`: quit the engine and free its VRAM.
    pub async fn unload(&self) {
        let mut guard = self.inner.lock().await;
        if let Some(hub) = guard.batch.take() {
            hub.shutdown().await;
        }
        if let Some(client) = guard.client.take() {
            client.shutdown().await;
        }
        self.info.lock().unwrap_or_else(|e| e.into_inner()).clear();
        self.state.store(EngineState::Unloaded.as_u8(), Ordering::Relaxed);
    }

    /// `/load`: start the engine now and wait for `READY`.  An explicit load (the page's button or
    /// the tuning tools, after the config was repaired) clears the crash-loop's `Failed` latch;
    /// a plain request still respects it.
    pub async fn load(self: &Arc<Self>) -> Result<(), EngineError> {
        if self.state() == EngineState::Failed {
            self.state.store(EngineState::Unloaded.as_u8(), Ordering::Relaxed);
        }
        if self.parallel() > 1 {
            let _hub = self.acquire_batch().await?;
        } else {
            let _guard = self.acquire().await?;
        }
        Ok(())
    }

    /// One-token forward pass on the loaded engine.  The health gate of a config restart uses it
    /// to catch allocation failures that only show up when the model actually computes (OOM in
    /// the verify buffers, a bad KV layout), not just a `READY` line.
    pub async fn smoke(self: &Arc<Self>) -> Result<(), EngineError> {
        let request = strata_engine::GenerateRequest {
            max_new: 1,
            sampling: Vec::new(),
            ids: vec![9707],
            embeddings: None,
            prefill_only: false,
        };
        if self.parallel() > 1 {
            let hub = self.acquire_batch().await?;
            let slot = hub.acquire_slot().await;
            let mut rx = hub.subscribe(slot.slot);
            {
                let _admit = hub.admit.lock().await;
                hub.send_bgen(slot.slot, &request).await?;
            }
            let outcome = tokio::time::timeout(Duration::from_secs(120), async {
                while let Some(event) = rx.recv().await {
                    match event {
                        strata_engine::BatchEvent::Done(_) => return Ok(()),
                        strata_engine::BatchEvent::Err(message) => {
                            return Err(EngineError::Engine(message))
                        }
                        strata_engine::BatchEvent::Died => return Err(EngineError::Died),
                        _ => {}
                    }
                }
                Err(EngineError::Died)
            })
            .await;
            let _ = hub.stop_slot(slot.slot).await;
            match outcome {
                Ok(result) => result,
                Err(_) => Err(EngineError::Engine("smoke generation timed out".into())),
            }
        } else {
            let mut guard = self.acquire().await?;
            let client = guard.client.as_mut().ok_or(EngineError::Died)?;
            tokio::time::timeout(Duration::from_secs(120), client.generate(&request))
                .await
                .map_err(|_| EngineError::Engine("smoke generation timed out".into()))?
                .map(|_| ())
        }
    }

    /// The engine's `INFO engine=<version>`, once it has started.
    pub fn version(&self) -> Option<String> {
        self.version.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// The `INFO` facts of the running engine (a copy; never blocks a request).
    pub fn info(&self) -> BTreeMap<String, String> {
        self.info.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// How many times the engine has started; the page uses it to drop a stale idle context gauge.
    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::Relaxed)
    }

    /// Conversation-cache counters for the current engine process, parsed from its log.
    pub fn conv_cache(&self) -> ConvCacheStats {
        let path = self.current_cfg().log_path;
        self.conv_cache.snapshot(self.generation(), path.as_deref())
    }
}
