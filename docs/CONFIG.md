# Declarative configuration (v1)

RRouter reads the environment. It can also read one JSON file named by
`RROUTER_CONFIG`, which lets a deployment keep its non-secret settings in version
control while the environment still supplies secrets and per-host overrides.

```
environment variable  >  config file  >  built-in default
```

The file is optional. Without `RROUTER_CONFIG` nothing changes: the binary is
configured exactly as before.

## Why JSON

There is no YAML dependency and no second schema. Every file key maps to one environment
variable, and both go through the same defaults, ranges, clamping and error messages —
so a value behaves identically whichever layer set it.

A file that cannot be read is refused rather than half-applied, and the message names
what to change instead of quoting the parser: a key the schema does not know is answered
with the nearest key it does (`did you mean "strategy"?`), a key that only exists as an
environment variable is answered with that variable, a value of the wrong shape is
answered with the shape the key takes (`"require_api_key" takes true or false, without
quotes`), and an empty file, a top-level array or a YAML/TOML document is answered with
the smallest file that would work, `{"require_api_key": true}`. A key inside a nested
block is named by its path (`"health.min_samples"`), a value of the wrong shape is never
quoted back (a secret typed where a value is expected stays out of the message), an
`egress` entry is still named by its id and by its `base_url`'s scheme and host — the
path, credentials, query and fragment are dropped, and a `base_url` with no host (an
opaque `mailto:`-style URL) is not repeated at all — and line and column are kept where
they help. Anything spelled like `port` or `host`, right type or not, is answered with
`RROUTER_PORT` / `RROUTER_HOST` rather than with advice about the value.

## Keys

Every key is optional and matches the environment variable in lowercase:

