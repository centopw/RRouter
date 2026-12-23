# Kubernetes

Use [`deploy/k8s.yaml`](../../deploy/k8s.yaml) for a single-replica Deployment, PVC, Service,
liveness/readiness probes and a restricted security context. For a chart with values and
Ingress support use [Helm](helm.md).

## Apply

Create the admin token Secret first. The pod binds `0.0.0.0`, and the gateway refuses to start
unless `RROUTER_ALLOW_REMOTE_ADMIN=true` and a token are both set; the Deployment reads the token
from the `rrouter-admin` Secret under the key `admin-token`, so applying the manifest without it
leaves the pod unable to start:

```sh
kubectl create secret generic rrouter-admin --from-literal=admin-token="$(openssl rand -hex 32)"
kubectl apply -f deploy/k8s.yaml
kubectl rollout status deploy/rrouter
kubectl logs deploy/rrouter | grep "Setup code"
```

Keep that value. The Secret outlives the pod and `kubectl apply` does not rotate it; a new token
means updating the Secret and restarting the Deployment.

Then open the port-forward and sign in with the setup code:

```sh
kubectl port-forward deploy/rrouter 20128:20128
# http://127.0.0.1:20128/app
```

The first visit asks for the setup code and creates the owner account.

Expose the Service through an Ingress instead when you have one. Do not publish the pod port
directly.

## Storage and replicas

### Single-node (default: SQLite)

- The PVC is `ReadWriteOnce` and holds `rrouter.db`, `settings.db`, `master.key` and
  `jwt.key`.
- `replicas: 1` and `strategy: Recreate` are deliberate. SQLite is single-writer; scaling up
  will corrupt or lock the database.
- Back up the volume with the gateway running using `scripts/backup.sh` or `VACUUM INTO`.

### High Availability (multi-replica: Postgres + Redis)

For active-active horizontal scaling and zero-downtime `RollingUpdate` upgrades, configure
an external Postgres database and Redis cluster:

- `RROUTER_STORE_BACKEND=postgres` and `RROUTER_DATABASE_URL=postgres://...`
- `RROUTER_MASTER_KEY` from a shared Secret (required in Postgres mode; startup refuses to
  proceed without it so every replica decrypts credentials with the same key)
- `RROUTER_REDIS_URL=redis://...` for distributed RPM/TPM sliding windows, budget locks,
  global concurrency limits, circuit-breaker/429-cooldown pub/sub sync, OAuth refresh locks,
  and leader-leased background workers
- `RROUTER_CACHE=redis` (and optionally `RROUTER_SEMANTIC_CACHE=redis`) for shared response caching
- `RROUTER_REDIS_FAILURE_POLICY=fail_open` (default) or `fail_closed`

With Helm:

```sh
helm upgrade --install rrouter deploy/helm/rrouter \
  --set store.backend=postgres \
  --set store.existingSecret=rrouter-postgres \
  --set redis.existingSecret=rrouter-redis \
  --set masterKey.existingSecret=rrouter-master-key \
  --set admin.existingSecret=rrouter-admin \
  --set cache.mode=redis \
  --set persistence.enabled=false \
  --set replicaCount=3
```

When `store.backend=postgres` and `replicaCount > 1`, the chart automatically switches to
`RollingUpdate` (`maxUnavailable: 0, maxSurge: 1`) and creates a `PodDisruptionBudget`.

To migrate an existing SQLite database into Postgres before switching, stop the instance that
writes that SQLite file first — scale the old Deployment to zero, or run the command against a
copy of `/data` — then migrate:

```sh
rrouter admin migrate-to-postgres \
  --sqlite /data/rrouter.db \
  --postgres "$RROUTER_DATABASE_URL" \
  --master-key "$RROUTER_MASTER_KEY"
```

`--master-key` must be the key the SQLite data was encrypted with, not a new one: the copied
credentials are unreadable under any other key. The command checks the SQLite file, then the
URL, then the key, and before it writes anything to Postgres it opens every stored credential
in the SQLite file with that key. A key that does not open the rows already there stops the
move with a non-zero exit and an untouched Postgres, instead of a migration that only fails
once RRouter answers `credential decryption failed`; the check and the copy share one SQLite
snapshot, and a refusal says how many of how many do not open, names at most ten of those rows
by name or id, and, when only some fail, that reconnecting or deleting those accounts in the
old instance lets the move continue. The first line,
`Migrated <n> table(s) (<m> rows) from <path> to Postgres`, is on stdout; the next steps —
switch the chart to `store.backend=postgres` with the same URL and the same key, and keep the
SQLite volume until the move is checked — are on stderr.

## Admin authentication

The Deployment sets `RROUTER_ALLOW_REMOTE_ADMIN=true` and reads `RROUTER_ADMIN_TOKEN` from the
`rrouter-admin` Secret (key `admin-token`), because a pod never sees its clients as loopback.
The token is the credential: every admin request to `/api/*` and `/metrics` must present it as
`Authorization: Bearer` or `x-admin-token`, and a request without it is refused whoever sent it.

- A person who signs in to the dashboard as the owner uses the session cookie and needs no
  token. The token is for scripts, the CLI, and anything that cannot hold a session.
- An Ingress that authenticates `/api/*` and `/metrics` (basic auth, OIDC, IP allowlist) must
  also forward the token, or let the browser hold one. The gateway cannot see the Ingress's own
  authentication, so a gate that strips the token leaves the dashboard unable to administer.

Rotate the token with:

```sh
kubectl create secret generic rrouter-admin \
  --from-literal=admin-token="$(openssl rand -hex 32)" \
  --dry-run=client -o yaml | kubectl apply -f -
kubectl rollout restart deploy/rrouter
```

A browser tab that stored the old token asks for the new one. Never expose `/api` without the
token and one of these gates.

## Master key

Prefer a Secret for `RROUTER_MASTER_KEY` in real clusters:

```yaml
env:
  - name: RROUTER_MASTER_KEY
    valueFrom:
      secretKeyRef:
        name: rrouter-master-key
        key: master-key
```

If unset, the key is generated at `/data/master.key`; back that file up with the database.

## Probes and streaming

- Liveness: `rrouter --healthcheck`.
- Readiness: `rrouter --ready` (reads the store).
- Set the Ingress read timeout for long SSE responses and disable proxy buffering.

## Upgrade

```sh
kubectl set image deploy/rrouter rrouter=ghcr.io/centopw/rrouter:<version>
kubectl rollout status deploy/rrouter
```

Migrations are forward-only, and the database records the oldest schema a binary may still be,
so a rollback is setting the image back to the previous tag against the same volume; a backup is
required only when a release's notes say so. The gateway cannot replace its own pod image; the
dashboard shows the exact `kubectl` command instead of a non-working button. See
[Updates](../UPDATES.md) and [Rollback](../DEPLOY.md#53-rollback-and-captured-bodies-schema-v63).
