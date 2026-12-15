//! Shared state: settings, the engine, the tokenizer, metrics and the request log.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::AtomicU64;
use std::sync::Arc;
use std::time::Instant;

use serde::Serialize;
use strata_tokenizer::Tokenizer;
use tokio::sync::{Mutex, Semaphore};

use crate::engine::{EngineKind, EngineSupervisor};
use crate::hardware::Hardware;
use crate::vision::VisionService;

#[derive(Debug, Clone)]
pub struct Settings {
    pub engine_kind: EngineKind,
    pub host: String,
    pub port: u16,
    pub model_name: String,
    pub model_dir: Option<PathBuf>,
    pub model_aliases: Vec<String>,
    pub api_keys: Vec<String>,
    pub ctx: u32,
    pub parallel: u32,
    pub max_queue: usize,
    pub queue_timeout_s: u64,
    pub request_log: usize,
    pub vision_enabled: bool,
    pub vision_exe: Option<PathBuf>,
    pub mmproj: Option<PathBuf>,
    pub vision_model: Option<PathBuf>,
    pub vision_gpu: bool,
    pub vision_max_tokens: u32,
    pub vision_threads: u32,
    pub allow_remote_images: bool,
    pub cors_origins: Vec<String>,
    pub allowed_hosts: Vec<String>,
    pub web_dir: Option<PathBuf>,
    pub config_path: Option<PathBuf>,
    pub engine_args: usize,
    pub agent_enabled: bool,
    pub agent_token: Option<String>,
}

/// The settings the tuning tools may change at runtime: everything else in [`Settings`] is fixed
/// for the process (host, port, keys, model, web root).  A write replaces the whole value, so a
/// reader always sees one coherent configuration.
#[derive(Debug, Clone)]
pub struct Live {
    pub ctx: u32,
    pub engine_args: usize,
    pub vision_enabled: bool,
    pub vision_exe: Option<PathBuf>,
    pub mmproj: Option<PathBuf>,
    pub vision_model: Option<PathBuf>,
    pub vision_gpu: bool,
    pub vision_max_tokens: u32,
    pub vision_threads: u32,
}

impl Live {
    pub fn of(settings: &Settings) -> Self {
        Self {
            ctx: settings.ctx,
            engine_args: settings.engine_args,
            vision_enabled: settings.vision_enabled,
            vision_exe: settings.vision_exe.clone(),
            mmproj: settings.mmproj.clone(),
            vision_model: settings.vision_model.clone(),
            vision_gpu: settings.vision_gpu,
            vision_max_tokens: settings.vision_max_tokens,
            vision_threads: settings.vision_threads,
        }
    }
}

/// Shared state of the tuning tools: one write operation at a time (readers may run together),
/// the restart flag the page polls, and the last apply/restart report for display.
pub struct AgentShared {
    /// `apply`/`restart`/`rollback`/`benchmark` take the write guard, `preview` a read guard.
    /// The guard is moved into the operation's own task, so a dropped HTTP request does not
    /// interrupt (or release) the work.
    pub op: Arc<tokio::sync::RwLock<()>>,
    pub restarting: std::sync::atomic::AtomicBool,
    pub last_report: std::sync::Mutex<Option<serde_json::Value>>,
}

impl Default for AgentShared {
    fn default() -> Self {
        Self {
            op: Arc::new(tokio::sync::RwLock::new(())),
            restarting: std::sync::atomic::AtomicBool::new(false),
            last_report: std::sync::Mutex::new(None),
        }
    }
}

impl Settings {
    pub fn loopback(&self) -> bool {
        matches!(self.host.as_str(), "127.0.0.1" | "::1" | "localhost")
    }
}

pub struct AppState {
    pub settings: Settings,
    pub tokenizer: Option<Arc<Tokenizer>>,
    pub engine: Arc<EngineSupervisor>,
    pub vision: std::sync::RwLock<Option<Arc<VisionService>>>,
    pub live: std::sync::RwLock<Live>,
    pub agent: AgentShared,
    pub hardware: Arc<Hardware>,
    pub metrics: Metrics,
    pub requests: Mutex<VecDeque<RequestRecord>>,
    pub queue: Arc<Semaphore>,
    pub started: Instant,
    /// One generation at a time (0.1.0 is serial; `--parallel` is only passed to the engine).
    pub generation: Mutex<()>,
    /// Text batch requests share the read side; a Qwen4 picture takes the write side and GEN.
    pub picture_gate: Arc<tokio::sync::RwLock<()>>,
}

