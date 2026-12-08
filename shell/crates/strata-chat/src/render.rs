//! The Qwen4 chat protocol: messages → segments → token ids.
//!
//! This is a Rust port of Qwen's reference encoder (`encoding_qwen4.py`, shipped with the model)
//! and reproduces the 15 golden renderings upstream records in
//! `terminal/tests/data/qwen4/golden.json`.
//!
//! **Segments, not a flat string.**  Only protocol delimiters (`<|im_start|>`, `</think>`,
//! `<tool_call>`, …) may be recognized as control tokens; message data is encoded with special
//! parsing off, so a user who types `<|im_end|>` gets ordinary text, never a control token.  A
//! flat string cannot express that distinction (the `literal_tags_in_user` golden case fails on it).

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, thiserror::Error)]
pub enum ChatError {
    #[error("unsupported message role {0:?}; expected system, developer, user, assistant or tool")]
    Role(String),
    #[error("unsupported reasoning_effort {0:?}; expected xhigh, high, low or off")]
    Effort(String),
    #[error("conflicting thinking settings: enable_thinking={0:?} reasoning_effort={1:?}")]
    Conflict(Option<bool>, Option<String>),
    #[error("tool arguments are not valid JSON: {0}")]
    Arguments(String),
    #[error("unsupported tool spec")]
    ToolSpec,
    #[error("unsupported content part type {0:?}")]
    ContentPart(String),
    #[error("unsupported {0} value {1:?}")]
    Value(&'static str, String),
}

/// One contiguous chunk of the rendered conversation.  `allow_special` is `true` only for
/// scaffolding; data segments are tokenized with special parsing off.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Segment {
    pub text: String,
    pub allow_special: bool,
    pub trainable: bool,
    pub tag: &'static str,
}

impl Segment {
    fn protocol(text: impl Into<String>, tag: &'static str) -> Self {
        Self {
            text: text.into(),
            allow_special: true,
            trainable: false,
            tag,
        }
    }

    fn data(text: impl Into<String>, tag: &'static str, trainable: bool) -> Self {
        Self {
            text: text.into(),
            allow_special: false,
            trainable,
            tag,
        }
    }
}

/// An OpenAI-compatible message.  `content`, `tool_calls` and `reasoning_content` stay as JSON so
/// string and parts forms both work, as in the Python reference.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ChatMessage {
    pub role: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_content: Option<Value>,
    /// Qwen's alias for `reasoning_content`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<Value>,
}

#[derive(Debug, Clone, Default)]
pub struct RenderOptions {
    pub add_generation_prompt: bool,
    pub enable_thinking: Option<bool>,
    pub reasoning_effort: Option<String>,
    pub preserve_thinking: Option<bool>,
}

#[derive(Debug, Clone)]
pub struct RenderedPrompt {
    pub segments: Vec<Segment>,
}

impl RenderedPrompt {
    /// The flat string, for logs and tests.
    pub fn text(&self) -> String {
        self.segments.iter().map(|s| s.text.as_str()).collect()
    }

    /// Encode with any tokenizer that takes a `parse_special` flag.
    pub fn encode_with(&self, encode: impl Fn(&str, bool) -> Vec<u32>) -> Vec<u32> {
        let mut ids = Vec::new();
        for s in &self.segments {
            if s.text.is_empty() {
                continue;
            }
            ids.extend(encode(&s.text, s.allow_special));
        }
        ids
    }
}

pub const IM_START: &str = "<|im_start|>";
pub const IM_END: &str = "<|im_end|>";
pub const TOOL_CALL_O: &str = "<tool_call>";
pub const TOOL_CALL_C: &str = "</tool_call>";
pub const THINK_O: &str = "\u{3c}think\u{3e}";
pub const THINK_C: &str = "\u{3c}/think\u{3e}";

const DEFAULT_TOOL_SYSTEM: &str = "";
const TOOLS_PROSE: &str = "# Tools\n\nYou may call one or more functions to assist with the user query.\n\n\
You are provided with function signatures within <tools></tools> XML tags:\n<tools>\n";
const TOOLS_PROSE2: &str = "</tools>\n\nIf you choose to call a function, use exactly this format:\n";
const TOOL_FORMAT_EXAMPLE: &str = "<function={function-name}>\n<parameter={parameter-name}>\n\
{parameter-value}\n</parameter>\n</function>\n";

