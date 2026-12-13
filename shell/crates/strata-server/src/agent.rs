//! Tuning tools: a schema of safe engine knobs, a comment-preserving TOML patcher, a
//! restart-with-rollback state machine and a small benchmark runner.
//!
//! Every tool is implemented here, in the server process: the page and any other local client
//! only call the HTTP endpoints.  The whitelist never includes host/port/keys, model paths or
//! executable paths, so an agent can tune performance but cannot move the model or open the
//! server up.  A restart always has a known-good file to go back to, and the web process itself
//! never goes down with the engine.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};

use crate::config::FileConfig;
use strata_engine::EngineConfig;
use crate::state::{AppState, Live};
use crate::vision::{VisionConfig, VisionService};

// ---------------------------------------------------------------------------
// Schema
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
pub enum ValueKind {
    Int { min: i64, max: i64 },
    /// An integer or the string "auto".
    IntAuto { min: i64, max: i64 },
    Float { min: f64, max: f64 },
    Bool,
    Enum(&'static [&'static str]),
}

pub struct SchemaEntry {
    pub section: &'static str,
    pub key: &'static str,
    pub kind: ValueKind,
    pub unit: Option<&'static str>,
    pub default: Option<&'static str>,
    pub zh: &'static str,
    pub en: &'static str,
    pub note: Option<&'static str>,
}

pub static SCHEMA: &[SchemaEntry] = &[
    SchemaEntry {
        section: "engine", key: "spec", kind: ValueKind::Int { min: 2, max: 16 },
        unit: Some("token"), default: Some("8"),
        zh: "投机解码窗口：每轮最多起验证的草稿 token 数。native pack 至少为 2；DFlash2 实测最佳为 8。窗口越大验证缓冲越占显存。",
        en: "Speculative window: draft tokens verified per round (>=2 for native packs; 8 measured best with DFlash2; larger windows cost VRAM).",
        note: Some("调大后若显存不足，重启会失败并自动回退。"),
    },
    SchemaEntry {
        section: "engine", key: "draft_conf", kind: ValueKind::Float { min: 0.05, max: 1.0 },
        unit: None, default: Some("0.35"),
        zh: "DFlash2 草稿置信度阈值：越低草稿越激进、接受率波动大；越高越保守。实测 0.35 综合最好。",
        en: "DFlash2 draft confidence threshold: lower is more aggressive, higher more conservative; 0.35 measured best.",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "draft", kind: ValueKind::Enum(&["dflash2", "auto"]),
        unit: None, default: Some("dflash2"),
        zh: "投机解码类型。dflash2 使用独立草稿模型（需要 draft_model 与 mtp_draft_vocab 文件）；auto 在没有草稿模型时回退到 prompt lookup。",
        en: "Drafting kind: dflash2 uses the draft model (needs draft_model and mtp_draft_vocab); auto falls back to prompt lookup.",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "parallel", kind: ValueKind::Int { min: 1, max: 4 },
        unit: Some("槽"), default: Some("1"),
        zh: "并发槽位数（引擎 --batch N）。每个槽都要一份会话显存，还会摊薄专家缓存：12 GB 建议 1，16 GB 建议 2。",
        en: "Concurrent slots (engine --batch N): each slot costs session VRAM and dilutes the expert cache. 1 for 12 GB, 2 for 16 GB.",
        note: Some("大于 2 未实测。"),
    },
    SchemaEntry {
        section: "engine", key: "kv", kind: ValueKind::Enum(&["int8", "fp16"]),
        unit: None, default: Some("int8"),
        zh: "KV cache 精度。int8 对精度影响极小且省一半显存；fp16 最精确但显存翻倍。",
        en: "KV cache precision: int8 is near-lossless and halves VRAM; fp16 is exact but twice as large.",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "kv_resident", kind: ValueKind::Int { min: 0, max: 1048576 },
        unit: Some("位置/层"), default: Some("32768"),
        zh: "每层驻留在显存里的 KV 位置数，其余放内存。0 表示全部驻留显存。长上下文任务调大可降低换入换出开销，但占显存。",
        en: "KV positions per layer kept in VRAM (the rest stays in RAM; 0 = all resident). Larger values cut swapping for long contexts but cost VRAM.",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "max_context", kind: ValueKind::Int { min: 4096, max: 1048576 },
        unit: Some("token"), default: Some("262144"),
        zh: "上下文窗口大小。KV 与部分验证缓冲随之增长；超过 256K 的配置未在本项目实测过。",
        en: "Context window: KV and some verify buffers scale with it; beyond 256K is untested here.",
        note: Some("长上下文 Agent 任务的显存预算主要看它、kv 与 kv_resident。"),
    },
    SchemaEntry {
        section: "engine", key: "expert_cache", kind: ValueKind::IntAuto { min: 0, max: 10240 },
        unit: Some("专家槽"), default: Some("auto"),
        zh: "驻留显存的专家槽数（共 10240 个专家）。auto 按剩余显存自动决定；命中率高时解码显著更快。",
        en: "Expert slots resident in VRAM (of 10240 experts): auto sizes to free VRAM; a high hit rate is the main decode-speed factor.",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "prefill", kind: ValueKind::IntAuto { min: 512, max: 16384 },
        unit: Some("token"), default: Some("auto"),
        zh: "预填充分块大小。大块吞吐高但显存峰值大；auto 由引擎选择。",
        en: "Prefill chunk size: bigger chunks mean more throughput and more peak VRAM; auto lets the engine choose.",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "ple_io", kind: ValueKind::Enum(&["direct", "mmap"]),
        unit: None, default: Some("direct"),
        zh: "PLE 表读取方式。direct 直接从硬盘读、不占内存；mmap 会把表映射进内存（本表 21.76 GB）。",
        en: "PLE table I/O: direct reads from disk and uses no RAM; mmap maps the 21.76 GB table into memory.",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "vram_reserve_mib", kind: ValueKind::Int { min: 0, max: 8192 },
        unit: Some("MiB"), default: Some("700"),
        zh: "启动时为系统与其他程序预留的显存。自动专家缓存会相应缩小；遇到显存不足可先调大它。",
        en: "VRAM kept free for the system and other programs; the automatic expert cache shrinks accordingly. Raise it first when tight.",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "conversation_cache_mib", kind: ValueKind::Int { min: 0, max: 65536 },
        unit: Some("MiB"), default: Some("4096"),
        zh: "多会话 KV 缓存预算（主机内存）。0 表示只保留上一轮对话；多个 Agent 会话交替时调大可避免重读提示词。",
        en: "RAM budget for keeping several conversations' KV: 0 keeps only the last turn; raise it when agents take turns so prompts are not re-read.",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "prompt_cache", kind: ValueKind::Int { min: 0, max: 64 },
        unit: Some("份"), default: Some("6"),
        zh: "保留的对话检查点份数（每份约百余 MiB 内存），影响重复前缀的复用率。",
        en: "Conversation checkpoints kept in RAM (~100+ MiB each): more of them means better prefix reuse.",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "vision", kind: ValueKind::Bool,
        unit: None, default: Some("true"),
        zh: "引擎接受图片输入（--vision 无参开关）。关闭后图片请求会被拒绝。",
        en: "Lets the engine accept image input (the bare --vision flag); off rejects picture requests.",
        note: None,
    },
    SchemaEntry {
        section: "vision", key: "enabled", kind: ValueKind::Bool,
        unit: None, default: Some("true"),
        zh: "启用 strata-vision 图片编码器（mmproj）。与 engine.vision 同时开启时图片功能才完整。",
        en: "Runs the strata-vision image encoder (mmproj); both this and engine.vision are needed for pictures.",
        note: None,
    },
    SchemaEntry {
        section: "vision", key: "gpu", kind: ValueKind::Bool,
        unit: None, default: Some("false"),
        zh: "图片编码器使用 GPU（默认 CPU，不占显存）。开启后编码更快，但 mmproj 会占用约 1 GB 显存。",
        en: "Runs the image encoder on the GPU instead of the CPU: faster, but the mmproj takes about 1 GB of VRAM.",
        note: None,
    },
    SchemaEntry {
        section: "vision", key: "threads", kind: ValueKind::Int { min: 1, max: 64 },
        unit: Some("线程"), default: Some("8"),
        zh: "CPU 图片编码的线程数。",
        en: "Threads for CPU image encoding.",
        note: None,
    },
];

