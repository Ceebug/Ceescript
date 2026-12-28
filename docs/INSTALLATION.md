# Installing CSC

CSC is the native compiler for the Ceescript programming language. Installers for Windows, macOS, and Linux are attached to the [latest GitHub release](https://github.com/Ceebug/Ceescript/releases/latest).

## Download an installer

Choose the installer for your operating system:

| Operating system | Installer |
| --- | --- |
| Windows | [CSC-Installer-Windows.exe](https://github.com/Ceebug/Ceescript/releases/latest/download/CSC-Installer-Windows.exe) |
| macOS | [CSC-Installer-macOS.pkg](https://github.com/Ceebug/Ceescript/releases/latest/download/CSC-Installer-macOS.pkg) |
| Linux | [CSC-Installer-Linux.sh](https://github.com/Ceebug/Ceescript/releases/latest/download/CSC-Installer-Linux.sh) |

On Linux, run the downloaded installer with:

```sh
sh CSC-Installer-Linux.sh
```

Follow the operating system's installer prompts for Windows and macOS.

## Supported architectures

Each installer contains the matching compiler binaries for both supported architectures and selects the appropriate one during installation:

- x86_64
- ARM64

32-bit x86 is not supported.

## Required toolchain

CSC uses Zig's bundled Clang/LLVM compiler, LLD linker, and target C libraries. Each installer installs CSC and a checksum-verified Zig toolchain; a separate Clang, LLD, or LLVM-MinGW installation is not required. On Linux, the installer may need to install `curl` and `xz` if they are missing so it can download and extract Zig.

## Verify the installation

Open a new terminal after installation and run:

```sh
csc --version
zig version
```

If a command is not found, reopen the terminal so it can load the updated PATH. If it is still unavailable, consult the installer's output and your operating system's toolchain installation instructions.

## Build the compiler from source

If you want to build CSC yourself instead of using an installer, see the [compiler reference](COMPILER.md).

## Installer implementation details

The repository's [installer documentation](../installers/README.md) describes the build matrices, installer packaging, architecture selection, and CI verification.
