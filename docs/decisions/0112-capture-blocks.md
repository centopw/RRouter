# 0112 — Captured bodies are stored as shared, compressed 4 KiB blocks

- **Status:** Accepted
- **Date:** 2026-12-23
- **Deciders:** maintainers

## Context

`request_captures` keeps what the gateway sent upstream and what came back, cut at 64 KiB
(`CAPTURE_CAP`) per body. A measured production install held **64,246 captures in 2.2 GB**, of
which **1.9 GB was body text** — with each body capped at 64 KiB, that is an average near the
cap, so the table is dominated by bodies.

The bodies repeat. An agent resends its system prompt, its tool definitions and most of its
history on every call, so consecutive captures differ in a few hundred bytes at the end and are
identical for tens of kilobytes in front. Two consequences:

- Compressing each body on its own gains only about **40%** over what Postgres already does with
  TOAST — the repetition is across rows, not inside one.
- Splitting a body into **4 KiB blocks**, storing each distinct block once and compressing it
  measured **24x to 68x** over the plain size on samples of 60 neighbouring captures, and
  **31 MB to 2.5 MB on 500 captures before compression**. Those are samples from real traffic.
  The comparable figure this branch measures on a database is **9x** — 200 captures of 64 KiB
  sharing a 56 KiB start on Postgres 17.6, after `VACUUM FULL`, printed by
  `capture_block_storage_is_smaller_on_postgres` — and it is **synthetic: not a production
  forecast**. Postgres already compresses a plain body with TOAST, so the gain there is the
  sharing alone.

The job is therefore to deduplicate across captures while keeping every read exact, keeping old
rows readable, keeping a failed capture from failing a request, and keeping a rollback to the
previous binary survivable.

## Decision

1. **One block table, keyed by content.** `capture_blocks(hash BYTEA PRIMARY KEY, bytes BYTEA)`
   on Postgres and `BLOB`/`BLOB` on SQLite. `hash` is the first **16 bytes** of the SHA-256 of
   the raw block, `bytes` is that block deflated with `flate2`. Sixteen bytes is the size that
   pays for itself twice over: a reference costs 16 bytes instead of 64 in hex, and the birthday
   bound for a collision over 10 million stored blocks is about
   $5\cdot10^{13}/2^{129}\approx1.5\cdot10^{-25}$ — a collision would need two different
   4096-byte blocks with the same prefix, and the read path verifies the key it was given
   against the block it fetched, so a collision can only ever merge two blocks that are already
   identical in practice. The table carries no timestamp: whether a block is still wanted is
   decided by the reference lists of the captures that exist, never by an age.
2. **Bodies are cut at 4096 bytes, on bytes and not characters.** `request_body`,
   `response_body` and `request_anatomy` are each split into 4096-byte blocks, and the capture
   row stores an ordered list of block keys in a `BLOB`/`BYTEA` column
   (`request_body_blocks`, `response_body_blocks`, `request_anatomy_blocks`): the keys
   concatenated, 16 bytes each, no separator, so a list of *n* blocks is exactly `16n` bytes —
   256 bytes for a 64 KiB body, against 1024 in hex — and a list that is not a multiple of 16,
   or larger than 64 KiB, is rejected as corrupt. Blocks may straddle a UTF-8 character; the
   reader concatenates bytes before decoding, so text comes back byte-identical.
3. **A body shorter than one block is stored as text, inline.** Below 4096 bytes a block
   reference (16 bytes) plus a block row costs more than the text it replaces once the row
   overhead is counted, and old binaries can still read it. A short body therefore never grows,
   and its block column is the empty string, which means "checked, stored inline".
4. **Writes are one transaction, multi-row, and never fail a request.** `record_capture_request`
   and `record_capture_response` take the capture advisory locks (decision 8), upsert every
   distinct block of the body in one multi-row `INSERT … ON CONFLICT(hash) DO NOTHING`, then
   write the capture row, in a single transaction. Duplicate blocks inside one body are
   collapsed before the insert because Postgres refuses to touch the same `ON CONFLICT` row
   twice in one statement; the deduplicated keys are sorted, so two writers that share blocks
   insert them in the same order. The caller already logs and swallows a capture error; that is
   unchanged.
5. **A capture is read from one snapshot.** `capture_by_request` reads the row and then its
   blocks, so both statements run in one transaction: plain `BEGIN` on SQLite,
   `BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY` on Postgres. Without it a delete and the
   daily sweep landing between the two statements turn a readable capture into a false
   `block is missing`. The read goes through the store's write path on both backends: SQLite's
   read-pool connections are opened read-only and refuse a transaction, and keeping one path
   keeps the two backends' behaviour identical. The endpoint is an operator view, not proxy
   traffic. Each block's SHA-256 is checked against its key before decoding: a missing block
   reports `capture block <hash> is missing`, a corrupt one `capture block <hash> is corrupt` or
   `does not match its key`, a bad list `capture block list is corrupt`. It never returns wrong
   text and never falls back silently. A row with empty or NULL block columns — every row
   written before this change — is read from the text columns exactly as before.