fn entry(section: &str, key: &str) -> Option<&'static SchemaEntry> {
    SCHEMA.iter().find(|e| e.section == section && e.key == key)
}

fn schema_value_json(e: &SchemaEntry, current: Option<&toml::Value>) -> Value {
    let kind = match e.kind {
        ValueKind::Int { min, max } => json!({"type": "integer", "min": min, "max": max}),
        ValueKind::IntAuto { min, max } => json!({"type": "integer_or_auto", "min": min, "max": max}),
        ValueKind::Float { min, max } => json!({"type": "number", "min": min, "max": max}),
        ValueKind::Bool => json!({"type": "boolean"}),
        ValueKind::Enum(values) => json!({"type": "string", "enum": values}),
    };
    json!({
        "path": format!("{}.{}", e.section, e.key),
        "section": e.section,
        "key": e.key,
        "kind": kind,
        "unit": e.unit,
        "default": e.default,
        "zh": e.zh,
        "en": e.en,
        "note": e.note,
        "current": current,
    })
}

// ---------------------------------------------------------------------------
// Changes and validation
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct Change {
    pub section: String,
    pub key: String,
    pub value: toml::Value,
}

impl Change {
    pub fn path(&self) -> String {
        format!("{}.{}", self.section, self.key)
    }

    fn display_value(&self) -> String {
        match &self.value {
            toml::Value::String(s) => s.clone(),
            other => other.to_string(),
        }
    }
}

