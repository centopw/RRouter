# Running RRouter in production

Short version: one process, one data directory, SQLite inside. No Redis, no Postgres, no
sidecars. This page covers the parts an operator actually needs: exposure, secrets, backups,
upgrades, and the failure modes that look like gateway bugs but are not.

## 1. Install

Choose a deployment guide first; each has exact commands, volumes, probes and auth notes:

| Method | Guide |
| --- | --- |
| Docker / Compose | [Docker](deploy/docker.md) |
| Kubernetes | [Kubernetes](deploy/kubernetes.md) |
| Helm | [Helm](deploy/helm.md) |
| systemd | [systemd](deploy/systemd.md) |
| Release binary / installer | [README install](../README.md#install) |

Quick comparison:

| Method | Command |
| --- | --- |
| Installer | `curl -fsSL https://raw.githubusercontent.com/centopw/RRouter/main/install.sh \| sh` |
| Release tarball | download `rrouter-<os>-<arch>.tar.gz` + `.sha256`, verify, unpack to `/usr/local/bin` |
| Docker | `docker compose up -d` ([details](deploy/docker.md)) |
| Kubernetes | `kubectl apply -f deploy/k8s.yaml` ([details](deploy/kubernetes.md)) |
| Helm | `helm install rrouter deploy/helm/rrouter -n rrouter --create-namespace` ([details](deploy/helm.md)) |
| From source | `cargo build --release`, copy `target/release/rrouter` |

Keep the binary and the data directory on the same host. Do not run two processes against
one SQLite file.

## 2. Configure

Every setting is an environment variable; `rrouter --print-config` prints the effective
configuration with secrets redacted. The ones that matter in production:

| Variable | Why |
| --- | --- |
| `RROUTER_HOST` | Keep `127.0.0.1` and proxy through Caddy/nginx/Traefik. Binding a public address requires `RROUTER_ALLOW_REMOTE_ADMIN=true` **and** `RROUTER_ADMIN_TOKEN`; the flag alone is refused at startup. |
| `RROUTER_PORT` | Default `20128`. |
| `RROUTER_DATA_DIR` | `rrouter.db`, `settings.db`, `master.key`, `jwt.key`, `setup-code.txt`, `egress.json`, `updates/` staging. Back this up; losing `master.key` makes provider credentials unrecoverable. |
| `RROUTER_MASTER_KEY` | 64 hex chars. If unset, a key file is generated in the data dir. Prefer the key file for local installs and the variable when the platform stores secrets. |
| `RROUTER_REQUIRE_API_KEY` | `true` for anything beyond a trusted network. |
| `RROUTER_CORS_ORIGINS` | Only needed if browsers call the gateway from another origin; `*` is rejected at startup. |
| `RROUTER_REQUEST_TIMEOUT_SECS` | Per-attempt upstream timeout. Streaming responses are not cut by this once headers arrive. |

The admin API (`/api/*`, `/metrics`, the dashboard) is gated by the socket address: it
answers only loopback callers, and `RROUTER_ALLOW_REMOTE_ADMIN=true` does **not** widen
that — the flag only permits a non-loopback bind, and startup refuses it unless
`RROUTER_ADMIN_TOKEN` is set. A reverse proxy on the same host connects from loopback, so
**the proxy makes the admin API reachable** without any of this.

For a non-loopback bind (containers, pods, a public listener) the token is the credential:

- set `RROUTER_ADMIN_TOKEN` — every admin request then needs `Authorization: Bearer …`
  (or `x-admin-token`). The dashboard prompts for the token and keeps it in the tab's
  sessionStorage. With a token configured the loopback shortcut no longer applies either.
- if the proxy or Ingress authenticates `/api/*` and `/metrics` (basic auth, OIDC, IP
  allowlist), still set the token and have the proxy inject it (`deploy/Caddyfile.example`),
  because the gateway cannot see the proxy's own authentication.

`RROUTER_MAX_CONCURRENCY` is the backpressure knob: at the cap a request is answered
`503 overloaded` with `Retry-After` instead of queueing for minutes.

## 3. Exposure

Put the gateway behind TLS and never publish the port directly:

```
internet -> CDN/WAF (optional) -> Caddy/nginx (TLS, auth for /api) -> 127.0.0.1:20128
```

Remote OAuth sign-in: the provider redirects to `http://localhost:<port>/callback` on the
machine running the browser. When the dashboard is remote, forward that port first
(`ssh -L <port>:localhost:<port> gateway-host`) — the wizard prints the exact address — or
connect the account from a browser on the gateway host. A paste-the-URL fallback is not
implemented yet.

For streaming endpoints the proxy must not buffer responses (`flush_interval -1` in Caddy;
`proxy_buffering off` in nginx) and must allow long reads (15 minutes is a safe ceiling).
Compression is fine for JSON; SSE passes best unmodified, but gzip/zstd streams are still
chunked correctly by RRouter.

## 4. Backups

The database is the only state that matters (connections are encrypted with `master.key`;
API keys are hashes; usage rows are accounting).

```sh
RROUTER_DATA_DIR=/var/lib/rrouter ./scripts/backup.sh /var/backups/rrouter/$(date -u +%F)
```

The script uses `sqlite3 "VACUUM INTO"` so the copy is consistent while the gateway runs,
and writes `SHA256SUMS`. Restore: stop the service, replace `rrouter.db` and `master.key` in
the data directory, start it. If the deployment uses `RROUTER_MASTER_KEY` instead of the key
file, the key is not in the snapshot — keep it in the secret store.

Losing `master.key` makes stored provider credentials unrecoverable; it is the one file to
keep safe. Losing the database loses usage history and key hashes only.

### Verify a restore

A backup you have never restored is a guess. Rehearse it on the same host:

```sh
./scripts/backup.sh /tmp/restore-drill
mkdir -p /tmp/restore-data && cp /tmp/restore-drill/{rrouter.db,master.key} /tmp/restore-data/
RROUTER_DATA_DIR=/tmp/restore-data RROUTER_PORT=20131 ./rrouter &
curl -s localhost:20131/api/connections | head -c 300   # has_access_token must be true
```

That `has_access_token: true` is the proof the snapshot and the key match: the credentials
decrypted. Stop the drill instance and remove `/tmp/restore-data` afterwards.

## 5. Upgrades

1. Back up (§4).
2. Replace the binary (or pull the new image) and restart.
3. Migrations run automatically at startup and are forward-only; the schema version is
   `PRAGMA user_version`.

A rollback to an older binary against a newer schema is not supported — restore the backup
instead. Tags are immutable: pin a version and upgrade deliberately.

### 5.1 Tenant-owned provider accounts (schema v26)

v26 added `connections.team_id` and `owner_user_id` and rewrote no rows: every existing
connection stays shared (`team_id IS NULL`) and keeps serving admin/global credentials.
Routing changed with it: a **team-scoped key is planned only from its own team's
connections**, and shared instance-wide accounts are never eligible for it (a team key must
not spend the operator's shared credential). After upgrading, a team key whose team owns no
account fails with `404 model_not_found` naming the empty team ("team … owns no provider
accounts") until an admin assigns one — set `team_id` when creating or editing the account
(`POST/PATCH /api/connections`) or from the Providers page. There is no automatic adoption
of shared accounts, so assign deliberately. Admin/global credentials are unaffected.

### Verify what you downloaded

`install.sh` checks the SHA-256 only: that catches corruption, not authorship. Before
replacing a binary on a sensitive host, verify provenance:

```sh
gh attestation verify rrouter-linux-amd64.tar.gz --repo centopw/RRouter
./scripts/verify-release.sh <tag>    # all platforms: checksums, SBOMs, provenance
```

Every release also ships `rrouter-<asset>.tar.gz.sbom.cdx.json`, a CycloneDX inventory of
the tag's `Cargo.lock` for scanning. What is signed, what the installer checks, and what
remains manual is in `docs/RELEASES.md`.

### 5.2 Update checks and GitHub rate limits

The update checker calls `api.github.com` at most once a day and persists its state, so a
restart does not trigger another check. Unauthenticated GitHub allows **60 requests/hour per
public IP**; several gateways behind one NAT can exhaust it. Recommended: create a
fine-grained, read-only token (repository `centopw/RRouter`, permission **Contents: read
only**) and set `RROUTER_UPDATE_TOKEN` (or `GITHUB_TOKEN`). The token is sent as
`Authorization: Bearer`, never stored in the check state, and never logged or returned.

Behaviour without a token, or while the API is in backoff:

- version discovery follows `https://github.com/centopw/RRouter/releases/latest` to
  `/releases/tag/vX` — no API request;
- release notes come from the last cached check (empty if this instance never had one);
- a requested download is built from the release-download layout
  (`/releases/download/<tag>/<asset>` and `.sha256`) and verified exactly like an API
  download.

With a token the check uses conditional requests (`If-None-Match` / `If-Modified-Since`);
a `304` reuses the cached release without an error. On a `403`/`429` exhaustion the gateway
parses `x-ratelimit-remaining` and `x-ratelimit-reset`, records `rate_limited_until` (reset
plus a deterministic jitter), stops automatic API calls until then, keeps the last known
release, and logs **one** warning with the retry delay — never the raw 403 body. A malformed
or missing reset falls back to a conservative 15-minute backoff. Manual **Check now** honors
the backoff: it uses the redirect, keeps working, and reports `rate_limited_until` /
`last_error` so the operator knows when the API will be used again.

## 5a. History growth

Each store the gateway keeps has its own lifetime: usage and spend, attempt traces, captured
bodies, the audit trail and the in-memory system log. `Settings → Runtime → Stored history` sets
each one in days (0 keeps until deleted by hand, blank follows the usage window), switches
attempt traces and the audit trail on or off, and runs the sweep immediately with **Run sweep
now**. `RROUTER_USAGE_RETENTION_DAYS` seeds the usage window when the dashboard has not set one.

A background sweep applies the policy once a day, always drops expired cache entries and expired
sessions, and runs `PRAGMA optimize`. It logs one line per store
(`retention sweep usage=… attempts=… captures=… audit=… system_logs=… cache=… sessions=…`), so its
effect is visible without guessing. Switching a store off stops new writes immediately; it does
not delete rows already stored. Back up before lowering a value for the first time.

## 6. What healthy looks like

- `rrouter --healthcheck` exits 0 (the container image runs it every 30 s).
- `GET /health` → `{"ok":true,"version":"…","uptime_secs":…}`.
- The dashboard's **Health** page shows every connection; a degraded one carries
  `last_error` and a backoff level.
- Logs: `RUST_LOG=rrouter=info` is quiet; use `rrouter=debug` for routing decisions.

## 7. Troubleshooting

## Monitoring

`/metrics` is Prometheus text on the admin gate (loopback, same rule as `/api`). Scrape it from
the same host, or authenticate at the proxy:

```yaml
scrape_configs:
  - job_name: rrouter
    static_configs:
      - targets: ["127.0.0.1:20128"]
```

Queries that answer the questions operators actually ask:

```promql
# requests per second, split by the status class the client saw
sum by (status) (rate(rrouter_requests_total[5m]))

# upstream fallbacks: attempts exceed requests when an account failed first
sum(rate(rrouter_attempts_total[5m])) - sum(rate(rrouter_requests_total[5m]))

# p95 latency
histogram_quantile(0.95, sum by (le) (rate(rrouter_request_duration_seconds_bucket[5m])))

# accounts currently fenced by the breaker
sum(rrouter_breaker_open)
```

Alert on a sustained gap between attempts and requests (fallback storm) and on
`rrouter_breaker_open > 0` for more than a minute. `deploy/grafana-dashboard.json` is a
ready-to-import dashboard with those panels.

| Symptom | Likely cause |
| --- | --- |
| Dashboard loads, `/api/*` answers 403 | Admin gate: the request did not arrive over loopback. Bind `127.0.0.1` and proxy from the same host, or set `RROUTER_ALLOW_REMOTE_ADMIN=true` **with** `RROUTER_ADMIN_TOKEN` (the flag alone refuses to start). |
| `/v1/*` answers 401 | `RROUTER_REQUIRE_API_KEY=true` and the client sent no key or a key that does not exist. |
| One provider returns 429 while another works | Account-level rate limit. The breaker backs that account off; a Combo or a second account keeps traffic moving. |
| Requests hang, then time out | Upstream connect timeout (`RROUTER_CONNECT_TIMEOUT_SECS`) or a proxy in front buffering/capping the response. |
| `database is locked` under load | Two processes on one database file, or an external `sqlite3` session holding a write lock. |
| Container healthy but `/data` not writable | A host bind mount owned by another user. Use the named volume from `docker-compose.yml` or `chown` the mount to uid 65532. |

## 8. Security checklist

- [ ] TLS terminates at the proxy; `RROUTER_HOST=127.0.0.1`.
- [ ] RRouter already sends `nosniff`, `X-Frame-Options: DENY`, `Referrer-Policy: no-referrer`
      and a CSP for HTML; the proxy only needs to add HSTS.
- [ ] `/api/*` and `/metrics` require authentication at the proxy.
- [ ] `RROUTER_REQUIRE_API_KEY=true` for shared deployments; give each team its own key.
- [ ] Per-key limits set (rpm, tpm, budget, allowed models, expiry) for keys handed to others.
- [ ] `RROUTER_CORS_ORIGINS` is empty unless a browser must call the gateway cross-origin.
- [ ] Backups run on a schedule and a restore has been rehearsed.
- [ ] `master.key` is `0600` and excluded from world-readable backups.