6. **Cleanup is one reachability sweep, and it is the only block deleter.**
   `capture_sweep(cutoff)` runs once per daily clean-up and also when captures are kept for
   ever. As its **first statement** it takes the exclusive capture advisory lock
   (decision 8), which waits for every capture-writing transaction in flight and holds off the
   ones that arrive; then, in that one transaction, it deletes the capture rows older than
   `cutoff` when retention sets one, pages through every surviving capture's three block lists
   and collects the keys they mention, pages through `capture_blocks` in hash order, and deletes
   every block no capture mentions, in chunks, under the same lock, before committing. The row
   prune and the block delete are one transaction because a writer that commits between them —
   a conversion writes rows with the capture's own old `ts` — must never be able to leave a row
   whose blocks the sweep then deletes. There is no queue of candidates, no claim, no grace
   period and no `seen` column: what the sweep sees is final because no capture write can run
   beside it, and SQLite has one writer already, so the same steps are simply one write
   transaction there. The cost is one pass over the reference columns (about 50 MB at the
   64k-capture install — 256 bytes per 64 KiB body) plus the blocks themselves, once a day;
   memory is the referenced-key set, 16 bytes per key plus table overhead — measured at about
   63 MB for a million distinct blocks (see Measurement).
   **Capture writes are bounded while the sweep runs.** The gateway spawns one capture write
   per request and one per response (`crates/rrouter-gateway/src/proxy/capture.rs`), so without
   a gate a sweep could leave sixteen tasks holding every pooled connection while they wait for
   the lock, and real requests would wait for a connection. `record_capture_request` and
   `record_capture_response` therefore take one of two permits from a semaphore in the store
   *before* they take a connection (no setting; `CAPTURE_WRITE_PERMITS`); a task that waits
   holds only its text, nothing is dropped, and the writes resume in arrival order. Delete and
   the one-row converter already hold one connection each for one where clause.
7. **Existing plain rows are converted in the background.** A leader-only loop started with the
   retention job converts up to 25 rows per batch with a 250 ms pause, selecting only rows whose
   block columns are still NULL **and whose `ts` is at least an hour old**, so a capture still
   waiting for its response is left alone. It marks absent bodies with an empty string, never
   NULL, so the selection terminates. One row is one transaction: it takes the capture locks,
   **reads the row again after it holds them**, encodes the halves, upserts the blocks, and only
   then updates the row — `CASE WHEN <that column>_blocks IS NULL` per half, so a response or
   request half recorded before the locks were granted is kept rather than overwritten, and
   `WHERE request_id = ? AND updated_at = ?` with the value it read, so a row deleted or
   rewritten after the read matches nothing. Zero rows affected: the transaction is rolled back,
   blocks included, and the row is left alone — nothing is stored for a row that is gone. The
   batch walks forward with a `request_id` cursor, fetches at most the rows it still needs
   (`LIMIT limit - converted`), and stops after eight misses, so a failing row can neither make
   a call return more rows than its batch size nor hold the writer while scanning the table.
   A row that fails (a transient lock, a body that cannot be encoded, a database that refuses
   the update) is logged once and then marked processed by a second statement that only fills
   the *still-NULL* block columns with an empty list (`COALESCE(<column>_blocks, X'')`); it
   never mentions the text columns, so it cannot overwrite a body or a half that is already
   blocked, and the row keeps reading from its text. The mark costs that row its deduplication
   but keeps the selection finite; if even that update is refused, the row counts as a miss.
   Blocks it stores carry no timestamp; whether they survive is decided by whether the capture
   row does. It does not run at start-up and never touches a request.
   At 25 rows a batch with a 250 ms pause, a 64,000-capture store takes about **25 minutes** on
   Postgres 17.6: 2,000 rows of 64 KiB converted in 26 s in a release build (13 ms a row), which
   projects to 640 s of pauses plus 835 s of work. A debug build of the same test measured
   37 ms a row, about 50 minutes in total.