impl AppState {
    /// The context window of the *running* configuration (the tuning tools may change it).
    pub fn ctx(&self) -> u32 {
        self.live.read().unwrap_or_else(|e| e.into_inner()).ctx
    }

    pub fn live(&self) -> Live {
        self.live.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn set_live(&self, live: Live) {
        *self.live.write().unwrap_or_else(|e| e.into_inner()) = live;
    }

    pub fn vision_snapshot(&self) -> Option<Arc<VisionService>> {
        self.vision.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn set_vision(&self, vision: Option<Arc<VisionService>>) {
        *self.vision.write().unwrap_or_else(|e| e.into_inner()) = vision;
    }

    pub fn is_restarting(&self) -> bool {
        self.agent.restarting.load(std::sync::atomic::Ordering::Relaxed)
    }

    pub fn set_restarting(&self, on: bool) {
        self.agent.restarting.store(on, std::sync::atomic::Ordering::Relaxed);
    }

    pub fn last_agent_report(&self) -> Option<serde_json::Value> {
        self.agent.last_report.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn set_agent_report(&self, report: serde_json::Value) {
        *self.agent.last_report.lock().unwrap_or_else(|e| e.into_inner()) = Some(report);
    }

    /// Publish the progress of a write operation (`phase`, plus its `changes`/`diff`) for the
    /// page's polling of `/api/agent/last_report`; the engine is starting or stopping meanwhile.
    /// The report has no `ok` until the operation ends, so a poller cannot take a phase for a result.
    pub fn set_agent_phase(&self, phase: &str, extra: serde_json::Value) {
        let mut report = serde_json::Map::new();
        report.insert("phase".into(), serde_json::Value::String(phase.to_string()));
        report.insert("restarting".into(), serde_json::Value::Bool(true));
        if let serde_json::Value::Object(map) = extra {
            for (k, v) in map {
                report.insert(k, v);
            }
        }
        self.set_agent_report(serde_json::Value::Object(report));
        self.set_restarting(true);
    }
}

impl AppState {
    pub fn new(
        settings: Settings,
        tokenizer: Option<Arc<Tokenizer>>,
        engine: Arc<EngineSupervisor>,
    ) -> Self {
        Self::with_vision(settings, tokenizer, engine, None)
    }

    pub fn with_vision(
        settings: Settings,
        tokenizer: Option<Arc<Tokenizer>>,
        engine: Arc<EngineSupervisor>,
        vision: Option<Arc<VisionService>>,
    ) -> Self {
        let max_queue = settings.max_queue.max(1);
        let request_log = settings.request_log;
        let live = Live::of(&settings);
        Self {
            settings,
            tokenizer,
            engine,
            vision: std::sync::RwLock::new(vision),
            live: std::sync::RwLock::new(live),
            agent: AgentShared::default(),
            hardware: crate::hardware::start(),
            metrics: Metrics::default(),
            requests: Mutex::new(VecDeque::with_capacity(request_log.max(1))),
            queue: Arc::new(Semaphore::new(max_queue)),
            started: Instant::now(),
            generation: Mutex::new(()),
            picture_gate: Arc::new(tokio::sync::RwLock::new(())),
        }
    }

    /// Process start as Unix seconds (the monitor formats `totals.since`).
    pub fn since_epoch(&self) -> f64 {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs_f64())
            .unwrap_or(0.0);
        now - self.started.elapsed().as_secs_f64()
    }

    pub fn web_dir(&self) -> Option<PathBuf> {
        self.settings.web_dir.clone().or_else(|| {
            std::env::current_exe()
                .ok()
                .and_then(|p| p.parent().map(|d| d.join("web")))
                .filter(|d| d.is_dir())
        })
    }
}

#[derive(Debug, Default)]
pub struct Metrics {
    pub requests_total: AtomicU64,
    pub requests_ok: AtomicU64,
    pub requests_failed: AtomicU64,
    pub prompt_tokens: AtomicU64,
    pub completion_tokens: AtomicU64,
    pub cached_tokens: AtomicU64,
    pub decode_ms: AtomicU64,
    pub prefill_ms: AtomicU64,
    pub cancelled: AtomicU64,
    pub rejected: AtomicU64,
    pub active: AtomicU64,
    /// Live request progress for /metrics: tokens so far, the cap, and the start (unix ms).
    pub active_tokens: AtomicU64,
    pub active_max: AtomicU64,
    pub active_started_ms: AtomicU64,
    /// Prompt tokens the running request is reading: the whole prompt, how much is read, and the
    /// prefix the engine already had (`RESUME`).  The Monitor's context gauge and prefill rate use them.
    pub active_prompt: AtomicU64,
    pub active_read: AtomicU64,
    pub active_reused: AtomicU64,
    /// The engine's last prefill rate, as `f64::to_bits` (there is no `AtomicF64`).
    pub active_prefill_bits: AtomicU64,
}

impl Metrics {
    /// A request is about to be sent: its prompt size is known, nothing is read yet.
    pub fn begin_active(&self, prompt: u64, max_new: u64, started_ms: u64) {
        use std::sync::atomic::Ordering::Relaxed;
        self.active_prompt.store(prompt, Relaxed);
        self.active_read.store(0, Relaxed);
        self.active_reused.store(0, Relaxed);
        self.active_prefill_bits.store(0f64.to_bits(), Relaxed);
        self.active_tokens.store(0, Relaxed);
        self.active_max.store(max_new, Relaxed);
        self.active_started_ms.store(started_ms, Relaxed);
    }

    /// `PP <read> <total> [ms] [prefill_tok_s]`: the engine's prompt progress.
    pub fn note_prompt_progress(&self, read: u64, total: u64, prefill_tok_s: Option<f64>) {
        use std::sync::atomic::Ordering::Relaxed;
        self.active_read.store(read, Relaxed);
        self.active_prompt.store(total, Relaxed);
        if let Some(rate) = prefill_tok_s {
            self.active_prefill_bits.store(rate.to_bits(), Relaxed);
        }
    }

    /// `RESUME <n>`: the prefix the engine already held for this request.
    pub fn note_resume(&self, reused: u64) {
        self.active_reused
            .store(reused, std::sync::atomic::Ordering::Relaxed);
    }

    /// `DONE`: the engine's own prompt count and reused prefix, which beat the estimate.
    pub fn finish_active(&self, prompt: u64, reused: u64) {
        use std::sync::atomic::Ordering::Relaxed;
        self.active_prompt.store(prompt, Relaxed);
        self.active_read.store(prompt, Relaxed);
        self.active_reused.store(reused, Relaxed);
    }

    pub fn clear_active(&self) {
        use std::sync::atomic::Ordering::Relaxed;
        self.active_prompt.store(0, Relaxed);
        self.active_read.store(0, Relaxed);
        self.active_reused.store(0, Relaxed);
        self.active_prefill_bits.store(0f64.to_bits(), Relaxed);
    }

    pub fn prefill_tok_s(&self) -> f64 {
        f64::from_bits(self.active_prefill_bits.load(std::sync::atomic::Ordering::Relaxed))
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct RequestRecord {
    pub id: String,
    pub started: f64,
    pub endpoint: String,
    pub model: String,
    pub state: &'static str,
    pub stream: bool,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub cached_tokens: u64,
    pub prompt_ms: f64,
    pub decode_ms: f64,
    pub tok_s: f64,
    pub finish: String,
    pub error: Option<String>,
    pub input: String,
    pub output: String,
    pub reasoning: String,
    pub response: String,
}

impl AppState {
    pub async fn record(&self, record: RequestRecord) {
        let cap = self.settings.request_log.max(1);
        let mut log = self.requests.lock().await;
        log.push_front(record);
        while log.len() > cap {
            log.pop_back();
        }
    }
}
