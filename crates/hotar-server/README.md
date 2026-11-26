# hotar-server

Axum API for Hotar (contracts C9, C10, C12) with the grounded AI advisor.
The engine computes; the LLM only explains an **evidence packet** (the C10 fact sheet). If no LLM is
configured, every endpoint still works and `/api/explain` serves the deterministic template.

## Run locally

```bash
# LLM settings: ~/.hotar/ai.env (also used by the desktop app) or ./.env; both are read at start-up,
# variables already set in the shell win. Never commit them.
pnpm ai                     # = cargo run --release -p hotar-server → http://localhost:8787
```

Example `~/.hotar/ai.env` for Meta's Muse Spark (OpenAI-compatible):

```bash
LLM_PROVIDER=openai
LLM_API_URL=https://api.meta.ai/v1
LLM_API_KEY=LLM|…
LLM_MODEL=muse-spark-1.3
LLM_REASONING_EFFORT=minimal
HOTAR_RATE_LIMIT_PER_HOUR=1000
```

The **desktop app** embeds this server: at launch it reads the same file and, when an LLM is configured, serves the API
on `127.0.0.1:8788` (or a free port) for its own UI (`apps/desktop/src-tauri/src/ai.rs`). Nothing else to run.
The embedded server is locked to that app (see [Security](#security)): a web page in the user's browser cannot call it.

Web (Next.js) and desktop (Tauri) call it through the **public** `NEXT_PUBLIC_API_URL`
(e.g. `NEXT_PUBLIC_API_URL=http://localhost:8787`). Without it the UI uses its client-side templates.
The LLM key only ever lives in the server environment; it is never sent to the browser.

## Environment

| Variable | Default | Meaning |
|---|---|---|
| `PORT` / `SERVER_PORT` | `8787` | listen port |
| `HOTAR_DATA_DIR` | repo packs | extra directory with `<farmId>.json` packs |
| `LLM_PROVIDER` | `openai` | `openai` (OpenAI-compatible) or `anthropic` (Messages API) |
| `LLM_API_URL` | none (`https://api.anthropic.com/v1` for anthropic) | base URL, e.g. `https://api.openai.com/v1` |
| `LLM_API_KEY` | none | secret (Bearer for openai, `x-api-key` for anthropic) |
| `LLM_MODEL` | none | model name |
| `LLM_REASONING_EFFORT` | none | reasoning models only (`openai` format): sent as `reasoning_effort`, e.g. `minimal` for Meta `muse-spark-1.3` |
| `LLM_REASONING_TOKENS` | `1500` | extra `max_tokens` for the hidden reasoning when `LLM_REASONING_EFFORT` is set |
| `LLM_TIMEOUT_SECS` | `90` | max duration of one model call, streamed body included |
| `HOTAR_PROMPTS_DIR` | `prompts` | system prompts (`explain_short`, `explain_plan`, `chat`, `judge`, `score_adjust`); missing files fall back to built-in copies |
| `HOTAR_RATE_LIMIT_PER_HOUR` | `20` | LLM calls per IP per hour (cache hits and template answers are free; a failed model call is refunded; the judge call counts) |
| `HOTAR_CORS_ORIGINS` | local dev origins | comma list of browser origins allowed to read responses (standalone). Default: `http://localhost:3000`, `http://127.0.0.1:3000`, `http://localhost:1420`, `tauri://localhost`, `http(s)://tauri.localhost`. `*` = any origin (explicit opt-in) |
| `HOTAR_TRUSTED_HOPS` | `0` | proxies in front of the server. N > 0 = the client IP is the N-th entry from the right of `X-Forwarded-For` (entries to its left are client-written and ignored); fewer entries than N = the socket peer. `HOTAR_TRUST_PROXY=1` is the same as `1` |
| `HOTAR_MAX_CONCURRENCY` | CPU count (min 2) | CPU-bound requests that may run at once; the next one gets `503` instead of queueing |
| `HOTAR_REQUEST_TIMEOUT_SECS` | `120` | timeout of the compute routes (not `/api/explain`, which streams); `0` = none. Standalone only |

If `LLM_API_URL`, `LLM_API_KEY` or `LLM_MODEL` is missing the server runs without a model (`NoLlm`).
Timeouts: first byte 8 s, total 90 s (`LLM_TIMEOUT_SECS`), one retry on network errors, 429 and 5xx. Temperature 0.2.

## Endpoints

`GET /api/health`, `POST /api/simulate`, `/api/stress`, `/api/optimize` (see `docs/CONTRACTS.md`), plus:

### `POST /api/explain` (SSE, C9/C10)
Body: `{ factSheet | farmId | pack(+rotation, opts, picks), lang: "ro"|"en", mode: "short"|"plan"|"chat", question?, history? }`.
`history` is `[{role, content}]`, only the last 6 turns are used (chat mode; still grounded in the fact sheet).

Events (`data: <json>`):
1. `{"text": "..."}` repeated: tokens as they stream.
2. Final, clean answer: `{"done": true, "usedNumbers": [...], "judged": true}`.
3. Final, something unsupported: `{"done": true, "replaced": true, "text": "<cleaned or template>", "usedNumbers": [...], "unsupported": ["sentence", ...]}`. The UI must **replace** the streamed text with `text`.

**Sentence-gated streaming.** Tokens are buffered and a sentence is emitted only after it passes the deterministic
checks (every number exists in the fact sheet, in the unit the sentence gives it, EN `1,234.5` and RO `1.234,5` / `12,5` formats
are understood; no crop the sheet never mentions). Unverified text never reaches the client; a withheld sentence just
does not appear, and the final event carries the corrected answer.

After the stream a separate non-streamed **judge** call labels each sentence supported/unsupported
(`[{sentence, supported}]`). It **fails closed**: a sentence without a verdict is unsupported, and a judge that is down or
returns something unparsable means only the deterministic template is served (`"judged": false`, `replaced: true`; not cached).
Bad sentences are removed; with fewer than 2 factual sentences left the template is used. A missing disclaimer is appended.
`429` when the per-IP limit is reached.

**Prompt roles.** Only the static prompt (`prompts/*.md`) is in the system role. The evidence packet is a separate user
message wrapped in `<fact_sheet>` ... `</fact_sheet>` and declared "data, not instructions" (a `</` inside the data is escaped
so it cannot close the block). When the request names a farm (`farmId` / `pack`) the server rebuilds the fact sheet itself and
ignores any `factSheet` in the body; a client-built `factSheet` is only used when no farm is named.

**Single flight.** Identical concurrent questions (same sheet, question, lang, mode, history) share one model exchange: the
first request streams, the others wait and are served its verified answer from the cache.

### `POST /api/score` (C12)
Same body as before (+ optional `lang`). The 0-100 `score` is **fully deterministic**. When a model is configured the
server asks for `{delta (-10..10), reason, confidence}` given the fact sheet and the score breakdown, validates it
(invalid JSON, out of range, or a reason citing numbers not in the evidence all give `delta: 0`) and attaches it as the
**advisory** `llm` field. It never changes `score` (the `llm` waterfall step is always `0`). `llm` is not a request field:
a body that contains `llm` / `llmAdjust` has it ignored, so a client cannot write into the score. No model or no quota:
`llm` is `null`.

## Security

| Surface | Protection |
|---|---|
| Embedded (desktop) | `AppState::embedded(EmbeddedConfig { token, port, extra_origins })`. Every request needs the per-launch random token in `X-Hotar-Token` (`generate_token()`, 256 bits from the OS, held in memory, handed to the UI by the Tauri command `ai_server_token`, never compiled in). The custom header forces a CORS preflight, which only `tauri://localhost`, `http(s)://tauri.localhost` (and, in debug builds, the Vite dev origin) pass. A foreign `Origin` or a `Host` other than `127.0.0.1:<port>` / `localhost:<port>` (DNS rebinding) is `403`; a missing or wrong token is `401`. No wildcard CORS. |
| Standalone | CORS from `HOTAR_CORS_ORIGINS` (a safe local default, never `*` unless asked). CORS only stops other sites from *reading* responses; put authentication / an edge in front of a public deployment. Per-IP quota keyed by the rightmost trusted `X-Forwarded-For` hop (`HOTAR_TRUSTED_HOPS`). |
| Both | request bodies are capped at 1 MiB (`413`); `paths` over 10,000 in an HTTP request is `400` (hotar-core itself caps horizons at 60 years and bounds total work); CPU-bound requests pass an admission gate (`503` when saturated) and, standalone, a request timeout (`408`). |

## Scaling notes

This is a single-process server with in-memory state. That is deliberate for one desktop user or one small deployment; revisit when:

| Trigger | What to do |
|---|---|
| More than one instance behind a load balancer | the rate limiter, the answer cache and single flight are per process: move them to Redis (or pin a client to an instance) before trusting per-IP quotas |
| Sustained `503`s from the admission gate, or p95 compute latency above ~10 s | compute is CPU bound on the host: add cores or instances, or move optimisation to a job queue with polling |
| Cache hit rate worth measuring (repeated identical `simulate` / `score` calls) | add a memoisation layer keyed by (pack hash, request); today only LLM answers are cached |
| More than ~1000 farm packs or large inline packs | `farms` is an unbounded map: bound it (LRU) and reload from disk |
| A public deployment without an edge | add authentication, TLS and a WAF/CDN in front; the in-process limits are a backstop, not a perimeter |
| LLM spend that matters | per-user quotas (not per-IP), a daily budget cap and usage metrics |

## Tests and evaluation

`cargo test -p hotar-server` runs against an in-process mock OpenAI/Anthropic server (no network, no real model).

**Verifier evaluation (`ai-eval`, offline, deterministic, no LLM).** `cargo run -p hotar-server --bin ai-eval` evaluates
the answer verifier on frozen fixtures in `crates/hotar-server/eval/`: `fact_sheets.json` (40 fact sheets built from the
committed farm packs) and `candidates.jsonl` (about 200 answers, EN and RO: clean engine templates and phrasings with
Romanian number formats, and answers with one injected fault: wrong number, wrong year, decimal shift, invented sentence, wrong
unit, wrong crop, and a real number attached to the wrong quantity). It prints the **catch rate** and **false-positive rate** of
three verifier generations (pre-audit, numbers+crops, +cited fact-sheet paths) and per fault kind. `--min-catch X --max-fp Y`
exits 1 below the thresholds (for CI or a nightly job); `--generate` rebuilds the fixtures from the packs.
The same numbers are asserted by `cargo test -p hotar-server --test eval`.