8. **One advisory lock key orders every capture writer against the sweep.** On Postgres the key
   is a constant distinct from `MIGRATION_LOCK_KEY`. Transactions take, in this order:
   - `pg_advisory_xact_lock_shared(KEY)` — every transaction that writes or deletes a capture
     row: a live request, a late response, one conversion row, `delete_usage`, and the chunked
     capture prune;
   - `pg_advisory_xact_lock(hash(request_id))` — every transaction that touches one capture, so
     two operations on the same request id run one after another. The key lives in its own range
     (`2^48 + (first 48 bits of SHA-256)`), which cannot meet `KEY`; a collision between two ids
     only serializes two unrelated captures and is astronomically rare at 2^48;
   - its blocks, in sorted order (`INSERT … VALUES` sorted, so two writers lock block rows in
     the same order);
   - the capture row.

   `capture_by_request` takes no advisory lock: it only reads, and its snapshot (decision 5)
   already keeps it consistent. SQLite has one writer, so every one of these steps is the same
   code with no lock statement.

   **The sweep** takes `pg_advisory_xact_lock(KEY)` as its first statement. That excludes every
   shared holder — so no capture writer can be mid-transaction while it decides — and it holds
   off writers until it commits. That is what makes a reachability scan exact without a queue.

   **Why no cycle.** Every transaction takes the classes in the same increasing order: KEY,
   per-id, blocks, row; a transaction may skip classes, never go back. Retention's capture prune
   takes KEY then capture rows, the sweep takes KEY then blocks, and neither takes the other's
   second class, so neither can be the "wants" end of a cycle against a writer that holds blocks
   and wants one row. Two writers of the same request id cannot overlap at all (per-id lock
   before their first write), so a delete of that capture and a late response for it run one
   after the other: whichever is second sees the other's committed row — the late response
   either recreates the row after the delete (with its own response and no request list) or the
   delete removes the row the response had just written, and the sweep later frees the blocks
   that no longer have a reference, because the delete's transaction removed the only mention of
   them. Two writers of *different* request ids that share blocks take those block rows in hash
   order and never want each other's capture row, so they serialize instead of cycling. The
   global sweep never waits on a row another writer holds: it waits only for all shared holders
   to commit, before it takes anything else.
9. **Export covers the blocks.** `capture_blocks` and `request_captures` (which now lists
   `request_anatomy`, dropped by that migration until now, and the three block columns, as
   `BLOB` → `BYTEA`) are the SQLite → Postgres table list entries. `scripts/backup.sh` copies
   the whole SQLite file. The export must run against a database no replica serves (it is a CLI
   step today): it copies blocks before rows, in separate transactions, so a capture committed
   between the two copies would arrive pointing at blocks that were never copied.
10. **The change is additive.** New columns are nullable, old columns are kept and still hold
    short bodies, and no old row is rewritten by the migration (conversion is separate and
    reversible in behaviour because the text is only blanked after its blocks are stored).

## Rollback

The schema version is **63**. Both backends refuse to start when the stored version is newer
than the binary supports (`Store("database schema version 63 is newer than this build
supports (62); upgrade rrouter"`), and v0.50.0 carries that same guard — the comparison is
identical in `migrations/sqlite.rs` and `migrations/postgres.rs` at that tag, so a 0.50.0
binary on a 63 schema exits instead of writing to it. V63 was never released, so it carries
the final shape: `capture_blocks(hash, bytes)` and the three block columns, nothing else.

Rolling back therefore means restoring a backup, or lowering the marker to 62
(`PRAGMA user_version = 62` on the SQLite file, `UPDATE schema_version SET version = 62 WHERE id = 1`
on Postgres) and starting 0.50.0, which ignores the new table and columns. Captures written
after the upgrade then read as **empty bodies** under the old binary, because their text columns
are blank and the old code does not know about blocks; nothing else regresses, and retention
removes those rows on schedule.

## Consequences

- **Positive:** the repeated prefix of an agent's traffic is stored once. Measured on this
  branch: 200 captures of ~64 KiB share 215 blocks serving 3,200 references and store in
  **79,136 bytes against 12,915,890 plain bytes — 163x** (SQLite, block table plus reference
  lists); a whole SQLite file with 100 such captures costs **65,536 bytes of captures, blocks
  and indexes against 6,561,792 bytes plain — 100x**.
- **The Postgres number is smaller and depends on how much of a body is shared.** With 200
  captures of 64 KiB whose first 56 KiB are identical and whose text is deliberately hard to
  compress, Postgres 17.6 after `VACUUM FULL` on both sides stores **1,400,832 bytes against
  13,721,600 — 9x**. That is the comparable **synthetic** measurement, and it is not a
  production forecast; the 24x–68x sample that motivated this work came from real captures
  (about 90% shared, and JSON that compresses), and the 2.2 GB install shrinking to roughly a
  tenth is an estimate nobody has run. Reads stay one query for the row plus one `IN` query for
  its blocks, and identical bodies reuse blocks across request, response and anatomy (a
  repeated 4 KiB block inside one body is stored once and referenced twice).
- **Negative:** a capture is no longer a self-contained row: a dump of `request_captures` alone
  is not enough to read a body, and the daily sweep reads every capture's reference lists once.
