//! `strata-server`: OpenAI-compatible HTTP in front of the patched Strata engine.

use strata_server::engine::EngineKind;
use strata_server::{config, engine, routes};

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use clap::{ArgAction, Parser};
use strata_engine::EngineConfig;
use strata_tokenizer::Tokenizer;
use tower_http::cors::CorsLayer;
use tower_http::trace::TraceLayer;
use tracing_subscriber::EnvFilter;

use strata_server::state::{AppState, Settings};

#[derive(Parser, Debug)]
#[command(name = "strata-server", version, about = "OpenAI-compatible server for Strata on Win7")]
struct Args {
    /// Path to strata.toml (default: ./strata.toml, then the exe directory).
    #[arg(long)]
    config: Option<PathBuf>,
    /// Do not read strata.toml.
    #[arg(long)]
    no_config: bool,

    #[arg(long)]
    host: Option<String>,
    #[arg(long)]
    port: Option<u16>,
    #[arg(long)]
    model_name: Option<String>,
    #[arg(long)]
    model_dir: Option<PathBuf>,
    /// Path to strata-engine.exe.
    #[arg(long)]
    engine: Option<PathBuf>,
    /// Path to the GGUF whose tokenizer metadata is used.
    #[arg(long)]
    tokenizer: Option<PathBuf>,
    /// Directory with the chat and monitor pages (default: [server] web_dir, then <exe>/web).
    #[arg(long)]
    web_dir: Option<PathBuf>,
    #[arg(long)]
    ctx: Option<u32>,
    #[arg(long)]
    parallel: Option<u32>,
    /// Required when binding to a non-loopback address.
    #[arg(long)]
    api_key: Option<String>,

    /// Extra engine argument, repeatable.
    #[arg(long = "engine-arg", action = ArgAction::Append)]
    engine_args: Vec<String>,
    /// Extra engine environment KEY=VALUE, repeatable.
    #[arg(long = "engine-env", action = ArgAction::Append)]
    engine_env: Vec<String>,

    /// Serve with no tokenizer (the mock engine path; prompts are rejected).
    #[arg(long)]
    allow_no_tokenizer: bool,
    /// Do not pass `--serve` to the engine (mock scripts; the real engine requires it).
    #[arg(long)]
    engine_no_serve: bool,

    /// Print the engine argv and exit.
    #[arg(long)]
    print_effective_args: bool,
    /// Print the resolved config and exit.
    #[arg(long)]
    dry_run: bool,
}

fn find_config(explicit: Option<PathBuf>, no_config: bool) -> anyhow::Result<Option<PathBuf>> {
    if no_config {
        return Ok(None);
    }
    if let Some(p) = explicit {
        if !p.exists() {
            anyhow::bail!("config file not found: {}", p.display());
        }
        return Ok(Some(p));
    }
    if let Ok(cwd) = std::env::current_dir() {
        let p = cwd.join("strata.toml");
        if p.exists() {
            return Ok(Some(p));
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let p = dir.join("strata.toml");
            if p.exists() {
                return Ok(Some(p));
            }
        }
    }
    Ok(None)
}

fn parse_kv(s: &str) -> Option<(String, String)> {
    s.split_once('=').map(|(k, v)| (k.to_string(), v.to_string()))
}

