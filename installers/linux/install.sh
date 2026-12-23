#!/usr/bin/env bash
set -euo pipefail
REPOSITORY="Ceebug/Ceescript"
INSTALL_DIR="$HOME/.local/bin"
fail() { printf 'Ceescript installer: %s\n' "$*" >&2; exit 1; }
case "$(uname -m)" in
  x86_64|amd64) ASSET="csc-linux-x86_64" ;;
  aarch64|arm64) ASSET="csc-linux-aarch64" ;;
  i386|i486|i586|i686|x86) ASSET="csc-linux-i686" ;;
  *) fail "Unsupported Linux architecture: $(uname -m)" ;;
esac
printf 'Ceescript installer\nDetected architecture: %s\nSelected compiler: %s\n' "$(uname -m)" "$ASSET"
install_clang() {
  command -v clang >/dev/null 2>&1 && return 0
  printf 'Clang is required. Installing it with the system package manager...\n'
  if command -v apt-get >/dev/null 2>&1; then
    if [ "$(id -u)" -eq 0 ]; then apt-get update && apt-get install -y clang
    else command -v sudo >/dev/null 2>&1 || fail "sudo is required to install Clang."; sudo apt-get update && sudo apt-get install -y clang; fi
  elif command -v dnf >/dev/null 2>&1; then
    if [ "$(id -u)" -eq 0 ]; then dnf install -y clang
    else command -v sudo >/dev/null 2>&1 || fail "sudo is required to install Clang."; sudo dnf install -y clang; fi
  elif command -v pacman >/dev/null 2>&1; then
    if [ "$(id -u)" -eq 0 ]; then pacman -Sy --needed --noconfirm clang
    else command -v sudo >/dev/null 2>&1 || fail "sudo is required to install Clang."; sudo pacman -Sy --needed --noconfirm clang; fi
  elif command -v zypper >/dev/null 2>&1; then
    if [ "$(id -u)" -eq 0 ]; then zypper --non-interactive install clang
    else command -v sudo >/dev/null 2>&1 || fail "sudo is required to install Clang."; sudo zypper --non-interactive install clang; fi
  else fail "No supported package manager found. Install Clang with your distribution's package manager, then rerun this installer."; fi
}
install_clang
command -v clang >/dev/null 2>&1 || fail "Clang is still unavailable after installation."
mkdir -p "$INSTALL_DIR"
tmp_file="$(mktemp)"
trap 'rm -f "$tmp_file"' EXIT
url="https://github.com/\${REPOSITORY}/releases/latest/download/\${ASSET}"
printf 'Downloading the latest Ceescript compiler...\n'
if command -v curl >/dev/null 2>&1; then curl --fail --location --silent --show-error "$url" --output "$tmp_file"
elif command -v wget >/dev/null 2>&1; then wget --quiet "$url" --output-document="$tmp_file"
else fail "curl or wget is required to download Ceescript."; fi
[ -s "$tmp_file" ] || fail "The compiler download was empty."
install -m 0755 "$tmp_file" "$INSTALL_DIR/csc"
profile_line='export PATH="$HOME/.local/bin:$PATH"'
for profile in "$HOME/.profile" "$HOME/.bashrc" "$HOME/.zshrc"; do
  [ -f "$profile" ] || continue
  grep -Fqx "$profile_line" "$profile" || printf '\n%s\n' "$profile_line" >> "$profile"
done
if [ ! -f "$HOME/.profile" ] && [ ! -f "$HOME/.bashrc" ] && [ ! -f "$HOME/.zshrc" ]; then printf '%s\n' "$profile_line" >> "$HOME/.profile"; fi
printf '\nCeescript was installed to %s/csc\n' "$INSTALL_DIR"
printf 'Open a new terminal (or run: export PATH="$HOME/.local/bin:$PATH") and use: csc --version\n'
