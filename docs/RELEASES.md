# Releasing and verifying RRouter

A release is four platform tarballs plus, for every tarball, a checksum, a dependency
inventory, and a GitHub build-provenance attestation. The release **body is rendered once**
from `CHANGELOG.md`; build legs only attach assets. This page says exactly what each piece
proves, what the installer checks, and what a human still has to do.

## 0. Versioning and commit messages

RRouter follows SemVer. The release tool finds the newest `v*` tag, then bumps from that
tag; you pass the release type, never a version number:

| Invocation | Version | Use |
| --- | --- | --- |
| `./scripts/release.py --patch` | `X.Y.(Z+1)` | fixes, docs, maintenance |
| `./scripts/release.py --minor` | `X.(Y+1).0` | features |
| `./scripts/release.py --major` | `(X+1).0.0` | breaking releases |
| `./scripts/release.py --breaking` | same as `--major` | names the intent explicitly |
| `./scripts/release.py` | commit-derived | no manual type; the conventional commits choose |

An explicit type controls the version. Conventional Commits still generate the CHANGELOG,
so `feat:`/`fix:`/`type!:` messages remain mandatory for useful release notes. The tool
refuses a `Cargo.toml` that is neither the latest tag nor the requested bump, which makes a
failed prepare safe to rerun.

Release commits themselves use `chore(release): vX.Y.Z` and are ignored by the bump
calculation. The CHANGELOG section is generated in the same conventional style
(`### Features`, `### Bug Fixes`, `### Breaking Changes`, …) with commit links; it is not
hand-invented. In CI (`ci.yml`), `scripts/release.py --check --allow-unreleased` runs on a
full-history checkout (`fetch-depth: 0`): it refuses shallow clones, carrier drift, missing
CHANGELOG notes, and SemVer regressions below the latest tag without blocking unbumped
development commits. Strict `scripts/release.py --check` (run by `release.yml` and
`scripts/release.py --publish`) additionally requires a forward SemVer bump whenever
unreleased commits exist since the latest tag.

## 1. What a release contains

For each of `linux-amd64`, `linux-arm64`, `darwin-arm64`, `darwin-amd64`:

| Asset | Purpose |
| --- | --- |
| `rrouter-<asset>.tar.gz` | the binary with `README.md` and `LICENSE` — **names are a contract with `install.sh`** |
| `rrouter-<asset>.tar.gz.sha256` | SHA-256 in `sha256sum -c` form; the installer verifies this |
| `rrouter-<asset>.tar.gz.sbom.cdx.json` | CycloneDX 1.5 inventory of the tag's `Cargo.lock` |
| build provenance | an attestation stored by GitHub, not a file asset |

The SBOM lists the locked dependency set (currently 253 packages), not only the crates the
linker kept for one target. That is the honest answer to "what source could be in this
binary" and what a CVE feed is matched against. Its inventory is reproducible: the same
tag and commit produce byte-identical JSON, because the generator has no timestamp and
sorts its components.

## 2. What is signed, and what that proves

**Signed: the provenance attestation.** `actions/attest-build-provenance` signs a statement
with the workflow's OIDC identity (Sigstore/Fulcio) and stores it in the repository's
attestation store. It binds the tarball's digest to:

- this repository and workflow file,
- the commit that was checked out (`git rev-parse HEAD` at build time),
- the tag/release run it belongs to.

Verify it with GitHub's own verifier — no extra key, no extra tool, no secret:

```sh
gh attestation verify rrouter-linux-amd64.tar.gz --repo centopw/RRouter
```

**Not signed: the SBOM.** It is a published asset whose integrity is covered two ways: it
travels in the same release, and the `verify` job regenerates it from the tagged checkout
and compares byte for byte (`scripts/verify-release.sh --commit <sha>`), so a swapped
inventory fails CI. It is not a vulnerability report; run a scanner against it yourself.

**No detached cosign signature.** Deliberately skipped in this wave:

- the provenance attestation is already a Sigstore-signed binding of the artifact digest —
  a cosign `.sig` would duplicate that trust root;
- keyless cosign adds a second network dependency (`cosign-installer`, Fulcio, Rekor) and
  two extra assets per platform, so a Rekor hiccup would fail a release for a signature
  that proves nothing new;
- the installer does not use it.

