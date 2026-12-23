#!/usr/bin/env sh
# RRouter installer.
#
#   curl -fsSL https://raw.githubusercontent.com/centopw/RRouter/main/install.sh | sh
#
# Environment overrides:
#   RROUTER_VERSION      tag to install: latest, 1.2.3 or v1.2.3 (default: latest)
#   RROUTER_INSTALL_DIR  destination directory (default: /usr/local/bin, else ~/.local/bin)
#   RROUTER_REPO         owner/repo to download from (default: centopw/RRouter)
#   RROUTER_BASE_URL     release base URL (default: https://github.com/<repo>/releases)
#   RROUTER_DRY_RUN=1    resolve and print, install nothing
#
# Every failure exits non-zero with a one-line reason.

set -eu

REPO="${RROUTER_REPO:-centopw/RRouter}"
VERSION="${RROUTER_VERSION:-latest}"
INSTALL_DIR="${RROUTER_INSTALL_DIR:-}"
DRY_RUN="${RROUTER_DRY_RUN:-0}"
BASE_URL="${RROUTER_BASE_URL:-https://github.com/$REPO/releases}"

checksum_hint="nothing was installed; run the installer again, and if it mismatches twice do not use that file and report it at https://github.com/$REPO/releases"
extract_hint="nothing was installed; run the installer again, or pick another version with RROUTER_VERSION=vX.Y.Z"

say() { printf '%s\n' "$*"; }
warn() { printf 'rrouter: %s\n' "$*" >&2; }
die() { warn "$*"; exit 1; }

# The release binaries link glibc; Alpine and other musl systems fail to start
# them, and the shell's only clue is a bare "not found".
has_glibc() {
  if command -v ldd >/dev/null 2>&1; then
    case "$(ldd --version 2>&1)" in
      *musl*) return 1 ;;
      *GLIBC* | *glibc* | *"GNU C Library"* | *"GNU libc"*) return 0 ;;
    esac
  fi
  for loader in \
    /lib64/ld-linux-x86-64.so.2 \
    /lib/x86_64-linux-gnu/ld-linux-x86-64.so.2 \
    /lib/ld-linux-aarch64.so.1 \
    /lib/aarch64-linux-gnu/ld-linux-aarch64.so.1; do
    if [ -e "$loader" ]; then
      return 0
    fi
  done
  return 1
}

tmp=$(mktemp -d 2>/dev/null || mktemp -d -t rrouter)
trap 'rm -rf "$tmp"' EXIT HUP INT TERM

for tool in curl tar uname; do
  command -v "$tool" >/dev/null 2>&1 || die "required command not found: $tool"
done

os=$(uname -s)
case "$os" in
  Linux) os=linux ;;
  Darwin) os=darwin ;;
  *) die "unsupported OS '$os': use Docker or build from source" ;;
esac

arch=$(uname -m)
case "$arch" in
  x86_64 | amd64) arch=amd64 ;;
  arm64 | aarch64) arch=arm64 ;;
  *) die "unsupported architecture '$arch': build from source" ;;
esac

asset="rrouter-$os-$arch.tar.gz"

if [ "$VERSION" = latest ]; then
  api="https://api.github.com/repos/$REPO/releases/latest"
  status=$(curl -sS -o "$tmp/latest.json" -w '%{http_code}' "$api") \
    || die "cannot reach $api: check the network, or set RROUTER_VERSION=vX.Y.Z to skip the lookup"
  case "$status" in
    2??) ;;
    403 | 429)
      die "GitHub API rate limit at $api ($status): set RROUTER_VERSION=vX.Y.Z to skip the lookup, or retry later"
      ;;
    404) die "no published release for $REPO: $api answered 404" ;;
    *) die "GitHub API answered $status for $api" ;;
  esac
  tag=$(sed -n 's/.*"tag_name": *"\([^"]*\)".*/\1/p' "$tmp/latest.json" | head -n 1)
  [ -n "$tag" ] || die "no published release for $REPO yet: the latest release has no tag_name"
else
  case "$VERSION" in
    v*) tag="$VERSION" ;;
    [0-9]*) tag="v$VERSION" ;;
    *) die "RROUTER_VERSION '$VERSION' is not a version: use latest, 1.2.3 or v1.2.3" ;;
  esac
