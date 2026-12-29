# Changelog

All notable changes. Dates are local; versions follow semver once tagged.

## 0.56.0 — 2026-12-29

No backup is needed for this upgrade: the database version is unchanged.

### Features

- feat(ui): shorten page banners and give phone controls full-size tap areas ([`1aedbe7`](https://github.com/centopw/RRouter/commit/1aedbe7de7d0040ce4c7c5f4edaf994bf66aa9a2))
  - Page banners are about a third shorter on desktop, so the content of every page starts higher. Phones no longer show the banner picture.
  - Buttons, inputs, switches and tabs are at least 44px tall on phones.
  - The limit bars on Usage draw at most 4 providers and the 12 lowest accounts of each, and say when some are left out.
  - Some notes and buttons moved: for example, Clear on System logs and Save on Search are now in the top corner of their tile.

## 0.55.2 — 2026-12-29

No backup is needed for this upgrade: the database version is unchanged.

### Bug Fixes

- fix(ui): keep the menu label visible while the highlight moves ([`4959b28`](https://github.com/centopw/RRouter/commit/4959b2836dee445eb5757160092914c4ef8a5129))
  - Clicking an item in the sidebar or the phone tab bar no longer hides its icon and name while the highlight moves to it.

## 0.55.1 — 2026-12-29

No backup is needed for this upgrade: the database version is unchanged.

### Bug Fixes

- fix(ui): stop retrying a rejected layout save in a loop ([`19c24a5`](https://github.com/centopw/RRouter/commit/19c24a5ea60feb898b768d00085d7cce9d26551a))
  - The Models page no longer adds new models while a save error is showing. Before, a failed save repeated without end and its error disappeared at once.
- fix(store): keep preset revisions ahead of their stored history ([`41da4d1`](https://github.com/centopw/RRouter/commit/41da4d1adcaeffb8c20e69e805f1c08a441436aa))
  - A move from SQLite to Postgres keeps the layout of the default preset. Before, the empty starter preset of the new database stayed in its place.
  - On a database that already made that move, layout saves could start to fail with `conflicting record`. The next save now repairs it, with nothing to run by hand.

## 0.55.0 — 2026-12-24

No backup is needed for this upgrade: the database version is unchanged.

### Breaking Changes

- fix(api): refuse misspelled filters on the read endpoints ([`a22adae`](https://github.com/centopw/RRouter/commit/a22adaeef40f39a74cb8f0610008f64e63b59b02))
  - Thirteen read endpoints, among them usage, audit, system logs, keys and connections, answer `400` to a filter they do not know. Before, they ignored it and returned unfiltered data. The error names the filter and lists the accepted ones.
  - A number out of range gives an error that says which values are accepted.
- fix(api): refuse misspelled fields on presets, evals and webhooks ([`ad2d1c8`](https://github.com/centopw/RRouter/commit/ad2d1c80125a58cf82ca28c5031d8f698746d293))
  - Model presets, eval suites, cases and runs, and webhooks answer `400` to a field they do not know, and save nothing.

### Bug Fixes

- fix(combos): stop using models the provider no longer lists ([`3bec1ec`](https://github.com/centopw/RRouter/commit/3bec1ec1cdf21e07ba503ac4ac3177f3013a6348))
  - Routing skips a combo member as soon as the provider's `/models` list no longer has it. The dashboard marks it, and `GET /api/combos` reports it as `listing` for each member.
  - The scheduled sync removes that member from the combo after two complete lists in a row without it, and writes an audit event. A combo is never emptied.
  - Nothing is skipped or removed when a list is missing, failed or incomplete, or when the provider has several active accounts. Models added by hand and models in the shipped catalog stay.
- fix(router): say when the attempt limit leaves candidates untried ([`5f167c6`](https://github.com/centopw/RRouter/commit/5f167c6b50d9e33174da07a9f9b0de081c6d2fa2))
  - When a request ends because of `RROUTER_MAX_ATTEMPTS`, the log says how many candidates were not tried and what to change.

### Other Changes

- test(gateway): wait for the router to drop a retired account ([`f44b6c6`](https://github.com/centopw/RRouter/commit/f44b6c69d726bb6ef878acd96c3f3e5f3828447c))
- test(scripts): match the combo and antigravity smokes to current behaviour ([`7d9d5f9`](https://github.com/centopw/RRouter/commit/7d9d5f90a9882bfbee612bd84b5941f4f48b549a))

## 0.54.0 — 2026-12-24

No backup is needed for this upgrade: the database version is unchanged.

### Breaking Changes

- fix(api): refuse misspelled fields and settings instead of ignoring them ([`bdd1639`](https://github.com/centopw/RRouter/commit/bdd163944bd9b781599495614cecf11fb03c5c39))
  - Creating or changing connections, combos, aliases, custom models and teams, and `PUT /api/settings`, answer `400` to a name they do not know. Before, they answered `200` and ignored it, or saved the setting under the wrong name. The error names the field and lists the accepted ones; nothing is saved.
  - When creating a connection, `base_url_override` belongs inside `credentials`. Outside it, it used to be ignored and the key was sent to the provider's default address.
  - Objects read with `GET` can still be changed and sent back, and settings already stored under an unknown name keep working.
  - `credentials.extra`, the form the documentation and the errors show for Qoder and Antigravity, is now read.

### Bug Fixes

- fix(config): name the wrong setting in the config file and how to correct it ([`0e175fa`](https://github.com/centopw/RRouter/commit/0e175fa4953a2b0af3d69b16178bf6c7b2a9932b))
  - Errors say which setting is wrong, what it takes and what to do, without repeating values from the file.
- fix(router): give the probe slot back when only one model is refused ([`d7430ef`](https://github.com/centopw/RRouter/commit/d7430ef466bea13c7146acfbb263c5fc0022dcee))
  - An account could stay unused until a restart: after a pause RRouter tests the account with one request, and when the provider refused only that model, the test never ended. The other models of the account are now available at once.
  - The error for a paused model says when the key was refused or has no access to the model, instead of only asking to wait.
- fix(config): say when a setting is wrong instead of ignoring it ([`fc8469f`](https://github.com/centopw/RRouter/commit/fc8469f85156853519c5cabfcff22c4bbafa32d5))
  - A wrong value in an environment variable that used to be ignored now gives a warning at startup that names the variable and the value in use.

### Documentation

- docs(surfaces): refresh the map for the published decisions ([`d8df5a6`](https://github.com/centopw/RRouter/commit/d8df5a6c2c56c851b4ef7e92b0faf935d00875c5))
- docs(decisions): publish the three decisions the public docs link to ([`f8e085f`](https://github.com/centopw/RRouter/commit/f8e085fa4e6a4bf5a624daf53bba0d36bc48771b))

### Other Changes

- test(ui): accept the return address when signing in again ([`e9f64a1`](https://github.com/centopw/RRouter/commit/e9f64a1ebb555ac255f99ad4f3d580809d208348))
- test: drop the team description the gateway never stored ([`6c0df72`](https://github.com/centopw/RRouter/commit/6c0df72f374dde5d08530ee870944bcc6ed1c238))

## 0.53.0 — 2026-12-23

### Breaking Changes

- fix(cli): refuse a Postgres migration when the master key is wrong ([`0dcaeae`](https://github.com/centopw/RRouter/commit/0dcaeaedc92d888780ab8979e7930068aae56b83))
  - `rrouter admin migrate-to-postgres` exits non-zero when a stored provider credential does not open with the given master key. Before, it reported success and left RRouter unable to use those accounts. The message names the accounts and where the right key is.
  - Nothing is written to Postgres before every credential has been checked.

### Features

- feat(store): let an older build open a database it can still use ([`defdd81`](https://github.com/centopw/RRouter/commit/defdd81a463ecb45dd818d99ace8456b437d702d))
  - Upgrading needs no backup unless the release notes say "take a backup first". This release does not need one: the database version is unchanged.
  - To go back, start the previous version. This works from 0.53.0 to 0.52.0 and 0.51.x.
  - Versions up to 0.52.0 still refuse a database with a newer version number, so a later release that changes it can only go back as far as 0.53.0.

### Other Changes

- test(release): run the previous release on an upgraded database ([`fbc3530`](https://github.com/centopw/RRouter/commit/fbc3530bbc005f06d24f4ebcaf4dee480dd1663b))

## 0.52.0 — 2026-12-23

### Breaking Changes

- fix(api): tell clients when /v1 is missing from their base URL ([`db0b3ee`](https://github.com/centopw/RRouter/commit/db0b3eeec733d96b75bf40871c352c023ef96fac))
  - Requests other than `GET` and `HEAD` to a path RRouter does not serve return `404 endpoint_not_found` instead of `405`. A wrong method on a real endpoint still returns `405`.
  - No database change since 0.51.1. Coming from 0.50.0 or older, read the 0.51.1 notes and back up the database first.

### Features

- feat(ui): rebuild the request details panel ([`ae40807`](https://github.com/centopw/RRouter/commit/ae40807ebf117ba489c168247fce1efb9bd69505))
  - Repeated tries are grouped, and the Details tab keeps every one with its time.

### Bug Fixes

- fix(cli): say that a backup needs the master key and help people who are locked out ([`62fd7aa`](https://github.com/centopw/RRouter/commit/62fd7aa7908cd3d85dde9824ad61431123529643))
  - `rrouter admin backup` prints the same line on stdout as before and adds the key to keep on stderr.
- fix(install): check that the new program runs before replacing the old one ([`c89a348`](https://github.com/centopw/RRouter/commit/c89a3482ebd396fe52ac261238d086dd2a7294cf))
  - On systems without glibc, such as Alpine, the installer now fails with the reason instead of reporting success.
- fix(cli): say how to go back when a newer RRouter upgraded the database ([`bfe687d`](https://github.com/centopw/RRouter/commit/bfe687d97cc6f7e9605ff8c8077dda01a4fa20eb))

## 0.51.1 — 2026-12-23

0.51.0 was tagged but never published, because a lint check failed on Linux. This release contains all of it.

### Breaking Changes

- docs(deploy): make every install guide start with an admin token ([`0b03bf2`](https://github.com/centopw/RRouter/commit/0b03bf29333567dc4946438ed4dd720cb720b1da))
  - The Helm chart stops at render time without an admin token. Pass `--set admin.value=...` or `admin.existingSecret`. `allowRemoteAdmin` defaults to `true`, and the chart refuses `false`: remove that override if you set it. The old defaults rendered a pod that could not start.
  - `deploy/k8s.yaml` reads the token from the Secret `rrouter-admin`. Create it before you apply the file.
  - Docker Compose passes the settings in `.env` to the container, except the address, port, data folder and remote admin, which it fixes itself. Settings that were ignored before, such as `RROUTER_REQUIRE_API_KEY=true`, now take effect. This needs Compose 2.24 or newer.
- fix(api): refuse requests that would fail later and name the way out ([`86ac117`](https://github.com/centopw/RRouter/commit/86ac11760071ca73497e02a045ae2464ad6e1d84))
  - Creating an account without a key returns `400` when the provider needs one.
  - An unknown path under `/api` or `/v1` returns `404 endpoint_not_found` with any method. Admin `404` replies no longer carry the code `model_not_found`.
  - Usage query numbers that are invalid or out of range return `400` instead of falling back to a default.
  - `rrouter --check-config` exits 1 when the address is not loopback and remote admin is off, or when remote admin is on without a token.
  - `POST /api/settings/retention/sweep` returns `409` while another cleanup is running and `503` during shutdown. Check the status before reading the counts.
  - `RROUTER_FAILURE_POLICY` never had an effect and is reported as an unknown setting.
- fix(api): refuse key limits that creating a key would silently drop ([`c086bcc`](https://github.com/centopw/RRouter/commit/c086bcc2d651f46500f95c7903b95d90b69770ca))
  - `POST /api/keys` and `PATCH /api/keys/{id}` return `400` for fields they do not support. Set limits with `PATCH` after creating the key.

### Features

- feat(ops): show CPU, memory, storage and network use under Settings ([`a903bca`](https://github.com/centopw/RRouter/commit/a903bca5cb32fcabf0349673d858d70f47d5c30c))
- feat(store): store request captures as compressed shared blocks and clean up in one pass ([`c710b1f`](https://github.com/centopw/RRouter/commit/c710b1f17e6613889c0b95554b9e2d8ad7214bfa))
  - **Back up the database before upgrading.** It moves to schema v63, which 0.50.0 refuses to open. Going back means restoring the backup.
  - Existing captures are converted in the background after the upgrade. Retention settings do not change. The database reuses the freed space, but its files do not shrink on their own.
- feat(ui): explain what request capture stores and why a body is missing ([`7d15f6c`](https://github.com/centopw/RRouter/commit/7d15f6c619cc772a94b842fac31372da5a5a2454))
- feat(ui): rebuild the add provider dialog ([`8850a3f`](https://github.com/centopw/RRouter/commit/8850a3f727c263739bad48816840c4a93b5001a3))
- feat(ui): rebuild the combo pages and show each combo's group prefix ([`e243dbb`](https://github.com/centopw/RRouter/commit/e243dbbc1e98ff3a585ebc3545a22a6f87e8689e))
- feat(api): let a grouped combo answer to its group prefix ([`65c2734`](https://github.com/centopw/RRouter/commit/65c27344792ee9cd18c838481f900c2fa556bf9a))

### Bug Fixes

- fix(ui): wrap long paths and ids in warnings on phones ([`58fb3cd`](https://github.com/centopw/RRouter/commit/58fb3cd06da82d52712c8fbfe14eb8868937d52f))
- fix(api): give the next step for config, setup code, search, rerank and unknown path errors ([`5baf0c3`](https://github.com/centopw/RRouter/commit/5baf0c3ec3bc8a6ad26d9b87570a0a8daac08b06))
- fix(api): say why a manual cleanup was refused and what to do ([`d8dbfa7`](https://github.com/centopw/RRouter/commit/d8dbfa7be28a198a567630fefd75972d0b981503))
- fix(ops): compile the macOS resource parsers only where they are used ([`c212c31`](https://github.com/centopw/RRouter/commit/c212c314f9d1e7765bb1b505958f0616afdf76be))

### Build & CI

- build(ui): rebuild the dashboard and refresh the surface map ([`a3fc4aa`](https://github.com/centopw/RRouter/commit/a3fc4aa31c2c4a0f36b15a69d3346dc435d4bd2b))

### Other Changes

- test(gateway): run the guardrail tests in their own binary ([`a8e5c90`](https://github.com/centopw/RRouter/commit/a8e5c90d22684535a43390dc2a99c5e2d650a183))

## 0.51.0 — 2026-12-23

Not published. Its changes are in 0.51.1.

## 0.50.0 — 2026-12-23

### Breaking Changes

- fix(api): say what is wrong with a request and what to do next ([`be4ac81`](https://github.com/centopw/RRouter/commit/be4ac8169ca5251533684d8213c17104e08c8e2e))
  - A malformed or empty JSON body returns `400 invalid_request_error` instead of `502 api_error`.
  - An upstream reply that is JSON but not a completion returns `502` instead of `400`. It is now retried and counts against the connection, as non-JSON replies already did.
  - A wrong HTTP method returns a JSON error with the `405` instead of an empty body.
  - Error messages no longer start with `bad request: `, `unauthorized: ` or `translation failed: `. Match on the status, `type` or `code` instead.
- feat(cli): reject unknown arguments and explain every startup failure ([`bd65826`](https://github.com/centopw/RRouter/commit/bd65826aba915f7968b4fbb5fb27ea16f2de1e3e))
  - An unknown argument exits 2 instead of starting the server.
  - Admin commands with missing or wrong arguments exit 2 instead of 1.
  - `--healthcheck` and `--ready` exit 1 when `RROUTER_PORT` is invalid, empty or 0, instead of probing port 20128.

### Features

- feat(ui): simplify Combos, Presets, Aliases and Topology ([`d49bce6`](https://github.com/centopw/RRouter/commit/d49bce6d25e4821e23b6f34a4ec65227e948701b))
- feat(ui): rebuild Compression, Free mode, Search, Rerank, Embeddings, Quick start and Context as tiles ([`2e07dc3`](https://github.com/centopw/RRouter/commit/2e07dc3a990763a386fec2426279866ca040edab))
- feat(ui): rebuild Teams, Users and Audit as tiles ([`b21b4b3`](https://github.com/centopw/RRouter/commit/b21b4b30960a200c41504805a7768167c1eceddb))
- feat(ui): rebuild Health, Webhooks and Logs as tiles ([`4649880`](https://github.com/centopw/RRouter/commit/4649880bdc1d264cfa148f61c239d74717fa3a3f))
- feat(ui): rebuild Settings as tiles and preview the real default accent ([`84fcb0e`](https://github.com/centopw/RRouter/commit/84fcb0e9a0bf13fcf506d0e07585f190923c5f06))
- feat(ui): rebuild the playground, templates and eval starters as tiles ([`422ecc5`](https://github.com/centopw/RRouter/commit/422ecc59b27408d02e10b6ade3a1b3490d8a8233))
- feat(ui): bring the remaining pages, logos and labels in line with tiles ([`0160a57`](https://github.com/centopw/RRouter/commit/0160a574d50975c58bb4dac78727c38b763b06c5))
- feat(ui): rebuild API keys and Models as tiles ([`9768574`](https://github.com/centopw/RRouter/commit/9768574496ce4826fbec2ffae4da8cbd3669dd02))
- feat(ui): rebuild Providers around who carries traffic and what needs attention ([`c516cfc`](https://github.com/centopw/RRouter/commit/c516cfcaf7d0e5ffdece22236ba6160c20d5f6af))
- feat(ui): rebuild the shell and Usage page as tiles in dark and light ([`b8231d2`](https://github.com/centopw/RRouter/commit/b8231d2c71afb45ec3871b45910c2c2ea48301d7))
- feat(ui): draw real provider logos and custom providers' own site icons ([`34c0866`](https://github.com/centopw/RRouter/commit/34c0866ea64607611a1af06a1b76bbd9c027b9de))

### Bug Fixes

- fix(ui): align the Context, Quick start and Compression rows ([`54baa0c`](https://github.com/centopw/RRouter/commit/54baa0cb31abe50a7323a669a6185a2e79f3ad29))
- fix(ui): keep the playground in one column until two fit ([`9fd144e`](https://github.com/centopw/RRouter/commit/9fd144ed5535b55782fec2288d2bba32703793dd))

### Documentation

- docs: refresh the dashboard screenshots ([`5f88919`](https://github.com/centopw/RRouter/commit/5f889197d88ff71e18508633138d96b6630c7588))
- docs: walk from install through first start to the first request ([`15d4cc8`](https://github.com/centopw/RRouter/commit/15d4cc8ec55eba306b37bf1e3e3c89a984452363))

### Refactoring

- refactor(ui): share the short clock format ([`532f8b7`](https://github.com/centopw/RRouter/commit/532f8b71c73035adc3ff00c0e92a8406af7d53c3))
- refactor(ui): point dashboard imports one way and drop code the redesign replaced ([`29aa775`](https://github.com/centopw/RRouter/commit/29aa7757ae01b73714155a5e94b36cb843e9e589))

### Build & CI

- build(ui): rebuild the embedded dashboard ([`1bc2b33`](https://github.com/centopw/RRouter/commit/1bc2b3334a6329d85c21ae5c8e50a02b1c313587))

### Other Changes

- test(ui): match the browser tests to the redesigned pages ([`ee43fef`](https://github.com/centopw/RRouter/commit/ee43fefbaf7a697c80c29e709793a1674eb67094))
- test: drop a log variable the gateway never read from the smoke scripts ([`b7360a2`](https://github.com/centopw/RRouter/commit/b7360a2e2c0128e6998847842e8ea9a98ae866ad))

## 0.49.0 — 2026-12-22

### Features

- feat(compression): let agents fetch the text Context Mode cut ([`ad27e6a`](https://github.com/centopw/RRouter/commit/ad27e6ac7a027dc62c298ed4e92c9a0c8535ab50))

### Refactoring

- refactor(gateway): build AppState through one constructor ([`d62ba91`](https://github.com/centopw/RRouter/commit/d62ba911c963c4df2ff9ea9791f2ee61d54e8fd2))
- refactor(gateway): give each route topic its own router and keep the auth tiers in lib.rs ([`d5e7559`](https://github.com/centopw/RRouter/commit/d5e7559aa0708d5256c20643e56c46def4303552))
- refactor(auth): group the sign-in engine and outbound request dressing into modules ([`c6cb95e`](https://github.com/centopw/RRouter/commit/c6cb95ee563c118cab6fad79228179b8e0770546))

### Other Changes

- test(gateway): build the liveness reload state through AppState::new ([`58ff866`](https://github.com/centopw/RRouter/commit/58ff8667053e0c11606b47ff51611cdc1a2b1fda))
- test(gateway): move the breaker clock instead of faking past failures ([`fbb69d2`](https://github.com/centopw/RRouter/commit/fbb69d297191687d0f310adb4edb07e4359dc0d4))
- test(gateway): call the shared settings lock directly instead of per-module aliases ([`0003bb4`](https://github.com/centopw/RRouter/commit/0003bb47d54e43f0d8382a317172f852683095b0))

## 0.48.4 — 2026-12-21

### Documentation

- docs(changelog): point commit links at the rewritten history ([`8de181a`](https://github.com/centopw/RRouter/commit/8de181a84061d8a1980696a3d06597df358ad6b1))

### Refactoring

- refactor(store): split the store by domain and group schema and backend modules ([`0bf8826`](https://github.com/centopw/RRouter/commit/0bf88268e7b90c1c76a4d1a6b39327d34c7cc19b))
- refactor(gateway): split config and models_registry into modules by responsibility ([`d1d3386`](https://github.com/centopw/RRouter/commit/d1d338697ad14f9a5ba68f596f52414036ae8168))
- refactor(gateway): split proxy into modules by responsibility ([`28d9d6f`](https://github.com/centopw/RRouter/commit/28d9d6f1276f4286aaf5c2dd9c254fe7e091b2cc))
- refactor(gateway): split free_mode into modules by responsibility ([`f360dab`](https://github.com/centopw/RRouter/commit/f360dab820b7f465ac62215f9dad7a36b21ad187))
- refactor(gateway): pass elapsed time into watermarks, key counters and traces ([`aa338f1`](https://github.com/centopw/RRouter/commit/aa338f185719bf3758629c5f4dbe6405c3b68ae0))
- refactor(router): give probes a Liveness handle and run dispatch on one clock ([`c3f26bd`](https://github.com/centopw/RRouter/commit/c3f26bd56c258dbfe33813004ef24a04cdd6bf49))
- refactor(gateway): hide the auth cache, config raw values and trace internals ([`70e2fc6`](https://github.com/centopw/RRouter/commit/70e2fc6b6c5b17904fe8c288f461cc246c58c57a))
- refactor(gateway): give egress members, deploys and event counters their own behaviour ([`9089965`](https://github.com/centopw/RRouter/commit/9089965dcb3d55c642ddb0f7942200cc19b078be))

### Other Changes

- test(gateway): group integration tests by surface and split the models suite ([`3e592d5`](https://github.com/centopw/RRouter/commit/3e592d54b6c30c6e7b31a17c58ed6f841d0e5361))
- test: split the store and router routing integration suites by surface ([`a869d6b`](https://github.com/centopw/RRouter/commit/a869d6bb5f804273a9ce19f6885c52d2e70334f0))
- test(gateway): let edge, shutdown and logging tests wait on events ([`7566b80`](https://github.com/centopw/RRouter/commit/7566b8084c6c2b753637bb3b78dc779b34fdf6a9))
- test(gateway): wait on effects, not the wall clock, in integration tests ([`3f15dea`](https://github.com/centopw/RRouter/commit/3f15dea9d4fae8daec1e86757341c1cc91c5d092))
- test: let store, auth and rtk tests set or wait on time, not the wall clock ([`2b286b9`](https://github.com/centopw/RRouter/commit/2b286b939228c1e172653f4fd7f0e7bc2279ad5c))

## 0.48.3 — 2026-12-21

### Bug Fixes

- fix(ci): retry the release image tag inspect after GHCR propagation ([`3229d4a`](https://github.com/centopw/RRouter/commit/3229d4a8fade7e4a2f58f3734924369b5cb0af84))

### Documentation

- docs(adr): propose one-way module layers for the gateway (0107) ([`7f9f6c1`](https://github.com/centopw/RRouter/commit/7f9f6c17a73dba4ce9a8027fb4a365ea632b7b8b))

### Refactoring

- refactor(gateway): stop AppState reaching up into its own services ([`eac088d`](https://github.com/centopw/RRouter/commit/eac088de1889ccab845276c111501006668c604f))
- refactor(gateway): give endpoints, session headers and the internal call their owners ([`6ee3feb`](https://github.com/centopw/RRouter/commit/6ee3feb863c47b3a61220e3250267e0b08f74126))
- refactor(gateway): put model types, list protocol and fetch in their owners ([`35aac19`](https://github.com/centopw/RRouter/commit/35aac19fe04affdd7155f9998967f4176d29e5d8))
- refactor(gateway): serve /metrics from routes, not the counter sink ([`24e12da`](https://github.com/centopw/RRouter/commit/24e12da7e7fe6c4b276db843708d70b273fd7b0c))
- refactor(store): layer the store crate and give Store its query runners ([`9096ab4`](https://github.com/centopw/RRouter/commit/9096ab422e3bd9e7cc4424c0d7e0e6e5823ae194))
- refactor(gateway): break the route module cycle ([`007eac6`](https://github.com/centopw/RRouter/commit/007eac6555102f3ebf7a875db4762230cfc51712))
- refactor: give Anatomy, DedupIndex and ModelDay the behaviour their fields imply ([`cd9f7d0`](https://github.com/centopw/RRouter/commit/cd9f7d044aa9e5adec51aec4a9e0df73cf35ebad))
- refactor(gateway): seed the egress pool from a data dir, not Config ([`774ca9a`](https://github.com/centopw/RRouter/commit/774ca9a46b8de50a087b27beb8581b99731b8662))
- refactor(auth): move OAuth flow specs below the provider registry ([`a909147`](https://github.com/centopw/RRouter/commit/a9091478518c5dd2e8c12a79ca08e280a1e2947f))

## 0.48.2 — 2026-12-20

### Bug Fixes

- fix(gateway): re-authorize usage probes and fail over dead auth ([`8ab0338`](https://github.com/centopw/RRouter/commit/8ab03387ab899c1c633cf8ca8ee42c54df28a434))

## 0.48.1 — 2026-12-17

### Features

- feat(gateway): add Hyper graceful shutdown and bounded edge connection lifecycle (#64) ([`b52948a`](https://github.com/centopw/RRouter/commit/b52948a621936c0141c846792c296c9a99cbf179))

### Bug Fixes

- fix(router): model-scoped 403 cooldowns and explained blocked plans (#66) ([`e7fe506`](https://github.com/centopw/RRouter/commit/e7fe5069fa130af2a6b4670ebfe77db526d4faaf))
- fix: Claude sampling parameters and Playground redesign (#65) ([`3e2bb7c`](https://github.com/centopw/RRouter/commit/3e2bb7c99814047707897315095f6da9e51465c8))

### Other Changes

- test: deterministic lifecycle tests and CI workflow fixes (#67) ([`9459c1e`](https://github.com/centopw/RRouter/commit/9459c1ec339e30d9b5f037ae709b504ddf56592d))

## 0.48.0 — 2026-12-16

### Features

- feat(usage): add the Context Doctor, a scheduled advisor on a router model ([`c82d2a7`](https://github.com/centopw/RRouter/commit/c82d2a70c0d27db9971f305bc61c01777054fa7c))
- feat(ui): add the Context Doctor card ([`fbd83b7`](https://github.com/centopw/RRouter/commit/fbd83b743b3a9567dff01f26ad9280f8713c499c))
- feat(usage): add context analytics and the context-waste report ([`0feca4e`](https://github.com/centopw/RRouter/commit/0feca4e282ff86642ddf3a214f327796ac1fa4ef))
- feat(ui): add the Context efficiency card and tool-call counts ([`63cf358`](https://github.com/centopw/RRouter/commit/63cf3584975a87ee76a3db40c40d63107022eb28))
- feat(compression): add Context Mode, an intent-ranked cut for large tool results ([`1785755`](https://github.com/centopw/RRouter/commit/178575513a6f8f75ee25c35930334b99778d5d6a))
- feat(ui): add Context Mode to the compression page ([`a2cef9d`](https://github.com/centopw/RRouter/commit/a2cef9df1a141073c431b6ba50d5254a062a2c4c))

### Bug Fixes

- fix(ui): Context Doctor combos, fallback errors and accurate privacy copy ([`d8868ce`](https://github.com/centopw/RRouter/commit/d8868ce6cab2a302e6fe652652c75dfd61f7331a))
- fix(ui): match the Context Mode sample marker to the engine output ([`1952cea`](https://github.com/centopw/RRouter/commit/1952cea54273ea9e1ec3ee8803222c48f9643e63))
- fix(ui): clarify why Context Mode keeps prompt caches valid ([`ab50c28`](https://github.com/centopw/RRouter/commit/ab50c2840f60195035f39169afa7b619c2d36aef))

## 0.47.0 — 2026-12-16

### Features

- feat(ui): give combos dedicated pages and a redesigned list and editor ([`1d367eb`](https://github.com/centopw/RRouter/commit/1d367eb5a5944a9278a2a3d441552d173ec4b2b7))

### Bug Fixes

- fix(models): drop upstream models the provider no longer lists ([`6bfe711`](https://github.com/centopw/RRouter/commit/6bfe7116c2c7e0ff8f02a69a833f2a3e6ec33286))
- fix(ui): keep provider cards at their own height in the grid ([`bf06eaf`](https://github.com/centopw/RRouter/commit/bf06eaf01041a4e7c68e4df2d12847d313060a9b))

## 0.46.2 — 2026-12-16

### Bug Fixes

- fix(router): wait out in-flight probes and short cooldowns after failover ([`33363e6`](https://github.com/centopw/RRouter/commit/33363e680461813c8d29acca87b42cba014941ea))

### Other Changes

- test(store): require a 1.33x read-pool overlap instead of 2x ([`b9fccc0`](https://github.com/centopw/RRouter/commit/b9fccc08da6e5919725ae14da03ea6da7563b423))

## 0.46.1 — 2026-12-13

### Bug Fixes

- fix(gateway): commit a Responses stream once a custom tool call starts ([`ff94953`](https://github.com/centopw/RRouter/commit/ff94953c7341fab5af02d85976f3c467a3967930))

## 0.46.0 — 2026-12-13

### Features

- feat(usage): render captured requests as sections with a context breakdown ([`597a5e5`](https://github.com/centopw/RRouter/commit/597a5e5120eb14a3c30c5c0694614c39a44953dc))
- feat(usage): show the request log on Overview and keep the shell around the inspector ([`e95fcf0`](https://github.com/centopw/RRouter/commit/e95fcf0679be8b0fc744bca53e5b03ac6af21acb))
- feat(usage): record a context anatomy for each captured request ([`e60b923`](https://github.com/centopw/RRouter/commit/e60b9237897bdd125455a7d34381e2fb9cf62eb3))
- feat(audit): add server-side category filtering with SQL prefix predicates (#60) ([`8277ce4`](https://github.com/centopw/RRouter/commit/8277ce447cb71f57a523887afbb8f7322408db49))

### Performance

- perf(gateway): reuse translated body and offload non-streaming cache writes (#62) ([`9ea0920`](https://github.com/centopw/RRouter/commit/9ea09209b0384083ee0173798a97858e34a64908))

### Build & CI

- ci: commit-scoped main concurrency with HEAD-guarded tag promotion (#61) ([`ee55e95`](https://github.com/centopw/RRouter/commit/ee55e9511050152346f5a42e045c4e9bfd75706a))

### Other Changes

- Unified recursive planner resolution across existing APIs and UI (#63) ([`8486949`](https://github.com/centopw/RRouter/commit/848694908956967d7d8a965b0e4f4eafac259a11))

## 0.45.2 — 2026-12-13

### Bug Fixes

- fix(store): type optional filter parameters so Postgres can plan them ([`3168b50`](https://github.com/centopw/RRouter/commit/3168b50232e9068d8d682999f9f80a74f3806904))

## 0.45.1 — 2026-12-13

### Bug Fixes

- fix(translate): omit an off reasoning effort when the request carries a custom tool ([`146c507`](https://github.com/centopw/RRouter/commit/146c507e293af635ad95fa02249828f4fd6b3e2a))

### Build & CI

- build(ui): regenerate ui/dist from the current dashboard source ([`e57a816`](https://github.com/centopw/RRouter/commit/e57a816e9fa8c3fbf9f13509637d5aefcd852fb1))

### Other Changes

- test(ui): keep the README capture specs out of the default browser suite ([`7ff0b94`](https://github.com/centopw/RRouter/commit/7ff0b94a16f1c94e8787ad038216024a8d40d91b))

## 0.45.0 — 2026-12-13

### Features

- feat: add pluggable Postgres + Redis high availability backend (#41) ([`1d94e5a`](https://github.com/centopw/RRouter/commit/1d94e5a748a842c9ffb56575c0e005500ab6ced3))
- feat: unify post-build Anthropic cache policy and preserve OpenAI prompt_cache_retention (#44) ([`71523ff`](https://github.com/centopw/RRouter/commit/71523ffd3a01eb24c12bc48771b7cde009404e45))
- feat(rtk): session-pinned RTK policy with prefix-watermark deduplication (#46) ([`09b3ebc`](https://github.com/centopw/RRouter/commit/09b3ebcbf807887aa975cdd5cdca64682f24cae7))
- feat(gateway): unify canonical response cache with SSE synthesis (#45) ([`e171d11`](https://github.com/centopw/RRouter/commit/e171d11d7f30e8104b9d845aca8a73483f2658ae))

### Bug Fixes

- fix(translate): send reasoning effort "none" when a client asks for "disabled" ([`d888daf`](https://github.com/centopw/RRouter/commit/d888daf7fb21edf023f16d5db9eb28ae2f889a35))
- fix(ui): validate admin token before navigation and add gate recovery (#57) ([`e4687ee`](https://github.com/centopw/RRouter/commit/e4687eeb5f1990a89ffbf8829fa3ecd57159b1cd))
- fix(rtk): gate dedup-log, keep tails, emit find basenames, and deduplicate build logs in O(N) (#39) ([`55e7c5a`](https://github.com/centopw/RRouter/commit/55e7c5a06c7099f4b0e6fb4d7630c5861b7276d0))
- fix(ui): advance paused system log cursor and gate hidden tab polling (#28) ([`dd6d071`](https://github.com/centopw/RRouter/commit/dd6d071084fa838ced11874b6984670f4fb7177e))

### Performance

- perf(models): add lightweight /api/models/count endpoint and index registry_list (#30) ([`d6f8035`](https://github.com/centopw/RRouter/commit/d6f8035305b04d2eff3517c303f2260cedb8d198))
- perf(gateway): maintain O(1) token totals and shard KeyCounters (#34) ([`d2439a8`](https://github.com/centopw/RRouter/commit/d2439a84e6fe446139d011e30c469194fbdd7460))
- perf(semantic-cache): defer body reads and score embeddings in place (#35) ([`055511e`](https://github.com/centopw/RRouter/commit/055511ef098c6f22f39b4158aaacac290fc3b19c))
- perf(store,gateway): route connection latency writes through batched Writer queue (#33) ([`ee7c4da`](https://github.com/centopw/RRouter/commit/ee7c4da4c34d2e9bd0fdd6175d62669985b7fd1d))
- perf(gateway): enable TCP_NODELAY on accepted client sockets (#32) ([`b0c463c`](https://github.com/centopw/RRouter/commit/b0c463ce7f34d268b4e7c501cd705ff8bc26fa94))
- perf(rrouter-rtk): index unique lines with HashMap in build_output (#27) ([`bb9d972`](https://github.com/centopw/RRouter/commit/bb9d972179a4282670204667bd1af9a85dbd170a))
- perf(store,gateway): batch team and eval queries on SQLite read pool (#31) ([`1ee83f5`](https://github.com/centopw/RRouter/commit/1ee83f5127e2f58b3254c9960eebea8e19c7cafc))

### Documentation

- docs(readme): bring the README up to 0.44.5 with fresh screenshots and a preview GIF ([`64290a6`](https://github.com/centopw/RRouter/commit/64290a6f34002bddbf054f26d54c0eddb80237ce))

### Build & CI

- ci: split cached PR builds from clean main releases (#59) ([`96b9cbd`](https://github.com/centopw/RRouter/commit/96b9cbd442e99d94be809d782e518d9c2214c33e))
- ci: harden checkout depth and run missing release, edge, and hardening tests (#56) ([`0a757ad`](https://github.com/centopw/RRouter/commit/0a757ad736e4b124c476812cf0b77b45de908483))
- ci(docker): normalize cargo-chef recipes, pin base images, and use GHCR registry cache (#54) ([`9cf68b0`](https://github.com/centopw/RRouter/commit/9cf68b04748671456ee66a1f57bf2c669eb41a3a))
- ci: add fast ci-e2e profile, Playwright caching, and failure diagnostics (#52) ([`4cf0892`](https://github.com/centopw/RRouter/commit/4cf089243113bedce7668e137e87693241bc02db))
- build(deps): bump actions/cache from 4 to 6 (#51) ([`72a3f74`](https://github.com/centopw/RRouter/commit/72a3f74f0c465d969f9ed5fa5e7a3d60aeb7d92c))
- ci: disable Dependabot auto-rebase and add job-level path filters (#49) ([`17cf280`](https://github.com/centopw/RRouter/commit/17cf28089796f6c8b8d0c402ae4c464586c37bfa))
- ci: cache Cargo crates from main for release builds (#38) ([`5d4e6ee`](https://github.com/centopw/RRouter/commit/5d4e6ee57eb36b2e3ba9783c7f41fdb767d58574))
- ci: build Linux binaries once and reuse across e2e, Docker, and release (#37) ([`7564b4d`](https://github.com/centopw/RRouter/commit/7564b4d7cfb922655d530269207d617cf48846a0))

### Other Changes

- Organize sidebar into domain groups, unify observability tabs, and share global search (#58) ([`b75ee91`](https://github.com/centopw/RRouter/commit/b75ee917bd697c09e0d6ba0e29f81c52abe125c9))
- Scope-partition semantic cache with canonical response storage (#50) ([`9cfbc0e`](https://github.com/centopw/RRouter/commit/9cfbc0e0abfaef46e12057561e63135767ab8a84))
- Eliminate duplicate planning and cache quotas and credentials by generation (#36) ([`70f597c`](https://github.com/centopw/RRouter/commit/70f597ce4225bb845756e597494d378df68d9910))
- Add TTL session leases with Rendezvous hashing fallback (#43) ([`3133d8b`](https://github.com/centopw/RRouter/commit/3133d8bc9ea48affc3ef2bd179ee25d71f3446ac))
- Consolidate integration test binaries with mold and argon2 optimization (#53) ([`e7d9892`](https://github.com/centopw/RRouter/commit/e7d98925dc5e3dc57f1a1de72eb86d0a555964aa))
- Match developer role in Caveman and compute affinity before injection (#47) ([`3a4532c`](https://github.com/centopw/RRouter/commit/3a4532c81e39bbc648933e00b61bde0b353a2913))
- Normalize cached token counts and cache-aware price ranking (#42) ([`6c70f14`](https://github.com/centopw/RRouter/commit/6c70f1495c9dc8c2f07f6bfcb8262a2452179614))
- Route hot cache, session, and usage reads through db_read (#29) ([`31cbee7`](https://github.com/centopw/RRouter/commit/31cbee783cec075823469e53055702147e5221c0))
- chore(ci): harden smoke scripts and workflow guardrails (#48) ([`2c526b8`](https://github.com/centopw/RRouter/commit/2c526b84723e747fe57e6f8946164a7345a34db3))
- Copy community providers into Docker build and enforce build checks (#40) ([`9ac7536`](https://github.com/centopw/RRouter/commit/9ac75368661830edc28291816f239f8a870716d4))

## 0.44.5 — 2026-12-13

### Bug Fixes

- fix(translate): complete the Responses stream and keep custom tool calls verbatim ([`060af02`](https://github.com/centopw/RRouter/commit/060af02b8dc69391a8e89e1c18cca03adb1e2250))

## 0.44.4 — 2026-12-12

### Bug Fixes

- fix(translate): keep the Codex CLI additional_tools items verbatim ([`4696aab`](https://github.com/centopw/RRouter/commit/4696aab9c352a3f096ec4eb1271f77d1389ccccb))

## 0.44.3 — 2026-12-12

### Bug Fixes

- fix(auth): track the Codex client version that names the current catalog ([`b9ae904`](https://github.com/centopw/RRouter/commit/b9ae904f7d6160c58f9035f33c521b14f9430a59))

## 0.44.2 — 2026-12-12

### Bug Fixes

- fix(ui): constrain Runtime settings to phone width ([`d891b0a`](https://github.com/centopw/RRouter/commit/d891b0afad01c2069af540278c832f6144adc447))

## 0.44.1 — 2026-12-11

### Bug Fixes

- fix(ui): keep settings runtime inside a phone-width viewport ([`75c44a6`](https://github.com/centopw/RRouter/commit/75c44a611e958dbb0a0c8cb53429218cb4224973))

## 0.44.0 — 2026-12-11

### Features

- feat(ui): Bento Gateway dashboard ([`8e38705`](https://github.com/centopw/RRouter/commit/8e3870575769fe85af0c394f2f0338aa26a022ac))
- feat(gateway): periodic model metadata sync and fetch from providers ([`c414e1e`](https://github.com/centopw/RRouter/commit/c414e1e6679049b0d4063ddcc384ea3576e17ed4))

## 0.43.0 — 2026-12-11

### Features

- feat: agent recipes, combo tiers and team-scoped model allowlists ([`a91b530`](https://github.com/centopw/RRouter/commit/a91b53047f29d119c7d8ac072feb49fce2661684))
- feat(gateway): replay a captured request against another model ([`8fcd4fa`](https://github.com/centopw/RRouter/commit/8fcd4fae4a42248f61d4bd350974c23f8e1a0c19))
- feat(gateway): external guardrail callout before and after dispatch ([`5ec6197`](https://github.com/centopw/RRouter/commit/5ec6197bd79ef3311f26c8fed0330e965631d6cc))
- feat(auth): Gemini CLI and Qwen Code OAuth sign-in ([`efb1d19`](https://github.com/centopw/RRouter/commit/efb1d19f933081abd4d85c41d25a6b4807678057))
- feat(ui): apply the RRouter Precision design system ([`94e5ac7`](https://github.com/centopw/RRouter/commit/94e5ac777312ec8195f0a1684c2d6cdfc89e714a))

### Bug Fixes

- fix(gateway): run the liveness probe whatever the boot interval ([`e06fb22`](https://github.com/centopw/RRouter/commit/e06fb22d1466468f6c835e8ae1b0a11d9267d458))
- fix(ui): draw the brand mark in the provided logo colours ([`7aadcab`](https://github.com/centopw/RRouter/commit/7aadcabd2f564a40d55e2a2128e0d1a602f212d6))
- fix(ui): pick the provider pricing currency from presets, enter 1 USD = N units ([`9bdf62f`](https://github.com/centopw/RRouter/commit/9bdf62f11af493a4da6c9c9eeec51e2e98c4c82e))

### Performance

- perf(gateway): serve routing config from a generation-keyed snapshot, async logging ([`fd9b22b`](https://github.com/centopw/RRouter/commit/fd9b22bfcd760d4beadda15947adb242dfeb8702))
- perf(store): drop SQLite global mem mutex, cache statements, expose config generation ([`2897c1c`](https://github.com/centopw/RRouter/commit/2897c1cd554758d363e05a78632a5d60599d89b1))

### Other Changes

- chore(ui): rebuild the dashboard bundle and surface map ([`ab6a0a6`](https://github.com/centopw/RRouter/commit/ab6a0a64870ada6bb82f84506700e638aefbeae4))

## 0.42.0 — 2026-12-11

### Features

- feat(routing): Ollama native support, routing rules, sticky and load-aware strategies, budget diversion ([`75a2f15`](https://github.com/centopw/RRouter/commit/75a2f156281ba3c14b79d8acb792730496d666dd))
- feat(gateway): wire retry policy, health, context fit, cache breakpoints, attribution and Retry-After ([`e0c1762`](https://github.com/centopw/RRouter/commit/e0c17623a94f1c90bba74dbfd6f18828258fc900))
- feat(ops): paid-path liveness probes, health and budget webhooks, usage attribution filters ([`a2e1ee4`](https://github.com/centopw/RRouter/commit/a2e1ee465a01637ee12ea9b90707d5a03545fa28))
- feat(translate): place Anthropic prompt-cache breakpoints automatically ([`a263fb2`](https://github.com/centopw/RRouter/commit/a263fb2f98ff8966cf0828786ede5483647d2aa3))
- feat(store): attribute usage to end users and tags ([`315886d`](https://github.com/centopw/RRouter/commit/315886dca4110c2768ffe3e43bb32b3c7a1225ff))
- feat(router): error-class retry policy, rolling candidate health, provider sort and context fit ([`bf40a29`](https://github.com/centopw/RRouter/commit/bf40a297fae05ea650976f4bbb176db06d7356c5))

### Bug Fixes

- fix(deploy): mount a writable /tmp under the read-only root filesystem ([`4809582`](https://github.com/centopw/RRouter/commit/480958222cddb4f95849996c978f4bf8a63e35c4))
- fix(ui): load the theme bootstrap from a file so the CSP allows it ([`46ba40c`](https://github.com/centopw/RRouter/commit/46ba40c9e0636729bf0ffad1890691b3c87170d2))
- fix(gateway): let internal probe and eval calls through auth, cache admission lookups ([`f3778da`](https://github.com/centopw/RRouter/commit/f3778da2cf050351e36dfdf30b1d5bab82b0da27))
- fix(store): keep SQLite temp data in memory and pool read-only connections ([`9cf2105`](https://github.com/centopw/RRouter/commit/9cf210534ca49f55c17f062201b2c0332f27eb29))
- fix(gateway): authenticate before admission, account for disconnects, drain usage on shutdown ([`07d3221`](https://github.com/centopw/RRouter/commit/07d32215309699964f5c5835be21b7f1d85441a7))
- fix(router): commit streams at the first real frame, bound timeouts and reads, epoch-bound breaker success ([`0717ed0`](https://github.com/centopw/RRouter/commit/0717ed0a026f0d69e6de73e24b98fd307d90e5f7))
- fix(translate): harden stream decoders against truncation, huge indices and lost signatures ([`538562a`](https://github.com/centopw/RRouter/commit/538562ab004936041a3fa2b08801daa78e34a99f))
- fix(store): run SQLite on the blocking pool with one bounded batched writer ([`389f48d`](https://github.com/centopw/RRouter/commit/389f48d7f6c0a2087caaabd01f5dd2de7cbb0890))

### Documentation

- docs(bench): record the post-pool benchmark run ([`7416dd5`](https://github.com/centopw/RRouter/commit/7416dd5078b632c5db9798615964e38097533557))
- docs: production plan, architecture, feature matrix, risk register, verification and maintenance ([`884f83d`](https://github.com/centopw/RRouter/commit/884f83de69dff648cf4a7a4124549674f025ce9c))

### Other Changes

- test(bench): add load generator, codec benches and the first baseline ([`33c9bb4`](https://github.com/centopw/RRouter/commit/33c9bb4cf690b60be98d40d6154cd218dd062ca4))
- test(gateway): add a chaos fault-injection harness and soak script ([`a86cd5f`](https://github.com/centopw/RRouter/commit/a86cd5f949bedf0fa951de1d352003aa52c33782))

## 0.41.1 — 2026-12-11

### Bug Fixes

- fix(deps): bump serde_json to 1.0.157 for RUSTSEC-2026-0659 and two related advisories ([`e9ee48b`](https://github.com/centopw/RRouter/commit/e9ee48ba5fd9873bfb899d029cc9917f4b5ad5d5))

## 0.41.0 — 2026-12-10

### Features

- feat(models): detect metadata and per-request, tiered and non-USD pricing from any provider model list ([`9372ba7`](https://github.com/centopw/RRouter/commit/9372ba70e681513b649bd9118c024fdc9215d667))
- feat(activity): show tokens per second in the request inspector ([`1a7635e`](https://github.com/centopw/RRouter/commit/1a7635efe6a01dd55eadf632a227e50dd67edc53))
- feat(models): probe model capacity and capabilities from the models page and provider import ([`28ebd05`](https://github.com/centopw/RRouter/commit/28ebd052a67d1631946343e737350ede67cec08b))

### Bug Fixes

- fix(reasoning): translate thinking budgets to the intended effort and clamp to supported levels ([`a9b1117`](https://github.com/centopw/RRouter/commit/a9b1117981ba452beec77f242cae583837d8a06f))
- fix(models): prune preset and combo entries of removed providers ([`98e869c`](https://github.com/centopw/RRouter/commit/98e869c7a91873a48f93ea10011ba73d62bd2e88))

### Performance

- perf(combos): keep a conversation on one round-robin member so provider prompt caches stay warm ([`25042f9`](https://github.com/centopw/RRouter/commit/25042f949a60781bf7cd8bd07305b6cde1aea0ad))

### Refactoring

- refactor: strip code comments, enforce the no-comments rule, and record rationale as ADRs ([`8bf3802`](https://github.com/centopw/RRouter/commit/8bf38023829c867594272e4ebe1684738e4b3ba4))

## 0.40.2 — 2026-12-01

### Bug Fixes

- fix(docker): copy the edge relay source into the build stage ([`22077b7`](https://github.com/centopw/RRouter/commit/22077b7aabc397b76a94c67a087866ba70e40f2a))

## 0.40.1 — 2026-12-01

### Bug Fixes

- fix(docs): regenerate surface map with the egress deploy guide ([`66ab284`](https://github.com/centopw/RRouter/commit/66ab2845a0678e8481f7e6393c78f40d809c37a5))

## 0.40.0 — 2026-12-01

### Features

- feat: custom providers own their name and code; edge egress pool (#19) ([`cf3f00b`](https://github.com/centopw/RRouter/commit/cf3f00bf1b69d7a3fc3d1ae644e1bf47a46f47dd))

## 0.39.0 — 2026-12-01

### Features

- feat(ui): redesign the operator console and resolve the UX review ([`fd33260`](https://github.com/centopw/RRouter/commit/fd33260351809a2566fd4f543537fbd4b0963c4c))
- feat(gateway): serve the dashboard under /app with SPA-safe routing ([`2bdfa72`](https://github.com/centopw/RRouter/commit/2bdfa726a7c849b709137c790e53170411d266d0))

### Other Changes

- chore(ui): ignore Playwright test results ([`5a18ed8`](https://github.com/centopw/RRouter/commit/5a18ed842ae0a23cd61af076462dbdf83a5687e5))

## 0.38.0 — 2026-11-25

### Features

- feat(ui): one surface map for every page, flags and CI check ([`adba9b2`](https://github.com/centopw/RRouter/commit/adba9b2cbf79dabdd2ddb6cf6030f7bf60380e2c))
- feat(naming): canonical model names, V49 backfill and request resolution ([`09c3b7c`](https://github.com/centopw/RRouter/commit/09c3b7c16239b6feb0352666851df4b142317df7))

### Bug Fixes

- fix(antigravity): stop sending sessionId in the cloudcode envelope ([`efa11e2`](https://github.com/centopw/RRouter/commit/efa11e283993b762e0c34cdaeec3dcab93e45986))

### Build & CI

- build(deps-dev): bump vite in /ui in the dashboard group (#12) ([`de872ca`](https://github.com/centopw/RRouter/commit/de872ca2493e6dbd0b93da66036f087239b798a9))
- build(deps): bump the rust group with 2 updates (#13) ([`2126e56`](https://github.com/centopw/RRouter/commit/2126e56f72ef5c1634cbe978935575854f53d824))

### Other Changes

- test(e2e): read the canonical group name from /v1/models ([`c64b60f`](https://github.com/centopw/RRouter/commit/c64b60fdc8aaf5142e7f186bfe91b5efbfb69049))
- chore(ui): rebuild the served bundle and refresh the surface map ([`4c541cb`](https://github.com/centopw/RRouter/commit/4c541cb4fbaaa00c86cb821c1fcc7609718b5d30))
- style: rustfmt the merged slices ([`9ab5d1f`](https://github.com/centopw/RRouter/commit/9ab5d1ffebc1ce36b002b192802832cad0d52518))

## 0.37.0 — 2026-11-25

### Features

- feat(ui): redesign providers page as cards with a status strip and configurable existing providers ([`f7295ce`](https://github.com/centopw/RRouter/commit/f7295ceefd2509e8f289e20770e0ed6e4bed24a0))

### Bug Fixes

- fix(free-mode): keep a teardown marker so the next state read does not re-discover the catalogs ([`375ed18`](https://github.com/centopw/RRouter/commit/375ed18af469e130a1ac803892081f824f6be67c))
- fix(free-mode): answer the enable toggle without waiting for the probe round ([`e3e8865`](https://github.com/centopw/RRouter/commit/e3e88654591803738bac714d0488c6bcac39ae7c))

### Other Changes

- chore(ui): rebuild the served bundle ([`075548b`](https://github.com/centopw/RRouter/commit/075548b1608aebd61f84e414fb8d8c822f6007cb))

## 0.36.0 — 2026-11-24

### Features

- feat(ui): redesign providers and models pages on shared Meter, KpiTile and HealthBadge ([`4b3ed5f`](https://github.com/centopw/RRouter/commit/4b3ed5f8833d2e304dc7ae29b38a9134252960cd))

### Other Changes

- chore(ui): rebuild the served bundle ([`ff44ed8`](https://github.com/centopw/RRouter/commit/ff44ed8077afc8e2b0ce907658ca66e6c5a37e27))

## 0.35.1 — 2026-11-24

### Other Changes

- style: cargo fmt ([`8218f63`](https://github.com/centopw/RRouter/commit/8218f636a384f3ef16d1a5254270628a9ff21061))

## 0.35.0 — 2026-11-24

### Features

- feat(ui): Usage page redesigned as **Usage Overview** — the providers table lists only providers/accounts whose quota RRouter actually tracks; KPI tiles, quota alerts, a breakdown donut, a trend chart and recent activity, with unrouted requests in a secondary per-reason disclosure
- feat(gateway): unrouted requests (failed before any provider was dispatched) now record a stable reason (`unknown_model`, `no_healthy_candidate`, `group_empty`, `auth`, `governance`, `budget`, `rate_limited`, …) in the new nullable `usage.unrouted_reason` column (migration V47); `GET /api/usage/summary` adds an `unrouted` object (`requests` plus a per-reason `reasons` list) on every grouping, additively
- feat(free-mode): vendored free-tier catalog `crates/rrouter-gateway/data/free-tiers.json` from [freellmapi](https://github.com/tashfeenahmed/freellmapi) at upstream `6daa81b` (MIT, notice in `data/LICENSE.freellmapi`); see `design/freellmapi-parity.md` for the one-command upstream diff
- feat(free-mode): whole-key free rule for Groq, Cerebras, Gemini and Mistral free-mode accounts, limited to models with a vendored row so a billed key never leaks a paid model into the free pool
- feat(free-mode): proactive provider daily caps (OpenRouter 1000/day) skip a drained account before spending an attempt
- feat(free-mode): retry hints read from 429/503/413 bodies (Gemini `RetryInfo.retryDelay`, "try again in Ns") drive the cooldown, and limits stated in error bodies are learned (only ever tightening the vendored baseline)
- feat(free-mode): per-model RPD/TPM/TPD limits with a daily park until UTC midnight; today's counters are rebuilt from usage rows after a restart

### Bug Fixes

- fix(free-mode): OpenRouter's `:free` platform `429` is classified as a provider-wide cooldown (falls over instead of retrying each free model) and the real reason is unwrapped from `metadata.raw` instead of "Provider returned error"
- fix(ui): Playground `/v1` calls send `x-admin-token` (same-origin only) so operators signed in with the admin token no longer get `403 key_scope`, which was a source of unrouted rows

### Known issues

- Gemini's free daily quota may reset at midnight Pacific time, but RRouter parks an exhausted Gemini model until the next UTC midnight; the two boundaries are 7–8 hours apart, so a parked Gemini model can come back before Google's reset (and hit `429` again) or stay parked for hours after it

## 0.34.1 — 2026-11-24

### Other Changes

- test(e2e): group models are advertised under the stable slug ([`9956577`](https://github.com/centopw/RRouter/commit/995657749f49f56bf148ecbd40f7ca47bbf30e3e))

## 0.34.0 — 2026-11-24

### Features

- feat(ui): redesign free mode, providers, models and usage; show requested vs routed model ([`8dda587`](https://github.com/centopw/RRouter/commit/8dda58786330fbc2dc7bf53d5b18b5adbf6ff24b))
- feat(routing): zero-config free mode, stable group slugs and per-key default group ([`2aa3c7d`](https://github.com/centopw/RRouter/commit/2aa3c7df59025fdbd3cc2a499173593165439847))

### Other Changes

- chore(ui): rebuild the served bundle ([`5d3b101`](https://github.com/centopw/RRouter/commit/5d3b101ac2da951ceaf806db7b37622b0e056b2a))

## 0.33.0 — 2026-11-23

### Features

- feat(ui): usage page leads with the limit, the pace and a forecast chart ([`a2042d9`](https://github.com/centopw/RRouter/commit/a2042d9b39a549e5b4a07a67576a06b6354b8b8d))
- feat(gateway): quota history endpoint, concurrent quota fetch, 35-day sample retention ([`a6e1d03`](https://github.com/centopw/RRouter/commit/a6e1d03644003f937c72eaa4477d3dbc07099495))

### Bug Fixes

- fix(deps): bump url to 2.5.9 for RUSTSEC-2026-0592 ([`1a6e515`](https://github.com/centopw/RRouter/commit/1a6e5150fd4d8c8bbb1a1d20dc77c05ecd63d6ce))

### Performance

- perf(store): let usage and compression range filters use the ts index ([`12b97fe`](https://github.com/centopw/RRouter/commit/12b97fe4108d23d01bd9372a3af7295852576a4b))

### Build & CI

- ci: release builds the dashboard itself instead of trusting the committed bundle ([`98cdf4d`](https://github.com/centopw/RRouter/commit/98cdf4dfee870d23c57ef151447ef4b8c05c1cfa))
- ci: audit stays a visible check but no longer gates image publish ([`ceaf381`](https://github.com/centopw/RRouter/commit/ceaf38168e35dc8b0b70a5bed4edb98cb1daa590))
- ci: build and test each commit once; re-tag instead of rebuild on release ([`6a70fe7`](https://github.com/centopw/RRouter/commit/6a70fe7a82a95ae7ec8279030b6a4e96d03f3c03))

### Other Changes

- chore(ui): rebuild the served bundle ([`d5d0629`](https://github.com/centopw/RRouter/commit/d5d06299f26743ebd2d38e5a911eae7df60d797c))

## 0.32.0 — 2026-11-21

### Features

- feat(proxy): route every account's calls through its own egress proxy ([`6429ce1`](https://github.com/centopw/RRouter/commit/6429ce191aadb8358d862e9fed432a4932cbee3c))
- feat(free-mode): import document, discovery and admin CLI ([`e2e230c`](https://github.com/centopw/RRouter/commit/e2e230cbb5d93ac96cf30a6c246be4aa9c72a56b))
- feat(router): reserved free refs and anti-rate-limit rotation ([`3a2fb54`](https://github.com/centopw/RRouter/commit/3a2fb5470c4684b5b84b90ca477a8ca5a001f993))
- feat(ui): free-mode dashboard with document import and model selection ([`db836c0`](https://github.com/centopw/RRouter/commit/db836c01a948bad43d8cdef806d8d63e4b52eed6))
- feat(free-mode): per-account proxy credential and free-mode storage ([`881750f`](https://github.com/centopw/RRouter/commit/881750fb61ea3746831819a11ce4013ae797210f))
- feat(ui): show a provider refusal as its own badge, not as a disable ([`f9a5357`](https://github.com/centopw/RRouter/commit/f9a535753560e0b86587709a60f0c81c7a8b32ef))
- feat(ui): map connection refusal tokens to copy and severity ([`f5dc25e`](https://github.com/centopw/RRouter/commit/f5dc25e2c167a1bf0849f099afac5e75847a8c28))
- feat(store,gateway): persist the reason for a recoverable account refusal ([`9249ef5`](https://github.com/centopw/RRouter/commit/9249ef534c6fafe9663d5d28bcc17dff3470ccef))
- feat(gateway): retire claude accounts on an entitlement refusal ([`954637e`](https://github.com/centopw/RRouter/commit/954637e02260dcac2db2bf32d470a9ac429e1267))
- feat(core,translate): classify Claude subscription refusals ([`5adc900`](https://github.com/centopw/RRouter/commit/5adc9001c1ff214bec77c645c69973e708c488f8))
- feat(gateway): refresh once and retry on a pre-stream 401 ([`9e4e719`](https://github.com/centopw/RRouter/commit/9e4e71934571c42bf1c24a2d9eb543c4caf9a978))
- feat(auth): refresh a credential the upstream rejected ([`f74726a`](https://github.com/centopw/RRouter/commit/f74726a1a6aec28faa27dfc17de707470fb26f5c))
- feat(gateway): retire permanently-refused accounts ([`7015a16`](https://github.com/centopw/RRouter/commit/7015a1671165cb146c624e5c9329ff876028be39))
- feat(translate): classify upstream account refusals ([`b14980f`](https://github.com/centopw/RRouter/commit/b14980fdfb6d5b2acea96e6e026497921d99e015))
- feat(ui): provider cards and live tryout on Search, Rerank, Embeddings ([`22f4248`](https://github.com/centopw/RRouter/commit/22f4248eef13327ebbcbb924fb6500d12ae36ed0))
- feat(compression): record and surface what compression removed ([`57b8fef`](https://github.com/centopw/RRouter/commit/57b8fef8ae35db7b4b3de31715b46bf9554cc1b3))
- feat: compression page, capability defaults, and appearance settings ([`00de2e1`](https://github.com/centopw/RRouter/commit/00de2e101a33b08836e8610a49ddaa6c880b5c86))

### Bug Fixes

- fix(free-mode): discovery leaves through the account's proxy; prove account rotation ([`17b6467`](https://github.com/centopw/RRouter/commit/17b6467a8c0cd60fcf2b5f0d3296fc84b104da93))
- fix(auth): refresh the OAuth override cache on demand ([`5315216`](https://github.com/centopw/RRouter/commit/5315216355264200e97a321d7a757e16580f78dc))
- fix(gateway): bench and retire an account refused inside a stream ([`6fb1b8a`](https://github.com/centopw/RRouter/commit/6fb1b8a14ca5667f7f7754f391c88da76250f769))
- fix(antigravity): derive wire marker and platform enum from one identity ([`f9e7cc5`](https://github.com/centopw/RRouter/commit/f9e7cc5dc6ed5f8e2263e92b2fb1e5592dea7dd3))
- fix(translate): never repair away the CCA envelope's identity fields ([`d5850ad`](https://github.com/centopw/RRouter/commit/d5850adb9eb2c3a19d1372cf52b4c22658e6c05b))
- fix(ui): consolidate Quick start into one card with modals ([`44aa35e`](https://github.com/centopw/RRouter/commit/44aa35e93ba8fcb657865f50e6870a1330ac6a64))

### Documentation

- docs(gateway): retire-on-refusal write is retried; record the mid-stream rule ([`a8d7e28`](https://github.com/centopw/RRouter/commit/a8d7e28de864b27c0302bc6e69c969f7f33056b1))
- docs: describe compression effectiveness and the capability catalog ([`5b56d13`](https://github.com/centopw/RRouter/commit/5b56d13bec8edb0606264b6d4dc40aacb8e42563))

### Build & CI

- build(deps): bump the dashboard group in /ui with 5 updates (#10) ([`7ea3f27`](https://github.com/centopw/RRouter/commit/7ea3f27306a8719115996d906962b7708e966304))
- build(deps): bump the rust group across 1 directory with 3 updates (#11) ([`e7f2ebb`](https://github.com/centopw/RRouter/commit/e7f2ebb67de1041545f0358944031e7d72a8ef6f))

### Other Changes

- test(free-mode): treat any non-200 state read as blocked, not a failure ([`b831b46`](https://github.com/centopw/RRouter/commit/b831b4645fec03e3abf80cfa2d81175c8986a554))
- test(free-mode): acceptance harness for import, discovery and free routing ([`ff3272d`](https://github.com/centopw/RRouter/commit/ff3272dfbcf476e1a41e97ac060a4a4bad7e3613))
- test(store): pin free-mode upsert, ordering and document round-trip ([`95d9f57`](https://github.com/centopw/RRouter/commit/95d9f572a02439f55f9844009deacbe079ae1934))
- merge fix/test-temp-dirs ([`97098a8`](https://github.com/centopw/RRouter/commit/97098a8e45220fb1660fa2cb02cb1258cddf1343))
- test(gateway): give the remaining temp-dir helpers the same guard ([`68ad62d`](https://github.com/centopw/RRouter/commit/68ad62d9aa2348a05cbc95aa1c208757f047eb98))
- test(gateway): hold the temp data dir in the test harnesses ([`d438a12`](https://github.com/centopw/RRouter/commit/d438a12fad684d9246415f30e33aa9e57b00d897))
- test(gateway): add a shared temp data-dir guard for the integration tests ([`2997acd`](https://github.com/centopw/RRouter/commit/2997acda41215ee55ab8e925041f24ad77c600da))
- merge fix/refusal-badge ([`d02a375`](https://github.com/centopw/RRouter/commit/d02a375c1739c404cb4d52a954e4659e6ec9da7f))
- merge fix/verify-reason-persist ([`b37457f`](https://github.com/centopw/RRouter/commit/b37457f279f7a6666363b08881d6bb9fa06ce869))
- merge fix/cca-stream-retire ([`d455d2b`](https://github.com/centopw/RRouter/commit/d455d2b9405420223a7aa9c266d439b2f7304af8))
- chore(ui): rebuild the served bundle ([`7f56c38`](https://github.com/centopw/RRouter/commit/7f56c383d9c14fc21cb7474f2280a24b74b1ce1d))
- test: a recoverable refusal is recorded and still routable ([`d273d15`](https://github.com/centopw/RRouter/commit/d273d15752cd07b16c7f5fde3dc5bf81e87a66a9))
- merge fix/cc-401-refresh ([`89f26b5`](https://github.com/centopw/RRouter/commit/89f26b5e67df6d225026cbba5f3bf60fe85796e0))
- merge fix/cc-refusal-taxonomy ([`de0c8ab`](https://github.com/centopw/RRouter/commit/de0c8ab0a49504e07760102c68c7353b2eafda9c))
- test(antigravity): keep provider wording out of assertion sinks ([`c74555c`](https://github.com/centopw/RRouter/commit/c74555c5653acb8863a8946531e99eecf52ace38))
- merge fix/ban-classification ([`badaa37`](https://github.com/centopw/RRouter/commit/badaa37cae2fdf39a78a3e2da26993c0d1f8d1c7))
- merge fix/identity-consistency ([`0daf254`](https://github.com/centopw/RRouter/commit/0daf254a3aac852404ed4014cb1f01d8b0426a06))
- merge fix/envelope-repair ([`d778e18`](https://github.com/centopw/RRouter/commit/d778e1878ac9a839484e3a914432489ee386ab09))

## Unreleased

### Features

- **Compression effectiveness.** Every request whose body compression changed now records
  one row in `compression_events` (schema V42: request, key, team, RTK bytes in and out,
  Caveman injected) and `GET /api/compression/stats?hours=&team_id=` aggregates them over
  a window of up to a year. Counters are tool-result text bytes only; saved tokens are
  estimated at ~4 bytes per token, never a tokenizer run. The rows follow usage retention.
  The Compression page gains an Effect card (24h/7d/30d) and Activity a one-line readout,
  shown only when the window has events. See [Compression → Effectiveness](docs/COMPRESSION.md#effectiveness).
- **Compression page and Caveman.** Compression settings now live under one `compression`
  key (`rtk`, `caveman`, `caveman_level` of `lite`/`full`/`ultra`) and move to their own
  ROUTING → Compression page. RTK keeps its on-by-default behaviour and a legacy flat `rtk`
  is still read, never written. The new Caveman method appends an idempotent terse-output
  instruction to the system slot of OpenAI Chat, OpenAI Responses and Anthropic Messages
  bodies after RTK, fails open on unexpected shapes, is bypassable with
  `x-rrouter-caveman: off`, and is counted as `rrouter_caveman_injected_total`. See
  [Compression](docs/COMPRESSION.md).
- **Capability catalog and live tryout.** ROUTING → Search, Rerank and Embeddings now list
  every provider that serves the capability as a card with its connected state and active
  account count, a Connect link that opens the add-provider flow on that provider
  (`/providers?add=<id>`) and a Manage link for connected ones. Each card opens a drawer
  holding a session-scoped gateway key, an editable model ref prefilled per capability, and
  a tryout that calls `/v1/search`, `/v1/rerank` or `/v1/embeddings` for real, showing
  status, latency, `x-request-id` and the body, plus a copyable curl with a
  `$RROUTER_API_KEY` placeholder. Search offers `web` only; news and images are disabled
  rather than silently dropped. See
  [API → Capability defaults](docs/API.md#capability-defaults).
- **Capability defaults.** Search, rerank and embeddings accept a stored provider/model
  default (`capability_defaults`, deep-merged by `PUT /api/settings`, null or a trimmed
  reference of at most 200 characters) used only when the request omits that field. New
  admin `GET /api/capabilities` lists the defaults and the providers that serve each
  capability; three dashboard pages (ROUTING → Search, Rerank, Embeddings) edit them with
  advisory suggestions and accept free text. See
  [API → Capability defaults](docs/API.md#capability-defaults).
- **Appearance and runtime settings cleanup.** An Appearance settings tab now owns color
  mode and display density (per browser, applied immediately), replacing the sidebar and
  command-palette toggles. The sidebar footer shows the running app version from `/health`.
  On Runtime, captured-body retention moves into the Request capture card, so Stored
  history no longer edits the same setting; each card saves only its own keys.

### Bug Fixes

- **A refusal inside a `200` stream benches the account.** A Cloud Code Assist (or Claude)
  refusal that arrived as an error frame in an already-open stream was classified and, for
  the permanent classes, retired — but it was never booked against the breaker, and the
  dispatcher's stream wrapper settled it as a *success* on drop. A `VALIDATION_REQUIRED`
  account therefore kept being selected after it had just said it could not serve. The
  terminal-error carrier now settles the upstream body first and records the refusal with
  the provider's own status for every class, retiring only the permanent ones. The
  retirement write is also retried (3 attempts) and logged at `error` when it is lost,
  instead of a single best-effort attempt whose failure only appeared as traffic the
  provider kept refusing.
- **Suspended Antigravity accounts leave rotation.** Cloud Code Assist refusals are now
  classified instead of flattened into a translation error: a `TOS_VIOLATION` answer (or
  the "service has been disabled in this account" wording) retires the connection —
  `is_active = 0` plus the new `connections.refusal` token (schema V43) — so it stops being
  a candidate for every model and the client gets a `403 account_suspended` naming the
  suspension. A `VALIDATION_REQUIRED` / "Verify your account to continue" answer is
  recoverable and never retires the account. Neither class is retried on the same account
  within a request. See [Providers → Google Antigravity](docs/PROVIDERS.md#google-antigravity-cloud-code-assist).
- **Claude subscriptions: entitlement is not a throttle.** The subscription gate's
  `429 {"type":"error","error":{"type":"rate_limit_error","message":"Error"}}` was cooling
  the account down and re-probing it forever, because it wears a rate limit's status. It
  is now classified as an **entitlement** refusal — as are "This credential is only
  authorized for use with Claude Code", "Third-party apps now draw from your extra usage"
  and `403 "Request not allowed"` — and the connection is retired (`is_active = 0`,
  `connections.refusal = account_not_entitled`) with a `403 account_not_entitled` naming
  the entitlement rather than a suspension. Disabled accounts and organizations stay
  `account_suspended`; a rejected client version is `client_version_rejected` (`502`, the
  account is kept — the fault is this build's); a `429` carrying `anthropic-ratelimit-*`
  headers, `overloaded_error`/`529`, any `5xx` and a revoked `401` never classify. An
  `event: error` frame inside a `200` stream is classified the same way and retires the
  account too. See [Providers](docs/PROVIDERS.md#providers).

## 0.31.0 — 2026-11-18

### Features

- feat(ui): expose stored-history retention in Runtime settings ([`10b9355`](https://github.com/centopw/RRouter/commit/10b9355fb9c747e1126f8de17af48f6d4cd48c49))
- feat(settings): give every stored artifact its own switch and lifetime ([`471c126`](https://github.com/centopw/RRouter/commit/471c12699d4116d2efd0f5511db3f72c92d7df1d))

### Other Changes

- chore(ui): rebuild the served bundle ([`b782e30`](https://github.com/centopw/RRouter/commit/b782e30bd3f6463d1f8975b9dcbca241a6a53443))

## 0.30.0 — 2026-11-18

### Features

- feat(ui): ask for a GitHub star in the sidebar and above every page ([`794805d`](https://github.com/centopw/RRouter/commit/794805d825826da46997385d8666f07294013f29))

### Bug Fixes

- fix(usage): attribute a failed request to the account that answered ([`996fccf`](https://github.com/centopw/RRouter/commit/996fccf5fc6b4be78bb856538d2e33e7ee9bfdd2))

### Other Changes

- chore(ui): rebuild the served bundle ([`e6877f4`](https://github.com/centopw/RRouter/commit/e6877f4a67b9f2995b92898047f3ea6a83c4c9aa))

## 0.29.1 — 2026-11-18

### Bug Fixes

- fix(providers): carry the client fingerprints the upstreams gate on ([`98ac8f5`](https://github.com/centopw/RRouter/commit/98ac8f5c77921bce6b1ad2c1c5bd95bbdb584a39))

## 0.29.0 — 2026-11-18

### Features

- feat(ui): page every table, keep rows on one line, stop columns moving ([`060d5d6`](https://github.com/centopw/RRouter/commit/060d5d69693b9d4897d45218e8de8ff86599558b))
- feat(logging): delete log rows and opt-in request/response capture ([`2522d62`](https://github.com/centopw/RRouter/commit/2522d62b11071a52824b6f636f88baa44d8209b6))

### Bug Fixes

- fix(audit): record the real client address for every audited handler ([`fa9378d`](https://github.com/centopw/RRouter/commit/fa9378dcd171ae51f3bf1cf41deae19c35cb3ea3))

### Other Changes

- chore(ui): rebuild the served bundle ([`dde05bf`](https://github.com/centopw/RRouter/commit/dde05bf8a119dbc450fa6a8e4e40420bdd9660f2))

## 0.28.0 — 2026-11-18

### Features

- feat(ui): flatten dashboard navigation and reduce colour to signal ([`4c6f805`](https://github.com/centopw/RRouter/commit/4c6f805f43e924eec556ddefffd319e1ae4a52db))
- feat(usage): exact per-connection aggregates and key last-used ([`86880ad`](https://github.com/centopw/RRouter/commit/86880ad58210680a5617d7874f5f142b38aae9fd))

## 0.27.0 — 2026-11-18

### Features

- feat(ui): overhaul design system, navigation hubs, and modular page drawers ([`21be296`](https://github.com/centopw/RRouter/commit/21be2967171fb19795eed7629d572c21136e8112))
- feat(models): per-member combo metadata and first-class combo rows ([`4c29869`](https://github.com/centopw/RRouter/commit/4c2986967f46174815cb12a7e4cff3e9552a89c7))

### Documentation

- docs(design): models/combo redesign plan and providers plan ([`b5d913a`](https://github.com/centopw/RRouter/commit/b5d913a98f087f943aa246ea042f65645d2f2d27))

## 0.26.0 — 2026-11-17

### Features

- feat: provider shorthand codes and operator-defined providers ([`d7f871a`](https://github.com/centopw/RRouter/commit/d7f871a7e596769f651991e7a641573a38874474))

## 0.25.0 — 2026-11-17

### Features

- feat: request context in activity and provider-pinned model refs ([`e89ea7a`](https://github.com/centopw/RRouter/commit/e89ea7a1ceb42120a8afbbcb6fe8435e24a5cc28))

## 0.24.1 — 2026-11-16

### Bug Fixes

- fix(ui): replace the live-routing status dot and inset the usage bar ([`1bed177`](https://github.com/centopw/RRouter/commit/1bed1778891cc7a9b751f3695f609f4237163c79))

### Other Changes

- chore(ui): rebuild dashboard bundle ([`f8b52a2`](https://github.com/centopw/RRouter/commit/f8b52a20406d060d28b7f6ac0beb1ddae4507081))

## 0.24.0 — 2026-11-16

### Features

- feat(quota): read OpenCode Go plan usage ([`fec496e`](https://github.com/centopw/RRouter/commit/fec496e))

## 0.23.3 — 2026-11-16

### Features

- feat(proxy): preserve Remote Compaction V2 opaque items ([`288cd9e`](https://github.com/centopw/RRouter/commit/288cd9e0ac4960ff328e073d9d384e15a1580fa3))

## 0.23.2 — 2026-11-16

### Bug Fixes

- fix(ui): space quick-start cards and pad the steps ([`e85200a`](https://github.com/centopw/RRouter/commit/e85200a60f034708c310ead9b36791499588934c))

## 0.23.1 — 2026-11-16

### Bug Fixes

- fix(ui): configure API keys in the quick-start drawer ([`fc82bfe`](https://github.com/centopw/RRouter/commit/fc82bfeed1a3186accd92ed4e7e32305c20efb44))

## 0.23.0 — 2026-11-16

### Features

- feat(auth): add OpenRouter OAuth PKCE sign-in ([`9cfd0de`](https://github.com/centopw/RRouter/commit/9cfd0dec743871df61e46a57710287097e05be08))

### Other Changes

- test(gateway): cover OpenRouter OAuth start ([`650c7d7`](https://github.com/centopw/RRouter/commit/650c7d78b6253fdf91c2568d6caed0fac7b55231))

## 0.22.0 — 2026-11-16

### Features

- feat(ui): create and paste API keys on quick start ([`a11592e`](https://github.com/centopw/RRouter/commit/a11592e858d37ab46b0e49cb216caa01f4f35303))

## 0.21.2 — 2026-11-16

### Bug Fixes

- fix(ui): prefer an OpenAI GPT model in OpenAI guides ([`4224162`](https://github.com/centopw/RRouter/commit/422416294ed83c49f4d385933b12081fe740cae1))

## 0.21.1 — 2026-11-16

### Bug Fixes

- fix(ui): choose a model that matches the selected wire format ([`32e2966`](https://github.com/centopw/RRouter/commit/32e29666c605c9f807627d7426edf2ff3c3c773e))

## 0.21.0 — 2026-11-16

### Features

- feat(ui): turn quick start into a platform-driven setup guide ([`8798e7f`](https://github.com/centopw/RRouter/commit/8798e7f7126f789bfae528b6dc762f5bf2e554f4))

### Other Changes

- chore(ui): wire quick start route and rebuild dashboard assets ([`f4a7afb`](https://github.com/centopw/RRouter/commit/f4a7afb91807d02d285788a4e7d13f6022301f04))

## 0.20.0 — 2026-11-16

### Features

- feat(ui): add connection guides and provider compaction metadata ([`f4f5307`](https://github.com/centopw/RRouter/commit/f4f53070cc9d851e4ef93909a88be89e39af86b8))

### Documentation

- docs(providers): note server compaction pass-through ([`84ef22f`](https://github.com/centopw/RRouter/commit/84ef22fe609a53fc9c088fa6b19c61f4d02e0f9b))

## 0.19.0 — 2026-11-16

### Features

- feat(scripts): choose releases by bump type from the latest tag ([`aee8ad2`](https://github.com/centopw/RRouter/commit/aee8ad24c79f60f02ad877a2c4af785f601db4dd))

## 0.18.2 — 2026-11-16

### Bug Fixes

- fix(ui): keep narrow routing cards inside the canvas ([`672e087`](https://github.com/centopw/RRouter/commit/672e0873f4e8783256fbb06248660caeb6ae2c20))

## 0.18.1 — 2026-11-16

### Bug Fixes

- fix(ui): match the keys status filter to the visible badge ([`e7a4c56`](https://github.com/centopw/RRouter/commit/e7a4c560c21e09ea6d988906711bd70adfb3f225))

## 0.18.0 — 2026-11-16

### Features

- feat(ui): make live routing interactive and polish keys ([`d11c1a2`](https://github.com/centopw/RRouter/commit/d11c1a27b22ee25fd205c6831665633b890c548c))

## 0.17.0 — 2026-11-16

### Features

- feat(ui): group models and add thinking controls ([`7970422`](https://github.com/centopw/RRouter/commit/7970422fee088633b3b6a005f8f9b651082fdeaa))

### Bug Fixes

- fix(models): keep explicit reasoning flags and combo levels conservative ([`8ce09b2`](https://github.com/centopw/RRouter/commit/8ce09b2d7d3127fdc09ff0222f7de47943ece2d6))

## 0.16.1 — 2026-11-16

### Bug Fixes

- fix(upstream): refuse a catalog with no routable rows ([`b1cb4ba`](https://github.com/centopw/RRouter/commit/b1cb4ba2163de82a6093af920b596e7d3dc87c9a))
- fix(ui): repair models density, activity trends and first login ([`298c032`](https://github.com/centopw/RRouter/commit/298c03284b1e2ee006178da4f7f109cc474646c8))
- fix(ui): repair models density, activity trends and first login ([`464554b`](https://github.com/centopw/RRouter/commit/464554b8933bf38a7a7e7267ba24cce2efaaf25f))

## 0.16.0 — 2026-11-15

### Features

- feat(ui): unify models page and split routing navigation ([`ca73122`](https://github.com/centopw/RRouter/commit/ca731221fa5ddbdbf13dab3016f8001a0b31e3f4))

## 0.15.1 — 2026-11-13

### Bug Fixes

- fix(cca): adapt JSON Schema type unions in tool parameters for the Gemini proto ([`f8613f4`](https://github.com/centopw/RRouter/commit/f8613f47852f05023a4290d9d00b1a297bda3931))

## 0.15.0 — 2026-11-13

### Features

- feat(qoder): accept a personal access token via job-token exchange ([`18e8464`](https://github.com/centopw/RRouter/commit/18e8464f4e0b254a1a0e77dec5ed040a7d506522))
- feat(qoder): first-class Qoder subscription provider with COSY signing ([`dcf7c0a`](https://github.com/centopw/RRouter/commit/dcf7c0aaf72c02843a10d47f9583f35074cb15ec))
- feat(qoder): first-class Qoder provider over its COSY-signed agent wire ([`6f639d8`](https://github.com/centopw/RRouter/commit/6f639d87ea4ea151b4840709cc22f663b74d2ae1))

## 0.14.0 — 2026-11-13

### Features

- feat(providers): let operators rename provider accounts ([`45505e7`](https://github.com/centopw/RRouter/commit/45505e7cf8208b9b512fbd996fa406eca36dfd99))
- feat(providers): let an operator name a connection account ([`df420af`](https://github.com/centopw/RRouter/commit/df420af56bdea1444ad705c444a9fba22d20aa76))

### Bug Fixes

- fix(cca): repair envelope fields the upstream rejects ([`3edeafd`](https://github.com/centopw/RRouter/commit/3edeafd42b3dff7ad48d3f60144eaf720cfb9095))
- fix(cca): repair an envelope field the upstream rejects instead of always sending it ([`6d31327`](https://github.com/centopw/RRouter/commit/6d3132724b6edb4f5055b3e275fcda43906b0b68))

### Refactoring

- refactor(ui): split Routing > Models into Active, Registry and Names views ([`3819e5d`](https://github.com/centopw/RRouter/commit/3819e5de2819f0d341b05707ee95e40ac1772e4f))
- refactor(ui): split Routing → Models into Active, Registry and Names ([`bdb74a5`](https://github.com/centopw/RRouter/commit/bdb74a57e99033686c01a361a8b53bf94e13f962))

### Build & CI

- build(ui): rebuild dist with the models views and account rename ([`06fbecf`](https://github.com/centopw/RRouter/commit/06fbecff4e69b06ec7281a8e8fd324cb6c2bd921))

## 0.13.1 — 2026-11-12

### Bug Fixes

- fix(deps): drop the RustCrypto RSA stack for the AWS-LC HS256 backend ([`340ea24`](https://github.com/centopw/RRouter/commit/340ea2409ab865003e55772768516a57e2778a31))
- fix(deps): pin jsonwebtoken to the aws_lc_rs backend to drop the rsa stack ([`7f4d1c7`](https://github.com/centopw/RRouter/commit/7f4d1c71359e5effa080c852322d84c01f7aad7d))

## 0.13.0 — 2026-11-12

### Features

- feat(playground): give the playground its own gateway key and prompt enhancer ([`600aa3f`](https://github.com/centopw/RRouter/commit/600aa3fae75c2f1eaf836cd26cea47f8b899e17e))

### Bug Fixes

- fix(playground): let the admin token admit the playground key ([`5f93f01`](https://github.com/centopw/RRouter/commit/5f93f01b24551789e222c665717c0d8b47bc0513))
- fix(playground): admit the admin token as admin authority for /v1 ([`53a1b1f`](https://github.com/centopw/RRouter/commit/53a1b1fb89dbbb8408419f166b0db47a0efe1fe4))
- fix(update): drop update state cached by another build ([`e471161`](https://github.com/centopw/RRouter/commit/e4711613996ee3debbf315fae51cd2355f81693f))

### Build & CI

- build(ui): rebuild dist with the playground key and update card changes ([`f4f1325`](https://github.com/centopw/RRouter/commit/f4f132541be71ad208266e03a3faf7274afebb35))

## 0.12.2 — 2026-11-12

### Bug Fixes

- fix(update): compare release SemVer and surface updates in the sidebar ([`64afdbd`](https://github.com/centopw/RRouter/commit/64afdbd63c89012c8db2074c47946ba14a8b20cc))
- fix(release): refuse untracked files before publish ([`b357c2c`](https://github.com/centopw/RRouter/commit/b357c2c956c7a4857b4c216305094703fb125bbe))

### Other Changes

- chore: track the wiki sync tool and ignore dogfood output ([`8595bf4`](https://github.com/centopw/RRouter/commit/8595bf45de28336711614e6e8372f51498ad16a9))

## 0.12.1 — 2026-11-12

### Bug Fixes

- fix(auth): ship the built-in Antigravity OAuth client ([`191cd86`](https://github.com/centopw/RRouter/commit/191cd86b1e9356db6616a6fc28d08b8a4b2588fc))
- fix(release): track the reasoning translator module ([`5a16692`](https://github.com/centopw/RRouter/commit/5a16692e22131535dcba80bc72f5f6c27faaeb06))

## 0.12.0 — 2026-11-12

### Features

- feat(reasoning): normalize thinking effort across dialects ([`fbdabd8`](https://github.com/centopw/RRouter/commit/fbdabd834619005e81aaa834b66de8a86424a9d4))

## 0.11.0 — 2026-11-11

### Features

- feat(models): group-qualified ids, routing and access grants ([`ffb5f53`](https://github.com/centopw/RRouter/commit/ffb5f5378758d7de5e477dc5702c151751aaf5eb))

### Build & CI

- ci(release): validate version carriers at the tag ([`11811b5`](https://github.com/centopw/RRouter/commit/11811b57f524d1531fb8cc442fe0cc377cbdff20))

## 0.10.0 — 2026-11-11

### Features

- feat(ui): make copy fields selectable and add model reference copy ([`f8b409c`](https://github.com/centopw/RRouter/commit/f8b409c1c50e1130801ac1515179c295d497d56a))
- feat(release): derive version and notes from conventional commits ([`46fa832`](https://github.com/centopw/RRouter/commit/46fa8323d3d476c7f21cac0997db953530a4c23b))

### Bug Fixes

- fix(release): stage tracked carriers with git add -u ([`4c45954`](https://github.com/centopw/RRouter/commit/4c45954ac58199476cc7c6a1bcfff56135b7b943))

### Other Changes

- test(release): cover patch numbers above 100 ([`cee874f`](https://github.com/centopw/RRouter/commit/cee874f94e92662d8a602681a41928c941051606))

## 0.9.0 — 2026-11-11

### Changed
- `/v1/models` identifies provider models as `provider/model` (the same reference routing
  accepts) and keeps the bare id in `model`. Aliases and combos keep their bare names. This
  is a breaking change for clients that expected the bare id in `id`; `GET /v1/models/{id}`
  still accepts either spelling and returns the canonical `provider/model` id.
- Bare ids no longer fuzzy-match across unrelated families. Dotted version segments stay in
  the model core, so `deepseek-v4.1-flash` is treated as an unknown id and tried against
  active providers instead of pinning itself to unconnected DeepSeek catalog entries. This
  removes the `no eligible upstream … resolved to 3 provider/model target(s)` 404 for bare
  requests that a connected aggregator (for example OpenCode Go) actually serves.

## 0.8.0 — 2026-11-11

### Added
- `/v1/models` and `/v1/models/{id}` entries now carry model metadata: `name`,
  `context_window`/`context_length`, `max_output_tokens`/`max_completion_tokens`,
  `input_modalities`, `output_modalities`, the nine capability flags in camelCase,
  provider-published `effort` and `api_capabilities`, and `deprecated` when known.
  The OpenAI list shape stays additive and unchanged for clients that ignore the fields.
- Provider `/models` fetches now keep native metadata instead of only ids: DeepSeek-style
  top-level limits and modalities, and 9router-style `capabilities` with
  `thinkingFormat`/`thinkingRange` are normalized and stored. An id-only list (OpenAI)
  still works and is enriched from models.dev or operator rows.
- Alias entries borrow their target's metadata. Combo entries advertise the conservative
  intersection of their members: smallest context/output and only capabilities every
  member supports; an unresolved member leaves the combo metadata unknown.

## 0.7.3 — 2026-11-11

### Fixed
- The Activity failing-model alert can be dismissed; the dismissal lasts for the tab and
  clears once the incident resolves, so a later recurrence alerts again. Its primary action
  now opens **Logs** with the failing model, error status and current range preselected, and
  the dead-end **Combos** link is gone.
- **Logs** accepts `status`, `provider`, `model` and `range` deep links. A deep-linked
  provider or model the catalogue does not list stays visible in its select instead of
  snapping back to "All".

## 0.7.2 — 2026-11-11

### Fixed
- OpenCode and OpenCode Go requests now send a stable `x-opencode-session` derived from the
  conversation affinity, fixing `400 MissingSessionID` on OpenCode Go.
- Group headings use the same horizontal padding and border treatment as the grouped table.

### Changed
- The default model preset now controls `/v1/models` discovery: hidden items are omitted,
  a group toggled off is omitted with its models, and `auto_include_new: false` drops models
  the preset never names. Routing is unchanged; hidden models still work when named.
- The group manager can add or remove models directly for a custom group, with a filter.
  Aliases and combos are listed there and in a new **Aliases & combos** card, with a group
  picker and a `/v1/models` visibility toggle.

## 0.7.1 — 2026-11-11

### Fixed
- The Models board no longer renders preset entries whose provider is disconnected or
  removed. The entries stay in the preset document so reconnecting restores them, but they
  are omitted from the active/hidden lists, group buckets and counts. `/v1/models` likewise
  no longer advertises a provider bucket that has no live model. This removes the stale
  "unavailable" rows left behind after a provider connection was deleted.

## 0.7.0 — 2026-11-10

### Added
- Model groups on the **Models** page and in model presets. The board is grouped by
  provider by default; operators can create free-form groups, rename provider or free-form
  groups, reorder groups, and move a model to another group. Grouping is presentation only.
- `/v1/models` now carries additive group metadata: each entry has `group`, and the top level
  has an ordered `groups` array from the instance default preset. The flat `data` list still
  contains every enabled model, so OpenAI clients are unaffected.

## 0.6.1 — 2026-11-10

### Fixed
- OpenCode Go is now a distinct provider, `opencode-go`, whose chat and Responses
  calls use `https://opencode.ai/inference/go/...`. Paid OpenCode keeps
  `https://opencode.ai/inference/...`; Go models no longer route through the paid base.
  The Go models endpoint is `https://opencode.ai/inference/go/v1/models`.

## 0.6.0 — 2026-11-10

### Added
- `POST /v1/search`: provider-native web search through existing connections. Claude and
  Anthropic use the Messages `web_search` server tool; OpenAI, Codex and xAI use the
  Responses `web_search` tool; Gemini uses `generateContent` with Google Search grounding.
  The request routes through the normal planner, account failover, key limits, input/output
  guardrails and usage accounting, and returns one cited answer in a 9Router-compatible
  shape.
- `GET /v1/models/search`: connected providers with a native search surface and their
  provider-only default model.
- Request fields: `model` (or `provider`), `query`, `max_results` (1–20, citation cap),
  `search_type` (`web` only), and `domain_filter` (native filters where supported, prompt
  hint for Gemini).
- xAI now declares its Responses endpoint for native `web_search`.

### Notes
- Search tokens are recorded and priced from the model registry; the provider's per-search
  tool fee is not priced by the gateway.
- A provider without native search is filtered from the plan; if none remains the route
  answers `501` without calling upstream.

## 0.5.5 — 2026-11-10

### Changed
- Dashboard navigation now has five surfaces — Activity, Playground, Routing, Access, System — with tabs for their pages. Account moved to the sidebar footer; Settings, Health, Webhooks, System logs and Audit are no longer permanent sidebar entries. Legacy URLs redirect to the new tab paths.

### Fixed
- Upgraded `opentelemetry_sdk` to 0.33.1 and `jsonwebtoken` to 10.4, clearing the two moderate Dependabot alerts on the release branch.

## 0.5.4 — 2026-11-10

### Changed
- OAuth sign-in no longer opens a browser automatically. PKCE dialogs always use the paste-back flow, with explicit **open** and **copy** actions for the authorize URL. This makes remote/cluster sign-in deterministic instead of depending on a loopback listener inside the pod.

### CI
- GitHub Actions now target Node 24 action majors and `ubuntu-24.04`, clearing the Node.js 20 and Ubuntu 26 migration annotations.

## 0.5.3 — 2026-11-10

### Fixed
- Remote OAuth for PKCE providers without a registered fixed port (Claude) now has a manual mode using a stable `localhost:54545` redirect. The dashboard advertises manual completion for every PKCE provider, so a gateway in a cluster or on a remote VPS can be signed in by pasting the callback URL.

## 0.5.2 — 2026-11-10

### Added
- Subscription-aware routing: cached provider plan windows (`claude`, `codex`, `github`)
  now feed the planner. `RROUTER_SUBSCRIPTION_RESERVE_PERCENT` (0–100, default 90) skips
  an account near a window cap while a healthier candidate remains; all-over plans stay
  serviceable and order the healthiest first. A background refresher keeps the cache warm
  at the provider usage module's polite cadence.
- `POST /api/route/explain`: the ordered plan a request would execute — providers,
  connections, priorities, dialects and cached subscription headroom — without dispatching.

### Fixed
- Updated `rusqlite`/`libsqlite3-sys` to 0.41.1/0.39.1, clearing RUSTSEC-2026-0459 in the bundled SQLite library.
- Budgeted keys and teams now serialize admission through usage commit, so concurrent
  requests cannot all pass the preflight check and overspend. Unbudgeted traffic stays
  concurrent.
- OAuth completion is bound to the provider that started the pending login; an id from
  one provider cannot be redeemed through another provider's route.
- Existing `master.key`, `jwt.key` and `setup-code.txt` files are tightened to `0600` on
  load instead of trusting the mode they were created with.
- Connection deletion removes quota, quota-ping and latency rows in one transaction, and
  historical usage/attempt rows remain for audit.
- Streamed output guardrails match blocked terms split across SSE deltas; terminal
  stream failures are recorded as failures instead of `200`; invalid streamed tool JSON
  fails translation instead of becoming `null`.
- Model-scoped 429s no longer clear an unrelated connection-wide failure streak.
- `/api/system` reports storage failures instead of returning zeroed counters.
- Dashboard: horizontal table overflow, destructive-dialog errors, retry buttons inside
  forms, preset-default errors, duplicate export errors, provider toggle method, and
  activity error-lane accessibility.
- Helm and raw Kubernetes defaults keep remote admin disabled; enabling it requires an
  admin token or authenticating Ingress.

## 0.5.1 — 2026-11-09

### Changed
- API Keys is a compact four-column list (Key, Limits, Spend, Actions): identity and status are together, limits wrap, spend is secondary, and edit/delete are horizontal sticky actions instead of a tall clipped column.
- Key settings can rename a key. `PATCH /api/keys/{id}` accepts `name` (trimmed, null/blank clears, 100 characters), and the edit modal exposes it alongside limits and guardrails.

## 0.5.0 — 2026-11-09

### Added
- Smart quota auto-ping for Claude and Codex OAuth accounts. Per-account modes: off, on reset, fixed schedule (anchor/timezone/window/slots), and smart.
- Smart mode records subscription usage samples and staggers reset pings across accounts by recent traffic, so one fresh window remains available while another account is near its cap; idle accounts are skipped.
- Admin API `GET/PUT /api/quota-pings` with next-ping previews and validation.
- Providers UI auto-ping badge, settings drawer, schedule preview and smart fleet explanation.
- Schema v34 adds `quota_pings` and `quota_ping_samples`.

### Fixed
- Codex auto-ping sends the account header and Responses-shaped input used by the CLI.

## 0.4.6 — 2026-11-09

### Fixed
- Docker publishing lowercases the GHCR repository path. GitHub keeps the repository name as `centopw/RRouter`, but registry references must be `centopw/rrouter`; both the image matrix and the manifest merge now derive `IMAGE_NAME` with `${GITHUB_REPOSITORY,,}`.

## 0.4.5 — 2026-11-09

### Added
- Evals context and judging: a suite-level system prompt is prepended to every case, and runs can name an optional judge model that scores `expected` as a semantic criterion. Results expose the criterion, model output and errors; schema v32 adds `eval_suites.system_prompt` and `eval_runs.judge_model`.
- Per-model preferred provider: the Models coverage popover can pin a provider for a bare model id; `/v1/models` advertises it as `owned_by`, bare requests route there first, explicit `provider/model` still wins, and schema v33 adds `model_preferences`.
- Multi-provider model UX: coverage counts and provider tags, a shared-only filter, and peer details with price/state.
- Provider model auto-fetch now waits up to 8s on connection create, OAuth completion and credential/base-URL edits, then detaches; the dashboard performs one follow-up registry read.

### Changed
- Models separates enabled rows from a dedicated Disabled models table; hidden-from-preset rows stay separate.
- `/v1/models` omits disabled models; re-enabling restores them.
- 429 breaker cooldowns are scoped to `(connection, model)`, so a free-tier 429 no longer blocks other models on the same connection. Exhausted plans return 429 `all_candidates_cooling_down` with `Retry-After`, not 404.
- Evals page redesigned around suite context, run settings, cases and expandable results.
- Every `DataTable` paginates itself when no controlled pagination is supplied (25/50/100/200).
- API Keys, Providers and Models tables fit their cards; Logs keeps the four filter selects on one row at desktop widths.
- Provider search in the API-key drawer matches names, ids and aliases.

### Fixed
- `useToast` no longer crashes a route when its provider context is unavailable.
- `GET /v1/models` respects disabled models and preferred-provider ownership.
- 429s from OpenCode free models no longer poison unrelated models.
- API Keys table no longer overflows its card at 1440/1024/390.

## 0.4.4 — 2026-11-09

### Added
- Combo strategies: ordered fallback, durable-cursor round robin, and smart routing through a configured decision model. Smart failures fall back to the first candidate; decision calls are bounded and never recurse into the same combo.
- Schema v31 adds `combos.strategy`, `combos.router_model` and `combos.cursor`; existing rows remain fallback.
- Combos UI strategy cards, smart router picker, validation and strategy-aware table.
- Combo acceptance harness and docs.

## 0.4.3 — 2026-11-09

### Added
- Google Antigravity / Cloud Code Assist provider: Google OAuth + PKCE, project discovery/onboarding, `project_id` credential metadata, email label, CCA envelope and SSE translation, provider model discovery.
- Remote OAuth deployments: manual start without a loopback listener and paste-the-callback completion; branded loopback success/failure pages.
- Webhook/audit, session device metadata and model preset follow-ups from the 0.4.2 line.

### Changed
- Provider connection table no longer overflows its card; names wrap, auth is one badge with a tooltip, and row actions live in a keyboard menu.
- Shell/sidebar/content scroll ownership and provider marks/shell layout fixes; number-input spinners removed; quiet buttons outlined.

## 0.4.2 — 2026-11-09

### Added
- Model presets: named layouts with drag-and-drop ordering, hidden/restore lists, archived restore positions, auto-include policy, revision-guarded saves, 409 conflict recovery, and per-account active preset selection.
- GitHub update checks now use an optional read-only token, persistent conditional metadata, rate-limit reset backoff, and a release-redirect fallback so routine checks do not consume the unauthenticated API budget.

### Changed
- Release pipeline now builds Docker architectures natively instead of QEMU, merges per-arch manifests, and creates one changelog-derived release body instead of four generated compare blocks.
- CI runs actionlint for workflow files.

## 0.4.1 — 2026-11-09

### Documentation and media
- Added the 10-second product demo (MP4/WebM/GIF), dashboard screenshots for desktop and mobile, and a Mermaid architecture diagram with a numbered runtime flow.
- README now leads with the demo and screenshots; install and roadmap references point at the new release.
- This release carries the same gateway features as 0.4.0; no runtime behavior changed.

## 0.4.0 — 2026-11-09

### Added
- Webhooks: an admin-only endpoint registry (`/api/webhooks`) and a leased SQLite outbox
  that delivers HMAC-SHA256-signed events (key/team/connection/audit) from a background
  worker with backoff, dead-lettering and a terminal `unmatched` state for events with no
  subscriber. The dashboard page shows subscription, secret readiness and queue status.
- W3C trace context: `traceparent`/`tracestate` are accepted on every `/v1` entry, `x-trace-id`
  is echoed on every response next to `x-request-id`, the access line carries `trace_id`,
  every attempt logs a child span, and `usage.trace_id` joins a request's rows. Every
  outbound attempt forwards a child `traceparent` (and the accepted `tracestate`) with the
  same span id it logs — retries and hedged legs get distinct children — and rejected
  inbound contexts are counted in `rrouter_trace_context_rejected_total{reason}`.
- Teams own provider accounts (`connections.team_id`): a team-scoped key is routed only to
  its team's accounts, and the upgrade note lives in `docs/DEPLOY.md` §5.1.
- Evals: suites and cases executed through the real `/v1` path, with results and summaries
  (`/api/evals/*` and the Evals page).
- Per-key PII redaction (email/phone/card/credential shapes) for prompts, non-streaming
  responses and streamed text, off by default, counted per stage and documented in
  `docs/GUARDRAILS.md`. Streams rewrite text/reasoning deltas through a 512-byte carry
  (bounded visible lag; a stream ending without its terminal frame still flushes); tool-call
  arguments and opaque payloads are deliberately left byte-identical.
- Semantic response cache: `RROUTER_SEMANTIC_CACHE=sqlite` embeds a canonical prompt with
  an operator-supplied `RROUTER_SEMANTIC_EMBEDDING_MODEL` and serves a stored response when
  cosine similarity reaches `RROUTER_SEMANTIC_CACHE_THRESHOLD`, within the scope, TTL and
  row bounds. Non-streaming chat/messages/responses only.
- Operator canary and non-streaming hedging: `RROUTER_CANARY=model=provider:percent`
  prefers a provider for a share of request ids inside its priority tier (reloadable), and
  `RROUTER_HEDGE_MS` starts the next same-priority candidate in parallel after the delay,
  first success wins, loser cancelled. Streams are never hedged.
- OpenAI-compatible files and batches: `/v1/files` and `/v1/batches` are forwarded
  byte-identically to providers that declare the capability (multipart boundary and batch
  JSON preserved), never executed or stored here; a provider without it answers `501`.
- Optional OTLP/HTTP span export behind the `otel` cargo feature (default off, so default
  builds link no OpenTelemetry crates): `RROUTER_OTEL_ENDPOINT` (env-only) enables
  request/attempt spans with parent-based sampling, and shutdown flushes with a 5 s bound.
  Only ids, provider/model, status and latency are exported.
- Session device metadata (schema v28): every sign-in path records the resolved client IP,
  raw User-Agent (bounded to 512 chars) and a derived `device_label`, returned for the
  signed-in user's own sessions.
- Token Saver (RTK): inbound tool results are compressed before routing — grouped greps,
  capped git status/diff/log, collapsed build logs and repeated lines, head/tail truncation
  with markers. On by default, toggle in Settings, bypass with `x-rrouter-rtk: off`; savings
  are logged and exported as `rrouter_rtk_saved_bytes_total`.
- Production identity tooling: persisted audit trail with an Audit page, self-service
  account page (rename, password change with session rotation, per-device revoke and device
  labels from the session metadata), recovery
  throttling, `/ready`, and `rrouter admin backup <file>` (consistent `VACUUM INTO`). CI runs
  clippy, tests and the dashboard build.
- Model lists are newest-first (version- and date-aware) and retired families (Claude 3.x,
  GPT-4 turbo, gpt-5-codex) sort last, carry a `deprecated` badge, and are never chosen by a
  connectivity probe. Probes prefer the cheapest current model, using the provider's own list
  or a synced price, so testing an account no longer spends `claude-3-7-sonnet`. Claude's
  list fetch asks for one maximum-size page, so newly released models appear without cursor
  paging.
- Subscription usage: `/api/accounts/usage` reads the plan windows the provider already
  reports (Claude's 5-hour and weekly buckets, Codex's primary/secondary windows), cached for
  a minute, and the Providers page shows them as read-only bars next to the optional operator
  caps. GitHub Copilot's monthly request snapshots are read too. The provider stays the
  source of truth; RRouter never invents a percentage.
- Dashboard accounts: first-run owner creation with the one-time setup code printed at startup,
  argon2id passwords, HttpOnly session cookies, ten single-use recovery codes, invite-only
  sign-up, and the admin/member/viewer roles (`/api/auth/*`, `/api/users`, `/api/users/invites`).
  The owner cannot be demoted, disabled or deleted; role and CSRF refusals name their reason.
  Automation keeps working: `RROUTER_ADMIN_TOKEN` and admin-scoped keys are unchanged, and
  `rrouter admin show-setup-code` / `rrouter admin reset-password <email>` run locally.
- A light, flat dashboard system: near-black navigation rail, off-white canvas, white surfaces,
  a single muted navy accent, pill buttons, 4px inputs, 8px cards, hairline borders instead of
  shadows, Phosphor icons, and 75/400/500ms ease-out motion that respects reduced motion.
- Guardrails per key: prompt-size cap, case-insensitive blocked phrases, and response scanning
  (streams are cut with one error frame). Blocks return 403 and are counted per stage.
- `RROUTER_STRATEGY=cheapest` orders equal-priority accounts by the model's catalog price.
- Retries before failover: `RROUTER_RETRY_ATTEMPTS`, `RROUTER_RETRY_BASE_MS`,
  `RROUTER_RETRY_MAX_MS` drive exponential backoff with jitter, capped by `Retry-After`, the
  headers deadline and the send budget. Streaming attempts retry only before the first byte.
- Prompt templates with version history (`/api/templates`), and a Templates page plus Playground
  insert / save-as-template.
- Key scopes: an admin key manages the gateway through `/api` and `/metrics` without loopback or
  a shared admin token, and is refused on `/v1`; inference keys keep limits, budgets and
  guardrails. The key editor sets the scope and the list badges admin keys.
- Account quotas: each upstream account can cap requests, tokens and spend per UTC day, week or
  month (`/api/accounts/quotas`); the router skips an exhausted account, returns
  `429 quota_exhausted` with `Retry-After` when every candidate is spent, and the Providers page
  shows each account's window usage with a quota editor. Usage is aggregated from the request
  log, so nothing counts, resets or repairs a counter.

### Added
- Logs now include failed requests: every terminal failure writes one zero-token usage row
  with its HTTP status and client-facing error, and the request drawer lists each attempt's
  upstream error. A new **System logs** page captures the gateway's own tracing events in
  memory for debugging; it is off by default, never written to disk, and can be enabled or
  cleared at runtime.

### Added
- Activity has a **Live routing** map: the gateway in the centre, one node per provider
  with an active connection, request/error counts for the last 15 minutes, and an animated
  edge while a provider served traffic in the last 90 seconds. It refreshes every 5 seconds.
- Request detail now records and draws the latency phases — connect + upstream headers,
  model → first token, generation — instead of only inferring them from TTFT.

### Changed
- Interactive primitives are fully Radix-backed: Dialog, AlertDialog, Tabs, Switch,
  Checkbox, Popover, Toast, Accordion, Tooltip-group/Toggle, Separator and Label. The
  searchable Select keeps its filter UX on a Radix Popover; no hand-rolled dismiss/focus
  logic remains.

### Security
- Dashboard sessions are HS256 JWTs signed with a key stored beside the data volume.
  The database still validates every session, so logout and password changes revoke a
  mathematically valid token. A new `/api/auth/refresh` rotates the session id and the
  client retries once on 401, invalidating the previous token. Sessions created without
  “keep me signed in” are pruned on process start, so a redeploy ends them; remembered
  sessions survive.

### Added
- Community providers: the Add-provider → API key screen links to API and OAuth issue
  forms. The API form is parsed into `providers/community/<id>.json`, compiled into the
  next binary by `crates/rrouter-auth/build.rs`, and opened as a reviewed pull request by
  the `provider-request` workflow. OAuth providers are reviewed manually with their flow.

### Added
- A semantic design system: one type scale in `index.css`, one component per file under
  `components/atoms` and `components/molecules`, and Radix-backed Dialog, Tabs, Switch,
  Separator and Label primitives. Shared molecules use Text/Heading/Stack/Inline; raw font
  sizes were removed from the dashboard so typography is changed in one place.

### Added
- The Add-provider → API key screen now carries the two custom endpoints, tinted with the
  OpenAI and Anthropic brand colours. Every provider row shows its real mark from
  simple-icons where available, with the provider's favicon as the fallback.
- OTA updates: **Settings → Software updates** checks GitHub daily, shows release notes and
  the detected deployment, optionally downloads and verifies the release archive, and offers
  a confirmed restart. Binary/systemd installs replace and exec in place; Homebrew runs
  `brew upgrade`. Docker, Kubernetes and Helm report their supervisor's exact upgrade
  command because a container or pod cannot replace its own image or release.
- OpenCode is a native provider (`https://opencode.ai/inference/openai/v1`), with its shared
  model catalogue and an add-provider guide for the Free, pay-as-you-go, Go/Go Plus/Go Teams
  plans, including direct API-key links.
- The sidebar has two custom-endpoint shortcuts (OpenAI-compatible and Anthropic) that open
  the key form with the protocol fixed and a required base URL.

### Fixed
- Choosing a provider in the API-key flow now carries that selection into the form instead of
  always opening with the first registered provider.
- Activity model rows select on a click anywhere, not only on the model name.

### Changed
- In the collapsed sidebar the logo itself is the expand control: hovering swaps it for the
  expand icon, with no second button competing for the rail's width. Activity request rows
  are clickable across every cell, the inspector is a right-hand drawer, and the tokens
  column no longer wraps its header.
- Rate-limited accounts fail over immediately: a 429 is no longer retried on the same
  sub-account before trying the next one, and the breaker's 429 cooldown now starts at 30 s
  and escalates to one hour instead of expiring after four minutes. Providers shows an
  explicit **quota exhausted** badge when a subscription window reports 100%.

### Fixed
- Codex rejects `temperature` and `top_p` instead of ignoring them, failing every
  Playground turn; the gateway strips those sampling controls for the codex provider on
  both the chat→Responses translation and same-dialect Responses passthrough.
- Sign-in reads the submitted DOM values instead of React state, so browser autofill and
  password managers (which can fill fields without firing `input`) work on the first submit.
- Dialogs are right-hand drawers; test results and other transient outcomes use a toast
  stack. The Logs row is clickable everywhere with a clock time + relative age. Models can be
  edited per row (display, context, output, price, capabilities), metadata sync/fetch moved to
  Settings with an explanation of each, and the API key is configured in a creation drawer and
  revealed there once. Aliases and combos gained edit flows. Chart tooltips appear only on
  hover, and the supplied brand logo replaces the interim mark.
- The shell is light throughout: white rail, collapsible to icons, light-mode logo, and every
  dialog rebuilt as a flat card with a header, scrollable body and sticky footer. Destructive
  actions (provider, key, user, invitation, template, alias, combo, custom model, quota clear)
  confirm in a dialog instead of `window.confirm`, and every dropdown is the dashboard's own
  searchable, keyboard-navigable list.
- Logs filters sit in one toolbar (range, status, provider, model, key) with a clear action,
  instead of wrapping into a stack, and the Playground reads as a conversation: centered thread,
  suggestion starters, and a composer with the model and send control inline.
- The dashboard now signs you in as a user. The pasted admin token moved behind "Use an admin
  token instead" on the sign-in screen, and loopback/break-glass access is unchanged for the API.
- The request detail opens as a dialog when a row is clicked (Activity and Logs) instead of
  occupying a column of the page; nothing is selected until you click, and Escape or the
  backdrop closes it.

## 0.2.3

### Security
- Every response carries `x-content-type-options: nosniff`, `x-frame-options: DENY`,
  `referrer-policy: no-referrer` and a restrictive `permissions-policy`; HTML documents add a
  same-origin CSP (https images and operator-configured extension-panel frames allowed,
  scripts and fetches same-origin). Insert-only: headers already set upstream win.

## 0.2.2

### Added
- CSV export of the filtered request log (`/api/usage/export.csv`) and an Export CSV action on
  the Logs page; rows stream in 1000-row cursor pages.
- Usage retention: `RROUTER_USAGE_RETENTION_DAYS` deletes old usage/attempts in a daily sweep
  (expired cache rows always go) and runs `PRAGMA optimize`; schema v13 indexes `attempts(ts)`.

## 0.2.1

### Added
- Server-side filters on the request log (`provider`, `model` ref or bare id, `key_id`,
  `status` 2xx/error) that compose with the cursor.
- Logs page: filterable, cursor-paginated request history with the same attempts detail as
  Activity.
- Structured logs: `RROUTER_LOG_FORMAT=json` and one access line per finished request
  (request id, provider, model, status, latency, first-output time, endpoint, key id).
- Cursor pagination for the request log (`/api/usage` `before`/`before_id` and
  `next_before`), so history can be paged without time-window guessing.
- Budget windows: per-key budgets reset daily, weekly or monthly (UTC), enforced alongside the
  lifetime cap; `spent_*` on the key row is scoped to the current window.
- Opt-in exact-match response cache for non-streaming requests (`RROUTER_CACHE=sqlite`), with
  TTL, size bound, `x-rrouter-cache` hit/miss/bypass and hit rows that record zero tokens.
- The dashboard prompts for `RROUTER_ADMIN_TOKEN` and keeps it per tab, so a proxy-fronted
  deployment can authenticate its own admin API.

## 0.2.0 — first public release

### Gateway

- One binary serving OpenAI Chat, OpenAI Responses and Anthropic Messages on `/v1`, with
  incremental translation in both directions (streaming and non-streaming).
- `/v1/embeddings`, `/v1/models` (list and by id), and forwarded
  `/v1/messages/count_tokens`, `/v1/responses/compact`, `/v1/images/generations`,
  `/v1/audio/speech`, `/v1/audio/transcriptions` and `/v1/audio/voices` for providers that
  implement them (501 otherwise, never an estimate).
- Subscription sign-in for Claude and Codex, GitHub Copilot device flow, API keys for OpenAI,
  Anthropic, Gemini, DeepSeek, Groq, OpenRouter, xAI, Mistral, Together, Cerebras, Ollama.
- Credential refresh ahead of expiry with a per-account lock; encrypted at rest (AES-256-GCM).

### Routing

- `provider/model`, aliases (one hop), and combos; priority-ordered fallback with a circuit
  breaker, `Retry-After` handling, and half-open probes.
- Conversation affinity: equal-priority accounts are pinned per conversation so prompt caches
  stay warm; unrelated conversations still spread.
- Same-dialect requests are forwarded as the client wrote them — Anthropic `cache_control` and
  OpenAI cache fields survive; only routing fields are patched.
- Explicit `provider/model` never widens to other providers, even for ids the catalog does not
  know.

### Keys and limits

- Per-key RPM, TPM, token budget, model allowlist (exact refs and `provider/*`), expiry, and
  per-key spend from recorded usage.
- Hashed at rest, plaintext shown once; enforcement returns `403`/`429` with stable codes in
  the caller's dialect.

### Model registry

- Merged catalog + provider `/models` + models.dev metadata + custom rows; capabilities, limits,
  pricing; a real 16-token test through the same planner and dispatcher a client would use.
- Only connected providers are listed; models.dev enriches, never adds.

### Dashboard

- Activity redesign: readouts with window deltas, stacked traffic chart with error lane and
  tooltip, ranked models, request log with attempt timeline, tokens/latency/first-output split.
- Setup wizard for the first run: connect an account, create a key, send and watch the first
  request.
- Playground for streaming Chat/Messages; Settings for branding and runtime facts; white-label
  branding applied live.
- Requests can be filtered by model, errors, and key; every number is server-side.

### Operations

- `usage`/`attempts` accounting, Prometheus `/metrics`, `/health` and a self-probe
  (`rrouter --healthcheck`), graceful shutdown with a bounded drain.
- Request ids (`x-request-id`) and per-attempt records, so a fallback is visible in
  `GET /api/usage/{id}` and in Activity instead of inferred.
- `RROUTER_ADMIN_TOKEN` for the admin API, `RROUTER_MAX_CONCURRENCY` backpressure (503 +
  Retry-After), `RROUTER_MAX_ATTEMPTS`, `RROUTER_SHUTDOWN_GRACE_SECS`.
- Docker (distroless, nonroot, healthcheck), compose, single-replica Kubernetes manifest,
  systemd unit, Caddy example with admin auth.
- `scripts/backup.sh` (consistent SQLite snapshot), `scripts/load_test.py`, `scripts/verify.sh`,
  live e2e and OAuth smokes.

### Fixed

- Claude OAuth: the registered callback host (`localhost`, not `127.0.0.1`), `state` in the
  token exchange, and an immediate loopback answer instead of a hung page.
- OAuth requests now claim a current Claude Code version, which newer models require.
- Cache markers were dropped when a request was rebuilt; same-dialect bodies are now forwarded.
- Activity counted requests one bucket early; windows now end in the bucket containing "now".
- Streamed responses recorded `streamed=false`; the flag and time-to-first-output are recorded.
- The shutdown grace started at process boot instead of on the signal, so every gateway
  exited after 20 s; the timer now starts with SIGTERM/SIGINT and exits in milliseconds when
  nothing is streaming.

### Known limitations

- Codex's subscription backend does not serve `/responses/compact` (OpenAI API keys do).
- OAuth sign-in needs the browser to reach the loopback callback; remote hosts need an SSH
  port-forward (documented) — there is no paste-the-URL fallback yet.
- Limits are in tokens; USD budgets track the catalog price in a later release.
