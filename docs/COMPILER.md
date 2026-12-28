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

Cargo builds CSC for the host operating system by default. CSC uses Clang for native builds. For explicit cross-OS or cross-architecture targets, CSC uses the installed Zig C compiler (`zig cc`), which provides Clang-compatible compilation and its bundled LLD linker and target libraries.

## Platform and target support

CSC uses Zig's cross-compiling C toolchain for explicit non-macOS targets. For example:

```sh
csc hello.ces --target aarch64-unknown-linux-gnu --sysroot /path/to/aarch64-sysroot -o hello
```

The target triple must identify Linux, Windows, or macOS. For non-macOS targets that differ from the compiler host, CSC invokes `zig cc`; Zig supplies the target headers, libraries, and LLD linker, so a separately assembled cross sysroot is not normally needed. An explicitly supplied `--sysroot` is still forwarded to the compiler. Native targets continue to use Clang. macOS targets use the platform linker and require the appropriate Apple SDK; macOS cross-OS builds are not part of the supported installer matrix. Application metadata options are currently limited to native host builds.

The CI compiler matrix exercises native application compilation for all six supported host combinations: Linux, Windows, and macOS on x86-64 and ARM64. Both Linux and Windows installer tests exercise cross-OS compilation in both directions: Linux-to-Windows and Windows-to-Linux. They also exercise cross-architecture Linux and Windows targets. The Linux installer installs Clang, LLD, and a checksum-verified Zig toolchain. The Windows installer installs LLVM-MinGW (including `llvm-rc` and LLD) and a checksum-verified Zig toolchain, even when another Clang distribution is already present. Zig provides the cross-target linker and runtime libraries for supported non-macOS targets.

For details about how the installers package compiler binaries and toolchains, see the [installer implementation notes](../installers/README.md).
