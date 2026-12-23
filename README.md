# YALR - Yet Another LLM Router

High-performance async LLM router with load balancing, provider management, intelligent routing strategies, and a web-based admin interface.

## Features

- **Load Balancing**: Round-robin and configurable routing strategies for distributing requests across multiple LLM providers
- **Provider Abstraction**: Clean trait-based architecture supporting multiple LLM providers (OpenAI, LlamaCpp, and extensible)
- **Dual Routing Modes**:
  - **Prefixed models** (`provider-1/gpt-4`): Direct routing to specific provider
  - **Unprefixed models** (`gpt-4`): Load-balanced selection across configured providers
- **Streaming Support**: Full SSE (Server-Sent Events) support for streaming responses
- **Async First**: Built on tokio for high-performance async I/O
- **Metrics Collection**: Built-in metrics for monitoring provider performance (latency, throughput, success rates, token usage)
- **Health Checks**: Automatic health tracking with exponential backoff and provider recovery
- **Retry & Fallback**: Automatic retry with exponential backoff and fallback to next available provider on failure
- **Admin UI**: React-based web interface for managing providers, API keys, and viewing metrics
- **Authentication**: Session-based auth with NIP-98 (Nostr), API keys, and internal user/password accounts
- **Database-Backed Config**: MariaDB database for persistent provider, routing, user, and payment configuration
- **CLI Tool**: Command-line interface for additional operations
- **Top-up System**: Lightning Network payment integration (Routstr/PPQ) with auto-generated invoices

## Quick Start

### Docker

YALR needs a MariaDB database. The repo's `docker-compose.yml` starts one beside the server:

```bash
docker compose up -d
```

To run the image on its own, point it at an existing MariaDB (inside a container,
`127.0.0.1` is the container itself, so do not use it):

```bash
docker run -p 3000:3000 \
  -e DATABASE_URL=mysql://yalr:yalr@db-host:3306/yalr \
  -v $(pwd)/data:/app/data \
  voidic/yalr:latest
```

Access the admin UI at http://localhost:3000

### From Source

```bash
# Build and run server
cargo run --bin yalr-server

# Or run with debug info
cargo run --bin yalr-server -- --verbose

# Run CLI tool
cargo run --bin yalr-cli
```

Access the admin UI at http://localhost:3000

### Development Commands

```bash
# Run all tests
cargo test

# Run library tests only
cargo test --lib

# Run specific test module
cargo test --lib router::model_router

# Check compilation
cargo check

# Build Docker image
docker build -t yalr .
```

## Configuration

YALR can be configured via environment variables or a configuration file (`config.yaml`).

### Environment Variables

- `HOST`: Server host (default: `0.0.0.0`)
- `PORT`: Server port (default: `3000`)
- `RUST_LOG`: Logging level (e.g., `info`, `debug`, `trace`)

### Configuration File

Create a `config.yaml` in the working directory:

```yaml
server:
  host: "0.0.0.0"
  port: 3000

database:
  url: "mysql://yalr:yalr@127.0.0.1:3306/yalr"

auth:
  enabled: true
  allowed_pubkeys:
    - "your-nostr-pubkey"
```

`DATABASE_URL` overrides `database.url`. Migrations in `migrations/` run at startup.

To move an existing SQLite install over, stop the server, start it once against an empty
MariaDB database (or just let the import create the schema), then copy the data:

```bash
yalr-cli import-sqlite data/llm_router.db --database-url mysql://yalr:yalr@db:3306/yalr
```

The import brings the SQLite file up to date with `migrations-sqlite/` first, keeps every id,
and refuses to run against a database that already has rows.

### Self-hosting payments

YALR takes money through one provider, set with `payments.provider`:

- `lnd`: Lightning top-ups, anonymous keys, refunds and Lightning payouts straight from
  your own LND node. Sats only, no cards. Needs the node's `tls.cert` and a macaroon.
- `gateway`: the Apex payment gateway, for Lightning, cards (EUR, USD), saved cards,
  auto-reload and on-chain through its pay page. Needs a gateway tenant.

```yaml
payments:
  enabled: true
  provider: lnd
  lnd:
    url: https://127.0.0.1:10009
    tls_cert_path: /lnd/tls.cert
    macaroon_path: /lnd/admin.macaroon
```

