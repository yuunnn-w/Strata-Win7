# Web UI provenance

The Chat, Monitor and About pages are adapted from the MIT-licensed web app that ships with
Strata (`terminal/serve/web/` in [Niko1221/Strata](https://github.com/Niko1221/Strata),
v0.2.49, commit `3a78c82f1db91b6caccec3d5a8b0a4a284372aa0`). The page is served by our Rust
server at `/` and `/monitor.html`, with its assets under `/web/`.

`web/` is maintained here rather than copied at build time. Each upstream update is read as a diff
of `terminal/serve/web/` between the baseline above and the new one, and a fix to a page we also
maintain is carried over — each is named below with its upstream issue, so the two trees stay
readable against each other:

- Monitor: the "Experts in VRAM" bar shows the share of the model's experts held in VRAM
  (`expert_slots / experts`) instead of the cache's share of the card's memory, falling back to the
  old formula only when the engine reports no expert count (#10010).
- Monitor: the decode-rate cards ignore a one-token sample (#8545).
- Monitor: the context dial's sub-label formats the total window with `kfmt` like `used` and the legend, so
  "3.0k / 256K" does not mix decimal `k` and binary `K` (upstream v0.2.37's `ctx-sub` fix).
- About: the speculation row prints no count for a word-valued `spec` (#8052).
- About / Settings: pasted API keys drop newlines, surrounding quotes and a leading `Bearer ` prefix,
  the key-needed warning latch resets on save, and saving on the About tab reloads `/config` (#10703).
- Chat: an unreadable picture turn returns to the composer with a toast, keyed on this server's
  `error.code = invalid_image` (#8447); `.mq4/.mq5/.mqh` attachments are accepted.
- Chat: a completed, unchanged, tool-free reply's reasoning is replayed for the same model and
  effort, so the next prompt does not diverge from the resident cache. Replies from restored chats
  stay omitted: the replay map lives only in memory for the current session.
- Saved chats (`chatstore.js`, synced to upstream v0.2.44): each write checks a per-record
  revision marker inside its own transaction, so a second tab that changed the same chat gets a
  conflict warning instead of silently overwriting it; a failed read closes the database and falls
  back to memory instead of looking like an empty store; a version change in another tab closes
  the old handle.
- Saved chats (`history.js`): the list's date groups use local calendar days, so daylight-saving
  23/25-hour days stay in the right group; importing an exported chat no longer drops a
  `<details>` block that sits inside a fenced code block.
- Synced to upstream v0.2.46:
  - `chatstore.js`: strict-durability writes, `restore`/`current` lookups for undo and conflict handling.
  - `math.js`: code fences inside blockquotes and list items, and Markdown link reference definitions,
    are no longer scanned for `$`.
  - `preview.js`: links and areas are stripped from a preview document's `srcdoc`, so a blocked
    navigation cannot replace the preview with a browser error page.
  - `history.js`: framed Markdown export/import (`chatMarkdown`, `legacyMessages`); a legacy file whose
    speakers are ambiguous is returned with `review` instead of guessed. Our duplicate-assistant-turn
    filter in `cleanMessages` is kept.
  - Chat (`app.js`, `chats-ui.js`): reference-style Markdown links and footnotes (`[label]: url`,
    `[^n]: text`) with back-links; a code block still streaming shows its status ("Writing…" / "Partial")
    and a copy-so-far label; a `length` finish reports the reply limit and an empty completed reply says
    so; text attachments decode strictly (UTF-8 / UTF-16) and report a bad encoding; Qwen4 thinking
    levels match this server (off / low / high / max → xhigh, medium folds into high, xhigh selects the
    max button); "Save this chat as Markdown" uses the framed export with an option to include thinking
    and tool inputs/results; importing an ambiguous legacy file opens a speaker review dialog.
  - Not adopted: upstream's browser draft journal (`drafts.js`) and its tab-locked draft / conflict
    machinery in `chats-ui.js`; this fork keeps its own simpler draft handling.
- Merged from upstream v0.2.47-49:
  - `app.css`: the Recent requests table uses tighter cell padding (#11908) so it no longer overflows.
  - `app.js` + `chats-ui.js`: a streaming answer is checkpointed to the chat list while it is written
    (on `beforeunload`, `pagehide`, a hidden tab and a short timer), saved as interrupted; a checkpoint with
    no text yet removes the empty turn and leaves the user turn unconfirmed; the listeners are removed
    when the turn settles (#11229).
  - `app.js`: `/health` responses are shape-checked before use (#11573); when the model family changes the
    thinking control keeps a visible checked radio instead of leaving none selected.
  - Not adopted: Monitor caller attribution and live queue inspection (#11627) - it needs a server-side
    caller model (per-request caller identity and queue entries) that this Rust server does not have;
    the standalone `monitor.html` keeps its own request table. Also not adopted: the Arabic/Swedish/Italian
    catalogs, and the inline list-line code fence fix (#11203) - this fork's renderer already continues
    blank-line-separated `1.` lists, and an inline fence on a list line stays text.

## What Strata-Win7 changes

Serving and endpoints:

- Endpoints that do not exist in this product are answered by small compatibility handlers:
  `/settings` (per-client settings stay in the browser), `/mcp` (empty list); `/config` is absent,
  so the run-config card hides itself.
- `/metrics`, `/v1/status` and `/api/requests` keep the upstream field names, and this server fills in
  the fields the upstream page reads that a llama.cpp-style server would not provide: prompt progress (`PP`), the reused
  prefix (`RESUME`), prefill rate, the engine's `INFO` facts (expert slots, spec window, free VRAM),
  system RAM, GPU power limit, PCIe throughput, and the decode/prefill history arrays.
- The page's own files are served with `Cache-Control: no-cache`, so an upgraded build is not read
  from a stale browser cache.

Language:

- Chinese is the default language (`locales/zh.json`, 620+ entries) and is the one kept complete; the
  other catalogs fall back to the English text in the code for anything they lack. The language stays
  selectable in About > Settings, and `?lang=` pins it for a single load.
- The Monitor, About and the standalone `/monitor.html` pages go through the same catalogs as the
  chat; upstream left those views English-only.

Chat:

- The saved-chats list and message editing (copy / regenerate / edit / rewind / branch) are on by
  default; chats can be pinned into their own group; the header shows the chat title, the model, the
  context window and how much of it this conversation uses.
- While an answer streams, the composer shows the live token count and speed, a “jump to the newest
  message” button appears when the reader has scrolled away, and the thinking panel follows the text
  until the reader scrolls it by hand.
- An empty chat offers prompt suggestions and the model's capability chips.
- Shortcuts: `Ctrl/Cmd+K` search, `Ctrl/Cmd+Shift+O` new chat, `Ctrl/Cmd+/` chat settings,
  `Esc` stop or close.

Rendering:

- The Markdown renderer was rewritten: heading levels 1-6, nested lists, task items, ordered-list
  start numbers, table alignment, images, autolinks, strikethrough, escapes, and syntax colouring of
  completed code blocks (comments, strings, numbers, keywords, calls, tags). Half-written blocks
  stream as plain text, as before. Rules are covered by `tools/mdcheck.mjs`.
- Math is rendered by KaTeX by default (offline, vendored under `vendor/katex/`); it remains a
  switch in Chat settings.

Agent tuning (this project only, nothing like it upstream):

- Chat settings has an "Agent 调参" switch (off by default). When on, the request carries a tool
  list and a base prompt built from the server's config schema; when off, the request is byte-identical
  to the previous behavior.
- The page runs the tool loop (up to 100 rounds): the model's `tool_calls` are executed against
  `/api/agent/*` (config read/preview/apply/restart/rollback, status, logs, benchmarks) and the
  results go back into the conversation using the existing tool-round history model. Cards show
  diffs, restart/rollback reports and benchmark tables; `agent-tools.js` is entirely new.
- Tool rounds display like Kimi's activity runs: each round's thinking is its own block,
  interleaved with narration text and tool groups in true order; a running group stays open with
  an elapsed timer and folds to a one-line summary once the turn settles; segments are patched
  in place so streaming never rebuilds an open card.
- The sidebar's chat rows fill the sidebar and show a relative time on the right (hover swaps it
  for the pin/rename/delete actions).
- The header context chip (`chat-ctx`) counts this conversation's own turns (live token counters while
  this page is generating, else the last completed turn's `prompt_tokens`), not `m.requests[0]` which
  belongs to whichever client made the last server request. Labels come from `chat.ctxChip` keys.

## What is not used

Image generation, Experts and MCP views stay hidden: this product serves text and picture **input**.

## License

MIT, as upstream. See the repository's `NOTICE` for the full attribution.

KaTeX (vendored under `vendor/katex/`) is MIT. The Outfit font (`fonts/`) is SIL OFL 1.1
(`fonts/OFL.txt`).
