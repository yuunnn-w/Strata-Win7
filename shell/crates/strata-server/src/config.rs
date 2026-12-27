use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::Deserialize;

#[derive(Debug, Clone, Deserialize, Default)]
pub struct FileConfig {
    #[serde(default)]
    pub server: ServerSection,
    #[serde(default)]
    pub model: ModelSection,
    #[serde(default)]
    pub engine: EngineSection,
    #[serde(default)]
    pub vision: VisionSection,
    #[serde(default)]
    pub agent: AgentSection,
    #[serde(skip)]
    pub base_dir: PathBuf,
}

/// `[agent]`: the tuning-tool HTTP API.  Independent of the page's own injection switch.
#[derive(Debug, Clone, Deserialize)]
pub struct AgentSection {
    /// Serve `/api/agent/*` at all (default true, loopback only in practice).
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Optional extra bearer token just for the tuning tools; empty falls back to the API keys.
    pub token: Option<String>,
}

impl Default for AgentSection {
    fn default() -> Self {
        Self {
            enabled: true,
            token: None,
        }
    }
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct ServerSection {
    pub host: Option<String>,
    pub port: Option<u16>,
    pub api_key_env: Option<String>,
    /// Inline keys (`[server] api_keys = ["..."]`); `api_key_env` still works.
    #[serde(default)]
    pub api_keys: Vec<String>,
    #[serde(default = "default_request_log")]
    pub request_log: usize,
    #[serde(default = "default_max_queue")]
    pub max_queue: usize,
    #[serde(default = "default_queue_timeout")]
    pub queue_timeout_s: u64,
    #[serde(default)]
    pub cors_origins: Vec<String>,
    #[serde(default)]
    pub allowed_hosts: Vec<String>,
    pub web_dir: Option<PathBuf>,
}

fn default_request_log() -> usize { 100 }
fn default_max_queue() -> usize { 64 }
fn default_queue_timeout() -> u64 { 300 }

#[derive(Debug, Clone, Deserialize, Default)]
pub struct ModelSection {
    pub name: Option<String>,
    pub dir: Option<PathBuf>,
    /// The GGUF whose `tokenizer.ggml.*` keys encode prompts.  Falls back to the engine's
    /// `--native` file and then to the only `.gguf` in `dir`.
    pub tokenizer_gguf: Option<PathBuf>,
    #[serde(default)]
    pub aliases: Vec<String>,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct EngineSection {
    /// Path to strata-engine.exe; not passed to the engine.
    pub exe: Option<PathBuf>,
    /// `strata` (GGUF, what every shipped profile uses) or `q4lite` (the `.strata` engine).
    pub kind: Option<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub extra_args: Vec<String>,
    /// Every other [engine] key is an engine flag (snake_case or exact).
    #[serde(flatten)]
    pub args: BTreeMap<String, toml::Value>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct VisionSection {
    #[serde(default = "default_true")]
    pub enabled: bool,
    pub exe: Option<PathBuf>,
    pub mmproj: Option<PathBuf>,
    pub model: Option<PathBuf>,
    #[serde(default)]
    pub gpu: bool,
    #[serde(default = "default_vision_max_tokens")]
    pub max_tokens: u32,
    #[serde(default = "default_threads")]
    pub threads: u32,
    /// Fetch `http(s)` image URLs; off by default (a local server should not be an SSRF proxy).
    #[serde(default)]
    pub allow_remote: bool,
}

fn default_true() -> bool {
    true
}

fn default_vision_max_tokens() -> u32 {
    300
}

fn default_threads() -> u32 {
    8
}

impl Default for VisionSection {
    fn default() -> Self {
        Self {
            enabled: true,
            exe: None,
            mmproj: None,
            model: None,
            gpu: false,
            max_tokens: default_vision_max_tokens(),
            threads: default_threads(),
            allow_remote: false,
        }
    }
}

impl FileConfig {
    pub fn load(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("read config {}", path.display()))?;
        let mut cfg: FileConfig =
            toml::from_str(&text).with_context(|| format!("parse config {}", path.display()))?;
        cfg.base_dir = path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        Ok(cfg)
    }

    /// Resolve a config-relative path (absolute paths are kept).
    pub fn resolve(&self, p: impl AsRef<Path>) -> PathBuf {
        let p = p.as_ref();
        let path = if p.is_absolute() {
            p.to_path_buf()
        } else {
            self.base_dir.join(p)
        };
        // Forward slashes: readable in logs and safe in .cmd/.toml on every platform.
        PathBuf::from(path.display().to_string().replace(std::path::MAIN_SEPARATOR, "/"))
    }

    pub fn model_dir(&self) -> Option<PathBuf> {
        self.model.dir.as_ref().map(|p| self.resolve(p))
    }

    /// The [engine] table as argv, with path flags resolved against this file's directory.
    pub fn engine_argv(&self) -> Vec<String> {
        self.engine.argv_with_base(Some(&self.base_dir))
    }

    pub fn engine_exe(&self) -> Option<PathBuf> {
        self.engine.exe.as_ref().map(|p| self.resolve(p))
    }

    pub fn vision_exe(&self) -> Option<PathBuf> {
        self.vision.exe.as_ref().map(|p| self.resolve(p))
    }

    pub fn vision_mmproj(&self) -> Option<PathBuf> {
        self.vision.mmproj.as_ref().map(|p| self.resolve(p))
    }

    pub fn tokenizer_gguf(&self) -> Option<PathBuf> {
        self.model.tokenizer_gguf.as_ref().map(|p| self.resolve(p))
    }

    pub fn web_dir(&self) -> Option<PathBuf> {
        self.server.web_dir.as_ref().map(|p| self.resolve(p))
    }

    /// The first `.gguf` in the model directory, when no tokenizer file is named.
    pub fn first_gguf_in_model_dir(&self) -> Option<PathBuf> {
        let dir = self.model_dir()?;
        let mut entries: Vec<PathBuf> = std::fs::read_dir(&dir)
            .ok()?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("gguf")))
            .collect();
        entries.sort();
        entries.into_iter().next()
    }
}