| File key | Environment | Notes |
| --- | --- | --- |
| `data_dir` | `RROUTER_DATA_DIR` | |
| `master_key` | `RROUTER_MASTER_KEY` | **reference only**, see below |
| `require_api_key` | `RROUTER_REQUIRE_API_KEY` | `true`/`false`, also `1`/`0`, `yes`/`no`, `on`/`off`; anything else is refused with that list |
| `request_timeout_secs` | `RROUTER_REQUEST_TIMEOUT_SECS` | whole-request budget; also the retry deadline across every attempt; whole seconds only, so `5m` is refused in favour of `300` |
| — | `RROUTER_STREAM_FIRST_BYTE_TIMEOUT_SECS` | environment only; default 60; `0` disables; no commit to the client before the first meaningful frame |
| — | `RROUTER_STREAM_IDLE_TIMEOUT_SECS` | environment only; default 120; `0` disables; longest allowed gap between two upstream frames |
| — | `RROUTER_MAX_RESPONSE_BYTES` | environment only; default 32 MiB; cap on a non-streaming success body |
| — | `RROUTER_MAX_ERROR_BODY_BYTES` | environment only; default 64 KiB; cap on an upstream error body |
| `connect_timeout_secs` | `RROUTER_CONNECT_TIMEOUT_SECS` | |
| `log_filter` | `RUST_LOG` | |
| `static_dir` | `RROUTER_STATIC_DIR` | served under `/ext/`; a folder that does not exist or holds no `index.html` warns at startup |
| `cors_origins` | `RROUTER_CORS_ORIGINS` | array of browser origins, `scheme://host[:port]`; `*` is refused and an entry a browser never sends warns |
| `allow_remote_admin` | `RROUTER_ALLOW_REMOTE_ADMIN` | permits a non-loopback bind; refused at startup without `admin_token` |
| `admin_token` | `RROUTER_ADMIN_TOKEN` | **reference only** |
| `max_concurrency` | `RROUTER_MAX_CONCURRENCY` | |
| `max_attempts` | `RROUTER_MAX_ATTEMPTS` | default 4, clamped to 1–8, counts every send including retries of the same model, so a combo with more members may end before its last one is tried |
| `retry_attempts` | `RROUTER_RETRY_ATTEMPTS` | clamped to 0–5 |
| `retry_base_ms` | `RROUTER_RETRY_BASE_MS` | clamped to 0–5000 |
| `retry_max_ms` | `RROUTER_RETRY_MAX_MS` | clamped to 0–60000 |
| `hedge_ms` | `RROUTER_HEDGE_MS` | clamped to 0–60000; `0` disables hedging; restart-only |
| `canary` | `RROUTER_CANARY` | `model=provider:percent`; empty/`off` disables; reloadable |
| `subscription_reserve_percent` | `RROUTER_SUBSCRIPTION_RESERVE_PERCENT` | 0–100, default 90; `0` disables subscription-aware routing; reloadable |
| `semantic_cache` | `RROUTER_SEMANTIC_CACHE` | `off` (default), `sqlite`, `redis`; `redis` needs `RROUTER_REDIS_URL`; reloadable |
| `semantic_cache_threshold` | `RROUTER_SEMANTIC_CACHE_THRESHOLD` | cosine 0–1, default 0.92 |
| `semantic_embedding_model` | `RROUTER_SEMANTIC_EMBEDDING_MODEL` | `provider/model`; required when the cache is on |
| `semantic_cache_ttl_secs` | `RROUTER_SEMANTIC_CACHE_TTL_SECS` | clamped to 1–86400, default 3600 |
| `semantic_cache_max_entries` | `RROUTER_SEMANTIC_CACHE_MAX_ENTRIES` | clamped to 1–100000, default 1000 |
| `shutdown_grace_secs` | `RROUTER_SHUTDOWN_GRACE_SECS` | `0` waits indefinitely |
| `strategy` | `RROUTER_STRATEGY` | `priority`, `weighted`, `least_latency`, `least_busy`, `usage_based`, `cheapest` |
| `cache` | `RROUTER_CACHE` | `off`, `sqlite`, `redis`; `redis` needs `RROUTER_REDIS_URL`, see below |
| `cache_ttl_secs` | `RROUTER_CACHE_TTL_SECS` | clamped to 1–86400 |
| `cache_max_entries` | `RROUTER_CACHE_MAX_ENTRIES` | clamped to 1–100000 |
| `usage_retention_days` | `RROUTER_USAGE_RETENTION_DAYS` | clamped to 0–3650 |
| `log_format` | `RROUTER_LOG_FORMAT` | `text`, `json` |
| `access_log` | `RROUTER_ACCESS_LOG` | |
| `cache_breakpoints` | `RROUTER_CACHE_BREAKPOINTS` | default `true`; insert Anthropic prompt-cache breakpoints automatically when a request is re-encoded; reloadable |
| `cache_breakpoint_ttl` | `RROUTER_CACHE_BREAKPOINT_TTL` | `5m` (default) or `1h`; lifetime of the automatic prompt-cache breakpoints |
| `semantic_embedding_timeout_ms` | `RROUTER_SEMANTIC_EMBEDDING_TIMEOUT_MS` | clamped to 10–30000, default 1500 |
| `session_lease_ttl_secs` | `RROUTER_SESSION_LEASE_TTL_SECS` | clamped to 0–86400, default 300; how long a session stays pinned to one account |
| `session_lease_max_entries` | `RROUTER_SESSION_LEASE_MAX_ENTRIES` | clamped to 1–100000, default 4096 |
| `headroom_hysteresis_delta` | `RROUTER_HEADROOM_HYSTERESIS_DELTA` | 0–1, default 0.15 |
| — | `RROUTER_STORE_BACKEND` | environment only; `sqlite` (default), `postgres` (also `postgresql`, `pg`); see below |
| — | `RROUTER_DATABASE_URL` | environment only; `postgres://user:password@host:5432/dbname`; required in Postgres mode, never printed |
| — | `RROUTER_REDIS_URL` | environment only; `redis://host:6379/0`; required by `cache: redis`, `semantic_cache: redis` and the HA primitives; a URL that does not parse stops `--check-config` and startup, naming the setting and that form but never the value; this build has no TLS support for Redis, so `rediss://` is refused with that explanation (use `redis://` on a private network or a local TLS tunnel); see below |
| — | `RROUTER_REDIS_FAILURE_POLICY` | environment only; `fail_open` (default), `fail_closed` |
| — | `RROUTER_DB_MAX_CONNECTIONS` | environment only; clamped to 1–256, default 16; the Postgres connection pool |
| — | `RROUTER_REDIS_KEY_PREFIX` | environment only; default `rrouter`; change it when two deployments share one Redis |
| — | `RROUTER_REPLICA_ID` | environment only; defaults to `POD_NAME`, then `HOSTNAME`, then a random UUID; must differ between replicas |
| — | `RROUTER_STORE_READERS` | environment only; SQLite read connections, at most 64, default one per CPU core up to 8; `0` turns the pool off so reads share the writer connection; a value that is not a whole number warns and the default is used |
| — | `RROUTER_MODEL_SYNC_INTERVAL_SECS` | environment only; default 21600 (6 hours), at least 300; `0` turns the background model sync off; a value that is not a whole number, or is under 300, warns and the default or the floor is used |
| `health_probe_interval_secs` | `RROUTER_HEALTH_PROBE_INTERVAL_SECS` | default 30; `0` disables the paid-path liveness probe; clamped to 0–86400; reloadable |
| `session_header` | — | default `x-rrouter-session`; the request header whose value pins a session to one candidate (combo member or account) while it stays healthy; `""` disables; reloadable |
| `budget_diversion_percent` | — | `0`–`100`, default `0` (off); when a key or team budget is at or above this share of its limit, the request is diverted instead of rejected; reloadable |
| `budget_diversion_model` | — | the route a budget-diverted request goes to (for example `free`); required for diversion to happen; reloadable |
| `rules` | — | ordered, versioned conditional routing rules, see below; reloadable |
| `failure_policy` | — | nested error-class retry policy, see below; restart-only |
| `health` | — | nested candidate-health settings, see below; restart-only |
| `egress` | `RROUTER_EGRESS_POOL` | nested `{"pool":[…]}`; the free-mode egress pool, see below; a value that does not parse warns and rrouter starts with no egress proxies |

