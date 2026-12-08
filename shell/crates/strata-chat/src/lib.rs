//! Chat protocol: OpenAI-compatible messages to the Qwen4 prompt segments.
//!
//! `render` is a port of Qwen4's reference encoder and reproduces the golden renderings in
//! `tests/data/qwen4-golden.json`.  Segments keep protocol delimiters and message data apart, so
//! user text can never become a control token.

pub mod render;

pub use render::{
    normalize_effort, python_json, render, ChatError, ChatMessage, RenderOptions, RenderedPrompt,
    Segment,
};
use serde_json::Value;

impl ChatMessage {
    pub fn new(role: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            role: role.into(),
            content: Some(Value::String(content.into())),
            ..Self::default()
        }
    }
}

/// The Qwen4 prompt as one string (protocol delimiters included).  The server encodes it with
/// special parsing on; `render` gives the segment list when anti-injection matters.
pub fn render_qwen_chatml(messages: &[ChatMessage], add_generation_prompt: bool) -> String {
    render(
        messages,
        None,
        &RenderOptions {
            add_generation_prompt,
            ..RenderOptions::default()
        },
    )
    .map(|p| p.text())
    .unwrap_or_default()
}
