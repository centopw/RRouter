# 0113 — Resource monitoring: read the kernel, never guess

- **Status:** Accepted
- **Date:** 2026-12-23
- **Deciders:** maintainers
- **Supersedes:** nothing

## Context

Operators run RRouter as a single binary and ask the same question the moment a request
slows down: what is this process using, and how close is it to its limits? Until now the
answer was spread across `docker stats`, `kubectl top`, `df` and whatever the host's
monitoring agent scraped — none of which know that the gateway has a data directory, a
SQLite WAL, an in-flight cap and a per-replica identity.

The feature is a view, not a controller: one sampler in the gateway process, one admin
endpoint, and a handful of Prometheus gauges fed from the same snapshot. Three constraints
shaped the design.

- **Every platform answers differently.** On Linux the cgroup is the only source that
  matches what the scheduler and the OOM killer actually enforce. On macOS there is no
  cgroup, no `/proc`, and the one cheap read (`ps`) reports a lifetime average percentage.
- **A monitoring read must not become the incident.** Parsing `/proc` or querying a big
  Postgres database on every page load adds latency to the exact moment an operator is
  already debugging a slow gateway.
- **A fabricated zero is worse than a missing value.** `0` reads as "idle"; a wrong
  number in a dashboard is acted on, a `null` is not.

Adding a metrics dependency (the `sysinfo` family) was rejected: it pulls a thread pool,
platform shims and its own sampling policy into the binary for file reads we can do
ourselves, and its cgroup handling would still need auditing against the kernel's own
format.

## Decision

1. **One module, one sampler.** `crates/rrouter-gateway/src/resources/` (with `linux`,
   `macos` and `parsers` beside it) owns a token that samples every 10 s in
   `spawn_blocking`, keeps the last 360 samples (one hour) in a `VecDeque`, and holds the
   previous raw counters to turn cumulative counters into rates. The history is in memory
   only: it restarts empty on boot and is not shared between replicas, because each replica
   reports itself.

2. **Linux reads the kernel directly, and reads a cgroup only for a container.** Inside a
   container the cgroup is its own, and the only source that matches what the scheduler and
   the OOM killer enforce: cgroup v2 `cpu.stat`, `cpu.max`, `memory.current`, `memory.max`,
   `memory.stat`, with the v1 files (`cpuacct.usage`, `cpu.cfs_quota_us`,
   `cpu.cfs_period_us`, `memory.usage_in_bytes`, `memory.limit_in_bytes`) as the fallback.
   On a bare host no cgroup file is read at all. The directory resolved from
   `/proc/self/cgroup` can be the machine root — the reader falls back to the mount root when
   that file is unreadable — or a slice shared with every process of a session, and usage,
   throttling and limits from either cannot be attributed to this process; a figure that
   belongs to the machine presented as the gateway's is worse than a missing one. So process
   scope reports the process's own `/proc` counters, and `limit_cores`, `throttled_percent`
   and `memory.limit_bytes` are `null` there. `/proc/self/stat`, `/proc/self/status`,
   `/proc/self/io`, `/proc/self/fd`, `/proc/self/limits` cover the process; `/proc/net/dev`
   summed without `lo` covers the network. `max` and the v1 "unlimited" sentinel
   (`9223372036854771712`) both mean "no limit" and report `null`.
   `cpu.host_cores` is `sysconf(_SC_NPROCESSORS_ONLN)` — the machine's online CPUs — and not
   `available_parallelism()`, which reflects the cgroup or CPU affinity: a gateway capped at
   2 vCPU must still know the host has 32 cores, otherwise "the limit already covers the
   host" is the wrong advice. Unknown is `null`.
   The container's cgroup directory is not assumed to be the mount root: the path from
   `/proc/self/cgroup`'s `0::` line is joined under the mount, which is a no-op inside a
   private cgroup namespace (`0::/`) and the container's subtree under `--cgroupns=host`.
   cgroup v1 has the mirror-image problem — the file lists the host path (`/docker/<id>`)
   while the controller is mounted at that cgroup already — so a v1 controller directory is
   used when it holds the controller's own files, its joined subtree only when that exists,
   and the controller mount itself when `/proc/self/cgroup` cannot be read.

