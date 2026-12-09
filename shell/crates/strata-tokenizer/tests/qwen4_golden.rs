//! The Qwen4 golden vectors: 15 prompts whose token ids upstream recorded from the model's own
//! tokenizer (`terminal/tests/data/qwen4/golden.json`).
//!
//! The fixture GGUF is built by `tools/make_tokenizer_gguf.py` from the published
//! `tokenizer.json` and is not committed (~11 MB).  Point `STRATA_QWEN4_TOKENIZER` at it; without
//! the variable the test reports SKIP so a checkout without the download stays green.

use std::path::PathBuf;

use strata_tokenizer::Tokenizer;

fn fixture() -> Option<PathBuf> {
    let path = std::env::var_os("STRATA_QWEN4_TOKENIZER")?;
    let path = PathBuf::from(path);
    path.is_file().then_some(path)
}

#[test]
fn golden_ids_match() {
    let Some(path) = fixture() else {
        eprintln!("SKIP: set STRATA_QWEN4_TOKENIZER to the fixture GGUF");
        return;
    };
    let tk = Tokenizer::from_gguf(&path).expect("load the fixture GGUF");
    assert_eq!(tk.pre(), "qwen4");
    let golden: serde_json::Value =
        serde_json::from_str(include_str!("data/qwen4-golden.json")).expect("golden json");
    let cases = golden.as_object().expect("a map of cases");
    let mut checked = 0;
    let mut failures = Vec::new();
    for (name, case) in cases {
        // `literal_tags_in_user` puts a control tag inside message DATA; its ids are only
        // reproducible with the renderer's segment flags (the strata-chat golden test covers it).
        // A flat encode here would match the tag as a control token and is not the model's ids.
        if name == "literal_tags_in_user" {
            continue;
        }
        let text = case["string"].as_str().expect("string");
        let want: Vec<u32> = case["ids"]
            .as_array()
            .expect("ids")
            .iter()
            .map(|v| v.as_u64().expect("id") as u32)
            .collect();
        let got = tk.encode(text, true);
        if got != want {
            let first = got
                .iter()
                .zip(&want)
                .position(|(a, b)| a != b)
                .unwrap_or_else(|| got.len().min(want.len()));
            failures.push(format!(
                "{name}: {} ids vs {} expected, first difference at {first} (got {:?}, want {:?})",
                got.len(),
                want.len(),
                got.get(first..first + 3).unwrap_or(&[]),
                want.get(first..first + 3).unwrap_or(&[])
            ));
        }
        // The prompt must also decode back to the same bytes.
        if tk.decode(&got) != text {
            failures.push(format!("{name}: decode does not round-trip"));
        }
        checked += 1;
    }
    assert_eq!(checked, 14, "14 flat-encodable cases (the 15th needs segment flags)");
    assert!(failures.is_empty(), "golden mismatches:\n{}", failures.join("\n"));
}

#[test]
fn special_ids_are_the_published_ones() {
    let Some(path) = fixture() else {
        eprintln!("SKIP: set STRATA_QWEN4_TOKENIZER to the fixture GGUF");
        return;
    };
    let tk = Tokenizer::from_gguf(&path).expect("load the fixture GGUF");
    for (literal, id) in [
        ("<|im_start|>", 248045u32),
        ("<|im_end|>", 248046),
        ("<|endoftext|>", 248044),
        ("<|image_pad|>", 248056),
        ("<|vision_start|>", 248053),
        ("<|vision_end|>", 248054),
        ("<tool_call>", 248058),
        ("</tool_call>", 248059),
        ("<tool_response>", 248066),
        ("</think>", 248069),
    ] {
        assert_eq!(tk.id_of(literal), Some(id), "{literal}");
    }
    assert_eq!(tk.eos_ids(), &[248046]);
    assert!(!tk.is_special(0));
    assert!(tk.is_special(248045));
}


#[test]
fn incremental_decode_round_trips_multibyte_text() {
    let Some(path) = fixture() else { return };
    let tk = Tokenizer::from_gguf(&path).expect("fixture");
    for text in ["21°C and 你好.", "emoji 😊 ok", "café naïve"] {
        let ids = tk.encode_data(text);
        let mut pending = Vec::new();
        let mut out = String::new();
        for (i, id) in ids.iter().enumerate() {
            out.push_str(&tk.decode_incremental(&[*id], &mut pending, i + 1 == ids.len()));
        }
        assert_eq!(out, text, "{text:?}");
        assert!(pending.is_empty());
    }
}