/// Parse and validate the `{set: {"engine.spec": 6, ...}}` body of a tool call.
pub fn parse_changes(set: &Map<String, Value>) -> Result<Vec<Change>, String> {
    if set.is_empty() {
        return Err("set 为空：至少给出一个要修改的配置项".into());
    }
    let mut out = Vec::new();
    for (path, value) in set {
        let (section, key) = path
            .split_once('.')
            .ok_or_else(|| format!("{path}: 配置项要写成 section.key，例如 engine.spec"))?;
        let e = entry(section, key).ok_or_else(|| format!("{path}: 不在允许调整的范围内"))?;
        let tv = match e.kind {
            ValueKind::Int { min, max } => {
                let i = value.as_i64().ok_or_else(|| format!("{path}: 需要整数"))?;
                if i < min || i > max {
                    return Err(format!("{path}: {i} 超出范围 {min}..={max}"));
                }
                toml::Value::Integer(i)
            }
            ValueKind::IntAuto { min, max } => {
                if value.as_str() == Some("auto") {
                    toml::Value::String("auto".into())
                } else {
                    let i = value.as_i64().ok_or_else(|| format!("{path}: 需要整数或 \"auto\""))?;
                    if i < min || i > max {
                        return Err(format!("{path}: {i} 超出范围 {min}..={max}"));
                    }
                    toml::Value::Integer(i)
                }
            }
            ValueKind::Float { min, max } => {
                let f = value.as_f64().ok_or_else(|| format!("{path}: 需要数值"))?;
                if !f.is_finite() || f < min || f > max {
                    return Err(format!("{path}: {f} 超出范围 {min}..={max}"));
                }
                toml::Value::Float(f)
            }
            ValueKind::Bool => toml::Value::Boolean(value.as_bool().ok_or_else(|| format!("{path}: 需要 true/false"))?),
            ValueKind::Enum(values) => {
                let s = value.as_str().ok_or_else(|| format!("{path}: 需要字符串"))?;
                if !values.contains(&s) {
                    return Err(format!("{path}: {s} 不是合法取值（{:?}）", values));
                }
                toml::Value::String(s.to_string())
            }
        };
        out.push(Change {
            section: section.to_string(),
            key: key.to_string(),
            value: tv,
        });
    }
    out.sort_by(|a, b| a.path().cmp(&b.path()));
    Ok(out)
}

// ---------------------------------------------------------------------------
// Comment-preserving TOML patching
// ---------------------------------------------------------------------------

fn format_value(v: &toml::Value) -> String {
    match v {
        toml::Value::Integer(i) => i.to_string(),
        toml::Value::Float(f) => {
            if f.fract() == 0.0 {
                format!("{f:.1}")
            } else {
                f.to_string()
            }
        }
        toml::Value::Boolean(b) => b.to_string(),
        toml::Value::String(s) => format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\"")),
        other => other.to_string(),
    }
}

/// The trailing ` # comment` of a line, ignoring `#` inside quoted strings.
fn trailing_comment(line: &str) -> &str {
    let bytes = line.as_bytes();
    let mut in_str = false;
    let mut escaped = false;
    for (i, b) in bytes.iter().enumerate() {
        let c = *b as char;
        if escaped {
            escaped = false;
            continue;
        }
        match c {
            '\\' if in_str => escaped = true,
            '"' => in_str = !in_str,
            '#' if !in_str => return &line[i..],
            _ => {}
        }
    }
    ""
}

/// Replace (or insert) `key = value` lines inside their `[section]`, leaving every other byte —
/// comments included — untouched.  A missing section is appended at the end.
pub fn patch_toml(text: &str, changes: &[Change]) -> Result<String, String> {
    let crlf = text.contains("\r\n");
    let newline = if crlf { "\r\n" } else { "\n" };
    let mut lines: Vec<String> = text.split('\n').map(|l| l.trim_end_matches('\r').to_string()).collect();
    if lines.last().is_some_and(|l| l.is_empty()) {
        lines.pop();
    }
    // Section spans: (name, first body line, end-exclusive).
    let mut spans: Vec<(String, usize, usize)> = Vec::new();
    let mut current: Option<(String, usize)> = None;
    for (i, line) in lines.iter().enumerate() {
        let t = line.trim();
        if t.starts_with('[') && t.ends_with(']') && !t.starts_with("[[") {
            let name = t.trim_matches(|c| c == '[' || c == ']').trim().to_string();
            if let Some((prev, start)) = current.take() {
                spans.push((prev, start, i));
            }
            current = Some((name, i + 1));
        }
    }
    if let Some((prev, start)) = current.take() {
        spans.push((prev, start, lines.len()));
    }

    for change in changes {
        let key_variants = [change.key.clone(), change.key.replace('_', "-")];
        let mut replaced = false;
        if let Some((_, start, end)) = spans.iter().find(|(name, _, _)| name == &change.section) {
            let (start, end) = (*start, *end);
            for i in start..end {
                let line = &lines[i];
                let body = line.trim_start();
                for key in &key_variants {
                    let mut rest = body;
                    if rest.starts_with("--") {
                        rest = &rest[2..];
                    }
                    if let Some(after_key) = rest.strip_prefix(key.as_str()) {
                        let after_key = after_key.trim_start();
                        if after_key.starts_with('=') {
                            let indent = &line[..line.len() - body.len()];
                            let comment = trailing_comment(line);
                            let suffix = if comment.is_empty() { String::new() } else { format!(" {comment}") };
                            lines[i] = format!("{indent}{} = {}{suffix}", change.key, format_value(&change.value));
                            replaced = true;
                            break;
                        }
                    }
                }
                if replaced {
                    break;
                }
            }
            if !replaced {
                // Insert at the end of the section (before the next header / end of file).
                lines.insert(end, format!("{} = {}", change.key, format_value(&change.value)));
                for span in spans.iter_mut() {
                    if span.1 > end {
                        span.1 += 1;
                    }
                    if span.2 >= end {
                        span.2 += 1;
                    }
                }
                replaced = true;
            }
        }
        if !replaced {
            lines.push(format!("[{}]", change.section));
            lines.push(format!("{} = {}", change.key, format_value(&change.value)));
            spans.push((change.section.clone(), lines.len(), lines.len()));
        }
    }
    let mut out = lines.join(newline);
    out.push_str(newline);
    Ok(out)
}

