# systemd

The unit at [`deploy/rrouter.service`](../../deploy/rrouter.service) runs one process as a
dedicated user and stores state in `/var/lib/rrouter`. The admin API is gated by
`RROUTER_ADMIN_TOKEN`, which the unit reads from `/etc/rrouter/rrouter.env`. Without it the
loopback bind alone is administrator access, and every visitor a reverse proxy forwards arrives
from loopback.

## Install

1. Create the user and the data directory:

   ```sh
   sudo useradd --system --home /var/lib/rrouter --shell /usr/sbin/nologin rrouter
   sudo install -d -o rrouter -g rrouter -m 0700 /var/lib/rrouter
   ```

2. Create the admin token once, in `/etc/rrouter/rrouter.env`, root-owned and readable by root
   only. The leading newline terminates a last line that has none, a failed `openssl` writes
   nothing and exits non-zero, and running it again appends a new assignment, so the token is
   replaced at the next restart:

   ```sh
   sudo install -d -m 0700 /etc/rrouter
   sudo sh -c 'umask 077; f=/etc/rrouter/rrouter.env; token=$(openssl rand -hex 32) && printf "\nRROUTER_ADMIN_TOKEN=%s\n" "$token" >> "$f" && chmod 600 "$f"'
   ```

   Check: `sudo stat -c '%U %a' /etc/rrouter/rrouter.env` prints `root 600`, and
   `sudo sh -c '. /etc/rrouter/rrouter.env; [ "${#RROUTER_ADMIN_TOKEN}" -eq 64 ] && echo token ok'`
   prints `token ok`. Keep the value; it survives restarts and is what scripts and `/metrics`
   present. The unit reads every setting in this file, and the file wins over the unit's own
   `Environment=` lines, so leave `RROUTER_HOST`, `RROUTER_PORT`, `RROUTER_DATA_DIR` and
   `RUST_LOG` out of it unless you mean to override them (a non-loopback `RROUTER_HOST` there
   makes startup refuse without `RROUTER_ALLOW_REMOTE_ADMIN=true`).

3. Put the binary in place, either way:

   - the installer from [README](../../README.md#install):

     ```sh
     curl -fsSL https://raw.githubusercontent.com/centopw/RRouter/main/install.sh | sh
     ```

     The Linux builds need glibc; on Alpine (musl), take Docker or build from source.

   - or build it first with `cargo build --release` (same section of the README), then:

     ```sh
     sudo install -m 0755 target/release/rrouter /usr/local/bin/rrouter
     ```

   Check: `/usr/local/bin/rrouter --version` prints one line.

4. Install the unit and start it:

   ```sh
   sudo install -m 0644 deploy/rrouter.service /etc/systemd/system/rrouter.service
   sudo systemctl daemon-reload
   sudo systemctl enable --now rrouter
   ```

5. The first setup code is in the journal. Sign in with it at <http://127.0.0.1:20128/app> and
   create the owner account; an owner session needs no token.

   ```sh
   sudo journalctl -u rrouter -f
   ```

6. Before any proxy exists, check that the gateway itself refuses admin requests:

   ```sh
   curl -s -o /dev/null -w '%{http_code}\n' http://127.0.0.1:20128/api/keys
   ```

   It must print `401`. `200` means the token is not set — stop, do not enable a proxy, fix step
   2, restart and check again. This one check also catches a quoted empty token and an `openssl`
   that failed. A proxy forwards every visitor from loopback, and loopback without a working
   token is administrator access.

7. After editing `/etc/rrouter/rrouter.env` or the unit, apply it with
   `sudo systemctl daemon-reload && sudo systemctl restart rrouter`. A restart alone is not
   enough after a unit change, and the environment is only read at start.

## Reverse proxy

Put Caddy/nginx in front for TLS. The token from step 2 is what protects `/api/*` and
`/metrics`; setting it before the proxy exists is what keeps the proxy from turning every
visitor into an administrator. Proxy basic auth is optional: it authenticates visitors before
the gateway sees them, but Caddy consumes the `Authorization` header for it, and the gateway
ignores `x-admin-token` while `Authorization` is present, so admin API keys stop working through
that proxy (an owner session still works). [`deploy/Caddyfile.example`](../../deploy/Caddyfile.example)
ships it commented out for that reason.

Check from outside, through the proxy:

```sh
curl -s -o /dev/null -w '%{http_code}\n' https://gateway.example.com/api/keys
```

`401` here means *some* gate refused: with basic auth off it is the gateway; with it on, Caddy
answers first. The step-6 check on the host is the one that proves the token reached the
process. `200` means neither gate is working.

Back up `/var/lib/rrouter` with `scripts/backup.sh`.

The dashboard detects systemd and can stage a binary update, but it never applies it
automatically; an operator restarts the unit. See [Updates](../UPDATES.md).
