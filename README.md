<p align="center">
  <img alt="Ceescript" src="assets/logo/dark.png#gh-dark-mode-only" width="500px">
  <img alt="Ceescript" src="/assets/logo/light.png#gh-light-mode-only" width="500px">
</p>


Ceescript is a case-insensitive, terminal-oriented programming language using the `.ces` source-file extension.

This repository contains the Ceescript native compiler, `csc`.

## Language guide

The [Ceescript language guide](docs/LANGUAGE.md) documents the language syntax, values, variables, functions, imports, control flow, arrays, terminal I/O, filesystem operations, errors, and built-ins.

The guide describes the intended language behaviour. The compiler is being developed to implement the complete documented language.

## Compiler

The compiler is written in Rust and uses [Cranelift](https://cranelift.dev/) to generate native machine code. It compiles its C runtime with LLVM Clang and uses the Clang driver to link the final executable.

Builds target the operating system and architecture of the machine running Cargo. Cross-compilation of Ceescript programs is not implemented yet.

The compiler can run on Windows ARM64, but compiling Ceescript applications for Windows ARM64 is not supported yet.

Application metadata is emitted in each platform's native format:

- **Linux:** a `.desktop` entry beside the executable, optionally referencing the supplied icon.
- **Windows:** application icon and version information embedded directly into the `.exe` as native resources. LLVM's `llvm-rc` is used to compile embedded Windows application resources.
- **macOS:** a `.app` bundle containing the executable, `Contents/Info.plist`, `Contents/PkgInfo`, and an optional `.icns` icon.

## Install the compiler

Download and run the installer for your operating system from the [latest Ceescript release](https://github.com/Ceebug/Ceescript/releases/latest):

- **Windows:** [Ceescript-Installer-Windows.exe](https://github.com/Ceebug/Ceescript/releases/latest/download/Ceescript-Installer-Windows.exe)
- **macOS:** [Ceescript-Installer-macOS.pkg](https://github.com/Ceebug/Ceescript/releases/latest/download/Ceescript-Installer-macOS.pkg)
- **Linux:** [Ceescript-Installer-Linux.sh](https://github.com/Ceebug/Ceescript/releases/latest/download/Ceescript-Installer-Linux.sh) — run it with `sh Ceescript-Installer-Linux.sh`.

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

## Usage

```sh
csc hello.ces -o hello
csc hello.ces --opt-level 3 -o hello
# Linux: icon path can refer to an image used by the desktop entry
csc hello.ces -o hello --app-name "My App" --app-version 1.0.0 --app-description "An example app" --app-author "Your Name" --icon app.svg

# Windows: the icon must be .ico and is embedded in hello.exe
csc hello.ces -o hello.exe --app-name "My App" --app-version 1.0.0 --app-description "An example app" --app-author "Your Name" --icon app.ico

# macOS: the icon must be .icns; metadata output is packaged as MyApp.app
csc hello.ces -o MyApp.app --app-name "My App" --app-version 1.0.0 --app-description "An example app" --app-author "Your Name" --icon app.icns
```

Options:

- `-o`, `--output`: output executable path
- `--opt-level 0|1|2|3`: optimization level
- `--target <triple>`: reserved for target selection; currently host-only
- `--app-name <name>`: set the application name
- `--app-version <version>`: set application version metadata
- `--app-description <text>`: set application description metadata
- `--app-author <name>`: set application author metadata
- `--icon <path>`: set the application icon path
- `-h`, `--help`: show usage

Platform output details:

- **Linux:** any application metadata option creates a `.desktop` file beside the executable. `--icon` sets its icon reference.
- **Windows:** metadata is embedded into the executable. `--icon` accepts `.ico` files. The compiler uses LLVM's `llvm-rc` to compile the resource script.
- **macOS:** when any application metadata option is supplied, the output is a `.app` bundle. If `-o` does not end in `.app`, the compiler adds that extension. `--icon` accepts `.icns` files and copies them into `Contents/Resources/AppIcon.icns`.

The compiler itself is built for the host OS with Cargo. These options do not enable cross-compilation; the Ceescript program still targets the host platform.