`host` and `port` are **not** file keys: they are recognised only to produce a precise
error. The listen address is fixed when the process starts, and accepting it in a file
would promise a runtime change the gateway cannot apply. Set `RROUTER_HOST` /
`RROUTER_PORT` instead.

OpenTelemetry export settings (`RROUTER_OTEL_ENDPOINT`, `RROUTER_OTEL_SERVICE_NAME`,
`RROUTER_OTEL_SAMPLE_RATIO`) are **environment-only**: they are read only by builds with
the `otel` cargo feature, and the config file loader rejects them as unknown keys rather
than silently ignoring them. A build without the feature warns that the settings have no
effect instead of dropping them. See [TELEMETRY.md](TELEMETRY.md) §6.

## Postgres and Redis

One SQLite file under `data_dir` is the default. Postgres replaces it so several replicas
share one database; Redis adds the coordination a single process does not need. Both come
from the environment only — they are not file keys, and writing one into the file is an
unknown-key error.

Postgres, worked example:

```sh
# once, for a new database: refuses to overwrite an existing file
(umask 077; set -C; mkdir -p /etc/rrouter; openssl rand -hex 32 > /etc/rrouter/master-key)

# every start: load the key from that file, stop if it is empty, then start
export RROUTER_STORE_BACKEND=postgres
export RROUTER_DATABASE_URL='postgres://rrouter:secret@127.0.0.1:5432/rrouter'
export RROUTER_MASTER_KEY="$(cat /etc/rrouter/master-key)"
: "${RROUTER_MASTER_KEY:?master key is empty or missing: check /etc/rrouter/master-key}"
export RROUTER_DB_MAX_CONNECTIONS=16
rrouter
```

- `RROUTER_STORE_BACKEND` takes `sqlite` (default) or `postgres`; `postgresql` and `pg` are
  accepted aliases, and anything else is a startup error naming the two values. Leave it
  unset and a `RROUTER_DATABASE_URL` whose scheme is `postgres://` or `postgresql://`
  selects Postgres on its own; any other scheme leaves SQLite in place.
- Postgres mode also needs `RROUTER_MASTER_KEY`: it is the key every stored credential was
  encrypted with, so every start and every replica must use the same value. Startup reports
  both problems in one line before it opens a connection.
- Put the key on lasting storage. `/run` is a tmpfs on most Linux systems and is emptied by a
  reboot, so `/run/secrets` loses the key; `/etc/rrouter/master-key` is on disk and read by the
  user that runs the service. Keep a copy somewhere safe as well — a secret manager or an
  offline note, and apart from the database backups rather than beside them — because anyone
  holding both the key and a database backup can read every stored provider credential; the key
  alone is still the only thing that decrypts them in a restore, a migration or a new replica.
  The account that runs rrouter must be able to read the key file despite its `0600` mode: for a
  service account, `chown` the file to that account.
- The first block is provisioning, for a new database only. `umask 077` makes the directory and
  the key unreadable to anyone else from the moment they are created, and `set -C` makes the
  redirect fail instead of emptying the file, so running it a second time prints `cannot
  overwrite existing file` and leaves the key untouched. The second block only reads the file,
  and the `:?` check stops the start when the file is missing or empty. A systemd
  `EnvironmentFile=` or a container secret can replace the `cat` line with the same value.
- The URL carries the database password, so it is never printed: `--print-config` reports
  `"set"` or `"unset"`, and connection errors name the variable without its value.
- An unreachable database stops startup with `cannot reach Postgres: …; check
  RROUTER_DATABASE_URL`.
