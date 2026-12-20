//! `/metrics` reports the conversation-cache counters the engine writes to its stderr log.

use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::Request;
use http_body_util::BodyExt;
use serde_json::Value;
use tower::ServiceExt;

use strata_server::engine::{EngineKind, EngineSupervisor};
use strata_server::state::{AppState, Settings};

fn settings() -> Settings {
    Settings {
        engine_kind: EngineKind::Strata,
        host: "127.0.0.1".into(),
        port: 0,
        model_name: "qwen4".into(),
        model_dir: None,
        model_aliases: Vec::new(),
        api_keys: Vec::new(),
        ctx: 32768,
        parallel: 1,
        max_queue: 8,
        queue_timeout_s: 5,
        request_log: 10,
        vision_enabled: false,
        vision_exe: None,
        mmproj: None,
        vision_model: None,
        vision_gpu: false,
        vision_max_tokens: 300,
        vision_threads: 2,
        allow_remote_images: false,
        cors_origins: Vec::new(),
        allowed_hosts: Vec::new(),
        web_dir: None,
        config_path: None,
        engine_args: 0,
        agent_enabled: false,
        agent_token: None,
    }
}

async fn body_text(response: axum::response::Response) -> String {
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    String::from_utf8_lossy(&bytes).into_owned()
}

/// The mock engine is a Python script; CI images differ in whether `python` or `python3` exists.
fn python_program() -> Option<String> {
    for name in ["python3", "python"] {
        if std::process::Command::new(name)
            .arg("-c")
            .arg("pass")
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
        {
            return Some(name.to_string());
        }
    }
    None
}

#[tokio::test]
async fn metrics_report_conversation_cache_from_the_engine_log() {
    let Some(python) = python_program() else {
        eprintln!("SKIP: no python interpreter on PATH");
        return;
    };
    let dir = std::env::temp_dir().join(format!("strata-conv-metrics-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let script = dir.join("mock_conv.py");
    std::fs::write(
        &script,
        r#"import sys
def err(s):
    sys.stderr.write(s + "\n")
    sys.stderr.flush()
print("INFO version=mock conversation_cache_mib=512 conversation_cache_slots=4", flush=True)
print("READY 32768 stop", flush=True)
for line in sys.stdin:
    line = line.strip()
    if line == "QUIT":
        break
    if line == "STOP":
        print("DONE 0 0 0 0 cancel", flush=True)
        continue
    if line.startswith("GEN "):
        err("strata serve: conversation cache: parked 1234 tokens in 1.0 ms; parked=1 bytes=2048 evictions=0 snapshot_bytes=2048 reused_kv_bytes=0")
        err("strata serve: conversation cache: restored 1234 tokens (continued) in 1.0 ms; parked=0 bytes=0")
        print("T 1", flush=True)
        print("DONE 1 1 1.0 1.0 stop 0 0 0", flush=True)
    else:
        print("ERR unknown command", flush=True)
"#,
    )
    .unwrap();

    let mut cfg = strata_engine::EngineConfig::new(python);
    cfg.args = vec![script.to_string_lossy().to_string()];
    cfg.serve_flag = false;
    cfg.startup_timeout = Duration::from_secs(20);
    cfg.log_path = Some(dir.join("logs").join("engine.log"));
    let engine = EngineSupervisor::new(cfg, 1);
    let state = Arc::new(AppState::new(settings(), None, engine));
    let app = strata_server::routes::router(state.clone());

    state.engine.load().await.unwrap();
    state.engine.smoke().await.unwrap();

    let mut metrics = Value::Null;
    for _ in 0..40 {
        tokio::time::sleep(Duration::from_millis(50)).await;
        let response = app
            .clone()
            .oneshot(Request::get("/metrics").body(Body::empty()).unwrap())
            .await
            .unwrap();
        metrics = serde_json::from_str(&body_text(response).await).unwrap();
        if metrics["conversation_cache"]["parks"].as_u64() == Some(1) {
            break;
        }
    }
    let cc = &metrics["conversation_cache"];
    assert_eq!(cc["enabled"], true);
    assert_eq!(cc["slots"], 4);
    assert_eq!(cc["budget_mib"], 512);
    assert_eq!(cc["parked"], 0);
    assert_eq!(cc["bytes"], 0);
    assert_eq!(cc["parks"], 1);
    assert_eq!(cc["restores"], 1);
    assert_eq!(cc["evictions"], 0);
    assert_eq!(cc["last_event"], "restored");
    assert_eq!(cc["last_tokens"], 1234);
    assert!(cc["last_at"].as_f64().unwrap_or(0.0) > 0.0);

    let response = app
        .clone()
        .oneshot(Request::get("/metrics/prometheus").body(Body::empty()).unwrap())
        .await
        .unwrap();
    let text = body_text(response).await;
    assert!(text.contains("strata:conversation_cache_parks_total 1"), "{text}");
    assert!(text.contains("strata:conversation_cache_restores_total 1"), "{text}");

    state.engine.unload().await;
    let _ = std::fs::remove_dir_all(&dir);
}
