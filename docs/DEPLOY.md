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
| Docker | `docker compose up -d`, after the one-line `.env` step in [Docker](deploy/docker.md#run) |
| Kubernetes | create the `rrouter-admin` Secret, then `kubectl apply -f deploy/k8s.yaml` ([details](deploy/kubernetes.md)) |
| Helm | `helm install rrouter deploy/helm/rrouter -n rrouter --create-namespace --set admin.value='<long random token>'` ([details](deploy/helm.md)) |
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

The admin API is gated by `RROUTER_ADMIN_TOKEN`, not by the socket address: without it a loopback
bind is administrator access, and a proxy on the same host forwards every visitor from loopback.
Set the token before any proxy exists; [Exposure](#3-exposure) has the command and the check that
proves it.

`RROUTER_MAX_CONCURRENCY` is the backpressure knob: at the cap a request is answered
`503 overloaded` with `Retry-After` instead of queueing for minutes.

## 3. Exposure

### Set the admin token first

A proxy does not protect a loopback bind by itself. With no `RROUTER_ADMIN_TOKEN`, loopback is
administrator: `/api/connections`, `/api/keys` and `/metrics` answer 200 to any caller on the
machine, and a proxy on the same host makes every visitor such a caller. Set the token before
any proxy exists, then put the proxy in front.

- systemd: the unit reads `EnvironmentFile=-/etc/rrouter/rrouter.env`; the leading `-` keeps an
  install without it working. Create the file root-owned and 0600 with the one command in
  [systemd](deploy/systemd.md#install) — it appends the token, writes nothing when `openssl`
  fails, and running it again replaces the token at the next restart. Then apply it with
  `sudo systemctl daemon-reload && sudo systemctl restart rrouter`. The file may carry other
  settings too, and it wins over the unit's own `Environment=` lines, so leave `RROUTER_HOST`,
  `RROUTER_PORT`, `RROUTER_DATA_DIR` and `RUST_LOG` out of it unless you mean to override them.
- Containers and pods take the token from `.env` or a Secret; see
  [Docker](deploy/docker.md#run) and [Kubernetes](deploy/kubernetes.md#apply).

Verify on the host, before any proxy exists:

```sh
curl -s -o /dev/null -w '%{http_code}\n' http://127.0.0.1:20128/api/keys
```

It must print `401`. `200` means the token is not set — stop, do not enable a proxy, fix the
token and restart, then check again. This one check also catches a quoted empty token and an
`openssl` that failed. Once it is `401`, every `/api/*` and
`/metrics` request without the token is refused, and the owner still signs in to the dashboard
with the setup code and a normal session.

### Then the proxy

Put TLS in front and never publish the port directly:

```
internet -> CDN/WAF (optional) -> Caddy/nginx (TLS) -> 127.0.0.1:20128
```

Proxy basic auth is optional. Caddy consumes `Authorization` for it, and the gateway ignores
`x-admin-token` while `Authorization` is present, so admin API keys stop working through that
proxy; owner sessions are unaffected. [`deploy/Caddyfile.example`](../../deploy/Caddyfile.example)
ships it commented out for that reason; scope it to `/metrics` if you only need it there.

Check through the proxy:

```sh
curl -s -o /dev/null -w '%{http_code}\n' https://gateway.example.com/api/keys
```

`401` here means something refused: with basic auth off it is the gateway; with it on, Caddy
answers first, so the check on the host above is the one that proves the token reached the
process. `200` means neither gate is working.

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

Two things must survive together: the database, and the master key that decrypts the provider
credentials inside it. `rrouter admin backup` says on stderr which key you have: the file
`<data dir>/master.key`, or the value of `RROUTER_MASTER_KEY` — then keep the variable and
leave the key-copying part of each command out.

Snapshot names carry the time, so a second run the same day neither overwrites the first nor
leaves an older file to be copied out.

Host SQLite:

```sh
D=$(date -u +%F-%H%M%S)
RROUTER_DATA_DIR=/var/lib/rrouter /usr/local/bin/rrouter admin backup /var/backups/rrouter-$D.db && cp /var/lib/rrouter/master.key /var/backups/master-$D.key
```

Docker (the snapshot goes to `/tmp`; the chain stops before `docker cp` if it fails):

```sh
D=$(date -u +%F-%H%M%S)
docker exec rrouter /usr/local/bin/rrouter admin backup /tmp/rrouter-$D.db && docker cp rrouter:/tmp/rrouter-$D.db /var/backups/rrouter-$D.db && docker cp rrouter:/data/master.key /var/backups/master-$D.key
```

Kubernetes (no `tar` in the image, `ReadWriteOnce` volume: stop, tar in busybox, start):

```sh
D=$(date -u +%F-%H%M%S)
kubectl scale deploy/rrouter --replicas=0 && kubectl wait --for=delete pod -l app=rrouter --timeout=180s && kubectl run copy --rm -i -q --restart=Never --image=busybox:1.37 --overrides='{"spec":{"containers":[{"name":"copy","image":"busybox:1.37","command":["tar","-czf","-","-C","/data","."],"volumeMounts":[{"name":"d","mountPath":"/data"}]}],"volumes":[{"name":"d","persistentVolumeClaim":{"claimName":"rrouter-data"}}]}}' > rrouter-$D.tgz; tar -tzf rrouter-$D.tgz >/dev/null && echo "backup complete" || echo "backup incomplete: run it again"; kubectl scale deploy/rrouter --replicas=1
```

Postgres (the key stays in `RROUTER_MASTER_KEY`; the read proves the dump is complete):

```sh
D=$(date -u +%F-%H%M%S)
pg_dump -Fc "$RROUTER_DATABASE_URL" -f rrouter-$D.dump && pg_restore -f /dev/null rrouter-$D.dump
```

From a source checkout, `scripts/backup.sh <dir>` takes the whole data directory with
checksums; it is not in the release archive or the image.

### Restore

In this order; every step leaves the previous state recoverable. A Kubernetes snapshot is a
tar: unpack it into a new directory first (`mkdir k8s-$D && tar -xzf rrouter-$D.tgz -C k8s-$D`)
and use the `rrouter.db` and `master.key` inside.

1. Check the database opens: `test -s rrouter-$D.db`, then
   `sqlite3 rrouter-$D.db 'PRAGMA integrity_check'`, which must print `ok` (where `sqlite3` is
   absent, the size check is what you have). A key file is not needed when the key is
   `RROUTER_MASTER_KEY`.
2. Stop the writer and confirm it is gone: `systemctl stop rrouter`, or `docker stop rrouter`,
   or `kubectl scale deploy/rrouter --replicas=0` then
   `kubectl wait --for=delete pod -l app=rrouter --timeout=180s`.
3. Move the current files into a directory that does not exist yet,
   `/var/lib/rrouter-off-$(date -u +%F-%H%M%S)` — under `/data` in Docker and Kubernetes, from
   a busybox pod at zero replicas: `rrouter.db`, its `-wal`/`-shm` sidecars and `master.key`,
   whichever exist. Never delete them.
4. Copy the snapshot's `rrouter.db` and, when you have one, its `master.key` into the data
   directory. In Docker and Kubernetes run steps 3–4 in the same pod, then
   `chown 65532:65532` the files and `chmod 600` the key.
5. Start and check: `curl -sf http://127.0.0.1:20128/ready` — `200` means the database opened.
6. To go back: stop, move the new files into a second new directory, and move the step-3
   directory's files back. Nothing is ever deleted.

Postgres:

1. With the gateway stopped:
   `pg_restore --single-transaction --clean --if-exists --no-owner -d "$RROUTER_DATABASE_URL" rrouter-$D.dump`
   — one transaction, so any error rolls back and the current database stays as it was.
2. Start and check `/ready`; the key in `RROUTER_MASTER_KEY` is unchanged, so rows decrypt.

### Verify a restore

`has_api_key: true` (or `has_access_token: true` for an OAuth account) in the output proves
the snapshot and the key match.

```sh
DRILL=$(mktemp -d) && RROUTER_DATA_DIR=/var/lib/rrouter /usr/local/bin/rrouter admin backup "$DRILL/rrouter.db"
cp /var/lib/rrouter/master.key "$DRILL/"
RROUTER_DATA_DIR="$DRILL" RROUTER_HOST=127.0.0.1 RROUTER_PORT=20131 RROUTER_ADMIN_TOKEN=drill /usr/local/bin/rrouter &
DRILL_PID=$!
sleep 2
curl -s -H 'x-admin-token: drill' http://127.0.0.1:20131/api/connections | head -c 300
kill "$DRILL_PID"; wait "$DRILL_PID" 2>/dev/null; rm -rf "$DRILL"
```

## 5. Upgrades

1. Replace the binary (or pull the new image) and restart.
2. Migrations run automatically at startup; the schema version is `PRAGMA user_version`, and
   the database also records the oldest schema a binary may still be
   ([ADR 0115](decisions/0115-version-record-and-rollback.md)).

Going back is starting the previous binary against the same database. The record decides
whether that is allowed, and when it is, there is nothing to restore. A backup before an
upgrade is required only when that release's notes say so — "take a backup first" is how a
release that raises the oldest compatible schema announces itself — or when this build
refused the database. Versions up to 0.52.0 have the old rule: they refuse a database newer
than themselves, so an upgrade made with them needs a backup to go back. Tags are immutable:
pin a version and upgrade deliberately.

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

### 5.3 Rollback and captured bodies (schema v63)

v63 stores captured bodies as shared compressed blocks
([ADR 0112](decisions/0112-capture-blocks.md)). The change is additive — new tables and nullable
columns, old columns kept — so a build from 0.53.0 on opens a v64 database when that database
records 63 or lower as the oldest schema it accepts
([ADR 0115](decisions/0115-version-record-and-rollback.md)). Going back from 0.53.0 is starting
the previous binary; no version edit and no restore. Versions up to 0.52.0 have the old rule and
refuse any newer database: a 0.50.0 binary meeting v63 prints
`database schema version 63 is newer than this build supports (62); upgrade rrouter`, and a build
supporting 63 meeting a v64 database printed
`cannot open the database /var/lib/rrouter/rrouter.db: it is at schema version 64, which is newer
than this build supports (63), so a newer rrouter has already upgraded it and this build cannot
read it; start that newer rrouter again, or restore the backup taken before the upgrade:
https://github.com/centopw/RRouter/blob/main/docs/DEPLOY.md#53-rollback-and-captured-bodies-schema-v63`.
The Postgres backend printed the same message, naming the database behind `RROUTER_DATABASE_URL`
instead of a path.

Restore a backup from §4 when this build refuses the database, or when the release notes say the
schema is breaking. For a pair where the newer version predates the record (0.52.0 and earlier) a
backup is the only way back.

Only for versions up to 0.52.0, and only between v63 and v62, the fallback below is the way back
without a backup. Never edit the version of a database to get past a refusal: a build that
refuses it cannot read the columns the newer one wrote.

```sh
# SQLite: v63 back to v62
sqlite3 /var/lib/rrouter/rrouter.db 'PRAGMA user_version = 62'
# Postgres: v63 back to v62
psql "$RROUTER_DATABASE_URL" -c 'UPDATE schema_version SET version = 62 WHERE id = 1'
```

Captures already written keep their bodies in `capture_blocks`, which a downgrade does not
touch, so upgrading again reads them back unchanged. While the old binary runs, captures written
in that window are plain rows again, and the next upgrade's background conversion picks them up.
A body the old binary cannot read is one that is already **block-backed**: its text columns are
blank and 0.50.0 knows nothing about blocks, so it serves as an empty body. A row the background
conversion has not reached yet, and any part of a row still stored as text, reads normally.
Capture retention deletes expired rows on schedule either way.

## 5a. History growth

Each store the gateway keeps has its own lifetime: usage and spend, attempt traces, captured
bodies, the audit trail and the in-memory system log. `Settings → Runtime → Stored history` sets
each one in days (0 keeps until deleted by hand; blank follows the usage window, except system
logs, where blank keeps), switches attempt traces and the audit trail on or off, and runs the
sweep immediately with **Run sweep now**. `RROUTER_USAGE_RETENTION_DAYS` seeds the usage window
when the dashboard has not set one.

A background sweep applies the policy once a day, always drops expired cache entries and expired
sessions, and runs `PRAGMA optimize` (Postgres runs `ANALYZE`). Every run is recorded — start,
finish, trigger, what it removed and what failed per store — the last 20 are kept, and
`GET /api/settings/retention` returns them next to the limits in force, so the sweep is visible
without guessing; a store whose delete failed logs a `retention step failed` warning naming it.
Switching a store off stops new writes immediately; it does not delete rows already stored. Back
up before lowering a value for the first time.

Captured bodies are not stored one row per capture: each distinct 4 KiB block is kept once in
`capture_blocks` and referenced by hash, so the system prompt an agent resends on every call
costs one block however many captures carry it (see
[ADR 0112](decisions/0112-capture-blocks.md)). Rows written before the upgrade are converted in
the background, 25 at a time, behind the leader — requests are served throughout and nothing
blocks at start-up. A 64,000-capture store takes about 25 minutes of that background work
(measured on Postgres 17.6); the plain rows stay readable while it runs.

On Postgres, replacing a body does not give its disk space back to the file system: the pages
are freed inside the table and reused by later writes, and the file only shrinks after
`VACUUM FULL request_captures`. That takes an `ACCESS EXCLUSIVE` lock and rewrites the table, so
run it in a quiet window (`pg_repack --table=request_captures` keeps it online). Skipping it
costs nothing but disk: the space is reused, never leaked.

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