/// `enable_thinking` + `reasoning_effort` → the effective level.
pub fn normalize_effort(
    enable_thinking: Option<bool>,
    reasoning_effort: Option<&str>,
) -> Result<&'static str, ChatError> {
    if let Some(e) = reasoning_effort {
        if !matches!(e, "xhigh" | "high" | "low" | "off") {
            return Err(ChatError::Effort(e.to_string()));
        }
    }
    let (thinking, effort) = (enable_thinking, reasoning_effort);
    let out = match (thinking, effort) {
        (None, None) => "high",
        (None, Some(e)) => e,
        (Some(true), None) => "high",
        (Some(true), Some("off")) => return Err(ChatError::Conflict(thinking, effort.map(str::to_string))),
        (Some(true), Some(e)) => e,
        (Some(false), None) => "off",
        (Some(false), Some("off")) => "off",
        (Some(false), Some(_)) => return Err(ChatError::Conflict(thinking, effort.map(str::to_string))),
    };
    Ok(match out {
        "xhigh" => "xhigh",
        "high" => "high",
        "low" => "low",
        _ => "off",
    })
}

/// JSON as Python's `json.dumps(value, ensure_ascii=False)` writes it: `", "` and `": "` separators,
/// insertion order.  Tool schemas and argument values are compared against the model's own strings,
/// so the spacing matters.
pub fn python_json(value: &Value) -> String {
    match value {
        Value::Null => "null".to_string(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => serde_json::to_string(s).unwrap_or_else(|_| "\"\"".to_string()),
        Value::Array(items) => {
            let parts: Vec<String> = items.iter().map(python_json).collect();
            format!("[{}]", parts.join(", "))
        }
        Value::Object(map) => {
            let parts: Vec<String> = map
                .iter()
                .map(|(k, v)| {
                    format!(
                        "{}: {}",
                        serde_json::to_string(k).unwrap_or_else(|_| "\"\"".to_string()),
                        python_json(v)
                    )
                })
                .collect();
            format!("{{{}}}", parts.join(", "))
        }
    }
}

fn as_text(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        other => python_json(other),
    }
}

fn content_text(content: &Value) -> Option<String> {
    match content {
        Value::Null => None,
        Value::String(s) => Some(s.clone()),
        _ => Some(python_json(content)),
    }
}

/// The reference encoder's view of the messages: `developer` → `system`, `reasoning` →
/// `reasoning_content`, reasoning dropped before the last user turn when `preserve_thinking` is off,
/// and text-only tool results sorted to match their call order.
fn normalize_messages(messages: &[ChatMessage], preserve_thinking: Option<bool>) -> Result<Vec<ChatMessage>, ChatError> {
    let mut msgs: Vec<ChatMessage> = Vec::with_capacity(messages.len());
    for m in messages {
        let mut m = m.clone();
        if m.role == "developer" {
            m.role = "system".into();
        }
        if !matches!(m.role.as_str(), "system" | "user" | "assistant" | "tool") {
            return Err(ChatError::Role(m.role));
        }
        if m.reasoning_content.is_none() {
            if let Some(r) = m.reasoning.take() {
                m.reasoning_content = Some(r);
            }
        }
        msgs.push(m);
    }
    let preserve = preserve_thinking.unwrap_or(true);
    if !preserve {
        let last_user = msgs.iter().rposition(|m| m.role == "user").map(|i| i as i64).unwrap_or(-1);
        for (i, m) in msgs.iter_mut().enumerate() {
            if (i as i64) < last_user && m.role == "assistant" {
                m.reasoning_content = Some(Value::Array(Vec::new()));
            }
        }
    }
    reorder_tool_results(msgs)
}

fn tool_call_id_index(tool_calls: Option<&Value>) -> Vec<(String, usize)> {
    let mut out = Vec::new();
    if let Some(Value::Array(calls)) = tool_calls {
        for (pos, call) in calls.iter().enumerate() {
            let Some(obj) = call.as_object() else { continue };
            let Some(id) = obj.get("id").filter(|v| !v.is_null()) else { continue };
            let key = as_text(id);
            if out.iter().any(|(k, _)| *k == key) {
                continue;
            }
            out.push((key, pos + 1));
        }
    }
    out
}