// ---------------------------------------------------------------------------
// Config snapshots and the restart state machine
// ---------------------------------------------------------------------------

fn config_path(state: &Arc<AppState>) -> Result<PathBuf, String> {
    state
        .settings
        .config_path
        .clone()
        .ok_or_else(|| "服务器不是用 --config 启动的，没有可修改的配置文件".into())
}

fn hash_text(text: &str) -> String {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut h);
    format!("{:016x}", h.finish())
}

fn load_file_config(text: &str, path: &Path) -> Result<FileConfig, String> {
    let mut cfg: FileConfig = toml::from_str(text).map_err(|e| format!("修改后的配置无法解析: {e}"))?;
    cfg.base_dir = path.parent().map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from("."));
    Ok(cfg)
}

fn engine_config_of(state: &Arc<AppState>, file: &FileConfig) -> EngineConfig {
    let current = state.engine.current_cfg();
    // The server's --parallel N is the engine's --batch N (main.rs does the same at startup).
    let args: Vec<String> = file
        .engine_argv()
        .into_iter()
        .map(|a| if a == "--parallel" { "--batch".to_string() } else { a })
        .collect();
    EngineConfig {
        exe: file.engine_exe().unwrap_or(current.exe),
        args,
        env: file.engine.env.clone(),
        startup_timeout: current.startup_timeout,
        log_path: current.log_path,
        serve_flag: current.serve_flag,
    }
}

fn parallel_of(file: &FileConfig) -> u32 {
    let argv = file.engine_argv();
    let find = |flag: &str| {
        argv.iter()
            .position(|a| a == flag)
            .and_then(|i| argv.get(i + 1))
            .and_then(|v| v.parse::<u32>().ok())
    };
    find("--batch").or_else(|| find("--parallel")).unwrap_or(1).max(1)
}

fn live_of(state: &Arc<AppState>, file: &FileConfig) -> Live {
    let mut live = Live::of(&state.settings);
    let argv = file.engine_argv();
    let ctx = ["--max-context", "--max-ctx"]
        .iter()
        .find_map(|flag| {
            argv.iter()
                .position(|a| a == flag)
                .and_then(|i| argv.get(i + 1))
                .and_then(|v| v.parse::<u32>().ok())
        })
        .unwrap_or(live.ctx);
    live.ctx = ctx;
    live.engine_args = argv.len();
    live.vision_enabled = file.vision.enabled;
    live.vision_exe = file.vision_exe();
    live.mmproj = file.vision_mmproj();
    live.vision_model = file.vision.model.as_ref().map(|p| file.resolve(p));
    live.vision_gpu = file.vision.gpu;
    live.vision_max_tokens = file.vision.max_tokens;
    live.vision_threads = file.vision.threads;
    live
}

fn vision_config_of(live: &Live) -> VisionConfig {
    VisionConfig {
        exe: live.vision_exe.clone().unwrap_or_default(),
        prefix: Vec::new(),
        mmproj: live.mmproj.clone().unwrap_or_default(),
        model: live.vision_model.clone(),
        gpu: live.vision_gpu,
        threads: live.vision_threads,
        max_tokens: live.vision_max_tokens,
        startup_timeout: Duration::from_secs(300),
    }
}

fn check_paths(file: &FileConfig) -> Result<(), String> {
    let argv = file.engine_argv();
    let path_flags = [
        "--pack",
        "--native",
        "--native-dense-gguf",
        "--ple-gguf",
        "--expert-profile",
        "--draft-model",
        "--mtp-draft-vocab",
        "--model",
    ];
    for flag in path_flags {
        if let Some(i) = argv.iter().position(|a| a == flag) {
            if let Some(value) = argv.get(i + 1) {
                if !Path::new(value).exists() {
                    return Err(format!("{flag} 指向的文件不存在: {value}"));
                }
            }
        }
    }
    if let Some(exe) = file.engine_exe() {
        if !exe.is_file() {
            return Err(format!("引擎程序不存在: {}", exe.display()));
        }
    }
    if file.vision.enabled {
        if let Some(mmproj) = file.vision_mmproj() {
            if !mmproj.is_file() {
                return Err(format!("视觉编码器权重不存在: {}", mmproj.display()));
            }
        }
    }
    Ok(())
}

