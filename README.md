<p align="center"><img src="docs/assets/readme/hero.png" alt="RRouter — one endpoint for every model"></p>

# RRouter

**One endpoint for every model, in one Rust binary.**

RRouter is a self-hosted AI gateway. Point Cursor, Cline, Codex CLI, Aider, or your own
backend at it, and it routes each request to whichever provider account you configured —
translating between OpenAI Chat, OpenAI Responses and Anthropic Messages on the way in and
out.

The default install is a single binary with SQLite, the encryption key material and the
dashboard all inside it and one data directory. Node builds the dashboard; it is not a
runtime dependency. For active-active scaling, the same binary runs on an external
Postgres + Redis backend.

- **Single binary, embedded storage.** SQLite and the dashboard are compiled in; a fresh
  data directory is a complete install.
- **Optional HA backend.** Postgres + Redis for shared quotas, caches, breaker state and
  leader-leased workers across replicas, with zero-downtime rolling upgrades.
- **Protocol translation, not a proxy.** Anthropic clients can talk to a Codex account, and
  OpenAI clients get OpenAI-shaped streams back.
- **Account failover.** Rate-limited or broken accounts are skipped; a per-account breaker
  half-opens to probe recovery. 429 cooldowns are scoped per model.
- **Secrets stay secret.** Provider credentials are AES-256-GCM at rest; gateway keys are
  SHA-256 hashes and printed once.
- **A real model registry.** Catalog, provider `/models`, models.dev metadata, custom rows,
  provider coverage, disabled models and grouped model boards.
- **Caching built to survive provider prompt caches.** A canonical response cache, a
  scope-partitioned semantic cache, and conversation-pinned accounts so KV caches hit.
- **Token trimming.** [RTK](docs/COMPRESSION.md) compresses noisy tool results with
  session-pinned deduplication, Caveman asks for terse replies, both bypassable per request.
- **Free mode.** Discovers zero-priced models from public catalogs and routes `free` across
  them, with optional fallback when a paid route runs out of quota.
- **Native web search.** Route Anthropic, OpenAI/Codex, xAI or Gemini through their own
  hosted search tools and return one cited answer from `/v1/search`.
- **Smart quota auto-ping.** Warm Claude/Codex subscription windows on reset, on a schedule,
  or with usage-aware staggered resets across accounts.

## Preview

<p align="center"><img src="docs/assets/readme/preview.gif" alt="Walkthrough: Activity, Models, Providers and global search"></p>

## See it

<p align="center"><img src="docs/assets/readme/flow.png" alt="Clients to RRouter to providers"></p>

<p align="center"><img src="docs/assets/readme/features.png" alt="Protocol translation, failover, encrypted secrets, quota auto-ping"></p>

| Usage overview | Model registry |
| --- | --- |
| [![Usage overview with the request log](docs/screenshots/activity.png)](docs/screenshots/activity.png) | [![Models registry](docs/screenshots/models.png)](docs/screenshots/models.png) |
| **Provider accounts** | **API keys** |
| [![Providers](docs/screenshots/providers.png)](docs/screenshots/providers.png) | [![API keys](docs/screenshots/keys.png)](docs/screenshots/keys.png) |

[Evaluation suites](docs/screenshots/evals.png) · [Webhook delivery](docs/screenshots/webhooks.png) · [Models on mobile](docs/screenshots/models-mobile.png) · [Webhooks on mobile](docs/screenshots/webhooks-mobile.png)

## Install

One line, Linux or macOS. Needs `curl`, `tar` and a POSIX shell. The installer resolves the
latest release for your OS/architecture, verifies its SHA-256 and installs to
`/usr/local/bin` (or `~/.local/bin`):

```sh
curl -fsSL https://raw.githubusercontent.com/centopw/RRouter/main/install.sh | sh
```

Pin a release or choose a directory:

```sh
RROUTER_VERSION=v0.53.0 RROUTER_INSTALL_DIR="$HOME/bin" \
  sh -c "$(curl -fsSL https://raw.githubusercontent.com/centopw/RRouter/main/install.sh)"
```

`v0.53.0` is the newest published release.

The Linux builds need glibc; on Alpine (musl), take Docker or build from source.

From source: Rust through rustup — the `rust-toolchain` file pins 1.100.1, which rustup
installs on the first build — plus a C linker (`xcode-select --install` on macOS,
`build-essential` on Debian/Ubuntu). Node is not needed: the committed `ui/dist` is
embedded by `cargo build`.

```sh
git clone https://github.com/centopw/RRouter && cd RRouter
cargo build --release
./target/release/rrouter
```

## First start

`rrouter` listens on http://127.0.0.1:20128. On the first start it prints
`Setup code: XXXX-XXXX` to the terminal or container log and writes it to
`<data_dir>/setup-code.txt`. If the log is gone, print it again:

```sh
rrouter admin show-setup-code   # same data dir; exits once an owner exists
```

State lives in `./data` relative to the working directory — the SQLite database,
`master.key` and `jwt.key` — so start `rrouter` from the directory that should own it, or
set `RROUTER_DATA_DIR`. Back that directory up, `master.key` first.

Open http://127.0.0.1:20128, enter the setup code, create the owner account, and save the
ten recovery codes. Each code can reset your password once.

The setup wizard connects a provider, creates a client key and sends a first request; it
ends on Quick start with that model selected.

## Quick start

<p align="center"><img src="docs/assets/readme/quickstart.png" alt="Install, then point any client at RRouter"></p>

The setup wizard creates a client key; later ones come from **API keys → Create key** in the
dashboard sidebar. The key is shown once, as `sk-rr-...` — copy it then.

List the models this gateway can serve, with that key:

```sh
curl -s http://127.0.0.1:20128/v1/models \
  -H "Authorization: Bearer sk-rr-..."
```

