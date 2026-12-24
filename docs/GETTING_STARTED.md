# Getting started with Ceescript

This guide takes you from an empty source file to a running Ceescript program.

## 1. Install CSC

Follow the [installation guide](INSTALLATION.md) to install the compiler for your operating system. The compiler command is `csc`.

After installation, open a new terminal and verify the installation:

```sh
csc --version
clang --version
```

## 2. Create a source file

Create a file named `hello.ces`. Ceescript source files use the `.ces` extension.

Add this program:

```ces
name = input("What is your name?");
print "Hello, (name)!";
```

Statements end with semicolons. Names and keywords are case-insensitive.

## 3. Compile the program

Open a terminal in the directory containing `hello.ces`, then run:

```sh
csc hello.ces -o hello
```

CSC produces a native executable for the host platform. The `-o` option chooses the output path.

On Windows, you can give the output an `.exe` extension:

```powershell
csc hello.ces -o hello.exe
```

## 4. Run it

On Linux and macOS:

```sh
./hello
```

On Windows:

```powershell
.\hello.exe
```

The program asks for a name and prints a greeting.

## 5. Learn the language

Continue with the [Ceescript language guide](LANGUAGE.md) for variables, constants, functions, conditions, loops, arrays, imports, terminal I/O, files, and runtime services.

For compiler options, optimization levels, application metadata, and platform-specific output, see the [CSC compiler reference](COMPILER.md).