- **Negative:** the exclusive sweep lock blocks every capture write for as long as the sweep
  runs — measured at 1.3 s (SQLite) and 2.4 s (Postgres) for 64,000 captures over a million
  distinct blocks (see Measurement). Writes are bounded to two in flight while it runs
  (decision 6), so the rest wait holding only their text and no pooled connection is taken
  from a real request.
- **Known ceiling:** a usage row deleted *while its response is still streaming* can be
  re-created a moment later by the response half. `record_capture_response` is an upsert, so it
  writes a row with that response and no request list, and with captures kept for ever nothing
  prunes it. 0.50.0 behaves the same way (its response write is the same upsert), and this
  change does not add a table of deleted request ids to close it. The capture-write gate
  lengthens the window by however long the response task waits for a permit: at most one
  sweep (measured 1.3 s on SQLite, 2.4 s on Postgres at 64,000 captures) plus the one capture
  write ahead of it in the queue.
- **Negative:** blocks are compressed individually, so deflate cannot use a window larger than
  4 KiB; the saving comes from deduplication, not from a better ratio.

## Measurement

Measured once on this machine (macOS, the store crate's test profile, Postgres 17.6 in a local
container) with a throwaway fixture rather than a test: 64,000 captures of 16 block references
each over **1,024,000 distinct blocks** — the worst case for the referenced-key set.

- SQLite: **1,314 ms**, peak RSS 95,056 KiB (8,240 KiB at start, 33,392 KiB after the fixture).
- Postgres: **2,456 ms**, peak RSS 90,736 KiB.

Run-to-run variation on this machine is a few percent; the point is the order of magnitude:
about 1.3 s and 2.5 s at a million blocks, and under 100 MB of resident memory.

Both are single-threaded sweeps over the whole table held in one transaction. Postgres is above
two seconds at this shape; the cost is the 1,024,000-block scan, not the references, and the
earlier fixture with 4,096 blocks ran in 570 ms. The split, if it is needed, is by hash range:
scan the references once per range and take the exclusive lock per range, accepting that a
range's decision is only as fresh as its own lock. Memory is 63 MB over the fixture for the set
of a million 16-byte keys, far under the 1 GiB the process is allowed.

Capture writes are off the request path: `crates/rrouter-gateway/src/proxy/capture.rs` spawns
`record_capture_request` (line 92) and the response flush (line 147) on the runtime, and their
errors are logged and swallowed. While the sweep runs, at most two capture writes hold a pooled
connection waiting for the lock (decision 6); the others wait on the store's semaphore holding
only their text, so key checks, routing and usage writes keep their connections. That is what
`capture_writes_do_not_starve_the_pool_behind_the_sweep_on_postgres` asserts: with a pool of
four and a raw connection holding the exclusive lock, ten capture writes are started, a kv
setting read must finish, and all ten captures must exist after the lock is released; without
the semaphore the read times out after two seconds.

The lock tests recognise a waiter by the advisory key in `pg_locks`, counted only for the
current database (`pg_locks.database = (SELECT oid FROM pg_database WHERE datname =
current_database())`), because `pg_locks` covers the whole server and the tests run side by side
with the same key. Each wait is a bounded number of `pg_locks` queries — every turn is a round
trip — with no sleep and no clock, so a busy machine slows the turns rather than failing or
passing a test on a timing.

## Where in the code

- `crates/rrouter-store/src/store/captures/blocks.rs` — the private `blocks` submodule:
  `Blocked::encode`, `upsert_blocks`, `resolve_texts`, `reference_hash`, `prune_capture_rows`,
  `read_references`, `delete_unreachable` (`Store::capture_sweep`), `convert_row`,
  `mark_processed` (`Store::convert_capture_blocks`)
- `crates/rrouter-store/src/store/captures/mod.rs` — `record_capture_request`,
  `record_capture_response`, `capture_by_request`
- `crates/rrouter-store/src/store/mod.rs` — the advisory-lock vocabulary (`CAPTURE_LOCK`,
  `lock_captures_shared`, `lock_captures_exclusive`, `lock_request`), the capture-write
  semaphore and `capture_write_permit`, and the `storage_stats` dispatch
- `crates/rrouter-store/src/store/usage.rs` — `delete_usage` takes the locks and deletes the
  capture row; the sweep frees its blocks
- `crates/rrouter-store/src/backend/storage_stats.rs` — the SQLite and Postgres size readings
  behind `Store::storage_stats`
- `crates/rrouter-store/src/migrations/sqlite.rs`, `migrations/postgres.rs` — V63 (the tables
  and columns)
- `crates/rrouter-gateway/src/maintenance.rs` — `spawn_capture_conversion`, the capture sweep in
  `retention_sweep`
- `crates/rrouter-store/src/export.rs` — `TABLES`
