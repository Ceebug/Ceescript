# CSC compiler reference

CSC is the native compiler for Ceescript. The compiler is written in Rust and lowers programs to native C runtime code. It compiles and links that generated C source with Zig's bundled Clang/LLVM and LLD toolchain.

For installation, see the [installation guide](INSTALLATION.md). For language syntax and program behaviour, see the [language guide](LANGUAGE.md).

## Compile a program

```sh
csc hello.ces --o hello
```

The source file uses the `.ces` extension. The `--o` option selects the output path.

Set the optimization level with:

```sh
csc hello.ces --opt-level 3 --o hello
```

The supported optimization levels are `0`, `1`, `2`, and `3`; the default is `2`.

## Compiler options

| Option | Description |
| --- | --- |
| `--o`, `--output <path>` | Set the output executable path. |
| `--ol`, `--opt-level <0\|1\|2\|3>` | Set the optimization level (default: `2`). |
| `--r`, `--reload` | Re-download remote imports instead of using the cache. |
| `--t`, `--target <triple>` | Compile for a Linux, Windows, or macOS target triple. Uses Zig's target support. |
| `--sysroot <path>` | Pass a target sysroot to Zig for compilation and linking. |
| `--an`, `--app-name <name>` | Set application name metadata. |
| `--av`, `--app-version <version>` | Set application version metadata. |
| `--ad`, `--app-description <text>` | Set application description metadata. |
| `--aa`, `--app-author <name>` | Set application author metadata. |
| `--i`, `--icon <path>` | Set the application icon. |
| `--v`, `--version` | Show the compiler version. |
| `--h`, `--help` | Show compiler usage information. |
| `--u`, `--update` | Download and install the latest CSC release. |

## Application metadata

CSC can add native application metadata when metadata options are supplied.

### Linux

Application metadata creates a `.desktop` entry beside the executable. The `--icon` option sets its icon reference.

```sh
csc hello.ces --o hello \
  --app-name "My App" \
  --app-version 1.0.0 \
  --app-description "An example application" \
  --app-author "Your Name" \
  --icon app.svg
```

### Windows

Application metadata and version information are embedded in the executable as native resources. Icons must use the `.ico` format. CSC uses Zig's `zig rc` resource compiler to compile the resource script.

```powershell
csc hello.ces --o hello.exe --app-name "My App" --icon app.ico
```

### macOS

When application metadata is supplied, CSC creates a `.app` bundle containing the executable and its metadata files. Icons must use the `.icns` format and are copied into the bundle's resources. If the output path does not end in `.app`, CSC adds that extension.

```sh
csc hello.ces --o MyApp.app --app-name "My App" --icon app.icns
```

## Build CSC from source

### Requirements

- Rust stable toolchain
- Zig available as `zig` on `PATH`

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

Cargo builds CSC for the host operating system by default. CSC uses Zig's C compiler (`zig cc`) for native and cross-target builds. Zig bundles Clang/LLVM, LLD, and target C libraries.

## Platform and target support

CSC uses Zig's C toolchain for every target. Linux builds use musl by default, producing standalone Linux executables. For example:

```sh
csc hello.ces --target aarch64-unknown-linux-musl --o hello
```

The target triple must identify Linux, Windows, or macOS. Linux targets must use the musl ABI (for example, `x86_64-linux-musl` or `aarch64-linux-musl`). Windows targets use the GNU ABI (for example, `x86_64-windows-gnu`). CSC translates conventional Clang triples to Zig's target syntax. Zig supplies target headers, libraries, and LLD, so a separate cross sysroot is not normally needed. An explicitly supplied `--sysroot` is forwarded to Zig. macOS targets use Zig's bundled system headers and libraries; applications that use Apple frameworks such as Cocoa, CoreFoundation, or Metal need an external macOS SDK supplied with `--sysroot`. Application metadata options are currently limited to native host builds.

The CI compiler matrix exercises native application compilation for all six supported host combinations: Linux, Windows, and macOS on x86-64 and ARM64. Both Linux and Windows installer tests exercise cross-OS compilation in both directions: Linux-to-Windows and Windows-to-Linux. They also exercise cross-architecture Linux and Windows targets. The Linux, Windows, and macOS installers install CSC and a checksum-verified Zig toolchain. No separate Clang, LLD, or LLVM-MinGW installation is required; Zig bundles the compiler, linker, and target runtime libraries.

For details about how the installers package compiler binaries and toolchains, see the [installer implementation notes](../installers/README.md).
