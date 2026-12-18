//! Spawning and driving a `strata --serve` process.
//!
//! One process serves the model: a text request takes a `GEN` / `T` / `DONE` round, and with a `--batch N`
//! engine each request holds a slot driven by `BGEN` / `BT` / `BDONE` (see `batch.rs`).  A background
//! pump owns the engine's stdout and
//! forwards parsed events; a [`StopHandle`] can write `STOP` while a request is streaming, so a client
//! that disconnects stops the engine's decode instead of letting it run to `max_new`.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{mpsc, Mutex};
use tokio::task::JoinHandle;
use tokio::time::timeout;

use crate::protocol::{parse_line, DoneInfo, EngineEvent};

#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    #[error("engine io: {0}")]
    Io(#[from] std::io::Error),
    #[error("engine did not become ready within {0:?}")]
    ReadyTimeout(Duration),
    #[error("engine exited during startup")]
    StartupExit,
    #[error("engine exited")]
    Died,
    #[error("engine error: {0}")]
    Engine(String),
    #[error("engine rejected the model: {0}")]
    BadModel(String),
    #[error("protocol error: {0}")]
    Protocol(String),
    #[error("the engine did not answer the {0} command")]
    CommandTimeout(&'static str),
}

/// How to start the engine.  `args` are the engine flags assembled from `strata.toml` + CLI.
#[derive(Debug, Clone)]
pub struct EngineConfig {
    pub exe: PathBuf,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub startup_timeout: Duration,
    /// Append the engine's stderr here (the package's `logs/engine.log`); `None` forwards it to tracing.
    pub log_path: Option<PathBuf>,
    /// `--serve` is passed by the client; tests that spawn a mock script can turn it off.
    pub serve_flag: bool,
}

impl EngineConfig {
    pub fn new(exe: impl Into<PathBuf>) -> Self {
        Self {
            exe: exe.into(),
            args: Vec::new(),
            env: BTreeMap::new(),
            startup_timeout: Duration::from_secs(900),
            log_path: None,
            serve_flag: true,
        }
    }
}

/// A `GEN` request as the engine's line takes it.
#[derive(Debug, Clone, Default)]
pub struct GenerateRequest {
    pub max_new: u32,
    /// `key=value` sampling keys, already formatted (`temperature=0.7`).
    pub sampling: Vec<(String, String)>,
    /// Prompt token ids, in order.  The engine takes them comma separated.
    pub ids: Vec<u32>,
    /// `GENI`: a `SVE1` embeddings file produced by `strata-vision`.
    pub embeddings: Option<PathBuf>,
    /// `GEN 0 prefill=1` (split serving); the shell does not use it.
    pub prefill_only: bool,
}

impl GenerateRequest {
    /// The exact line the engine expects (without the newline).  Public for fixtures and tests.
    pub fn to_line(&self) -> String {
        let mut line = String::with_capacity(32 + self.ids.len() * 5);
        if self.embeddings.is_some() {
            line.push_str(&format!("GENI {}", self.max_new));
        } else if self.prefill_only {
            line.push_str("GEN 0 prefill=1");
        } else {
            line.push_str(&format!("GEN {}", self.max_new));
        }
        for (k, v) in &self.sampling {
            line.push(' ');
            line.push_str(k);
            line.push('=');
            line.push_str(v);
        }
        if let Some(path) = &self.embeddings {
            line.push(' ');
            line.push_str(&path.to_string_lossy());
        }
        line.push(' ');
        let mut first = true;
        for id in &self.ids {
            if !first {
                line.push(',');
            }
            first = false;
            line.push_str(&id.to_string());
        }
        line
    }
}

impl GenerateRequest {
    /// The `BGEN` / `BGENI` line for a `--batch` slot (same keys and ids as `GEN`).
    pub fn to_bgen_line(&self, slot: u32) -> String {
        let mut line = String::with_capacity(40 + self.ids.len() * 5);
        if self.embeddings.is_some() {
            line.push_str(&format!("BGENI {slot} {}", self.max_new));
        } else {
            line.push_str(&format!("BGEN {slot} {}", self.max_new));
        }
        for (k, v) in &self.sampling {
            line.push(' ');
            line.push_str(k);
            line.push('=');
            line.push_str(v);
        }
        if let Some(path) = &self.embeddings {
            line.push(' ');
            line.push_str(&path.to_string_lossy());
        }
        line.push(' ');
        let mut first = true;
        for id in &self.ids {
            if !first {
                line.push(',');
            }
            first = false;
            line.push_str(&id.to_string());
        }
        line
    }
}

/// Writes `STOP` / `QUIT` to the engine while a request streams.
#[derive(Clone)]
pub struct StopHandle {
    stdin: Arc<Mutex<ChildStdin>>,
}

impl StopHandle {
    pub async fn stop(&self) -> Result<(), EngineError> {
        let mut stdin = self.stdin.lock().await;
        stdin.write_all(b"STOP\n").await?;
        stdin.flush().await?;
        Ok(())
    }

    pub async fn quit(&self) -> Result<(), EngineError> {
        let mut stdin = self.stdin.lock().await;
        stdin.write_all(b"QUIT\n").await?;
        stdin.flush().await?;
        Ok(())
    }

    /// Send a raw control line (`VRAM [...]`) — the caller reads the answer from the client.
    pub async fn write_line(&self, line: &str) -> Result<(), EngineError> {
        let mut stdin = self.stdin.lock().await;
        stdin.write_all(line.as_bytes()).await?;
        stdin.write_all(b"\n").await?;
        stdin.flush().await?;
        Ok(())
    }
}

/// A resident engine process.
pub struct EngineClient {
    child: Child,
    stdin: Arc<Mutex<ChildStdin>>,
    events: mpsc::Receiver<EngineEvent>,
    pump: JoinHandle<()>,
    info: BTreeMap<String, String>,
    max_context: u32,
    can_stop: bool,
    can_hold: bool,
    can_hold_batch: bool,
    /// True between a `generate` line and its `DONE`/`ERR`; `Drop` sends `STOP` if a stream was abandoned.
    request_active: bool,
}

impl EngineClient {
    pub async fn spawn(config: &EngineConfig) -> Result<Self, EngineError> {
        let mut cmd = Command::new(&config.exe);
        if config.serve_flag {
            cmd.arg("--serve");
        }
        cmd.args(&config.args)
            .envs(&config.env)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let mut child = cmd.spawn()?;

        let stdin = child.stdin.take().ok_or(EngineError::StartupExit)?;
        let stdout = child.stdout.take().ok_or(EngineError::StartupExit)?;
        let stderr = child.stderr.take();

        if let Some(stderr) = stderr {
            spawn_stderr_pump(stderr, config.log_path.clone());
        }

        let stdin = Arc::new(Mutex::new(stdin));
        let (tx, rx) = mpsc::channel::<EngineEvent>(256);
        let pump = tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            loop {
                match lines.next_line().await {
                    Ok(Some(line)) => {
                        let ev = parse_line(&line);
                        if tx.send(ev).await.is_err() {
                            break;
                        }
                    }
                    Ok(None) | Err(_) => break,
                }
            }
        });

        let mut client = Self {
            child,
            stdin,
            events: rx,
            pump,
            info: BTreeMap::new(),
            max_context: 0,
            can_stop: false,
            can_hold: false,
            can_hold_batch: false,
            request_active: false,
        };

        let ready = async {
            loop {
                let ev = client.events.recv().await.ok_or(EngineError::StartupExit)?;
                match ev {
                    EngineEvent::Info(kv) => client.info.extend(kv),
                    EngineEvent::Ready {
                        max_context,
                        stop,
                        hold,
                        hold_batch,
                        ..
                    } => {
                        client.max_context = max_context;
                        client.can_stop = stop;
                        client.can_hold = hold;
                        client.can_hold_batch = hold_batch;
                        return Ok(());
                    }
                    EngineEvent::Err(msg) => return Err(EngineError::Engine(msg)),
                    EngineEvent::BadModel(msg) => return Err(EngineError::BadModel(msg)),
                    other => tracing::debug!(?other, "engine startup line"),
                }
            }
        };
        timeout(config.startup_timeout, ready)
            .await
            .map_err(|_| EngineError::ReadyTimeout(config.startup_timeout))??;

        Ok(client)
    }

    pub fn info(&self) -> &BTreeMap<String, String> {
        &self.info
    }

    pub fn max_context(&self) -> u32 {
        self.max_context
    }

    pub fn can_stop(&self) -> bool {
        self.can_stop
    }

    pub fn can_hold(&self) -> bool {
        self.can_hold
    }

    pub fn can_hold_batch(&self) -> bool {
        self.can_hold_batch
    }

    pub fn stop_handle(&self) -> StopHandle {
        StopHandle {
            stdin: Arc::clone(&self.stdin),
        }
    }

    /// Write the request line.  The caller then pumps [`Self::next_event`] until `DONE`.
    pub async fn send(&mut self, request: &GenerateRequest) -> Result<(), EngineError> {
        let line = request.to_line();
        tracing::debug!(target: "strata::engine", "> {line}");
        let mut stdin = self.stdin.lock().await;
        stdin.write_all(line.as_bytes()).await?;
        stdin.write_all(b"\n").await?;
        stdin.flush().await?;
        drop(stdin);
        self.request_active = true;
        Ok(())
    }

    /// The next event of the active request.  `None` means the engine exited before `DONE`.
    pub async fn next_event(&mut self) -> Option<EngineEvent> {
        let ev = self.events.recv().await;
        match &ev {
            Some(EngineEvent::Info(kv)) => self.info.extend(kv.clone()),
            Some(EngineEvent::Done(_)) | Some(EngineEvent::Err(_)) | Some(EngineEvent::BadModel(_)) => {
                self.request_active = false
            }
            None => self.request_active = false,
            _ => {}
        }
        if let Some(e) = &ev {
            if !matches!(e, EngineEvent::Token(_) | EngineEvent::Logprob(_)) {
                tracing::debug!(target: "strata::engine", "< {e:?}");
            }
        }
        ev
    }

    /// Run one request to its `DONE`, collecting tokens.  Used by tests and by non-streaming paths.
    pub async fn generate(
        &mut self,
        request: &GenerateRequest,
    ) -> Result<(Vec<u32>, DoneInfo, Vec<EngineEvent>), EngineError> {
        self.send(request).await?;
        let mut tokens = Vec::new();
        let mut seen = Vec::new();
        while let Some(ev) = self.next_event().await {
            match ev {
                EngineEvent::Token(id) => tokens.push(id),
                EngineEvent::Done(d) => return Ok((tokens, d, seen)),
                EngineEvent::Err(msg) => {
                    // An engine that ended the request on ERR may still print its DONE; drain it.
                    if let Some(EngineEvent::Done(_)) = self.events.recv().await {
                        self.request_active = false;
                    }
                    return Err(EngineError::Engine(msg));
                }
                EngineEvent::BadModel(msg) => return Err(EngineError::BadModel(msg)),
                other => seen.push(other),
            }
        }
        Err(EngineError::Died)
    }

    /// Stop the active request (`STOP`), then drain to its `DONE` so the next request starts clean.
    pub async fn cancel(&mut self) {
        if !self.request_active {
            return;
        }
        let _ = self.stop_handle().stop().await;
        // Bound the drain: a wedged engine must not hold the HTTP task forever.
        let drain = async {
            while let Some(ev) = self.next_event().await {
                if matches!(ev, EngineEvent::Done(_) | EngineEvent::Err(_) | EngineEvent::BadModel(_)) {
                    break;
                }
            }
        };
        let _ = timeout(Duration::from_secs(30), drain).await;
        self.request_active = false;
    }

    /// Ask the engine for its VRAM figures (`VRAM <reserve_mib> [<device>]`).
    pub async fn vram(
        &mut self,
        reserve_mib: Option<u32>,
        device: Option<u32>,
    ) -> Result<BTreeMap<String, String>, EngineError> {
        let mut line = String::from("VRAM");
        if let Some(mib) = reserve_mib {
            line.push_str(&format!(" {mib}"));
            if let Some(dev) = device {
                line.push_str(&format!(" {dev}"));
            }
        }
        line.push('\n');
        {
            let mut stdin = self.stdin.lock().await;
            stdin.write_all(line.as_bytes()).await?;
            stdin.flush().await?;
        }
        let answer = async {
            loop {
                let ev = self.events.recv().await.ok_or(EngineError::Died)?;
                match ev {
                    EngineEvent::Vram(fields) => return Ok(fields),
                    EngineEvent::Err(msg) => return Err(EngineError::Engine(msg)),
                    other => tracing::debug!(?other, "line while waiting for VRAM"),
                }
            }
        };
        timeout(Duration::from_secs(120), answer)
            .await
            .map_err(|_| EngineError::CommandTimeout("VRAM"))?
    }

    pub async fn shutdown(mut self) {
        let _ = self.stop_handle().quit().await;
        let _ = timeout(Duration::from_secs(10), self.child.wait()).await;
        self.pump.abort();
    }
}