fn reorder_tool_results(messages: Vec<ChatMessage>) -> Result<Vec<ChatMessage>, ChatError> {
    let mut out = Vec::with_capacity(messages.len());
    let mut index: Vec<(String, usize)> = Vec::new();
    let mut i = 0;
    while i < messages.len() {
        let m = &messages[i];
        if m.role == "assistant" {
            index = tool_call_id_index(m.tool_calls.as_ref());
            out.push(m.clone());
            i += 1;
            continue;
        }
        if m.role != "tool" {
            out.push(m.clone());
            i += 1;
            continue;
        }
        let mut run: Vec<(Option<usize>, usize, ChatMessage)> = Vec::new();
        let mut unresolved = false;
        let mut off = 0;
        while i < messages.len() && messages[i].role == "tool" {
            let tm = &messages[i];
            let cid = tm.tool_call_id.clone();
            let matched = cid.as_ref().and_then(|c| index.iter().find(|(k, _)| k == c)).map(|(_, p)| *p);
            if matched.is_none() {
                unresolved = true;
            }
            run.push((matched, off, tm.clone()));
            off += 1;
            i += 1;
        }
        if unresolved {
            out.extend(run.into_iter().map(|(_, _, m)| m));
        } else {
            run.sort_by_key(|(pos, off, _)| (*pos, *off));
            out.extend(run.into_iter().map(|(_, _, m)| m));
        }
    }
    Ok(out)
}

fn render_content(segments: &mut Vec<Segment>, content: Option<&Value>, tag: &'static str) -> Result<(), ChatError> {
    let Some(content) = content else { return Ok(()) };
    match content {
        Value::Null => Ok(()),
        Value::String(s) => {
            if !s.is_empty() {
                segments.push(Segment::data(s.clone(), tag, false));
            }
            Ok(())
        }
        Value::Array(parts) => {
            for part in parts {
                match part {
                    Value::String(s) => segments.push(Segment::data(s.clone(), tag, false)),
                    Value::Object(obj) => {
                        let ty = obj.get("type").and_then(Value::as_str).unwrap_or("");
                        match ty {
                            "text" => {
                                let text = obj.get("text").and_then(Value::as_str).unwrap_or("");
                                if !text.is_empty() {
                                    segments.push(Segment::data(text.to_string(), tag, false));
                                }
                            }
                            "image" | "image_url" => {
                                segments.push(Segment::protocol("<|vision_start|><|image_pad|><|vision_end|>", tag))
                            }
                            "video" | "video_url" => {
                                segments.push(Segment::protocol("<|vision_start|><|video_pad|><|vision_end|>", tag))
                            }
                            "audio" | "audio_url" => {
                                segments.push(Segment::protocol("<|audio_start|><|audio_pad|><|audio_end|>", tag))
                            }
                            other => return Err(ChatError::ContentPart(other.to_string())),
                        }
                    }
                    other => segments.push(Segment::data(as_text(other), tag, false)),
                }
            }
            Ok(())
        }
        other => {
            segments.push(Segment::data(python_json(other), tag, false));
            Ok(())
        }
    }
}

fn reasoning_to_text(reasoning: Option<&Value>) -> String {
    match reasoning {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(parts)) => {
            let mut out = String::new();
            for part in parts {
                match part {
                    Value::String(s) => out.push_str(s),
                    Value::Object(obj) => {
                        let ty = obj.get("type").and_then(Value::as_str);
                        if ty.is_none() || ty == Some("text") {
                            out.push_str(obj.get("text").and_then(Value::as_str).unwrap_or(""));
                        } else {
                            out.push_str(&as_text(part));
                        }
                    }
                    other => out.push_str(&as_text(other)),
                }
            }
            out
        }
        Some(other) => as_text(other),
    }
}

