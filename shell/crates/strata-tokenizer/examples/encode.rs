//! `cargo run -p strata-tokenizer --example encode -- <gguf> <text>` → the token ids.
//!
//! A debugging aid for fixtures and mock engines; not part of a release.

use strata_tokenizer::Tokenizer;

fn main() {
    let mut args = std::env::args().skip(1);
    let path = args.next().expect("usage: encode <gguf> <text>");
    let text = args.next().unwrap_or_default();
    let tk = Tokenizer::from_gguf(&path).expect("load tokenizer");
    if let Some(list) = text.strip_prefix("ids:") {
        let ids: Vec<u32> = list.split(',').filter_map(|v| v.trim().parse().ok()).collect();
        println!("decode: {:?}", tk.decode(&ids));
        println!("chars: {:?}", tk.token(ids[2]));
        let mut pending = Vec::new();
        let mut out = String::new();
        for (i, id) in ids.iter().enumerate() {
            out.push_str(&tk.decode_incremental(&[*id], &mut pending, i + 1 == ids.len()));
        }
        println!("incremental: {out:?}");
        return;
    }
    let ids = tk.encode(&text, true);
    if std::env::args().any(|a| a == "--roundtrip") {
        let back = tk.decode(&ids);
        println!("ids: {}", ids.iter().map(u32::to_string).collect::<Vec<_>>().join(" "));
        println!("in : {text:?}");
        println!("out: {back:?}");
        println!("same: {}", back == text);
    } else {
        println!("{}", ids.iter().map(u32::to_string).collect::<Vec<_>>().join(" "));
    }
}