Without `provider` the section present decides, and the gateway wins when both are there.
A bad payments section stops the server at start with the reason. See
[docs/payment-providers.md](docs/payment-providers.md) for what each one supports and how
LND settlement resumes after a restart.

### Routstr Discovery

Publishes a Routstr RIP-02 provider announcement (kind 38421) so Routstr clients can find the node. Lightning only, no Cashu `mint` tag.

```yaml
discovery:
  enabled: true
  http_url: "https://yalr.example.com"
  name: "YALR"
  about: "OpenAI-compatible LLM router paid over Lightning"
  relays:
    - wss://relay.damus.io
    - wss://nos.lol
```

`http_url` must be publicly routable. The signing key is generated on first start and kept in the `nostr_identity` table; set `nsec` to use your own. `onion_url`, `provider_id` and `relays` are optional (relays default to damus, purplepag.es, nos.lol, relay.routstr.com and relay.primal.net; `extra_urls` adds more `u` URLs). The announcement lists routing configs not hidden via `model_pricing.is_advertised`, and is republished when they change and every 24 hours.

## Default request body fields

A provider and each routing entry can carry an `extra_body` JSON object that is added to every outbound request on the OpenAI-compatible path (chat, streaming, responses, images). Set it in the admin UI (provider edit dialog, or the braces button on a routing entry) or through the admin API (`extra_body` on `/api/providers` and `/api/routing-configs/providers`). It must be a JSON object; an empty object clears it. Anthropic and other non-OpenAI wires ignore it.

A provider can also carry a `reasoning_effort_map` (`reasoning_effort_map` on `/api/providers`, an object of strings) that rewrites the requested effort before sending, for example `{"xhigh": "high"}`. An empty string value drops `reasoning_effort` from the request, and the key `"*"` matches any effort without its own entry, so `{"*": ""}` makes a provider that rejects the parameter receive none at all.

Merge order, later wins at the top level: provider, then each routing entry from the leaf up to the outermost config, then the client's own fields. Nothing is deep merged, so a client `provider` object replaces the configured one whole.

OpenRouter and Numes pick the upstream endpoint from a `provider` object, so pinning one looks like this:

```json
{
  "provider": {
    "order": ["slug", "slug/endpoint"],
    "only": [],
    "ignore": [],
    "allow_fallbacks": false,
    "sort": "price",
    "quantizations": ["fp8"],
    "max_price": { "prompt": 0.000001, "completion": 0.000004 }
  }
}
```

## API Endpoints

### Admin UI

React 19 + TypeScript 6 + Vite 8 SPA served at `/admin`. Features:

- **Dashboard**: Provider health grid, stat cards (TTFT, latency, TPS, throughput), live WebSocket updates, top-up dialog for payment-enabled providers
- **Providers**: CRUD management, quick-add templates (OpenAI, Anthropic, Ollama, LlamaCpp, OpenRouter), API key generation per provider
- **Config**: Routing configuration CRUD with nested provider-per-config assignment
- **Metrics**: Real-time WebSocket-driven page with 3 independent Recharts (P90 TTFT, Output TPS, Input TPS), cross-provider model breakdown panel, live event stream with click-to-copy errors
- **Users**: User CRUD, user-type management (internal/nostr), API key management, model permission overrides per user
- **Payments**: 4-tab layout — Balances overview, Model Pricing CRUD, Transaction history, Invoice list. Admin credit/debit adjustments
- **Chat**: assistant-ui based chat interface with SSE streaming, model selector, message copying

### Screenshots

<p align="center">
  <strong>Dark Mode</strong> &nbsp;|&nbsp; <strong>Light Mode</strong>
</p>

#### Dashboard

<img src="docs/screenshots/dashboard-dark.png" alt="Dashboard Dark" width="49%" />
<img src="docs/screenshots/dashboard-light.png" alt="Dashboard Light" width="49%" />

#### Metrics

<img src="docs/screenshots/metrics-dark.png" alt="Metrics Dark" width="49%" />
<img src="docs/screenshots/metrics-light.png" alt="Metrics Light" width="49%" />

#### Config

<img src="docs/screenshots/config-dark.png" alt="Config Dark" width="49%" />
<img src="docs/screenshots/config-light.png" alt="Config Light" width="49%" />

#### Users

