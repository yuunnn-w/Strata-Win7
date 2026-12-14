//! Tuning tools: a schema of safe engine knobs, a comment-preserving TOML patcher, a
//! restart-with-rollback state machine and a small benchmark runner.
//!
//! Every tool is implemented here, in the server process: the page and any other local client
//! only call the HTTP endpoints.  The whitelist never includes host/port/keys, model paths or
//! executable paths, so an agent can tune performance but cannot move the model or open the
//! server up.  A new configuration is checked (READY + one token) before it is written, so the
//! file on disk is always one that started; a failed attempt restarts the previous configuration.
//! The web process itself never goes down with the engine.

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
    /// One-line summary for prompts; the full explanation stays in `zh`.
    pub brief: &'static str,
    pub zh: &'static str,
    pub en: &'static str,
    pub note: Option<&'static str>,
}

pub static SCHEMA: &[SchemaEntry] = &[
    SchemaEntry {
        section: "engine", key: "spec", brief: "投机验证窗口（越大越占显存）",
        kind: ValueKind::Int { min: 2, max: 16 },
        unit: Some("token"), default: Some("8"),
        zh: "投机解码窗口：每轮最多起验证的草稿 token 数。native pack 至少为 2；DFlash2 实测最佳为 8。窗口越大验证缓冲越占显存。",
        en: "Speculative window: draft tokens verified per round (>=2 for native packs; 8 measured best with DFlash2; larger windows cost VRAM).",
        note: Some("调大后若显存不足，重启会失败并自动回退。"),
    },
    SchemaEntry {
        section: "engine", key: "draft_conf", brief: "DFlash2 草稿置信度阈值",
        kind: ValueKind::Float { min: 0.05, max: 1.0 },
        unit: None, default: Some("0.35"),
        zh: "DFlash2 草稿置信度阈值：越低草稿越激进、接受率波动大；越高越保守。实测 0.35 综合最好。",
        en: "DFlash2 draft confidence threshold: lower is more aggressive, higher more conservative; 0.35 measured best.",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "draft", brief: "投机类型（dflash2 或 auto）",
        kind: ValueKind::Enum(&["dflash2", "auto"]),
        unit: None, default: Some("dflash2"),
        zh: "投机解码类型。dflash2 使用独立草稿模型（需要 draft_model 与 mtp_draft_vocab 文件）；auto 在没有草稿模型时回退到 prompt lookup。",
        en: "Drafting kind: dflash2 uses the draft model (needs draft_model and mtp_draft_vocab); auto falls back to prompt lookup.",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "parallel", brief: "并发槽位数（单流为 1）",
        kind: ValueKind::Int { min: 1, max: 4 },
        unit: Some("槽"), default: Some("1"),
        zh: "并发槽位数（引擎 --batch N）。每个槽都要一份会话显存，还会摊薄专家缓存；本项目四档配置均为单流（1）。",
        en: "Concurrent slots (engine --batch N): each slot costs session VRAM and dilutes the expert cache; all four shipped profiles use 1.",
        note: Some("大于 1 会降低单请求速度；大于 2 未实测。"),
    },
    SchemaEntry {
        section: "engine", key: "kv", brief: "KV cache 精度",
        kind: ValueKind::Enum(&["int8", "fp16"]),
        unit: None, default: Some("int8"),
        zh: "KV cache 精度。int8 对精度影响极小且省一半显存；fp16 最精确但显存翻倍。",
        en: "KV cache precision: int8 is near-lossless and halves VRAM; fp16 is exact but twice as large.",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "kv_resident", brief: "每层驻留显存的 KV 位置数",
        kind: ValueKind::Int { min: 0, max: 1048576 },
        unit: Some("位置/层"), default: Some("32768"),
        zh: "每层驻留在显存里的 KV 位置数，其余放内存。0 表示全部驻留显存。长上下文任务调大可降低换入换出开销，但占显存。",
        en: "KV positions per layer kept in VRAM (the rest stays in RAM; 0 = all resident). Larger values cut swapping for long contexts but cost VRAM.",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "max_context", brief: "上下文窗口（token）",
        kind: ValueKind::Int { min: 4096, max: 1048576 },
        unit: Some("token"), default: Some("262144"),
        zh: "上下文窗口大小。KV 与部分验证缓冲随之增长；交付档位 16 GB 为 512K，其余为 256K；超过 512K 未在本项目实测过。",
        en: "Context window: KV and some verify buffers scale with it; the shipped 16 GB profile uses 512K and the others 256K; beyond 512K is untested here.",
        note: Some("长上下文 Agent 任务的显存预算主要看它、kv 与 kv_resident。"),
    },
    SchemaEntry {
        section: "engine", key: "expert_cache", brief: "VRAM 专家槽数（auto 或整数）",
        kind: ValueKind::IntAuto { min: 0, max: 10240 },
        unit: Some("专家槽"), default: Some("auto"),
        zh: "驻留显存的专家槽数（共 10240 个专家）。auto 按剩余显存自动决定；命中率高时解码显著更快。",
        en: "Expert slots resident in VRAM (of 10240 experts): auto sizes to free VRAM; a high hit rate is the main decode-speed factor.",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "prefill", brief: "预填充分块（auto 或整数）",
        kind: ValueKind::IntAuto { min: 512, max: 16384 },
        unit: Some("token"), default: Some("auto"),
        zh: "预填充分块大小。大块吞吐高但显存峰值大；auto 由引擎选择。",
        en: "Prefill chunk size: bigger chunks mean more throughput and more peak VRAM; auto lets the engine choose.",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "ple_io", brief: "PLE 表读取方式（direct 不占内存）",
        kind: ValueKind::Enum(&["direct", "mmap"]),
        unit: None, default: Some("direct"),
        zh: "PLE 表读取方式。direct 直接从硬盘读、不占内存；mmap 会把表映射进内存（本表 21.76 GB）。",
        en: "PLE table I/O: direct reads from disk and uses no RAM; mmap maps the 21.76 GB table into memory.",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "vram_reserve_mib", brief: "为系统预留的显存",
        kind: ValueKind::Int { min: 0, max: 8192 },
        unit: Some("MiB"), default: Some("700"),
        zh: "启动时为系统与其他程序预留的显存。自动专家缓存会相应缩小；遇到显存不足可先调大它。",
        en: "VRAM kept free for the system and other programs; the automatic expert cache shrinks accordingly. Raise it first when tight.",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "conversation_cache_mib", brief: "多会话 KV 缓存预算（主机内存）",
        kind: ValueKind::Int { min: 0, max: 65536 },
        unit: Some("MiB"), default: Some("4096"),
        zh: "多会话 KV 缓存预算（主机内存）。0 表示只保留上一轮对话；多个 Agent 会话交替时调大可避免重读提示词。",
        en: "RAM budget for keeping several conversations' KV: 0 keeps only the last turn; raise it when agents take turns so prompts are not re-read.",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "prompt_cache", brief: "保留的对话检查点份数",
        kind: ValueKind::Int { min: 0, max: 64 },
        unit: Some("份"), default: Some("6"),
        zh: "保留的对话检查点份数（每份约百余 MiB 内存），影响重复前缀的复用率。",
        en: "Conversation checkpoints kept in RAM (~100+ MiB each): more of them means better prefix reuse.",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "vision", brief: "引擎接受图片输入",
        kind: ValueKind::Bool,
        unit: None, default: Some("true"),
        zh: "引擎接受图片输入（--vision 无参开关）。关闭后图片请求会被拒绝。",
        en: "Lets the engine accept image input (the bare --vision flag); off rejects picture requests.",
        note: None,
    },
    SchemaEntry {
        section: "vision", key: "enabled", brief: "启用图片编码器（strata-vision）",
        kind: ValueKind::Bool,
        unit: None, default: Some("true"),
        zh: "启用 strata-vision 图片编码器（mmproj）。与 engine.vision 同时开启时图片功能才完整。",
        en: "Runs the strata-vision image encoder (mmproj); both this and engine.vision are needed for pictures.",
        note: None,
    },
    SchemaEntry {
        section: "vision", key: "gpu", brief: "图片编码器用 GPU",
        kind: ValueKind::Bool,
        unit: None, default: Some("false"),
        zh: "图片编码器使用 GPU（默认 CPU，不占显存）。开启后编码更快，但 mmproj 会占用约 1 GB 显存。",
        en: "Runs the image encoder on the GPU instead of the CPU: faster, but the mmproj takes about 1 GB of VRAM.",
        note: None,
    },
    SchemaEntry {
        section: "vision", key: "threads", brief: "CPU 图片编码线程数",
        kind: ValueKind::Int { min: 1, max: 64 },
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
        ValueKind::Int { min, max } => json!({"type": "integer", "minimum": min, "maximum": max}),
        // JSON Schema has no "integer or auto": the union says it exactly, and `minimum`/`maximum`
        // stay next to it so a prompt can print one range.
        ValueKind::IntAuto { min, max } => json!({
            "type": ["integer", "string"],
            "minimum": min,
            "maximum": max,
            "anyOf": [
                {"type": "integer", "minimum": min, "maximum": max},
                {"type": "string", "enum": ["auto"]},
            ],
        }),
        ValueKind::Float { min, max } => json!({"type": "number", "minimum": min, "maximum": max}),
        ValueKind::Bool => json!({"type": "boolean"}),
        ValueKind::Enum(values) => json!({"type": "string", "enum": values}),
    };
    json!({
        "path": format!("{}.{}", e.section, e.key),
        "section": e.section,
        "key": e.key,
        "kind": kind,
        "unit": e.unit,
        "default": schema_default(e),
        "brief": e.brief,
        "zh": e.zh,
        "en": e.en,
        "note": e.note,
        "current": current,
    })
}

