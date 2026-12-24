# CSC compiler reference

CSC is the native compiler for Ceescript. The compiler is written in Rust and uses [Cranelift](https://cranelift.dev/) to generate native machine code. It compiles its C runtime with LLVM Clang and uses the Clang driver to link the final executable.

For installation, see the [installation guide](INSTALLATION.md). For language syntax and program behaviour, see the [language guide](LANGUAGE.md).

## Compile a program

```sh
csc hello.ces -o hello
```

The source file uses the `.ces` extension. The `-o` option selects the output path.

Set the optimization level with:

```sh
csc hello.ces --opt-level 3 -o hello
```

The supported optimization levels are `0`, `1`, `2`, and `3`; the default is `2`.

## Compiler options

| Option | Description |
| --- | --- |
| `-o`, `--output <path>` | Set the output executable path. |
| `--ol`, `--opt-level <0\|1\|2\|3>` | Set the optimization level (default: `2`). |
| `--t`, `--target <triple>` | TBI. Will allow you to cross compile. |
| `--an`, `--app-name <name>` | Set application name metadata. |
| `--av`, `--app-version <version>` | Set application version metadata. |
| `--ad`, `--app-description <text>` | Set application description metadata. |
| `--aa`, `--app-author <name>` | Set application author metadata. |
| `--i`, `--icon <path>` | Set the application icon. |
| `-h`, `--help` | Show compiler usage information. |

## Application metadata

CSC can add native application metadata when metadata options are supplied.

### Linux

Application metadata creates a `.desktop` entry beside the executable. The `--icon` option sets its icon reference.

```sh
csc hello.ces -o hello \
  --app-name "My App" \
  --app-version 1.0.0 \
  --app-description "An example application" \
  --app-author "Your Name" \
  --icon app.svg
```

### Windows

Application metadata and version information are embedded in the executable as native resources. Icons must use the `.ico` format. CSC uses LLVM's `llvm-rc` to compile the resource script.

```powershell
csc hello.ces -o hello.exe --app-name "My App" --icon app.ico
```

### macOS

When application metadata is supplied, CSC creates a `.app` bundle containing the executable and its metadata files. Icons must use the `.icns` format and are copied into the bundle's resources. If the output path does not end in `.app`, CSC adds that extension.

```sh
csc hello.ces -o MyApp.app --app-name "My App" --icon app.icns
```

## Build CSC from source

### Requirements

- Rust stable toolchain
- LLVM Clang available as `clang` on `PATH`

Build the compiler:

```sh
cargo build --release
```

Run the test suite:

```sh
cargo test --all-targets
```

The compiler executable is:

- Linux and macOS: `target/release/csc`
- Windows: `target\\release\\csc.exe`

Cargo builds CSC for the host operating system by default.

## Platform and target support

CSC currently builds programs for the operating system and architecture of the machine running the compiler. Cross-compilation of Ceescript programs is not implemented. The `--target` option is reserved and does not enable cross-compilation.

The compiler itself can run on Windows ARM64, but compiling Ceescript applications for Windows ARM64 is not currently supported.

For details about how the installers package compiler binaries and toolchains, see the [installer implementation notes](../installers/README.md).
