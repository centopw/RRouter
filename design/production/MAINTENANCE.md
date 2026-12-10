# Maintenance plan

Companion to [RISK-REGISTER.md](RISK-REGISTER.md). This page says who does what, how often, and
with which command, so maintenance is a schedule rather than an intention. Every command named
here exists in the tree at `v0.41.0`; the verification gate is `scripts/verify.sh`.

## 1. Release cadence and gate

| Class | Cadence | Trigger | Gate |
|---|---|---|---|
| Patch | as needed, target ≤ 2 weeks | security fix, provider break, regression | `scripts/verify.sh --quick` + targeted test; full gate if the change touches the request path |
| Minor | monthly | planned round slice complete | `scripts/verify.sh` (fmt, clippy, tests, release build, UI, surface map, live smokes) |
| Major | only with an ADR | breaking config/schema/protocol change | full gate + upgrade test from the previous minor + restore drill |

- Version source: `Cargo.toml` is authoritative. `scripts/release.py` derives the bump from
  Conventional Commits since the last tag (`--patch|--minor|--major|--breaking`), updates every
  derived carrier (Cargo.lock, Helm appVersion, README, roadmap, Helm guide) together, and
  `--check` is the CI gate for carriers and CHANGELOG notes.
- Publish: `scripts/release.py --publish` runs `scripts/verify.sh` unless `--no-verify`, then
  commits, tags and pushes. Tag builds (`.github/workflows/release.yml`) reuse CI artifacts, write
  the release body once from `CHANGELOG.md`, and attach per-artifact SBOMs and provenance.
- CI on every push/PR: `lint` (version carriers, surface map, no-comments), `clippy`, `test`
  (unit + integration + live e2e with a mock upstream, dashboard workflows, free-mode smoke, OAuth
  smoke with a mock identity provider, backup/restore drill), `audit` (`cargo audit`), `image`
  (build, smoke, push by digest).
- No release without: green CI, a CHANGELOG entry in user terms, an ADR for every non-obvious
  decision, and a note on which risks in the register changed state.

## 2. Dependency and advisory updates

- `.github/dependabot.yml` updates cargo and the dashboard weekly, grouped by ecosystem, with
  majors ignored on purpose: a grouped major bump is a migration, not a chore.
- `cargo audit` runs in CI (`ci.yml:149-150`) and is advisory-only for the image: a dependency
  advisory does not block an unrelated commit, but the red check must be triaged within the SLAs
  below.
- Every dependency change passes the same gate. A dependency that touches the request path
  (axum, hyper, reqwest, rusqlite, tokio, the translate crates) needs the full gate plus one soak
  run; a dashboard-only dependency needs the UI workflow.
- Missing today, add in round 1: `cargo deny` (licences, bans, sources) and `npm audit` in the
  UI workflow, plus signature verification (not just `.sha256`) in the self-updater.

Advisory SLAs:

| Severity | Triage | Fix |
|---|---|---|
| Critical (RCE, auth bypass, credential leak in a reachable path) | same day | patch release within 72 h, or a documented mitigation |
| High | 3 days | next patch release |
| Medium | 2 weeks | next minor |
| Low | next release train | opportunistic |

## 3. Provider catalog and wire drift

- Catalog: `models.dev` (`crates/rrouter-gateway/src/models_registry.rs`, `MODELS_DEV_URL`) is
  synced daily; `rrouter_model_sync_last_success_timestamp_seconds`,
  `rrouter_model_sync_failures_total` and `rrouter_model_sync_models` are the health signals.
  A sync failure is an alert, not a log line: stale prices silently break budgets.
- Deprecation: `rrouter_router::catalog::is_retired` plus the per-row `deprecated` flag mark
  retired models. A newly retired model that an alias or combo still references is a release
  blocker for that release's notes.
- Wire contracts: each supported provider/dialect pair needs recorded golden transcripts
  (success, stream, truncation, error envelope, tool call) replayed in CI. A provider whose
  contract test is missing is marked community/best-effort in the support tiers (see RISK-REGISTER
  D-3) and cannot be a combo's first candidate by default.
- Probes: connectivity probes plus `rrouter_attempts_total` by provider/status are the early
  warning. A provider above a 5% parse/translation error rate over an hour is opened as an issue
  and demoted in planning until the contract test is updated.
- Subscription OAuth: re-check each provider's terms quarterly; a terms change disables the
  provider by config, not by a release. Record the outcome in the ADR that lists supported
  providers.

## 4. Schema migration policy

- Forward-only. `crates/rrouter-store/src/migrations.rs` holds `SCHEMA_VERSION` and the ordered
  `MIGRATIONS` array; each entry runs in a transaction and bumps `PRAGMA user_version`. A database
  newer than the binary is refused with an explicit message (`migrations.rs` `migrate`), never
  silently downgraded.
- Expand/contract only:
  1. **Expand**: add tables/columns with defaults, backfill in a data migration (see
     `V50 data_migrations` for the pattern), keep old readers working.
  2. **Migrate**: switch writers and readers in the same release, gated by tests that upgrade
     from at least two previous versions.
  3. **Contract**: drop the old shape no earlier than two minor releases later.
