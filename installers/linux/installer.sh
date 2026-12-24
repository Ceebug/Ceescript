#!/bin/sh
set -eu

fail() {
    printf 'Ceescript installer: %s\n' "$*" >&2
    exit 1
}

case "$(uname -m)" in
    x86_64|amd64) compiler="csc-linux-x86_64" ;;
    aarch64|arm64) compiler="csc-linux-arm64" ;;
    *) fail "Unsupported Linux architecture: $(uname -m)" ;;
esac

payload_line="$(awk '/^__PAYLOAD_BELOW__$/ { print NR + 1; exit }' "$0")"
[ -n "$payload_line" ] || fail "Embedded compiler payload is missing."

temporary_directory="$(mktemp -d)"
trap 'rm -rf "$temporary_directory"' EXIT HUP INT TERM
tail -n +"$payload_line" "$0" | tar -xz -C "$temporary_directory"
[ -s "$temporary_directory/$compiler" ] || fail "The compiler for this architecture is missing."

install_clang() {
    if command -v clang >/dev/null 2>&1 && clang --version >/dev/null 2>&1; then return 0; fi
    printf 'Clang is missing. Installing it with the system package manager...\n'

    if command -v apt-get >/dev/null 2>&1; then
        if [ "$(id -u)" -eq 0 ]; then apt-get update && apt-get install -y clang
        else command -v sudo >/dev/null 2>&1 || fail "sudo is required to install Clang."; sudo apt-get update && sudo apt-get install -y clang
        fi
    elif command -v dnf >/dev/null 2>&1; then
        if [ "$(id -u)" -eq 0 ]; then dnf install -y clang
        else command -v sudo >/dev/null 2>&1 || fail "sudo is required to install Clang."; sudo dnf install -y clang
        fi
    elif command -v pacman >/dev/null 2>&1; then
        if [ "$(id -u)" -eq 0 ]; then pacman -Sy --needed --noconfirm clang
        else command -v sudo >/dev/null 2>&1 || fail "sudo is required to install Clang."; sudo pacman -Sy --needed --noconfirm clang
        fi
    elif command -v zypper >/dev/null 2>&1; then
        if [ "$(id -u)" -eq 0 ]; then zypper --non-interactive install clang
        else command -v sudo >/dev/null 2>&1 || fail "sudo is required to install Clang."; sudo zypper --non-interactive install clang
        fi
    else
        fail "No supported package manager was found. Install Clang with apt, dnf, pacman, or zypper."
    fi
}

install_clang
clang --version >/dev/null 2>&1 || fail "Clang installation did not produce a working clang command."

install_directory="$HOME/.local/bin"
mkdir -p "$install_directory"
install -m 0755 "$temporary_directory/$compiler" "$install_directory/csc"

profile_line='export PATH="$HOME/.local/bin:$PATH"'
profile_found=false
for profile in "$HOME/.profile" "$HOME/.bashrc" "$HOME/.zshrc"; do
    [ -f "$profile" ] || continue
    profile_found=true
    grep -Fqx "$profile_line" "$profile" || printf '\n%s\n' "$profile_line" >> "$profile"
done
if [ "$profile_found" = false ]; then
    printf '%s\n' "$profile_line" >> "$HOME/.profile"
fi

printf '\nCeescript was installed to %s/csc\n' "$install_directory"
printf 'Open a new terminal, or run: export PATH="$HOME/.local/bin:$PATH"\n'
printf 'Verify with: csc --version\n'
printf 'Clang: '
clang --version | head -n 1
printf 'Ceescript: '
"$install_directory/csc" --version

__PAYLOAD_BELOW__
