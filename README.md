<p align="center">
  <img alt="Ceescript" src="assets/logo/dark.png#gh-dark-mode-only" width="500px">
  <img alt="Ceescript" src="/assets/logo/light.png#gh-light-mode-only" width="500px">
</p>


Ceescript is a case-insensitive, terminal-oriented programming language using the `.ces` source-file extension.

This repository contains **CSC**, the native compiler for the Ceescript programming language.

## Language guide

The [Ceescript language guide](docs/LANGUAGE.md) documents the language syntax, values, variables, functions, imports, control flow, arrays, terminal I/O, filesystem operations, errors, and built-ins.

The guide describes Ceescript syntax and language behaviour, independently of compiler implementation details.

For compiler internals and architecture, see the [CSC compiler documentation](docs/COMPILER.md). For installation, command-line options, and compiling programs, see [Using CSC](docs/USING_CSC.md).

## Compiler

The compiler is written in Rust and uses [Cranelift](https://cranelift.dev/) to generate native machine code. It compiles its C runtime with LLVM Clang and uses the Clang driver to link the final executable.

Builds target the operating system and architecture of the machine running Cargo. Cross-compilation of Ceescript programs is not implemented yet.

The compiler can run on Windows ARM64, but compiling Ceescript applications for Windows ARM64 is not supported yet.

Application metadata is emitted in each platform's native format:

- **Linux:** a `.desktop` entry beside the executable, optionally referencing the supplied icon.
- **Windows:** application icon and version information embedded directly into the `.exe` as native resources. LLVM's `llvm-rc` is used to compile embedded Windows application resources.
- **macOS:** a `.app` bundle containing the executable, `Contents/Info.plist`, `Contents/PkgInfo`, and an optional `.icns` icon.

## Install the compiler

Download and run the installer for your operating system from the [latest CSC release](https://github.com/Ceebug/Ceescript/releases/latest):

- **Windows:** [CSC-Installer-Windows.exe](https://github.com/Ceebug/Ceescript/releases/latest/download/CSC-Installer-Windows.exe)
- **macOS:** [CSC-Installer-macOS.pkg](https://github.com/Ceebug/Ceescript/releases/latest/download/CSC-Installer-macOS.pkg)
- **Linux:** [CSC-Installer-Linux.sh](https://github.com/Ceebug/Ceescript/releases/latest/download/CSC-Installer-Linux.sh) — run it with `sh CSC-Installer-Linux.sh`.

Each installer detects whether the machine is x86_64 or ARM64 and installs the matching compiler bundled inside the installer. No architecture selection or separate compiler download is needed.

The installer also checks for Clang and installs the required toolchain when it is missing. Windows installs LLVM-MinGW/UCRT (including `clang` and `llvm-rc`); macOS uses Apple's Xcode Command Line Tools; Linux uses the distribution's package manager.

After installation, open a new terminal and verify both tools:

```sh
csc --version
clang --version
```

On Windows, the installer adds the compiler and LLVM-MinGW directories to the current user's PATH. On Linux, `csc` is installed to `~/.local/bin` and that directory is added to common shell startup files. On macOS, `csc` is installed to `/usr/local/bin`.

See [the installer documentation](installers/README.md) for implementation and platform details.

## Build from source

The compiler is written in Rust and uses [Cranelift](https://cranelift.dev/) to generate native machine code. It compiles its C runtime with Clang and uses the Clang driver to link the final executable.

Requirements:

- Rust stable toolchain
- Clang available as `clang` on `PATH`

```sh
cargo build --release
cargo test --all-targets
```

The compiler executable is `target/release/csc` (or `target\release\csc.exe` on Windows). Cargo builds the compiler for the current host OS by default. Cross-compilation of Ceescript programs is not implemented yet.
