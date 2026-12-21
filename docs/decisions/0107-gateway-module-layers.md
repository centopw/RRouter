# 0107 — Gateway module layers: dependencies point one way

- **Status:** Proposed
- **Date:** 2026-12-21
- **Deciders:** maintainers
- **Supersedes:** the implicit "everything may know `AppState`" arrangement in `crates/rrouter-gateway`

## Context

`rrouter_gateway` is the crate that turns an HTTP request into a routed provider call: it
authenticates the caller, admits it against rate and budget limits, picks a provider and
account, streams the answer, records usage and events, and serves the dashboard's `/api`
surface. That is a stack of concerns, and the crate has no statement of which concern sits
above which. `deslop-please rrouter_gateway` finds the consequence:

- **`module-cycle`:** 17 modules use each other in a circle — `combo_meta`,
  `context_analytics`, `doctor`, `free_mode`, `guardrail`, `metrics`, `models_registry`,
  `probe`, `provider_catalog`, `provider_usage`, `proxy`, `redis_coord`, `routes`,
  `settings`, `state`, `updates`, `webhooks` (62 ties at the linter's granularity).
- **`tangle`:** `settings::{open, read_blob, retention, settings_path}`,
  `state::AppState` and `routes::auth::current_user` know each other in a circle across
  three modules.

There are four causes, and none of them is fixed by moving a `use`:

1. **`AppState` is both the data graph and the service locator.** Every service takes
   `&AppState` (or `Arc<AppState>`), and `AppState` itself calls services: it nudges the
   liveness probe on reload (`state.rs:619`), reads retention policy (`state.rs:363`),
   takes the body ceiling from `proxy` (`state.rs:525`), decides playground-key
   admissibility through `routes::auth::current_user` (`state.rs:800`), and reports guardrail
   blocks into `metrics` (`state.rs:1348`). Each of those edges has a reverse edge from the
   service that holds `&AppState`, so the graph is a circle around the root.
2. **Types live where they were first needed, not where the concept belongs.** Rate-window
   values (`Cap`, `WindowSnapshot`) sit in `state` and `redis_coord` imports them; model
   pricing/capability values (`Cost`, `Capabilities`, `ModelItem`, `ReasoningSupport`,
   `FetchedModel`) sit in `models_registry` and `combo_meta`/`free_mode`/`routes::models`
   import them; guardrail bounds (`MIN_TIMEOUT_MS`, `MAX_URL_CHARS`, `Mode`) sit in
   `guardrail` and `settings` imports them to validate its own keys.
3. **Helpers are used as shared modules, and are still copied rather than shared.** The
   route-tree parsing helpers (`str_field`, `query_param`, `percent_decode`) have a home in
   `routes::mod` since `e8b4409`, and one copy never got removed: `routes/webhooks.rs:36`
   defines its own `str_field` because importing a sibling was worse than duplicating it.
   `session_id_of` lives in `proxy` and `context_analytics` imports it; `endpoint_for` and
   `opencode_session` live in `proxy` and are imported by `free_mode`, `probe` and
   `routes`; the model-list protocol (`models_url`, `parse_models`, `can_list`,
   `MAX_FETCHED_IDS`) lives in `models_registry` and is imported by `free_mode` and
   `routes::{models, connections}`.
4. **Handlers and pipeline entry points are used as modules.** `metrics::scrape` is an axum
   handler inside the counter sink (`metrics.rs:279`), so the sink imports `AppState`.
   `models_registry` calls `routes::models::refresh_upstream_all`
   (`models_registry.rs:1346`) and `doctor` calls `routes::evals::gateway_chat`,
   `routes::evals::response_text` and `routes::usage::context_waste_body`
   (`doctor.rs:1029,1041,782`), so domain services call the HTTP surface.

`e8b4409` already closed the route-internal cycle: request parsing moved to `routes::mod`,
the servable-model universe and the preset/combo pruning moved to `routes/provider_refs.rs`
(and connection removal calls `prune_provider_refs` directly), and the connection team-scope
check joined the other scope rules in `routes/teams.rs`. The two cycle findings that remain
are the 17-module one and the settings tangle; this ADR keeps the routes tree out of scope
except for the one duplicate above and the two route-loading helpers named below.

### Every tie among the 17 modules

The table below is the complete directed dependency list among the 17 modules, derived from
every `use crate::…` item and every inline `crate::…` path in production code (items after a
module's last `#[cfg(test)]` are excluded; `routes` folds the whole `routes` tree; `self`
means the module path itself was imported for qualification). `deslop-please` reports 62
ties because it counts resolved item sites; this table groups the items per module pair
(57 pairs, 203 items).

```text
combo_meta -> models_registry : Capabilities, ModelItem, self
combo_meta -> provider_catalog : default_code
combo_meta -> state : AppState, self
context_analytics -> proxy : session_id_of
context_analytics -> state : AppState, self
doctor -> routes : self
doctor -> settings : CapabilityDefault, self
doctor -> state : AppState, self
free_mode -> models_registry : FetchedModel, self
free_mode -> provider_catalog : ProviderCatalog, self
free_mode -> proxy : endpoint_for, opencode_session
free_mode -> state : AppState, self
guardrail -> metrics : ExternalOutcome, Stage, external_decision, self
metrics -> state : AppState, self
models_registry -> metrics : model_sync_error, model_sync_ok
models_registry -> routes : refresh_upstream_all
models_registry -> state : AppState, self
probe -> free_mode : retry_after_header_secs
probe -> proxy : endpoint_for, opencode_session
probe -> state : AppState
probe -> webhooks : enqueue_event
provider_catalog -> state : AppState
provider_usage -> state : AppState, self
proxy -> context_analytics : RawRecord, build_records, client_label, spawn_raw_record, spawn_record
proxy -> free_mode : anonymous_endpoint_for, daily_park_duration, effective_model_limits, ensure_rotation_seeded, fallback_enabled, free_cooldown_duration, is_chat_only_free_model, is_daily_exhaustion, is_free_usage_limit_error, is_public_catalog_free_model, learn_limit_from_error, retry_after_header_secs, retry_hint_from_body, vendored_free_rule, vendored_provider_daily_cap
proxy -> guardrail : Call, Config, Verdict, post, pre, self
proxy -> metrics : RedactStage::Input, RedactStage::Output, RedactStage::Stream, Stage, attempt_finished, cache_hit, cache_miss, caveman, guardrail_blocked, pii_redacted, request_finished, rtk, self
proxy -> models_registry : PublishedEfforts, cost_micros_cached, published_efforts_cached
proxy -> provider_usage : cached_hints
proxy -> settings : CapabilityDefault::Embeddings, capability_default, capture_bodies, caveman, caveman_level, context_analytics, context_mode, context_mode_level, external_guardrail, record_attempts, rtk
proxy -> state : AppState, BudgetHold, Caller, InternalCall, RateLimits, Slot, SlotGuard, WindowUsage, check_prompt, dialect_of, prompt_text, self
redis_coord -> state : Cap, WindowSnapshot, self
routes -> combo_meta : ComboMetadata, RegistrySnapshot, self
routes -> doctor : dismissal_hides, finding_fingerprint, self
routes -> free_mode : PatchModelRequest, PatchSettingsRequest, ProbeRequest, ValidationError, self
routes -> models_registry : Cost, SOURCE_CUSTOM, SOURCE_UPSTREAM, cost_micros_cached, is_probe_usable_row, model_cost_cached, self
routes -> probe : Detected, HARD_MAX_TOKENS, ProbeKind, ProbeRequest, ProbeResult, ProbeStatus::Error, detected, run_probe, self
routes -> provider_catalog : MAX_CODE_LEN, self
routes -> provider_usage : AccountUsage, cached, cached_hints, list
routes -> proxy : complete, endpoint_for, opencode_session, provider_policy, proxy, qoder_stream, self
routes -> settings : CapabilityDefault, CapabilityDefault::Rerank, CapabilityDefault::Search, capability_default, capture_bodies, context_analytics, context_mode, load, merge, record_audit, redact_secrets, self
routes -> state : AppState, BudgetHold, Caller, InternalCall, Slot, check_prompt, dialect_of, log_legacy_group_prefix_once, self
routes -> updates : apply, check, snapshot
routes -> webhooks : enqueue_audit, secret_configured
settings -> doctor : wake
settings -> guardrail : Config, DEFAULT_TIMEOUT_MS, MAX_SECRET_CHARS, MAX_TIMEOUT_MS, MAX_URL_CHARS, MIN_TIMEOUT_MS, Mode, self
settings -> state : AppState, self
state -> metrics : Stage::Input, guardrail_blocked
state -> probe : nudge_liveness_probe
state -> provider_catalog : ProviderCatalog
state -> proxy : max_body_bytes
state -> redis_coord : RedisCoord, RedisLockGuard, RedisSlotGuard
state -> routes : current_user
state -> settings : Retention, retention
updates -> settings : load, merge
updates -> state : AppState, self
webhooks -> redis_coord : RedisCoord
```

### Every tie inside `routes`

The same scan restricted to `routes/*.rs`, with `super::` resolved, after `e8b4409`. Items
owned by `routes::mod` itself (`admin_error`, `ok_json`, `body_json`, `str_field`,
`query_param`) are the route tree's own vocabulary and are not module ties; edges into
`routes::auth` (`actor`, `audit`, `current_user`) are already one-way and correct — `auth` is
the crate-level authentication module and `routes::auth` only adds handlers.

```text
batches -> native : Capability, Target, self
combos -> provider_refs : prune_combo_members
compression -> teams : scoped_teams
connections -> models : wait_initial_fetch
connections -> provider_refs : prune_provider_refs
connections -> teams : connection_in_scope, reader_teams
files -> native : Capability, Target, self
model_presets -> provider_refs : prune_preset_rows
models -> teams : connection_in_scope, reader_teams
oauth -> models : wait_initial_fetch
ollama -> models : list_models
probes -> evals : self
teams -> keys : rows_for_team
usage -> teams : scoped_teams
```

Fourteen edges remain. `teams` holds the team-scope rules (`reader_teams`, `scoped_teams`,
`connection_in_scope` at `routes/teams.rs:60,70,93`) and is read one-way by `models`,
`compression`, `usage` and `connections`; `keys::rows_for_team` (`routes/keys.rs:134`) is
read one-way by `teams`. The two edges that still point into a *handler* module are
`connections -> models : wait_initial_fetch` and `oauth -> models : wait_initial_fetch` plus
`ollama -> models : list_models`, and `probes -> evals` — those close by moving the item down
into the service that owns the data (see Decision 4).

### The settings tangle

```text
settings.rs:508  retention    uses read_blob
settings.rs:842  settings_path uses AppState::{self, config}
settings.rs:860  read_blob    uses AppState, store
settings.rs:880  write_blob   uses AppState, store
state.rs:363     retention_sweep uses settings::retention
state.rs:525     max_request_bytes uses proxy::max_body_bytes
state.rs:800     is_playground_request uses routes::auth::current_user
state.rs:619     apply_reload_with uses probe::nudge_liveness_probe
settings.rs:620  merge        uses doctor::wake
```

`settings` cannot take `&SettingsStore` while `state` is what supplies the data dir and the
KV store, and `state` cannot stop importing `settings`/`routes`/`probe`/`proxy` while it
performs work those modules own. One side has to give: the lower modules take the values they
need, and the work moves to the module that owns it.

## Decision

1. **The gateway has seven layers, and dependencies point down.** A module may import a
   module in a lower layer, or a peer in its own layer through a handle it was given at
   wiring, and never one above it.

   | Layer | Modules | Owns |
   |---|---|---|
   | L8 process | `main`, `lib`, `bin` | construction, task spawning, shutdown, the one place that wires crossings |
   | L7 HTTP surface | `routes` | axum handlers, request parsing (`routes::mod`), provider-reference pruning (`routes::provider_refs`), team scope for handlers (`routes::teams`) |
   | L6 orchestration | `doctor` | one Context Doctor run: assemble the context-waste report, prepare the input, call the pipeline's internal completion, parse the reply, record findings and dismissals. It is the one caller that drives the pipeline on its own initiative, so it sits above it |
   | L5 pipeline and its stages | `proxy`, `guardrail` | one chat/embed/rerank attempt: candidates, retries, streaming, capture, recording, the internal completion entry, the external guardrail call |
   | L4 services | `probe`, `updates`, `combo_meta`, `models_registry`, `context_analytics`, `provider_usage`, `free_mode`, `maintenance` | long-running domain work, the state machines behind it, the jobs that sweep, and the recorder that aggregates context snapshots for its callers |
   | L3 root | `state` | `AppState` (the wired data graph), `Caller`, admission (key/session identity checks, rate and budget counters) |
   | L2 runtime and policy | `auth`, `auth_cache`, `egress`, `settings`, `config`, `redis_coord`, `provider_catalog`, `webhooks`, `metrics`, `syslog`, `telemetry` | storage and coordination, policy values, the provider catalog, sinks, recorders |
   | L1 vocabulary | `error`, `headers`, `events`, `model_shapes`, `limits`, `guardrail::policy`, `semantic`, `redaction` | pure types and functions: no `AppState`, no I/O, no task spawning |

   **Before** — the observed graph: `state` is both the root and a client of the services
   that hold it, `settings` reaches up into `doctor`, `redis_coord` and `provider_catalog`
   reach up into `state`, and `context_analytics` and `free_mode` reach into `proxy` and
   `models_registry`. Every double-headed edge below is a linter cycle.

   ```mermaid
   flowchart TB
     routes["routes"]
     proxy["proxy"]
     doctor["doctor"]
     models_registry["models_registry"]
     free_mode["free_mode"]
     probe["probe"]
     provider_catalog["provider_catalog"]
     state["state · AppState"]
     settings["settings"]
     redis_coord["redis_coord"]
     context_analytics["context_analytics"]
     metrics["metrics"]
     guardrail["guardrail"]
     routes --> proxy
     routes --> models_registry
     routes --> doctor
     models_registry --> routes
     doctor --> routes
     proxy --> free_mode
     proxy --> models_registry
     free_mode --> proxy
     free_mode --> models_registry
     probe --> proxy
     context_analytics --> proxy
     proxy --> context_analytics
     proxy --> state
     state --> proxy
     state --> probe
     probe --> state
     state --> routes
     state --> settings
     settings --> state
     settings --> doctor
     state --> provider_catalog
     provider_catalog --> state
     redis_coord --> state
     state --> redis_coord
     metrics --> state
     state --> metrics
     guardrail --> metrics
   ```

   **After** — the same modules, one-way, with each module's home in its layer. `state` holds
   the graph and admits; the sinks take a value, not the root; the pipeline is entered from
   above only.

   ```mermaid
   flowchart TB
     subgraph L8["L8 process"]
       main["main · lib · bin"]
     end
     subgraph L7["L7 HTTP surface"]
       routes["routes · routes::mod · provider_refs · teams"]
       routemetrics["routes::metrics"]
     end
     subgraph L6["L6 orchestration"]
       doctor["doctor"]
     end
     subgraph L5["L5 pipeline"]
       proxy["proxy"]
       guardrail["guardrail"]
     end
     subgraph L4["L4 services"]
       probe["probe"]
       updates["updates"]
       combo_meta["combo_meta"]
       models_registry["models_registry"]
       provider_usage["provider_usage"]
       free_mode["free_mode"]
       maintenance["maintenance"]
       analytics["context_analytics"]
     end
     subgraph L3["L3 root"]
       state["state · AppState · Caller · admission"]
     end
     subgraph L2["L2 runtime and policy"]
       auth["auth · auth_cache"]
       egress["egress"]
       settings["settings · SettingsStore"]
       config["config"]
       redis_coord["redis_coord"]
       webhooks["webhooks"]
       metrics["metrics"]
       provider_catalog["provider_catalog"]
       recorders["syslog · telemetry"]
     end
     subgraph L1["L1 vocabulary"]
       error["error"]
       headers["headers"]
       events["events"]
       limits["limits"]
       policy["guardrail::policy"]
       shapes["model_shapes"]
       pure["semantic · redaction"]
     end
     main --> routes
     main --> state
     main --> probe
     main --> maintenance
     routes --> proxy
     routes --> doctor
     routes --> models_registry
     routes --> provider_catalog
     routes --> state
     routemetrics --> metrics
     proxy --> free_mode
     proxy --> provider_catalog
     proxy --> guardrail
     proxy --> state
     proxy --> settings
     proxy --> metrics
     guardrail --> policy
     guardrail --> metrics
     doctor --> proxy
     doctor --> analytics
     doctor --> models_registry
     doctor --> provider_catalog
     doctor --> settings
     doctor --> state
     probe --> provider_catalog
     probe --> free_mode
     probe --> webhooks
     maintenance --> state
     updates --> settings
     updates --> state
     combo_meta --> models_registry
     combo_meta --> shapes
     models_registry --> shapes
     models_registry --> provider_catalog
     analytics --> state
     free_mode --> provider_catalog
     free_mode --> shapes
     state --> auth
     state --> config
     state --> redis_coord
     state --> metrics
     state --> provider_catalog
     auth --> headers
     settings --> policy
     settings --> shapes
     redis_coord --> limits
     webhooks --> redis_coord
     recorders --> pure
   ```

2. **`AppState` is data plus admission, and every upward reach is removed.** It holds the
   wired graph (`store`, `catalog`, `refresher`, `planner`, `dispatcher`, `http`,
   `proxy_clients`, `rtk_watermarks`, `config`, `oauth`, `counters`, `envelope_drops`,
   `providers`, `concurrency`, `auth`) and the admission counters that belong to the process.
   It exposes accessors and the identity/admission checks over those fields. It never calls a
   service, a handler, a scheduler or a sink's handler:
   - **Retention leaves the root.** `AppState::retention_sweep` (`state.rs:361`) and
     `spawn_retention` (`state.rs:332`), with `RetentionReport`, move to `maintenance`
     (`maintenance::sweep(&state)`, `maintenance::spawn(&state)`), because the sweep is a
     kv/row-pruning job, not admission. `maintenance` owns it because it is the only module
     that runs jobs against the store on a clock; its two callers are `main.rs:753` (spawn)
     and `routes::settings::sweep_now` (`routes/settings.rs:63`, the manual "sweep now"
     handler).
   - **The reload nudge moves to the caller.** `apply_reload_with` (`state.rs:612`) stops
     calling `probe::nudge_liveness_probe`; the production trigger — `spawn_config_reload`
     in `main.rs:505`, which calls `state.reload_from_file` at `main.rs:548` — calls
     `probe::nudge_liveness_probe()` after a reload that applied. There is exactly **one**
     production trigger (`reload_from`, `apply_reload` and `apply_reload_with` are reached
     from tests only), so no revision watch is introduced: a channel would be more machinery
     than the single follow-up it replaces.
   - **The body ceiling is admission, not the pipeline.** `proxy::max_body_bytes`
     (`proxy.rs:36`) is a constant only `state::max_request_bytes` (`state.rs:525`) ever
     reads, and nothing reads that accessor: the ceiling is 16 MiB in `proxy` and 16 MiB in
     `state`. The constant stays where it is enforced (`proxy::MAX_BODY_BYTES`), the dead
     accessor pair is deleted, and `proxy` reads its ceiling from its own constant.
   - **Request identity leaves the route tree.** `current_user` moves from `routes::auth`
     to `auth`, with the root inverted: `auth::current_user(auth: &Auth, store: &Store,
     headers: &HeaderMap)` takes the session table and the store, not `&AppState`. `auth`
     owns it because it is session-cookie → user resolution, the same concept as
     `auth::session_token` and `Auth::cache`; the state is passed in because `auth` sits
     below the root and the route tree sits above it. Six modules use it today
     (`routes::{auth, connections, keys, model_presets, teams}` and `state`).
     `is_playground_request`, `is_doctor_request` and `admin_token_presented`
     (`state.rs:786–805`) stay on `AppState`: they are key-kind admission policy inside
     `authenticate`, each has exactly one user (the root itself), and `state` calls
     `auth::current_user` for the admin-session half. No `auth::request` submodule is
     created for them.
   - **The catalog's `impl AppState` block moves home.** `provider_catalog.rs:223–286`
     defines eight accessors on `AppState` (`provider_spec`, `provider_code`,
     `provider_currency`, `provider_by_ref`, `provider_dialect`, `custom_base_url`,
     `provider_is_custom`, `reload_providers`). They read `AppState::providers`, so they are
     inherent methods of the root written in another module's file. They move into
     `state.rs` unchanged, which costs **zero** call-site changes and removes the module
     edge; the alternative (methods on `ProviderCatalog` plus `AppState::catalog()`) would
     rewrite 65 call sites in 12 files to relocate a forwarding accessor. `provider_spec` is
     called from 27 sites in 9 modules and `provider_by_ref` from 17 sites in 10, so the
     catalog does deserve a real API — for the resolution it performs, not for the lock it is
     stored behind.
3. **Vocabulary moves down before anything else.** These types are shared by two or more
   modules and are not owned by any one of them:

   | New home | Items | Users today | Why it owns them |
   |---|---|---|---|
   | `limits` (new, L1) | `Cap`, `WindowSnapshot` | 2: `state`, `redis_coord` | the shapes a rate window is measured in, shared by the in-process counters and the distributed coordinator; both define "a window", neither reads the other |
   | `model_shapes` (L1) | `Cost`, `Capabilities`, `ModelItem`, `ReasoningSupport`, `FetchedModel` from `models_registry` | 3, 3, 3, 2, 3 | what a model says about itself, independent of where the rows came from |
   | `provider_catalog` (L2) | `models_url`, `parse_models`, `can_list`, `MAX_FETCHED_IDS` from `models_registry`; `endpoint_for`, `opencode_session`, `provider_headers`, `rewrite_base` and `response_text` from `proxy`, `free_mode`, `models_registry`, `probe` and `routes::evals` | 4, 4, 3, 3; 4, 4; 2, 1, 1 | per-provider protocol: where a provider's model list, its call endpoint and its reply shape live; one `provider_headers` instead of the two `free_mode` and `models_registry` kept, plus the inline copies in `probe` and `routes::connections` |
   | `headers` (L1) | `session_id_of` and the session-header parsing `opencode_session` shares with it, from `proxy` | 2: `proxy`, `context_analytics`; 2: `provider_catalog` | a header accessor and its validation rule, used by a recorder, the pipeline and the catalog |

   `models_registry` keeps what is derived from rows and the catalog it maintains
   (`list`, `count`, `sync`, `PublishedEfforts`, `cost_micros_cached`,
   `published_efforts_cached`, `SOURCE_*`, `is_probe_usable_row`, `last_sync`,
   `fetch_ollama`). `WindowUsage` and `RateLimits` stay in `state`: their only readers are
   `state` and `proxy`, which is a downward edge, and moving them to `limits` would buy
   nothing but a relocation.
4. **The pipeline and its consumers stop importing the HTTP surface.** `routes::evals::
   gateway_chat` and `response_text` (`routes/evals.rs:626,716`) build an OpenAI chat body,
   call `crate::proxy::proxy`, read the body back and extract the assistant text: that is the
   pipeline's internal-completion entry, so it moves into `proxy` (`proxy::gateway_chat`,
   `proxy::response_text`). Three modules use it: `routes::evals`, `routes::probes`
   (`routes/probes.rs:369`) and `doctor` (`doctor.rs:1029,1041`). `doctor` orchestrates a run
   through the pipeline, so `doctor` sits **above** `proxy`, in its own layer (L6
   orchestration), and calls `proxy::gateway_chat`; keeping it in L4 services would have made
   the call an upward edge, since the pipeline is L5. No helper trait is introduced for it
   (the only thing a `Completer` trait would wrap is that one function); with `doctor` above
   the pipeline, nothing below calls `doctor` once `settings::merge` stops waking it (tie 45).
   `models_registry::refresh_upstream_all`
   (`routes/models.rs:1093`) moves in as `models_registry::refresh_all`, called by its own
   sync loop (`models_registry.rs:1346` is the caller today) and by the model routes.
   `wait_initial_fetch` and the visibility query behind `routes::models::list_models` move to
   `models_registry` as `wait_initial_fetch` and `visible_models(&Caller)`, because the
   registry is what waits for and publishes fetched models; `oauth`, `ollama` and
   `connections` call the registry. `routes::usage::context_waste_body`
   (`routes/usage.rs:875`) aggregates context snapshots, so the aggregate moves to
   `context_analytics`, which already owns building and recording those rows; its two callers
   are `routes::usage` and `doctor`.