fn normalize_tools(tools: Option<&[Value]>) -> Result<Vec<Value>, ChatError> {
    let Some(tools) = tools else { return Ok(Vec::new()) };
    let mut out = Vec::new();
    for t in tools {
        let Value::Object(obj) = t else { return Err(ChatError::ToolSpec) };
        if obj.get("type").and_then(Value::as_str) == Some("function") && obj.contains_key("function") {
            out.push(t.clone());
        } else if let Some(f) = obj.get("function") {
            let mut m = serde_json::Map::new();
            m.insert("type".into(), Value::String("function".into()));
            m.insert("function".into(), f.clone());
            out.push(Value::Object(m));
        } else {
            let mut m = serde_json::Map::new();
            m.insert("type".into(), Value::String("function".into()));
            m.insert("function".into(), t.clone());
            out.push(Value::Object(m));
        }
    }
    Ok(out)
}

fn normalize_arguments(arguments: Option<&Value>) -> Result<Vec<(String, Value)>, ChatError> {
    let Some(arguments) = arguments else { return Ok(Vec::new()) };
    match arguments {
        Value::Null => Ok(Vec::new()),
        Value::String(s) => {
            if s.trim().is_empty() {
                return Ok(Vec::new());
            }
            match serde_json::from_str::<Value>(s) {
                Ok(Value::Object(map)) => Ok(map.into_iter().collect()),
                Ok(_) => Err(ChatError::Arguments(s.clone())),
                Err(_) => Err(ChatError::Arguments(s.clone())),
            }
        }
        Value::Object(map) => Ok(map.iter().map(|(k, v)| (k.clone(), v.clone())).collect()),
        Value::Array(items) => {
            let mut pairs = Vec::new();
            for item in items {
                match item {
                    Value::Object(map) => pairs.extend(map.iter().map(|(k, v)| (k.clone(), v.clone()))),
                    _ => return Err(ChatError::Arguments(python_json(item))),
                }
            }
            Ok(pairs)
        }
        other => Err(ChatError::Arguments(python_json(other))),
    }
}

fn tool_call_segments(call: &Value) -> Result<Vec<Segment>, ChatError> {
    let Value::Object(obj) = call else { return Err(ChatError::ToolSpec) };
    let (name, arguments) = match obj.get("function").and_then(Value::as_object) {
        Some(f) => (
            f.get("name").and_then(Value::as_str).unwrap_or("").to_string(),
            f.get("arguments"),
        ),
        None => (
            obj.get("name").and_then(Value::as_str).unwrap_or("").to_string(),
            obj.get("arguments"),
        ),
    };
    let pairs = normalize_arguments(arguments)?;
    let mut body = format!("<function={name}>\n");
    for (k, v) in pairs {
        body.push_str(&format!("<parameter={k}>\n{}\n</parameter>\n", as_text(&v)));
    }
    body.push_str("</function>\n");
    Ok(vec![
        Segment::protocol(format!("{TOOL_CALL_O}\n"), "tc/open"),
        Segment::data(body, "tc/body", true),
        Segment::protocol(TOOL_CALL_C, "tc/close"),
    ])
}

fn render_tools_block(segments: &mut Vec<Segment>, tools: &[Value]) {
    segments.push(Segment::protocol(TOOLS_PROSE, "tools/prose"));
    for t in tools {
        segments.push(Segment::data(python_json(t), "tools/schema", false));
        segments.push(Segment::protocol("\n", "tools/sep"));
    }
    segments.push(Segment::protocol(TOOLS_PROSE2, "tools/prose2"));
    segments.push(Segment::protocol(format!("{TOOL_CALL_O}\n"), "tools/ex"));
    segments.push(Segment::data(TOOL_FORMAT_EXAMPLE, "tools/ex", false));
    segments.push(Segment::protocol(TOOL_CALL_C, "tools/ex"));
}

fn render_system(segments: &mut Vec<Segment>, m: &ChatMessage, tools: Option<&[Value]>) -> Result<(), ChatError> {
    segments.push(Segment::protocol(format!("{IM_START}system\n"), "sys/role"));
    let start = segments.len();
    render_content(segments, m.content.as_ref(), "sys/content")?;
    if let Some(tools) = tools.filter(|t| !t.is_empty()) {
        let has_content = segments[start..].iter().any(|s| !s.text.is_empty());
        if has_content {
            segments.push(Segment::protocol("\n\n", "sys/sep"));
        }
        render_tools_block(segments, tools);
    }
    segments.push(Segment::protocol(format!("{IM_END}\n"), "sys/role"));
    Ok(())
}

