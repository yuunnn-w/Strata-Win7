//! The engine's line protocol, as `strata --serve` writes it.
//!
//! Sources of truth (upstream `terminal/serve/server.py`, `Engine.generate` / `_parse_done`,
//! and `terminal/tools/*mock_engine.py`):
//!
//! ```text
//! INFO <key=value ...>                       start-up facts (arch, version, tiers, caps)
//! READY <max_context> [stop] [hold] [holdb]  the engine takes requests
//! PP <read> <total> [ms] [prefill_tok_s]     prompt progress, one per chunk
//! RESUME <n>                                 n prompt tokens reused from a checkpoint
//! T <id>                                     one sampled token
//! LP <logprob> [<id>:<logprob> ...]          optional, right after its T token
//! STAT <key=value ...>                       per-request figures (ling32 engines)
//! DONE <generated> <prompt_tokens> <prompt_ms> <decode_ms> <finish> \
//!      [<accepted> <offered> <reused>] [<hits> <lookups>] \
//!      [<ram_blobs> <file_blobs> <file_mb>] [<prompt_read>] [<offloaded>] \
//!      [key=value ...]
//! VRAM <key=value ...>                       the answer to a VRAM command
//! ERR <message>                              the request (or the command) failed
//! BADM <message>                             the model cannot serve the request
//! ```
//!
//! The parser is tolerant on purpose: an unknown line type is reported as [`EngineEvent::Unknown`]
//! and logged, never fatal, so a newer engine does not brick an older shell.

use std::collections::BTreeMap;

/// The positional fields of a `DONE` line (unchanged from engine 0.1.3 through the pinned 0.1.101).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct DoneInfo {
    /// Tokens generated for this request.
    pub generated: u64,
    /// Prompt tokens the engine was given.
    pub prompt_tokens: u64,
    /// Prompt (prefill) milliseconds.
    pub prompt_ms: f64,
    /// Decode milliseconds.
    pub decode_ms: f64,
    /// `stop`, `length`, `cancel`, `admit`, `nonfinite`.
    pub finish: String,
    /// Speculative-draft counters (engine 0.1.3+).
    pub drafts_accepted: Option<u64>,
    pub drafts_offered: Option<u64>,
    /// Prompt tokens reused from a checkpoint.
    pub reused: Option<u64>,
    /// Draft hit-rate counters.
    pub hits: Option<u64>,
    pub lookups: Option<u64>,
    /// Expert tiers (engine 0.1.31+): RAM / file blobs, file megabytes.
    pub ram_blobs: Option<u64>,
    pub file_blobs: Option<u64>,
    pub file_mb: Option<f64>,
    /// Prompt tokens actually read (engine 0.1.36+).
    pub prompt_read: Option<u64>,
    /// Experts read over PCIe (engine 0.1.39+).
    pub offloaded: Option<u64>,
    /// Any `key=value` fields after the positional ones (`chunk`, `experts_streamed`, ...).
    pub extra: BTreeMap<String, String>,
    /// The line as received, for logs.
    pub raw: String,
}

impl DoneInfo {
    /// The decode rate in tokens/second, 0 when the engine reported no decode time.
    pub fn decode_tok_s(&self) -> f64 {
        if self.decode_ms > 0.0 {
            self.generated as f64 * 1000.0 / self.decode_ms
        } else {
            0.0
        }
    }

    /// The prefill rate in tokens/second, 0 when the engine reported no prompt time.
    pub fn prefill_tok_s(&self) -> f64 {
        if self.prompt_ms > 0.0 {
            self.prompt_tokens as f64 * 1000.0 / self.prompt_ms
        } else {
            0.0
        }
    }

    /// Prompt tokens that were cached, for OpenAI's `prompt_tokens_details.cached_tokens`.
    pub fn cached_tokens(&self) -> u64 {
        self.reused.unwrap_or(0)
    }
}