pub fn log_tail(state: &Arc<AppState>, lines: usize) -> Vec<String> {
    let Some(path) = state.engine.log_path() else {
        return Vec::new();
    };
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    let all: Vec<&str> = text.lines().collect();
    let skip = all.len().saturating_sub(lines);
    all[skip..].iter().map(|s| s.to_string()).collect()
}

fn diff_of(before: &str, after: &str) -> Vec<Value> {
    let old: Vec<&str> = before.lines().collect();
    let new: Vec<&str> = after.lines().collect();
    let mut out = Vec::new();
    let n = old.len().max(new.len());
    for i in 0..n {
        let a = old.get(i).copied();
        let b = new.get(i).copied();
        if a != b {
            if let Some(a) = a {
                out.push(json!({"kind": "del", "line": i + 1, "text": a}));
            }
            if let Some(b) = b {
                out.push(json!({"kind": "add", "line": i + 1, "text": b}));
            }
        }
    }
    out
}

fn changes_summary(changes: &[Change]) -> String {
    changes
        .iter()
        .map(|c| format!("{}={}", c.path(), c.display_value()))
        .collect::<Vec<_>>()
        .join(", ")
}

async fn gated_start(state: &Arc<AppState>) -> Result<(), String> {
    let state = Arc::clone(state);
    tokio::time::timeout(Duration::from_secs(300), async move {
        state.engine.load().await.map_err(|e| e.to_string())?;
        state.engine.smoke().await.map_err(|e| e.to_string())
    })
    .await
    .map_err(|_| "引擎启动健康检查超时（300 秒）".to_string())?
}

async fn stop_engine(state: &Arc<AppState>) {
    state.engine.unload().await;
}

/// Apply `changes`, restart the engine and roll back to the previous file when the new
/// configuration does not come up healthy.  The caller holds the operation lock.
pub async fn apply(state: &Arc<AppState>, changes: Vec<Change>, base_hash: Option<&str>) -> Value {
    apply_with_failure_hook(state, changes, base_hash, false, false).await
}