- No destructive migration in the same release as a breaking feature. A migration that changes
  meaning (not shape) needs a data migration row plus a rollback note.
- Pre-upgrade: `rrouter admin backup <file>` (refuses an existing path, `VACUUM INTO`,
  `store.rs:4764-4790`) is mandatory and documented as a precondition. The upgrade runbook is
  backup → stop → replace binary → start → verify `/ready` + one request + row counts.
- Rollback is restore, not a downgrade. Keep the previous binary and the pre-upgrade backup
  until the new version has served a full working day.

## 5. Backup, restore and data hygiene

- Backup: `rrouter admin backup <file>` on a schedule (daily recommended) to an off-host target;
  store age and outcome as a metric; a backup older than 48 h is an alert.
- Restore drill: quarterly on a production-sized copy, using
  `scripts/backup_restore_smoke.py` as the small-DB baseline and a manual large-DB procedure.
  Acceptance: `/ready` green, row counts match the backup manifest, one `/v1` request succeeds,
  usage rows resume.
- Integrity: `PRAGMA integrity_check` on startup and in the backup job; disk-space preflight
  before backup and before migration.
- Retention: usage/attempts/captures/audit windows are settings (`state.rs`
  `retention_sweep`, chunked deletes in `store.rs` `prune_chunked`). Review the windows each
  release against the DB growth trend; cache rows are independently bounded.
- Secrets: `master.key` and the database are backed up separately, and the key never into the
  same bucket. Master-key rotation is unsupported today (`config.rs:501-504`); if the key is
  suspected compromised, the runbook is: rotate every provider credential, issue new API keys,
  destroy the old key file and DB copies.

## 6. Upgrade and rollback

| Step | Command / check |
|---|---|
| Preflight | read CHANGELOG for behaviour changes; `rrouter --check-config`; confirm disk ≥ 3× DB size; backup |
| Upgrade | replace binary (or use the in-product updater after S-5 is fixed); start |
| Verify | `/health`, `/ready`, one streamed and one non-streamed `/v1` request, usage row present, breaker state sane, no new startup warnings |
| Rollback | stop, restore the pre-upgrade backup, start the previous binary; confirm `user_version` matches that binary |
| Post | watch error rate, p99, 503s and DB write latency for one hour; update the register if a risk materialised |

Self-update caveat: the updater verifies the release checksum but not a signature
(`updates.rs:748-812`), so managed deployments should upgrade from a verified artifact until S-5
is closed.

## 7. Security maintenance

- Admin token: rotate quarterly and after any staff change; rotation is a config reload
  (`admin_token` is reloadable, `docs/CONFIG.md` §reload classes).
- API keys: per-key expiry and budgets are enforced; audit keys with no expiry each quarter.
- Sessions: revoke-others on demand; review device metadata for unexpected IPs.
- Audit trail: export and retain per policy; admin mutations are recorded (`audit.rs`).
- Credentials: provider secrets are AES-256-GCM at rest with a 0600 key file; verify permissions
  after every restore and on every host.
- Disclosure: keep the security policy current; triage reports on the advisory SLAs above.
- Quarterly: review accepted risks A-1…A-6, the SSRF policy (S-3/S-8), and whether any team-admin
  path can create connections with a custom base URL (open question 1 in the register).

## 8. Observability and capacity review

- Monthly: read the Grafana dashboard (`deploy/`) against the alerts; close any signal with no
  owner. Ship alert rules for error rate, p99, breaker open, usage-row deficit, backup age and
  model-sync age (RISK-REGISTER O-8).
- Per release: run the soak (`scripts/soak.sh` once r1-chaos lands; nightly in CI, 24 h before a
  release) and record RSS, task count, FD count, `sum(usage rows) == requests sent`, budget spend
  vs recorded tokens, and health p99 during prune/backup.
- Quarterly: publish/refresh the capacity envelope (single-node streams and requests/s) so
  operators size hosts and know the blast radius (RISK-REGISTER O-4).

## 9. Documentation and surfaces

- `scripts/surface-map.py` is generated from the route → page → component → hook → endpoint
  chain; `--check` runs in CI. Never hand-edit `docs/SURFACES.md`.
- Every user-visible change updates: CHANGELOG (user terms), the affected docs page, the surface
  map (regenerated), and screenshots the surface map lists.
- ADRs: one per non-obvious decision, numbered, in `docs/decisions/`, never edited after the
  decision is superseded — write a new one.
- No comments in Rust or dashboard TypeScript (`scripts/no-comments.py --check`); rationale goes
  to an ADR.

## 10. Calendar

| When | What | Owner |
|---|---|---|
| every push/PR | CI gate; advisory triage if red | any contributor |
| weekly | dependabot PRs reviewed and merged (majors planned) | maintainer |
| weekly | provider error-rate and sync-health review | maintainer |
| monthly | minor release; observability and capacity review | maintainer |
| quarterly | restore drill, accepted-risk review, OAuth terms review, token/key audit, capacity envelope | maintainer + ops |
| per release | full gate, soak, risk-register state update, CHANGELOG | release owner |
| per provider change | golden transcript + contract test before re-enabling as a first candidate | provider owner |