/// One `LP` line: the chosen token's logprob and, when asked for, the top alternatives.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct LogprobInfo {
    pub chosen: f32,
    /// `(token id, logprob)` pairs, in the engine's order (descending probability).
    pub top: Vec<(u32, f32)>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum EngineEvent {
    /// Start-up fact lines, before `READY`.
    Info(BTreeMap<String, String>),
    /// The engine is ready; `max_context` is its window.
    Ready {
        max_context: u32,
        stop: bool,
        hold: bool,
        hold_batch: bool,
        raw: String,
    },
    /// One sampled token.
    Token(u32),
    /// The logprob line that follows a token (present only when the request asked for logprobs).
    Logprob(LogprobInfo),
    /// `--batch` slot token (`BT <slot> <id>`).
    BatchToken { slot: u32, id: u32 },
    /// The admission of a `BGEN` continues in its slot (`BADM <slot> 1`) or ended (`0`).
    BatchAdmit { slot: u32, ok: bool },
    /// A batch slot finished (`BDONE <slot> <generated> <finish> <ms>`).
    BatchDone {
        slot: u32,
        generated: u64,
        finish: String,
        ms: f64,
        drafts_accepted: Option<u64>,
        drafts_offered: Option<u64>,
    },
    /// A prompt read gave way (`YIELDED <slot> <tokens>`).
    BatchYield { slot: u32, tokens: u64 },
    /// Prompt progress: tokens read of the total, and the timing of this chunk.
    PromptProgress {
        read: u64,
        total: u64,
        ms: Option<f64>,
        prefill_tok_s: Option<f64>,
    },
    /// Prompt tokens reused from a checkpoint (`cached_tokens`).
    Resume(u64),
    /// The answer to a `VRAM` command.
    Vram(BTreeMap<String, String>),
    /// A per-request statistics line (`STAT ...`); the keys are engine-specific.
    Stat(BTreeMap<String, String>),
    /// The request finished.
    Done(DoneInfo),
    /// The engine refused or failed the request; the message is for the client.
    Err(String),
    /// The model cannot serve the request (a different HTTP status than `Err`).
    BadModel(String),
    /// A line this shell does not know. Logged and ignored.
    Unknown(String),
}

fn key_values(rest: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for part in rest.split_whitespace() {
        if let Some((k, v)) = part.split_once('=') {
            out.insert(k.to_string(), v.to_string());
        }
    }
    out
}

fn parse_u64(s: &str) -> Option<u64> {
    s.parse().ok()
}

fn parse_f64(s: &str) -> Option<f64> {
    s.parse().ok()
}

/// Parse one `DONE` line (without the trailing newline).
///
/// The positional fields are `generated prompt_tokens prompt_ms decode_ms finish`, then optional
/// groups that upstream engines added over time; anything after the last positional field is
/// `key=value`. A short line (a mock engine) keeps the optional fields `None`.
pub fn parse_done(rest: &str, raw: &str) -> DoneInfo {
    let f: Vec<&str> = rest.split_whitespace().collect();
    let mut d = DoneInfo {
        raw: raw.to_string(),
        ..DoneInfo::default()
    };
    if f.len() < 5 {
        // Not the documented shape: keep what parses so a log still shows something.
        d.finish = f.get(4).unwrap_or(&"").to_string();
        return d;
    }
    d.generated = parse_u64(f[0]).unwrap_or(0);
    d.prompt_tokens = parse_u64(f[1]).unwrap_or(0);
    d.prompt_ms = parse_f64(f[2]).unwrap_or(0.0);
    d.decode_ms = parse_f64(f[3]).unwrap_or(0.0);
    d.finish = f[4].to_string();
    let positional = f.len().min(16);
    if positional >= 8 {
        d.drafts_accepted = parse_u64(f[5]);
        d.drafts_offered = parse_u64(f[6]);
        d.reused = parse_u64(f[7]);
    }
    if positional >= 11 {
        d.hits = parse_u64(f[8]);
        d.lookups = parse_u64(f[9]);
    }
    if positional >= 14 {
        d.ram_blobs = parse_u64(f[10]);
        d.file_blobs = parse_u64(f[11]);
        d.file_mb = parse_f64(f[12]);
    }
    if positional >= 15 {
        d.prompt_read = parse_u64(f[13]);
    }
    if positional >= 16 {
        d.offloaded = parse_u64(f[14]);
    }
    // Anything from field 16 on is key=value (the engine writes no further positional fields).
    for tok in f.iter().skip(15) {
        if let Some((k, v)) = tok.split_once('=') {
            d.extra.insert(k.to_string(), v.to_string());
        }
    }
    d
}