fn load_tokenizer(path: Option<&PathBuf>) -> anyhow::Result<Option<Arc<Tokenizer>>> {
    let Some(path) = path else { return Ok(None) };
    let tk = Tokenizer::from_gguf(path)
        .map_err(|e| anyhow::anyhow!("tokenizer {}: {e}", path.display()))?;
    tracing::info!(
        path = %path.display(),
        pre = tk.pre(),
        vocab = tk.len(),
        eos = ?tk.eos_ids(),
        "tokenizer loaded"
    );
    Ok(Some(Arc::new(tk)))
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // RUST_LOG wins; without it, our own logs at info and everything else quiet.
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("strata_server=info"));
    tracing_subscriber::fmt().with_env_filter(filter).init();

    let args = Args::parse();
    let config_path = find_config(args.config.clone(), args.no_config)?;
    let file_cfg = match &config_path {
        Some(p) => Some(config::FileConfig::load(p)?),
        None => None,
    };

    let host = args
        .host
        .or_else(|| file_cfg.as_ref().and_then(|c| c.server.host.clone()))
        .unwrap_or_else(|| "127.0.0.1".into());
    let port = args
        .port
        .or_else(|| file_cfg.as_ref().and_then(|c| c.server.port))
        .unwrap_or(8080);
    let model_name = args
        .model_name
        .or_else(|| file_cfg.as_ref().and_then(|c| c.model.name.clone()))
        .unwrap_or_else(|| "qwen4-35b-a3b".into());
    let model_dir = args
        .model_dir
        .or_else(|| file_cfg.as_ref().and_then(|c| c.model_dir()));
    let engine_kind = EngineKind::parse(
        file_cfg
            .as_ref()
            .and_then(|c| c.engine.kind.as_deref()),
    );
    let engine_exe_name = match engine_kind {
        EngineKind::Strata => "strata-engine.exe",
        EngineKind::Q4Lite => "strata-q4-lite.exe",
    };
    let engine_exe = args
        .engine
        .or_else(|| file_cfg.as_ref().and_then(|c| c.engine_exe()))
        .or_else(|| {
            std::env::current_exe()
                .ok()
                .and_then(|p| p.parent().map(|d| d.join(engine_exe_name)))
                .filter(|p| p.exists())
        });

    let mut engine_argv = file_cfg.as_ref().map(|c| c.engine_argv()).unwrap_or_default();
    engine_argv.extend(args.engine_args.iter().cloned());
    // The engine's batch flag is `--batch N` (alias `--slots N`); `--parallel` is this server's name.
    for arg in &mut engine_argv {
        if arg == "--parallel" {
            *arg = "--batch".into();
        }
    }

    let mut engine_env: BTreeMap<String, String> = file_cfg
        .as_ref()
        .map(|c| c.engine.env.clone())
        .unwrap_or_default();
    for kv in &args.engine_env {
        if let Some((k, v)) = parse_kv(kv) {
            engine_env.insert(k, v);
        } else {
            anyhow::bail!("--engine-env expects KEY=VALUE, got {kv:?}");
        }
    }

    let ctx = args
        .ctx
        .or_else(|| {
            config::arg_value(&engine_argv, "--max-context")
                .or_else(|| config::arg_value(&engine_argv, "--max-ctx"))
                .and_then(|v| v.parse().ok())
        })
        .unwrap_or(32768);
    let parallel = args
        .parallel
        .or_else(|| {
            config::arg_value(&engine_argv, "--batch")
                .or_else(|| config::arg_value(&engine_argv, "--slots"))
                .and_then(|v| v.parse().ok())
        })
        .unwrap_or(1);
    if parallel > 1
        && config::arg_value(&engine_argv, "--batch").is_none()
        && config::arg_value(&engine_argv, "--slots").is_none()
    {
        engine_argv.push("--batch".into());
        engine_argv.push(parallel.to_string());
    }

    let mut api_keys: Vec<String> = file_cfg
        .as_ref()
        .map(|c| c.server.api_keys.clone())
        .unwrap_or_default();
    if let Some(name) = file_cfg.as_ref().and_then(|c| c.server.api_key_env.as_ref()) {
        if let Ok(v) = std::env::var(name) {
            if !v.is_empty() {
                api_keys.push(v);
            }
        }
    }
    if let Some(k) = args.api_key.clone() {
        api_keys.push(k);
    }
    let loopback = host == "127.0.0.1" || host == "::1" || host == "localhost";
    if api_keys.is_empty() && !loopback {
        anyhow::bail!("refusing to bind {host} without --api-key (or [server] api_keys / api_key_env)");
    }

    // The tokenizer file: explicit flag, then [model] tokenizer_gguf, then the engine's --native
    // GGUF, then the only .gguf in the model directory.
    let tokenizer_path = args
        .tokenizer
        .or_else(|| file_cfg.as_ref().and_then(|c| c.tokenizer_gguf()))
        .or_else(|| {
            config::arg_value(&engine_argv, "--native")
                .or_else(|| config::arg_value(&engine_argv, "--model"))
                .map(PathBuf::from)
                .filter(|p| p.exists())
        })
        .or_else(|| file_cfg.as_ref().and_then(|c| c.first_gguf_in_model_dir()));

    if args.print_effective_args || args.dry_run {
        println!("engine_kind = {}", engine_kind.as_str());
        println!("engine_exe = {}", engine_exe.as_ref().map(|p| p.display().to_string()).unwrap_or_else(|| "<not set>".into()));
        print!("engine_argv =");
        for a in &engine_argv {
            print!(" {a}");
        }
        println!();
        println!("engine_env = {:?}", engine_env.keys().collect::<Vec<_>>());
        println!("tokenizer = {}", tokenizer_path.as_ref().map(|p| p.display().to_string()).unwrap_or_else(|| "<not set>".into()));
        if args.dry_run {
            println!("config = {}", config_path.as_ref().map(|p| p.display().to_string()).unwrap_or_else(|| "<none>".into()));
            println!("model_name = {model_name}");
            println!("model_dir = {}", model_dir.as_ref().map(|p| p.display().to_string()).unwrap_or_else(|| "<none>".into()));
            println!("host = {host} port = {port} ctx = {ctx} parallel = {parallel}");
            println!("api_keys = {}", api_keys.len());
        }
        return Ok(());
    }

    let tokenizer = load_tokenizer(tokenizer_path.as_ref())?;
    if tokenizer.is_none() && !args.allow_no_tokenizer {
        anyhow::bail!(
            "no tokenizer GGUF found: pass --tokenizer, set [model] tokenizer_gguf, or use --allow-no-tokenizer"
        );
    }

    let engine_cfg = EngineConfig {
        exe: engine_exe.clone().unwrap_or_else(|| PathBuf::from("strata-engine.exe")),
        args: engine_argv.clone(),
        env: engine_env,
        startup_timeout: Duration::from_secs(900),
        log_path: std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.join("logs").join("engine.log"))),
        serve_flag: !args.engine_no_serve,
    };
    let supervisor = engine::EngineSupervisor::new(engine_cfg, parallel);

    let settings = Settings {
        engine_kind,
        host: host.clone(),
        port,
        model_name,
        model_dir,
        model_aliases: file_cfg
            .as_ref()
            .map(|c| c.model.aliases.clone())
            .unwrap_or_default(),
        api_keys,
        ctx,
        parallel,
        max_queue: file_cfg.as_ref().map(|c| c.server.max_queue).unwrap_or(64).max(1),
        queue_timeout_s: file_cfg.as_ref().map(|c| c.server.queue_timeout_s).unwrap_or(300),
        request_log: file_cfg.as_ref().map(|c| c.server.request_log).unwrap_or(100),
        vision_enabled: file_cfg.as_ref().map(|c| c.vision.enabled).unwrap_or(false),
        vision_exe: file_cfg.as_ref().and_then(|c| c.vision_exe()),
        mmproj: file_cfg.as_ref().and_then(|c| c.vision_mmproj()),
        vision_model: file_cfg.as_ref().and_then(|c| c.vision.model.as_ref().map(|p| c.resolve(p))),
        vision_gpu: file_cfg.as_ref().map(|c| c.vision.gpu).unwrap_or(false),
        vision_max_tokens: file_cfg.as_ref().map(|c| c.vision.max_tokens).unwrap_or(300),
        vision_threads: file_cfg.as_ref().map(|c| c.vision.threads).unwrap_or(8),
        allow_remote_images: file_cfg.as_ref().map(|c| c.vision.allow_remote).unwrap_or(false),
        cors_origins: file_cfg.as_ref().map(|c| c.server.cors_origins.clone()).unwrap_or_default(),
        allowed_hosts: file_cfg.as_ref().map(|c| c.server.allowed_hosts.clone()).unwrap_or_default(),
        web_dir: args.web_dir.clone().or_else(|| file_cfg.as_ref().and_then(|c| c.web_dir())),
        config_path,
        engine_args: engine_argv.len(),
        agent_enabled: file_cfg.as_ref().map(|c| c.agent.enabled).unwrap_or(true),
        agent_token: file_cfg.as_ref().and_then(|c| c.agent.token.clone()),
    };

    let vision = if settings.vision_enabled {
        match (&settings.vision_exe, &settings.mmproj) {
            (Some(exe), Some(mmproj)) => Some(Arc::new(strata_server::vision::VisionService::new(
                strata_server::vision::VisionConfig {
                    exe: exe.clone(),
                    prefix: Vec::new(),
                    mmproj: mmproj.clone(),
                    model: settings.vision_model.clone(),
                    gpu: settings.vision_gpu,
                    threads: settings.vision_threads,
                    max_tokens: settings.vision_max_tokens,
                    startup_timeout: Duration::from_secs(300),
                },
            ))),
            _ => {
                tracing::warn!("vision.enabled is true but vision.exe/mmproj is unset; images are refused");
                None
            }
        }
    } else {
        None
    };
    let state = Arc::new(AppState::with_vision(settings, tokenizer, supervisor, vision));
    let cors = if state.settings.cors_origins.is_empty() {
        CorsLayer::new()
    } else {
        let origins: Vec<axum::http::HeaderValue> = state
            .settings
            .cors_origins
            .iter()
            .filter_map(|o| o.parse().ok())
            .collect();
        CorsLayer::new()
            .allow_origin(origins)
            .allow_methods(tower_http::cors::Any)
            .allow_headers(tower_http::cors::Any)
    };
    let app = routes::router(Arc::clone(&state))
        .layer(cors)
        .layer(TraceLayer::new_for_http());

    let addr: SocketAddr = format!("{host}:{port}").parse()?;
    tracing::info!(%addr, model = %state.settings.model_name, "strata-server listening");
    let listener = tokio::net::TcpListener::bind(addr).await?;
    axum::serve(listener, app).await?;
    Ok(())
}
