#!/usr/bin/env python3
"""Rollback drill: the previous published release must run on a database this build upgraded.

The baseline builds state (account on the mock upstream, API key, combo, a normal and a
streamed request), this build upgrades the same folder and changes a setting, the baseline
must still start, decrypt, answer and write on the upgraded database, and this build must
still read the result. A baseline that refuses the database ("schema version N is newer
than this build supports") fails the drill: the release cannot be undone without a backup
and must be named as breaking in the release notes; `--breaking` accepts that. SQLite
always; `--postgres` adds a throwaway postgres:17.6 container (Docker unreachable fails,
never skips). The mock upstream and `free_port`/`http`/`stop`/`sha256` come from
scripts/e2e_smoke.py and scripts/backup_restore_smoke.py, both import-safe.

    python3 scripts/rollback_smoke.py [--breaking] [--postgres]

Exit codes: 0 the rollback needs no backup, 1 it does or the drill failed, 2 the drill
cannot run here. Keys, database URLs and upstream URLs are never printed.
"""
import json
import os
import platform
import re
import secrets
import shutil
import sqlite3
import subprocess
import sys
import tarfile
import tempfile
import threading
import time
import urllib.error
import urllib.request
from contextlib import closing
from http.server import ThreadingHTTPServer

from backup_restore_smoke import sha256, stop
from e2e_smoke import Upstream, free_port, http

REPO = "centopw/RRouter"
DOWNLOAD = f"https://github.com/{REPO}/releases/download"
RELEASES = f"https://api.github.com/repos/{REPO}/releases?per_page=100"
CACHE = os.path.join("target", "rollback")
BASELINE_ENV = "RROUTER_ROLLBACK_BASELINE"
SECRET, ACCOUNT, MODEL, COMBO = "SECRET-ROLLBACK-DRILL-XYZ", "rollback account", "rollback-model", "rollback"
SHA = re.compile(r"[0-9a-fA-F]{64}")
REFUSAL = re.compile(r"((?:database )?schema version (\d+) is newer than this build supports \((\d+)\))")

def scrub(text):
    text = str(text).replace(SECRET, "<secret>")
    return re.sub(r"[A-Za-z][A-Za-z0-9+.-]*://[^\s\"')]+", "<url>", text)

def tail(path, count=12):
    try:
        with closing(open(path, errors="replace")) as handle:
            lines = handle.read().splitlines()
    except OSError:
        return []
    return [scrub(line) for line in lines[-count:] if line.strip()]

class CannotRun(Exception):
    """The drill cannot run in this environment; nothing was proven either way."""

class NotPublished(CannotRun):
    """No published asset for this platform, so the next candidate is tried."""

class Startup(Exception):
    def __init__(self, reason, logs=None):
        super().__init__(reason)
        self.reason, self.logs = reason, list(logs or [])

class Failure(Exception):
    def __init__(self, step, version, message, logs=None):
        super().__init__(message)
        self.step, self.version, self.message = step, version, message
        self.logs = list(logs or [])

def executable(path):
    return bool(path) and os.path.isfile(path) and os.access(path, os.X_OK)

def parse_version(text):
    match = re.match(r"^v?(\d+)\.(\d+)\.(\d+)", text or "")
    return tuple(int(part) for part in match.groups()) if match else None

def binary_version(path):
    out = subprocess.run([path, "--version"], capture_output=True, text=True)
    found = re.search(r"(\d+\.\d+\.\d+)", out.stdout + out.stderr)
    return found.group(1) if found else None

def workspace_version():
    found = re.search(r'\[workspace\.package\][^\[]*?^version = "([^"]+)"',
                      open("Cargo.toml", encoding="utf-8").read(), re.M | re.S)
    if not found:
        raise CannotRun("Cargo.toml has no [workspace.package] version")
    return found.group(1)

def platform_asset():
    system = {"darwin": "darwin", "linux": "linux"}.get(sys.platform)
    arch = {"x86_64": "amd64", "amd64": "amd64", "arm64": "arm64", "aarch64": "arm64"}.get(platform.machine().lower())
    if not system or not arch:
        raise CannotRun(f"no published binary for {sys.platform}/{platform.machine()}")
    return f"rrouter-{system}-{arch}.tar.gz"

