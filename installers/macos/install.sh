#!/usr/bin/env bash
set -euo pipefail
REPOSITORY="Ceebug/Ceescript"
INSTALL_DIR="/usr/local/bin"
ASSET="csc-macos-universal"
fail() { printf 'Ceescript installer: %s\n' "$*" >&2; exit 1; }
[ "$(uname -s)" = "Darwin" ] || fail "This installer is for macOS."
printf 'Ceescript installer\nDetected macOS architecture: %s\nUsing universal compiler: %s\n' "$(uname -m)" "$ASSET"
if ! command -v clang >/dev/null 2>&1; then
  printf 'Clang is required. Requesting installation of the official Xcode Command Line Tools...\n'
  xcode-select --install || true
  printf '\nComplete the Command Line Tools installation dialog, then run this installer again.\n'
  exit 2
fi
tmp_file="$(mktemp)"
trap 'rm -f "$tmp_file"' EXIT
url="https://github.com/\${REPOSITORY}/releases/latest/download/\${ASSET}"
printf 'Downloading the latest Ceescript compiler...\n'
curl --fail --location --silent --show-error "$url" --output "$tmp_file"
[ -s "$tmp_file" ] || fail "The compiler download was empty."
[ -d "$INSTALL_DIR" ] || sudo mkdir -p "$INSTALL_DIR"
sudo install -m 0755 "$tmp_file" "$INSTALL_DIR/csc"
printf '\nCeescript was installed to %s/csc\nRun: csc --version\n' "$INSTALL_DIR"
