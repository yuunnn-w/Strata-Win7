//! Sampling keys, stop sequences, and the streaming splitter (thinking → content → tool calls).

use serde_json::Value;

use crate::api::{ResponseFunction, ResponseToolCall};

/// The OpenAI sampling fields, mapped to the engine's `key=value` GEN keys
/// (upstream `StrataEngine.sampling_keys`, generic engine branch).
#[derive(Debug, Clone, Default)]
pub struct Sampling {
    pub temperature: Option<f64>,
    pub top_p: Option<f64>,
    pub top_k: Option<u32>,
    pub min_p: Option<f64>,
    pub presence_penalty: Option<f64>,
    pub frequency_penalty: Option<f64>,
    pub repetition_penalty: Option<f64>,
    pub penalty_last_n: Option<i64>,
    pub seed: Option<u64>,
    pub logprobs: Option<u32>,
    pub allowed_ids: Option<Vec<u32>>,
}

/// Python `repr(float)` style: `0.7`, `1.0`, `0.001`.
pub fn py_float(v: f64) -> String {
    if v.is_finite() && v.fract() == 0.0 && v.abs() < 1e16 {
        format!("{v:.1}")
    } else {
        format!("{v}")
    }
}

impl Sampling {
    pub fn engine_keys(&self) -> Vec<(String, String)> {
        let mut keys = Vec::new();
        if let Some(t) = self.temperature.filter(|t| *t > 0.0) {
            keys.push(("temperature".into(), py_float(t)));
        }
        if let Some(p) = self.top_p.filter(|p| *p < 1.0) {
            keys.push(("top_p".into(), py_float(p)));
        }
        if let Some(k) = self.top_k.filter(|k| *k >= 0) {
            // The engine's sampled path keeps at most 64 candidates: 0 ("off") and wider lists get all.
            keys.push(("top_k".into(), if (1..=64).contains(&k) { k } else { 64 }.to_string()));
        }
        if let Some(p) = self.min_p.filter(|p| *p > 0.0 && *p <= 1.0) {
            keys.push(("min_p".into(), py_float(p)));
        }
        let repeat_on = self.repetition_penalty.map_or(false, |v| v != 1.0);
        let freq_on = self.frequency_penalty.map_or(false, |v| v != 0.0);
        let present_on = self.presence_penalty.map_or(false, |v| v != 0.0);
        if let Some(v) = self.repetition_penalty.filter(|v| *v != 1.0) {
            keys.push(("penalty_repeat".into(), py_float(v)));
        }
        if let Some(v) = self.frequency_penalty.filter(|v| *v != 0.0) {
            keys.push(("penalty_freq".into(), py_float(v)));
        }
        if let Some(v) = self.presence_penalty.filter(|v| *v != 0.0) {
            keys.push(("penalty_present".into(), py_float(v)));
        }
        if repeat_on || freq_on || present_on {
            let n = self.penalty_last_n.filter(|n| *n > 0).unwrap_or(64);
            keys.push(("penalty_last_n".into(), n.to_string()));
        }
        if let Some(seed) = self.seed.filter(|s| *s > 0) {
            keys.push(("seed".into(), seed.to_string()));
        }
        if let Some(k) = self.logprobs {
            keys.push(("logprobs".into(), k.to_string()));
            if let Some(ids) = &self.allowed_ids {
                if !ids.is_empty() {
                    keys.push(("allowed".into(), ids.iter().map(u32::to_string).collect::<Vec<_>>().join(",")));
                }
            }
        }
        keys
    }
}

/// Client-side stop sequences: withhold the longest suffix that could begin a stop word.
pub struct StopMatcher {
    stops: Vec<String>,
    pending: String,
    hit: Option<String>,
}