def remote(url, path=None):
    """Fetch `url` (into `path`); (found, body). 404 is absent, every other error stops."""
    headers = {"user-agent": "rrouter-rollback-smoke"}
    token = os.environ.get("GITHUB_TOKEN") or os.environ.get("GH_TOKEN")
    if token:
        headers["authorization"] = f"Bearer {token}"
    try:
        with urllib.request.urlopen(urllib.request.Request(url, headers=headers), timeout=180) as reply:
            if path is None:
                return True, reply.read()
            with open(path, "wb") as handle:
                shutil.copyfileobj(reply, handle)
            return True, b""
    except urllib.error.HTTPError as error:
        if error.code == 404:
            return False, b""
        if error.code in (401, 403, 429):
            raise CannotRun(f"GitHub refused the download ({error.code}); set GITHUB_TOKEN, or "
                            f"{BASELINE_ENV} to a local previous binary") from error
        raise CannotRun(f"GitHub answered {error.code}") from error
    except urllib.error.URLError as error:
        raise CannotRun(f"cannot reach GitHub ({error.reason})") from error

def published_tags():
    try:
        releases = json.loads(remote(RELEASES)[1] or b"[]")
    except json.JSONDecodeError as error:
        raise CannotRun("the GitHub release list is not JSON") from error
    tags = [r.get("tag_name") or "" for r in releases if isinstance(r, dict) and not r.get("draft") and not r.get("prerelease")]
    return sorted((tag for tag in tags if parse_version(tag)), key=parse_version, reverse=True)

def checksum(path):
    try:
        return (SHA.findall(open(path, encoding="utf-8").read()) or [None])[0]
    except OSError:
        return None

def download(tag, asset):
    """The cached binary for `tag`, verified against its `.sha256` and unpacked."""
    folder = os.path.join(CACHE, tag)
    binary = os.path.join(folder, "rrouter")
    if executable(binary):
        return binary
    archive, sums = os.path.join(folder, asset), os.path.join(folder, asset + ".sha256")
    os.makedirs(folder, exist_ok=True)
    if not os.path.isfile(archive) or checksum(sums) != sha256(archive):
        print(f"  downloading {tag} ({asset})")
        for name in (asset, asset + ".sha256"):
            if not remote(f"{DOWNLOAD}/{tag}/{name}", os.path.join(folder, name))[0]:
                raise NotPublished(f"release {tag} publishes no {name}")
        if checksum(sums) != sha256(archive):
            raise CannotRun(f"{asset} of {tag} fails its checksum against {asset}.sha256")
        print(f"  verified {tag} sha256 {checksum(sums)[:12]}...")
    staging = binary + ".part"
    try:
        with tarfile.open(archive, "r:gz") as bundle:
            member = next((item for item in bundle.getmembers()
                           if item.isfile() and item.name.rstrip("/").endswith("/rrouter")), None)
            if member is None:
                raise CannotRun(f"{asset} of {tag} carries no rrouter binary")
            with open(staging, "wb") as out:
                shutil.copyfileobj(bundle.extractfile(member), out)
    except tarfile.TarError as error:
        raise CannotRun(f"{asset} of {tag} is not a tar.gz") from error
    os.chmod(staging, 0o755)
    os.replace(staging, binary)
    return binary

def call(port, method, path, body=None, token=None):
    headers = {"authorization": f"Bearer {token}"} if token else None
    try:
        status, text = http(port, method, path, body, headers)
    except urllib.error.HTTPError as error:
        return error.code, {}
    try:
        return status, (json.loads(text) if text else {})
    except json.JSONDecodeError:
        return status, {}

def rows(payload):
    values = [payload.get(key) for key in ("data", "combos", "items")] if isinstance(payload, dict) else payload or []
    return next((value for value in values if isinstance(value, list)), [])

def streamed(port, token, model):
    request = urllib.request.Request(
        f"http://127.0.0.1:{port}/v1/chat/completions",
        data=json.dumps({"model": model, "stream": True,
                         "messages": [{"role": "user", "content": "ping"}]}).encode(),
        headers={"content-type": "application/json", "authorization": f"Bearer {token}"},
        method="POST",
    )
    with urllib.request.urlopen(request, timeout=60) as reply:
        first, rest = reply.readline(), reply.read()
    if not first.startswith(b"data:") or "second" not in (first + rest).decode("utf-8", "replace"):
        return False, "the stream did not arrive as SSE"
    return True, ""

def chat(port, token, model):
    """(ok, detail) for one normal and one streamed request through the combo."""
    status, payload = call(port, "POST", "/v1/chat/completions",
                           {"model": model, "messages": [{"role": "user", "content": "ping"}]}, token)
    choices = payload.get("choices") if isinstance(payload, dict) else None
    try:
        content = choices[0]["message"]["content"]
    except (IndexError, KeyError, TypeError):
        content = None
    return (False, f"status {status}") if status != 200 or content != "pong" else streamed(port, token, model)

