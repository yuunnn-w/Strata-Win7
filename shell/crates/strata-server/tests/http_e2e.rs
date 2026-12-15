//! End-to-end HTTP tests with the real Qwen4 tokenizer and a mock engine process.
//!
//! `STRATA_QWEN4_TOKENIZER` must point at the tokenizer fixture GGUF (built by
//! `tools/make_tokenizer_gguf.py`); without it the tests report SKIP.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

use strata_server::engine::EngineSupervisor;
use strata_server::state::{AppState, Settings};
use strata_tokenizer::Tokenizer;

fn tokenizer_path() -> Option<PathBuf> {
    let path = PathBuf::from(std::env::var_os("STRATA_QWEN4_TOKENIZER")?);
    path.is_file().then_some(path)
}

fn settings() -> Settings {
    Settings {
        engine_kind: strata_server::engine::EngineKind::Strata,
        host: "127.0.0.1".into(),
        port: 0,
        model_name: "qwen4".into(),
        model_dir: None,
        model_aliases: vec!["qwen4-alias".into()],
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
        agent_enabled: true,
        agent_token: None,
        engine_args: 0,
    }
}

/// A mock `strata --serve`: replays the ids in `ids.txt` for every GEN, with a PP line first.
fn mock_engine(dir: &std::path::Path, ids: &[u32]) -> (PathBuf, PathBuf) {
    let ids_path = dir.join("ids.txt");
    let text = ids.iter().map(u32::to_string).collect::<Vec<_>>().join(" ");
    std::fs::write(&ids_path, text).unwrap();
    let script = dir.join("mock_engine.py");
    std::fs::write(
        &script,
        r#"import sys
ids = open(sys.argv[1]).read().split()
print("INFO version=mock", flush=True)
print("READY 32768 stop", flush=True)
for line in sys.stdin:
    line = line.strip()
    if line == "QUIT":
        break
    if line == "STOP":
        print("DONE 0 0 0 0 cancel", flush=True)
        continue
    if line.startswith("GEN "):
        print(f"PP 3 3 1 3000", flush=True)
        for i in ids:
            print(f"T {i}", flush=True)
        print(f"DONE {len(ids)} 3 1.0 2.0 stop 0 0 0", flush=True)
    else:
        print("ERR unknown command", flush=True)
"#,
    )
    .unwrap();
    (script, ids_path)
}

fn state_with_mock(dir: &std::path::Path, output: &str) -> (Arc<AppState>, Vec<u32>) {
    let tokenizer = Tokenizer::from_gguf(tokenizer_path().unwrap()).unwrap();
    let ids = tokenizer.encode(output, true);
    let (script, ids_path) = mock_engine(dir, &ids);
    let mut cfg = strata_engine::EngineConfig::new("python");
    cfg.args = vec![
        script.to_string_lossy().to_string(),
        ids_path.to_string_lossy().to_string(),
    ];
    cfg.serve_flag = false;
    cfg.startup_timeout = Duration::from_secs(20);
    let engine = EngineSupervisor::new(cfg, 1);
    let state = Arc::new(AppState::new(settings(), Some(Arc::new(tokenizer)), engine));
    (state, ids)
}

async fn body_json(response: axum::response::Response) -> Value {
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice(&bytes).unwrap()
}