/// Engine flags whose value is a path.  They are resolved against the config file's directory,
/// so a package started from anywhere finds its `pack/`, GGUF shards and profile.
const ENGINE_PATH_KEYS: &[&str] = &[
    "model",
    "pack",
    "native",
    "native_dense_gguf",
    "ple_gguf",
    "expert_profile",
    "expert_profile_save",
    "mtp",
    "mtp_draft_vocab",
    "draft_model",
    "conversation_spill_dir",
    "adapter",
    "lora",
    "control_vector",
    "loop_file",
    "vision",
];

fn is_engine_path_key(key: &str) -> bool {
    let snake = key.trim_start_matches("--").replace('-', "_");
    ENGINE_PATH_KEYS.contains(&snake.as_str())
}

impl EngineSection {
    /// Convert the [engine] table into argv, in sorted key order.
    /// Arrays are joined with commas (the engine's LIST flags use commas).
    pub fn argv(&self) -> Vec<String> {
        self.argv_with_base(None)
    }

    /// As [`Self::argv`], resolving path-valued flags against `base` when `Some`.
    pub fn argv_with_base(&self, base: Option<&Path>) -> Vec<String> {
        let mut out = Vec::new();
        for (key, value) in &self.args {
            if key == "kind" {
                continue; // engine selection, not an engine flag
            }
            let flag = if key.starts_with("--") {
                key.clone()
            } else {
                format!("--{}", key.replace('_', "-"))
            };
            // One slot is the engine's default; upstream warns that `--batch 1` is off and disables it.
            let snake = key.trim_start_matches("--").replace('-', "_");
            if matches!(snake.as_str(), "parallel" | "batch" | "slots")
                && matches!(value, toml::Value::Integer(1))
            {
                continue;
            }
            match value {
                toml::Value::Boolean(true) => out.push(flag),
                toml::Value::Boolean(false) => {}
                toml::Value::String(s) => {
                    let resolved = match base {
                        Some(base) if is_engine_path_key(&key) => {
                            let p = Path::new(s);
                            if p.is_absolute() {
                                s.clone()
                            } else {
                                // Forward slashes: the engine and its logs take them on every platform,
                                // and a Windows path in a .cmd/.toml needs no escaping.
                                base.join(p).display().to_string().replace(std::path::MAIN_SEPARATOR, "/")
                            }
                        }
                        _ => s.clone(),
                    };
                    out.push(flag);
                    out.push(resolved);
                }
                toml::Value::Integer(i) => {
                    out.push(flag);
                    out.push(i.to_string());
                }
                toml::Value::Float(f) => {
                    out.push(flag);
                    out.push(f.to_string());
                }
                toml::Value::Datetime(d) => {
                    out.push(flag);
                    out.push(d.to_string());
                }
                toml::Value::Array(items) => {
                    out.push(flag);
                    out.push(
                        items
                            .iter()
                            .map(|v| match v {
                                toml::Value::String(s) => s.clone(),
                                toml::Value::Integer(i) => i.to_string(),
                                toml::Value::Float(f) => f.to_string(),
                                toml::Value::Boolean(b) => b.to_string(),
                                _ => String::new(),
                            })
                            .collect::<Vec<_>>()
                            .join(","),
                    );
                }
                toml::Value::Table(_) => {
                    // Nested tables other than env/extra_args are not engine flags.
                }
            }
        }
        out.extend(self.extra_args.iter().cloned());
        out
    }
}