def start(binary, data_dir, port, extra):
    env = {name: value for name, value in os.environ.items() if not name.startswith("RROUTER_")}
    env |= {"RROUTER_PORT": str(port), "RROUTER_DATA_DIR": data_dir, "RUST_LOG": "rrouter=warn"} | extra
    log_path = os.path.join(data_dir, f"gateway-{port}.log")
    with open(log_path, "wb") as log:
        proc = subprocess.Popen([os.path.abspath(binary)], env=env, stdout=log, stderr=subprocess.STDOUT)
    deadline = time.time() + 40
    while time.time() < deadline:
        if proc.poll() is not None:
            raise Startup(f"exited with code {proc.returncode}", tail(log_path))
        try:
            with urllib.request.urlopen(f"http://127.0.0.1:{port}/health", timeout=1) as probe:
                if probe.status == 200:
                    return proc, log_path
        except (urllib.error.URLError, OSError):
            time.sleep(0.05)
    stop(proc)
    raise Startup("did not answer /health in 40s", tail(log_path))

def refusal(logs):
    for line in logs:
        if found := REFUSAL.search(line):
            return int(found.group(2)), int(found.group(3)), found.group(1)

def sqlite_schema(database):
    try:
        with closing(sqlite3.connect(f"file:{database}?mode=ro", uri=True)) as connection:
            return connection.execute("PRAGMA user_version").fetchone()[0]
    except (sqlite3.Error, OSError):
        return None

class Container:
    """A throwaway postgres:17.6 for the `--postgres` half of the drill."""

    def __init__(self):
        self.name, self.password = "rrouter-rollback-" + secrets.token_hex(4), secrets.token_hex(16)
        self.port, self.running = None, False

    def docker(self, *arguments, why, env=None):
        try:
            result = subprocess.run(["docker", *arguments], capture_output=True, text=True, timeout=300, env=env)
        except (OSError, subprocess.SubprocessError) as error:
            raise CannotRun(f"{why}: {getattr(error, 'strerror', None) or type(error).__name__}") from error
        if result.returncode != 0:
            lines = (result.stderr or result.stdout).strip().splitlines()
            raise CannotRun(f"{why}: {scrub(lines[-1]) if lines else result.returncode}")
        return result.stdout.strip()

    def start(self):
        self.docker("run", "--rm", "-d", "--name", self.name, "--memory", "512m",
                    "-e", "POSTGRES_PASSWORD", "-p", "127.0.0.1::5432", "postgres:17.6",
                    why="cannot start the drill container", env={**os.environ, "POSTGRES_PASSWORD": self.password})
        self.running = True
        self.port = int(self.docker("port", self.name, "5432/tcp", why="no container port").rsplit(":", 1)[-1])
        deadline = time.time() + 60
        while time.time() < deadline:
            ready = subprocess.run(["docker", "exec", self.name, "pg_isready", "-h", "127.0.0.1",
                                    "-p", "5432", "-U", "postgres"], capture_output=True, text=True)
            if "accepting connections" in ready.stdout:
                return self
            time.sleep(0.1)
        raise CannotRun("the drill container did not accept connections in 60s")

    def schema(self):
        try:
            found = self.docker("exec", self.name, "psql", "-U", "postgres", "-d", "postgres",
                                "-Atc", "select version from schema_version where id = 1", why="no schema")
        except CannotRun:
            return None
        return int(found) if found.isdigit() else None

    def remove(self):
        if self.running:
            self.docker("rm", "-f", self.name, why="cannot remove the drill container")
            self.running = False