<img src="docs/screenshots/users-dark.png" alt="Users Dark" width="49%" />
<img src="docs/screenshots/users-light.png" alt="Users Light" width="49%" />

#### Payments

<img src="docs/screenshots/payments-dark.png" alt="Payments Dark" width="49%" />
<img src="docs/screenshots/payments-light.png" alt="Payments Light" width="49%" />

#### Chat

<img src="docs/screenshots/chat-dark.png" alt="Chat Dark" width="49%" />
<img src="docs/screenshots/chat-light.png" alt="Chat Light" width="49%" />

See [AGENTS.md](AGENTS.md) for full design philosophy, theme system rules, and implementation conventions.

### REST API

#### Auth & Setup
- `POST /api/auth/login` — Login (username/password or NIP-98 nostr event)
- `POST /api/auth/logout` — Logout current session
- `GET /api/auth/status` — Check authentication status
- `GET /api/setup/status` — Check if initial admin user exists
- `POST /api/setup/create` — Create first admin user

#### Providers
- `GET /api/providers` — List all providers
- `POST /api/providers` — Create new provider
- `PUT /api/providers/:slug` — Update provider
- `DELETE /api/providers/:slug` — Delete provider

#### Routing Config
- `GET /api/config` — List routing configs
- `POST /api/config` — Create routing config
- `PUT /api/config/:id` — Update routing config
- `DELETE /api/config/:id` — Delete routing config
- `GET /api/config/:id/providers` — List providers assigned to config
- `POST /api/config/:id/providers` — Add provider to config
- `DELETE /api/config/:id/providers/:slug` — Remove provider from config

#### Metrics & Health
- `GET /api/metrics` — Current provider performance metrics snapshot
- `GET /api/metrics/history` — Time-series P90 metrics history
- `GET /api/metrics/health` — Per-provider health state overview
- `WS /api/metrics/ws?token=...` — Real-time WebSocket event stream

#### Users & API Keys
- `GET /api/users` — List all users
- `POST /api/users` — Create user
- `DELETE /api/users/:id` — Delete user
- `GET /api/users/:id` — Get user detail
- `POST /api/users/:id/api-keys` — Create API key for user
- `POST /api/api-keys/:id/disable` — Disable API key
- `POST /api/api-keys/:id/enable` — Enable API key
- `DELETE /api/api-keys/:id` — Delete API key

#### Model Permissions
- `GET /api/users/:id/model-permissions` — Get user's model permission overrides
- `POST /api/users/:id/model-permissions` — Set model permission override
- `DELETE /api/users/:id/model-permissions/:id` — Delete override

#### Payments
- `GET /api/payments/balances` — All user balances
- `GET /api/payments/model-pricing` — Model pricing configuration
- `POST /api/payments/model-pricing` — Create pricing rule
- `PUT /api/payments/model-pricing/:id` — Update pricing rule
- `GET /api/payments/transactions` — Transaction history
- `GET /api/payments/invoices` — Invoice list
- `POST /api/payments/topup` — Create top-up invoice
- `POST /api/payments/adjust` — Admin credit/debit adjustment

#### Router
- `GET /health` - Health check
- `POST /v1/chat/completions` - Chat completion endpoint
- `GET /v1/models` - List available models
- `GET /v1/quota` - Quota windows and headroom for the key's providers
- `GET /v1/usage` - Token, `cost_msat` and `cost_usd` totals for the key
- `POST /v1/audio/transcriptions` - Speech to text (multipart upload)
- `POST /v1/audio/translations` - Speech to English text (multipart upload)
- `POST /v1/audio/speech` - Text to speech, audio streamed back
- `POST /v1/videos` - Video generation job; poll `GET /v1/videos/{id}`, download from `GET /v1/videos/{id}/content`
- `POST /v1/systemone` - Decision models (Jev), also at `POST /api/alpha/decisions`

### Routing preferences

Full-name pools (`vendor/model`, served by several providers at different prices and speeds) can be
ordered by `balanced` (the default, spreads load), `cheapest` or `fastest`. Highest precedence first:

1. The request: OpenRouter style `"provider": {"sort": "price"}` (`cheapest`), `"throughput"`
   (`fastest`, highest recent output tokens per second, TTFT p50 as tie-break) or `"latency"` (lowest
   TTFT p50), or a model suffix: `vendor/model:floor` (cheapest), `vendor/model:nitro` (fastest).