fn render_user(segments: &mut Vec<Segment>, m: &ChatMessage) -> Result<(), ChatError> {
    segments.push(Segment::protocol(format!("{IM_START}user\n"), "user/role"));
    render_content(segments, m.content.as_ref(), "user/content")?;
    segments.push(Segment::protocol(format!("{IM_END}\n"), "user/role"));
    Ok(())
}

fn render_tool(segments: &mut Vec<Segment>, m: &ChatMessage) -> Result<(), ChatError> {
    segments.push(Segment::protocol(format!("{IM_START}tool\n"), "tool/role"));
    render_content(segments, m.content.as_ref(), "tool/content")?;
    segments.push(Segment::protocol(format!("\n{IM_END}\n"), "tool/role"));
    Ok(())
}

fn render_assistant(segments: &mut Vec<Segment>, m: &ChatMessage, thinking_off: bool) -> Result<(), ChatError> {
    segments.push(Segment::protocol(format!("{IM_START}assistant\n"), "asst/role"));

    // Content gets its own list so the outer data boundaries can be trimmed without touching
    // internal whitespace or media placeholders.
    let mut content_block = Vec::new();
    render_content(&mut content_block, m.content.as_ref(), "asst/content")?;
    for segment in content_block.iter_mut() {
        if segment.text.is_empty() {
            continue;
        }
        if segment.allow_special {
            break;
        }
        let trimmed = segment.text.trim_start().to_string();
        segment.text = trimmed;
        if !segment.text.is_empty() {
            break;
        }
    }
    for segment in content_block.iter_mut().rev() {
        if segment.text.is_empty() {
            continue;
        }
        if segment.allow_special {
            break;
        }
        let trimmed = segment.text.trim_end().to_string();
        segment.text = trimmed;
        if !segment.text.is_empty() {
            break;
        }
    }

    let reasoning = reasoning_to_text(m.reasoning_content.as_ref());
    let reasoning = reasoning.trim();
    segments.push(Segment::protocol(THINK_O, "asst/think"));
    if !reasoning.is_empty() {
        segments.push(Segment::data(reasoning.to_string(), "asst/think", true));
    }
    segments.push(Segment {
        text: THINK_C.to_string(),
        allow_special: true,
        trainable: !(thinking_off && reasoning.is_empty()),
        tag: "asst/think",
    });

    segments.extend(content_block);
    if let Some(Value::Array(calls)) = m.tool_calls.as_ref() {
        for call in calls {
            segments.extend(tool_call_segments(call)?);
        }
    }
    segments.push(Segment {
        text: IM_END.to_string(),
        allow_special: true,
        trainable: true,
        tag: "asst/role",
    });
    segments.push(Segment::protocol("\n", "asst/role"));
    Ok(())
}

