# CeeScript

CeeScript is a case-insensitive, terminal-oriented programming language using the \`.cs\` source-file extension.

This repository contains the CeeScript native compiler, \`csc\`.

## Language guide

The [CeeScript language guide](docs/LANGUAGE.md) documents the language syntax, values, variables, functions, imports, control flow, arrays, terminal I/O, filesystem operations, errors, and built-ins.

The guide describes the intended language behaviour. The compiler is being developed to implement the complete documented language.

## Compiler

The compiler is written in Rust and uses [Cranelift](https://cranelift.dev/) to generate native machine code. It emits a native object file and invokes the host platform's linker to produce an executable.

The compiler currently targets the host platform. Cross-compilation is not implemented yet.

## Build

Requirements:

- Rust stable toolchain
- A native linker toolchain (such as \`cc\` on Linux)

\`\`\`sh
cargo build --release
\`\`\`

The compiler executable is \`target/release/csc\` (or \`csc.exe\` on Windows).

## Usage

\`\`\`sh
csc hello.cs -o hello
csc hello.cs --opt-level 3 -o hello
\`\`\`

Options:

- \`-o\`, \`--output\`: output executable path
- \`--opt-level 0|1|2|3\`: optimization level
- \`--target\`: reserved for target selection; currently host-only
- \`-h\`, \`--help\`: show usage
