# Kubernetes

Use [`deploy/k8s.yaml`](../../deploy/k8s.yaml) for a single-replica Deployment, PVC, Service,
liveness/readiness probes and a restricted security context. For a chart with values and
Ingress support use [Helm](helm.md).

## Apply

```sh
kubectl apply -f deploy/k8s.yaml
kubectl rollout status deploy/rrouter
kubectl logs deploy/rrouter | grep "Setup code"
```

Expose the Service through an Ingress. Do not publish the pod port directly.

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
  --set cache.mode=redis \
  --set persistence.enabled=false \
  --set replicaCount=3
```

When `store.backend=postgres` and `replicaCount > 1`, the chart automatically switches to
`RollingUpdate` (`maxUnavailable: 0, maxSurge: 1`) and creates a `PodDisruptionBudget`.

To migrate an existing SQLite database into Postgres before switching:

```sh
rrouter admin migrate-to-postgres \
  --sqlite /data/rrouter.db \
  --postgres "$RROUTER_DATABASE_URL" \
  --master-key "$RROUTER_MASTER_KEY"
```

## Admin authentication

The manifest leaves `RROUTER_ALLOW_REMOTE_ADMIN=false`, so the admin API is loopback-only and
an Ingress cannot reach it. To administer the gateway through an Ingress, enable remote admin
**and** supply the token — startup refuses the flag without it:

- `RROUTER_ADMIN_TOKEN` from a Secret, sent as `Authorization: Bearer` or `x-admin-token`;
- an Ingress that authenticates `/api/*` and `/metrics` (basic auth, OIDC, IP allowlist)
  *and* forwards the token to the gateway.

The token is the credential: the gateway cannot see an Ingress's own authentication, so a
purely external gate leaves a non-loopback admin API answering 403.

The dashboard prompts for the admin token and keeps it in the tab's sessionStorage. Never
expose `/api` publicly without one of these controls.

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

Back up first; migrations are forward-only. The gateway cannot replace its own pod image;
the dashboard shows the exact `kubectl` command instead of a non-working button. See
[Updates](../UPDATES.md).