class Drill:
    def __init__(self, backend, baseline, baseline_tag, current, current_tag, upstream, extra, schema, breaking):
        self.backend, self.baseline, self.baseline_tag = backend, baseline, baseline_tag
        self.current, self.current_tag = current, current_tag
        self.upstream, self.extra, self.schema, self.breaking = upstream, extra, schema, breaking
        self.checks, self.step, self.version = 0, "2/5", baseline_tag
        self.refused = self.last_log = None

    def verdict(self, name, ok, detail="", logs=None):
        self.checks += 1
        print(("PASS  " if ok else "FAIL  ") + name + (f"  [{detail}]" if detail else ""))
        if not ok:
            raise Failure(self.step, self.version, name, logs)

    def posted(self, port, path, body, name):
        status, _ = call(port, "POST", path, body)
        self.verdict(name, status in (200, 201), f"status {status}")

    def survived(self, port):
        row = next((item for item in rows(call(port, "GET", "/api/connections")[1])
                    if item.get("name") == ACCOUNT), None)
        return bool(row and row.get("has_api_key"))

    def serve(self, binary):
        port = free_port()
        try:
            proc, log = start(binary, self.data_dir, port, self.extra)
        except Startup as error:
            who = "the previous release" if binary == self.baseline else "this build"
            raise Failure(self.step, self.version, f"{who} does not start: {error.reason}", error.logs) from error
        self.last_log = log
        return proc, port

    def run(self, data_dir):
        self.data_dir = data_dir
        Upstream.hits = 0
        print(f"\n== {self.backend}: {self.baseline_tag} then {self.current_tag} on the same data folder")
        proc = None
        try:
            proc, port = self.serve(self.baseline)
            self.posted(port, "/api/connections", {"provider": "openai", "auth_type": "api_key",
                                                   "name": ACCOUNT, "priority": 0,
                                                   "credentials": {"api_key": SECRET,
                                                                   "base_url_override": self.upstream}},
                        "provider account registered")
            self.posted(port, "/api/models/custom", {"provider": "openai", "id": MODEL}, "model row registered")
            status, body = call(port, "POST", "/api/keys", {"name": "baseline"})
            baseline_key, baseline_id = body.get("key"), body.get("id")
            self.verdict("api key created", status in (200, 201) and bool(baseline_key), f"status {status}")
            self.posted(port, "/api/combos", {"name": COMBO, "models": [f"openai/{MODEL}"],
                                              "strategy": "fallback"}, "combo created")
            self.verdict("requests work on the previous release", *chat(port, baseline_key, f"combo:{COMBO}"))
            stop(proc)

            before = self.schema()
            self.step, self.version = "3/5", self.current_tag
            proc, port = self.serve(self.current)
            self.verdict("the account and its credential survived the upgrade", self.survived(port))
            self.verdict("requests work after the upgrade with an old key",
                         *chat(port, baseline_key, f"combo:{COMBO}"))
            status, body = call(port, "POST", "/api/keys", {"name": "upgraded"})
            current_key, current_id = body.get("key"), body.get("id")
            self.verdict("a key created by this build works", status in (200, 201) and bool(current_key), f"status {status}")
            brand = "RollbackProof"
            status = call(port, "PUT", "/api/settings", {"brand_name": brand})[0]
            self.verdict("a setting changes after the upgrade", status == 200, f"status {status}")
            self.verdict("requests work after the upgrade with a new key",
                         *chat(port, current_key, f"combo:{COMBO}"))
            stop(proc)
            after = self.schema()

            self.step, self.version, proc = "4/5", self.baseline_tag, None
            try:
                proc, port = self.serve(self.baseline)
            except Failure as error:
                upgraded = refusal(error.logs)
                if upgraded is None:
                    raise
                database, capable, line = upgraded
                if not self.breaking:
                    raise Failure(
                        self.step, self.version,
                        f"{self.baseline_tag} reads schema {capable}, the database is at schema "
                        f"{database}: \"{line}\"\n  This release cannot be undone without a backup "
                        "and must be named as breaking in the release notes.\n  Re-run with --breaking "
                        "to accept that, or keep the schema the previous release can read.",
                    ) from error
                self.refused = (database, capable)
                self.verdict(f"declared breaking: {self.baseline_tag} reads schema {capable}, "
                             f"the database is at {database}", True)
            if proc is not None:
                self.verdict("the account and its credential are still there", self.survived(port))
                self.verdict("requests still work on the previous release",
                             *chat(port, baseline_key, f"combo:{COMBO}"))
                usage = rows(call(port, "GET", "/api/usage?limit=200")[1])
                seen = {row.get("key_id") for row in usage}
                self.verdict("usage rows from both versions are readable",
                             baseline_id in seen and current_id in seen, f"{len(usage)} rows from {len(seen)} keys")
                brand = "RollbackProofBack"
                status = call(port, "PUT", "/api/settings", {"brand_name": brand})[0]
                self.verdict("writes work on the previous release", status == 200, f"status {status}")
                stop(proc)

            self.step, self.version = "5/5", self.current_tag
            self.verdict("the upgrade moved the schema, it did not lose it",
                         after is not None and (before is None or after >= before), f"schema {before} then {after}")
            proc, port = self.serve(self.current)
            status, settings = call(port, "GET", "/api/settings")
            self.verdict("this build still runs and reads the last write",
                         status == 200 and settings.get("brand_name") == brand, f"status {status}")
            self.verdict("requests work again on this build",
                         *chat(port, current_key, f"combo:{COMBO}"))
        except (urllib.error.URLError, OSError) as error:
            raise Failure(self.step, self.version, f"the gateway stopped answering ({error})",
                          tail(self.last_log) if self.last_log else []) from error
        finally:
            if proc is not None:
                stop(proc)

