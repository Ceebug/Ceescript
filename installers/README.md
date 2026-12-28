# CSC installers

The compiler build workflow has three independent operating-system build matrices:

- Linux builds x86_64 and ARM64 compiler binaries.
- Windows builds x86_64 and ARM64 compiler binaries.
- macOS builds x86_64 and ARM64 compiler binaries.

Each operating-system installer job depends only on that operating system's compiler matrix. It downloads the two matching compiler artifacts, embeds both in its installer, and uploads one installer artifact. The installer jobs do not wait for the other operating systems' matrices.

## Installer artifacts

| Operating system | Installer artifact | Native format |
| --- | --- | --- |
| Windows | `CSC-Installer-Windows.exe` | Inno Setup executable installer |
| macOS | `CSC-Installer-macOS.pkg` | macOS installer package |
| Linux | `CSC-Installer-Linux.sh` | Self-extracting shell installer |

When the workflow runs for a published GitHub release, it also attaches all three installers to that release.

## Architecture selection

The installers contain both native compiler binaries and select one during installation:

- Windows: x86_64 or ARM64.
- macOS: x86_64 or ARM64.
- Linux: x86_64 or ARM64.

32-bit x86 is not supported.

## Zig installation

Each installer installs the matching Zig 0.17.1 toolchain and verifies its SHA-256 checksum before extraction. Zig supplies the C compiler, LLD linker, and cross-target C libraries, so no separate Clang, LLD, or LLVM-MinGW package is installed. Linux may install `curl` and `xz` through the system package manager when needed to download and extract Zig.

CSC and Zig are added to the normal executable search path for the operating system.

## CI verification

Each installer is installed on both supported architectures for its operating system. The test must successfully run:

```sh
csc --version
zig version
```

Windows application resources are compiled through Zig's resource compiler.

The tests install the generated installer artifact itself, not a separately reconstructed copy of the compiler.
