# Using CSC

CSC is the native compiler for Ceescript. It accepts one `.ces` source file and produces a native executable for the host platform.

## Install

Download the installer for your operating system from the [latest CSC release](https://github.com/Ceebug/Ceescript/releases/latest):

- **Windows:** [CSC-Installer-Windows.exe](https://github.com/Ceebug/Ceescript/releases/latest/download/CSC-Installer-Windows.exe)
- **macOS:** [CSC-Installer-macOS.pkg](https://github.com/Ceebug/Ceescript/releases/latest/download/CSC-Installer-macOS.pkg)
- **Linux:** [CSC-Installer-Linux.sh](https://github.com/Ceebug/Ceescript/releases/latest/download/CSC-Installer-Linux.sh) — run it with `sh CSC-Installer-Linux.sh`.

Each installer detects whether the machine is x86_64 or ARM64 and installs the matching compiler bundled inside the installer. The installer checks for Clang and installs the required toolchain when it is missing. Windows installs LLVM-MinGW/UCRT (including `clang` and `llvm-rc`); macOS uses Apple's Xcode Command Line Tools; Linux uses the distribution's package manager.

Open a new terminal after installation and verify the compiler and linker toolchain:

```sh
csc --version
clang --version
```

The compiler is installed on `PATH`. On Linux, the installer uses `~/.local/bin`; on macOS, it uses `/usr/local/bin`. On Windows, it adds the compiler and LLVM-MinGW directories to the current user's `PATH`.

For installer implementation and platform-specific details, see [the installer documentation](../installers/README.md).

## Compile a program

Compile `hello.ces` into an executable named `hello`:

```sh
csc hello.ces -o hello
```

If `-o` is omitted, CSC derives the output name from the source file. The output executable targets the operating system and architecture on which CSC is running.

Choose an optimization level with `--opt-level` (default: `2`):

```sh
csc hello.ces --opt-level 3 -o hello
```

Valid levels are `0`, `1`, `2`, and `3`.

## Application metadata and icons

CSC can attach application metadata to the generated program:

```sh
csc hello.ces -o hello \
    --app-name "My Application" \
    --app-version 1.0.0 \
    --app-description "An example Ceescript application" \
    --app-author "Your Name"
```

Icon formats and output packaging depend on the host operating system:

- **Linux:** `--icon` accepts an image path referenced by a generated `.desktop` entry. Supplying application metadata creates that entry beside the executable.
- **Windows:** `--icon` accepts an `.ico` file. Application metadata and the icon are embedded in the `.exe` as native resources; CSC uses LLVM's `llvm-rc` to compile them.
- **macOS:** `--icon` accepts an `.icns` file. Supplying application metadata creates a `.app` bundle containing the executable and metadata. If the output path does not end in `.app`, CSC adds that extension.

Examples:

```sh
# Windows
csc hello.ces -o hello.exe --app-name "My App" --icon app.ico

# macOS
csc hello.ces -o MyApp.app --app-name "My App" --icon app.icns
```

## Remote imports

Remote HTTP and HTTPS imports are cached locally. Use `--reload` to fetch remote imports again instead of using cached copies:

```sh
csc app.ces --reload -o app
```

A failed request or non-200 response stops compilation and reports the failing URL. Relative imports inside a remote module are resolved relative to that module's URL.

## Command-line reference

```text
Usage: csc <source.ces> [options]

-o, --output <path>             Set executable output path
-ol, --opt-level <0|1|2|3>     Set optimization level (default: 2)
--reload                        Re-download remote imports instead of using the cache
--an, --app-name <name>         Set application name
--av, --app-version <version>   Set application version metadata
--ad, --app-description <text>  Set application description metadata
--aa, --app-author <name>       Set application author metadata
--i, --icon <path>              Set application icon
--v, --version                  Show the compiler version
-h, --help                      Show this help
```

Only one source file can be compiled per invocation. The source filename may appear anywhere among the options, but exactly one source file is required.

`--target` is not currently supported: CSC builds programs for its host platform. Windows ARM64 builds of the compiler can run, but compiling Ceescript applications with that compiler is not currently supported.

## Build CSC from source

Requirements:

- Rust stable toolchain
- Clang available as `clang` on `PATH`

Build and test the compiler from the repository root:

```sh
cargo build --release
cargo test --all-targets
```

The compiler executable is `target/release/csc` on Unix-like systems or `target\\release\\csc.exe` on Windows.

See [CSC compiler architecture](COMPILER.md) for how the compiler is structured and how source code becomes a native executable.
