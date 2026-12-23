# CeeScript

CeeScript is a case-insensitive, terminal-oriented programming language using the .cs source-file extension.

This repository contains the CeeScript native compiler, csc.

## Compiler implementation

The compiler is written in Rust and uses [Cranelift](https://cranelift.dev/) to generate native machine code. It emits a native object file and invokes the host platform's linker to produce an executable.

The current development milestone targets the host platform. Cross-compilation and the full CeeScript language are not implemented yet.

## Build

Requirements:

- Rust stable toolchain
- A native linker toolchain (cc on Linux; a compatible linker on Windows)

~~~sh
cargo build --release
~~~

The compiler executable is target/release/csc (or csc.exe on Windows).

## Usage

~~~sh
csc hello.cs -o hello
csc hello.cs --opt-level 3 -o hello
~~~

Supported options:

- -o, --output: output executable path
- --opt-level 0|1|2|3: optimization level
- --target: reserved for target selection; currently host-only
- -h, --help: show usage

## First compiler milestone

The initial frontend intentionally supports only a small, testable subset:

~~~text
print "Hello from CeeScript!";
exit 0;
~~~

It supports case-insensitive keywords, semicolon-terminated statements, # ... # comments, multiline strings, and /n newline escaping. //n produces a literal /n.

This is an early compiler foundation, not a claim that the complete language specification is implemented. Language features will be added incrementally and tested against the agreed CeeScript specification.