def setup(backend, root, container):
    data_dir = os.path.join(root, backend)
    os.makedirs(data_dir, exist_ok=True)
    if backend == "sqlite":
        return data_dir, {}, (lambda: sqlite_schema(os.path.join(data_dir, "rrouter.db")))
    container.start()
    url = f"postgres://postgres:{container.password}@127.0.0.1:{container.port}/postgres"
    return data_dir, {"RROUTER_STORE_BACKEND": "postgres", "RROUTER_DATABASE_URL": url,
                      "RROUTER_MASTER_KEY": secrets.token_hex(32)}, container.schema

def baseline_binary(version, tags, asset):
    wanted = [tag for tag in tags if parse_version(tag) < version][:1] or tags[:1]
    for candidate in wanted + (tags[:1] if wanted != tags[:1] else []):
        try:
            return download(candidate, asset), candidate
        except NotPublished as error:
            print(f"  {error}")
    raise CannotRun(f"{REPO} publishes no {asset}")

def main(argv):
    unknown = [n for n, flag in enumerate(argv[1:], 1) if flag not in ("--breaking", "--postgres", "-h", "--help")]
    if unknown:
        print(f"rollback_smoke: unexpected argument {unknown[0]} (try --help)", file=sys.stderr)
        return 2
    if {"-h", "--help"} & set(argv):
        print(__doc__)
        return 0
    breaking, postgres = "--breaking" in argv, "--postgres" in argv
    current = os.environ.get("RR", os.path.join("target", "release", "rrouter"))
    if not executable(current):
        print(f"skip: {current} is not built (cargo build --release)", file=sys.stderr)
        return 2
    current_tag = binary_version(current) or "this build"
    baseline, baseline_tag = os.environ.get(BASELINE_ENV), None
    try:
        if baseline and not executable(baseline):
            raise CannotRun(f"{BASELINE_ENV} names no executable")
        if baseline:
            found = binary_version(baseline)
            baseline_tag = f"v{found}" if found else "the local baseline"
        else:
            version = parse_version(workspace_version())
            if version is None:
                raise CannotRun("the workspace version is not vX.Y.Z")
            baseline, baseline_tag = baseline_binary(version, published_tags(), platform_asset())
    except CannotRun as error:
        print(f"skip: {error}", file=sys.stderr)
        return 2
    print(f"rollback drill: {current_tag} sets the database, {baseline_tag} must still read it")
    upstream = ThreadingHTTPServer(("127.0.0.1", 0), Upstream)
    threading.Thread(target=upstream.serve_forever, daemon=True).start()
    root = tempfile.mkdtemp(prefix="rrouter-rollback-")
    container = Container() if postgres else None
    failures = 0
    try:
        for backend in ["sqlite"] + (["postgres"] if postgres else []):
            try:
                data_dir, extra, schema = setup(backend, root, container)
                drill = Drill(backend, baseline, baseline_tag, current, current_tag,
                              f"http://127.0.0.1:{upstream.server_port}", extra, schema, breaking)
                drill.run(data_dir)
                print(f"\nRESULT: {backend}: {drill.checks} checks passed" + (
                    f"; the rollback is declared breaking ({baseline_tag} reads schema "
                    f"{drill.refused[1]}, the database is at {drill.refused[0]})" if drill.refused else
                    f", {baseline_tag} still works after {current_tag} upgraded the database"))
            except Failure as error:
                failures += 1
                print(f"\nFAIL  {backend}: step {error.step} ({error.version}): {error.message}", file=sys.stderr)
                for line in error.logs:
                    print("  | " + line, file=sys.stderr)
            except CannotRun as error:
                failures += 1
                print(f"\nFAIL  {backend}: {error}", file=sys.stderr)
            finally:
                if backend == "postgres":
                    try:
                        container.remove()
                    except CannotRun as error:
                        failures += 1
                        print(f"\nFAIL  postgres: {error}", file=sys.stderr)
        if not postgres:
            print("\nSKIP  postgres: pass --postgres to drill it in a throwaway container")
    finally:
        upstream.shutdown()
        upstream.server_close()
        shutil.rmtree(root, ignore_errors=True)
    if failures:
        print(f"\nRESULT: {failures} backend(s) failed", file=sys.stderr)
        return 1
    return 0

if __name__ == "__main__":
    sys.exit(main(sys.argv))