/// `simulate_failure` is a test hook: it skips the real spawn and fails the health gate, so the
/// rollback path (file restore + old-config restart) is exercised for real.
pub async fn apply_with_failure_hook(state: &Arc<AppState>, changes: Vec<Change>, base_hash: Option<&str>, simulate_failure: bool, simulate_rollback_failure: bool) -> Value {
    let started = Instant::now();
    let path = match config_path(state) {
        Ok(p) => p,
        Err(e) => return json!({"ok": false, "error": e}),
    };
    let original = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) => return json!({"ok": false, "error": format!("读取配置失败: {e}")}),
    };
    if let Some(expected) = base_hash {
        if hash_text(&original) != expected {
            return json!({"ok": false, "error": "配置文件在操作前已被改动（base_hash 不匹配）；请重新读取后再修改",
                          "current_hash": hash_text(&original)});
        }
    }
    let patched = match patch_toml(&original, &changes) {
        Ok(t) => t,
        Err(e) => return json!({"ok": false, "error": e}),
    };
    if patched == original {
        return json!({"ok": true, "applied": false, "unchanged": true, "note": "修改后的配置与当前一致，未重启"});
    }
    let file = match load_file_config(&patched, &path) {
        Ok(f) => f,
        Err(e) => return json!({"ok": false, "error": e}),
    };
    if let Err(e) = check_paths(&file) {
        return json!({"ok": false, "error": e});
    }

    let backup_dir = path.parent().unwrap_or_else(|| Path::new(".")).join(".agent-backups");
    let _ = std::fs::create_dir_all(&backup_dir);
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("strata.toml");
    let backup = backup_dir.join(format!("{file_name}.{stamp}.bak"));
    if let Err(e) = std::fs::write(&backup, &original) {
        return json!({"ok": false, "error": format!("备份配置失败: {e}")});
    }
    let last_good = path.with_extension("last-good");
    if !last_good.exists() {
        let _ = std::fs::write(&last_good, &original);
    }
    let temp = path.with_extension("agent-tmp");
    if let Err(e) = std::fs::write(&temp, &patched).and_then(|_| std::fs::rename(&temp, &path)) {
        return json!({"ok": false, "error": format!("写入配置失败: {e}"), "backup": backup.display().to_string()});
    }

    let new_cfg = engine_config_of(state, &file);
    let new_parallel = parallel_of(&file);
    let new_live = live_of(state, &file);
    let old_live = state.live();
    let old_vision = state.vision_snapshot();
    let old_cfg = state.engine.current_cfg();
    let old_parallel = state.engine.parallel();
    let vision_changed = new_live.vision_enabled != old_live.vision_enabled
        || new_live.vision_gpu != old_live.vision_gpu
        || new_live.vision_threads != old_live.vision_threads
        || new_live.mmproj != old_live.mmproj
        || new_live.vision_exe != old_live.vision_exe;

    let diff = diff_of(&original, &patched);
    state.agent.restarting.store(true, std::sync::atomic::Ordering::Relaxed);
    *state.agent.last_report.lock().unwrap_or_else(|e| e.into_inner()) = Some(json!({
        "phase": "restarting", "changes": changes_summary(&changes), "diff": diff,
    }));

    state.engine.reconfigure(new_cfg, new_parallel);
    state.set_live(new_live.clone());
    if vision_changed {
        if new_live.vision_enabled && new_live.mmproj.is_some() && new_live.vision_exe.is_some() {
            state.set_vision(Some(Arc::new(VisionService::new(vision_config_of(&new_live)))));
        } else {
            state.set_vision(None);
        }
    }
    stop_engine(state).await;
    let outcome = if simulate_failure {
        Err("simulated startup failure (test hook)".to_string())
    } else {
        gated_start(state).await
    };
    let mut report = json!({
        "ok": outcome.is_ok(),
        "applied": outcome.is_ok(),
        "rolled_back": false,
        "fatal": false,
        "changes": changes_summary(&changes),
        "diff": diff,
        "config_path": path.display().to_string(),
        "backup": backup.display().to_string(),
        "ms": started.elapsed().as_millis() as u64,
    });
    if let Err(err) = outcome {
        // Roll back: restore the file, the supervisor, the live view and the vision service.
        let log = log_tail(state, 40);
        let _ = std::fs::write(&path, &original);
        state.engine.reconfigure(old_cfg, old_parallel);
        state.set_live(old_live);
        state.set_vision(old_vision);
        stop_engine(state).await;
        let rollback = if simulate_rollback_failure {
            Err("simulated rollback failure (test hook)".to_string())
        } else {
            gated_start(state).await
        };
        report["applied"] = Value::Bool(false);
        report["ok"] = Value::Bool(false);
        report["error"] = json!(err);
        report["engine_log"] = json!(log);
        report["rolled_back"] = Value::Bool(rollback.is_ok());
        report["fatal"] = Value::Bool(rollback.is_err());
        if let Err(e2) = rollback {
            report["rollback_error"] = json!(e2);
        }
        report["ms"] = json!(started.elapsed().as_millis() as u64);
    } else {
        let _ = std::fs::write(&last_good, &patched);
        report["engine"] = json!({
            "state": format!("{:?}", state.engine.state()),
            "parallel": state.engine.parallel(),
            "ctx": state.ctx(),
            "info": state.engine.info(),
        });
    }
    state.agent.restarting.store(false, std::sync::atomic::Ordering::Relaxed);
    *state.agent.last_report.lock().unwrap_or_else(|e| e.into_inner()) = Some(report.clone());
    report
}

/// Restart with the file as it is now; nothing to roll back to.
pub async fn restart(state: &Arc<AppState>) -> Value {
    let started = Instant::now();
    state.agent.restarting.store(true, std::sync::atomic::Ordering::Relaxed);
    stop_engine(state).await;
    let outcome = gated_start(state).await;
    let report = json!({
        "ok": outcome.is_ok(),
        "restarted": outcome.is_ok(),
        "error": outcome.as_ref().err(),
        "engine_log": if outcome.is_err() { json!(log_tail(state, 40)) } else { json!([]) },
        "ms": started.elapsed().as_millis() as u64,
    });
    state.agent.restarting.store(false, std::sync::atomic::Ordering::Relaxed);
    *state.agent.last_report.lock().unwrap_or_else(|e| e.into_inner()) = Some(report.clone());
    report
}