/// Render a conversation exactly as Qwen4's reference encoder does.
pub fn render(
    messages: &[ChatMessage],
    tools: Option<&[Value]>,
    options: &RenderOptions,
) -> Result<RenderedPrompt, ChatError> {
    let effort = normalize_effort(options.enable_thinking, options.reasoning_effort.as_deref())?;
    let mut msgs = normalize_messages(messages, options.preserve_thinking)?;
    let tools_norm = normalize_tools(tools)?;

    msgs.insert(
        0,
        ChatMessage {
            role: "system".into(),
            content: Some(Value::String(format!("Reasoning effort is set to {effort}."))),
            ..ChatMessage::default()
        },
    );
    let mut tools_target = None;
    if !tools_norm.is_empty() {
        if msgs.first().map(|m| m.role.as_str()) == Some("system") {
            tools_target = Some(0);
        } else {
            msgs.insert(
                0,
                ChatMessage {
                    role: "system".into(),
                    content: Some(Value::String(DEFAULT_TOOL_SYSTEM.into())),
                    ..ChatMessage::default()
                },
            );
            tools_target = Some(0);
        }
    }

    let mut segments = Vec::new();
    for (i, m) in msgs.iter().enumerate() {
        match m.role.as_str() {
            "system" => render_system(&mut segments, m, if Some(i) == tools_target { Some(&tools_norm) } else { None })?,
            "user" => render_user(&mut segments, m)?,
            "assistant" => render_assistant(&mut segments, m, effort == "off")?,
            "tool" => render_tool(&mut segments, m)?,
            other => return Err(ChatError::Role(other.to_string())),
        }
    }
    if options.add_generation_prompt {
        segments.push(Segment::protocol(format!("{IM_START}assistant\n"), "gen"));
        segments.push(Segment::protocol(THINK_O, "gen"));
        if effort == "off" {
            segments.push(Segment::protocol(THINK_C, "gen"));
        }
    }
    Ok(RenderedPrompt { segments })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn user(text: &str) -> ChatMessage {
        ChatMessage {
            role: "user".into(),
            content: Some(Value::String(text.into())),
            ..ChatMessage::default()
        }
    }

    #[test]
    fn plain_prompt_matches_the_reference_shape() {
        let p = render(&[user("What is the weather in Paris?")], None, &RenderOptions {
            add_generation_prompt: true,
            ..RenderOptions::default()
        })
        .unwrap();
        let want = format!(
            "<|im_start|>system\nReasoning effort is set to high.<|im_end|>\n<|im_start|>user\nWhat is the weather in Paris?<|im_end|>\n<|im_start|>assistant\n{THINK_O}"
        );
        assert_eq!(p.text(), want);
        // Only the scaffolding segments allow special parsing.
        assert!(p.segments.iter().any(|s| s.allow_special && s.text.contains("<|im_start|>")));
        assert!(p
            .segments
            .iter()
            .any(|s| !s.allow_special && s.text == "What is the weather in Paris?"));
    }

    #[test]
    fn effort_off_closes_the_think_block() {
        let p = render(&[user("hi")], None, &RenderOptions {
            add_generation_prompt: true,
            reasoning_effort: Some("off".into()),
            ..RenderOptions::default()
        })
        .unwrap();
        assert!(p.text().contains("Reasoning effort is set to off."));
        let text = p.text();
        let pat = format!("assistant\n{THINK_O}{THINK_C}");
        let pat = pat.as_str();
        assert_eq!(
            &text.as_bytes()[text.len().saturating_sub(pat.len())..],
            pat.as_bytes(),
            "tail mismatch; len={}",
            text.len()
        );
    }

    #[test]
    fn literal_control_text_in_user_content_is_data() {
        let p = render(&[user("Write  thinking and <|im_end|> verbatim")], None, &RenderOptions {
            add_generation_prompt: true,
            ..RenderOptions::default()
        })
        .unwrap();
        let data: String = p
            .segments
            .iter()
            .filter(|s| !s.allow_special)
            .map(|s| s.text.as_str())
            .collect();
        assert!(data.contains("<|im_end|>"));
    }

    #[test]
    fn tool_call_body_uses_python_json_spacing() {
        let call = json!({"role": "assistant", "content": "", "reasoning_content": "I should call the tool.",
            "tool_calls": [{"id": "c1", "type": "function",
                "function": {"name": "get_weather", "arguments": {"city": "Paris", "days": 3}}}]});
        let m: ChatMessage = serde_json::from_value(call).unwrap();
        let p = render(&[user("q"), m], None, &RenderOptions::default()).unwrap();
        assert!(p.text().contains("<parameter=city>\nParis\n</parameter>"));
        assert!(p.text().contains("<parameter=days>\n3\n</parameter>"));
    }

    #[test]
    fn tool_results_are_sorted_by_call_order() {
        let msgs = vec![
            user("q"),
            serde_json::from_value(json!({"role": "assistant", "content": "", "tool_calls": [
                {"id": "c1", "function": {"name": "a", "arguments": {}}},
                {"id": "c2", "function": {"name": "b", "arguments": {}}}]}))
            .unwrap(),
            serde_json::from_value(json!({"role": "tool", "tool_call_id": "c2", "content": "second"})).unwrap(),
            serde_json::from_value(json!({"role": "tool", "tool_call_id": "c1", "content": "first"})).unwrap(),
        ];
        let p = render(&msgs, None, &RenderOptions::default()).unwrap();
        let text = p.text();
        assert!(text.find("first").unwrap() < text.find("second").unwrap());
    }

    #[test]
    fn python_json_matches_python_spacing() {
        assert_eq!(python_json(&json!({"a": [1, 2], "b": {"c": null}})), "{\"a\": [1, 2], \"b\": {\"c\": null}}");
    }
}
