# Egress pool: bundled relay and auto-deploy

A free-tier upstream enforces its quota **per egress IP**, not per account or key. One
RRouter host is one address, so every `free` call competes for one bucket. The egress pool
fixes that by routing free-mode traffic through small relays on other hosts; this guide
covers the relay RRouter ships and the deployer that creates it.

Read [`docs/FREE_MODE.md`](../FREE_MODE.md) for what `free` means and
[`issue #19`](https://github.com/centopw/RRouter/issues/19) for the measurements behind the
per-IP claim. The pool's own config keys and dispatch rules live in the egress section of
[`docs/CONFIG.md`](../CONFIG.md).

| Piece | Where |
| --- | --- |
| Relay source (`builtin:edge-worker`) | [`edge/`](../../edge) — one core + one adapter per platform |
| Deployer | [`crates/rrouter-gateway/src/egress_deploy.rs`](../../crates/rrouter-gateway/src/egress_deploy.rs) |
| Admin API | `POST /api/egress/deploy`, `POST /api/egress/onboard`, `GET /api/egress` |
| Store | the egress pool (see `docs/FREE_MODE.md`) |

## Why the relay is bundled

`builtin:edge-worker` is compiled into the binary with `include_str!` from `edge/`, so a
deploy pushes source the operator never has to clone, and the source version moves with the
RRouter version. The deployed artifact is always **one file**: `edge/relay.js` followed by
the platform adapter in `edge/adapters/`.

```sh
node edge/bundle.mjs cloudflare   # print the exact Cloudflare artifact
node edge/bundle.mjs vercel       # print the exact Vercel function body
node edge/bundle.mjs netlify      # print the exact Netlify edge function
node --test edge/relay.test.mjs   # relay behaviour (loopback only, no network)
```

### What the relay does

An authenticated, unbuffered, ordered-failover pass-through to OpenAI-compatible upstreams.
It selects no models and rewrites no payload — RRouter owns routing; the relay only changes
the source address.

| Endpoint | Behaviour |
| --- | --- |
| `GET /health` | Open. `{ok, runtime, version, configured, upstreams, chain, targets, egress: [{ip, colo}]}`. The relay **probes its own egress address** (`/cdn-cgi/trace` on Cloudflare, then `EGRESS_ECHO`, then `api.ipify.org`) and caches it for 60 s. |
| `GET /v1/models` | Union of every member's `/models`, deduplicated by `id`, first member wins. |
| `POST /v1/chat/completions` and any other `/v1/*` | Ordered failover over the chain. Response carries `x-edge-upstream`, `x-edge-ms`, `x-edge-trail`, `x-edge-version`. |
| `OPTIONS *` | CORS preflight. |

Environment (set as bindings by the deployer, never in the repository):

| Name | Meaning |
| --- | --- |
| `PROXY_KEY` | The relay's bearer secret. Unset ⇒ every `/v1/*` call answers `503`. Wrong bearer ⇒ `401`. |
| `UPSTREAMS` | Ordered chain. JSON array (`["https://a/v1", {"url": "...", "key": "…", "name": "…"}]`) or the prototype's comma form (`url|key|name,…`). Empty is legal. |
| `ALLOW_TARGETS` | `0`/`false` pins the relay to `UPSTREAMS`. Default accepts `x-edge-target` and `x-edge-key`. |
| `EGRESS_ECHO` | Optional override for the address probe. |
| `ATTEMPT_TIMEOUT_MS` | Per-attempt deadline, default `150000`. |

A member's `key` overrides the caller's bearer for that hop; without one the caller's
`authorization` is forwarded. When neither exists the header is **omitted**, not set to a
placeholder — Cloudflare's own keyless gateway answers `401` to `authorization: none`.

### Failover rules

A member is abandoned only **before the client has a status line**:

- a transport error or the per-attempt timeout;
- `429` and any `5xx`;
- a body that fails before its first byte.

A `4xx` that is not a throttle is the caller's answer and is returned as-is: retrying it on
another member would spend a second account on a request that cannot succeed.

Non-stream responses are **fully buffered before the status line**, so a truncated upstream
body fails over instead of surfacing as a half-written `200`. Streamed responses use a
**first-byte gate**: the relay reads one chunk before returning, then streams the rest
without buffering. An upstream that dies after its first byte produces an aborted body, not
a `200` that claims to be complete.

### Passthrough targets and the attempt credential

`x-edge-target: https://api.provider.example/v1` replaces the chain for one request. This is
how the dispatcher routes an already-selected provider account through a different source
address without configuring a chain per egress. It is accepted only with a valid bearer
(and only while `ALLOW_TARGETS` is not disabled), because it turns the relay into a general
forwarder.

`x-edge-key: Bearer <account key>` carries that attempt's own credential. In target mode the
relay forwards **only** this value as the upstream `authorization`; the inbound
`authorization` is the relay's `PROXY_KEY` and is never forwarded upstream. With no
`x-edge-key` the header is omitted entirely — keyless and `Bearer public` sends stay
keyless instead of leaking the relay secret or tripping a provider `401`.

A fixed `UPSTREAMS` member keeps the older pass-through behaviour: its own `key` wins, and
without one the caller's `authorization` is forwarded (a caller of a chain relay is the
provider client). `x-edge-key` never travels upstream and never appears in a response.

