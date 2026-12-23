# CeeScript

CeeScript is a case-insensitive, terminal-oriented programming language using the `.cs` source-file extension.

This repository contains the CeeScript native compiler, `csc`.

## Language guide

The [CeeScript language guide](docs/LANGUAGE.md) documents the language syntax, values, variables, functions, imports, control flow, arrays, terminal I/O, filesystem operations, errors, and built-ins.

The guide describes the intended language behaviour. The compiler is being developed to implement the complete documented language.

## Compiler

The compiler is written in Rust and uses [Cranelift](https://cranelift.dev/) to generate native machine code. It emits a native object file and invokes the host platform's linker to produce an executable.

Builds target the operating system and architecture of the machine running Cargo. Cross-compilation of CeeScript programs is not implemented yet.

The compiler can attach application metadata to Linux builds by generating a `.desktop` entry beside the executable. Native Windows executable resources and macOS app bundles are not implemented yet.

## Build

Requirements:

- Rust stable toolchain
- A native linker toolchain (such as `cc` on Linux)

```sh
cargo build --release
```

The compiler executable is `target/release/csc` (or `target\release\csc.exe` on Windows). Cargo builds the compiler for the current host OS by default, so the resulting `csc` can be run directly on that machine.

## Usage

```sh
csc hello.cs -o hello
csc hello.cs --opt-level 3 -o hello
csc hello.cs -o hello --app-name "My App" --app-version 1.0.0 --app-description "An example app" --app-author "Your Name" --icon app.svg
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

On Linux, supplying any application metadata option creates a `.desktop` file beside the executable. If `--icon` is supplied, the desktop entry uses that icon file. These metadata options are currently Linux-only.