/// Restore the last configuration that started successfully and restart with it.
pub async fn rollback(state: &Arc<AppState>) -> Value {
    let path = match config_path(state) {
        Ok(p) => p,
        Err(e) => return json!({"ok": false, "error": e}),
    };
    // "Roll back" means undoing the last edit, not just any config that once started: the newest
    // timestamped backup is the file as it was *before* the most recent apply.  last-good (the
    // newest config that started successfully) is only the fallback when no backup exists.
    let backup_dir = path.parent().unwrap_or_else(|| Path::new(".")).join(".agent-backups");
    let mut backups: Vec<PathBuf> = std::fs::read_dir(&backup_dir)
        .map(|rd| {
            rd.filter_map(|e| e.ok().map(|x| x.path()))
                .filter(|p| p.extension().is_some_and(|x| x == "bak"))
                .collect()
        })
        .unwrap_or_default();
    backups.sort();
    let restore_from = backups
        .last()
        .cloned()
        .unwrap_or_else(|| path.with_extension("last-good"));
    let text = match std::fs::read_to_string(&restore_from) {
        Ok(t) => t,
        Err(_) => return json!({"ok": false, "error": "没有可回退的配置（备份与 last-good 都不存在）"}),
    };
    let current = std::fs::read_to_string(&path).unwrap_or_default();
    if current == text {
        return json!({"ok": true, "unchanged": true, "note": "当前配置就是 last-good，无需回退"});
    }
    let file = match load_file_config(&text, &path) {
        Ok(f) => f,
        Err(e) => return json!({"ok": false, "error": e}),
    };
    if let Err(e) = std::fs::write(&path, &text) {
        return json!({"ok": false, "error": format!("恢复配置失败: {e}")});
    }
    state.engine.reconfigure(engine_config_of(state, &file), parallel_of(&file));
    let live = live_of(state, &file);
    let vision_changed = live.mmproj != state.live().mmproj || live.vision_enabled != state.live().vision_enabled;
    state.set_live(live.clone());
    if vision_changed {
        if live.vision_enabled && live.mmproj.is_some() && live.vision_exe.is_some() {
            state.set_vision(Some(Arc::new(VisionService::new(vision_config_of(&live)))));
        } else {
            state.set_vision(None);
        }
    }
    state.agent.restarting.store(true, std::sync::atomic::Ordering::Relaxed);
    stop_engine(state).await;
    let outcome = gated_start(state).await;
    let report = json!({
        "ok": outcome.is_ok(),
        "rolled_back": outcome.is_ok(),
        "error": outcome.as_ref().err(),
        "engine_log": if outcome.is_err() { json!(log_tail(state, 40)) } else { json!([]) },
        "restored": restore_from.display().to_string(),
    });
    state.agent.restarting.store(false, std::sync::atomic::Ordering::Relaxed);
    *state.agent.last_report.lock().unwrap_or_else(|e| e.into_inner()) = Some(report.clone());
    report
}

// ---------------------------------------------------------------------------
// Read-only tools
// ---------------------------------------------------------------------------

pub fn current_values(file: &FileConfig) -> BTreeMap<String, toml::Value> {
    let mut out = BTreeMap::new();
    for e in SCHEMA {
        let value = match e.section {
            "engine" => file.engine.args.get(e.key).cloned(),
            "vision" => match e.key {
                "enabled" => Some(toml::Value::Boolean(file.vision.enabled)),
                "gpu" => Some(toml::Value::Boolean(file.vision.gpu)),
                "threads" => Some(toml::Value::Integer(file.vision.threads as i64)),
                _ => None,
            },
            _ => None,
        };
        if let Some(v) = value {
            out.insert(format!("{}.{}", e.section, e.key), v);
        }
    }
    out
}

pub fn read_config(state: &Arc<AppState>) -> Result<(String, String, FileConfig), String> {
    let path = config_path(state)?;
    let text = std::fs::read_to_string(&path).map_err(|e| format!("读取配置失败: {e}"))?;
    let file = load_file_config(&text, &path)?;
    Ok((path.display().to_string(), text, file))
}

pub fn schema_report(state: &Arc<AppState>) -> Value {
    let values = read_config(state).map(|(_, _, f)| current_values(&f)).unwrap_or_default();
    let entries: Vec<Value> = SCHEMA
        .iter()
        .map(|e| {
            let current = values.get(&format!("{}.{}", e.section, e.key));
            schema_value_json(e, current)
        })
        .collect();
    json!({"entries": entries, "config_path": state.settings.config_path})
}

pub fn preview(state: &Arc<AppState>, changes: &[Change]) -> Value {
    let (path, original, _) = match read_config(state) {
        Ok(v) => v,
        Err(e) => return json!({"ok": false, "error": e}),
    };
    let patched = match patch_toml(&original, changes) {
        Ok(t) => t,
        Err(e) => return json!({"ok": false, "error": e}),
    };
    let file = match load_file_config(&patched, Path::new(&path)) {
        Ok(f) => f,
        Err(e) => return json!({"ok": false, "error": e}),
    };
    let paths_ok = check_paths(&file).err();
    json!({
        "ok": paths_ok.is_none(),
        "error": paths_ok,
        "changes": changes_summary(changes),
        "diff": diff_of(&original, &patched),
        "restart_required": true,
        "config_path": path,
        "parallel": parallel_of(&file),
        "ctx": live_of(state, &file).ctx,
        "engine_argv": file.engine_argv(),
        "note": "preview 不写文件、不重启；apply 才会执行",
    })
}

// ---------------------------------------------------------------------------
// Benchmark
// ---------------------------------------------------------------------------