If a consumer needs an offline-verifiable detached signature, add it as a **separate,
non-blocking job** (not inside the matrix) once it is proven stable: install
`sigstore/cosign-installer@v3`, run `cosign sign-blob --yes --output-signature X.sig
--output-certificate X.pem X.tar.gz`, upload both, and verify with `cosign verify-blob
--certificate X.pem --signature X.sig --certificate-identity-regexp
'https://github.com/centopw/RRouter/.github/workflows/release.yml@refs/tags/.*'
--certificate-oidc-issuer https://token.actions.githubusercontent.com X.tar.gz`.
Document the failure mode before making it required.

## 3. What the installer verifies

`install.sh` downloads the tarball and its `.sha256` over TLS and checks the digest before
installing. That catches corruption and a truncated proxy response; it does **not** prove
authorship, because the checksum comes from the same channel as the tarball.

For anything beyond a convenience install, verify provenance yourself (§4). The installer
deliberately does not call `gh`: it must work on a minimal host with no GitHub CLI, and it
should not require network access to the GitHub API after the download.

## 4. Verifying a release

One artifact:

```sh
gh attestation verify rrouter-linux-amd64.tar.gz --repo centopw/RRouter
shasum -a 256 -c rrouter-linux-amd64.tar.gz.sha256
```

The whole release, including completeness (all four platforms present) and the SBOMs:

```sh
./scripts/verify-release.sh <tag>
```

Offline, against a directory you downloaded yourself:

```sh
./scripts/verify-release.sh <tag> --dir ./release --skip-download --no-attestation
```

Flags: `--repo owner/name` (defaults to `$GITHUB_REPOSITORY`), `--expect
linux-amd64,linux-arm64,darwin-arm64,darwin-amd64` (update when the matrix changes),
`--commit <sha>` (regenerate and compare the SBOM against this checkout), `--skip-download`,
`--no-attestation`. It exits non-zero on the first failure.

## 5. The pipeline

Two workflows, and nothing is built twice for one commit.

**`ci.yml`** runs on every push to `main` and on pull requests. Static gates (`lint`,
`clippy`, `test`, `audit` — advisory: it does not gate `publish`) run in parallel with the
release-binary pipeline:

1. `ui` runs `npm ci`, `npm run typecheck`, `npm test`, and `npm run build:vite` once, then
   uploads `ui/dist` as the `ui-dist` artifact (7-day retention).