/// The default as a JSON value of the entry's own type: `"8"` as `8`, `"false"` as `false`, so a
/// model that copies the value into a change passes validation instead of failing on a string.
fn schema_default(e: &SchemaEntry) -> Value {
    let Some(raw) = e.default else {
        return Value::Null;
    };
    match e.kind {
        ValueKind::Int { .. } | ValueKind::IntAuto { .. } => raw
            .parse::<i64>()
            .map(|i| json!(i))
            .unwrap_or_else(|_| json!(raw)),
        ValueKind::Float { .. } => raw
            .parse::<f64>()
            .map(|f| json!(f))
            .unwrap_or_else(|_| json!(raw)),
        ValueKind::Bool => json!(raw.eq_ignore_ascii_case("true")),
        ValueKind::Enum(_) => json!(raw),
    }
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

/// Parse and validate the `{set: {"engine.spec": 6, ...}}` body of a tool call (the older shape,
/// kept for one release; `changes: [{path, value}]` is the generated schema and wins when both
/// are present).
pub fn parse_changes(set: &Map<String, Value>) -> Result<Vec<Change>, String> {
    if set.is_empty() {
        return Err("set 为空：至少给出一个要修改的配置项；可调项见 get_config_schema".into());
    }
    let mut out = Vec::new();
    for (path, value) in set {
        out.push(change_of(path, value)?);
    }
    out.sort_by(|a, b| a.path().cmp(&b.path()));
    Ok(out)
}

/// Parse the body of a tool call: `changes` (`[{path, value}]`, or a `{path: value}` map / a JSON
/// string holding either) first, then the older `set` map.
pub fn parse_request(changes: Option<&Value>, set: Option<&Map<String, Value>>) -> Result<Vec<Change>, String> {
    if let Some(changes) = changes.filter(|v| !v.is_null()) {
        return parse_change_list(changes);
    }
    if let Some(set) = set {
        return parse_changes(set);
    }
    Err("changes 为空：至少给出一个要修改的配置项；可调项见 get_config_schema".into())
}

/// `[{path, value}]`; a `{path: value}` map and a JSON string of either are accepted too, because
/// small models sometimes double-encode the argument.
pub fn parse_change_list(value: &Value) -> Result<Vec<Change>, String> {
    match value {
        Value::String(text) => {
            let parsed: Value = serde_json::from_str(text)
                .map_err(|e| format!("changes 不是合法 JSON（{e}）；格式为 [{{\"path\": \"engine.spec\", \"value\": 6}}]"))?;
            parse_change_list(&parsed)
        }
        Value::Array(items) => {
            if items.is_empty() {
                return Err("changes 为空：至少给出一个要修改的配置项；可调项见 get_config_schema".into());
            }
            let mut out = Vec::new();
            for item in items {
                let path = item
                    .get("path")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "changes 里的每一项都要有字符串 path；格式为 {\"path\": \"engine.spec\", \"value\": 6}".to_string())?;
                let value = item.get("value").ok_or_else(|| format!("{path}: 缺少 value"))?;
                out.push(change_of(path, value)?);
            }
            out.sort_by(|a, b| a.path().cmp(&b.path()));
            Ok(out)
        }
        Value::Object(map) => {
            if map.is_empty() {
                return Err("changes 为空：至少给出一个要修改的配置项；可调项见 get_config_schema".into());
            }
            // A lone `{"path": ..., "value": ...}` (the array's item, unwrapped) is one change.
            if map.get("path").is_some_and(Value::is_string) && map.contains_key("value") {
                return parse_change_list(&Value::Array(vec![value.clone()]));
            }
            let mut out = Vec::new();
            for (path, value) in map {
                out.push(change_of(path, value)?);
            }
            out.sort_by(|a, b| a.path().cmp(&b.path()));
            Ok(out)
        }
        _ => Err("changes 需要数组：[{\"path\": \"engine.spec\", \"value\": 6}]；可调项见 get_config_schema".into()),
    }
}

