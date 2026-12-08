//! Tokenizer: byte-level BPE read from the model's GGUF.
//!
//! `bpe::Tokenizer` is the real implementation (`tokenizer.ggml.*` + the Qwen3.5/Qwen2 split
//! rules).  `CharTokenizer` is a deterministic stand-in for the HTTP path when no weights are
//! present (tests, `--dry-run`); it is never selected for a real model.

pub mod bpe;
pub mod gguf;

pub use bpe::{TokenKind, Tokenizer, TokenizerError};
pub use gguf::{Gguf, GgufError, MetaValue};

/// Deterministic stand-in: one Unicode scalar per token id.
#[derive(Debug, Clone)]
pub struct CharTokenizer {
    bos: u32,
    eos: Vec<u32>,
}

impl CharTokenizer {
    pub fn new(bos: u32, eos: Vec<u32>) -> Self {
        Self { bos, eos }
    }

    pub fn encode(&self, text: &str) -> Vec<u32> {
        text.chars().map(|c| c as u32).collect()
    }

    pub fn decode(&self, ids: &[u32]) -> String {
        ids.iter().filter_map(|&id| char::from_u32(id)).collect()
    }

    pub fn eos_ids(&self) -> &[u32] {
        &self.eos
    }

    pub fn bos_id(&self) -> u32 {
        self.bos
    }
}

impl Default for CharTokenizer {
    fn default() -> Self {
        Self::new(1, vec![2])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn char_round_trip() {
        let t = CharTokenizer::default();
        let ids = t.encode("hi");
        assert_eq!(t.decode(&ids), "hi");
    }
}
