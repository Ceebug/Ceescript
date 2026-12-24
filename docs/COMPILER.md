# CSC compiler architecture

This document describes the implementation of CSC, the Rust compiler for the Ceescript language. It is for contributors working on the compiler, not a reference to Ceescript syntax. Language syntax and observable language behaviour belong in the [Ceescript language guide](LANGUAGE.md); command-line usage belongs in [Using CSC](USING_CSC.md).

## Compilation responsibilities

The compiler must distinguish work that determines a program from work that belongs to the program while it runs.

### Compile-time work

Compile time is for preparing and validating a program:

- Read the selected entry-point source file.
- Resolve and expand imports, including fetching or reusing cached remote modules.
- Parse source text into the syntax tree.
- Validate declarations, names, visibility, and other statically knowable constraints.
- Fold expressions made entirely from literals when doing so preserves the language's specified behaviour.
- Generate native code and link the generated program with the C runtime.

Import expansion is a source-preparation step: imported declarations behave as though their source had been inserted at the import location. Private declarations must retain the identity and visibility of the file that declared them. In particular, private variables and private functions from an imported file are usable by code originating in that file, but must not become accessible to the importing file merely because the source is expanded into one compilation unit.

### Program runtime work

Operations whose results depend on program execution must happen in the generated executable, not while `csc` is compiling the source. This includes:

- User function calls and function bodies.
- Assignments and mutations whose values are determined at runtime.
- Conditions and branch selection based on runtime values.
- Loop conditions, iterations, `break`, and `continue` behaviour.
- Input, output, terminal interaction, and command-line argument access.
- Filesystem, environment, process, networking, timing, random, and other operating-system operations.
- Runtime error and warning handling.

A compiler may use compile-time analysis to validate or lower these constructs, but it must not perform their runtime effects or substitute compile-time guesses for values that only exist when the program executes. Literal constant folding is appropriate only when every operand is known at compile time and folding is semantically safe.

## Current implementation pipeline

The implementation in `src/main.rs` currently follows these broad stages:

1. **CLI and input:** `run` reads command-line options, loads the entry-point `.ces` file, and determines the output path.
2. **Import preparation:** private symbols are namespaced by source-file identity; local and remote imports are resolved and expanded. Remote modules are cached in the user's cache directory, and `--reload` bypasses cached contents.
3. **Prelude and parsing:** the embedded `libs.ces` prelude is added, then `parser::parse` builds the syntax tree.
4. **Semantic processing and lowering:** declarations and functions are collected and statements are processed into compiler-side actions and values. This is the area where compile-time evaluation and runtime lowering must remain clearly separated: processing source must not accidentally execute user-program behaviour in the compiler process.
5. **Native code generation:** Cranelift builds an object file for the host architecture from the lowered program.
6. **Runtime support:** `runtime.c` is compiled to a native object with Clang. It supplies operating-system-facing helpers used by generated programs.
7. **Linking and packaging:** Clang links the generated object and runtime support into the executable. Platform-specific application resources or metadata are then emitted when requested.

The intended separation above is an architectural requirement, not a claim that every language construct has already been fully moved to runtime. The implementation is being refactored toward that boundary; when changing the compiler, preserve the distinction between compile-time preparation and runtime behaviour, and add regression tests for runtime-dependent execution.

## Important implementation areas

| File or area | Responsibility |
| --- | --- |
| `src/main.rs` | CLI, import expansion, semantic processing, runtime-action lowering, Cranelift code generation, linking, and application metadata. |
| `src/parser.rs` | Tokenization/parsing and the Ceescript syntax tree. |
| `runtime.c` | Native C helpers called by generated programs for operating-system services. |
| `libs.ces` | Standard-library source embedded into the compiler and included in compiled programs. |
| `tests/` | Compiler and generated-program regression tests. |
| `docs/LANGUAGE.md` | User-facing language syntax and behaviour. |
| `docs/USING_CSC.md` | Installing, invoking, and building CSC. |

## Runtime code generation model

The Rust compiler uses Cranelift to produce native object code. Compiler-side representations describe values and operations; lowering turns those representations into Cranelift instructions and calls to runtime helpers. The generated executable contains the program's runtime work. The C runtime is compiled separately and linked with the generated object.

When adding a runtime feature:

1. Define its language-level syntax and observable behaviour in `docs/LANGUAGE.md`.
2. Parse it into an explicit syntax-tree representation.
3. Ensure semantic analysis validates it without performing runtime effects.
4. Represent runtime-dependent inputs and operations so they are evaluated by generated code at execution time.
5. Add integration tests that compile a `.ces` program, execute the resulting binary, and assert its output, exit status, or side effects.
6. Update this document only when the compiler architecture or implementation responsibilities change.

Do not make tests pass by moving runtime behaviour into the compiler, by silently dropping runtime operations, or by weakening assertions. A runtime regression test should exercise the generated executable, not merely inspect compiler output.

## Build and test

From the repository root:

```sh
cargo build --release
cargo test --all-targets
```

See [Using CSC](USING_CSC.md) for installation, command-line options, toolchain requirements, and platform output details.