5. **The sinks lose their handlers.** `metrics::scrape` (`metrics.rs:279`) becomes
   `routes::metrics::scrape`, registered beside its peers in `lib.rs`; `metrics` keeps the
   counters, `Registry::render` and the reporting functions. A handler belongs to the HTTP
   layer even when it serves a sink's data; the alternative is a sink that must know the
   root.
6. **`settings` takes a store, and `doctor` is woken by its caller.** `settings` owns the
   settings document, so it owns how the document is stored: `SettingsStore { data_dir:
   PathBuf, store: Arc<Store> }`, built once at wiring and held by `AppState`.
   `settings::{load, merge, prime, retention, ui_settings}` and the private
   `settings_path`/`open`/`read_blob`/`write_blob` take `&SettingsStore` instead of
   `&Arc<AppState>`, which closes `settings ↔ state`. Six modules use the store today:
   `routes::settings`, `routes::system_logs`, `routes::updates`, `updates`, `ui` and
   `main` (`settings::prime` at `main.rs:736`).
   `settings::merge` stops calling `doctor::wake` (`settings.rs:620`). The wake is a
   follow-up owed to another module after a write, and it belongs to the writer that can
   change what the doctor reads: `routes::settings::save` — the only route that merges the
   `doctor.*` section — calls `doctor::wake()` after a successful merge.
   `settings::merge` has **four** call sites (`routes/settings.rs:32`,
   `routes/system_logs.rs:39`, `routes/updates.rs:57`, `updates.rs:181`); three of them write
   `system_logs`, update-state or update-channel keys that the doctor does not read, so
   remembering the wake at each of them would be wrong as well as error-prone, and one site
   is left. A settings revision watch is therefore **not** proposed. Tie 45 belongs wholly to
   round C, which moves the wake to `routes::settings::save` and deletes the one in
   `settings.rs:620`; until then that call stays, and it is the only upward edge left in the
   `doctor -> proxy -> settings` circle. After round C nothing at or below L4 names `doctor`:
   its callers are `lib.rs` (spawn and wiring), `routes::doctor` and `routes::usage`
   (dismissal fingerprints), all above it.