2. `build-linux` downloads `ui-dist` and compiles `rrouter` once per Linux architecture
   inside `rust:1.100.1-slim-bookworm` (Debian 12, glibc 2.36 — matching
   `gcr.io/distroless/cc-debian12:nonroot`, rather than the runner's Ubuntu 24.04 glibc 2.39).
   Pull requests build `linux-amd64` only with the fast non-LTO `ci-e2e` profile and an
   isolated PR-scoped `Swatinem/rust-cache` (`shared-key: build-linux-pr-amd64`,
   `cache-targets: "true"`). Pushes to `main` (and `workflow_dispatch`) build `linux-amd64`
   (`ubuntu-24.04`) and `linux-arm64` (`ubuntu-24.04-arm`) natively with
   `cargo build --release --locked --bin rrouter` (`[profile.release]`) and
   `Swatinem/rust-cache` set to `cache-targets: "false"` (`shared-key: build-linux-<arch>`),
   so no PR `target/` cache can ever reach a published binary. Each leg uploads
   `rrouter-linux-<arch>` (7-day retention).
3. `e2e` runs in parallel with `build-linux`: it downloads `ui-dist`, compiles
   `cargo build --profile ci-e2e --locked` with a cached Playwright Chromium binary, and runs all
   five smoke suites (`e2e_smoke.py`, dashboard Playwright workflows, `free_mode_smoke.py`,
   `oauth_smoke.py`, and `backup_restore_smoke.py`) with `RR` pointing at
   `target/ci-e2e/rrouter`. On failure, it uploads `ui/test-results/` and `ui/playwright-report/`.
4. `image` downloads the matching `rrouter-linux-<arch>` binary, packages the thin `prebuilt`
   target in `Dockerfile` (without recompiling Rust or Node or using registry buildcache layers),
   pushes by digest in a single buildx pass on `main`, pulls that exact digest, and runs
   `scripts/image_smoke.sh`.
5. On `main`, `publish` needs all gates and moves `sha-<short>`, `main`, and `latest` to the
   multi-arch image.

**`release.yml`** runs on a `v*` tag:

| Job | Permissions | Steps |
| --- | --- | --- |
| `prepare` | `contents: read` | validate the tag is `v*`; resolve the tagged commit |
| `gate` | `contents: read`, `actions: read` | wait for `ci.yml` to finish on the tagged commit (`scripts/wait_for_ci.sh`); fail unless it passed, and output the passed CI run ID |
| `ui` (after `gate`) | `contents: read`, `actions: read` | download `ui-dist` from the passed CI run; if the CI artifact has expired (e.g. a `workflow_dispatch` re-run for an older tag), fall back to `npm ci && npm run build` |
| `binaries` (matrix, 4 targets, after `gate` and `ui`) | `contents: read`, `actions: read` | Linux legs download `rrouter-linux-<arch>` from the passed CI run (falling back to a clean `rust:1.100.1-slim-bookworm` build with `--bin rrouter` and no `target/` cache if CI artifacts expired); macOS legs compile `darwin-arm64` and `darwin-amd64` with `--bin rrouter`; any leg that compiles restores the `main`-populated crates-only cache (`cargo-crates-v1-*`); every leg packages `.tar.gz`, `.sha256`, and CycloneDX SBOM |
| `image` (after `gate`) | `packages: write` | re-tag CI's `sha-<short>` image as `X.Y.Z` and `X.Y` (a manifest copy, no rebuild) |
| `publish` (after `binaries` and `gate`) | `contents: write`, `id-token: write`, `attestations: write` | validate metadata and notes → render the body → attest the tarballs → create/update the release with `generate_release_notes: false` and attach every asset |
| `verify` (after `publish` and `image`) | `contents: read`, `attestations: read` | download the published assets → completeness, checksums, SBOM shape, SBOM reproducibility, provenance |

A tag on a commit that never passed CI on `main` publishes nothing. Push `main` and the tag
together (`release.py --publish` does): `gate` waits for the CI run that the `main` push
started, then `ui` and the Linux legs of `binaries` reuse that run's artifacts while only
macOS compiles. If you later re-run `release.yml` via `workflow_dispatch` after CI's 7-day
artifact retention expires, `ui` and the Linux legs automatically detect the missing artifacts
and rebuild cleanly from the tagged commit.

The body has exactly one writer. Before this change every matrix leg called
`generate_release_notes: true`, so a release contained one “Full Changelog” comparison
block per leg (four for `v0.4.1`). The matrix now only produces files.

### 5.1 Release notes from the changelog

`scripts/release-notes.py` takes the `## <version>` section of `CHANGELOG.md` up to the next
level-2 heading, removes HTML comments, trims blank lines, and prints Markdown:

```sh
python3 scripts/release-notes.py v0.4.1 --check   # validate before pushing a tag
python3 scripts/release-notes.py v0.4.1           # body on stdout
```

Exit codes: `0` ok, `2` missing/empty section, `1` I/O or bad version. `--check` prints a
line count/byte summary instead of the body, so it is safe in CI and locally.

### 5.2 Docker images (native, no QEMU)

The `image` job in `ci.yml` packages each architecture on its own runner: `linux/amd64` on
`ubuntu-24.04`, `linux/arm64` on `ubuntu-24.04-arm`. Each leg downloads the Bookworm-compiled
`rrouter` binary from `build-linux`, builds the thin `prebuilt` target in `Dockerfile` in a
single `docker/build-push-action` pass (no second Rust or Node compile and no registry
buildcache layers), pushes the image **by digest** (`provenance: false`), pulls that exact
pushed digest with `docker pull`, and runs `scripts/image_smoke.sh` against it, so both
architectures are proven runnable. Pull requests build amd64 only, never push, and smoke the
loaded image. Pushing a digest moves no tag.

Local `docker build .` still uses the default multi-stage `runtime` target (Node dashboard
build + `cargo-chef` dependency layer + `cargo build --release --locked --bin rrouter` inside
`rust:1.100.1-slim-bookworm` + `gcr.io/distroless/cc-debian12:nonroot`) with zero extra flags.

Measured vs expected:

| Flow | Wall clock |
| --- | --- |
| v0.4.1 (old): one QEMU job, `linux/amd64,linux/arm64` | **31m54s** |
| v0.32.0 (previous): tests inside the docker workflow, then two image legs, on the branch push and again on the tag | ~9 min per push, two pushes, plus a duplicate CI run |
| Current | measure the next tag and put the number here |

Workflow files are linted by `actionlint` in CI (`.github/workflows/ci.yml`, pinned image
`rhysd/actionlint:1.7.12`); run it locally before pushing a workflow change.

Notes:

- **No compiled-artifact cache on release builds.** Release builds never restore compiled
  `target/` output into a job that produces a signed artifact. In `ci.yml`, `build-linux` on
  `main` (and `workflow_dispatch`) runs `Swatinem/rust-cache` with `cache-targets: "false"`
  and `shared-key: build-linux-<arch>` inside `rust:1.100.1-slim-bookworm`, while pull
  requests use an isolated PR-scoped cache (`shared-key: build-linux-pr-<arch>`,
  `cache-targets: "true"`) with the fast non-LTO `ci-e2e` profile (PR builds are never
  published or attested). On `main`, `test` populates an OS-independent crates-only cache
  (`cargo-crates-v1-<Cargo.lock hash>`) containing only `~/.cargo/registry/index`,
  `~/.cargo/registry/cache`, and `~/.cargo/git/db`. In `release.yml`, source-build legs
  restore that cache read-only via `actions/cache/restore@v6`, and
  `cargo build --release --locked` verifies every cached `.crate` tarball checksum against
  `Cargo.lock` before compiling. A poisoned build cache cannot reach a release.
- **Actions are pinned to major tags** (`@v7`, `@v2`, …) like the rest of this repository;
  Dependabot updates `github-actions` monthly. If you tighten that policy further, use
  commit SHAs and update Dependabot accordingly.
- **Re-runs.** `workflow_dispatch` with a tag builds and publishes that tag. Note that
  GitHub's provenance records the workflow run's source ref: for a dispatch from a branch
  that is the branch commit, while the SBOM records the commit actually checked out. A
  tag push is the authoritative path; prefer re-pushing the tag for a clean provenance.
  The job's tooling comes from the checked-out tag, so a tag created before
  `scripts/sbom.py` existed cannot be re-published by this workflow without re-tagging.
- **Release tooling checks:** `./scripts/test-release-tools.sh` (no network, no tag) runs
  in CI and `scripts/verify.sh`, exercising SBOM determinism, the verifier's checks and
  failure modes, carrier drift, shallow-clone refusal, and `--allow-unreleased` vs strict
  bump enforcement.
- A failing `verify` job means the published release is not what the workflow intended —
  fix the release, do not silence the job.

## 6. What remains manual

1. **Write Conventional Commits, then cut the release.** `Cargo.toml` is the only version
   source. Commit your work with `feat:`/`fix:`/`type!:` messages, then run
   `./scripts/release.py --patch` (or `--minor` / `--major` / `--breaking`). It finds the
   latest `v*` tag, updates `Cargo.lock`, the Helm `appVersion`, README, roadmap and Helm
   guide, and generates the conventional CHANGELOG section. `--check` (also a CI gate)
   fails if any carrier drifts. `./scripts/release.py --patch --publish` runs
   `./scripts/verify.sh`, commits, tags and pushes `main` and `vX.Y.Z`.
2. **Read the release notes** the workflow generated and confirm all four tarballs, four
   checksums and four SBOMs are attached.
3. **Container image.** `ci.yml` builds the multi-arch image and `release.yml` re-tags it,
   but nothing attests image digests. Verifying/publishing an attested image
   digest is a separate decision — until then, treat the image as unverified and prefer a
   tarball for high-assurance installs.
4. **Homebrew tap / installer.** Formula bumps and any mirror updates are still manual.
5. **Vulnerability review.** The SBOM is an inventory; schedule a scanner (or Dependabot
   alerts) against it; neither is enforced by this workflow.
6. **Attestations on private forks.** GitHub artifact attestations are on by default for
   public repositories; a private or internal fork must enable them in repository
   settings before the `binaries` job can store provenance.
7. **Bit-for-bit reproducibility.** Not claimed. Provenance proves *which workflow, commit
   and repository* built an artifact; rebuilding the same tag locally is expected to
   produce a functionally identical binary, not an identical file (Rust builds embed paths
   and timestamps). Closing that gap needs `--remap-path-prefix` and a coordinated
   toolchain pin — a separate project.
