# Ceescript installers

The compiler build workflow has three independent operating-system build matrices:

- Linux builds x86_64 and ARM64 compiler binaries.
- Windows builds x86_64 and ARM64 compiler binaries.
- macOS builds x86_64 and ARM64 compiler binaries.

Each operating-system installer job depends only on that operating system's compiler matrix. It downloads the two matching compiler artifacts, embeds both in its installer, and uploads one installer artifact. The installer jobs do not wait for the other operating systems' matrices.

## Installer artifacts

| Operating system | Installer artifact | Native format |
| --- | --- | --- |
| Windows | `Ceescript-Installer-Windows.exe` | Inno Setup executable installer |
| macOS | `Ceescript-Installer-macOS.pkg` | macOS installer package |
| Linux | `Ceescript-Installer-Linux.sh` | Self-extracting shell installer |

When the workflow runs for a published GitHub release, it also attaches all three installers to that release.

## Architecture selection

The installers contain both native compiler binaries and select one during installation:

- Windows: x86_64 or ARM64.
- macOS: x86_64 or ARM64.
- Linux: x86_64 or ARM64.

32-bit x86 is not supported.

## Clang installation

- **Windows:** installs the matching LLVM-MinGW/UCRT toolchain when either `clang` or `llvm-rc` is unavailable, then adds its `bin` directory to the current user's PATH.
- **macOS:** uses Apple's Xcode Command Line Tools. The package post-install script requests installation through Software Update when Clang is missing and verifies that `clang` becomes available before finishing.
- **Linux:** installs Clang through apt, dnf, pacman, or zypper when it is missing. The package manager may require administrator privileges.

The compiler is installed to a standard executable location for each operating system, and that location is added to PATH using the operating system's normal mechanism.

## CI verification

Each installer is installed on both supported architectures for its operating system. The test must successfully run:

```sh
csc --version
clang --version
```

Windows also verifies `llvm-rc --version`, which is required for Windows application-resource compilation.

The tests install the generated installer artifact itself, not a separately reconstructed copy of the compiler.
