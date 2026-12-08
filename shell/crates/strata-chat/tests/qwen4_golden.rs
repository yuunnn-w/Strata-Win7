//! The 15 Qwen4 rendering golden cases, reproduced from upstream
//! `terminal/tools/qwen4_tok_intake.py` (CASES) and `terminal/tests/data/qwen4/golden.json`.
//!
//! The string comparison always runs.  With `STRATA_QWEN4_TOKENIZER` pointing at the tokenizer
//! fixture GGUF, the token ids are compared too, through the segment-aware encoder.

use serde_json::{json, Value};
use strata_chat::{render, ChatMessage, RenderOptions};

fn messages(value: &Value) -> Vec<ChatMessage> {
    serde_json::from_value(value.clone()).expect("messages")
}

fn cases() -> Vec<(&'static str, Value, Option<Value>, RenderOptions)> {
    let user = json!([{"role": "user", "content": "What is the weather in Paris?"}]);
    let tools = json!([
        {"type": "function", "function": {"name": "get_weather", "description": "Weather for a city",
            "parameters": {"type": "object", "properties": {"city": {"type": "string"}, "days": {"type": "integer"}}, "required": ["city"]}}},
        {"type": "function", "function": {"name": "search", "description": "Web search",
            "parameters": {"type": "object", "properties": {"q": {"type": "string"}, "opts": {"type": "object"}}}}}
    ]);
    let call = json!({"role": "assistant", "content": "", "reasoning_content": "I should call the tool.",
        "tool_calls": [
            {"id": "c1", "type": "function", "function": {"name": "get_weather", "arguments": {"city": "Paris", "days": 3}}},
            {"id": "c2", "type": "function", "function": {"name": "search", "arguments": {"q": "paris 75001", "opts": {"a": [1, 2]}}}}
        ]});
    let history = json!([user[0], {"role": "assistant", "content": "Sunny.", "reasoning_content": "Look it up."},
        {"role": "user", "content": "And Rome?"}]);
    let base = RenderOptions {
        add_generation_prompt: true,
        ..RenderOptions::default()
    };
    let mut rows = vec![
        ("plain", user.clone(), None, base.clone()),
        ("system", json!([{"role": "system", "content": "Be brief."}, user[0]]), None, base.clone()),
        ("effort_xhigh", user.clone(), None, RenderOptions { reasoning_effort: Some("xhigh".into()), ..base.clone() }),
        ("effort_low", user.clone(), None, RenderOptions { reasoning_effort: Some("low".into()), ..base.clone() }),
        ("effort_off", user.clone(), None, RenderOptions { reasoning_effort: Some("off".into()), ..base.clone() }),
        ("thinking_false", user.clone(), None, RenderOptions { enable_thinking: Some(false), ..base.clone() }),
        ("thinking_true", user.clone(), None, RenderOptions { enable_thinking: Some(true), ..base.clone() }),
        ("tools", user.clone(), Some(tools.clone()), base.clone()),
        ("history_reasoning", history.clone(), None, base.clone()),
        ("history_reasoning_nopreserve", history, None, RenderOptions { preserve_thinking: Some(false), ..base.clone() }),
        ("tool_round", json!([user[0], call, {"role": "tool", "tool_call_id": "c2", "content": "results"},
            {"role": "tool", "tool_call_id": "c1", "content": "sunny 21C"}]), Some(tools.clone()), base.clone()),
        ("tool_round_off_nothink", json!([user[0],
            {"role": "assistant", "content": "x", "tool_calls": [call["tool_calls"][0]]},
            {"role": "tool", "tool_call_id": "c1", "content": "ok"}]), Some(tools.clone()),
            RenderOptions { reasoning_effort: Some("off".into()), ..base.clone() }),
        ("literal_tags_in_user", {
            let content = format!(
                "Write \u{3c}think\u{3e} and \u{3c}/think\u{3e} and \u{3c}|im_end|\u{3e} verbatim \u{3c}tool_call\u{3e}"
            );
            json!([{"role": "user", "content": content}])
        }, None, base.clone()),
        ("image", json!([{"role": "user", "content": [
            {"type": "image_url", "image_url": {"url": "x"}}, {"type": "text", "text": "Describe."}]}]), None, base.clone()),
        ("developer_role", json!([{"role": "developer", "content": "Rules."}, user[0]]), None, base.clone()),
    ];
    rows.drain(..).collect()
}

#[test]
fn all_fifteen_golden_strings() {
    let golden: Value =
        serde_json::from_str(include_str!("data/qwen4-golden.json")).expect("golden json");
    let golden = golden.as_object().expect("object");
    assert_eq!(golden.len(), 15);
    let mut failures = Vec::new();
    for (name, msgs, tools, opts) in cases() {
        let want = golden[name]["string"].as_str().expect("golden string");
        let msg_vec = messages(&msgs);
        let tool_vec: Option<Vec<Value>> = tools.map(|t| t.as_array().cloned().unwrap_or_default());
        match render(&msg_vec, tool_vec.as_deref(), &opts) {
            Ok(p) => {
                let got = p.text();
                if got != want {
                    let at = got
                        .char_indices()
                        .zip(want.char_indices())
                        .find(|((_, a), (_, b))| a != b)
                        .map(|((i, _), _)| i)
                        .unwrap_or(got.len().min(want.len()));
                    let gb = &got.as_bytes()[at.saturating_sub(6)..(at + 10).min(got.len())];
                    let wb = &want.as_bytes()[at.saturating_sub(6)..(at + 10).min(want.len())];
                    failures.push(format!(
                        "{name}: first difference at {at} (got {} bytes, want {})
  got: {:?}
  want: {:?}",
                        got.len(), want.len(),
                        &got[at.saturating_sub(8)..(at+20).min(got.len())],
                        &want[at.saturating_sub(8)..(at+20).min(want.len())]
                    ));
                }
            }
            Err(e) => failures.push(format!("{name}: render error: {e}")),
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn golden_ids_through_segments() {
    let Some(path) = std::env::var_os("STRATA_QWEN4_TOKENIZER") else {
        eprintln!("SKIP: set STRATA_QWEN4_TOKENIZER for the id comparison");
        return;
    };
    let tk = strata_tokenizer::Tokenizer::from_gguf(path).expect("tokenizer fixture");
    let golden: Value =
        serde_json::from_str(include_str!("data/qwen4-golden.json")).expect("golden json");
    let mut failures = Vec::new();
    for (name, msgs, tools, opts) in cases() {
        let want: Vec<u32> = golden[name]["ids"]
            .as_array()
            .expect("ids")
            .iter()
            .map(|v| v.as_u64().unwrap() as u32)
            .collect();
        let msg_vec = messages(&msgs);
        let tool_vec: Option<Vec<Value>> = tools.map(|t| t.as_array().cloned().unwrap_or_default());
        let p = render(&msg_vec, tool_vec.as_deref(), &opts).expect("render");
        let got = p.encode_with(|text, allow_special| {
            if allow_special { tk.encode(text, true) } else { tk.encode_data(text) }
        });
        if got != want {
            let at = got.iter().zip(&want).position(|(a, b)| a != b).unwrap_or(got.len().min(want.len()));
            failures.push(format!(
                "{name}: {} ids vs {} expected, first difference at {at} (got {:?}, want {:?})",
                got.len(),
                want.len(),
                got.get(at..at + 3).unwrap_or(&[]),
                want.get(at..at + 3).unwrap_or(&[])
            ));
        }
    }
    assert!(failures.is_empty(), "golden id mismatches:\n{}", failures.join("\n"));
}
