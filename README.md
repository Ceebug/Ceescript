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

By default, builds target the operating system and architecture of the machine running `csc`. Use `--target` with a target triple to generate code for another supported architecture or platform. Cross-target builds also require a Clang toolchain and system headers/libraries for that target; Cranelift supplies the machine-code backend, while Clang compiles the native runtime and links the final executable. Select a Clang executable with `--clang` (or the `CC` environment variable) and provide a target SDK/sysroot with `--sysroot` when it is not configured in Clang.

Application metadata is emitted in each platform's native format:

- **Linux:** a `.desktop` entry beside the executable, optionally referencing the supplied icon.
- **Windows:** application icon and version information embedded directly into the `.exe` as native resources. LLVM's `llvm-rc` is used to compile embedded Windows application resources.
- **macOS:** a `.app` bundle containing the executable, `Contents/Info.plist`, `Contents/PkgInfo`, and an optional `.icns` icon.

## Install the compiler

Download the compiler executable for your operating system from the [latest Ceescript release](https://github.com/Ceebug/Ceescript/releases/latest). Under **Assets**, choose `csc-windows.exe` for Windows, `csc-linux` for Linux, or `csc-macos` for macOS. Place it in a directory that is on your `PATH`, or add its directory to `PATH` as shown below.

### Install Clang

To compile Ceescript programs, Clang must be installed and available on `PATH`.

To install Clang on Linux and macOS, use your system's native package manager—**`apt` / `dnf` on Linux** and **Xcode Command Line Tools or Homebrew on macOS**.

#### Linux

Linux package managers automatically configure their `PATH` and include standard C/C++ headers.

- **Ubuntu / Debian:**
  ```bash
  sudo apt update && sudo apt install -y clang
  ```
- **Fedora / RHEL:**
  ```bash
  sudo dnf install -y clang
  ```
- **Arch Linux:**
  ```bash
  sudo pacman -S clang
  ```
- **Verify:**
  ```bash
  clang --version
  ```

#### macOS

macOS provides Apple Clang through its developer tools, or you can install upstream LLVM through Homebrew.

- **Option 1: Apple Clang**

  Run this in Terminal to trigger the official macOS installer:
  ```bash
  xcode-select --install
  ```
  This installs Apple's Clang along with macOS SDK headers and Git.

- **Option 2: Upstream LLVM via Homebrew**

  ```bash
  brew install llvm
  ```
  Homebrew keeps LLVM keg-only, so add it to your shell's `PATH` to use it by default:
  ```bash
  echo 'export PATH="$(brew --prefix llvm)/bin:$PATH"' >> ~/.zshrc
  source ~/.zshrc
  ```

- **Verify:**
  ```bash
  clang --version
  ```

#### Windows

Install the LLVM MinGW/UCRT toolchain:
```powershell
winget install -e --id MartinStorsjo.LLVM-MinGW.UCRT
```
Add the toolchain's `bin` directory to your user `PATH`. For the standard WinGet installation location, locate the installed `clang.exe` and `llvm-rc.exe` under `%LOCALAPPDATA%\Microsoft\WinGet\Packages\MartinStorsjo.LLVM-MinGW.UCRT_*\` and add the directory containing them. Then open a new terminal and verify:
```powershell
clang --version
llvm-rc --version
```

### Add `csc` to PATH

Put the downloaded compiler executable in a permanent directory, then add that directory to your user `PATH`.

- **Linux / macOS:**
  ```bash
  mkdir -p "$HOME/.local/bin"
  # Rename/move the downloaded csc-linux or csc-macos file:
  mv ~/Downloads/csc-linux "$HOME/.local/bin/csc"
  chmod +x "$HOME/.local/bin/csc"
  echo 'export PATH="$HOME/.local/bin:$PATH"' >> ~/.profile
  source ~/.profile
  ```
  If you use zsh, add the same `export PATH=...` line to `~/.zshrc` instead.

- **Windows:**
  Create `%LOCALAPPDATA%\Ceescript\bin` and move the downloaded `csc-windows.exe` there as `csc.exe`. Then run this in PowerShell:
  ```powershell
  $compilerDir = "$env:LOCALAPPDATA\Ceescript\bin"
  $userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
  if (($userPath -split ';') -notcontains $compilerDir) {
      [Environment]::SetEnvironmentVariable('Path', "$userPath;$compilerDir", 'User')
  }
  ```
  Open a new terminal after changing `PATH`.

Verify the compiler is installed and check its version:
```sh
csc --version
```

Compile and run a program:
```sh
csc hello.ces -o hello
./hello
```
On Windows, use `csc hello.ces -o hello.exe` and then run `.\hello.exe` in PowerShell.

## Build from source

The compiler is written in Rust and uses [Cranelift](https://cranelift.dev/) to generate native machine code. It compiles its C runtime with Clang and uses the Clang driver to link the final executable.

Requirements:

- Rust stable toolchain
- Clang available as `clang` on `PATH`

```sh
cargo build --release
cargo test --all-targets
```

The compiler executable is `target/release/csc` (or `target\release\csc.exe` on Windows). Cargo builds the compiler for the current host OS by default. To cross-compile a Ceescript program, pass a Rust/LLVM-style target triple to `--target`; the matching target toolchain and sysroot must be installed and available to Clang.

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
- `--target <triple>`: compile for a target triple
- `--clang <path>`: select the Clang executable (defaults to `CC`, then `clang`)
- `--sysroot <path>`: pass a target sysroot to Clang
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

The compiler itself is built for the host OS with Cargo. `--target` controls the generated Ceescript program, not the platform on which the `csc` compiler runs. Cross-target linking depends on the installed Clang target support and sysroot. Use `--clang <path>` to select a Clang driver and `--sysroot <path>` to pass the target SDK/sysroot to both runtime compilation and linking. Application metadata is generated for the selected target: Linux writes a `.desktop` entry, Windows embeds native resources using `llvm-rc`, and macOS creates a `.app` bundle. Windows metadata cross-compilation requires `llvm-rc` on `PATH`.