/// One `path`/`value` pair, checked against its schema entry.
fn change_of(path: &str, value: &Value) -> Result<Change, String> {
    let (section, key) = path
        .split_once('.')
        .ok_or_else(|| format!("{path}: 期望 section.key（例如 engine.spec），收到 {path}；可调项见 get_config_schema"))?;
    let e = entry(section, key)
        .ok_or_else(|| format!("{path}: 不在可调范围内；可调项见 get_config_schema"))?;
    let got = |expected: &str| format!("{path}: 期望 {expected}，收到 {}；可调项见 get_config_schema", show_value(value));
    let tv = match e.kind {
        ValueKind::Int { min, max } => {
            let i = value.as_i64().ok_or_else(|| got(&format!("整数 {min}..={max}")))?;
            if i < min || i > max {
                return Err(got(&format!("整数 {min}..={max}")));
            }
            toml::Value::Integer(i)
        }
        ValueKind::IntAuto { min, max } => {
            if value.as_str() == Some("auto") {
                toml::Value::String("auto".into())
            } else {
                let i = value
                    .as_i64()
                    .ok_or_else(|| got(&format!("整数 {min}..={max} 或 \"auto\"")))?;
                if i < min || i > max {
                    return Err(got(&format!("整数 {min}..={max} 或 \"auto\"")));
                }
                toml::Value::Integer(i)
            }
        }
        ValueKind::Float { min, max } => {
            let f = value.as_f64().ok_or_else(|| got(&format!("数值 {min}..={max}")))?;
            if !f.is_finite() || f < min || f > max {
                return Err(got(&format!("数值 {min}..={max}")));
            }
            toml::Value::Float(f)
        }
        ValueKind::Bool => toml::Value::Boolean(value.as_bool().ok_or_else(|| got("true/false"))?),
        ValueKind::Enum(values) => {
            let s = value.as_str().ok_or_else(|| got(&enum_expected(values)))?;
            if !values.contains(&s) {
                return Err(got(&enum_expected(values)));
            }
            toml::Value::String(s.to_string())
        }
    };
    Ok(Change {
        section: section.to_string(),
        key: key.to_string(),
        value: tv,
    })
}

fn enum_expected(values: &[&str]) -> String {
    values.iter().map(|v| format!("\"{v}\"")).collect::<Vec<_>>().join("|")
}

