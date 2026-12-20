//! Conversation-cache counters parsed from the engine's stderr log.
//!
//! The engine reports every park/restore as a `strata serve: conversation cache: ...` line on
//! stderr (the package's `logs/engine.log`); the stdout protocol carries no such counters.  The
//! line formats and the refused-park reasons mirror upstream `terminal/serve/server.py`
//! (`ConvCacheLog`).  Reading is incremental from the offset where the current engine process
//! started, so a restarted engine begins with zeroed counters.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

/// At most this much new log data is parsed in one snapshot (a runaway log cannot stall a poll).
const READ_MAX: u64 = 1 << 20;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ConvCacheStats {
    pub parked: u64,
    pub bytes: u64,
    pub evictions: u64,
    pub parks: u64,
    pub restores: u64,
    pub last_event: Option<String>,
    pub last_tokens: Option<u64>,
    pub last_at: Option<f64>,
    pub refused: BTreeMap<String, u64>,
    pub refused_total: u64,
    pub last_refused: Option<String>,
}

#[derive(Default)]
struct TrackerState {
    generation: u64,
    /// The log of the engine process being followed; only `reset` changes it.
    path: Option<PathBuf>,
    pos: u64,
    initialized: bool,
    stats: ConvCacheStats,
}

/// Reads the engine log incrementally and keeps the conversation-cache counters for one engine
/// process at a time.
#[derive(Default)]
pub struct ConvCacheTracker {
    inner: Mutex<TrackerState>,
}

impl ConvCacheTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// Start counting at the end of the log for a freshly started engine process.
    pub fn reset(&self, generation: u64, path: Option<&Path>) {
        let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        st.generation = generation;
        st.path = path.map(Path::to_path_buf);
        st.pos = path.and_then(file_len).unwrap_or(0);
        st.stats = ConvCacheStats::default();
        st.initialized = true;
    }

    /// Parse the lines appended since the last snapshot and return the counters.  A generation
    /// change means the engine process was replaced: its history starts at zero, at the end of
    /// whatever its log holds by then.
    pub fn snapshot(&self, generation: u64) -> ConvCacheStats {
        let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if !st.initialized || st.generation != generation {
            st.generation = generation;
            st.pos = st.path.as_deref().and_then(file_len).unwrap_or(0);
            st.stats = ConvCacheStats::default();
            st.initialized = true;
        }
        let path = st.path.clone();
        if let Some(path) = path.as_deref() {
            read_new(path, &mut st);
        }
        st.stats.clone()
    }
}

fn file_len(path: &Path) -> Option<u64> {
    std::fs::metadata(path).ok().map(|m| m.len())
}

fn unix_now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

fn read_new(path: &Path, st: &mut TrackerState) {
    let Some(len) = file_len(path) else {
        return;
    };
    if len < st.pos {
        st.pos = 0;
    }
    if len - st.pos > READ_MAX {
        st.pos = len - READ_MAX;
    }
    if len == st.pos {
        return;
    }
    let Ok(mut file) = File::open(path) else {
        return;
    };
    if file.seek(SeekFrom::Start(st.pos)).is_err() {
        return;
    }
    let mut buf = vec![0u8; (len - st.pos) as usize];
    let mut read = 0;
    while read < buf.len() {
        match file.read(&mut buf[read..]) {
            Ok(0) => break,
            Ok(n) => read += n,
            Err(_) => return,
        }
    }
    buf.truncate(read);
    // Whole lines only: a line still being written is read on the next poll.
    let Some(end) = buf.iter().rposition(|&b| b == b'\n').map(|i| i + 1) else {
        return;
    };
    st.pos += end as u64;
    let text = String::from_utf8_lossy(&buf[..end]);
    let now = unix_now();
    for line in text.lines() {
        parse_line(line, &mut st.stats, now);
    }
}