- An existing SQLite deployment moves with `rrouter admin migrate-to-postgres --sqlite
  <path> --postgres <url>`; `--postgres` may be omitted when `RROUTER_DATABASE_URL` is set.
  `--master-key` (or `RROUTER_MASTER_KEY`) must be the **original** key the SQLite deployment
  ran with, because the rows being copied are encrypted with it and a freshly generated key
  leaves them unreadable. A deployment that never set `RROUTER_MASTER_KEY` has that key in
  `<data_dir>/master.key` as 32 raw bytes; pass it in hex:
  `--master-key "$(od -An -v -tx1 <data_dir>/master.key | tr -d ' \n')"`.
- Stop the instance that is using the SQLite file before the move, so nothing writes to it
  while it is copied. The command checks in this order: the SQLite file, the Postgres URL,
  then the key. Before it connects to Postgres it opens every stored credential in the SQLite
  file with the key you passed, so a key that does not decrypt the rows already there stops
  with a non-zero exit and nothing written to Postgres, instead of a move that only fails
  later when RRouter answers `credential decryption failed`. The check and the copy read one
  SQLite snapshot, so a row cannot change between them. A refusal reads
  `<n> of <m> credentials do not open with this key` and names the affected accounts by name or
  id, at most ten, never their contents: with every value failing the key is wrong; with only
  some failing those rows are damaged or were saved with another key, and reconnecting or
  deleting those accounts in the old instance lets the move continue. Its first line,
  `Migrated <n> table(s) (<m> rows) from <path> to Postgres`, is on stdout for scripts; the
  next steps — start with `RROUTER_STORE_BACKEND=postgres`, the same URL and the same key,
  and keep the SQLite folder until the move is checked — are on stderr. A second run that
  copies no rows says so and leaves the rows already in Postgres as they are.

Redis, worked example:

```sh
export RROUTER_REDIS_URL='redis://127.0.0.1:6379/0'
export RROUTER_REDIS_FAILURE_POLICY=fail_closed
export RROUTER_CACHE=redis
rrouter
```

- Redis holds what one process cannot own alone: distributed RPM/TPM sliding windows,
  budget locks, global concurrency limits, breaker and cooldown pub/sub, OAuth refresh
  locks, and leader-leased background workers.
- `cache: redis` or `semantic_cache: redis` makes `RROUTER_REDIS_URL` mandatory; startup
  refuses without it.
- `RROUTER_REDIS_FAILURE_POLICY` decides what an error *after* startup does. `fail_open`
  (default) logs a warning and the request continues without the shared primitive;
  `fail_closed` turns the same error into a 503 `redis unavailable during <action>`.
  `open`/`fail-open` and `closed`/`fail-closed` are accepted spellings.
- The first connection is made during startup, so an unreachable Redis stops the process
  (`redis connect: Connection refused`) whatever the policy says. The policy covers
  operations after that connection.
- `RROUTER_REDIS_KEY_PREFIX` (default `rrouter`) namespaces every key; two deployments
  sharing one Redis must differ.

Neither reloads. `SIGHUP` re-reads the file, but the store and the Redis client are built
once at startup, so a changed backend, URL, prefix or policy needs a restart. The wider
deployment picture — backups, upgrades, the Helm chart — is in [DEPLOY.md](DEPLOY.md) and
[deploy/kubernetes.md](deploy/kubernetes.md).

## Routing rules

`rules` is an ordered, versioned list evaluated once per chat request, before planning.
The first rule whose every match field holds decides the request; later rules are not
consulted.

```json
{
  "rules": {
    "version": 1,
    "rules": [
      {"id": "blocked-tier",
       "match": {"header": {"name": "x-tier", "value": "blocked"}},
       "action": {"reject": "this tier is not served here"}},
      {"id": "long-to-cheap",
       "match": {"model": "gpt-4*", "min_prompt_tokens": 50000},
       "action": {"route": "free/gpt-4o-mini"}},
      {"id": "team-first",
       "match": {"team": "9f1c…"},
       "action": {"providers": ["anthropic", "openai"]}}
    ]
  }
}
```

| Field | Meaning |
| --- | --- |
| `id` | unique, non-empty; the matched id is logged |
| `match.model` | glob over the requested model id (`*` and `?`), e.g. `gpt-4*` or `openai/*` |
| `match.key` | API key id (uuid) |
| `match.team` | team id (uuid) |
| `match.header` | `name` (case-insensitive) plus an optional exact `value` |
| `match.min_prompt_tokens` / `max_prompt_tokens` | inclusive bounds on the estimated prompt size |
| `action.route` | replace the requested model before planning (alias, combo, `free/…` ref) |
| `action.providers` | replace the request's provider order (`provider.order`) for this request |
| `action.reject` | answer 403 `routing_rule` before the provider is contacted |

All match fields in a rule must hold; at least one is required. Exactly one action is
required. `version` is `1` only. The list is validated when the file loads and again on
reload: unknown fields, duplicate ids, an unknown version, an empty match, a malformed
header name, a non-uuid key/team, `min_prompt_tokens` above `max_prompt_tokens`, and a
missing or doubled action all refuse the load with the offending rule index. A rule change
is reloadable.