/// Find `--flag value` in an argv list.
pub fn arg_value<'a>(argv: &'a [String], flag: &str) -> Option<&'a str> {
    argv.iter()
        .position(|a| a == flag)
        .and_then(|i| argv.get(i + 1))
        .map(String::as_str)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"
[server]
host = "127.0.0.1"
port = 8080

[model]
name = "qwen4"
dir = "models/qwen4"

[engine]
exe = "strata-engine.exe"
expert_cache = "auto"
prefill = 4096
no_prefill_borrow = true
gpu = [0, 1]
extra_args = ["--lookup-chain", "4"]

[engine.env]
STRATA_SPEC_COST = "1"

[vision]
enabled = true
exe = "strata-vision.exe"
mmproj = "mmproj-BF16.gguf"
"#;

    #[test]
    fn engine_paths_resolve_against_the_config_dir() {
        // An absolute path on the host running the test: "already absolute" is what must survive
        // the join, and a Windows-style path is just a relative one on Linux.
        let absolute = if cfg!(windows) { "C:/abs/trunk40.gguf" } else { "/abs/trunk40.gguf" };
        let cfg_text = format!(
            r#"
[engine]
pack = "pack-trunk40"
native = "trunk40.gguf"
native_dense_gguf = "{absolute}"
model = "m.strata"
prefill = 4096
"#
        );
        let cfg: FileConfig = toml::from_str(&cfg_text).unwrap();
        let mut cfg = cfg;
        let base = if cfg!(windows) { "D:/delivery" } else { "/delivery" };
        cfg.base_dir = PathBuf::from(base);
        let argv = cfg.engine_argv();
        assert!(argv.contains(&format!("{base}/pack-trunk40")), "{argv:?}");
        assert!(argv.contains(&format!("{base}/trunk40.gguf")), "{argv:?}");
        assert!(argv.contains(&absolute.to_string()), "{argv:?}");
        assert!(argv.contains(&format!("{base}/m.strata")), "{argv:?}");
        assert!(argv.contains(&"4096".to_string()));
    }

    #[test]
    fn draft_is_a_kind_not_a_path() {
        let cfg: FileConfig = toml::from_str(r#"
[engine]
draft = "dflash2"
draft_model = "qwen4.pack"
"#).unwrap();
        let mut cfg = cfg;
        cfg.base_dir = PathBuf::from("D:/delivery");
        let argv = cfg.engine_argv();
        assert!(argv.contains(&"dflash2".to_string()), "{argv:?}");
        assert!(!argv.contains(&"D:/delivery/dflash2".to_string()), "{argv:?}");
        assert!(argv.contains(&"D:/delivery/qwen4.pack".to_string()), "{argv:?}");
    }

    #[test]
    fn engine_kind_is_not_an_engine_flag() {
        let cfg: FileConfig = toml::from_str(r#"
[engine]
kind = "q4lite"
model = "m.strata"
"#).unwrap();
        let argv = cfg.engine.argv();
        assert!(!argv.iter().any(|a| a == "--kind"));
        assert!(argv.contains(&"--model".to_string()));
        assert_eq!(cfg.engine.kind.as_deref(), Some("q4lite"));
    }

    #[test]
    fn single_slot_parallel_is_not_passed_to_the_engine() {
        let mut cfg: FileConfig = toml::from_str("[engine]\nparallel = 1\nspec = 8\n").unwrap();
        cfg.base_dir = PathBuf::from("D:/delivery");
        let argv = cfg.engine_argv();
        assert!(
            !argv.iter().any(|a| a == "--parallel" || a == "--batch" || a == "--slots"),
            "{argv:?}"
        );
        assert!(argv.contains(&"--spec".to_string()));

        let cfg2: FileConfig = toml::from_str("[engine]\nparallel = 2\n").unwrap();
        let argv2 = cfg2.engine_argv();
        assert!(argv2.contains(&"--parallel".to_string()), "{argv2:?}");
        assert!(argv2.contains(&"2".to_string()), "{argv2:?}");
    }

    #[test]
    fn parses_and_builds_argv() {
        let cfg: FileConfig = toml::from_str(SAMPLE).unwrap();
        let mut cfg = cfg;
        cfg.base_dir = PathBuf::from("D:/project");
        let argv = cfg.engine.argv();
        assert!(argv.contains(&"--expert-cache".to_string()));
        assert!(argv.contains(&"auto".to_string()));
        assert!(argv.contains(&"--no-prefill-borrow".to_string()));
        assert!(argv.contains(&"--gpu".to_string()));
        assert!(argv.contains(&"0,1".to_string()));
        assert_eq!(cfg.engine.env["STRATA_SPEC_COST"], "1");
        assert_eq!(cfg.model_dir().unwrap(), PathBuf::from("D:/project/models/qwen4"));
        assert_eq!(arg_value(&argv, "--prefill"), Some("4096"));
    }
}