3. **In a container, memory matches `kubectl top`.** `memory.current` minus `inactive_file`
   from `memory.stat`, because that is the figure Kubernetes' own resource metrics report;
   using raw `memory.current` would make the dashboard disagree with the tooling the operator
   already trusts. Process scope has no such cgroup and reports `VmRSS`.

4. **macOS reports what a small, safe read gives.** `ps -o %cpu=,rss=` for CPU and RSS,
   `/dev/fd` for open files, and `null` for network, disk I/O, threads, the open-file limit
   and the memory limit. It is a development platform; inventing numbers there would leak
   into the shared UI as if it were a production reading.

5. **Disk figures come from `statvfs`/`statfs` through `libc`, and CPU ticks from
   `sysconf(_SC_CLK_TCK)`.** `libc` was already in `Cargo.lock` as a transitive dependency;
   these three calls are the only `unsafe` in the module, each a single syscall with a
   zero-initialised struct. `rustix` was the alternative but does not target macOS so the
   dependency would have had to be platform-gated for one call. The data directory's own
   `used_bytes` is a walk of `config.data_dir`, in `spawn_blocking`, cached for the same
   60 s as the database block and abandoned (`null`) after 100 000 entries, because the
   directory holds capture bodies and must never turn a page view into an unbounded read.

6. **Database sizes are measured in the store, cached in the gateway.**
   `crates/rrouter-store/src/storage_stats.rs` adds `Store::storage_stats()`, exported from
   the store's crate root and returned to the gateway as the store's own `StorageStats` — one
   type across the crate boundary instead of a copy per layer. SQLite
   `page_count * page_size` plus the `-wal` file (a WAL size without the main file's size leaves
   the total unknown rather than reporting the WAL alone), per-table bytes from `dbstat` only when it
   is compiled in and the database is under 65 536 pages (beyond that the page scan costs
   more than the number is worth), row counts from `sqlite_stat1` estimates, connections as
   read-pool size plus the writer. Postgres `pg_database_size`, `pg_total_relation_size`,
   `reltuples` estimates (never a `count(*)`), `pg_stat_activity` for this database and
   `current_setting('max_connections')`. The gateway caches the result for 60 s, so opening
   the page and scraping Prometheus do not each pay for it.

7. **`scope` states what the network figures cover.** `container` when the process was
   recognised as containerised, from the filesystem only: `/.dockerenv`,
   `/run/.containerenv`, a runtime marker in `/proc/self/cgroup` or `/proc/1/cgroup`, or a
   cgroup v2 root that is the process's own — `0::/` with no systemd unit directories and a
   PID 1 that is not an init. The last signal exists because a Kubernetes pod with a private
   cgroup namespace shows exactly `0::/`, with no runtime name anywhere else, and reporting
   it as a bare host would claim the node's network traffic for the pod. An environment
   variable is not a signal: `KUBERNETES_SERVICE_HOST` can be exported into any process, and
   a variable that turns a host into a "container" trades a missing value for a wrong one —
   every pod shape is still caught by its cgroup path or its private cgroup root. Then
   `/proc/net/dev` is the container's own network namespace, and the cgroup figures are the
   container's. Otherwise `process`: CPU is `/proc/self/stat` ticks and memory is `VmRSS`,
   the whole host's traffic is reported, and no cgroup figure is used — honestly labelled
   rather than silently attributed to the gateway. Both cgroup roots, `/proc` and the runtime
   markers (`/.dockerenv`, `/run/.containerenv`) are arguments of the reader rather than
   constants, so the container, host, unreadable-path and v1 cases are unit-tested against
   temporary trees on any platform, including a host that is itself a Docker container.

8. **Unreadable is `null`, never `0` and never an error.** Each field is independent: a
   failed `dbstat` query, a missing `/proc/self/io`, or a Redis that does not answer `INFO`
   nulls that field alone and the reply is still `200`. The Prometheus side follows the same
   rule — an unknown gauge is left out of the exposition instead of published as `0`.

