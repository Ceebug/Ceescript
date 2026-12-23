<p align="center">
  <img alt="Ceescript" src="assets/logo/dark.png#gh-dark-mode-only" width="50%">
  <img alt="Ceescript" src="/assets/logo/light.png#gh-light-mode-only" width="50%">
</p>


Ceescript is a case-insensitive, terminal-oriented programming language using the `.cs` source-file extension.

This repository contains the Ceescript native compiler, `csc`.

## Language guide

The [Ceescript language guide](docs/LANGUAGE.md) documents the language syntax, values, variables, functions, imports, control flow, arrays, terminal I/O, filesystem operations, errors, and built-ins.

The guide describes the intended language behaviour. The compiler is being developed to implement the complete documented language.

## Compiler

The compiler is written in Rust and uses [Cranelift](https://cranelift.dev/) to generate native machine code. It emits a native object file and invokes the host platform's linker to produce an executable.

Builds target the operating system and architecture of the machine running Cargo. Cross-compilation of Ceescript programs is not implemented yet.

Application metadata is emitted in each platform's native format:

- **Linux:** a `.desktop` entry beside the executable, optionally referencing the supplied icon.
- **Windows:** application icon and version information embedded directly into the `.exe` as native resources. A resource compiler (`windres`, `llvm-rc`, or `rc.exe`) must be available on `PATH` when metadata is requested.
- **macOS:** a `.app` bundle containing the executable, `Contents/Info.plist`, `Contents/PkgInfo`, and an optional `.icns` icon.

## Build

Requirements:

- Rust stable toolchain
- A native linker toolchain (`cc`/`clang` on Linux, Clang on Windows, or Xcode Command Line Tools on macOS)
- On Windows, a resource compiler (`windres`, `llvm-rc`, or `rc.exe`) when building applications with metadata

```sh
cargo build --release
```

The compiler executable is `target/release/csc` (or `target\release\csc.exe` on Windows). Cargo builds the compiler for the current host OS by default, so the resulting `csc` can be run directly on that machine.

## Usage

```sh
csc hello.cs -o hello
csc hello.cs --opt-level 3 -o hello
# Linux: icon path can refer to an image used by the desktop entry
csc hello.cs -o hello --app-name "My App" --app-version 1.0.0 --app-description "An example app" --app-author "Your Name" --icon app.svg

# Windows: the icon must be .ico and is embedded in hello.exe
csc hello.cs -o hello.exe --app-name "My App" --app-version 1.0.0 --app-description "An example app" --app-author "Your Name" --icon app.ico

# macOS: the icon must be .icns; metadata output is packaged as MyApp.app
csc hello.cs -o MyApp.app --app-name "My App" --app-version 1.0.0 --app-description "An example app" --app-author "Your Name" --icon app.icns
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
- **Windows:** metadata is embedded into the executable. `--icon` accepts `.ico` files. The compiler needs `windres`, `llvm-rc`, or Microsoft's `rc.exe` on `PATH` to compile the resource script.
- **macOS:** when any application metadata option is supplied, the output is a `.app` bundle. If `-o` does not end in `.app`, the compiler adds that extension. `--icon` accepts `.icns` files and copies them into `Contents/Resources/AppIcon.icns`.

The compiler itself is built for the host OS with Cargo. These options do not enable cross-compilation; the Ceescript program still targets the host platform.