7. **Proposals from the first draft that do not survive review.**
   - **`json` module — dropped.** `str_field`, `query_param` and `percent_decode` already
     live in `routes::mod` (`routes/mod.rs:70,78,85`) after `e8b4409`; their users are route
     handlers only, so they are the route tree's vocabulary, not crate vocabulary. The one
     real duplicate is `routes/webhooks.rs:36`, which must use `super::str_field` and lose
     its copy.
   - **`auth::scope` — dropped.** `reader_teams`, `scoped_teams`, `TeamAuthority` and
     `connection_in_scope` all take `&AppState` and read team rows through its store; they
     cannot sit below the root, and moving them would put a handler-adjacent helper into L2
     while `models`, `compression`, `usage` and `connections` keep importing it. The routes
     cycle closed without the move, so `routes::teams` keeps them.
   - **`auth::request` — dropped.** Its three predicates have exactly one user each (the
     root's `authenticate`), so a submodule would rename a location without making anything
     one-way; only `current_user` moves (Decision 2).
   - **`routes::views` — dropped.** `rows_for_team` has two users (`routes::teams`,
     `routes::keys` own the definition), and `teams → keys` is already one-way. A views
     module would add a file to rename two calls.
   - **`routes::internal` — dropped.** It existed to let `probes` and `doctor` reach
     `evals::gateway_chat`; once that function lives in `proxy` (`Decision 4`) both call the
     pipeline directly.
   - **`maintenance` catalog-change fan-out — dropped.** Connection removal already calls
     `routes::provider_refs::prune_provider_refs` directly
     (`routes/connections.rs:396`), which then prunes presets and combos in the place that
     owns the invariant. There is no fan-out left to centralise.
8. **Disposition of every tie.** "Keep" means the edge is downward (or a peer edge through an
   injected handle) once the moves above land. "Move" names where the item goes and why.

| # | Tie | Disposition |
|---|---|---|
| 1 | `combo_meta -> models_registry : Capabilities, ModelItem, self` | Move `Capabilities`, `ModelItem` and `ReasoningSupport` to `model_shapes`; `models_registry::list` remains a peer edge with no reverse, because the registry is what reads rows. |
| 2 | `combo_meta -> provider_catalog : default_code` | Keep (catalog is below `combo_meta`). |
| 3 | `combo_meta -> state : AppState, self` | Keep: the root is below the service. |
| 4 | `context_analytics -> proxy : session_id_of` | Move to `headers`; `context_analytics` is a recorder used by `proxy`, so it may not import it. |
| 5 | `context_analytics -> state : AppState, self` | Keep: the recorder is a service above the root, and it only reads the graph it is handed (it aggregates context snapshots for `routes::usage` and `doctor`). |
| 6 | `doctor -> routes : self` | Move: `gateway_chat` goes to `proxy`; `response_text` goes to `provider_catalog` beside the endpoint and model-list protocol, because `probe` and `routes::evals` read the same reply and `probe` sits below the pipeline; the context-waste aggregate goes to `context_analytics`. All three are below `doctor`, which sits at L6. The aggregate takes the price lookup as a parameter, so the recorder does not reach up into `models_registry`. |
| 7 | `doctor -> settings : CapabilityDefault, self` | Keep (policy below service). |
| 8 | `doctor -> state : AppState, self` | Keep (root below service). |
| 9 | `free_mode -> models_registry : FetchedModel, self` | Move `FetchedModel` to `model_shapes` and the list protocol to `provider_catalog`; the edge disappears (`free_mode` keeps `provider_catalog`, which it already imports). |
| 10 | `free_mode -> provider_catalog : ProviderCatalog, self` | Keep, and strengthen: endpoint resolution moves into the catalog too. |
| 11 | `free_mode -> proxy : endpoint_for, opencode_session` | Move both to `provider_catalog`; endpoint resolution is per-provider protocol, not a call attempt. |
| 12 | `free_mode -> state : AppState, self` | Keep. |
| 13 | `guardrail -> metrics : ExternalOutcome, Stage, external_decision, self` | Keep (sink below the stage). |
| 14 | `metrics -> state : AppState, self` | Move `scrape` to `routes::metrics`; the sink then has no root edge. |
| 15 | `models_registry -> metrics : model_sync_error, model_sync_ok` | Keep (sink). |
| 16 | `models_registry -> routes : refresh_upstream_all` | Move into `models_registry` as `refresh_all`; the registry owns the refresh it schedules. |
| 17 | `models_registry -> state : AppState, self` | Keep. |
| 18 | `probe -> free_mode : retry_after_header_secs` | Keep (policy below probe). |
| 19 | `probe -> proxy : endpoint_for, opencode_session` | Move both to `provider_catalog`. |
| 20 | `probe -> state : AppState` | Keep. |
| 21 | `probe -> webhooks : enqueue_event` | Keep (sink). |
| 22 | `provider_catalog -> state : AppState` | Move the `impl AppState` block into `state.rs`; the catalog then has no root edge and no caller changes. |
| 23 | `provider_usage -> state : AppState, self` | Keep. |
| 24–31 | `proxy -> context_analytics, free_mode, guardrail, metrics, models_registry, provider_usage, settings, state` | Keep: the pipeline is above all eight once the moves land. |
| 32 | `redis_coord -> state : Cap, WindowSnapshot, self` | Move both types to `limits`; a window is vocabulary, not the root. |
| 33–44 | `routes -> combo_meta, doctor, free_mode, models_registry, probe, provider_catalog, provider_usage, proxy, settings, state, updates, webhooks` | Keep: the HTTP surface is the top of the stack. |
| 45 | `settings -> doctor : wake` | Move the wake to `routes::settings::save`, the one writer that changes what the doctor reads; a watch is not warranted (one relevant site of four). `routes` sits above `doctor` (L7 to L6), so the follow-up points down and `doctor` then has no caller below it. |
| 46 | `settings -> guardrail : Config, Mode, bounds, self` | Move the policy values to `guardrail::policy`; both the validator and the stage import it downward. |
| 47 | `settings -> state : AppState, self` | Move: settings takes `&SettingsStore` (data dir plus KV store), which is the data it actually needs. |
| 48 | `state -> metrics : Stage::Input, guardrail_blocked` | Keep (sink). |
| 49 | `state -> probe : nudge_liveness_probe` | Move to the reload trigger in `main.rs:548`; the reload is one place and the follow-up is one call. |
| 50 | `state -> provider_catalog : ProviderCatalog` | Keep: the root holds the catalog by value, and the catalog sits below the root (L2) once its `impl AppState` block moves home. |
| 51 | `state -> proxy : max_body_bytes` | Delete: `max_request_bytes` has no caller and `proxy` already enforces its own ceiling. |
| 52 | `state -> redis_coord : RedisCoord, RedisLockGuard, RedisSlotGuard` | Keep (coordination below the root). |
| 53 | `state -> routes : current_user` | Move `current_user` to `auth`, taking `&Auth` and `&Store`; the root may not name the route tree. |
| 54 | `state -> settings : Retention, retention` | Move the sweep to `maintenance`; the root stops reading retention policy. |
| 55 | `updates -> settings : load, merge` | Keep (policy below the updater). |
| 56 | `updates -> state : AppState, self` | Keep. |
| 57 | `webhooks -> redis_coord : RedisCoord` | Keep: a peer edge through the handle injected at wiring. |

9. **No shim survives the move.** Every caller is updated in the same change; no `pub use`
   re-export, type alias or wrapper keeps an old path compiling, and no helper is copied to
   break an edge (`routes/webhooks.rs:36` is the evidence for why).

## Sequence

The work splits into two parallel slices, then one slice that owns the root, then the slice
that needs `settings.rs`. Every slice compiles on its own when applied in order; the slices
inside a round touch disjoint files.

**Round A (parallel).**

- **A1 — the sink loses its handler.** Files: `src/metrics.rs`, `src/routes/metrics.rs`
  (new), `src/routes/mod.rs`, `src/lib.rs`, `src/routes/webhooks.rs`.
  Moves: `metrics::scrape` → `routes::metrics::scrape` (tie 14); `routes/webhooks.rs`
  drops its `str_field` copy and imports `super::str_field`.
- **A2 — the model plane and the pipeline entry.** Files: `src/model_shapes.rs`,
  `src/models_registry.rs`, `src/provider_catalog.rs`, `src/headers.rs`,
  `src/context_analytics.rs`, `src/proxy.rs`, `src/combo_meta.rs`, `src/free_mode.rs`,
  `src/probe.rs`, `src/doctor.rs`, `src/routes/models.rs`, `src/routes/oauth.rs`,
  `src/routes/ollama.rs`, `src/routes/connections.rs`, `src/routes/provider_refs.rs`,
  `src/routes/free_mode.rs`, `src/routes/providers.rs`, `src/routes/evals.rs`,
  `src/routes/probes.rs`, `src/routes/usage.rs`, `tests/model_sync.rs`,
  `tests/integration/models.rs`.
  Moves: ties 1, 4, 6, 9, 11, 16, 19, and `wait_initial_fetch`/`visible_models`/
  `list_models` out of `routes::models`. This slice moves types and functions only; it
  changes no `AppState` field and no route URL.

**Round B — the root, request identity, and the remaining vocabulary** (after A).
Files: `src/state.rs`, `src/limits.rs` (new), `src/redis_coord.rs`, `src/auth.rs`,
`src/maintenance.rs` (new), `src/main.rs`, `src/lib.rs`, `src/proxy.rs` (the dead ceiling
only: `max_body_bytes` and its `AppState::max_request_bytes` caller are deleted, and `proxy`
keeps enforcing `MAX_BODY_BYTES` itself), `src/provider_catalog.rs` (the accessor block
leaves), `src/routes/auth.rs`, `src/routes/keys.rs`, `src/routes/model_presets.rs`,
`src/routes/teams.rs`, `src/routes/connections.rs`, `src/routes/settings.rs`,
`tests/ha_postgres_redis.rs`.
Moves: ties 22, 32, 49, 51 (a delete, not a move: the accessor has no caller), 53, 54. Tie 45
belongs wholly to Round C, so B adds no wake call. Round B closes the 17-module cycle around
the root: `state`, `redis_coord` and `provider_catalog` are no longer members of it. What
`deslop-please` still reports is the three-module `doctor -> proxy -> settings` circle, whose
only upward edge is tie 45 (`settings -> doctor : wake`); Round C removes it.

**Round C — after policy-core lands (touches the files another branch holds).**
Files: `src/settings.rs`, `src/guardrail.rs`, `src/routes/settings.rs`, `src/state.rs`,
`tests/proxy.rs` and every other test that builds an `AppState` literal
(`tests/config_snapshot.rs`, `tests/google_cca.rs`, `tests/oauth_breadth.rs`,
`tests/oauth_flow.rs`, `tests/webhooks.rs`, `tests/integration/*.rs`).
Moves: ties 45 (`settings.rs:620` removed), 46, 47; `SettingsStore` becomes an `AppState`
field, which is why every test literal changes here and not earlier.

**Files no slice may touch except the owners:** `src/settings.rs`, `src/routes/explain.rs`,
`tests/proxy.rs` and `crates/rrouter-router/src/planner.rs`. Only C touches `settings.rs` and
`tests/proxy.rs`. `routes/explain.rs` uses only `routes::mod` helpers and
`proxy::provider_policy`, both of which stay, so no slice touches it. No slice touches
`planner.rs`: the free-tier rules the router holds (`is_anonymous_connection`,
`supports_anonymous_free`) are consumed by the gateway, not moved. Ties **45, 46 and 47 stay
open until C**; every other tie in the table above closes in A or B.

## Consequences

- **Positive:** the crate's dependency graph is acyclic and matches the request path, so a
  module can be read alone: `proxy` says how a call is attempted, `models_registry` says what
  is known about models, `provider_catalog` says where a provider's endpoints and model list
  are, `auth` says who the caller is, `state` says what is wired. `AppState` stops being a
  way for any module to reach any other; tests can construct the vocabulary and services
  they exercise without building the whole gateway.
- **Negative:** this is a wide move across the crate in two rounds. Every caller updates in
  the same change (no shims), so the diff is large even though no behaviour changes. The
  doctor's internal completion now depends on `proxy`'s internal entry rather than on a route
  handler, which is one more thing the pipeline must keep stable; the alternative is a
  service that cannot call the pipeline at all.
- **Neutral:** route URLs, settings keys, JSON shapes, metrics names and event payloads do
  not change; `docs/SURFACES.md` stays as generated. The linter's `field-leak` findings on
  `Auth::cache` and `ConfigSnapshot::egress` are not about layering and are not addressed
  here.

## If a new module is added

- Put the type where the concept lives, not where its first caller is: a value used by three
  modules, or by a module and its caller, belongs in L1 vocabulary.
- A helper used by two siblings gets a home in the layer that owns the rule (team scope in
  `routes::teams`, provider endpoints in `provider_catalog`, request parsing in
  `routes::mod`); it is never copied, and never imported from a sibling handler.
- A module at or above `state` may not be named by `state`, `metrics`, `settings`, `config`,
  `redis_coord`, `webhooks`, `auth` or `provider_catalog`. If a lower module needs a
  follow-up in an upper one, the upper module's caller performs it (the reload trigger nudges
  the probe; the settings route wakes the doctor).
- A handler stays in `routes`; a service returns data and lets its caller shape the response.