fn parse_logprob(rest: &str) -> LogprobInfo {
    let mut f = rest.split_whitespace();
    let chosen = f.next().and_then(parse_f64).unwrap_or(0.0) as f32;
    let mut top = Vec::new();
    for part in f {
        if let Some((id, lp)) = part.split_once(':') {
            if let (Ok(id), Some(lp)) = (id.parse::<u32>(), parse_f64(lp)) {
                top.push((id, lp as f32));
            }
        }
    }
    LogprobInfo { chosen, top }
}

/// Parse one line from the engine's stdout. `line` may include CR/LF.
pub fn parse_line(line: &str) -> EngineEvent {
    let line = line.trim_end_matches(['\r', '\n']);
    if let Some(rest) = line.strip_prefix("INFO ") {
        return EngineEvent::Info(key_values(rest));
    }
    if line == "INFO" {
        return EngineEvent::Info(BTreeMap::new());
    }
    if line == "READY" || line.starts_with("READY ") {
        let mut f = line.split_whitespace();
        let _ = f.next();
        let max_context = f.next().and_then(|v| v.parse().ok()).unwrap_or(0);
        let flags: Vec<&str> = f.collect();
        return EngineEvent::Ready {
            max_context,
            stop: flags.contains(&"stop"),
            hold: flags.contains(&"hold"),
            hold_batch: flags.contains(&"holdb"),
            raw: line.to_string(),
        };
    }
    if let Some(rest) = line.strip_prefix("BT ") {
        let mut f = rest.split_whitespace();
        if let (Some(slot), Some(id)) = (f.next().and_then(parse_u64), f.next().and_then(parse_u64)) {
            if slot <= u32::MAX as u64 && id <= u32::MAX as u64 {
                return EngineEvent::BatchToken { slot: slot as u32, id: id as u32 };
            }
        }
        return EngineEvent::Unknown(line.to_string());
    }
    if let Some(rest) = line.strip_prefix("BDONE ") {
        let f: Vec<&str> = rest.split_whitespace().collect();
        if f.len() >= 4 {
            if let (Some(slot), Some(generated), Some(ms)) = (
                parse_u64(f[0]),
                parse_u64(f[1]),
                parse_f64(f[3]),
            ) {
                let mut accepted = None;
                let mut offered = None;
                for tok in f.iter().skip(4) {
                    if let Some(v) = tok.strip_prefix("drafts=") {
                        if let Some((a, o)) = v.split_once('/') {
                            accepted = parse_u64(a);
                            offered = parse_u64(o);
                        }
                    }
                }
                return EngineEvent::BatchDone {
                    slot: slot as u32,
                    generated,
                    finish: f[2].to_string(),
                    ms,
                    drafts_accepted: accepted,
                    drafts_offered: offered,
                };
            }
        }
        return EngineEvent::Unknown(line.to_string());
    }
    if let Some(rest) = line.strip_prefix("YIELDED ") {
        let mut f = rest.split_whitespace();
        if let (Some(slot), Some(tokens)) = (f.next().and_then(parse_u64), f.next().and_then(parse_u64)) {
            return EngineEvent::BatchYield { slot: slot as u32, tokens };
        }
        return EngineEvent::Unknown(line.to_string());
    }
    if let Some(rest) = line.strip_prefix("T ") {
        if let Ok(id) = rest.trim().parse::<u32>() {
            return EngineEvent::Token(id);
        }
        return EngineEvent::Unknown(line.to_string());
    }
    if let Some(rest) = line.strip_prefix("LP ") {
        return EngineEvent::Logprob(parse_logprob(rest));
    }
    if let Some(rest) = line.strip_prefix("PP ") {
        let mut f = rest.split_whitespace();
        let read = f.next().and_then(parse_u64).unwrap_or(0);
        let total = f.next().and_then(parse_u64).unwrap_or(0);
        let ms = f.next().and_then(parse_f64);
        let prefill_tok_s = f.next().and_then(parse_f64);
        return EngineEvent::PromptProgress {
            read,
            total,
            ms,
            prefill_tok_s,
        };
    }
    if let Some(rest) = line.strip_prefix("RESUME ") {
        if let Some(n) = parse_u64(rest.trim()) {
            return EngineEvent::Resume(n);
        }
        return EngineEvent::Unknown(line.to_string());
    }
    if let Some(rest) = line.strip_prefix("STAT ") {
        return EngineEvent::Stat(key_values(rest));
    }
    if let Some(rest) = line.strip_prefix("VRAM ") {
        let mut m = key_values(rest);
        // A VRAM line may be a bare `VRAM` (no fields) as well.
        m.insert("_line".into(), line.to_string());
        return EngineEvent::Vram(m);
    }
    if line == "VRAM" {
        let mut m = BTreeMap::new();
        m.insert("_line".into(), line.to_string());
        return EngineEvent::Vram(m);
    }
    if line == "DONE" || line.starts_with("DONE ") {
        let rest = line.strip_prefix("DONE").unwrap_or("").trim_start();
        return EngineEvent::Done(parse_done(rest, line));
    }
    if let Some(rest) = line.strip_prefix("ERR") {
        return EngineEvent::Err(rest.trim().to_string());
    }
    if let Some(rest) = line.strip_prefix("BADM ") {
        let f: Vec<&str> = rest.split_whitespace().collect();
        if f.len() == 2 {
            if let (Some(slot), Some(ok)) = (parse_u64(f[0]), parse_u64(f[1])) {
                if slot <= u32::MAX as u64 && (ok == 0 || ok == 1) {
                    return EngineEvent::BatchAdmit { slot: slot as u32, ok: ok == 1 };
                }
            }
        }
        return EngineEvent::BadModel(rest.trim().to_string());
    }
    if let Some(rest) = line.strip_prefix("BADM") {
        return EngineEvent::BadModel(rest.trim().to_string());
    }
    EngineEvent::Unknown(line.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn info_and_ready() {
        let EngineEvent::Info(m) = parse_line("INFO version=0.1.101 kv=int8\n") else {
            panic!("info")
        };
        assert_eq!(m["version"], "0.1.101");
        let EngineEvent::Ready {
            max_context,
            stop,
            hold,
            hold_batch,
            ..
        } = parse_line("READY 32768 stop holdb\n")
        else {
            panic!("ready")
        };
        assert_eq!(max_context, 32768);
        assert!(stop);
        assert!(!hold);
        assert!(hold_batch);
    }

    #[test]
    fn tokens_and_progress() {
        assert_eq!(parse_line("T 42\n"), EngineEvent::Token(42));
        let EngineEvent::PromptProgress {
            read,
            total,
            ms,
            prefill_tok_s,
        } = parse_line("PP 512 2048 1234.5 415.2\n")
        else {
            panic!("pp")
        };
        assert_eq!((read, total), (512, 2048));
        assert_eq!(ms, Some(1234.5));
        assert_eq!(prefill_tok_s, Some(415.2));
        assert_eq!(parse_line("RESUME 96\n"), EngineEvent::Resume(96));
    }

    #[test]
    fn done_six_fields() {
        // The smallest DONE a mock engine writes.
        let EngineEvent::Done(d) = parse_line("DONE 7 10 12.5 345.5 stop\n") else {
            panic!("done")
        };
        assert_eq!(d.generated, 7);
        assert_eq!(d.prompt_tokens, 10);
        assert_eq!(d.prompt_ms, 12.5);
        assert_eq!(d.decode_ms, 345.5);
        assert_eq!(d.finish, "stop");
        assert_eq!(d.reused, None);
        assert_eq!(d.offloaded, None);
        assert!(d.extra.is_empty());
    }

    #[test]
    fn done_nine_fields() {
        let EngineEvent::Done(d) = parse_line("DONE 7 10 12 345 stop 3 6 2\n") else {
            panic!("done")
        };
        assert_eq!(d.drafts_accepted, Some(3));
        assert_eq!(d.drafts_offered, Some(6));
        assert_eq!(d.reused, Some(2));
        assert_eq!(d.cached_tokens(), 2);
        assert_eq!(d.hits, None);
    }

    #[test]
    fn batch_lines() {
        assert_eq!(
            parse_line("BT 3 42
"),
            EngineEvent::BatchToken { slot: 3, id: 42 }
        );
        let EngineEvent::BatchAdmit { slot, ok } = parse_line("BADM 2 1
") else {
            panic!("badm")
        };
        assert_eq!((slot, ok), (2, true));
        let EngineEvent::BatchDone {
            slot,
            generated,
            finish,
            ms,
            ..
        } = parse_line("BDONE 1 64 stop 123.5 drafts=11/20
")
        else {
            panic!("bdone")
        };
        assert_eq!((slot, generated, finish.as_str(), ms), (1, 64, "stop", 123.5));
        let EngineEvent::BatchYield { slot, tokens } = parse_line("YIELDED 0 128
") else {
            panic!("yielded")
        };
        assert_eq!((slot, tokens), (0, 128));
    }

    #[test]
    fn done_full_positional() {
        // 16 positional fields plus key=value extras: the engine 0.1.39+ shape.
        let line = "DONE 128 4096 2200.5 8300.25 length 3 6 64 5 9 12 4 33.5 4096 7 chunk=1 experts_streamed=2\n";
        let EngineEvent::Done(d) = parse_line(line) else {
            panic!("done")
        };
        assert_eq!(d.generated, 128);
        assert_eq!(d.prompt_tokens, 4096);
        assert_eq!(d.finish, "length");
        assert_eq!(d.reused, Some(64));
        assert_eq!(d.hits, Some(5));
        assert_eq!(d.lookups, Some(9));
        assert_eq!(d.ram_blobs, Some(12));
        assert_eq!(d.file_blobs, Some(4));
        assert_eq!(d.file_mb, Some(33.5));
        assert_eq!(d.prompt_read, Some(4096));
        assert_eq!(d.offloaded, Some(7));
        assert_eq!(d.extra.get("chunk").map(String::as_str), Some("1"));
        assert_eq!(d.extra.get("experts_streamed").map(String::as_str), Some("2"));
        assert!((d.decode_tok_s() - 128.0 * 1000.0 / 8300.25).abs() < 1e-9);
    }

    #[test]
    fn logprob_line() {
        let EngineEvent::Logprob(lp) = parse_line("LP -0.12 42:-0.1 43:-2.0\n") else {
            panic!("lp")
        };
        assert!((lp.chosen + 0.12).abs() < 1e-6);
        assert_eq!(lp.top.len(), 2);
        assert_eq!(lp.top[0].0, 42);
    }

    #[test]
    fn vram_answer() {
        let EngineEvent::Vram(m) = parse_line("VRAM expert_slots=12 expert_cache_mib=8192 vram_free_mib=2048\n")
        else {
            panic!("vram")
        };
        assert_eq!(m["expert_slots"], "12");
        assert_eq!(m["vram_free_mib"], "2048");
    }

    #[test]
    fn errors_and_unknown() {
        assert_eq!(parse_line("ERR bad key\n"), EngineEvent::Err("bad key".into()));
        assert_eq!(
            parse_line("BADM no vision\n"),
            EngineEvent::BadModel("no vision".into())
        );
        assert!(matches!(parse_line("BSTAT x=1"), EngineEvent::Unknown(_)));
    }
}
