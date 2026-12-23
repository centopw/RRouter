# 0115 — Going back a version: the database records the oldest binary it accepts

- **Status:** Accepted
- **Date:** 2026-12-23
- **Deciders:** maintainers
- **Supersedes:** nothing

## Context

An upgrade used to require a backup for one reason only: a build refuses any database whose
schema is newer than its own, so the previous release could not start after the new one had
migrated. Every upgrade therefore carried a backup, a restore drill and a window in which a
rollback costs the rows written since.

Most schema changes do not need that. Adding a table, a nullable column or an index leaves an
older build able to read and write everything it knows about. Only a change that removes or
repurposes what older code reads — dropping or renaming a table or column, changing a type,
adding `NOT NULL` without a default — actually forces the old binary away.

## Decision

1. **The database records compatibility, not just its version.** A build with
   `SCHEMA_VERSION` also has `OLDEST_COMPATIBLE_SCHEMA`: the oldest `SCHEMA_VERSION` whose
   binary can still use a database at `SCHEMA_VERSION`. It is stored in the database as
   `oldest_compatible` (Postgres: a nullable column on `schema_version`; SQLite: a one-row
   `schema_compat` table created if missing), never lowered: opening a database writes the
   larger of the stored value and the build's constant.
2. **A newer database opens when the record says this build is covered.** With a version
   above `SCHEMA_VERSION`, the build opens the database read-write and changes neither the
   schema, nor the version, nor the record, and logs one warning naming both versions. A
   missing record or one above `SCHEMA_VERSION` refuses, and the message says which it is.
   `admin migrate-to-postgres` still refuses a newer source or target whatever the record
   says, because it copies only the columns that build knows.
3. **The record is committed no later than the version bump.** It is written inside the same
   transaction as each migration and its `PRAGMA user_version`/`schema_version` update, and
   once more for a database already at the current version, so a crash cannot leave a raised
   version beside a record that promises more than it should.
4. **Add first, remove a release later.** A column or table that is going away is first left
   unused by the release that stops writing it; it is dropped no earlier than the following
   release, and that drop is a breaking change for older binaries unless it happens after
   the natural floor moved past it.
5. **New columns are nullable or carry a default.** That is what lets an older build keep
   writing rows a newer one reads. New code must cope with rows an older version wrote after
   a rollback: a finished backfill (the v50 ledger) does not run again, so code reads the
   old shape of a row as well as the new one.
6. **`OLDEST_COMPATIBLE_SCHEMA` moves only for a real break.** Raising it is the release
   note's "take a backup first"; anything else keeps the previous value. A unit test walks
   every migration above the floor in both backends and allows only known safe forms — `CREATE
   TABLE`, `CREATE INDEX`, `INSERT`, `UPDATE`, and `ALTER TABLE` additions that are nullable
   or defaulted — so any other statement fails it and the constant cannot drift behind the
   migrations.

## Consequences

- Going back a version is starting the previous binary. A backup stays worth taking, but it
  is needed only when the release notes say so or when this build refused the database.
- A downgrade can write rows in the older shape; the newer build's next start must read
  them, which is why backfills are ledgers and readers stay lenient.
- A build that knows a change is breaking says so once, in the release notes, and the refusal
  message names both versions and the way back instead of asking for a backup by default.
- The move refuses a newer source or target, and it reads the source version inside its
  snapshot and holds the Postgres migration lock across the copy, so an upgrade starting
  beside it cannot make it copy a schema it does not know.
- Versions up to 0.52.0 keep the old rule and cannot use this: their binaries refuse any
  newer schema.

## Where in the code

- `crates/rrouter-store/src/migrations/mod.rs` — `SCHEMA_VERSION`,
  `OLDEST_COMPATIBLE_SCHEMA`, the additive-only check over later migrations
- `crates/rrouter-store/src/migrations/sqlite.rs`, `postgres.rs` — the record, the open path
  for a newer database, the migrations themselves
- `crates/rrouter-store/src/export.rs` — the move refuses a newer source or target, reads the
  source version inside its snapshot and holds the Postgres migration lock across the copy
- `crates/rrouter-gateway/src/main.rs` — `store_open_error` names both versions and the ways
  back
