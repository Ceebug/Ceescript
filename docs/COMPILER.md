# CSC compiler reference

CSC is the native compiler for Ceescript. The compiler is written in Rust and lowers programs to native C runtime code. It compiles that generated C source with LLVM Clang and uses the Clang driver to link the final executable.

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
| `--t`, `--target <triple>` | Compile for a Linux, Windows, or macOS target triple. Requires a Clang toolchain for that target. |
| `--sysroot <path>` | Pass a target sysroot to Clang for compilation and linking. |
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

Cargo builds CSC for the host operating system by default. CSC then uses the Clang executable on `PATH` to compile generated C runtime code and link the program.

## Platform and target support

CSC uses Clang's target support for cross-compilation. For example:

```sh
csc hello.ces --target aarch64-unknown-linux-gnu --sysroot /path/to/aarch64-sysroot -o hello
```

The target triple must identify Linux, Windows, or macOS. For non-macOS target triples, CSC selects LLD (`ld.lld`) for linking; the LLD executable and target headers, libraries, and (where needed) SDK/sysroot must be installed. macOS targets use the platform linker and require the appropriate Apple SDK. CSC does not download or configure target SDKs or sysroots. Target support therefore depends on the installed Clang toolchain and its ability to compile and link the selected target. Application metadata options are currently limited to native host builds.

The CI compiler matrix exercises native application compilation for all six supported host combinations: Linux, Windows, and macOS on x86-64 and ARM64. Installer verification also exercises cross-architecture builds and a Linux-to-Windows cross-OS build. The Linux installer installs LLD alongside Clang. The Windows installer installs LLVM-MinGW, including LLD and its Windows target headers and libraries, even when another Clang distribution is already present. Cross-OS compilation still requires the target-specific headers, libraries, and (where needed) SDK/sysroot; a linker alone cannot provide those target dependencies.

For details about how the installers package compiler binaries and toolchains, see the [installer implementation notes](../installers/README.md).