fn show_value(value: &Value) -> String {
    match value {
        Value::String(s) => format!("\"{s}\""),
        Value::Null => "null".into(),
        other => {
            let text = other.to_string();
            if text.len() > 60 {
                let mut end = 60;
                while end > 0 && !text.is_char_boundary(end) {
                    end -= 1;
                }
                format!("{}…", &text[..end])
            } else {
                text
            }
        }
    }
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

/// The line without its trailing comment (the comment is re-appended when a value is replaced).
fn code_of(line: &str) -> &str {
    let comment = trailing_comment(line);
    &line[..line.len() - comment.len()]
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
    // Section spans: (name, first body line, end-exclusive). A `# note` after the header is allowed.
    let mut spans: Vec<(String, usize, usize)> = Vec::new();
    let mut current: Option<(String, usize)> = None;
    for (i, line) in lines.iter().enumerate() {
        let t = code_of(line).trim();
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
                    if let Some(after_key) = body.strip_prefix(key.as_str()) {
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

pub fn hash_text(text: &str) -> String {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut h);
    format!("{:016x}", h.finish())
}

/// `expected_hash` is optional, but when the client sends one the file must still have it.
fn stale_hash(expected: Option<&str>, current: &str) -> bool {
    expected.is_some_and(|e| e != current)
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

/// The last `lines` lines of the engine log.  Only the tail 256 KB is read, off the async
/// executor: a log that grew to gigabytes must not stall the HTTP runtime or the page.
pub async fn log_tail(state: &Arc<AppState>, lines: usize) -> Vec<String> {
    let Some(path) = state.engine.log_path() else {
        return Vec::new();
    };
    let lines = lines.clamp(1, 500);
    tokio::task::spawn_blocking(move || read_tail(&path, lines))
        .await
        .unwrap_or_default()
}

fn read_tail(path: &Path, lines: usize) -> Vec<String> {
    use std::io::{Read, Seek, SeekFrom};
    const TAIL: u64 = 256 * 1024;
    let Ok(mut file) = std::fs::File::open(path) else {
        return Vec::new();
    };
    let len = file.metadata().map(|m| m.len()).unwrap_or(0);
    let start = len.saturating_sub(TAIL);
    if file.seek(SeekFrom::Start(start)).is_err() {
        return Vec::new();
    }
    let mut buf = Vec::with_capacity((len - start) as usize);
    if file.read_to_end(&mut buf).is_err() {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(&buf);
    let mut all: Vec<&str> = text.lines().collect();
    if start > 0 && !all.is_empty() {
        all.remove(0); // the first line is probably cut in half
    }
    let skip = all.len().saturating_sub(lines);
    all[skip..].iter().map(|s| s.to_string()).collect()
}

/// The changed lines only: the common prefix and suffix are dropped first, so inserting one line
/// does not mark every later line as replaced.
fn diff_of(before: &str, after: &str) -> Vec<Value> {
    let old: Vec<&str> = before.lines().collect();
    let new: Vec<&str> = after.lines().collect();
    let mut pre = 0;
    while pre < old.len() && pre < new.len() && old[pre] == new[pre] {
        pre += 1;
    }
    let mut suf = 0;
    while suf < old.len() - pre && suf < new.len() - pre && old[old.len() - 1 - suf] == new[new.len() - 1 - suf] {
        suf += 1;
    }
    let mut out = Vec::new();
    for (i, line) in old[pre..old.len() - suf].iter().enumerate() {
        out.push(json!({"kind": "del", "line": pre + i + 1, "text": line}));
    }
    for (i, line) in new[pre..new.len() - suf].iter().enumerate() {
        out.push(json!({"kind": "add", "line": pre + i + 1, "text": line}));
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

/// `unload` waits for the inner lock, which a long generation may hold: bound the wait so a
/// tuning tool cannot sit silent for ten minutes.
async fn stop_engine(state: &Arc<AppState>) -> Result<(), String> {
    tokio::time::timeout(Duration::from_secs(60), state.engine.unload())
        .await
        .map_err(|_| "引擎停止超时（60 秒），可能仍在结束一次长生成".to_string())
}

/// Test hooks (`simulate_failure`/`simulate_rollback_failure`) are only read when this is set;
/// otherwise any local client could park the engine for ten minutes through the real endpoint.
fn test_hooks_enabled() -> bool {
    std::env::var("STRATA_AGENT_TEST_HOOKS").map(|v| v == "1").unwrap_or(false)
}

/// Write `text` beside `path`, then rename it over the old file: a crash leaves either the old
/// file or the new one, never half of each.
fn write_atomic(path: &Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    let temp = path.with_extension("agent-tmp");
    {
        let mut file = std::fs::File::create(&temp)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
    }
    std::fs::rename(&temp, path)
}

fn backup_dir_of(path: &Path) -> PathBuf {
    path.parent().unwrap_or_else(|| Path::new(".")).join(".agent-backups")
}

fn backup_stamp() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

/// Newest first by name (the name holds milliseconds, so lexical order is chronological).
fn backups(dir: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|rd| {
            rd.filter_map(|e| e.ok().map(|x| x.path()))
                .filter(|p| p.extension().is_some_and(|x| x == "bak"))
                .collect()
        })
        .unwrap_or_default();
    out.sort();
    out
}

fn prune_backups(dir: &Path, keep: usize) {
    let files = backups(dir);
    let excess = files.len().saturating_sub(keep);
    for path in files.into_iter().take(excess) {
        let _ = std::fs::remove_file(path);
    }
}

/// Publishes `stopping`/`starting`/`rolling_back` for `/api/agent/last_report` while the engine is
/// not serving, and clears `restarting` when the operation ends — including on panic or cancel.
struct PhaseGuard {
    state: Arc<AppState>,
    extra: Value,
}

impl PhaseGuard {
    fn new(state: &Arc<AppState>, phase: &str, extra: Value) -> Self {
        let guard = Self {
            state: Arc::clone(state),
            extra,
        };
        guard.set_phase(phase);
        guard
    }

    fn set_phase(&self, phase: &str) {
        self.state.set_agent_phase(phase, self.extra.clone());
    }
}

impl Drop for PhaseGuard {
    fn drop(&mut self) {
        self.state.set_restarting(false);
    }
}

fn vision_differs(a: &Live, b: &Live) -> bool {
    a.vision_enabled != b.vision_enabled
        || a.vision_gpu != b.vision_gpu
        || a.vision_threads != b.vision_threads
        || a.mmproj != b.mmproj
        || a.vision_exe != b.vision_exe
}

fn apply_vision(state: &Arc<AppState>, live: &Live) {
    if live.vision_enabled && live.mmproj.is_some() && live.vision_exe.is_some() {
        state.set_vision(Some(Arc::new(VisionService::new(vision_config_of(live)))));
    } else {
        state.set_vision(None);
    }
}

/// Put the previous supervisor, live view and vision service back and start the engine with them.
/// The configuration file is not touched: it only changes after a healthy start.
async fn restore_runtime(
    state: &Arc<AppState>,
    old_cfg: EngineConfig,
    old_parallel: u32,
    old_live: Live,
    old_vision: Option<Arc<VisionService>>,
    phase: &PhaseGuard,
    simulate_failure: bool,
) -> Result<(), String> {
    phase.set_phase("rolling_back");
    state.engine.reconfigure(old_cfg, old_parallel);
    state.set_live(old_live);
    state.set_vision(old_vision);
    if let Err(e) = stop_engine(state).await {
        tracing::warn!(%e, "tuning tool: the engine did not stop before the rollback");
    }
    if simulate_failure {
        return Err("simulated rollback failure (test hook)".into());
    }
    gated_start(state).await
}

/// Apply `changes`, restart the engine and roll back to the previous configuration when the new
/// one does not come up healthy.  The file is written only after the health gate passes, so a
/// crash at any point leaves the disk on a configuration that once started.
pub async fn apply(state: &Arc<AppState>, changes: Vec<Change>, expected_hash: Option<&str>) -> Value {
    apply_with_hooks(state, changes, expected_hash, false, false).await
}

pub async fn apply_with_hooks(
    state: &Arc<AppState>,
    changes: Vec<Change>,
    expected_hash: Option<&str>,
    simulate_failure: bool,
    simulate_rollback_failure: bool,
) -> Value {
    let started = Instant::now();
    let path = match config_path(state) {
        Ok(p) => p,
        Err(e) => return json!({"ok": false, "code": "no_config", "error": e}),
    };
    let original = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) => return json!({"ok": false, "code": "io", "error": format!("读取配置失败: {e}")}),
    };
    let current_hash = hash_text(&original);
    if stale_hash(expected_hash, &current_hash) {
        return json!({
            "ok": false,
            "code": "stale_config",
            "error": format!("配置文件已被改动（期望 hash {}，当前 {current_hash}）；请重新读取后再修改", expected_hash.unwrap_or_default()),
            "current_hash": current_hash,
        });
    }
    let patched = match patch_toml(&original, &changes) {
        Ok(t) => t,
        Err(e) => return json!({"ok": false, "code": "invalid_config", "error": e}),
    };
    let old_file = match load_file_config(&original, &path) {
        Ok(f) => f,
        Err(e) => return json!({"ok": false, "code": "invalid_config", "error": e}),
    };
    let new_file = match load_file_config(&patched, &path) {
        Ok(f) => f,
        Err(e) => return json!({"ok": false, "code": "invalid_config", "error": e}),
    };
    // Compare the effective values, not the text: a trailing-newline difference must not restart.
    if current_values(&old_file) == current_values(&new_file) {
        return json!({
            "ok": true, "applied": false, "unchanged": true, "phase": "done", "restarting": false,
            "changes": changes_summary(&changes),
            "note": "修改后的配置与当前一致，未重启",
        });
    }
    if let Err(e) = check_paths(&new_file) {
        return json!({"ok": false, "code": "invalid_config", "error": e});
    }

    let (simulate_failure, simulate_rollback_failure) = if test_hooks_enabled() {
        (simulate_failure, simulate_rollback_failure)
    } else {
        (false, false)
    };
    let last_good = path.with_extension("last-good");
    let backup_dir = backup_dir_of(&path);
    let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("strata.toml").to_string();
    let diff = diff_of(&original, &patched);
    let summary = changes_summary(&changes);

    let old_live = state.live();
    let old_vision = state.vision_snapshot();
    let old_cfg = state.engine.current_cfg();
    let old_parallel = state.engine.parallel();
    let new_live = live_of(state, &new_file);
    let vision_changed = vision_differs(&new_live, &old_live);

    let phase = PhaseGuard::new(
        state,
        "stopping",
        json!({
            "changes": summary.clone(),
            "diff": diff,
            "config_path": path.display().to_string(),
            "ms": started.elapsed().as_millis() as u64,
        }),
    );
    // From here on the running engine is the new configuration; the file still holds the old one.
    state.engine.reconfigure(engine_config_of(state, &new_file), parallel_of(&new_file));
    state.set_live(new_live.clone());
    if vision_changed {
        apply_vision(state, &new_live);
    }
    let outcome = match stop_engine(state).await {
        Err(e) => Err(e),
        Ok(()) => {
            phase.set_phase("starting");
            if simulate_failure {
                Err("simulated startup failure (test hook)".to_string())
            } else {
                gated_start(state).await
            }
        }
    };

    let mut ok = outcome.is_ok();
    let mut error = outcome.err();
    let mut backup: Option<PathBuf> = None;
    if ok {
        // Healthy: keep the old file as a backup, write the new one atomically, then update last-good.
        let saved = std::fs::create_dir_all(&backup_dir)
            .map_err(|e| format!("创建备份目录失败: {e}"))
            .and_then(|_| {
                let candidate = backup_dir.join(format!("{file_name}.{}.bak", backup_stamp()));
                write_atomic(&candidate, &original).map(|_| candidate).map_err(|e| format!("备份配置失败: {e}"))
            })
            .and_then(|candidate| match write_atomic(&path, &patched) {
                Ok(()) => Ok(candidate),
                Err(e) => {
                    let _ = std::fs::remove_file(&candidate);
                    Err(format!("写入配置失败: {e}"))
                }
            });
        match saved {
            Ok(candidate) => {
                backup = Some(candidate);
                prune_backups(&backup_dir, 20);
                if let Err(e) = write_atomic(&last_good, &patched) {
                    tracing::warn!(%e, "tuning tool: could not update the last-good config");
                }
            }
            Err(e) => {
                ok = false;
                error = Some(e);
            }
        }
    }

    let disk_hash = hash_text(if ok { &patched } else { &original });
    let mut report = json!({
        "ok": ok,
        "applied": ok,
        "rolled_back": false,
        "fatal": false,
        "phase": "done",
        "restarting": false,
        "changes": summary,
        "diff": diff_of(&original, &patched),
        "config_path": path.display().to_string(),
        "backup": backup.as_ref().map(|b| b.display().to_string()),
        "hash": disk_hash,
        "ms": started.elapsed().as_millis() as u64,
    });
    if !ok {
        let log = log_tail(state, 40).await;
        let rollback = restore_runtime(
            state,
            old_cfg,
            old_parallel,
            old_live,
            old_vision,
            &phase,
            simulate_rollback_failure,
        )
        .await;
        report["ok"] = json!(false);
        report["applied"] = json!(false);
        report["error"] = json!(error);
        report["engine_log"] = json!(log);
        report["rolled_back"] = json!(rollback.is_ok());
        report["fatal"] = json!(rollback.is_err());
        report["disk"] = json!("unchanged");
        if let Err(e) = rollback {
            report["rollback_error"] = json!(e);
        }
        report["ms"] = json!(started.elapsed().as_millis() as u64);
    } else {
        report["engine"] = json!({
            "state": format!("{:?}", state.engine.state()),
            "parallel": state.engine.parallel(),
            "ctx": state.ctx(),
            "info": state.engine.info(),
        });
    }
    report
}

/// Restart the engine, re-reading the config file first (so an externally repaired file takes
/// effect).  The file is not rolled back on failure: the running supervisor keeps its config.
pub async fn restart(state: &Arc<AppState>) -> Value {
    let started = Instant::now();
    if let Ok((path, _, file)) = read_config(state) {
        if let Err(e) = check_paths(&file) {
            return json!({"ok": false, "restarted": false, "phase": "done", "restarting": false, "error": e});
        }
        state.engine.reconfigure(engine_config_of(state, &file), parallel_of(&file));
        let live = live_of(state, &file);
        let changed = vision_differs(&live, &state.live());
        state.set_live(live.clone());
        if changed {
            apply_vision(state, &live);
        }
        let _ = path;
    }
    let phase = PhaseGuard::new(state, "stopping", json!({"ms": 0}));
    let outcome = match stop_engine(state).await {
        Err(e) => Err(e),
        Ok(()) => {
            phase.set_phase("starting");
            gated_start(state).await
        }
    };
    let engine_log = if outcome.is_err() {
        json!(log_tail(state, 40).await)
    } else {
        json!([])
    };
    json!({
        "ok": outcome.is_ok(),
        "restarted": outcome.is_ok(),
        "phase": "done",
        "restarting": false,
        "error": outcome.as_ref().err(),
        "engine_log": engine_log,
        "ms": started.elapsed().as_millis() as u64,
    })
}

/// Restore the configuration from before the last apply (the newest backup, falling back to
/// last-good) and restart with it.  The file is written only after the restored configuration
/// started, so a failed rollback leaves the disk as it was.
pub async fn rollback(state: &Arc<AppState>) -> Value {
    let started = Instant::now();
    let path = match config_path(state) {
        Ok(p) => p,
        Err(e) => return json!({"ok": false, "code": "no_config", "error": e}),
    };
    let current = std::fs::read_to_string(&path).unwrap_or_default();
    let restore_from = backups(&backup_dir_of(&path))
        .pop()
        .unwrap_or_else(|| path.with_extension("last-good"));
    let text = match std::fs::read_to_string(&restore_from) {
        Ok(t) => t,
        Err(_) => {
            return json!({"ok": false, "code": "no_backup", "error": "没有可回退的配置（备份与 last-good 都不存在）"});
        }
    };
    if current.trim_end() == text.trim_end() {
        return json!({
            "ok": true, "unchanged": true, "phase": "done", "restarting": false,
            "note": "当前配置与上次一致，无需回退",
        });
    }
    let file = match load_file_config(&text, &path) {
        Ok(f) => f,
        Err(e) => return json!({"ok": false, "code": "invalid_config", "error": e}),
    };
    if let Err(e) = check_paths(&file) {
        return json!({"ok": false, "code": "invalid_config", "error": e});
    }

    let old_live = state.live();
    let old_vision = state.vision_snapshot();
    let old_cfg = state.engine.current_cfg();
    let old_parallel = state.engine.parallel();
    let live = live_of(state, &file);
    let vision_changed = vision_differs(&live, &old_live);

    let phase = PhaseGuard::new(
        state,
        "rolling_back",
        json!({"restored": restore_from.display().to_string(), "ms": 0}),
    );
    state.engine.reconfigure(engine_config_of(state, &file), parallel_of(&file));
    state.set_live(live.clone());
    if vision_changed {
        apply_vision(state, &live);
    }
    let outcome = match stop_engine(state).await {
        Err(e) => Err(e),
        Ok(()) => {
            phase.set_phase("starting");
            gated_start(state).await
        }
    };
    let mut report = json!({
        "ok": outcome.is_ok(),
        "rolled_back": outcome.is_ok(),
        "fatal": false,
        "phase": "done",
        "restarting": false,
        "restored": restore_from.display().to_string(),
        "ms": started.elapsed().as_millis() as u64,
    });
    if outcome.is_ok() {
        // The restored configuration started and is now the file on disk.
        if let Err(e) = write_atomic(&path, &text) {
            report["ok"] = json!(false);
            report["error"] = json!(format!("恢复配置失败: {e}"));
        } else if let Err(e) = write_atomic(&path.with_extension("last-good"), &text) {
            tracing::warn!(%e, "tuning tool: could not update the last-good config");
        }
        report["hash"] = json!(hash_text(&text));
    } else {
        let err = outcome.err();
        let log = log_tail(state, 40).await;
        let restore = restore_runtime(state, old_cfg, old_parallel, old_live, old_vision, &phase, false).await;
        report["ok"] = json!(false);
        report["rolled_back"] = json!(false);
        report["error"] = json!(err);
        report["engine_log"] = json!(log);
        report["fatal"] = json!(restore.is_err());
        if let Err(e) = restore {
            report["rollback_error"] = json!(e);
        }
        report["ms"] = json!(started.elapsed().as_millis() as u64);
    }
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
        "base_hash": hash_text(&original),
        "parallel": parallel_of(&file),
        "ctx": live_of(state, &file).ctx,
        "engine_argv": file.engine_argv(),
        "note": "preview 不写文件、不重启；apply 才会执行",
    })
}

// ---------------------------------------------------------------------------
// Benchmark
// ---------------------------------------------------------------------------

pub async fn benchmark(state: &Arc<AppState>, prompt: Option<&str>, max_output_tokens: u32, runs: u32) -> Value {
    let prompt = prompt.unwrap_or("用 Python 写一个快速排序函数，并解释它的平均复杂度。");
    let max_output_tokens = max_output_tokens.clamp(1, 1024);
    let runs = runs.clamp(1, 5);
    let headers = bench_headers(state);

    // One short request first: the engine's first generation after a start is cold, and counting
    // it would make every "before"/"after" comparison depend on whether the engine happened to be
    // warm.  It is reported but not averaged.
    let warmup_tokens = 16.min(max_output_tokens);
    let warmup = match run_one(state, &headers, prompt, warmup_tokens).await {
        Ok(run) => json!({"ok": true, "max_output_tokens": warmup_tokens, "wall_s": run["wall_s"], "record": run["record"]}),
        Err(e) => json!({"ok": false, "max_output_tokens": warmup_tokens, "error": e}),
    };

    let mut results = Vec::new();
    let mut failed_run: Option<Value> = None;
    for i in 0..runs {
        match run_one(state, &headers, prompt, max_output_tokens).await {
            Ok(mut run) => {
                run["run"] = json!(i + 1);
                results.push(run);
            }
            Err(e) => {
                // Keep what already ran: it is still the best evidence of the configuration's speed.
                failed_run = Some(json!({"run": i + 1, "error": e}));
                break;
            }
        }
    }
    let rates: Vec<f64> = results
        .iter()
        .filter_map(|r| r.get("record").and_then(|rec| rec.get("decode_tok_s")).and_then(|v| v.as_f64()))
        .collect();
    let mean = if rates.is_empty() { 0.0 } else { rates.iter().sum::<f64>() / rates.len() as f64 };
    let error = failed_run.as_ref().and_then(|f| f.get("error")).cloned();
    json!({
        "ok": failed_run.is_none() && !results.is_empty(),
        "error": error,
        "prompt": prompt,
        "max_output_tokens": max_output_tokens,
        "warmup": warmup,
        "runs": results,
        "failed_run": failed_run,
        "mean_decode_tok_s": mean,
        "note": "reasoning_effort=off；第 1 次为预热、不计入均值；同一配置下多次结果取均值，用于调参前后对比",
    })
}

fn bench_headers(state: &AppState) -> axum::http::HeaderMap {
    let mut headers = axum::http::HeaderMap::new();
    if let Some(key) = state.settings.api_keys.first() {
        if let Ok(value) = axum::http::HeaderValue::from_str(&format!("Bearer {key}")) {
            headers.insert(axum::http::header::AUTHORIZATION, value);
        }
    }
    headers
}

/// One benchmark generation through the real chat path (same validation, tokenizer and request
/// log), then the request record the log holds for it.
async fn run_one(state: &Arc<AppState>, headers: &axum::http::HeaderMap, prompt: &str, max_tokens: u32) -> Result<Value, String> {
    let body = json!({
        "model": state.settings.model_name,
        "messages": [{"role": "user", "content": prompt}],
        "max_tokens": max_tokens,
        "temperature": 0.7,
        "stream": false,
        "reasoning_effort": "off",
    });
    let request: crate::api::ChatRequest =
        serde_json::from_value(body).map_err(|e| format!("构造 benchmark 请求失败: {e}"))?;
    let started = Instant::now();
    let response = crate::routes::run_chat_for_agent(Arc::clone(state), request, headers.clone()).await;
    let wall = started.elapsed().as_secs_f64();
    let (parts, response_body) = response.into_parts();
    let bytes = axum::body::to_bytes(response_body, 64 * 1024 * 1024)
        .await
        .map_err(|e| format!("读取响应失败: {e}"))?;
    let value: Value = serde_json::from_slice(&bytes).map_err(|e| format!("解析响应失败: {e}"))?;
    if !parts.status.is_success() {
        return Err(format!("benchmark 请求失败: {value}"));
    }
    let id = value.get("id").and_then(|v| v.as_str()).unwrap_or_default().to_string();
    let record = poll_record(state, &id).await;
    Ok(json!({
        "wall_s": wall,
        "id": id,
        "usage": value.get("usage"),
        "record": record,
    }))
}

/// The record is written just after the `DONE` the HTTP response already carried, so the lookup
/// waits up to one second instead of reporting `record: null` for a healthy run.
async fn poll_record(state: &Arc<AppState>, id: &str) -> Option<Value> {
    for _ in 0..20 {
        {
            let log = state.requests.lock().await;
            if let Some(r) = log.iter().find(|r| !id.is_empty() && r.id == id) {
                return Some(json!({
                    "prompt_ms": r.prompt_ms,
                    "decode_ms": r.decode_ms,
                    "decode_tok_s": r.tok_s,
                    "reused": r.cached_tokens,
                    "finish": r.finish,
                }));
            }
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    None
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

    #[test]
    fn changes_array_is_the_generated_shape() {
        let changes = json!([
            {"path": "engine.spec", "value": 6},
            {"path": "engine.kv", "value": "fp16"},
            {"path": "engine.expert_cache", "value": "auto"},
        ]);
        let parsed = parse_change_list(&changes).unwrap();
        assert_eq!(parsed.len(), 3);
        assert_eq!(parsed[0].path(), "engine.expert_cache");
        assert_eq!(parsed[1].value, toml::Value::String("fp16".into()));
    }

    #[test]
    fn changes_accept_a_map_and_a_double_encoded_string() {
        let from_map = parse_change_list(&json!({"engine.spec": 6})).unwrap();
        assert_eq!(from_map[0].path(), "engine.spec");
        let from_string = parse_change_list(&json!("{\"engine.spec\": 7}")).unwrap();
        assert_eq!(from_string[0].value, toml::Value::Integer(7));
        let from_array_string = parse_change_list(&json!("[{\"path\": \"vision.threads\", \"value\": 4}]")).unwrap();
        assert_eq!(from_array_string[0].value, toml::Value::Integer(4));
        // The array item without its array (a small model's usual slip).
        let unwrapped = parse_change_list(&json!({"path": "engine.spec", "value": 5})).unwrap();
        assert_eq!(unwrapped[0].value, toml::Value::Integer(5));
    }

    #[test]
    fn parse_request_prefers_changes_and_falls_back_to_set() {
        let set: Map<String, Value> = serde_json::from_value(json!({"engine.spec": 6})).unwrap();
        let changes = json!([{"path": "engine.spec", "value": 9}]);
        let parsed = parse_request(Some(&changes), Some(&set)).unwrap();
        assert_eq!(parsed[0].value, toml::Value::Integer(9));
        let parsed = parse_request(None, Some(&set)).unwrap();
        assert_eq!(parsed[0].value, toml::Value::Integer(6));
        assert!(parse_request(None, None).is_err());
    }

    #[test]
    fn validation_messages_name_the_expectation_and_the_value() {
        let err = parse_change_list(&json!([{"path": "engine.spec", "value": 1}])).unwrap_err();
        assert!(err.contains("engine.spec") && err.contains("期望 整数 2..=16") && err.contains("收到 1"), "{err}");
        assert!(err.contains("get_config_schema"), "{err}");
        let err = parse_change_list(&json!([{"path": "engine.kv", "value": "q4_0"}])).unwrap_err();
        assert!(err.contains("\"int8\"|\"fp16\""), "{err}");
        let err = parse_change_list(&json!([{"path": "engine.spec"}])).unwrap_err();
        assert!(err.contains("缺少 value"), "{err}");
    }

    #[test]
    fn patch_recognises_a_commented_section_header() {
        let sample = "[engine] # the engine\nspec = 8\n[vision] # pictures\nthreads = 8\n";
        let changes = parse_change_list(&json!([{"path": "engine.kv", "value": "fp16"}])).unwrap();
        let out = patch_toml(sample, &changes).unwrap();
        let file: FileConfig = toml::from_str(&out).unwrap();
        assert_eq!(file.engine.args["kv"], toml::Value::String("fp16".into()));
        assert_eq!(file.vision.threads, 8);
        assert!(!out.contains("[engine]\n[engine]"), "{out}");
    }

    #[test]
    fn diff_reports_only_the_changed_lines() {
        let before = "a = 1\nb = 2\nc = 3\n";
        let after = "a = 1\nb = 9\nc = 3\n";
        let diff = diff_of(before, after);
        assert_eq!(diff.len(), 2, "{diff:?}");
        assert_eq!(diff[0]["kind"], "del");
        assert_eq!(diff[1]["kind"], "add");
        assert_eq!(diff[0]["line"], 2);
    }

    #[test]
    fn identical_texts_diff_to_nothing() {
        assert!(diff_of("a = 1\n", "a = 1\n").is_empty());
    }

    #[test]
    fn schema_json_uses_json_schema_keywords_and_typed_defaults() {
        let spec = schema_value_json(&entry("engine", "spec").unwrap(), None);
        assert_eq!(spec["kind"]["minimum"], 2);
        assert_eq!(spec["kind"]["maximum"], 16);
        assert!(spec["kind"].get("min").is_none());
        assert_eq!(spec["default"], 8);
        assert_eq!(spec["brief"].as_str().is_some(), true);

        let cache = schema_value_json(&entry("engine", "expert_cache").unwrap(), None);
        assert_eq!(cache["kind"]["anyOf"][0]["type"], "integer");
        assert_eq!(cache["kind"]["anyOf"][1]["enum"][0], "auto");
        assert_eq!(cache["default"], "auto");

        let vision = schema_value_json(&entry("engine", "vision").unwrap(), None);
        assert_eq!(vision["default"], true);

        let draft = schema_value_json(&entry("engine", "draft_conf").unwrap(), None);
        assert_eq!(draft["default"], 0.35);
    }

    #[test]
    fn stale_hash_is_detected() {
        let hash = hash_text("[engine]\nspec = 8\n");
        assert!(!stale_hash(None, &hash));
        assert!(!stale_hash(Some(&hash), &hash));
        assert!(stale_hash(Some("0000000000000000"), &hash));
    }

    #[test]
    fn old_backups_are_pruned() {
        let dir = std::env::temp_dir().join(format!("strata-agent-backups-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for i in 0..25 {
            std::fs::write(dir.join(format!("strata.toml.{i:013}.bak")), "x").unwrap();
        }
        prune_backups(&dir, 20);
        let kept = backups(&dir);
        assert_eq!(kept.len(), 20);
        assert!(kept.last().unwrap().to_string_lossy().ends_with("0000000000024.bak"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn atomic_write_replaces_the_file() {
        let dir = std::env::temp_dir().join(format!("strata-agent-atomic-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("strata.toml");
        std::fs::write(&path, "old").unwrap();
        write_atomic(&path, "new").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "new");
        assert!(!path.with_extension("agent-tmp").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
