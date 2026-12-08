# Web UI provenance

The Chat, Monitor and About pages are adapted from the MIT-licensed web app that ships with
Strata (`terminal/serve/web/` in [Niko1221/Strata](https://github.com/Niko1221/Strata),
v0.2.29, commit `3f72fa282604d2405e00a73c928c5076bc0c0df0`).

## What changed for Strata-Win7

- The page is served by the Rust server at `/` (and `/monitor.html`), with its assets under `/web/`.
- Endpoints that do not exist in 0.1.0 are answered by small compatibility handlers:
  `/settings` (local settings only), `/mcp` (empty list); `/config` is absent, so the run-config
  card hides itself.
- Image generation, Experts and MCP views are hidden: 0.1.0 serves text and picture **input**.
- The standalone monitor page uses `/v1/status` and `/api/requests`, which the Rust server
  answers in the same shape as upstream.

## License

MIT, as upstream. See the repository's `NOTICE` for the full attribution.

KaTeX (vendored under `vendor/katex/`) is MIT. The Outfit font (`fonts/`) is SIL OFL 1.1
(`fonts/OFL.txt`).
