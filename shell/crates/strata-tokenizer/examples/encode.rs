//! `cargo run -p strata-tokenizer --example encode -- <gguf> <text>` → the token ids.
//!
//! A debugging aid for fixtures and mock engines; not part of a release.

use strata_tokenizer::Tokenizer;

fn main() {
    let mut args = std::env::args().skip(1);
    let path = args.next().expect("usage: encode <gguf> <text>");
    let text = args.next().unwrap_or_default();
    let tk = Tokenizer::from_gguf(&path).expect("load tokenizer");
    let ids = tk.encode(&text, true);
    println!("{}", ids.iter().map(u32::to_string).collect::<Vec<_>>().join(" "));
}