fn kv_u64(text: &str, key: &str) -> Option<u64> {
    let start = text.find(key)? + key.len();
    let digits: String = text[start..].chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse().ok()
}

fn refused(st: &mut ConvCacheStats, reason: &str) {
    *st.refused.entry(reason.to_string()).or_insert(0) += 1;
    st.refused_total += 1;
    st.last_refused = Some(reason.to_string());
}

fn skip_reason(text: &str) -> &'static str {
    if text.contains("gave no memory back") {
        "ram_no_progress"
    } else if text.contains("physical RAM admission") {
        "ram_floor"
    } else if text.contains("RAM floor after capture") {
        "ram_after_capture"
    } else if text.contains("exceeds available budget") {
        "budget"
    } else if text.contains("below the") {
        "short"
    } else if text.contains("stage CUDA") {
        "estimate"
    } else if text.is_empty() {
        "other"
    } else {
        "estimate"
    }
}

/// Parse one engine log line.  Only the `conversation cache:` lines (and the #879 recovery lines
/// that clear the parked entries) are considered; anything else is ignored.
pub fn parse_line(line: &str, st: &mut ConvCacheStats, now: f64) {
    if line.contains("strata serve: after non-finite logits (#879): ")
        && (line.contains("replaces the live one") || line.contains("reading this prompt from token 0"))
    {
        st.parked = 0;
        st.bytes = 0;
        return;
    }
    let Some(pos) = line.find("conversation cache: ") else {
        return;
    };
    let rest = &line[pos + "conversation cache: ".len()..];
    for event in ["parked", "skipped", "restored"] {
        let Some(after) = rest.strip_prefix(event).and_then(|s| s.strip_prefix(' ')) else {
            continue;
        };
        let tokens = after.split_whitespace().next().and_then(|t| t.parse::<u64>().ok());
        let (Some(tokens), Some(parked), Some(bytes)) = (tokens, kv_u64(rest, "parked="), kv_u64(rest, "bytes="))
        else {
            return;
        };
        st.parked = parked;
        st.bytes = bytes;
        if let Some(evictions) = kv_u64(rest, "evictions=") {
            st.evictions = evictions;
        }
        if event == "skipped" {
            refused(st, "put");
        } else {
            if event == "parked" {
                st.parks += 1;
            } else {
                st.restores += 1;
            }
            st.last_event = Some(event.to_string());
            st.last_tokens = Some(tokens);
            st.last_at = Some(now);
        }
        return;
    }
    if rest.starts_with("dropped ") && rest.contains("superseded") {
        if let Some(parked) = kv_u64(rest, "parked=") {
            st.parked = parked;
        }
        return;
    }
    if let Some(reason_text) = rest.strip_prefix("skip parking (") {
        let text = reason_text.strip_suffix(')').unwrap_or(reason_text);
        refused(st, skip_reason(text));
        return;
    }
    if rest.starts_with("allocation failed; skip parking") {
        refused(st, "alloc");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    const PARK: &str = "strata serve: conversation cache: parked 2000 tokens in 12.5 ms; parked=1 bytes=1048576 evictions=0 snapshot_bytes=1048576 reused_kv_bytes=0";
    const RESTORE: &str = "strata serve: conversation cache: restored 2000 tokens (continued) in 3.1 ms; parked=0 bytes=0";

    #[test]
    fn park_and_restore_update_the_counters() {
        let mut st = ConvCacheStats::default();
        parse_line(PARK, &mut st, 100.0);
        assert_eq!((st.parked, st.bytes, st.parks, st.restores, st.evictions), (1, 1048576, 1, 0, 0));
        assert_eq!(st.last_event.as_deref(), Some("parked"));
        assert_eq!(st.last_tokens, Some(2000));
        assert_eq!(st.last_at, Some(100.0));

        parse_line(RESTORE, &mut st, 200.0);
        assert_eq!((st.parked, st.bytes, st.parks, st.restores), (0, 0, 1, 1));
        assert_eq!(st.last_event.as_deref(), Some("restored"));
        assert_eq!(st.last_at, Some(200.0));
    }

    #[test]
    fn skipped_is_a_refusal_not_a_park() {
        let mut st = ConvCacheStats::default();
        let line = "strata serve: conversation cache: skipped 500 tokens in 1.0 ms; parked=2 bytes=4096 evictions=3 snapshot_bytes=4096 reused_kv_bytes=0";
        parse_line(line, &mut st, 1.0);
        assert_eq!((st.parked, st.bytes, st.evictions, st.parks, st.restores), (2, 4096, 3, 0, 0));
        assert_eq!(st.refused.get("put"), Some(&1));
        assert_eq!(st.refused_total, 1);
        assert_eq!(st.last_refused.as_deref(), Some("put"));
        assert_eq!(st.last_event, None);
    }

    #[test]
    fn dropped_and_skip_lines_are_parsed() {
        let mut st = ConvCacheStats::default();
        parse_line(
            "strata serve: conversation cache: dropped 1 superseded copy of this conversation; parked=4",
            &mut st,
            1.0,
        );
        assert_eq!(st.parked, 4);
        parse_line(
            "strata serve: conversation cache: skip parking (snapshot 900 MiB exceeds available budget)",
            &mut st,
            1.0,
        );
        assert_eq!(st.refused.get("budget"), Some(&1));
        parse_line(
            "strata serve: conversation cache: skip parking (physical RAM admission; need 10 MiB plus 2560 MiB floor, evicted 0, 2 still parked)",
            &mut st,
            1.0,
        );
        assert_eq!(st.refused.get("ram_floor"), Some(&1));
        parse_line("strata serve: conversation cache: allocation failed; skip parking", &mut st, 1.0);
        assert_eq!(st.refused.get("alloc"), Some(&1));
        assert_eq!(st.refused_total, 3);
        assert_eq!(st.last_refused.as_deref(), Some("alloc"));
    }

    #[test]
    fn cleared_line_zeroes_parked_but_keeps_history() {
        let mut st = ConvCacheStats::default();
        parse_line(PARK, &mut st, 1.0);
        parse_line(RESTORE, &mut st, 2.0);
        parse_line(PARK, &mut st, 3.0);
        parse_line(
            "strata serve: after non-finite logits (#879): the restored session replaces the live one; dropped 1 parked conversation",
            &mut st,
            4.0,
        );
        assert_eq!((st.parked, st.bytes), (0, 0));
        assert_eq!((st.parks, st.restores), (2, 1));
    }

    #[test]
    fn tracker_reads_only_new_complete_lines() {
        let path = std::env::temp_dir().join(format!(
            "strata-conv-cache-{}-{}.log",
            std::process::id(),
            unix_now() as u64
        ));
        std::fs::write(&path, "old line\n").unwrap();
        let tracker = ConvCacheTracker::new();
        tracker.reset(1, Some(&path));
        assert_eq!(tracker.snapshot(1).parks, 0);

        let mut f = std::fs::OpenOptions::new().append(true).open(&path).unwrap();
        writeln!(f, "{PARK}").unwrap();
        let s = tracker.snapshot(1);
        assert_eq!((s.parked, s.bytes, s.parks), (1, 1048576, 1));

        write!(f, "strata serve: conversation cache: parked 10 tokens in 1.0 ms; parked=2 bytes=2").unwrap();
        assert_eq!(tracker.snapshot(1).parked, 1, "a partial line is not parsed yet");
        writeln!(f, " evictions=5").unwrap();
        let s = tracker.snapshot(1);
        assert_eq!((s.parked, s.bytes, s.evictions, s.parks), (2, 2, 5, 2));

        let s = tracker.snapshot(2);
        assert_eq!((s.parked, s.parks), (0, 0), "a new engine generation starts from zero");
        let _ = std::fs::remove_file(&path);
    }
}