Any `id` in the response is a valid `model`. A `codex/...` id needs a connected Codex
account, so start with an id from a provider you connected. Send a request:

```sh
curl -s http://127.0.0.1:20128/v1/chat/completions \
  -H "Authorization: Bearer sk-rr-..." \
  -H "Content-Type: application/json" \
  -d '{"model":"<id from /v1/models>","messages":[{"role":"user","content":"ping"}]}'

export ANTHROPIC_BASE_URL=http://127.0.0.1:20128
export ANTHROPIC_AUTH_TOKEN=sk-rr-...
```

Those two variables point Claude Code and other Anthropic SDK clients at RRouter, whose base
URL is the address without `/v1`; OpenAI SDKs and tools use
`http://127.0.0.1:20128/v1` instead.

The same traffic works on `/v1/messages` and `/v1/responses`; the model string decides
where it goes, not the protocol. A request for `free` (or `free/<model>`) routes across the
zero-priced pool once Free mode is enabled.

## Deploy

| Method | Start | Guide |
| --- | --- | --- |
| Docker | `docker compose up -d`, after the [one-line `.env` step](docs/deploy/docker.md#run) | [Docker](docs/deploy/docker.md) |
| Kubernetes | create the `rrouter-admin` Secret, then `kubectl apply -f deploy/k8s.yaml` | [Kubernetes](docs/deploy/kubernetes.md) |
| Helm | `helm install rrouter deploy/helm/rrouter -n rrouter --create-namespace --set admin.value='<long random token>'` | [Helm](docs/deploy/helm.md) |
| systemd | install `deploy/rrouter.service` | [systemd](docs/deploy/systemd.md) |
| Binary | run the release tarball | [Operations](docs/DEPLOY.md) |

With SQLite, **one process per data directory**: Kubernetes and Helm use one replica with
`Recreate`. Back up the data directory, especially `master.key`. For active-active
scaling, set `RROUTER_STORE_BACKEND=postgres`, `RROUTER_DATABASE_URL`, a shared
`RROUTER_MASTER_KEY` and `RROUTER_REDIS_URL`; the chart then switches to `RollingUpdate`
with a `PodDisruptionBudget`. Choose a method and read
[Deployment overview](docs/deploy/README.md), then [Operations](docs/DEPLOY.md) for
exposure, TLS, backups, restore drills and upgrades.

## Documentation

| Read | For |
| --- | --- |
| [Docs index](docs/README.md) | Everything below in one map |
| [API](docs/API.md) | Endpoints, dialects, usage queries |
| [Routing](docs/ROUTING.md) | Aliases, combos, strategies, breakers, free mode |
| [Models](docs/MODELS.md) | Registry, disabled models, provider coverage, group refs |
| [Model presets](docs/MODEL_PRESETS.md) | Saved layouts, reorder/hide, revision conflicts |
| [Keys and limits](docs/KEYS.md) | Limits, teams, guardrails, PII redaction |
| [Providers](docs/PROVIDERS.md) | API-key and OAuth support, endpoints, Antigravity |
| [Free mode](docs/FREE_MODE.md) | Zero-price discovery, `free` routing, quota fallback |
| [Caching](docs/CACHING.md) | Response cache, semantic cache, prompt-cache preservation |
| [Compression](docs/COMPRESSION.md) | RTK and Caveman, their settings, per-request headers |
| [Observability](docs/OBSERVABILITY.md) | Request IDs, metrics, traces, dashboard |
| [Security](docs/SECURITY.md) | Encryption, admin gate, accounts, audit |
| [Configuration](docs/CONFIG.md) | Every environment variable |
| [Kubernetes](docs/deploy/kubernetes.md) | Postgres + Redis HA, replicas, migration |
| [Updates](docs/UPDATES.md) | Update checks and deployment-specific upgrades |
| [Architecture](docs/ARCHITECTURE.md) | Crates and request flow |
| [Development](docs/DEVELOPMENT.md) | Build, dashboard dev server, tests |

## At a glance

- **Inference:** `/v1/chat/completions`, `/v1/responses`, `/v1/messages`, `/v1/embeddings`,
  `/v1/search`, token counting, images, audio, rerank, files and batches when the provider
  declares them.
- **Model strings:** `code/model` (`oai/gpt-4.1`) or `provider/model`; every provider has an
  editable, unique shorthand, and operator-defined providers get their own id and code.
  Aliases, `combo:<name>` and the reserved `free` ref also resolve; bare ids expand across
  connected providers.
- **Strategies:** priority, weighted, least-latency, least-busy, usage-based and cheapest;
  canary, hedging and provider policy are request-scoped.
- **Limits:** rpm, tpm, token/USD budgets, allowed models, expiry, team budgets, guardrails
  and PII redaction.
- **Ops:** `/health`, `/ready`, Prometheus `/metrics`, request/attempt traces, audit and
  signed webhooks.
- **Dashboard:** a domain-grouped sidebar — Workspace (Providers, Models, Usage, API keys),
  Routing (Quick start, Combos, Playground, Presets, Compression, Search, Rerank,
  Embeddings), Access (Teams, Users, Audit), System (Health, Logs, Webhooks, Settings).

## Tests

```sh
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
./scripts/verify.sh
python3 scripts/e2e_smoke.py
python3 scripts/oauth_smoke.py
```

See [Development](docs/DEVELOPMENT.md) for dashboard dev, load tests and the offline
acceptance harnesses. README screenshots and the preview are regenerated with
`RROUTER_README_SHOTS=1` and `ui/tests/browser/readme-shots.spec.ts` / `readme-video.spec.ts`;
the normal browser suite skips them.

## License

MIT. Wire formats were re-derived from the providers' published APIs and observed behaviour.