2. A per-model override in the user's settings.
3. The user's default preference.
4. `balanced`.

`GET /api/account/routing` and `PUT /api/account/routing` read and set the default and the per-model
overrides (`{"default": "cheapest", "models": [{"model": "vendor/model", "preference": "fastest"}]}`);
the admin UI has the same under Routing.

Preferences only order healthy providers. Degraded, cooling and unavailable ones stay behind. A
provider with fewer than 5 recent samples is ranked as the pool median for speed, and equal prices
fall back to balanced. Under `cheapest` or `fastest` a sticky session keeps its provider only when it
is at the best price or within 10% of the best speed. A provider owner can set `max_concurrency` on a
provider: at that many requests in flight it is skipped for the next one. Admin routing configs
(`code`, `classify` and so on) keep their own strategy and ignore user preferences. Each request is
billed at the serving provider's price.

### Quota and cost reporting

`GET /v1/quota` works for any API key. It lists the quota windows (`5h`, `7d`, ...) of the
providers the key can route to, and a `summary` a client can act on:

```json
{"windows":[{"provider":"claude-max-2","window":"5h","used_pct":2.0,"resets_at":1794321000000,"status":"allowed"}],
 "summary":{"used_pct":17.0,"window":"7d","resets_at":1794628800000,"exhausted":false,"next_available_at":null}}
```

`summary` is the best provider still routable: its tightest window. When every tracked provider
is blocked, `exhausted` is `true` and `next_available_at` is the earliest reset that frees one.
`provider` is only filled in for admin keys, others get `null` with the same numbers.
`resets_at` and `next_available_at` are epoch milliseconds.

`models` breaks the same report down by routed model name, exactly as configured in the routing
tables, for each model the key may use. Each entry has its own `windows` (only that model's
providers) and a `summary` worked out over those providers alone, so a client can check whether the
model it is about to call is exhausted:

```json
{"models":{
  "code-high":{"summary":{"used_pct":17.0,"window":"7d","resets_at":1794628800000,"exhausted":false,"next_available_at":null},
               "windows":[{"provider":null,"window":"5h","used_pct":2.0,"resets_at":1794321000000,"status":"allowed"}]}}}
```

A model's `summary` follows its routing strategy: under `priority` it reports the first provider (highest weight) that is not blocked, under round-robin the open provider with the lowest `used_pct`.

The top-level `windows` and `summary` still cover every model. `GET /v1/quota?model=code-high`
returns only that model in `models`. Provider names stay admin-only here too.

Every chat and responses completion (stream or not) carries the serving provider's state in
`usage.cost_usd` and `usage.quota` (`{window, used_pct, resets_at}`, the tightest window). Streams put
them in the final usage chunk. Non-stream responses also get the headers `x-yalr-quota-used-pct`,
`x-yalr-quota-window`, `x-yalr-quota-resets-at` and `x-yalr-cost-usd`.

The requested routed model name is added as `usage.quota.model` (stream and non-stream) and the
header `x-yalr-quota-model`. `x-yalr-quota-exhausted` (`true`/`false`) and
`x-yalr-quota-next-available-at` (epoch ms, only when exhausted) come from that model's own
summary, not the serving provider's.

