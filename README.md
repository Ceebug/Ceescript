<p align="center">
  <img alt="Ceescript" src="assets/logo/dark.png#gh-dark-mode-only" width="500px">
  <img alt="Ceescript" src="/assets/logo/light.png#gh-light-mode-only" width="500px">
</p>

Ceescript is a case-insensitive, terminal-oriented programming language using the `.ces` source-file extension.

This repository contains **CSC**, the native compiler for Ceescript. CSC is written in Rust and uses [Cranelift](https://cranelift.dev/) to generate native machine code.

## Documentation

The documentation is organised by task:

- **[Getting started](docs/GETTING_STARTED.md)** — create, compile, and run your first program.
- **[Language guide](docs/LANGUAGE.md)** — syntax, values, variables, functions, imports, control flow, arrays, and built-ins.
- **[Installation guide](docs/INSTALLATION.md)** — install CSC and its required toolchain.
- **[Compiler reference](docs/COMPILER.md)** — compiler options, application metadata, platform output, and building CSC from source.
- **[All documentation](docs/README.md)** — documentation index.

## Install CSC

Download the installer for your operating system from the [latest CSC release](https://github.com/Ceebug/Ceescript/releases/latest):

- [Windows installer](https://github.com/Ceebug/Ceescript/releases/latest/download/CSC-Installer-Windows.exe)
- [macOS installer](https://github.com/Ceebug/Ceescript/releases/latest/download/CSC-Installer-macOS.pkg)
- [Linux installer](https://github.com/Ceebug/Ceescript/releases/latest/download/CSC-Installer-Linux.sh)

The installers include compiler binaries for x86_64 and ARM64 and check for the required Clang toolchain. Read the [installation guide](docs/INSTALLATION.md) before installing, especially for platform-specific requirements.

## Quick example

Save this as `hello.ces`:

```ces
print "Hello, Ceescript!";
```

Compile it:

```sh
csc hello.ces -o hello
```

See [Getting started](docs/GETTING_STARTED.md) for how to run the resulting executable and continue learning the language.

## Build from source

CSC requires the Rust stable toolchain and LLVM Clang on `PATH`.

```sh
cargo build --release
cargo test --all-targets
```

For build details and platform limitations, see the [compiler reference](docs/COMPILER.md).

## Project links

- [Releases](https://github.com/Ceebug/Ceescript/releases)
- [Issues and bug reports](https://github.com/Ceebug/Ceescript/issues)
