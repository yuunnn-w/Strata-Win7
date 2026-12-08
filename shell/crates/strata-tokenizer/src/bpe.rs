//! Byte-level BPE, as llama.cpp reads it from a GGUF (`tokenizer.ggml.model = "gpt2"`).
//!
//! The pre-tokenizer rule follows `tokenizer.ggml.pre`:
//!
//! * `qwen4` / `qwen35`: the Qwen3.5 split rule (Unicode marks included, contractions spelled out),
//!   with **ignore_merges** on for `qwen4`: a piece already in the vocabulary is one token.
//! * `qwen2`: the same rule without `\p{M}` (Qwen2 / Qwen3-Next).
//!
//! Ported from upstream `terminal/tools/strata_tokenizer.py` (the reference checked against the
//! model's HF oracle), including its two subtleties:
//!
//! 1. merges apply by **lowest rank**, not in list order;
//! 2. `ignore_merges` compares the **byte-mapped** piece with the vocabulary, not the raw text.

use std::collections::HashMap;
use std::path::Path;

use fancy_regex::Regex;

use crate::gguf::{Gguf, MetaValue};

#[derive(Debug, thiserror::Error)]
pub enum TokenizerError {
    #[error("gguf: {0}")]
    Gguf(#[from] crate::gguf::GgufError),
    #[error("the GGUF does not carry a tokenizer ({0} is missing)")]
    Missing(&'static str),
    #[error("unsupported tokenizer model {0:?} (expected \"gpt2\")")]
    Model(String),
    #[error("unsupported pre-tokenizer {0:?}; this shell does not know how it splits text")]
    PreTokenizer(String),
    #[error("vocabulary has duplicate tokens: {0} entries, {1} unique")]
    Duplicate(usize, usize),
    #[error("merge {0:?} is not a pair of vocabulary tokens")]
    BadMerge(String),
    #[error("the pre-tokenizer regex is invalid: {0}")]
    Regex(String),
    #[error("BPE produced a token outside the vocabulary: {0:?}")]
    OutOfVocab(String),
}

/// The Qwen3.5 split rule, from llama.cpp `LLAMA_VOCAB_PRE_TYPE_QWEN35`.
pub const QWEN35_PATTERN: &str = concat!(
    r"(?:'[sS]|'[tT]|'[rR][eE]|'[vV][eE]|'[mM]|'[lL][lL]|'[dD])",
    r"|[^\r\n\p{L}\p{N}]?[\p{L}\p{M}]+",
    r"|\p{N}",
    r"| ?[^\s\p{L}\p{M}\p{N}]+[\r\n]*",
    r"|\s*[\r\n]+",
    r"|\s+(?!\S)",
    r"|\s+"
);

/// The Qwen2 split rule: Qwen3.5 without `\p{M}`.
pub const QWEN2_PATTERN: &str = concat!(
    r"(?:'[sS]|'[tT]|'[rR][eE]|'[vV][eE]|'[mM]|'[lL][lL]|'[dD])",
    r"|[^\r\n\p{L}\p{N}]?\p{L}+",
    r"|\p{N}",
    r"| ?[^\s\p{L}\p{N}]+[\r\n]*",
    r"|\s*[\r\n]+",
    r"|\s+(?!\S)",
    r"|\s+"
);

/// `tokenizer.ggml.pre` values that split like `qwen35`.
const QWEN35_PRES: &[&str] = &["qwen35", "qwen4"];
/// `qwen4` splits like qwen35 but with ignore-merges on (llama.cpp `src/llama-vocab.cpp`).
const IGNORE_MERGES_PRES: &[&str] = &["qwen4"];

/// Which literals the scanner may turn into single ids.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SpecialMode {
    /// Data: no literal at all (the model's encoder for message content).
    None,
    /// Scaffolding: CONTROL tokens when the flag is set, USER_DEFINED ones always (llama.cpp).
    UserDefinedAlways(bool),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenKind {
    Normal,
    Unknown,
    Control,
    UserDefined,
    Unused,
    Byte,
    Other(u32),
}

impl TokenKind {
    fn from_gguf(v: u32) -> Self {
        match v {
            1 => Self::Normal,
            2 => Self::Unknown,
            3 => Self::Control,
            4 => Self::UserDefined,
            5 => Self::Unused,
            6 => Self::Byte,
            other => Self::Other(other),
        }
    }

    /// CONTROL tokens match only with `parse_special`; USER_DEFINED ones match always (llama.cpp).
    fn is_special(self) -> bool {
        matches!(self, Self::Control | Self::UserDefined)
    }
}

/// The GPT-2 byte↔unicode table: every byte becomes one printable char, so BPE can work on `char`s.
fn byte_to_unicode_table() -> [char; 256] {
    let mut bs: Vec<u32> = (b'!'.to_ascii_lowercase() as u32..=b'~' as u32).collect();
    bs.extend(b'\xa1' as u32..=b'\xac' as u32);
    bs.extend(b'\xae' as u32..=b'\xff' as u32);
    let mut cs = bs.clone();
    let mut n = 0u32;
    for b in 0..256u32 {
        if !bs.contains(&b) {
            bs.push(b);
            cs.push(256 + n);
            n += 1;
        }
    }
    let mut table = ['\0'; 256];
    for (b, c) in bs.into_iter().zip(cs) {
        table[b as usize] = char::from_u32(c).unwrap_or('\u{fffd}');
    }
    table
}

pub struct Tokenizer {
    tokens: Vec<String>,
    kinds: Vec<TokenKind>,
    vocab: HashMap<String, u32>,
    /// `(left, right) -> (rank, merged id)`
    merges: HashMap<(u32, u32), (u32, u32)>,
    pre: String,
    ignore_merges: bool,
    split: Regex,
    /// Special literals: (text, id, matches without `parse_special`), sorted longest first.
    specials: Vec<(String, u32, bool)>,
    /// First char of each special literal -> indices into `specials`, so the scan is cheap.
    special_first: HashMap<char, Vec<usize>>,
    byte_to_char: [char; 256],
    char_to_byte: HashMap<char, u8>,
    bos: Option<u32>,
    eos: Vec<u32>,
    add_bos: bool,
    /// Piece → ids. A chat resends its whole history every turn, so the same pieces repeat.
    cache: std::sync::Mutex<HashMap<String, Vec<u32>>>,
    cache_max: usize,
}

impl Tokenizer {
    pub fn from_gguf(path: impl AsRef<Path>) -> Result<Self, TokenizerError> {
        let g = Gguf::open(path)?;
        Self::from_metadata(&g)
    }

    pub fn from_metadata(g: &Gguf) -> Result<Self, TokenizerError> {
        let model = g.get_str("tokenizer.ggml.model").unwrap_or("gpt2");
        if model != "gpt2" {
            return Err(TokenizerError::Model(model.to_string()));
        }
        let tokens_value = g
            .get("tokenizer.ggml.tokens")
            .ok_or(TokenizerError::Missing("tokenizer.ggml.tokens"))?;
        let tokens: Vec<String> = tokens_value
            .as_array()
            .ok_or(TokenizerError::Missing("tokenizer.ggml.tokens"))?
            .iter()
            .map(|v| v.as_str().unwrap_or_default().to_string())
            .collect();
        let merges_value = g
            .get("tokenizer.ggml.merges")
            .ok_or(TokenizerError::Missing("tokenizer.ggml.merges"))?;
        let merges: Vec<String> = merges_value
            .as_array()
            .ok_or(TokenizerError::Missing("tokenizer.ggml.merges"))?
            .iter()
            .map(|v| v.as_str().unwrap_or_default().to_string())
            .collect();
        let kinds: Vec<TokenKind> = g
            .get("tokenizer.ggml.token_type")
            .and_then(MetaValue::as_array)
            .map(|a| {
                a.iter()
                    .map(|v| TokenKind::from_gguf(v.as_u64().unwrap_or(1) as u32))
                    .collect()
            })
            .unwrap_or_default();
        let pre = g.get_str("tokenizer.ggml.pre").unwrap_or("qwen35").to_string();
        let mut eos = Vec::new();
        for key in ["tokenizer.ggml.eos_token_id", "tokenizer.ggml.eot_token_id"] {
            if let Some(id) = g.get_u64(key) {
                eos.push(id as u32);
            }
        }
        let bos = g.get_u64("tokenizer.ggml.bos_token_id").map(|v| v as u32);
        let add_bos = g
            .get("tokenizer.ggml.add_bos_token")
            .and_then(MetaValue::as_bool)
            .unwrap_or(false);
        let mut tk = Self::new(tokens, merges, kinds, pre, Vec::new())?;
        tk.bos = bos;
        tk.eos = eos;
        tk.add_bos = add_bos;
        Ok(tk)
    }

    /// Build from the pieces the GGUF stores (also used by tests and by the HF fallback).
    pub fn new(
        tokens: Vec<String>,
        merges: Vec<String>,
        kinds: Vec<TokenKind>,
        pre: String,
        extra_specials: Vec<(String, u32)>,
    ) -> Result<Self, TokenizerError> {
        let mut vocab = HashMap::with_capacity(tokens.len());
        for (i, t) in tokens.iter().enumerate() {
            if vocab.insert(t.clone(), i as u32).is_some() {
                return Err(TokenizerError::Duplicate(tokens.len(), vocab.len()));
            }
        }
        let pattern = if QWEN35_PRES.contains(&pre.as_str()) {
            QWEN35_PATTERN
        } else if pre == "qwen2" {
            QWEN2_PATTERN
        } else {
            return Err(TokenizerError::PreTokenizer(pre.clone()));
        };
        let split = Regex::new(pattern).map_err(|e| TokenizerError::Regex(e.to_string()))?;

        let mut rank_map = HashMap::with_capacity(merges.len());
        for (rank, m) in merges.iter().enumerate() {
            let mut parts = m.split(' ');
            let (a, b) = match (parts.next(), parts.next(), parts.next()) {
                (Some(a), Some(b), None) => (a, b),
                _ => return Err(TokenizerError::BadMerge(m.clone())),
            };
            let (ia, ib, iab) = match (vocab.get(a), vocab.get(b), vocab.get(&format!("{a}{b}"))) {
                (Some(&ia), Some(&ib), Some(&iab)) => (ia, ib, iab),
                _ => return Err(TokenizerError::BadMerge(m.clone())),
            };
            rank_map.insert((ia, ib), (rank as u32, iab));
        }

        let mut specials: Vec<(String, u32, bool)> = Vec::new();
        let mut kinds = kinds;
        kinds.resize(tokens.len(), TokenKind::Normal);
        for (i, t) in tokens.iter().enumerate() {
            if kinds[i].is_special() {
                specials.push((t.clone(), i as u32, kinds[i] == TokenKind::UserDefined));
            }
        }
        for (text, id) in extra_specials {
            if !specials.iter().any(|s| s.1 == id) {
                specials.push((text, id, false));
            }
        }
        specials.sort_by(|a, b| b.0.len().cmp(&a.0.len()).then(a.1.cmp(&b.1)));
        let mut special_first: HashMap<char, Vec<usize>> = HashMap::new();
        for (i, (text, _, _)) in specials.iter().enumerate() {
            if let Some(c) = text.chars().next() {
                special_first.entry(c).or_default().push(i);
            }
        }

        let byte_to_char = byte_to_unicode_table();
        let char_to_byte = byte_to_char.iter().enumerate().map(|(b, &c)| (c, b as u8)).collect();
        let ignore_merges = IGNORE_MERGES_PRES.contains(&pre.as_str());

        Ok(Self {
            tokens,
            kinds,
            vocab,
            merges: rank_map,
            pre,
            ignore_merges,
            split,
            specials,
            special_first,
            byte_to_char,
            char_to_byte,
            bos: None,
            eos: Vec::new(),
            add_bos: false,
            cache: std::sync::Mutex::new(HashMap::new()),
            cache_max: 65_536,
        })
    }

    pub fn len(&self) -> usize {
        self.tokens.len()
    }

    pub fn is_empty(&self) -> bool {
        self.tokens.is_empty()
    }

    pub fn pre(&self) -> &str {
        &self.pre
    }

    pub fn eos_ids(&self) -> &[u32] {
        &self.eos
    }

    pub fn bos_id(&self) -> Option<u32> {
        self.bos
    }

    pub fn add_bos(&self) -> bool {
        self.add_bos
    }

    pub fn token(&self, id: u32) -> Option<&str> {
        self.tokens.get(id as usize).map(String::as_str)
    }

    pub fn token_kind(&self, id: u32) -> Option<TokenKind> {
        self.kinds.get(id as usize).copied()
    }

    /// The id of a literal token (a control tag such as `<|im_start|>`), when the vocabulary has it.
    pub fn id_of(&self, literal: &str) -> Option<u32> {
        self.vocab.get(literal).copied()
    }

    /// Whether `id` is a control/user-defined token (not decodable text in the usual sense).
    pub fn is_special(&self, id: u32) -> bool {
        self.kinds.get(id as usize).map(|k| k.is_special()).unwrap_or(false)
    }

    /// Encode `text`.  With `parse_special`, control tokens (`<|im_start|>`, …) become single ids;
    /// user-defined ones (`<tool_call>`, ` thinking`, …) always do, as llama.cpp has it.
    pub fn encode(&self, text: &str, parse_special: bool) -> Vec<u32> {
        self.encode_mode(text, SpecialMode::UserDefinedAlways(parse_special))
    }

    /// Encode message data: no special literal is recognized, not even a USER_DEFINED one.
    ///
    /// Qwen4's reference encoder tokenizes message data with `allow_special=False`, and the model
    /// was trained on those ids: a user who types a control tag gets ordinary text tokens.  The
    /// `literal_tags_in_user` golden vector pins this; llama.cpp's tokenizer alone would match a
    /// USER_DEFINED token even there.
    pub fn encode_data(&self, text: &str) -> Vec<u32> {
        self.encode_mode(text, SpecialMode::None)
    }

    fn encode_mode(&self, text: &str, mode: SpecialMode) -> Vec<u32> {
        let mut out = Vec::new();
        let bytes = text.as_bytes();
        let mut text_start = 0usize;
        let mut i = 0usize;
        while i < bytes.len() {
            let c = match text[i..].chars().next() {
                Some(c) => c,
                None => break,
            };
            let mut matched: Option<(usize, u32)> = None; // (byte length, id)
            if let Some(candidates) = self.special_first.get(&c) {
                for &ci in candidates {
                    let (lit, id, always) = &self.specials[ci];
                    let allowed = match mode {
                        SpecialMode::None => false,
                        SpecialMode::UserDefinedAlways(parse_control) => *always || parse_control,
                    };
                    if !allowed {
                        continue;
                    }
                    if text[i..].starts_with(lit.as_str()) {
                        matched = Some((lit.len(), *id));
                        break; // `specials` is longest-first
                    }
                }
            }
            if let Some((len, id)) = matched {
                if text_start < i {
                    self.encode_plain(&text[text_start..i], &mut out);
                }
                out.push(id);
                i += len;
                text_start = i;
            } else {
                i += c.len_utf8();
            }
        }
        if text_start < text.len() {
            self.encode_plain(&text[text_start..], &mut out);
        }
        out
    }

    fn encode_plain(&self, text: &str, out: &mut Vec<u32>) {
        for m in self.split.find_iter(text) {
            match m {
                Ok(m) => self.encode_piece(m.as_str(), out),
                Err(_) => self.encode_piece(text, out),
            }
        }
    }

    fn encode_piece(&self, piece: &str, out: &mut Vec<u32>) {
        if let Some(ids) = self.cache.lock().ok().and_then(|c| c.get(piece).cloned()) {
            out.extend(ids);
            return;
        }
        let mut mapped = String::with_capacity(piece.len());
        for b in piece.bytes() {
            mapped.push(self.byte_to_char[b as usize]);
        }
        let ids = if self.ignore_merges && self.vocab.contains_key(&mapped) {
            vec![self.vocab[&mapped]]
        } else {
            self.bpe(&mapped)
        };
        if piece.len() <= 256 {
            if let Ok(mut c) = self.cache.lock() {
                if c.len() < self.cache_max {
                    c.insert(piece.to_string(), ids.clone());
                }
            }
        }
        out.extend(ids);
    }

    /// Merge by lowest rank.  Symbols are vocabulary ids, so a merge lookup is one hash of two ints.
    fn bpe(&self, mapped: &str) -> Vec<u32> {
        let mut parts: Vec<Option<u32>> = mapped
            .chars()
            .map(|c| {
                let b = self.char_to_byte[&c];
                let s = self.byte_to_char[b as usize].to_string();
                self.vocab[&s]
            })
            .map(Some)
            .collect();
        let n = parts.len();
        if n <= 64 {
            while parts.len() > 1 {
                let mut best: Option<(usize, u32)> = None; // (index, rank)
                for i in 0..parts.len() - 1 {
                    let (a, b) = match (parts[i], parts[i + 1]) {
                        (Some(a), Some(b)) => (a, b),
                        _ => continue,
                    };
                    if let Some(&(rank, _)) = self.merges.get(&(a, b)) {
                        if best.map_or(true, |(_, r)| rank < r) {
                            best = Some((i, rank));
                        }
                    }
                }
                let Some((i, _)) = best else { break };
                let (a, b) = (parts[i].unwrap(), parts[i + 1].unwrap());
                let merged = self.merges[&(a, b)].1;
                parts[i] = Some(merged);
                parts[i + 1] = None;
                parts = parts.into_iter().flatten().map(Some).collect();
            }
            return parts.into_iter().flatten().collect();
        }
        // Long piece (a CJK run, a base64 blob): a heap over (rank, position), stale entries skipped.
        let mut parts: Vec<Option<u32>> = parts;
        let mut nxt: Vec<i64> = (1..n as i64).chain(std::iter::once(-1)).collect();
        let mut prv: Vec<i64> = (-1..n as i64 - 1).collect();
        let mut heap = std::collections::BinaryHeap::new();
        for i in 0..n.saturating_sub(1) {
            if let (Some(a), Some(b)) = (parts[i], parts[i + 1]) {
                if let Some(&(rank, _)) = self.merges.get(&(a, b)) {
                    heap.push(std::cmp::Reverse((rank, i as u32, a, b)));
                }
            }
        }
        while let Some(std::cmp::Reverse((_, i, left, right))) = heap.pop() {
            let i = i as usize;
            let j = nxt[i];
            if parts[i] != Some(left) || j < 0 || parts[j as usize] != Some(right) {
                continue;
            }
            let j = j as usize;
            let merged = self.merges[&(left, right)].1;
            parts[i] = Some(merged);
            parts[j] = None;
            let k = nxt[j];
            nxt[i] = k;
            if k >= 0 {
                prv[k as usize] = i as i64;
                if let Some(b) = parts[k as usize] {
                    if let Some(&(rank, _)) = self.merges.get(&(merged, b)) {
                        heap.push(std::cmp::Reverse((rank, i as u32, merged, b)));
                    }
                }
            }
            let p = prv[i];
            if p >= 0 {
                if let Some(a) = parts[p as usize] {
                    if let Some(&(rank, _)) = self.merges.get(&(a, merged)) {
                        heap.push(std::cmp::Reverse((rank, p as u32, a, merged)));
                    }
                }
            }
        }
        parts.into_iter().flatten().collect()
    }

    /// Decode ids to text.  Special tokens decode to their literal spelling; an incomplete UTF-8
    /// sequence at the end of a stream is replaced, so callers that stream should buffer partial
    /// characters themselves (see `decode_incremental`).
    pub fn decode(&self, ids: &[u32]) -> String {
        let mut bytes = Vec::new();
        for &id in ids {
            let Some(tok) = self.tokens.get(id as usize) else {
                continue;
            };
            if self
                .kinds
                .get(id as usize)
                .map(|k| k.is_special())
                .unwrap_or(false)
            {
                bytes.extend_from_slice(tok.as_bytes());
                continue;
            }
            for c in tok.chars() {
                if let Some(&b) = self.char_to_byte.get(&c) {
                    bytes.push(b);
                } else {
                    let mut buf = [0u8; 4];
                    bytes.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
                }
            }
        }
        String::from_utf8_lossy(&bytes).into_owned()
    }

    /// Decode a stream one token at a time, holding back an incomplete UTF-8 suffix until the rest
    /// arrives.  `flush` on the last token.
    pub fn decode_incremental(&self, ids: &[u32], pending: &mut Vec<u8>, flush: bool) -> String {
        for &id in ids {
            let Some(tok) = self.tokens.get(id as usize) else {
                continue;
            };
            if self
                .kinds
                .get(id as usize)
                .map(|k| k.is_special())
                .unwrap_or(false)
            {
                pending.extend_from_slice(tok.as_bytes());
                continue;
            }
            for c in tok.chars() {
                if let Some(&b) = self.char_to_byte.get(&c) {
                    pending.push(b);
                } else {
                    let mut buf = [0u8; 4];
                    pending.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
                }
            }
        }
        let cut = if flush {
            pending.len()
        } else {
            match std::str::from_utf8(pending) {
                Ok(_) => pending.len(),
                Err(e) => e.valid_up_to(),
            }
        };
        let text = String::from_utf8_lossy(&pending[..cut]).into_owned();
        pending.drain(..cut);
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gguf;

    /// A tiny BPE vocabulary: every byte as the GPT-2 mapping, then merges building "hello".
    fn small() -> Tokenizer {
        let b2u = byte_to_unicode_table();
        let mut tokens: Vec<String> = (0..256).map(|b| b2u[b].to_string()).collect();
        let mut merges = Vec::new();
        for (a, b) in [("h", "e"), ("he", "l"), ("hel", "l"), ("hell", "o")] {
            merges.push(format!("{a} {b}"));
            tokens.push(format!("{a}{b}"));
        }
        // Added specials, as a GGUF stores them: CONTROL and USER_DEFINED.
        tokens.push("<|im_start|>".into());
        tokens.push("<|im_end|>".into());
        tokens.push("<tool_call>".into());
        let mut kinds: Vec<TokenKind> = vec![TokenKind::Normal; tokens.len()];
        kinds[260] = TokenKind::Control;
        kinds[261] = TokenKind::Control;
        kinds[262] = TokenKind::UserDefined;
        Tokenizer::new(tokens, merges, kinds, "qwen4".into(), Vec::new()).unwrap()
    }

    #[test]
    fn byte_mapping_is_bijective() {
        let t = small();
        for (b, &c) in t.byte_to_char.iter().enumerate() {
            assert_eq!(t.char_to_byte[&c], b as u8);
        }
        let bytes: Vec<u8> = (0..=255).collect();
        assert_eq!(t.decode(&(0..256u32).collect::<Vec<_>>()), String::from_utf8_lossy(&bytes));
    }

    #[test]
    fn merges_by_lowest_rank() {
        let t = small();
        let ids = t.encode("hello", false);
        assert_eq!(t.decode(&ids), "hello");
        // ignore_merges: the whole byte-mapped piece "hello" is in the vocabulary as the last merge.
        assert_eq!(ids.len(), 1);
        assert_eq!(t.token(ids[0]), Some("hello"));
    }

    #[test]
    fn unknown_text_round_trips_through_bytes() {
        let t = small();
        for text in ["héllo", "日本語", "a b\tc\n", "🙂"] {
            let ids = t.encode(text, false);
            assert_eq!(t.decode(&ids), text, "round trip {text:?}");
        }
    }

    #[test]
    fn control_tokens_need_parse_special() {
        let t = small();
        let on = t.encode("a<|im_end|>b", true);
        assert!(on.iter().any(|&id| id == 261), "control token matched with parse_special");
        let off = t.encode("a<|im_end|>b", false);
        assert!(!off.iter().any(|&id| id == 261), "control token not matched without parse_special");
        assert_eq!(t.decode(&off), "a<|im_end|>b");
    }

    #[test]
    fn user_defined_tokens_always_match() {
        let t = small();
        let off = t.encode("x<tool_call>y", false);
        assert!(off.iter().any(|&id| id == 262));
        assert_eq!(t.decode(&off), "x<tool_call>y");
    }

    #[test]
    fn incremental_decode_holds_partial_utf8() {
        let t = small();
        let ids = t.encode("日本", false);
        let mut pending = Vec::new();
        let mut text = String::new();
        for (i, id) in ids.iter().enumerate() {
            text.push_str(&t.decode_incremental(&[*id], &mut pending, i + 1 == ids.len()));
        }
        assert_eq!(text, "日本");
        assert!(pending.is_empty());
    }

    #[test]
    fn reads_a_constructed_gguf() {
        // Build the same small tokenizer as a GGUF metadata block and load it.
        let t = small();
        let mut tokens = Vec::new();
        let mut kinds = Vec::new();
        for (i, tok) in t.tokens.iter().enumerate() {
            tokens.push(MetaValue::String(tok.clone()));
            kinds.push(MetaValue::I32(match t.kinds[i] {
                TokenKind::Control => 3,
                TokenKind::UserDefined => 4,
                _ => 1,
            }));
        }
        let merges: Vec<MetaValue> = {
            let mut pairs: Vec<((u32, u32), (u32, u32))> =
                t.merges.iter().map(|(k, v)| (*k, *v)).collect();
            pairs.sort_by_key(|(_, (rank, _))| *rank);
            pairs
                .iter()
                .map(|((a, b), _)| {
                    MetaValue::String(format!("{} {}", t.tokens[*a as usize], t.tokens[*b as usize]))
                })
                .collect()
        };
        let mut md = std::collections::BTreeMap::new();
        md.insert("tokenizer.ggml.model".to_string(), MetaValue::String("gpt2".into()));
        md.insert("tokenizer.ggml.pre".to_string(), MetaValue::String("qwen4".into()));
        md.insert("tokenizer.ggml.tokens".to_string(), MetaValue::Array(tokens));
        md.insert("tokenizer.ggml.token_type".to_string(), MetaValue::Array(kinds));
        md.insert("tokenizer.ggml.merges".to_string(), MetaValue::Array(merges));
        let g = gguf::Gguf {
            version: 3,
            tensor_count: 0,
            metadata: md,
        };
        let loaded = Tokenizer::from_metadata(&g).unwrap();
        assert_eq!(loaded.len(), t.len());
        assert_eq!(loaded.pre(), "qwen4");
        assert!(loaded.ignore_merges);
    }
}
