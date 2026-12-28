#!/bin/sh
set -eu

fail() {
    printf 'CSC installer: %s\n' "$*" >&2
    exit 1
}

case "$(uname -m)" in
    x86_64|amd64) compiler="csc-linux-x86_64" ;;
    aarch64|arm64) compiler="csc-linux-arm64" ;;
    *) fail "Unsupported Linux architecture: $(uname -m)" ;;
esac

payload_line="$(awk '/^#__PAYLOAD_BELOW__$/ { print NR + 1; exit }' "$0")"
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

install_lld() {
    if command -v ld.lld >/dev/null 2>&1; then return 0; fi
    printf 'LLD is missing. Installing it with the system package manager...\\n'

    if command -v apt-get >/dev/null 2>&1; then
        if [ "$(id -u)" -eq 0 ]; then apt-get update && apt-get install -y lld
        else command -v sudo >/dev/null 2>&1 || fail "sudo is required to install LLD."; sudo apt-get update && sudo apt-get install -y lld
        fi
    elif command -v dnf >/dev/null 2>&1; then
        if [ "$(id -u)" -eq 0 ]; then dnf install -y lld
        else command -v sudo >/dev/null 2>&1 || fail "sudo is required to install LLD."; sudo dnf install -y lld
        fi
    elif command -v pacman >/dev/null 2>&1; then
        if [ "$(id -u)" -eq 0 ]; then pacman -Sy --needed --noconfirm lld
        else command -v sudo >/dev/null 2>&1 || fail "sudo is required to install LLD."; sudo pacman -Sy --needed --noconfirm lld
        fi
    elif command -v zypper >/dev/null 2>&1; then
        if [ "$(id -u)" -eq 0 ]; then zypper --non-interactive install lld
        else command -v sudo >/dev/null 2>&1 || fail "sudo is required to install LLD."; sudo zypper --non-interactive install lld
        fi
    else
        fail "No supported package manager was found. Install LLD (ld.lld) with apt, dnf, pacman, or zypper."
    fi
}

install_clang
install_lld
clang --version >/dev/null 2>&1 || fail "Clang installation did not produce a working clang command."
command -v ld.lld >/dev/null 2>&1 || fail "LLD installation did not produce a working ld.lld command."

install_directory="$HOME/.local/bin"
mkdir -p "$install_directory"
install -m 0755 "$temporary_directory/$compiler" "$install_directory/csc"

profile_line='export PATH="$HOME/.local/bin:$PATH"'
for profile in "$HOME/.profile" "$HOME/.bashrc" "$HOME/.zshrc"; do
    if [ "$profile" = "$HOME/.profile" ] || [ -f "$profile" ]; then
        touch "$profile"
        grep -Fqx "$profile_line" "$profile" || printf '\n%s\n' "$profile_line" >> "$profile"
    fi
done

printf '\nCSC was installed to %s/csc\n' "$install_directory"
printf 'Open a new terminal, or run: export PATH="$HOME/.local/bin:$PATH"\n'
printf 'Verify with: csc --version\n'
printf 'Clang: '
clang --version | head -n 1
printf 'CSC: '
"$install_directory/csc" --version

exit 0

#__PAYLOAD_BELOW__