## Budget diversion

With `budget_diversion_percent` set, a request from a key (or team) that has spent at least
that share of its token or cost budget is planned against `budget_diversion_model` instead
of being rejected at the limit. Diversion is best-effort: if the diverted route cannot be
planned, the request fails as before, and a request at 100% still answers `budget_exhausted`
when no diversion target is configured. This is the same free-pool fallback that a 429 or
a `budget_exhausted` triggers, moved earlier so the request is never attempted against a
paid provider.

## Failure policy

`failure_policy` decides, per error class and per provider, whether an attempt is retried on
the same candidate, failed over to the next one, or stopped. An absent block keeps the
built-in table; the retry-after ceiling caps how long a `Retry-After` hint may extend a
same-candidate retry before the attempt is treated as a failover.

```json
{
  "failure_policy": {
    "retry_after_ceiling_secs": 60,
    "classes": { "overload": "retry_same", "rate_limit": "failover" },
    "providers": { "anthropic": { "rate_limit": "retry_same" } }
  }
}
```

| Field | Default | Notes |
| --- | --- | --- |
| `retry_after_ceiling_secs` | 60 | a hint above this turns `retry_same` into a failover |
| `classes` | built-in table | actions for `auth`, `rate_limit`, `overload`, `server`, `timeout`, `transport`, `context_length`, `content_policy`, `refusal`, `bad_request`, `other` |
| `providers` | none | per-provider `ClassRules` replacing the matching class entries |

Each action is `retry_same`, `failover` or `stop`. Unknown keys inside the block are
refused at startup with the file named. The block is read when the dispatcher is built, so
a change on reload is reported as `restart_required` and never applied live.

## Health

`health` configures the circuit breaker and the candidate-health window that feeds routing.
Keys are LiteLLM's (`cooldown_time` is accepted as an alias of `cooldown_time_secs`).

```json
{
  "health": {
    "allowed_fails": 3,
    "cooldown_time": 30,
    "window_secs": 60,
    "min_samples": 5,
    "error_rate": 0.5,
    "latency_threshold_ms": 0,
    "probes": 1
  }
}
```

| Field | Default | Notes |
| --- | --- | --- |
| `allowed_fails` | 3 | consecutive failures before the breaker opens; floored at 1 |
| `cooldown_time_secs` / `cooldown_time` | 30 | how long a tripped candidate stays benched; floored at 1 |
| `window_secs` | 60 | rolling window for the error rate and latency mean |
| `min_samples` | 5 | requests before `error_rate` can mark a candidate degraded |
| `error_rate` | 0.5 | degraded threshold, clamped to 0–1 |
| `latency_threshold_ms` | 0 | mean latency counted as one error at this threshold; `0` disables the latency term |
| `probes` | 1 | half-open probe slots per epoch |

The block is bound into the breaker at startup, so a change on reload is reported as
`restart_required` and never applied live. `health_probe_interval_secs` is the separate,
reloadable knob that drives the liveness probe loop.

## Egress pool

`egress` is the one nested document in the file: it declares the relay members free-mode
traffic may leave through, so per-IP upstream quotas stack across deployments.

```json
{
  "egress": {
    "pool": [{
      "id": "cf-edge-a",
      "kind": "worker",
      "base_url": "https://edge.example.workers.dev/v1",
      "secret_ref": "env:EDGE_KEY",
      "platforms": ["kilo", "ovh"],
      "mode": "passthrough",
      "max_rps": 0.0333,
      "max_rpd": 200,
      "region_hint": "hkg",
      "trusted": true
    }]
  }
}
```