9. **Redis is probed on its own connection, lazily and briefly.** When `RROUTER_REDIS_URL` is
   set, the sampler's view opens one `ConnectionManager` on first use and runs `INFO` there,
   cached for 10 s, with a 2 s timeout. `used_memory` and `connected_clients` are the two
   figures that answer "is the coordination layer healthy"; `redis` is `null` when no Redis
   is configured, and equally when the configured Redis is down or refuses `INFO` — the
   probe never blocks or fails the reply.

## Consequences

- **Blocking reads never touch the async runtime.** The sampler runs inside
  `tokio::task::spawn_blocking`; the request path only reads an `Arc`-shaped snapshot and a
  cached database block.
- **The endpoint is cheap enough to leave open in a tab.** A request costs a few mutex reads
  and, at most once a minute, one set of database-size queries.
- **An idle container reads `0.0` cores.** That is a measurement over a 10 s window, not a
  placeholder; a fresh boot before the second sample reports `null` rates, since a rate
  needs two points.
- **Per-table bytes need `dbstat`.** The bundled SQLite in `rusqlite` compiles it in, so a
  normal build reports sizes; a system SQLite without `SQLITE_ENABLE_DBSTAT_VTAB` makes the
  query fail, and the table keeps its name with `bytes: null` rather than a lie. Row counts
  are `sqlite_stat1`/`reltuples` estimates, which move after `ANALYZE`/autovacuum and can lag
  a heavy write burst; `reltuples = -1` means "never analysed" and is reported as `null`.
- **The Prometheus gauges are per replica.** They carry no `instance` label; a scraper that
  keeps one must keep it per target, as it already must for `rrouter_requests_total`.
- **The network counters are cumulative since the interface (or namespace) came up**, not
  since the process started; the per-second figures are the ones that describe the gateway.
- **macOS shows a partial picture on purpose.** A developer running the dashboard locally
  sees CPU, memory and disk space, and honest gaps everywhere the platform does not offer a
  cheap read.

## Where in the code

- `crates/rrouter-gateway/src/resources/mod.rs` — `Resources`, `Sample`, `Raw`, `resolve`,
  `disk_space`, `dir_usage`, `RedisOut`
- `crates/rrouter-gateway/src/resources/linux.rs` — `read`, `read_from`, `Markers`,
  `read_cgroup`, `read_v2`, `read_v1`, `controller_dir`, `cgroup_v2_dir`, `cgroup_v2_path`,
  `scope`, `namespaced_cgroup_root`, `pid_one_is_init`, `ticks_to_usec`
- `crates/rrouter-gateway/src/resources/macos.rs` — `read`, `ps`
- `crates/rrouter-gateway/src/resources/parsers.rs` — `cgroup_cpu_stat_v2`,
  `cgroup_throttled_v1_usec`, `cpu_max_cores`, `cgroup_bytes`, `memory_stat_field`,
  `proc_self_stat`, `proc_self_status`, `proc_self_io`, `proc_net_dev`,
  `proc_limits_open_files`, `proc_self_cgroup`, `ps_cpu_cores`, `ps_rss_bytes`, `redis_info`
- `crates/rrouter-gateway/src/routes/operations/resources.rs` — `resources`, `in_flight`
- `crates/rrouter-gateway/src/metrics.rs` — `ResourceGauges`, `render`, `push_gauge`
- `crates/rrouter-gateway/src/state.rs` — `AppState::resources`
- `crates/rrouter-gateway/src/lib.rs` — `app` calls `spawn_resources`, which starts the
  sampler once
- `crates/rrouter-store/src/storage_stats.rs` — `Store::storage_stats`, `StorageStats`,
  `TableStat`, re-exported from the crate root beside `export`

## If per-process attribution is ever needed

The sampler reports what the cgroup says, which in Kubernetes is the container — pods with
several processes in one cgroup would be blended. Splitting by process would need
`/proc/<pid>` walks and pid lifecycles; the endpoint's shape (`scope`, per-replica) leaves
room for a `processes` array without breaking the existing fields.
