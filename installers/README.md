# Ceescript installers

Installers are selected by operating system only. Each detects the machine architecture and downloads the matching compiler release asset.

| Operating system | Automatic architecture selection | Release asset |
| --- | --- | --- |
| Windows | x64, ARM64, or x86 (32-bit) | \`csc-windows-x86_64.exe\`, \`csc-windows-aarch64.exe\`, or \`csc-windows-i686.exe\` |
| Linux | x64, ARM64, or x86 (32-bit) | \`csc-linux-x86_64\`, \`csc-linux-aarch64\`, or \`csc-linux-i686\` |
| macOS | Universal binary (Intel + Apple Silicon) | \`csc-macos-universal\` |

## Windows

Run in PowerShell:

\`\`\`powershell
irm https://raw.githubusercontent.com/Ceebug/Ceescript/main/installers/windows/install.ps1 | iex
\`\`\`

The compiler is installed under the current user's Local AppData directory and added to the user's PATH. If Clang or llvm-rc is missing, the installer installs LLVM-MinGW/UCRT with WinGet.

## Linux

\`\`\`sh
curl -fsSL https://raw.githubusercontent.com/Ceebug/Ceescript/main/installers/linux/install.sh | sh
\`\`\`

The compiler is installed to \`~/.local/bin\`. The installer adds that directory to common shell startup files and installs Clang through apt, dnf, pacman, or zypper when needed. The package manager may request administrator approval.

## macOS

\`\`\`sh
curl -fsSL https://raw.githubusercontent.com/Ceebug/Ceescript/main/installers/macos/install.sh | sh
\`\`\`

The universal compiler is installed to \`/usr/local/bin/csc\`. If Apple Clang is missing, the installer opens the official Xcode Command Line Tools installation prompt. Finish that installation and rerun the installer.

## Release asset contract

Each release must attach every architecture-specific asset listed above. An installer fails clearly if its exact asset is unavailable; it never silently downloads a compiler for another architecture.

The current compiler build workflow still publishes the original host-only asset names. These installer scripts therefore need the planned multi-architecture release assets before installation can succeed. The build workflow has intentionally not been changed in this installer-source change.

## Packaging

These bootstrap installers use each OS's native package and dependency facilities: WinGet, the distribution's package manager, and Apple's official developer-tools installer. Signed Windows MSI, macOS PKG, and distro-specific DEB/RPM wrappers are separate packaging deliverables and require platform-specific build and signing configuration.