- `secret_ref` is the only credential field, and it is a **string**, not the
  `{"key_env": …}` object `admin_token` and `master_key` take: `env:NAME`, `file:PATH`, or
  a bare environment variable name. The secret itself never appears in the file. See
  [Secrets are references](#secrets-are-references) for the other syntax.
- Every member is validated when the file loads: a bad id, a non-http(s) `base_url`, a
  non-positive `max_rps`, an empty platform or a duplicate id stops startup with the
  offending entry named.
- `trusted` (default `false`) marks a relay the operator vouches for. Only a trusted,
  `https`, key-capable member may carry a keyed free account; everything else serves
  keyless traffic. Admin changes to it are audited (`egress.trusted`).
- `RROUTER_EGRESS_POOL` (one JSON array) overrides the file block, matching the
  environment-wins rule above.
- The file is the **seed**. Once the pool is edited through `/api/egress`, the live pool is
  persisted to `<data_dir>/egress.json` (specs only, never secrets) and that file seeds the
  next start. See [FREE_MODE.md](FREE_MODE.md#egress-pool) for selection, ceilings,
  quarantine and onboarding.

## Secrets are references

```json
{
  "admin_token": { "key_env": "RROUTER_ADMIN_TOKEN" },
  "master_key":  { "key_file": "/run/secrets/master.key" }
}
```

`master_key` and `admin_token` are the only two keys written this way, and the object is
the only form they accept; `egress`'s `secret_ref` is a plain string with its own
`env:NAME`/`file:PATH`/bare-name syntax (see [Egress pool](#egress-pool)).

- `key_env` reads the named environment variable (non-empty);
- `key_file` reads one line of secret material and trims surrounding whitespace, so a
  trailing newline from `echo … > key` is fine; an **embedded** newline is refused with a
  precise error (a multi-line file is a JSON/YAML blob or a key dump, never one secret);
- an inline string such as `"admin_token": "abc"` — and equally `"env:NAME"` or
  `"file:PATH"` — is **rejected** with the key named, and the rejected string is not
  echoed in the error;
- a `key_env` name that is unset, or a `key_file` path that cannot be read, is reported
  with that name or path: it is what has to be fixed, so it is the one string from the
  reference that the error does repeat;
- `key_env` and `key_file` are mutually exclusive.

`--print-config` never prints the value: it reports `admin_token: "set"` or `"unset"`
and `master_key` as `"env"` or `"file"` (where the key material comes from).

## OAuth sign-in clients

OAuth providers do not take their client credentials from this file. Each flow reads them
from the environment at sign-in, exchange and refresh:

| Variable | Provider | When missing |
|---|---|---|
| `RROUTER_GEMINI_CLI_CLIENT_ID` / `RROUTER_GEMINI_CLI_CLIENT_SECRET` | `gemini-cli` | the provider stays listed, and starting sign-in (or refreshing an existing connection) fails with 400 `Gemini CLI sign-in needs RROUTER_GEMINI_CLI_CLIENT_ID and RROUTER_GEMINI_CLI_CLIENT_SECRET (the installed-app client from the Gemini CLI project)` |
| `GOOGLE_ANTIGRAVITY_CLIENT_ID` / `GOOGLE_ANTIGRAVITY_CLIENT_SECRET` | `google-antigravity` | falls back to the built-in public desktop client; set both or neither |

Both Gemini values come from the installed-app OAuth client of the Gemini CLI project in
Google Cloud Console; the repo ships neither value. `RROUTER_OAUTH_CLIENT_ID_<PROVIDER>` /
`RROUTER_OAUTH_CLIENT_SECRET_<PROVIDER>` (provider id upper-cased, `-` → `_`) override other
providers whose client is compiled in. Values are read per request, never logged, and never
returned to a client.

### Pointing a flow at another endpoint

`RROUTER_OAUTH_OVERRIDE_<PROVIDER>_AUTHORIZE`, `_TOKEN` and `_DEVICE` replace that
provider's sign-in endpoints, one URL each — the case that matters is putting a browser flow
behind your own proxy. `<PROVIDER>` is the provider id upper-cased with `-` turned into `_`:
`RROUTER_OAUTH_OVERRIDE_CLAUDE_TOKEN`, `RROUTER_OAUTH_OVERRIDE_GEMINI_CLI_AUTHORIZE`,
`RROUTER_OAUTH_OVERRIDE_GITHUB_DEVICE`.

- A value must be an absolute `https://` URL. Plain `http://` is accepted only for
  `127.0.0.1` and `localhost`, and only with `RROUTER_ALLOW_INSECURE_OAUTH=1` (the exact
  string `1`).
- Anything else — a typo, a relative path, plain `http://` to a remote host — is dropped:
  the built-in endpoint stays in use, with no warning and no failed startup.
- The variables are read once, when the first sign-in needs them, so a change needs a
  restart.

### `RROUTER_PUBLIC_URL`

The sign-in result page offers a "Return to dashboard" link when this names the address
people reach the dashboard at:

```sh
export RROUTER_PUBLIC_URL=https://rrouter.example.com
```

The link points at `https://rrouter.example.com/app`. `https` is required; `http` is
accepted only on a loopback host. A URL carrying credentials, a query or a fragment, or one
without a scheme and host, is ignored and then no link is rendered; startup and
`--check-config` warn about it, without echoing the URL.

## Update checks and provider hosts

Environment-only, read where they are used, restart to change:

| Variable | Default | What it does |
| --- | --- | --- |
| `RROUTER_DEPLOYMENT` | detected | `brew`, `docker`, `kubernetes`, `helm`, `systemd` or `binary`; picks the upgrade command the dashboard shows and what applying an update does. Any other value behaves as `binary` and warns at startup. Unset, it is detected in this order: `KUBERNETES_SERVICE_HOST` → `kubernetes` (`helm` when `RROUTER_HELM_RELEASE` is set), `/.dockerenv` or a `container` variable → `docker`, a `Cellar` path → `brew`, `INVOCATION_ID` or `/run/systemd/system` → `systemd`, otherwise `binary` |
| `RROUTER_HELM_RELEASE` / `RROUTER_HELM_CHART` | `rrouter` / `rrouter/rrouter` | filled into the displayed `helm upgrade <release> <chart> --reuse-values …` |
| `RROUTER_UPDATE_COMMAND` | none | run as `sh -c` when an update is applied, instead of the deployment's own path; its output is the result |
| `RROUTER_UPDATE_TOKEN`, `GITHUB_TOKEN` | none | bearer token for the GitHub releases check; without one the check uses the unauthenticated limit and backs off after a rate-limit refusal — see [DEPLOY.md](DEPLOY.md) §5.2 |
| `RROUTER_MODELS_DEV_URL` | `https://models.dev/api.json` | catalogue downloaded by the background model sync (`RROUTER_MODEL_SYNC_INTERVAL_SECS`, default 6 h); a mirror must serve the same JSON shape |
| `RROUTER_FREE_OPENCODE_CATALOG_URL` / `RROUTER_FREE_OPENROUTER_CATALOG_URL` | `https://opencode.ai/inference/v1/models` / `https://openrouter.ai/api/v1/models` | free-mode catalogue sources; an empty value drops that source |
| `RROUTER_GEMINI_CCA_HOST` | `https://cloudcode-pa.googleapis.com` | base URL for Gemini Code Assist calls |
| `RROUTER_ANTIGRAVITY_DAILY_HOST` / `RROUTER_ANTIGRAVITY_PROD_HOST` | `https://daily-cloudcode-pa.googleapis.com` / `https://cloudcode-pa.googleapis.com` | the two Antigravity hosts |
| `RROUTER_QODER_RSA_PUBLIC_KEY` | the compiled-in key | PEM public key used to sign Qoder requests; a client-compatibility knob, not a routing one |

## Validation

```sh
RROUTER_CONFIG=/etc/rrouter/config.json rrouter --check-config
# config file: /etc/rrouter/config.json
# config ok: 1 from the environment, 2 from the file, 22 default
```

Exit status is `0` for a valid merge and `1` otherwise; the error names the source of the
bad value — `config file /etc/rrouter/config.json: field "require_api_key" …` for file
problems, `RROUTER_PORT=…` for environment ones. Refused:

- an unknown key, naming the key and its line;
- a wrong type or out-of-range value, naming the line and column;
- a duplicate key, naming the second occurrence's line (JSON parsers silently keep the
  last one, which hides typos);
- `"host"` / `"port"` in the file;
- `cors_origins` containing `*`;
- a secret reference that is missing, empty, or ambiguous.

Warned, with exit status still `0`: a value rrouter can read but cannot use. Each warning
names the setting, why the value cannot be used, what is used instead and an example of a
good value, and the same warnings are printed when the server starts — a setting that ran
before keeps running. Nothing that can hold a password is ever printed.

```sh
RROUTER_CONFIG=/etc/rrouter/config.json rrouter --print-config
```

prints the effective configuration as JSON plus a `sources` map
(`{"port":"default","cache":"file","strategy":"env"}`) and the resolved `config_file`
(`null` when unset). No secret value is ever printed.

## What v1 does not do

- **No provider/model/key declarations.** Only process settings are covered; connections,
  keys and aliases remain database state managed through the dashboard or API. The one
  nested declaration is the `egress` pool, which is routing configuration rather than
  account state.
- **No reload of startup-bound subsystems.** The listen address, data directory, master
  key, static root, dispatcher retry policy and HTTP client are fixed at startup (table
  below).
- **No migration.** Reload adds no schema version and no stored state.

## Hot reload (implemented)

`AppState.config` is a `ConfigSnapshot` (`RwLock<Arc<Config>>`; `arc-swap` is not in this
dependency set). Every handler takes one snapshot per request with `state.config.load()` —
one read lock plus an `Arc` clone — so a reload can never leave a request reading half of
the old configuration and half of the new one.

Two triggers, both without new dependencies:

- **`SIGHUP`** — always installed; `kill -HUP <pid>` re-reads the file immediately.
- **mtime poll** — when `RROUTER_CONFIG` is set, the file's mtime is checked every 5 s, so
  a mounted ConfigMap or `edit` + wait also applies.

A reload re-reads `RROUTER_CONFIG` and the environment with the same precedence as
startup (environment wins), computes a `ReloadPlan`, and copies **only** the `changed`
fields onto the live snapshot under one write lock. On any error the running configuration
is kept and the error is logged; `restart_required` and `rejected` fields are reported and
never applied.

Subsystems that are not read from the snapshot are swapped by the reload task:

- `max_concurrency` → a new semaphore; in-flight requests keep the permits they hold.
- `log_filter` / `log_format` → the tracing subscriber is rebuilt behind
  `tracing_subscriber::reload` (filter and format in one replaceable layer).

Test hooks (used by `tests/reload.rs`): `AppState::apply_reload(&Config)` (deterministic,
no file or environment), `AppState::reload_from(path, env)`, `AppState::reload_from_file`,
and the `ConfigSnapshot::{load, store, apply}` primitives. `ReloadPlan::between`,
`Config::load_reloadable*` and `Loaded::plan_against` stay as they are.

Structured logs: `info!(changed = […], restart_required = […], rejected = […],
"configuration reloaded")` on success; `warn!` when differences exist but nothing applies;
`error!(path, error, "configuration reload failed; keeping the running config")` for an
invalid file. Secrets are always `set` / `unset` / `rotated` — never a value.

One deliberate nuance: the decision settings (planning strategy, cache, timeouts, auth
flags, CORS) are read from the request's snapshot, but the **access-log toggle** is read
when the usage row is written. A request that finishes just after a reload therefore
follows the new logging setting, while its routing was decided under the old one — logging
is bookkeeping, not behaviour.

### Reloadable, restart-only, rejected

| Class | Fields |
| --- | --- |
| Reloadable | `strategy`, `cache`, `cache_ttl_secs`, `cache_max_entries`, `max_concurrency`, `request_timeout_secs`, `stream_first_byte_timeout_secs`, `stream_idle_timeout_secs`, `max_response_bytes`, `max_error_body_bytes`, `log_filter`, `log_format`, `access_log`, `usage_retention_days`, `cors_origins`, `require_api_key`, `allow_remote_admin`, `admin_token`, `cache_breakpoints`, `health_probe_interval_secs`, `session_header`, `budget_diversion_percent`, `budget_diversion_model`, `rules` |
| Restart-only | `host`, `port`, `data_dir`, `static_dir`, `master_key`, `max_attempts`, `retry_attempts`, `retry_base_ms`, `retry_max_ms`, `connect_timeout_secs`, `failure_policy`, `health`, `store_backend`, `database_url`, `db_max_connections`, `redis_url`, `redis_key_prefix`, `redis_failure_policy`, `replica_id` |
| Rejected at reload | `allow_remote_admin: false` on a non-loopback bind, and `allow_remote_admin: true` without `admin_token` (or dropping the token while the flag is on) — the same combinations startup refuses, so adopting them would silently disconnect the admin API |

Why the split:

- `master_key` is bound into the store's cipher when the store opens; rotating it means
  decrypting and re-encrypting every stored credential — a migration, not a reload.
- `admin_token` is compared per admin request and has no stored state (dashboard sessions
  are JWTs), so it rotates live as `set → rotated`.
- Retry knobs and `connect_timeout_secs` are baked into the dispatcher (which also owns the
  circuit-breaker state) and the HTTP client; swapping them would discard state or silently
  keep using the old value, so they are restart-only rather than "applied but ineffective".
- `store_backend`, `database_url`, `db_max_connections`, `redis_url`, `redis_key_prefix`,
  `redis_failure_policy` and `replica_id` are consumed when the store and the Redis client
  are built at startup; a reload would only change a snapshot nothing reads again.
- `failure_policy` and `health` are copied into the dispatcher and its breaker when they are
  constructed; they share the retry knobs' restart-only treatment. `cache_breakpoints` is read
  from the request snapshot and `health_probe_interval_secs` is read by the probe loop each
  cycle, so both apply live.
- `host` / `port` cannot even appear in the file — the loader refuses them with a targeted
  error — and are restart-only if they ever differ.

Schema versions: **v24** was reserved for a credits slice that has been removed from the
roadmap ([ADR 0001](decisions/0001-no-prepaid-credits.md)); that reservation is withdrawn.
**v25–v27 are taken**: v25 is telemetry and webhook state (`usage.trace_id`, `events_outbox`,
`webhook_endpoints`), v26 is tenant-scoped connection ownership, v27 is the eval harness —
see `MIGRATIONS` in `crates/rrouter-store/src/migrations.rs`. **The next free number is
v28.** Config state is still not persisted, so this version adds no migration.
