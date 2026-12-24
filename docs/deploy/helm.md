# Helm

The chart lives at [`deploy/helm/rrouter`](../../deploy/helm/rrouter). It deploys one
replica, a `Recreate` strategy, a PVC, probes, a Service and an optional Ingress.

## Install

```sh
helm install rrouter deploy/helm/rrouter \
  --namespace rrouter --create-namespace \
  --set admin.value='choose-a-long-admin-token'
```

The pod binds `0.0.0.0`, so remote admin has to be on, and the token is what authenticates
admin requests: the gateway exits at startup unless `RROUTER_ALLOW_REMOTE_ADMIN=true` and
`RROUTER_ADMIN_TOKEN` are both set. `allowRemoteAdmin` therefore defaults to `true`, and the
chart refuses to render without `admin.value` or `admin.existingSecret`, or with
`allowRemoteAdmin=false`. The error names the missing `--set`. An Ingress that authenticates
`/api/*` must also forward the token.

Get the first-run setup code:

```sh
kubectl -n rrouter logs deploy/rrouter | grep "Setup code"
```

Then open the Service through port-forward or your Ingress and sign in with that setup code,
which creates the owner account:

```sh
kubectl -n rrouter port-forward svc/rrouter 20128:80
# http://127.0.0.1:20128/app
```

The release name `rrouter` names the objects `rrouter`; any other release name produces
`<release>-rrouter` unless you override `fullnameOverride`.

## Values that matter

| Value | Default | Purpose |
| --- | --- | --- |
| `image.repository` | `ghcr.io/centopw/rrouter` | Image |
| `image.tag` | chart `appVersion` | Pin a release |
| `persistence.size` | `1Gi` | PVC for SQLite/master key |
| `persistence.existingClaim` | empty | Use an existing PVC |
| `tmp.sizeLimit` | `256Mi` | Size cap for the `/tmp` emptyDir (node disk) |
| `admin.value` / `admin.existingSecret` | empty | `RROUTER_ADMIN_TOKEN`; one of them is required, the chart refuses to render without a token |
| `masterKey.value` / `masterKey.existingSecret` | empty | Prefer a Secret in production |
| `requireApiKey` | `true` | Require `sk-rr-…` on `/v1` |
| `allowRemoteAdmin` | `true` | Must stay true: the pod binds `0.0.0.0`, and the chart refuses to render with it false |
| `ingress.enabled` | `false` | Enable the Ingress template |

Create the Secrets before installing, instead of putting values in the release:

```sh
kubectl -n rrouter create secret generic rrouter-admin --from-literal=admin-token='…'
kubectl -n rrouter create secret generic rrouter-master --from-literal=master-key='…'
helm upgrade --install rrouter deploy/helm/rrouter -n rrouter \
  --set admin.existingSecret=rrouter-admin \
  --set masterKey.existingSecret=rrouter-master
```

The chart uses key `admin-token` for the admin secret and `master-key` for the master key;
override `admin.existingSecretKey` / `masterKey.existingSecretKey` if yours differ.

## Ingress

```yaml
ingress:
  enabled: true
  className: nginx
  annotations:
    nginx.ingress.kubernetes.io/proxy-buffering: "off"
    nginx.ingress.kubernetes.io/proxy-read-timeout: "900"
  hosts:
    - host: rrouter.example.com
      paths:
        - path: /
          pathType: Prefix
  tls:
    - secretName: rrouter-tls
      hosts: [rrouter.example.com]
```

The chart always renders `allowRemoteAdmin=true` and always needs a token, so an Ingress only
has to forward it: terminate authentication at the Ingress and pass `x-admin-token` through, or
let the browser hold the token.

## Upgrade and uninstall

```sh
helm upgrade rrouter deploy/helm/rrouter -n rrouter --reuse-values \
  --set image.tag=0.55.0

helm uninstall rrouter -n rrouter
```

A rollback is `helm upgrade` back to the previous image tag against the same PVC: the database
records the oldest schema a binary may still be, so nothing needs restoring unless a release's
notes say "take a backup first". The PVC is not deleted by `helm uninstall`; remove it
deliberately. See [Operations](../DEPLOY.md#4-backups) and
[Rollback](../DEPLOY.md#53-rollback-and-captured-bodies-schema-v63).

## Writable /tmp under a read-only root

The container sets `readOnlyRootFilesystem: true`, so the image's own `/tmp` is not
writable. The chart mounts an `emptyDir` at `/tmp` (bounded by `tmp.sizeLimit`, default
`256Mi`, on node disk) and sets `TMPDIR=/tmp` and `SQLITE_TMPDIR=/tmp`, so any library
that needs scratch space — SQLite sort/temp spills included — has somewhere to write.
Without it, such writes fail with `disk I/O error`. Raise `tmp.sizeLimit` if a workload
spills large sorts to disk; keep it capped so a runaway spill cannot fill the node.