### Capability gate

`GET /health` reports `targets` and `keys` together; both are `false` when
`ALLOW_TARGETS=0`, because a relay pinned to a chain cannot honour a dispatcher-chosen
target and therefore cannot honour its credential either. The dispatcher leases a member
only when `/health` says `keys: true`, so a relay built before this contract keeps
receiving keyless traffic at most, never a request whose credential it would substitute.
`keys` is reported by the deployed relay itself; no member configuration can fake it.

### Trust

Capability alone is not enough to receive a credential. A **keyed** free account is leased a
member only when the member is `trusted`, `trusted` is re-checked together with the
`https` base URL and a live `keys: true` + `targets: true` health, and untrusted or
connected third-party relays carry keyless/`Bearer public` traffic only — keyed accounts
skip them and go direct. Trust is a stored flag (`trusted`, default `false`, audited when it
changes); only an admin can set it on a connected relay, and the deployer sets it on the
members it creates because RRouter generated that source and holds its secret. Omitting it
would deploy a relay that no keyed account may ever use.

`x-edge-key` is a credential: the relay neither logs it nor echoes it, and it is on the
gateway's redaction list, so it never reaches request logs or telemetry.

## Deploying

```sh
curl -sS -X POST http://127.0.0.1:20128/api/egress/deploy \
  -H 'content-type: application/json' \
  -d '{
    "provider": "cloudflare",
    "project": "freellmapi-edge",
    "account_ref": "<account id from the dashboard URL>",
    "token_ref": "env:CLOUDFLARE_API_TOKEN",
    "platforms": ["kilo", "ovh"],
    "region_hint": "hkg",
    "upstreams": ["https://api.ovh.example/v1"],
    "max_rps": 2
  }'
```