pub async fn benchmark(state: &Arc<AppState>, prompt: Option<&str>, max_tokens: u32, runs: u32) -> Value {
    let prompt = prompt.unwrap_or("用 Python 写一个快速排序函数，并解释它的平均复杂度。");
    let mut results = Vec::new();
    for i in 0..runs {
        let body = json!({
            "model": state.settings.model_name,
            "messages": [{"role": "user", "content": prompt}],
            "max_tokens": max_tokens,
            "temperature": 0.7,
            "stream": false,
            "reasoning_effort": "off",
        });
        let request: crate::api::ChatRequest = match serde_json::from_value(body) {
            Ok(r) => r,
            Err(e) => return json!({"ok": false, "error": format!("构造 benchmark 请求失败: {e}")}),
        };
        let started = Instant::now();
        let response = crate::routes::run_chat_for_agent(Arc::clone(state), request).await;
        let wall = started.elapsed().as_secs_f64();
        let (parts, body) = response.into_parts();
        let bytes = match axum::body::to_bytes(body, 64 * 1024 * 1024).await {
            Ok(b) => b,
            Err(e) => return json!({"ok": false, "error": format!("读取响应失败: {e}")}),
        };
        let value: Value = match serde_json::from_slice(&bytes) {
            Ok(v) => v,
            Err(e) => return json!({"ok": false, "error": format!("解析响应失败: {e}")}),
        };
        if !parts.status.is_success() {
            return json!({"ok": false, "error": format!("benchmark 请求失败: {}", value), "run": i + 1});
        }
        let id = value.get("id").and_then(|v| v.as_str()).unwrap_or_default().to_string();
        let record = {
            let log = state.requests.lock().await;
            log.iter().find(|r| r.id == id).map(|r| {
                json!({
                    "prompt_ms": r.prompt_ms,
                    "decode_ms": r.decode_ms,
                    "decode_tok_s": r.tok_s,
                    "reused": r.cached_tokens,
                    "finish": r.finish,
                })
            })
        };
        results.push(json!({
            "run": i + 1,
            "wall_s": wall,
            "id": id,
            "usage": value.get("usage"),
            "record": record,
        }));
    }
    let rates: Vec<f64> = results
        .iter()
        .filter_map(|r| r.get("record").and_then(|rec| rec.get("decode_tok_s")).and_then(|v| v.as_f64()))
        .collect();
    let mean = if rates.is_empty() { 0.0 } else { rates.iter().sum::<f64>() / rates.len() as f64 };
    json!({
        "ok": true,
        "prompt": prompt,
        "max_tokens": max_tokens,
        "runs": results,
        "mean_decode_tok_s": mean,
        "note": "reasoning_effort=off；同一配置下多次结果取均值，用于调参前后对比",
    })
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"# header comment
[server]
port = 8080

[engine]
spec = 8   # the draft window
kv = "int8"
expert_cache = "auto"

[vision]
enabled = true
"#;

    #[test]
    fn patch_replaces_values_and_keeps_comments() {
        let changes = parse_changes(&serde_json::from_value(json!({"engine.spec": 6, "engine.kv": "fp16"})).unwrap()).unwrap();
        let out = patch_toml(SAMPLE, &changes).unwrap();
        assert!(out.contains("spec = 6 # the draft window") || out.contains("spec = 6  # the draft window"), "{out}");
        assert!(out.contains("kv = \"fp16\""), "{out}");
        assert!(out.contains("# header comment"), "{out}");
        assert!(out.contains("expert_cache = \"auto\""), "{out}");
        assert!(out.contains("[vision]"), "{out}");
    }

    #[test]
    fn patch_inserts_missing_keys_and_sections() {
        let changes = parse_changes(&serde_json::from_value(json!({"engine.draft_conf": 0.5, "vision.threads": 4})).unwrap()).unwrap();
        let out = patch_toml(SAMPLE, &changes).unwrap();
        assert!(out.contains("draft_conf = 0.5"), "{out}");
        assert!(out.contains("threads = 4"), "{out}");
        let file: FileConfig = toml::from_str(&out).unwrap();
        assert_eq!(file.engine.args["draft_conf"], toml::Value::Float(0.5));
        assert_eq!(file.vision.threads, 4);
    }

    #[test]
    fn patch_appends_a_missing_section() {
        let changes = vec![Change {
            section: "vision".into(),
            key: "gpu".into(),
            value: toml::Value::Boolean(true),
        }];
        let out = patch_toml("[engine]\nspec = 8\n", &changes).unwrap();
        assert!(out.contains("[vision]"), "{out}");
        assert!(out.contains("gpu = true"), "{out}");
    }

    #[test]
    fn validation_rejects_unknown_and_out_of_range() {
        assert!(parse_changes(&serde_json::from_value(json!({"server.port": 9000})).unwrap()).is_err());
        assert!(parse_changes(&serde_json::from_value(json!({"engine.spec": 1})).unwrap()).is_err());
        assert!(parse_changes(&serde_json::from_value(json!({"engine.kv": "q4_0"})).unwrap()).is_err());
        assert!(parse_changes(&serde_json::from_value(json!({"engine.parallel": 2, "engine.expert_cache": "auto"})).unwrap()).is_ok());
    }

    #[test]
    fn trailing_comment_ignores_hashes_in_strings() {
        assert_eq!(trailing_comment("kv = \"int8\" # comment"), "# comment");
        assert_eq!(trailing_comment("name = \"a#b\""), "");
        assert_eq!(trailing_comment("spec = 8"), "");
    }

    #[test]
    fn parallel_reads_batch_flag() {
        let file: FileConfig = toml::from_str("[engine]\nparallel = 2\n").unwrap();
        assert_eq!(parallel_of(&file), 2);
        let file: FileConfig = toml::from_str("[engine]\nspec = 8\n").unwrap();
        assert_eq!(parallel_of(&file), 1);
    }
}