impl StopMatcher {
    pub fn new(stops: Vec<String>) -> Self {
        Self {
            stops: stops.into_iter().filter(|s| !s.is_empty()).collect(),
            pending: String::new(),
            hit: None,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.stops.is_empty()
    }

    pub fn hit(&self) -> Option<&str> {
        self.hit.as_deref()
    }

    /// Feed decoded text; returns the part safe to emit now.
    pub fn push(&mut self, text: &str) -> String {
        if self.hit.is_some() {
            return String::new();
        }
        self.pending.push_str(text);
        if let Some((pos, stop)) = self
            .stops
            .iter()
            .filter_map(|s| self.pending.find(s).map(|p| (p, s.clone())))
            .min_by_key(|(p, s)| (*p, std::cmp::Reverse(s.len())))
        {
            self.hit = Some(stop);
            let out = self.pending[..pos].to_string();
            self.pending.clear();
            return out;
        }
        // Hold back the longest suffix that is a prefix of any stop.
        let mut hold = 0;
        for stop in &self.stops {
            let max = stop.len().min(self.pending.len());
            for n in (1..=max).rev() {
                // A stop word may be multi-byte; never slice it inside a character.
                if !stop.is_char_boundary(n) {
                    continue;
                }
                if self.pending.ends_with(&stop[..n]) {
                    hold = hold.max(n);
                    break;
                }
            }
        }
        let cut = self.pending.len() - hold;
        let out = self.pending[..cut].to_string();
        self.pending.drain(..cut);
        out
    }

    /// Whatever is still withheld at the end of the stream.
    pub fn flush(&mut self) -> String {
        if self.hit.is_some() {
            self.pending.clear();
            return String::new();
        }
        std::mem::take(&mut self.pending)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum StreamItem {
    Reasoning(String),
    Content(String),
    ToolCall(ResponseToolCall),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Finish {
    Stop,
    Length,
    ToolCalls,
    Cancel,
    Error,
}

impl Finish {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Stop => "stop",
            Self::Length => "length",
            Self::ToolCalls => "tool_calls",
            Self::Cancel => "cancel",
            Self::Error => "error",
        }
    }
}

/// Splits the engine's text stream into reasoning, content and tool-call items.
///
/// The prompt ends with ` thinking` (thinking on) or ` thinking` (off), so the model's first tokens
/// are reasoning until `</think>`.  Tool calls are Qwen's XML-ish
/// `<tool_call>\n<function=NAME>\n<parameter=K>\nV\n</parameter>\n</function>\n</tool_call>`.
pub struct StreamSplitter {
    in_reasoning: bool,
    think_pending: String,
    content_pending: String,
    /// Text captured from `<tool_call>` on, until `</tool_call>`.
    tool_buffer: Option<String>,
    tool_index: u32,
    /// Thinking is off: drop one leading `</think>` the model may still emit.
    strip_think_end: bool,
    pub calls: Vec<ResponseToolCall>,
}

impl StreamSplitter {
    pub fn new(thinking: bool) -> Self {
        Self {
            in_reasoning: thinking,
            think_pending: String::new(),
            content_pending: String::new(),
            tool_buffer: None,
            tool_index: 0,
            strip_think_end: !thinking,
            calls: Vec::new(),
        }
    }

    pub fn push(&mut self, text: &str) -> Vec<StreamItem> {
        let mut out = Vec::new();
        if text.is_empty() {
            return out;
        }
        if self.in_reasoning {
            self.think_pending.push_str(text);
            const THINK_END: &str = "</think";
            if let Some(pos) = self.think_pending.find(THINK_END) {
                // `</think` may arrive before its `>`; wait for the closing bracket.
                let after = &self.think_pending[pos..];
                let end_len = if after.starts_with("</think>") { 8 } else if after == "</think" { return out } else { 7 };
                let reasoning = self.think_pending[..pos].to_string();
                if !reasoning.is_empty() {
                    out.push(StreamItem::Reasoning(reasoning));
                }
                let rest = self.think_pending[pos + end_len..].to_string();
                self.think_pending.clear();
                self.in_reasoning = false;
                if !rest.is_empty() {
                    out.extend(self.push_content(&rest));
                }
                return out;
            }
            // Hold a suffix that may be the beginning of the closing tag.
            let keep = longest_suffix_that_is_prefix(&self.think_pending, "</think>");
            let cut = self.think_pending.len() - keep;
            if cut > 0 {
                let chunk = self.think_pending[..cut].to_string();
                self.think_pending.drain(..cut);
                out.push(StreamItem::Reasoning(chunk));
            }
            return out;
        }
        out.extend(self.push_content(text));
        out
    }

    fn push_content(&mut self, text: &str) -> Vec<StreamItem> {
        let mut out = Vec::new();
        if self.strip_think_end {
            self.content_pending.push_str(text);
            const CLOSE: &str = "</think";
            if let Some(rest) = self.content_pending.strip_prefix(CLOSE) {
                // `</think` then `>` may arrive in two pieces.
                if rest.is_empty() {
                    return out;
                }
                if let Some(after) = rest.strip_prefix('>') {
                    let rest = after.to_string();
                    self.content_pending.clear();
                    self.strip_think_end = false;
                    if rest.is_empty() {
                        return out;
                    }
                    return self.push_content(&rest);
                }
            }
            if CLOSE.starts_with(self.content_pending.as_str()) {
                return out; // a partial closing tag: wait for the rest
            }
            self.strip_think_end = false;
            let buffered = std::mem::take(&mut self.content_pending);
            return self.push_content(&buffered);
        }
        if let Some(buf) = self.tool_buffer.as_mut() {
            buf.push_str(text);
            return self.drain_tool(out);
        }
        self.content_pending.push_str(text);
        if let Some(pos) = self.content_pending.find("<tool_call>") {
            let before = self.content_pending[..pos].to_string();
            let after = self.content_pending[pos + "<tool_call>".len()..].to_string();
            self.content_pending.clear();
            if !before.is_empty() {
                out.push(StreamItem::Content(before));
            }
            self.tool_buffer = Some(after);
            return self.drain_tool(out);
        }
        // Hold a suffix that may be the start of a tool call.
        let keep = longest_suffix_that_is_prefix(&self.content_pending, "<tool_call>");
        let cut = self.content_pending.len() - keep;
        if cut > 0 {
            let chunk = self.content_pending[..cut].to_string();
            self.content_pending.drain(..cut);
            out.push(StreamItem::Content(chunk));
        }
        out
    }

    fn drain_tool(&mut self, mut out: Vec<StreamItem>) -> Vec<StreamItem> {
        let Some(buf) = self.tool_buffer.take() else { return out };
        if let Some(pos) = buf.find("</tool_call>") {
            let block = buf[..pos].to_string();
            let rest = buf[pos + "</tool_call>".len()..].to_string();
            if let Some(call) = self.parse_tool_call(&block) {
                out.push(StreamItem::ToolCall(call));
            }
            if !rest.is_empty() {
                out.extend(self.push_content(&rest));
            }
        } else {
            self.tool_buffer = Some(buf);
        }
        out
    }

    fn parse_tool_call(&mut self, block: &str) -> Option<ResponseToolCall> {
        let mut name = String::new();
        let mut args = serde_json::Map::new();
        let mut rest = block.trim();
        while let Some(start) = rest.find("<function=") {
            let after = &rest[start + "<function=".len()..];
            let Some(end) = after.find('>') else { break };
            name = after[..end].trim().to_string();
            rest = &after[end + 1..];
            while let Some(pstart) = rest.find("<parameter=") {
                let pafter = &rest[pstart + "<parameter=".len()..];
                let Some(pend) = pafter.find('>') else { break };
                let key = pafter[..pend].trim().to_string();
                let vrest = &pafter[pend + 1..];
                let vrest = vrest.trim_start_matches('\n');
                let Some(vend) = vrest.find("\n</parameter>") else { break };
                let value = vrest[..vend].to_string();
                args.insert(key, Value::String(value));
                rest = &vrest[vend + "\n</parameter>".len()..];
            }
        }
        if name.is_empty() {
            return None;
        }
        let call = ResponseToolCall {
            id: format!("call_{}", self.tool_index),
            kind: "function",
            function: ResponseFunction {
                name,
                arguments: Value::Object(args).to_string(),
            },
        };
        self.tool_index += 1;
        self.calls.push(call.clone());
        Some(call)
    }

    pub fn finish(mut self) -> Vec<StreamItem> {
        let mut out = Vec::new();
        if !self.think_pending.is_empty() {
            out.push(StreamItem::Reasoning(std::mem::take(&mut self.think_pending)));
        }
        if !self.content_pending.is_empty() {
            out.push(StreamItem::Content(std::mem::take(&mut self.content_pending)));
        }
        out
    }
}

fn longest_suffix_that_is_prefix(text: &str, tag: &str) -> usize {
    let max = tag.len().min(text.len());
    for n in (1..=max).rev() {
        if !tag.is_char_boundary(n) {
            continue;
        }
        if text.ends_with(&tag[..n]) {
            return n;
        }
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stop_matcher_holds_partial_words() {
        let mut m = StopMatcher::new(vec!["\nUser:".into()]);
        assert_eq!(m.push("hello"), "hello");
        assert_eq!(m.push(" wor"), " wor");
        assert_eq!(m.push("ld\nUs"), "ld");
        assert_eq!(m.push("er:"), "");
        assert_eq!(m.hit(), Some("\nUser:"));
        assert_eq!(m.flush(), "");
    }

    #[test]
    fn stop_matcher_survives_multibyte_stops() {
        // A stop word of several UTF-8 bytes must never be sliced mid-character.
        let mut m = StopMatcher::new(vec!["。".into(), "🐍".into()]);
        assert_eq!(m.push("你好"), "你好");
        assert_eq!(m.push("。rest"), "");
        assert_eq!(m.hit(), Some("。"));
        let mut m = StopMatcher::new(vec!["🐍".into()]);
        assert_eq!(m.push("a🐍b"), "a");
        assert_eq!(m.hit(), Some("🐍"));
    }

    #[test]
    fn splitter_separates_reasoning() {
        let mut s = StreamSplitter::new(true);
        assert_eq!(s.push("Let me "), vec![StreamItem::Reasoning("Let me ".into())]);
        assert_eq!(s.push("think.</thi"), vec![StreamItem::Reasoning("think.".into())]);
        assert_eq!(s.push("nk>Sunny"), vec![StreamItem::Content("Sunny".into())]);
    }

    #[test]
    fn splitter_parses_tool_calls() {
        let mut s = StreamSplitter::new(false);
        let text = "Hi<tool_call>\n<function=get_weather>\n<parameter=city>\nParis\n</parameter>\n</function>\n</tool_call>";
        let items = s.push(text);
        assert!(matches!(&items[0], StreamItem::Content(c) if c == "Hi"));
        let call = s.calls.first().expect("one call");
        assert_eq!(call.function.name, "get_weather");
        assert_eq!(call.function.arguments, "{\"city\":\"Paris\"}");
    }

    #[test]
    fn thinking_off_drops_a_leading_close_tag() {
        let mut s = StreamSplitter::new(false);
        assert_eq!(s.push("</think"), Vec::new());
        let items = s.push(">Hello");
        assert_eq!(items, vec![StreamItem::Content("Hello".into())]);
        // Without the tag, the text passes straight through.
        let mut s = StreamSplitter::new(false);
        assert_eq!(s.push("Hi"), vec![StreamItem::Content("Hi".into())]);
    }

    #[test]
    fn sampling_keys_match_the_engine() {
        let s = Sampling {
            temperature: Some(0.7),
            top_p: Some(0.8),
            top_k: Some(0),
            min_p: Some(0.05),
            presence_penalty: Some(1.5),
            ..Default::default()
        };
        let keys = s.engine_keys();
        assert!(keys.contains(&("temperature".into(), "0.7".into())));
        assert!(keys.contains(&("top_p".into(), "0.8".into())));
        assert!(keys.contains(&("top_k".into(), "64".into())));
        assert!(keys.contains(&("penalty_present".into(), "1.5".into())));
        assert!(keys.contains(&("penalty_last_n".into(), "64".into())));
    }
}
