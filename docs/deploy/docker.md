# Docker

The image is distroless: Node builds the dashboard, Rust embeds it and builds the binary,
and the runtime has no shell or package manager. Multi-arch images are published to GHCR for
`linux/amd64` and `linux/arm64`.

## Run

Create the admin token once, in the `.env` file that compose and `docker run` both read. Run
this in any state and as often as you like: it keeps an existing token — empty, `""` and `''`
count as empty — and every other line, appends one line when there is none, adds the missing
newline to a last line that has none, and writes no token when `openssl` fails:

```sh
(umask 077; v=$(sed -n 's/^RROUTER_ADMIN_TOKEN=//p' .env 2>/dev/null | tail -n 1); case "$v" in ""|'""'|"''") [ -s .env ] && [ -n "$(tail -c 1 .env)" ] && printf '\n' >> .env; token=$(openssl rand -hex 32) && printf 'RROUTER_ADMIN_TOKEN=%s\n' "$token" >> .env || exit 1;; esac; chmod 600 .env)
```

The value stays the same, so restarts and upgrades keep working; compose refuses to start when
the token is missing or empty. [`.env.example`](../../.env.example) lists every setting and all
of them are optional except this one, whose line there is commented out — copy it for the full
list and the command above adds the token.

`.env` is git-ignored at the repository root; keep it out of version control and out of
`docker-compose.yml`.

A container request arrives from the bridge network, not loopback, and the gateway refuses a
non-loopback host before it creates the data directory or prints the setup code. So it needs
**both** the flag and the token — the flag alone is refused at startup. The token
authenticates admin requests from scripts and proxies; a person who signs in to the dashboard
as the owner uses their session and is never asked for it.

From the directory holding `.env`:

```sh
docker run -d --name rrouter \
  -p 127.0.0.1:20128:20128 \
  -v rrouter-data:/data \
  --env-file .env -e RROUTER_ALLOW_REMOTE_ADMIN=true \
  ghcr.io/centopw/rrouter:latest
```

`--env-file` takes values literally — quotes and trailing comments included — so keep the
template's setting lines clean (they are). The image already binds `0.0.0.0`; unlike compose,
`docker run` does not override `RROUTER_HOST`, so if you uncommented it in `.env` set it to
`0.0.0.0` or the published port is unreachable.

Open <http://127.0.0.1:20128/app>. The first visit asks for the setup code printed in:

```sh
docker logs rrouter | grep "Setup code"
```

Publish on loopback unless a reverse proxy with authentication is in front. That proxy must
also pass the token through for `/api/*` and `/metrics` (for example with an `x-admin-token`
header it injects). For a shared gateway also set `RROUTER_REQUIRE_API_KEY=true`.

## Compose

The repository includes [`docker-compose.yml`](../../docker-compose.yml) with the volume,
health check and stop grace period. It passes every setting in `.env` to the container
(`env_file`, optional, needs Docker Compose v2.24.0 or newer), so `RROUTER_REQUIRE_API_KEY`,
`RROUTER_USAGE_RETENTION_DAYS` and the rest take effect there. `environment` overrides only what
the container must fix itself: `RROUTER_HOST=0.0.0.0`, `RROUTER_PORT`, `RROUTER_DATA_DIR` and the
remote-admin flag. `RROUTER_REQUIRE_API_KEY` and `RUST_LOG` keep their old defaults of `false`
and `rrouter=info` when `.env` leaves them out.

The token can come from `.env` or from an exported `RROUTER_ADMIN_TOKEN`; with neither, compose
stops with a message instead of starting a gateway every peer on the network could administer.

```sh
docker compose up -d
docker compose logs -f rrouter
```

Editing `.env` afterwards needs `docker compose up -d`, not a restart: the environment is fixed
when the container is created, and `up -d` recreates it with the new values.

## Build locally

```sh
docker build -t rrouter .
docker run --rm -p 127.0.0.1:20128:20128 -v rrouter-data:/data \
  --env-file .env -e RROUTER_ALLOW_REMOTE_ADMIN=true rrouter
```

## Health and storage

The image declares a health check that runs:

```sh
/usr/local/bin/rrouter --healthcheck
```

`GET /ready` additionally reads the store; use it for orchestrator readiness. The data
volume must be writable by uid `65532` when using a host bind mount:

```sh
sudo chown -R 65532:65532 /srv/rrouter-data
```

## Upgrade

Compose:

```sh
docker pull ghcr.io/centopw/rrouter:latest
docker compose up -d
```

With `docker run`, replace the container; the volume keeps the data:

```sh
docker pull ghcr.io/centopw/rrouter:latest
docker stop rrouter
docker rm rrouter
docker run -d --name rrouter \
  -p 127.0.0.1:20128:20128 \
  -v rrouter-data:/data \
  --env-file .env -e RROUTER_ALLOW_REMOTE_ADMIN=true \
  ghcr.io/centopw/rrouter:latest
```

Migrations run at startup and are forward-only, and the database records the oldest schema a
binary may still be, so a rollback is pulling the previous tag and starting it against the same
volume; a backup is required only when a release's notes say so. See
[Backups](../DEPLOY.md#4-backups), [Rollback](../DEPLOY.md#53-rollback-and-captured-bodies-schema-v63)
and [Updates](../UPDATES.md).