// An abandoned `EngineClient` kills the engine (`kill_on_drop`): the supervisor starts a fresh one.
// A cancellation during a stream goes through `cancel()` / `StopHandle`, not through Drop, because a
// tokio `ChildStdin` cannot be written synchronously.

fn spawn_stderr_pump(stderr: tokio::process::ChildStderr, log_path: Option<PathBuf>) {
    tokio::spawn(async move {
        let mut lines = BufReader::new(stderr).lines();
        let mut file = match log_path {
            Some(path) => {
                if let Some(parent) = path.parent() {
                    let _ = tokio::fs::create_dir_all(parent).await;
                }
                // Keep one previous run: an engine started many times must not grow one file forever.
                if let Ok(meta) = tokio::fs::metadata(&path).await {
                    if meta.len() > 16 << 20 {
                        let _ = tokio::fs::rename(&path, path.with_extension("log.1")).await;
                    }
                }
                tokio::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&path)
                    .await
                    .ok()
            }
            None => None,
        };
        while let Ok(Some(line)) = lines.next_line().await {
            match file.as_mut() {
                Some(f) => {
                    let _ = f.write_all(line.as_bytes()).await;
                    let _ = f.write_all(b"\n").await;
                }
                None => tracing::info!(target: "strata::engine", "{line}"),
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gen_line_is_comma_separated() {
        let req = GenerateRequest {
            max_new: 256,
            sampling: vec![
                ("temperature".into(), "0.7".into()),
                ("top_p".into(), "0.8".into()),
            ],
            ids: vec![1, 2, 3],
            embeddings: None,
            prefill_only: false,
        };
        assert_eq!(req.to_line(), "GEN 256 temperature=0.7 top_p=0.8 1,2,3");
    }

    #[test]
    fn bgen_line_has_the_slot() {
        let req = GenerateRequest {
            max_new: 64,
            sampling: vec![("temperature".into(), "0".into())],
            ids: vec![1, 2, 3],
            embeddings: None,
            prefill_only: false,
        };
        assert_eq!(req.to_bgen_line(2), "BGEN 2 64 temperature=0 1,2,3");
    }

    #[test]
    fn geni_line_has_the_embeddings_file_before_the_ids() {
        let req = GenerateRequest {
            max_new: 64,
            sampling: vec![],
            ids: vec![9, 8],
            embeddings: Some(PathBuf::from("C:/tmp/emb.sve1")),
            prefill_only: false,
        };
        assert_eq!(req.to_line(), "GENI 64 C:/tmp/emb.sve1 9,8");
    }

    #[test]
    fn a_mock_engine_round_trips() {
        // The fixture is powered by a tiny script written by the test itself.
        let dir = std::env::temp_dir().join(format!("strata-engine-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("mock_engine.py");
        std::fs::write(
            &script,
            r#"import sys
print("INFO version=mock", flush=True)
print("READY 32768 stop", flush=True)
for line in sys.stdin:
    line = line.strip()
    if line == "QUIT":
        break
    if line.startswith("GEN "):
        print("PP 3 3 1 3000", flush=True)
        print("T 10", flush=True)
        print("LP -0.5 10:-0.5 11:-2.0", flush=True)
        print("DONE 1 3 1.0 2.0 stop 0 0 0", flush=True)
    else:
        print("ERR unknown command", flush=True)
"#,
        )
        .unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let mut cfg = EngineConfig::new("python");
            cfg.args = vec![script.to_string_lossy().to_string()];
            cfg.serve_flag = false;
            let mut client = EngineClient::spawn(&cfg).await.unwrap();
            assert_eq!(client.max_context(), 32768);
            let req = GenerateRequest {
                max_new: 8,
                sampling: vec![],
                ids: vec![1, 2, 3],
                embeddings: None,
                prefill_only: false,
            };
            let (tokens, done, seen) = client.generate(&req).await.unwrap();
            assert_eq!(tokens, vec![10]);
            assert_eq!(done.finish, "stop");
            assert_eq!(done.reused, Some(0));
            assert!(seen.iter().any(|e| matches!(e, EngineEvent::Logprob(_))));
            client.shutdown().await;
            let _ = std::fs::remove_dir_all(&dir);
        });
    }
}