The call is synchronous and returns only when the relay answers `/health` (or after the
platform's propagation window, with a warning):

```json
{
  "deployed": true,
  "platform": "cloudflare",
  "project": "freellmapi-edge",
  "base_url": "https://freellmapi-edge.hce.workers.dev/v1",
  "created": true,
  "duplicate_bucket": false,
  "duplicate_of": null,
  "health": {"ok": true, "egress_ip": "2a06:98c0:3600::103", "colo": "HKG", "latency_ms": 80},
  "member": {"id": "worker-freellmapi-edge", "kind": "worker", "base_url": "…", "health": {…}}
}
```

A failure is a `>=400` with the platform's own sentence, never a silent no-op:

```json
{"error": {"message": "cloudflare refused the token (HTTP 403): workers script upload: … token lacks Workers Scripts:Edit", "type": "egress_deploy_unauthorized", "code": 403}, "message": "…"}
```

### Request fields

| Field | Meaning |
| --- | --- |
| `provider` | `cloudflare` / `vercel` / `netlify` (aliases `kind`, `platform`; `worker` = `cloudflare`). `deno`, `vps` and `custom` are not deployable — use `POST /api/egress/onboard`. |
| `token_ref` | Vault reference: `env:NAME`, `file:PATH`, or a bare `NAME` read as an environment variable. Preferred. |
| `token` | Inline token for one interactive onboarding. Never persisted, never echoed; without `token_ref` a refresh has to be given the token again. |
| `project` | Platform project/script name. Slugified; default `rrouter-edge`. |
| `account_ref` | Cloudflare account id, Vercel team (`team_…` id or slug), Netlify account slug. |
| `upstreams` | Fixed chain: array of URLs or `{url, key?, name?}` objects. |
| `id` | Egress id; default `<kind>-<project>`. Stable across refreshes. |
| `platforms`, `region_hint`, `mode`, `max_rps`, `max_rpd` | Copied onto the pool member. |
| `region` | Vercel region id (`sin1`, `iad1`). |
| `egress_echo` | Address-probe override, bound on the relay. |
| `allow_targets` | `false` binds `ALLOW_TARGETS=0`. |

### What the deployer does per platform

**Cloudflare Workers** (`PUT /accounts/{account}/workers/scripts/{project}`)

1. `GET …/workers/subdomain` — no claimed `workers.dev` subdomain means no public URL, and
   the deploy stops before uploading an orphan script.
2. Multipart module upload: `metadata` (`main_module`, `compatibility_date`,
   `bindings[]`) plus `worker.js`. `PROXY_KEY` is a `secret_text` binding; `UPSTREAMS`,
   `ALLOW_TARGETS` and `EGRESS_ECHO` are `plain_text`.
3. `PUT …/scripts/{project}/subdomain {"enabled": true}`.
4. Public URL is `https://{project}.{subdomain}.workers.dev/v1`.

**Vercel** (`POST /v13/deployments`)

- Inline files: `api/v1/[...path].js` (the bundle) and `vercel.json` (two rewrites,
  `/v1/:path*` → `/api/v1/:path*` and `/health` → `/api/v1/health`).
- Polls `GET /v13/deployments/{id}` until `readyState` is `READY`; `ERROR`/`CANCELED` fails
  the deploy.
- `account_ref` becomes `?teamId=` (an id starting `team_`) or `?slug=` (a slug).

**Netlify** (`POST /api/v1/sites`, `POST …/deploys`)

- Finds the site by name, creating it when absent, then **clears the default build
  command** (`PATCH …/sites/{id}` `{"build_settings":{"cmd":""}}`).
- Digest deploy: `POST …/sites/{id}/deploys {"files": {"/netlify/edge-functions/relay.js":
  "<sha256>"}}`; the digest is uploaded only when the response lists it as `required`.
- Polls `GET /api/v1/deploys/{id}` until `state` is `ready`; `error`/`rejected` fails.

After the deployment is live the deployer probes `/health`, compares the reported egress
address with every registered member, and reports the `keys` capability it observed (a
relay that cannot honour `x-edge-key` is not usable for keyed free accounts), then `POST`s
the member (and `POST`s
`/api/egress/health {"id"}` so the pool's stored health matches the deploy). Platform API
bases are injectable (`PlatformApis`), which is how the tests run against local mocks and
never touch the network.

### Adapter notes that cost a day each

- **Vercel refuses the Edge runtime** for deployments (`invalid_function_runtime`, then
  "Edge runtime is deprecated and cannot be used for anonymous deployments"). The adapter is
  a Node function that converts `req`/`res` to a Fetch `Request`/`Response` and pipes the
  body with `Readable.fromWeb`. Hobby plans also cap function duration (10 s default,
  60 s when configured) — a long stream needs a plan that allows it.
- **Netlify sites created through the API default to a `hugo` build command**, and the first
  deploy then fails before the edge function is considered. The deployer patches
  `build_settings.cmd` to `""`; the CLI equivalent is `--no-build`.
- **Cloudflare's keyless gateway `401`s on any placeholder bearer**, so the relay omits
  `authorization` when neither the caller nor the member supplies a key.
- **Cloudflare Workers share an address per account.** Two scripts, one IPv6 — see below.
- Cloudflare `Error 1027` means the free 100k req/day account ceiling is hit; that is a
  platform limit, not an upstream throttle, and no member configuration avoids it.

## The per-IP quota model

Free tiers enforce limits on the **calling address**. Measured ceilings and where they
apply:

| Upstream | Observed limit | Enforced per |
| --- | --- | --- |
| Kilo gateway | 200 req/hour | egress IP |
| OVH AI Endpoints (Kepler) | 2 req/min | egress IP |
| Most `:free` OpenRouter/gateway routes | rpm + rpd | egress IP |

Platform-side allowances are one to two orders of magnitude larger, so the platforms are
not the constraint:

| Platform | Free allowance | Egress identity |
| --- | --- | --- |
| Cloudflare Workers | 100k req/day/account | one shared IPv6 per account |
| Vercel Hobby | 1M invocations/month | rotates within the account's region (`sin1`, `iad1`, …) |
| Netlify Edge Functions | 300 credits ≈ 1.5M requests | one address per site region |

Consequences the pool is built around:

1. **One extra worker is not one extra bucket.** Two Workers in one account reported the
   same IPv6 across every sample; egress identity is per account/region, not per script.
2. **Regions are buckets.** Two Vercel accounts in different regions landed in genuinely
   different ranges.
3. **Everything here is a relay, not a router.** The relay forwards to a fixed chain (or the
   `x-edge-target` the dispatcher supplies); it never picks a model.

## The duplicate-bucket rule

`GET /health` exists mainly to answer one question: *which address does this relay leave
from?* Every deploy and every `POST /api/egress/health` compares the reported address with
every member that already reports one. A match sets `duplicate_bucket: true` (and names
`duplicate_of`) in the deploy response, and the pool does not count it as new capacity.

This is the single most important guard against vanity scaling: adding a fourth script to
the same Cloudflare account adds quota for nothing and hides the real bottleneck, while
looking like a bigger pool in the dashboard.

What a duplicate is **not**: it is not a reason to delete the member. Its `platforms` list
may still reach a different provider range, and it is a warm standby for the account it
shares. Treat the pool size as "distinct addresses", and show `duplicate_buckets` from the
pool summary next to `total`.

Addresses can rotate (Vercel rotates within a region). A rotated address is a *new*
observation, not a broken member: the probe refreshes `egress_ip` on each health pass, and
only the current value participates in the duplicate check.

## Secrets

- Platform tokens are account-level authority. They belong in the vault and are referenced
  as `token_ref`; a token in the deploy body is used once and never stored.
- `secret_ref` and `token_ref` share one grammar: `env:NAME`, `file:PATH`, bare `NAME` =
  environment variable. Nothing else is allowed, and error messages name the reference, never
  the value.
- The relay's own bearer (`PROXY_KEY`) is generated once per egress, sent inline in the pool
  upsert, written `0600` by the pool, and reported back only as `secret_ref`. A refresh
  resolves that reference and reuses the secret instead of rotating it.
- No response body ever contains a platform token or the relay secret; `Secret`'s `Debug`
  impl prints `Secret("***")`.

## Testing

```sh
cargo test -p rrouter-gateway --test egress_deploy   # deployer, mocks on loopback only
node --test edge/relay.test.mjs                      # relay core, mocks on loopback only
```

The deploy tests assert the exact calls (multipart bindings, inline Vercel files, Netlify
digests), the typed failure on a token without scope, secret reuse on refresh, and the
duplicate-bucket report. No test has network access to a platform.