#[tokio::test]
async fn chat_non_streaming_uses_the_real_tokenizer() {
    if tokenizer_path().is_none() {
        eprintln!("SKIP: set STRATA_QWEN4_TOKENIZER");
        return;
    }
    let dir = std::env::temp_dir().join(format!("strata-http-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (state, _) = state_with_mock(&dir, "Hello from the mock engine!");
    let app = strata_server::routes::router(state);
    let probe = app.clone();
    let body = json!({
        "model": "qwen4-alias",
        "messages": [{"role": "user", "content": "Say hi"}],
        "reasoning_effort": "off"
    });
    let response = app
        .oneshot(
            Request::post("/v1/chat/completions")
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let json = body_json(response).await;
    assert_eq!(json["choices"][0]["message"]["content"], "Hello from the mock engine!");
    assert_eq!(json["choices"][0]["finish_reason"], "stop");
    assert!(json["usage"]["prompt_tokens"].as_u64().unwrap() > 0);
    assert_eq!(json["usage"]["completion_tokens"], 6);
    // The monitor's request log keeps the rendered prompt for this request.
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    let logged = probe
        .oneshot(Request::get("/api/requests").body(Body::empty()).unwrap())
        .await
        .unwrap();
    let logged = body_json(logged).await;
    let first = &logged["requests"][0];
    let input = first["input"].as_str().unwrap_or("");
    assert!(input.contains("<|im_start|>user"), "request log input: {input:?}");
    assert_eq!(first["usage"]["completion_tokens"], 6);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn chat_streaming_emits_role_then_deltas_then_done() {
    if tokenizer_path().is_none() {
        eprintln!("SKIP: set STRATA_QWEN4_TOKENIZER");
        return;
    }
    let dir = std::env::temp_dir().join(format!("strata-http-sse-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (state, _) = state_with_mock(&dir, "Hi there");
    let app = strata_server::routes::router(state);
    let body = json!({
        "messages": [{"role": "user", "content": "Say hi"}],
        "reasoning_effort": "off",
        "stream": true,
        "stream_options": {"include_usage": true}
    });
    let response = app
        .oneshot(
            Request::post("/v1/chat/completions")
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let text = String::from_utf8_lossy(&bytes);
    assert!(text.contains("\"role\":\"assistant\""), "{text}");
    assert!(text.contains("Hi there") || text.contains("Hi") , "{text}");
    assert!(text.contains("\"finish_reason\":\"stop\""), "{text}");
    assert!(text.contains("\"usage\""), "{text}");
    assert!(text.trim_end().ends_with("[DONE]"), "{text}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn health_and_models_are_available() {
    let dir = std::env::temp_dir().join(format!("strata-http-health-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let tokenizer = tokenizer_path().map(|p| Arc::new(Tokenizer::from_gguf(p).unwrap()));
    let cfg = strata_engine::EngineConfig::new("strata-engine-does-not-exist.exe");
    let state = Arc::new(AppState::new(settings(), tokenizer, EngineSupervisor::new(cfg, 1)));
    let app = strata_server::routes::router(state);
    let response = app
        .clone()
        .oneshot(Request::get("/health").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let json = body_json(response).await;
    assert_eq!(json["model"], "qwen4");
    let response = app
        .oneshot(Request::get("/v1/models").body(Body::empty()).unwrap())
        .await
        .unwrap();
    let json = body_json(response).await;
    let ids: Vec<&str> = json["data"].as_array().unwrap().iter().map(|m| m["id"].as_str().unwrap()).collect();
    assert!(ids.contains(&"qwen4"));
    assert!(ids.contains(&"qwen4-alias"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn chat_splits_reasoning_from_content() {
    if tokenizer_path().is_none() {
        eprintln!("SKIP: set STRATA_QWEN4_TOKENIZER");
        return;
    }
    let dir = std::env::temp_dir().join(format!("strata-http-think-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (state, _) = state_with_mock(&dir, "Weighing it.</think>Sunny.");
    let app = strata_server::routes::router(state);
    let body = json!({
        "messages": [{"role": "user", "content": "Weather?"}]
    });
    let response = app
        .oneshot(
            Request::post("/v1/chat/completions")
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let json = body_json(response).await;
    assert_eq!(json["choices"][0]["message"]["reasoning_content"], "Weighing it.");
    assert_eq!(json["choices"][0]["message"]["content"], "Sunny.");
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn chat_returns_tool_calls() {
    if tokenizer_path().is_none() {
        eprintln!("SKIP: set STRATA_QWEN4_TOKENIZER");
        return;
    }
    let dir = std::env::temp_dir().join(format!("strata-http-tool-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let answer = "<tool_call>
<function=get_weather>
<parameter=city>
Paris
</parameter>
</function>
</tool_call>";
    let (state, _) = state_with_mock(&dir, answer);
    let app = strata_server::routes::router(state);
    let body = json!({
        "messages": [{"role": "user", "content": "Weather in Paris?"}],
        "reasoning_effort": "off",
        "tools": [{"type": "function", "function": {"name": "get_weather", "parameters": {"type": "object",
            "properties": {"city": {"type": "string"}}}}}]
    });
    let response = app
        .oneshot(
            Request::post("/v1/chat/completions")
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let json = body_json(response).await;
    assert_eq!(json["choices"][0]["finish_reason"], "tool_calls");
    let call = &json["choices"][0]["message"]["tool_calls"][0];
    assert_eq!(call["type"], "function");
    assert_eq!(call["function"]["name"], "get_weather");
    let args: Value = serde_json::from_str(call["function"]["arguments"].as_str().unwrap()).unwrap();
    assert_eq!(args["city"], "Paris");
    let _ = std::fs::remove_dir_all(&dir);
}

fn python_exe() -> String {
    // `where python` on Windows; the test only runs where the mock needs it.
    let out = std::process::Command::new("where").arg("python").output();
    if let Ok(out) = out {
        if out.status.success() {
            if let Some(line) = String::from_utf8_lossy(&out.stdout).lines().next() {
                return line.trim().to_string();
            }
        }
    }
    "python".to_string()
}

#[tokio::test]
async fn chat_with_a_picture_sends_geni() {
    if tokenizer_path().is_none() {
        eprintln!("SKIP: set STRATA_QWEN4_TOKENIZER");
        return;
    }
    let dir = std::env::temp_dir().join(format!("strata-http-image-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // The mock reader: READY, then one SVE1 file per ENC.
    let vision = dir.join("mock_vision.py");
    std::fs::write(
        &vision,
        r#"import struct, sys
print("READY 8 own", flush=True)
for line in sys.stdin:
    line = line.strip()
    if line == "QUIT":
        break
    if line.startswith("ENC "):
        _, img, out = line.split(" ", 2)
        data = struct.pack("<5i", 0x31455653, 2, 1, 1, 8) + b"\x00" * (2 * 8 * 4)
        open(out, "wb").write(data)
        print("OK 2 1 1 1.0", flush=True)
    else:
        print("ERR unknown", flush=True)
"#,
    )
    .unwrap();
    // Record the GEN line the server sends.
    let gen_log = dir.join("gen.txt");
    let (script, ids_path) = mock_engine(&dir, &[9419, 494]);
    let recorder = dir.join("mock_engine_rec.py");
    std::fs::write(
        &recorder,
        format!(
            r#"import sys
ids = open(r"{ids}").read().split()
log = open(r"{log}", "w")
print("INFO version=mock", flush=True)
print("READY 32768 stop", flush=True)
for line in sys.stdin:
    line = line.strip()
    if line == "QUIT":
        break
    if line.startswith("GEN"):
        log.write(line + "\n"); log.flush()
        for i in ids:
            print(f"T {{i}}", flush=True)
        print(f"DONE {{len(ids)}} 3 1.0 2.0 stop 0 0 0", flush=True)
    else:
        print("ERR unknown", flush=True)
"#,
            ids = ids_path.display(),
            log = gen_log.display()
        ),
    )
    .unwrap();
    let _ = script;
    let tokenizer = Tokenizer::from_gguf(tokenizer_path().unwrap()).unwrap();
    let mut cfg = strata_engine::EngineConfig::new("python");
    cfg.args = vec![recorder.to_string_lossy().to_string()];
    cfg.serve_flag = false;
    let supervisor = EngineSupervisor::new(cfg, 1);
    let mut settings = settings();
    settings.vision_enabled = true;
    settings.vision_exe = Some(PathBuf::from(python_exe()));
    settings.mmproj = Some(vision.clone());
    settings.vision_threads = 1;
    let vision_service = std::sync::Arc::new(strata_server::vision::VisionService::new(
        strata_server::vision::VisionConfig {
            exe: settings.vision_exe.clone().unwrap(),
            prefix: vec![vision.to_string_lossy().to_string()],
            mmproj: vision.clone(),
            model: None,
            gpu: false,
            threads: 1,
            max_tokens: 300,
            startup_timeout: Duration::from_secs(20),
        },
    ));
    let state = Arc::new(AppState::with_vision(
        settings,
        Some(Arc::new(tokenizer)),
        supervisor,
        Some(vision_service),
    ));
    let app = strata_server::routes::router(state);
    let body = json!({
        "messages": [{"role": "user", "content": [
            {"type": "image_url", "image_url": {"url": "data:image/png;base64,iVBORw0KGgo="}},
            {"type": "text", "text": "Describe."}
        ]}],
        "reasoning_effort": "off"
    });
    let response = app
        .oneshot(
            Request::post("/v1/chat/completions")
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let line = std::fs::read_to_string(&gen_log).unwrap();
    assert!(line.starts_with("GENI "), "expected GENI, got: {line}");
    assert!(line.contains(".sve"), "the embeddings file is named: {line}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn q4lite_picture_waits_for_batch_slots_and_uses_gen() {
    if tokenizer_path().is_none() {
        eprintln!("SKIP: set STRATA_QWEN4_TOKENIZER");
        return;
    }
    let dir = std::env::temp_dir().join(format!("strata-http-picture-batch-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let log = dir.join("protocol.txt");
    let script = dir.join("mock_batch.py");
    std::fs::write(&script, format!(r#"import queue, sys, threading, time
lines = queue.Queue()
log = open(r"{log}", "a", buffering=1)
def reader():
    for line in sys.stdin:
        lines.put(line.strip())
    lines.put(None)
threading.Thread(target=reader, daemon=True).start()
def record(line):
    log.write(line + "\n")
print("INFO version=mock-batch", flush=True)
print("READY 32768 stop", flush=True)
active = {{}}
while True:
    try:
        line = lines.get(block=not active, timeout=0.2)
    except queue.Empty:
        line = ""
        if active:
            time.sleep(0.2)
    if line is None or line == "QUIT":
        break
    if line.startswith("BGEN "):
        record(line)
        slot = int(line.split()[1])
        print("PP 3 3 1 3000", flush=True)
        print("DONE 1 3 1.0 1.0 admit 0 0 0", flush=True)
        print(f"BADM {{slot}} 1", flush=True)
        active[slot] = 0
    elif line.startswith("GEN "):
        record(line)
        print("PP 3 3 1 3000", flush=True)
        print("T 9419", flush=True)
        print("T 494", flush=True)
        print("DONE 2 3 1.0 2.0 stop 0 0 0", flush=True)
    elif line == "STOP":
        print("DONE 0 0 0 0 cancel", flush=True)
    for slot in list(active):
        print(f"BT {{slot}} 9419", flush=True)
        active[slot] += 1
        if active[slot] == 4:
            print(f"BDONE {{slot}} 4 stop 4.0", flush=True)
            record(f"BDONE {{slot}}")
            del active[slot]
"#, log = log.display())).unwrap();
    let tokenizer = Tokenizer::from_gguf(tokenizer_path().unwrap()).unwrap();
    let mut cfg = strata_engine::EngineConfig::new("python");
    cfg.args = vec![script.to_string_lossy().to_string()];
    cfg.serve_flag = false;
    cfg.startup_timeout = Duration::from_secs(20);
    let supervisor = EngineSupervisor::new(cfg, 2);
    let mut settings = settings();
    settings.engine_kind = strata_server::engine::EngineKind::Q4Lite;
    settings.parallel = 2;
    let state = Arc::new(AppState::new(settings, Some(Arc::new(tokenizer)), supervisor));
    let app = strata_server::routes::router(state);
    let text = json!({"messages": [{"role": "user", "content": "text"}], "max_tokens": 8, "reasoning_effort": "off"});
    let request = |body: Value| Request::post("/v1/chat/completions")
        .header("content-type", "application/json")
        .body(Body::from(body.to_string())).unwrap();
    let first = tokio::spawn(app.clone().oneshot(request(text.clone())));
    for _ in 0..100 {
        if std::fs::read_to_string(&log).is_ok_and(|s| s.contains("BGEN ")) { break; }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let picture = json!({"messages": [{"role": "user", "content": [
        {"type": "image_url", "image_url": {"url": "data:image/png;base64,iVBORw0KGgo="}},
        {"type": "text", "text": "describe"}
    ]}], "max_tokens": 8, "reasoning_effort": "off"});
    let pictured = tokio::spawn(app.clone().oneshot(request(picture)));
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert!(!std::fs::read_to_string(&log).unwrap().lines().any(|line| line.starts_with("GEN ")), "picture overtook an active slot");
    assert_eq!(first.await.unwrap().unwrap().status(), StatusCode::OK);
    let pictured_response = pictured.await.unwrap().unwrap();
    let pictured_status = pictured_response.status();
    let pictured_body = body_json(pictured_response).await;
    assert_eq!(pictured_status, StatusCode::OK, "{pictured_body}");
    assert_eq!(app.oneshot(request(text)).await.unwrap().status(), StatusCode::OK);
    let lines = std::fs::read_to_string(&log).unwrap();
    assert!(lines.lines().any(|line| line.starts_with("GEN ") && line.contains("image=")), "{lines}");
    assert!(!lines.lines().any(|line| line.starts_with("BGEN ") && line.contains("image=")), "{lines}");
    let picture_at = lines.lines().position(|line| line.starts_with("GEN ")).unwrap();
    let finished_at = lines.lines().position(|line| line.starts_with("BDONE ")).unwrap();
    assert!(finished_at < picture_at, "{lines}");
    assert!(lines.lines().skip(picture_at).any(|line| line.starts_with("BGEN ")), "batch did not resume after the picture: {lines}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn engine_death_answers_and_health_stays_responsive() {
    if tokenizer_path().is_none() {
        eprintln!("SKIP: set STRATA_QWEN4_TOKENIZER");
        return;
    }
    let dir = std::env::temp_dir().join(format!("strata-http-dead-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let script = dir.join("dies.py");
    std::fs::write(
        &script,
        r#"import sys
print("INFO version=dead", flush=True)
print("READY 32768 stop", flush=True)
sys.exit(0)
"#,
    )
    .unwrap();
    let tokenizer = Tokenizer::from_gguf(tokenizer_path().unwrap()).unwrap();
    let mut cfg = strata_engine::EngineConfig::new("python");
    cfg.args = vec![script.to_string_lossy().to_string()];
    cfg.serve_flag = false;
    cfg.startup_timeout = Duration::from_secs(10);
    let supervisor = EngineSupervisor::new(cfg, 1);
    let state = Arc::new(AppState::new(settings(), Some(Arc::new(tokenizer)), supervisor));
    let app = strata_server::routes::router(state);
    let body = json!({"messages": [{"role": "user", "content": "hi"}], "reasoning_effort": "off"});
    let chat = Request::post("/v1/chat/completions")
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    // The dead engine must produce a gateway error, not a hung request.
    let response = tokio::time::timeout(Duration::from_secs(20), app.clone().oneshot(chat))
        .await
        .expect("the request hung on a dead engine")
        .unwrap();
    assert!(response.status().is_server_error(), "{}", response.status());
    // Health must answer even though the engine is gone.
    let health = tokio::time::timeout(
        Duration::from_secs(5),
        app.oneshot(Request::get("/health").body(Body::empty()).unwrap()),
    )
    .await
    .expect("health hung after the engine died")
    .unwrap();
    assert_eq!(health.status(), StatusCode::OK);
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// Tuning tools: the parts that answer before the engine is touched.
// ---------------------------------------------------------------------------

fn agent_state(config: PathBuf) -> Arc<AppState> {
    let mut settings = settings();
    settings.config_path = Some(config);
    let supervisor = EngineSupervisor::new(strata_engine::EngineConfig::new("python"), 1);
    Arc::new(AppState::new(settings, None, supervisor))
}

fn agent_post(uri: &str, body: Value, host: &str) -> Request<Body> {
    Request::post(uri)
        .header("host", host)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap()
}

#[tokio::test]
async fn agent_config_exposes_the_hash_and_preview_uses_it() {
    let dir = std::env::temp_dir().join(format!("strata-agent-hash-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let config = dir.join("strata.toml");
    std::fs::write(&config, "[engine]\nspec = 8\n").unwrap();
    let app = strata_server::routes::router(agent_state(config.clone()));

    let config_response = app
        .clone()
        .oneshot(Request::get("/api/agent/config").header("host", "127.0.0.1:8080").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(config_response.status(), StatusCode::OK);
    let body = body_json(config_response).await;
    let hash = body["hash"].as_str().expect("config reports a hash").to_string();
    assert!(hash.len() >= 8);

    let preview = app
        .clone()
        .oneshot(agent_post(
            "/api/agent/preview",
            json!({"changes": [{"path": "engine.spec", "value": 6}]}),
            "127.0.0.1:8080",
        ))
        .await
        .unwrap();
    assert_eq!(preview.status(), StatusCode::OK);
    let body = body_json(preview).await;
    assert_eq!(body["ok"], true);
    assert_eq!(body["base_hash"], hash.as_str());
    assert!(body["diff"].as_array().is_some_and(|d| !d.is_empty()));
    // A preview never writes the file.
    assert_eq!(std::fs::read_to_string(&config).unwrap(), "[engine]\nspec = 8\n");
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn agent_apply_rejects_a_stale_hash_without_touching_disk() {
    let dir = std::env::temp_dir().join(format!("strata-agent-stale-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let config = dir.join("strata.toml");
    let original = "[engine]\nspec = 8\n";
    std::fs::write(&config, original).unwrap();
    let app = strata_server::routes::router(agent_state(config.clone()));

    let response = app
        .clone()
        .oneshot(agent_post(
            "/api/agent/apply",
            json!({"changes": [{"path": "engine.spec", "value": 6}], "expected_hash": "0000000000000000"}),
            "127.0.0.1:8080",
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = body_json(response).await;
    assert_eq!(body["ok"], false);
    assert_eq!(body["code"], "stale_config");
    assert!(body["current_hash"].is_string());
    // The engine was never restarted and the file is untouched.
    assert_eq!(std::fs::read_to_string(&config).unwrap(), original);

    // The legacy `set` shape is still accepted.
    let legacy = app
        .oneshot(agent_post(
            "/api/agent/preview",
            json!({"set": {"engine.spec": 6}}),
            "127.0.0.1:8080",
        ))
        .await
        .unwrap();
    assert_eq!(legacy.status(), StatusCode::OK);
    assert_eq!(body_json(legacy).await["ok"], true);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn agent_write_endpoints_require_a_loopback_host() {
    let dir = std::env::temp_dir().join(format!("strata-agent-host-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let config = dir.join("strata.toml");
    std::fs::write(&config, "[engine]\nspec = 8\n").unwrap();
    let app = strata_server::routes::router(agent_state(config));
    for uri in ["/api/agent/restart", "/api/agent/rollback"] {
        let response = app
            .clone()
            .oneshot(agent_post(uri, json!({}), "evil.example"))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN, "{uri}");
        let body = body_json(response).await;
        assert_eq!(body["code"], "forbidden");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn agent_validation_names_the_expectation() {
    let dir = std::env::temp_dir().join(format!("strata-agent-badarg-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let config = dir.join("strata.toml");
    std::fs::write(&config, "[engine]\nspec = 8\n").unwrap();
    let app = strata_server::routes::router(agent_state(config));
    let response = app
        .oneshot(agent_post(
            "/api/agent/preview",
            json!({"changes": [{"path": "engine.spec", "value": 1}]}),
            "127.0.0.1:8080",
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body = body_json(response).await;
    assert_eq!(body["code"], "invalid_argument");
    let error = body["error"].as_str().unwrap();
    assert!(error.contains("engine.spec") && error.contains("2..=16"), "{error}");
    let _ = std::fs::remove_dir_all(&dir);
}