`cost_usd` is the list price of the request, for reporting only; subscription providers still
bill users nothing. It uses the cost the upstream reports (OpenRouter's `usage.cost`) when present,
else a per-model table seeded with Anthropic's published prices (USD per 1M tokens). Override or
extend it in `config.yaml`:

```yaml
list_prices:
  claude-sonnet-4-5:
    input: 3.0
    output: 15.0
    cache_read: 0.3
    cache_write: 3.75
```

When no routable provider can serve a request because of rate limits, the response is a `429`
whose error body carries `next_available_at` (epoch ms) for the soonest reset across providers,
not the longest. A provider that is rate limited fails over to the next healthy one first.

### Anthropic Messages

`POST /v1/messages` speaks the Anthropic Messages wire, so the Anthropic SDKs and
Claude Code can point at YALR. Authenticate with `x-api-key: <yalr key>` (a
Bearer key works too). Requests go through the same model access checks,
billing guard, request log and failover as `/v1/chat/completions`, and bill
identically for the same usage.

```bash
curl http://localhost:3000/v1/messages \
  -H "x-api-key: $YALR_KEY" -H 'anthropic-version: 2023-06-01' \
  -H 'Content-Type: application/json' \
  -d '{"model":"gpt-4o","max_tokens":256,"messages":[{"role":"user","content":"hi"}]}'
```

System prompts, text, image, tool_use and tool_result blocks, tools,
`tool_choice`, `stop_sequences` and `metadata.user_id` are supported.
`thinking.budget_tokens` maps to a reasoning effort (up to 4096 low, up to
16384 medium, above that high) and the `thinking` object is also passed to
providers that understand it. Responses carry `stop_reason` (`end_turn`,
`max_tokens`, `tool_use`, `refusal`) and a `request-id` header. With
`"stream": true` the reply is the Anthropic event stream (`message_start`,
`content_block_start`, `content_block_delta` with text, thinking or
`input_json_delta`, `content_block_stop`, `message_delta` with usage,
`message_stop`). Errors use `{"type":"error","error":{"type":...,"message":...}}`.
A client that drops a stream is still billed for the usage seen.

### Audio (STT / TTS)

The audio endpoints take the same shapes as OpenAI's, so any OpenAI-compatible
client works, and so does any OpenAI-compatible backend: OpenAI itself, Groq,
Speaches, whisper.cpp's server, Kokoro-FastAPI.

```bash
curl http://localhost:3000/v1/audio/transcriptions \
  -H "Authorization: Bearer $YALR_KEY" \
  -F model=whisper-1 -F file=@clip.wav

curl http://localhost:3000/v1/audio/speech \
  -H "Authorization: Bearer $YALR_KEY" -H 'Content-Type: application/json' \
  -d '{"model":"tts-1","input":"hello","voice":"alloy"}' --output out.mp3
```

Routing works exactly as it does for chat: a prefixed model
(`local-whisper/whisper-1`) goes straight to that provider, an unprefixed one
is load balanced across the providers configured for it. A provider with no
audio endpoint answers `Unsupported` and is skipped without any hit to its
health, so chat-only and audio backends can share a routing config. If no
healthy candidate can serve audio, a filtered-out (degraded or unhealthy)
audio provider is tried rather than failing the request.

Transcription bodies are passed through verbatim, so `response_format` values
of `json`, `verbose_json`, `text`, `srt` and `vtt` all work. Speech audio is
streamed to the client as it arrives from the backend. Uploads are capped at
256 MB.

`GET /v1/audio/voices?model=...` returns the voice names a TTS model accepts,
where the upstream publishes them (OpenRouter does; Kokoro has 54, Gemini TTS
30). An empty list means the backend does not advertise its voices, not that it
takes none. Most backends reject a request whose voice they do not know, so
this is how a client picks a valid one.

The admin chat page picks up audio models automatically: a mic button appears
in the composer when a transcription model is reachable, and a read-aloud
button on assistant messages when a speech model is. Models are recognised by
name (`whisper`, `parakeet`, `tts`, `kokoro`, and similar).

Billing still meters chat tokens only, so audio requests are charged the flat
per-request fee and nothing else.

### Decision models (Jev)

Decision models such as TypeSafe Jev and NeoHorse-Jev-4B answer typed
questions (`choice`, `noul`, `score`) about a `state` and return probabilities
instead of text. YALR serves them on `POST /v1/systemone`, the System One shape
that TypeSafe, OpenRouter and the NeoHorse runtime all accept, so the TypeSafe
SDK works with `TYPESAFE_BASE_URL` pointed at YALR.

```bash
curl http://localhost:3000/v1/systemone \
  -H "Authorization: Bearer $YALR_KEY" -H 'Content-Type: application/json' \
  -d '{"model":"openrouter/typesafe/jev-1.13","state":"I was charged twice",
       "questions":{"team":{"type":"choice","instructions":"Which team?",
       "criteria":{"billing":"Charges and refunds","other":"Anything else"}}}}'
```

Any OpenAI-compatible provider can serve them: the request goes to
`{base_url}/systemone`, so an OpenRouter provider (`https://openrouter.ai/api/v1`)
reaches Jev, and a local NeoHorse runtime is added with base URL
`http://host:8080/v1`. Routing and failover match audio: a backend without the
route is skipped without touching its health. The response body is passed
through unchanged, and `usage` feeds token metrics and billing. `model`,
`state`, `questions` and the NeoHorse `image` field are forwarded; OpenRouter
extras such as `provider` and `session_id` are dropped.

## Architecture

### Entry Points

- **Server**: `src/bin/server.rs` - HTTP server and API handlers
- **CLI**: `src/bin/cli.rs` - Command-line interface

### Core Components

```
┌─────────────────┐
│   Admin UI      │
│  (React/TS)     │
└────────┬────────┘
         │
┌────────▼────────┐
│   YALR Server   │
│   (Rust/Axum)   │
└────────┬────────┘
         │
    ┌────┴────┐
    │         │
┌───▼──┐  ┌──▼───┐
│Route │  │Auth  │
│Engine│  │Keys  │
└───┬──┘  └──┬───┘
    │        │
┌───▼────────▼──┐
│  Providers    │
│ (OpenAI, etc) │
└───────────────┘
```

### Routing Flow

**Prefixed models** (`provider-1/gpt-4`):
1. Split on `/` to get provider slug and model name
2. Route directly to specified provider via `RoutingEngine::route_by_slug()`
3. Bypasses load balancing

**Unprefixed models** (`gpt-4`):
1. Route through `RoutingEngine` for load-balanced selection
2. Match model name against `routing_config_providers` table
3. Use round-robin strategy to select from active providers
4. Fall back to first available routing config if no match

### Source Structure

```
src/
├── bin/
│   ├── server.rs    # HTTP server entry point
│   └── cli.rs       # CLI entry point
├── api/
│   └── handlers.rs  # HTTP request handlers
├── auth/            # Authentication (NIP-98, sessions)
├── db/              # Database layer (MariaDB, all SQL lives here)
├── router/
│   ├── engine.rs    # Core routing engine
│   ├── model_router.rs  # Model-specific routing
│   └── strategies/  # Routing strategies
├── providers/       # Provider implementations
│   └── provider_trait.rs  # Provider trait definition
├── metrics.rs       # Metrics and health tracking
├── config.rs        # Configuration loading
└── state.rs         # Application state
```

## Health & Retry System

### Health States

- **Healthy**: Normal operation, accepting requests
- **Degraded**: Elevated error rate, still accepting but with backoff
- **Unhealthy**: High failure rate, temporarily unavailable

### Retry Behavior

- Automatic retry with exponential backoff (`base_backoff * 2^consecutive_failures`)
- Fallback to next available provider on failure
- Provider recovery after successful requests
- Respects `retry_after` headers from providers

## Testing

```bash
# Run all tests
cargo test

# Run library tests only
cargo test --lib

# Run specific test module
cargo test --lib router::model_router
```

Tests use:
- `wiremock` for HTTP mocking in provider tests
- A throwaway MariaDB database per test (`Database::test()`), see Testing Conventions in `AGENTS.md`
- Inline test modules: `#[cfg(test)] mod tests { ... }`

## Deployment

### Docker

Multi-stage build with:
- Rust builder for compilation
- Bun for Admin UI build
- Debian slim runtime

### Docker Compose

```yaml
services:
  db:
    image: mariadb:11
    restart: unless-stopped
    command: ["--max-allowed-packet=64M"]
    environment:
      - MARIADB_DATABASE=yalr
      - MARIADB_USER=yalr
      - MARIADB_PASSWORD=yalr
      - MARIADB_RANDOM_ROOT_PASSWORD=1
    volumes:
      - ./data/mariadb:/var/lib/mysql
    healthcheck:
      test: ["CMD", "healthcheck.sh", "--connect", "--innodb_initialized"]
      interval: 5s
      timeout: 5s
      retries: 20

  yalr:
    image: voidic/yalr:latest
    restart: unless-stopped
    depends_on:
      db:
        condition: service_healthy
    ports:
      - "3000:3000"
    volumes:
      - ./data:/app/data
    environment:
      - DATABASE_URL=mysql://yalr:yalr@db:3306/yalr
```

The `DATABASE_URL` is required: without it the server uses `database.url` from
`config.yaml`, which defaults to `127.0.0.1` and fails with `PoolTimedOut` after 30 s.
No `config.yaml` is needed. Mount one at `/app/config.yaml` only to change defaults.

## License

MIT