fi

url="$BASE_URL/download/$tag/$asset"
say "rrouter $tag ($os/$arch)"

if [ "$DRY_RUN" = "1" ]; then
  say "would download $url"
  say "would verify  $url.sha256"
  say "would install to ${INSTALL_DIR:-<auto>}"
  exit 0
fi

fetch() {
  if code=$(curl -fsSL "$1" -o "$2" -w '%{http_code}'); then
    return 0
  fi
  case "${code:-000}" in
    000) die "cannot reach $1: check the network" ;;
    404) die "not found: $1 - check that release $tag publishes $asset" ;;
    *) die "download failed ($code): $1" ;;
  esac
}

fetch "$url" "$tmp/$asset"
fetch "$url.sha256" "$tmp/$asset.sha256"

# The checksum file names the release asset, so verification works from $tmp.
if command -v sha256sum >/dev/null 2>&1; then
  (cd "$tmp" && sha256sum -c "$asset.sha256" >/dev/null) \
    || die "checksum mismatch for $asset: $checksum_hint"
elif command -v shasum >/dev/null 2>&1; then
  (cd "$tmp" && shasum -a 256 -c "$asset.sha256" >/dev/null) \
    || die "checksum mismatch for $asset: $checksum_hint"
else
  die "no sha256 tool found (need sha256sum or shasum)"
fi

tar -xzf "$tmp/$asset" -C "$tmp" || die "cannot extract $asset: $extract_hint"
bin="$tmp/${asset%.tar.gz}/rrouter"
[ -f "$bin" ] || die "archive did not contain a rrouter binary: $extract_hint"

if [ -n "$INSTALL_DIR" ]; then
  dir="$INSTALL_DIR"
elif [ "$(id -u)" = "0" ]; then
  dir=/usr/local/bin
elif [ -w /usr/local/bin ] 2>/dev/null; then
  dir=/usr/local/bin
else
  dir="$HOME/.local/bin"
fi

mkdir -p "$dir" 2>/dev/null \
  || die "cannot create $dir: pick a writable directory with RROUTER_INSTALL_DIR"
[ -w "$dir" ] || die "cannot write to $dir: pick a writable directory with RROUTER_INSTALL_DIR"
dest="$dir/rrouter"

# A unique staging name in the destination directory: overlapping installers
# each verify their own file, and none can delete another's.
new=$(mktemp "$dir/.rrouter.XXXXXX") \
  || die "cannot create a staging file in $dir: pick a writable directory with RROUTER_INSTALL_DIR"

trap 'rm -rf "$tmp"; rm -f "$new"' EXIT HUP INT TERM

if command -v install >/dev/null 2>&1; then
  install -m 0755 "$bin" "$new" || die "cannot write $new: $dir is not writable"
else
  { cp "$bin" "$new" && chmod 0755 "$new"; } || die "cannot write $new: $dir is not writable"
fi

# Stage beside the target and run it before moving it over a working install:
# a release that cannot start must leave the previous program in place.
if ! version=$("$new" --version 2>&1); then
  rm -f "$new"
  if [ "$os" = linux ] && ! has_glibc; then
    die "the new rrouter cannot run: the release needs glibc, and this system has none (Alpine and other musl distributions) - nothing was installed, any existing rrouter is untouched; take Docker or build from source: https://github.com/$REPO/blob/main/docs/deploy/docker.md"
  fi
  die "the new rrouter cannot run: $version - nothing was installed, any existing rrouter is untouched; take Docker or build from source: https://github.com/$REPO/blob/main/docs/deploy/docker.md"
fi

mv -f "$new" "$dest" || die "cannot write $dest: $dir is not writable"

say "installed $dest"
say "version: $version"

case ":$PATH:" in
  *":$dir:"*) ;;
  *)
    say ""
    say "note: $dir is not on PATH. Add it with:"
    say "  export PATH=\"$dir:\$PATH\""
    ;;
esac

say ""
say "next: $dest"
say "  first start prints \"Setup code: XXXX-XXXX\"; open http://127.0.0.1:20128 and enter it"
say "  lost the code? $dest admin show-setup-code"
