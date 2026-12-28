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
    printf 'LLD is missing. Installing it with the system package manager...\n'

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

install_curl() {
    if command -v curl >/dev/null 2>&1; then return 0; fi
    printf 'curl is missing. Installing it with the system package manager...\n'
    if command -v apt-get >/dev/null 2>&1; then
        if [ "$(id -u)" -eq 0 ]; then apt-get update && apt-get install -y curl
        else command -v sudo >/dev/null 2>&1 || fail "sudo is required to install curl."; sudo apt-get update && sudo apt-get install -y curl
        fi
    elif command -v dnf >/dev/null 2>&1; then
        if [ "$(id -u)" -eq 0 ]; then dnf install -y curl
        else command -v sudo >/dev/null 2>&1 || fail "sudo is required to install curl."; sudo dnf install -y curl
        fi
    elif command -v pacman >/dev/null 2>&1; then
        if [ "$(id -u)" -eq 0 ]; then pacman -Sy --needed --noconfirm curl
        else command -v sudo >/dev/null 2>&1 || fail "sudo is required to install curl."; sudo pacman -Sy --needed --noconfirm curl
        fi
    elif command -v zypper >/dev/null 2>&1; then
        if [ "$(id -u)" -eq 0 ]; then zypper --non-interactive install curl
        else command -v sudo >/dev/null 2>&1 || fail "sudo is required to install curl."; sudo zypper --non-interactive install curl
        fi
    else
        fail "No supported package manager was found. Install curl to download the Zig toolchain."
    fi
}

install_xz() {
    if command -v xz >/dev/null 2>&1; then return 0; fi
    printf 'xz is missing. Installing it with the system package manager...\n'
    if command -v apt-get >/dev/null 2>&1; then
        if [ "$(id -u)" -eq 0 ]; then apt-get update && apt-get install -y xz-utils
        else command -v sudo >/dev/null 2>&1 || fail "sudo is required to install xz."; sudo apt-get update && sudo apt-get install -y xz-utils
        fi
    elif command -v dnf >/dev/null 2>&1; then
        if [ "$(id -u)" -eq 0 ]; then dnf install -y xz
        else command -v sudo >/dev/null 2>&1 || fail "sudo is required to install xz."; sudo dnf install -y xz
        fi
    elif command -v pacman >/dev/null 2>&1; then
        if [ "$(id -u)" -eq 0 ]; then pacman -Sy --needed --noconfirm xz
        else command -v sudo >/dev/null 2>&1 || fail "sudo is required to install xz."; sudo pacman -Sy --needed --noconfirm xz
        fi
    elif command -v zypper >/dev/null 2>&1; then
        if [ "$(id -u)" -eq 0 ]; then zypper --non-interactive install xz
        else command -v sudo >/dev/null 2>&1 || fail "sudo is required to install xz."; sudo zypper --non-interactive install xz
        fi
    else
        fail "No supported package manager was found. Install xz to extract the Zig toolchain."
    fi
    command -v xz >/dev/null 2>&1 || fail "xz installation did not produce an xz command."
}

install_zig() {
    zig_version="0.17.1"
    case "$(uname -m)" in
        x86_64|amd64)
            zig_arch="x86_64"
            zig_sha256="3581863e3cbcfd0fce0efc682ce7e9e93da96668a977791d356a26d2a7e9b17a"
            ;;
        aarch64|arm64)
            zig_arch="aarch64"
            zig_sha256="a1546d5646eb184437918d6635ca6b762a0e889eac09cef720ee7a1ed3fe7795"
            ;;
        *) fail "Zig cross-compilation toolchain is not available for Linux architecture $(uname -m)." ;;
    esac

    zig_directory="$HOME/.local/opt/zig-$zig_version"
    if [ ! -x "$zig_directory/zig" ]; then
        zig_archive="$(mktemp)"
        zig_extract="$(mktemp -d)"
        trap 'rm -rf "$temporary_directory" "$zig_extract"; rm -f "$zig_archive"' EXIT HUP INT TERM
        zig_name="zig-$zig_arch-linux-$zig_version"
        printf 'Installing Zig %s cross-compilation toolchain...\n' "$zig_version"
        curl --fail --location --retry 3 --proto '=https' --tlsv1.2 \
            "https://ziglang.org/download/$zig_version/$zig_name.tar.xz" -o "$zig_archive" ||
            fail "Could not download the Zig toolchain."
        printf '%s  %s\n' "$zig_sha256" "$zig_archive" | sha256sum --check --status ||
            fail "Zig archive SHA-256 verification failed."
        tar -xJf "$zig_archive" --strip-components=1 -C "$zig_extract" ||
            fail "Could not extract the Zig toolchain."
        mkdir -p "$(dirname "$zig_directory")"
        mv "$zig_extract" "$zig_directory"
    fi
    mkdir -p "$HOME/.local/bin"
    ln -sf "$zig_directory/zig" "$HOME/.local/bin/zig"
    "$zig_directory/zig" version | grep -Fx "$zig_version" >/dev/null ||
        fail "The installed Zig version is not $zig_version."
}

install_curl
install_clang
install_lld
install_xz
clang --version >/dev/null 2>&1 || fail "Clang installation did not produce a working clang command."
command -v ld.lld >/dev/null 2>&1 || fail "LLD installation did not produce a working ld.lld command."
install_zig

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
