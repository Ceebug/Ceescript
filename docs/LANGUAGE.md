# Ceescript language guide

Ceescript is a case-insensitive programming language. Source files use the `.ces` extension. This guide describes the language syntax and behaviour as the language is designed to work.

## 1. Basic program structure

A Ceescript program is a sequence of statements. Every statement ends with a semicolon (`;`). Blocks use braces (`{` and `}`).

```ces
print "Hello!";
print "This is another statement.";
```

Keywords and identifiers are case-insensitive. These statements use the same keyword:

```ces
print "Hello";
PRINT "Hello";
PrInT "Hello";
```

Names are also case-insensitive, so `score`, `Score`, and `SCORE` refer to the same name in the same scope.

## 2. Comments

A comment begins with `#` and ends at the next `#`. Comments can span multiple lines. A closing `#` is required.

```ces
# This is a comment. #
print "Visible output";

#
This comment spans
multiple lines.
#
```

## 3. Values and data types

Ceescript has these built-in value types:

- **Boolean:** `true` and `false`.
- **Number:** numeric values, including whole numbers and floating-point values.
- **String:** text enclosed in double quotes.
- **Array:** JSON-style arrays.
- **Null:** `null`, representing the absence of a value.

Examples:

```ces
enabled = true;
count = 12;
ratio = 2.5;
message = "Hello";
items = ["apple", "pear", 3, true, null];
nothing = null;
```

Arrays use JSON array syntax and JSON value/structure rules. Ceescript does not provide a built-in JSON parsing function; JSON text that needs to be interpreted must be handled by the program.

## 4. Variables

### 4.1 Public variables

Assigning a name creates or updates a public variable:

```ces
score = 10;
score = 15;
print "Score: (score)";
```

Public variables are global. A public variable declared inside a function is still global rather than belonging only to that function.

A variable can be read by code that has access to its scope and has not been shadowed by a same-named private variable.

### 4.2 Constants

Use two equals signs when declaring a constant:

```ces
maxPlayers == 8;
appName == "Ceescript demo";
```

A constant cannot be reassigned. Attempting to assign a new value to it is an error.

```ces
maxPlayers == 8;
# maxPlayers = 10;  This would be an error. #
```

### 4.3 Private variables

Use `pvar` or `privatevar` to declare a private variable:

```ces
pvar temporary = 5;
privatevar message = "Only this file can access this root variable";
```

At the root of a file, a private variable is file-private: it can be used by that file but is not exposed to files importing it.

Inside a function, a private variable belongs to that function invocation. It is destroyed when that invocation exits. A function's private variables are not visible to other functions, including functions called by that function.

A public and private variable may have the same name. The private variable takes precedence in its own scope; the public variable remains a separate value.

```ces
value = "public";

fn example {
    pvar value = "private";
    print value;
    exit;
}

print value;
```

Different functions and separate function calls can each have private variables with the same name without sharing their storage.

## 5. Strings

Strings begin and end with double quotes. They can contain line breaks directly.

```ces
message = "A string";
paragraph = "First line
Second line";
```

### 5.1 String escapes

A slash (`/`) escapes the character immediately after it. The newline escape is `/n`.

```ces
print "First line/nSecond line";
print "A literal slash sequence: //n";
```

Each additional slash escapes the next slash. This lets a string contain a literal slash followed by text that would otherwise be interpreted as an escape.

### 5.2 Insert a function result

Place a function call inside parentheses within a string to insert its returned value:

```ces
fn getName {
    return "Ceebug";
    exit;
}

print "Hello, (getName())!";
```

The expression inside the parentheses is evaluated and its result is converted into text for the string.

### 5.3 Foreground and background colour tags

Use colour tags to change text colours:

- `<#hex>` sets the foreground colour.
- `<##hex>` sets the background colour.

```ces
print "<#ff8800>Orange text";
print "<##202020>Text on a dark background";
print "<#73a7ff>Blue text<##101820> on a dark background";
```

The hexadecimal value specifies the colour. A later tag changes that colour again. Close a foreground colour with `</#>` or `</#hex>` to restore the terminal's default foreground (`ANSI 39`). Close a background colour with `</##>` or `</##hex>` to restore the default background (`ANSI 49`). The hexadecimal digits in a closing tag are optional and do not affect the reset colour.

### 5.4 Text style tags

Text can also be styled with MiniMessage-style tags. Each opening tag enables a style, and its matching closing tag disables that style:

| Style | Opening tag | Closing tag | ANSI enable / disable |
|---|---|---|---|
| Bold | `<bold>` or `<b>` | `</bold>` or `</b>` | `1` / `22` |
| Italic | `<italic>` or `<i>` | `</italic>` or `</i>` | `3` / `23` |
| Underline | `<underline>` or `<u>` | `</underline>` or `</u>` | `4` / `24` |
| Strikethrough | `<strikethrough>` or `<st>` | `</strikethrough>` or `</st>` | `9` / `29` |

```ces
print "<bold>Important</bold> normal text";
print "<i>Italic</i> and <u>underlined</u>";
print "<st>Deprecated</st> <b>Current</b>";
```

The tags are converted to ANSI escape sequences when text is written to the terminal. They work with `print`, `stdout.write`, and `stderr.write`. Closing a tag disables only its corresponding style rather than resetting every active style. Compiled applications register a terminal cleanup handler that restores terminal styling on normal process termination when the output stream is an interactive terminal.

### String methods, indexing, and slicing

Strings support Unicode character indexing with `text[index]`, `text.length()` or `text.length`, `text.slice(start, end)`, and `text.indexOf(substring)`. Indexes count Unicode code points rather than UTF-8 bytes. The slice end is exclusive; omitting it returns the remainder of the string. `indexOf` returns the first matching character index, or `-1` when the substring is absent. These operations work on string literals, ordinary strings, and runtime strings returned by functions such as `file.read`, `args.get`, and `input`. Methods can be called directly on string literals.

```ces
text = "Ceescript λ";
print text.length();
print text[0];
print text.slice(1, 5);
contents = file.read("message.txt");
print contents[0];
print contents.slice(2);
```

## 6. Output and terminal display

### 6.1 Print

`print` writes text to the terminal:

```ces
print "Hello, world!";
name = "Ceescript";
print "Welcome to (name)";
```

### 6.2 Clear the screen

The following commands are aliases and clear the terminal:

```ces
cls;
clearscreen;
clear;
```

### 6.3 Replace the screen

The following commands replace the current screen contents with the supplied string or variable:

```ces
rpls "Dashboard";
replacescreen dashboard;
rplacescreen "Status: ready";
```

### 6.4 Read terminal dimensions

`getConsoleSize` returns the terminal dimensions in monospace character cells.

```ces
dimensions = getConsoleSize();
width = getConsoleSize(x);
height = getConsoleSize(y);
```

With no argument, the function returns both dimensions (x and y). Pass `x` to obtain the width or `y` to obtain the height.

### 6.5 List selection input

`listInput` displays a selectable list. It has no title. The user navigates with the arrow keys. The selected entry is highlighted by swapping its foreground and background colours. Pass either variadic string choices or one array of strings, including an array returned by `file.list` or `getKey`.

```ces
choice = listInput("Start" "Settings" "Quit");
choices = ["Start", "Settings", "Quit"];
choice = listInput(choices);
files = file.list(".");
selectedFile = listInput(files);
```

A list entry can have a human-readable display name associated with its value:

```ces
listvaluehumanname = name,
```

The selected value is returned. The display name is what the user sees in the list.

### 6.7 Non-blocking key detection

`getKey()` returns a runtime array of normalized lowercase key names. It does not wait for input. On Windows, it reports keys currently held while the Ceescript console window is foregrounded and ignores keys while another window is active. On POSIX terminals, standard terminal input does not provide key-up events, so it reports keypresses available at the time of the call instead of a true held-key state. Supported names include `up`, `down`, `left`, `right`, `enter`, `esc`, `space`, `backspace`, `tab`, `shift`, `ctrl`, `alt`, and lowercase letters.

```ces
keys = getKey();
if keys.includes("w") or keys.includes("up") {
    print "Moving forward";
}
```

The POSIX implementation temporarily enables non-blocking raw terminal input and restores the original terminal settings when the program exits. Windows input events are drained during runtime cleanup so keys do not remain queued for the shell.

### 6.8 Cursor visibility

`cursor.hide()` hides the terminal cursor and `cursor.show()` makes it visible again. Compiled programs automatically show the cursor and reset terminal colours on every normal exit, including explicit `exit` / `exitapp`, end-of-file, and runtime failures.

```ces
cursor.hide();
print "Working...";
cursor.show();
```

### 6.6 Prompted input

`input(prompt)` displays the prompt followed by a space, then reads the user's input:

```ces
name = input("What is your name?");
age = input("How old are you?");
print "Hello, (name)";
```

For example, `input("Name:")` displays `Name: ` before the user types.

## 7. Arithmetic and operators

### 7.1 Arithmetic operators

Ceescript supports the standard arithmetic operators:

| Operator | Meaning |
|---|---|
| `+` | Addition |
| `-` | Subtraction |
| `*` | Multiplication |
| `/` | Division |
| `%` | Remainder |

Expressions follow BODMAS/operator precedence. Parentheses can be used to make evaluation order explicit.

```ces
total = 5 + 3 * 2;
adjusted = (5 + 3) * 2;
remainder = 10 % 3;
```

### 7.2 Compound assignment and increment

```ces
score = 10;
score += 5;
score -= 2;
score++;
score--;
```

These update the existing variable.

### 7.3 Comparisons

| Operator | Meaning |
|---|---|
| `=` | Equal |
| `!=` | Not equal |
| `>` | Greater than |
| `<` | Less than |
| `>=` or `=>` | Greater than or equal |
| `<=` or `=<` | Less than or equal |

A single `=` is used for equality comparisons. Variable assignment also uses `=` when it appears as a statement.

```ces
if score = 10 {
    print "Score is ten";
}

if score => 5 {
    print "Score is at least five";
}
```

### 7.4 Boolean operators

Use `|` or `or` for logical OR. Use `&` or `and` for logical AND.

```ces
if loggedIn = true and hasPermission = true {
    print "Access granted";
}

if mode = "easy" | mode = "normal" {
print "Supported mode";
}
```

Conditions must evaluate to the Boolean values `true` or `false`. Other values are not implicitly treated as true or false.

## 8. Conditional statements

### 8.1 If

```ces
if score >= 10 {
    print "You reached ten points";
}
```

The block runs only when its condition evaluates to `true`.

### 8.2 Else

```ces
if connected = true {
    print "Connected";
} else {
    print "Not connected";
}
```

### 8.3 Else-if and elif

`elif` and `else if` are interchangeable:

```ces
if score >= 90 {
    print "Excellent";
} elif score >= 70 {
    print "Good";
} else if score >= 50 {
    print "Pass";
} else {
    print "Try again";
}
```

Only the first matching branch is executed.

## 9. Loops

### 9.1 While

A `while` loop repeats while its condition is `true`:

```ces
count = 0;
while count < 5 {
    print "Count: (count)";
    count++;
}
```

### 9.2 Break

`break` exits the innermost loop:

```ces
while true {
    print "This runs once";
    break;
}
```

### 9.3 Continue

`continue` skips the rest of the current iteration and moves to the next iteration of the innermost loop:

```ces
count = 0;
while count < 5 {
    count++;
    if count = 3 {
        continue;
    }
    print count;
}
```

## 10. Functions

### 10.1 Declaring a function

Functions can be declared with `fn`, `func`, or `function`. These keywords are aliases.

```ces
fn greet {
    print "Hello!";
    exit;
}

func greetAgain {
    print "Hello again!";
    exit;
}

function showMessage {
    print "A function";
    exit;
}
```

Function names are global. Two global functions cannot have the same name, and a function cannot share a name with a variable.

### 10.2 Parameters

Write parameter names after the function name:

```ces
fn add a b {
    result = a + b;
    return result;
    exit;
}
```

### 10.3 Calling functions

When a function takes multiple arguments, use parentheses and separate arguments with spaces:

```ces
answer = add(5 10);
```

When a function takes exactly one argument, parentheses may be omitted:

```ces
fn greet name {
    print "Hello, (name)!";
    exit;
}

greet "Ceebug";
```

Extra arguments beyond the function's declared parameters are ignored. Omitted parameters receive `null`, so a function can check for missing values and handle them in its own code.

### 10.4 Return and exit

`return` sets the value returned by a function. It does **not** stop execution of the function. Use `exit` to leave the function.

```ces
fn getAnswer {
    return 42;
    exit;
}

answer = getAnswer();
```

A function cannot return multiple times in a row. Put the desired return before the `exit` that ends the function.

### 10.5 Function aliases

Create another name for a function with `function alias`:

```ces
function alias sayHello = greet;
sayHello;
```

The alias refers to the original function. Imported functions are not renamed by an import declaration; define an alias separately if another name is needed.

### 10.6 Private functions

Declare a private function with any of these interchangeable keywords: `privatefunction`, `privatefunc`, `privatefn`, `pfunction`, `pfunc`, or `pfn`.

```ces
pfn internalName value {
    return value + 1;
    exit;
}

fn publicName value {
    return internalName(value);
    exit;
}
```

A private function can be called anywhere in the `.ces` file where it is declared, including from public functions in that file. It is not exported by an import and cannot be called by importing files. Different files can declare private functions with the same name without colliding. Private functions in the embedded standard library are available to other functions in `libs.ces`, but are not exposed to user programs.

## 11. Imports and multiple files

A source file can import declarations from another `.ces` file with `from "path" import name;` or `from "path" import *;`. An import is expanded as though the imported source had been added to the importing file at the import location; it is not an isolated module invocation. Consequently, public declarations participate in the combined file scope. Private variables (`pvar` / `privatevar`) and private functions keep the scope of the file that declares them: code originating in that file, including its own functions, can access them, but the importing file cannot access them directly. Imports are resolved at compile time. Local paths are resolved relative to the importing file. A remote module may use an absolute HTTP or HTTPS URL; relative imports inside that module are resolved against its URL.

```ces
from "libraries/math.ces" import add;
from "https://ceebug.github.io/ceescriptlibs/something.ces" import *;

print add(2, 3);
```

Remote modules are downloaded over HTTP/HTTPS and cached in the user's Ceescript cache directory. Cached modules are used for later builds, including offline builds. Pass `--reload` to bypass the cache and download remote modules again:

```powershell
csc app.ces --reload
```

A failed request or non-200 HTTP response stops compilation and reports the failing URL and status in the compiler's red error output. Remote imports can recursively import other modules; relative imports use the importing module's base URL. Repeated imports of the same module in one compilation are only expanded once.

The compiler also embeds the repository-root `libs.ces` file into the `csc` executable at build time and loads it before every user entry file. No external library file is needed when compiling or running a standalone `csc` executable. Add shared standard-library functions to `libs.ces` and rebuild `csc` for them to become part of the embedded library.

The standard prelude provides these public functions:

- `hexToNumber(text)` and its alias `hexToInt(text)`: convert hexadecimal text to a number.
- `numberToHex(number)` and its alias `intToHex(number)`: convert a non-negative whole number to lowercase hexadecimal text.
- `randomInt(minimum, maximum)` and its alias `randomNumber(minimum, maximum)`: return a cryptographically generated integer in the inclusive range.
- `toLowerCase(text)` and its alias `toLower(text)`: convert text to lowercase.
- `toUpperCase(text)` and its alias `toUpper(text)`: convert text to uppercase.

The prelude also exposes the `libraryName` and `libraryVersion` constants. Its root-level private variables and private helper functions are available only to code in `libs.ces`.

## 12. Arrays

Arrays use JSON array syntax:

```ces
numbers = [1, 2, 3, 4];
mixed = ["text", 12, true, null, [1, 2]];
```

Array values and nested structure follow JSON rules. Ceescript provides array operations with JavaScript-equivalent behaviour.

| Operation | Purpose |
|---|---|
| `push(value)` | Add a value to the end |
| `pop()` | Remove and return the final value |
| `shift()` | Remove and return the first value |
| `unshift(value)` | Add a value to the beginning |
| `slice(start, end)` | Return a selected portion |
| `splice(start, count, ...values)` | Remove and/or insert values |
| `includes(value)` | Check whether a value exists |
| `indexOf(value)` | Find the first matching index |
| `length()` | Get the number of elements |

Examples:

```ces
items = ["red", "green"];
items.push("blue");
first = items.shift();
items.unshift("orange");
hasGreen = items.includes("green");
greenIndex = items.indexOf("green");
itemCount = items.length();
part = items.slice(0, 2);
items.splice(1, 1, "purple");
last = items.pop();
```

## 13. Built-in mathematical functions

Ceescript provides mathematical functions using familiar function-call syntax. The trigonometric family includes `sin` and `asin`, along with corresponding standard trigonometric functions.

```ces
magnitude = abs(-12);
sine = sin(angle);
angle = asin(sine);
```

Use the arithmetic operators for ordinary calculations and the built-in functions for mathematical operations that need them.

## 14. Type conversions

Convert between supported types with conversion functions named in the form `[source type]to[target type]`. The names follow JavaScript-style conversion naming.

```ces
textValue = numberToString(42);
numberValue = stringToNumber("42");
```

Only supported source/target type pairs can be converted. A conversion that is not supported is an error.

## 15. Filesystem

Filesystem operations are accessed through the `file` namespace:

- `file.read`
- `file.list`
- `file.write`
- `file.create`
- `file.delete`
- `file.rename`

Filesystem operations are function calls, so their arguments use parentheses (`()`), not square brackets (`[]`). Arguments are separated by spaces, matching the language's function-call syntax.

Paths are relative to the directory from which the program was executed. Absolute paths are also supported. Because `/` is the string escape character, write each literal slash as `//` inside a string; for example, use `"C://folder//file.txt"` or `"//folder//file.txt"` for absolute paths.

### 15.1 Read

`file.read` reads a text file at executable runtime and returns its contents as a string. The file must exist and be readable when the compiled program runs. Binary-file handling and embedded NUL characters are not supported yet.

```ces
contents = file.read("notes.txt");
```

The path is resolved relative to the compiled program's current working directory unless it is absolute. A missing or unreadable file causes the compiled program to exit with code `1`.

### 15.2 List directory entries

`file.list(path)` returns a runtime array of the names of entries directly inside a directory. It includes files and subdirectories, does not recurse into subdirectories, omits the `.` and `..` navigation entries, and does not guarantee an ordering. The directory is read when the compiled program runs. An empty directory returns an empty array; a missing or unreadable directory causes the compiled program to exit with code `1`. Runtime arrays support `length()`, `includes(value)`, `indexOf(value)`, and indexing.

```ces
entries = file.list(".");
print entries.length();
print entries.includes("README.md");
print entries.indexOf("README.md");
print entries[0];
```

The path follows the same working-directory and absolute-path rules as the other filesystem operations.

### 15.3 Write

`file.write(path contents mode)` writes text to a file. The first argument is the path, the second is the text to write, and the third selects what happens to existing content:

- `overwrite` replaces the existing file contents.
- `append` adds the supplied text to the end of the existing file.

```ces
file.write("notes.txt" "These are the new notes." overwrite);
file.write("notes.txt" "\nAnother line." append);
```

The file is opened when the compiled program runs, not when the compiler is run. The path is resolved relative to the program's current working directory unless it is absolute. If the file cannot be opened, written, or closed successfully, the compiled program exits with code `1`.

### 15.4 Create

`file.create` creates an empty file at the supplied path when the compiled program runs. It exits with code `1` if the file cannot be created:

```ces
file.create("notes.txt");
```

### 15.5 Delete

`file.delete` deletes the file at the supplied path when the compiled program runs. It exits with code `1` if the file cannot be deleted:

```ces
file.delete("old-notes.txt");
```

### 15.6 Rename

`file.rename` renames or moves a file using its source and destination paths when the compiled program runs. It exits with code `1` if the rename fails:

```ces
file.rename("notes.txt" "archive/notes.txt");
```

## 16. Errors, warnings, and information

### 16.1 Raise an error

Use `error` with a message to raise an error:

```ces
error "The configuration is invalid";
```

### 16.2 Handle errors

An `onError` block defines the error handler for the file:

```ces
onError {
print "An error occurred";
}
```

Errors do not have to be caught. By default, an unhandled error is ignored and rethrown. An error raised inside an `onError` handler is sent to the handler again; the program controls how that situation is handled.

An import-name conflict is reported to the importing file's handler.

### 16.3 Warnings

Use `warn()` to raise a warning. An optional `onWarn` block handles warnings:

```ces
onWarn {
    print "A warning was raised";
}

warn("This operation may need attention");
```

### 16.4 Information messages

Use `info()` to report an informational message:

```ces
info("Startup complete");
```

## 17. Program and function termination

### 17.1 Exit

`exit` leaves the current function. At the root level, it ends the program.

```ces
fn stopWork {
    exit;
}

exit;
```

An optional numeric argument sets the process exit code when the program exits:

```ces
exit 0;
```

### 17.2 Exit the entire application

`exitapp` ends the entire application, including when it is called from inside a function:

```ces
fn abortApplication {
    exitapp 1;
}

abortApplication();
```

## 18. Runtime services

### 18.1 Time

`time.sleep(milliseconds)` pauses the compiled program for the requested number of milliseconds. It runs when the executable runs, blocks the current thread, and does not create another thread.

```ces
time.sleep(250);
```

The duration must be a non-negative whole number that fits in a 32-bit unsigned integer.

### 18.2 Environment variables

`env.set(name value)` sets an environment variable for the running program. `env.remove(name)` removes it. These changes affect the compiled program and any child processes it later starts; they do not modify the parent shell's environment.

```ces
env.set("APP_MODE" "production");
env.remove("APP_MODE");
```

Both functions run at executable runtime and end the program with exit code `1` if the operating system reports an error.

`env.get(name)` reads an environment variable when the executable runs and returns its value as a string. If the variable is not set, the program exits with code `1`.

```ces
mode = env.get("APP_MODE");
print mode;
```

### 18.3 Command-line arguments

`args.get(index)` returns a command-line argument as a UTF-8 string. The index is zero-based and excludes the executable name. If the requested argument was not supplied, the program exits with code `1`.

```ces
filename = args.get(0);
print filename;
```

Runtime strings returned by `file.read`, `env.get`, `args.get`, `stdin.read`, `input`, and `listInput` can be printed or used as the contents passed to `file.write`. Runtime-string interpolation, equality and ordering comparisons, and conversion with `stringToNumber` are supported. Runtime numeric values can be used in arithmetic, mathematical built-ins, comparisons, and `numberToString`. Text is represented as UTF-8; the runtime does not yet expose length-aware binary strings, so embedded NUL bytes are not supported by these string operations.

### 18.4 Process management

`process.start(path, arguments...)` launches an executable directly, without invoking a command shell, and returns a process handle. The optional arguments are passed as separate arguments without shell interpretation. Assign the handle to a variable, then pass it to `process.wait(handle)` to wait for the child to exit or `process.kill(handle)` to request termination.

```ces
child = process.start("//usr//bin//tool", "--mode", "safe operation");
exitCode = process.wait(child);
print exitCode;
```

The executable path and arguments may be literal strings or runtime strings. `process.wait` returns the child's exit code as a number and blocks the current thread. It ends the parent program with code `1` only if waiting itself fails; a non-zero child exit code is returned normally. `process.kill` uses the operating system's process-termination facility. A process handle can only be passed to `process.wait` or `process.kill`.

### 18.5 Console streams

`stdin.read()` reads one line from standard input, excluding the line ending, and returns it as a UTF-8 string. At end-of-input it returns an empty string. `stdout.write(text)` and `stderr.write(text)` write a string to the corresponding output stream without adding a newline. On Windows, console input and output use the Unicode `ReadConsoleW` and `WriteConsoleW` APIs, converting between the runtime’s UTF-8 strings and the console’s UTF-16 interface. When standard input or output is redirected to a pipe or file, the runtime reads or writes UTF-8 bytes instead. Windows console input/output code pages are also initialized to UTF-8 for other runtime console operations, and ANSI virtual-terminal processing is enabled when available. Terminal styling is restored at normal process exit when connected to a terminal.

```ces
input = stdin.read();
stdout.write(input);
stderr.write("An example diagnostic");
```

These functions run at executable runtime. Runtime strings from `file.read`, `env.get`, `args.get`, and `stdin.read` can be passed to either output function.

### 18.6 TCP networking

`net.tcp.connect(host port)` opens a TCP connection and returns a handle. `net.send(handle text)` sends all of a string, `net.receive(handle maximum)` waits for and returns up to the requested number of bytes, and `net.close(handle)` closes the connection.

```ces
connection = net.tcp.connect("example.com" 80);
net.send(connection "GET / HTTP/1.0\r\n\r\n");
response = net.receive(connection 4096);
print response;
net.close(connection);
```

The port must be from `1` to `65535`; the receive maximum must be from `1` to `16777216`. TCP operations are blocking. A receive may return fewer bytes than requested because TCP is a byte stream, not a message protocol. These initial functions are for text data; embedded NUL bytes and binary-safe buffers are not supported yet.

### 18.7 UDP networking

`net.udp.open(localPort)` opens a UDP socket bound to the requested local port. Port `0` asks the operating system to choose an available port. `net.udp.send(handle text host port)` sends one datagram, and `net.udp.receive(handle maximum)` waits for one datagram and returns its payload. Use `net.close(handle)` to close the socket.

```ces
socket = net.udp.open(0);
net.udp.send(socket "hello" "127.0.0.1" 9000);
message = net.udp.receive(socket 1024);
print message;
net.close(socket);
```

The destination port must be from `1` to `65535`; the receive maximum must be from `1` to `65507`. UDP sockets use dual-stack IPv6 sockets where supported and resolve destinations using either IPv4 or IPv6, allowing IPv4 and IPv6 addresses. UDP receive returns one datagram and truncates it if it exceeds the requested maximum. These initial functions are for text data; embedded NUL bytes and binary-safe buffers are not supported yet.

### 18.8 Secure random data

`random.secure(byteCount)` obtains cryptographically secure random bytes from the operating system and returns them as lowercase hexadecimal text. The requested byte count must be from `1` to `1048576`; it may be a numeric literal or a runtime string containing a whole-number byte count. The returned string contains twice that many characters.

```ces
token = random.secure(32);
print token;
```

### 18.9 System information

`system.info()` returns operating-system, architecture, processor-count, and host information supported by the current platform.

```ces
information = system.info();
print information;
```

### 18.10 Terminal information

`terminal.info()` returns whether standard output is an interactive terminal and, when available, its column and row dimensions and terminal type.

```ces
terminal = terminal.info();
print terminal;
```

### 18.11 File watching

`file.watch(path)` waits until the specified directory changes and returns an event name such as `created`, `modified`, `deleted`, or `renamed`. This is a blocking operation.

```ces
event = file.watch(".//config");
print event;
```

### 18.12 Serial ports

`serial.read(path, baudRate, maximumBytes)` opens a serial port, configures its baud rate, reads up to the requested number of bytes, and closes it. `serial.write(path, baudRate, contents)` opens the port, writes the supplied text, closes it, and returns `written` on success. Supported baud rates depend on the operating system and device. Reads wait for data for up to approximately one second on POSIX systems. Use a device path such as `//dev//ttyUSB0` on Linux, `//dev//cu.usbserial-*` on macOS, or a COM port such as `COM3` on Windows.

```ces
received = serial.read("//dev//ttyUSB0" 9600 128);
print received;
writeStatus = serial.write("//dev//ttyUSB0" 9600 "hello");
print writeStatus;
```

### 18.13 Bluetooth discovery

`bluetooth.scan()` performs a discovery scan and returns the devices reported by the operating system. On Linux, this currently uses BlueZ's `bluetoothctl` command, which must be installed and available on `PATH`. Windows uses the Windows Bluetooth device API. macOS uses `system_profiler` to report Bluetooth devices known to the operating system. The returned text is platform-formatted device information. `bluetooth.pair(address)` requests pairing on Linux and Windows; pairing is not currently implemented on macOS.

```ces
devices = bluetooth.scan();
print devices;
pairStatus = bluetooth.pair("00:11:22:33:44:55");
print pairStatus;
```

### 18.14 Signal handling

`signal.wait(name)` installs a handler for a supported process signal and blocks until it is received. Supported names are `interrupt`, `terminate`, and `hangup` on POSIX systems; Windows supports `interrupt` and `break` console events. It returns the name supplied to the function.

```ces
received = signal.wait("interrupt");
print received;
```

## 19. Complete example

```ces
# A small example using variables, functions, conditions, loops and arrays. #

appName == "Ceescript example";
items = ["first", "second", "third"];

fn greet name {
    print "Hello, (name)!";
    exit;
}

greet "developer";

count = 0;
while count < items.length() {
    print "Item: (items[count])";
    count++;
}

if count >= 3 {
    print "<#73a7ff>All items were displayed.";
} else {
    warn("The list was shorter than expected");
}

exit 0;
```

## 20. Compiler

Build the compiler from the repository with Rust stable:

```sh
cargo build --release
```

Compile a source file:

```sh
csc hello.ces -o hello
```

Set the optimization level:

```sh
csc hello.ces --opt-level 3 -o hello
```

Set application metadata and an icon:

```sh
csc hello.ces -o hello \
    --app-name "My Application" \
    --app-version 1.0.0 \
    --app-description "An example Ceescript application" \
    --app-author "Your Name"
```

The icon format depends on the operating system:

- Linux: an image file referenced by the generated `.desktop` entry.
- Windows: `.ico`, embedded into the executable along with native version information.
- macOS: `.icns`, copied into a generated `.app` bundle.

On Windows, LLVM's `llvm-rc` is used to compile embedded application resources. On macOS, when metadata is supplied, the output is packaged as an `.app` bundle; use `-o MyApp.app` to choose its bundle name. If the output path does not end in `.app`, the compiler adds that extension.

```sh
# Windows
csc hello.ces -o hello.exe --app-name "My App" --icon app.ico

# macOS
csc hello.ces -o MyApp.app --app-name "My App" --icon app.icns
```

Compiler options:

- `-o`, `--output <path>`: output executable path.
- `--opt-level <0|1|2|3>`: optimization level (default: `2`).
- `--target <triple>`: target selection is reserved; compilation currently targets the host platform.
- `--app-name <name>`: application name.
- `--app-version <version>`: application version metadata.
- `--app-description <text>`: application description metadata.
- `--app-author <name>`: application author metadata.
- `--icon <path>`: application icon.
- `-h`, `--help`: show compiler help.

Cargo builds the compiler itself for the current host operating system by default. Run `cargo build --release`, then use `target/release/csc` (or `target\release\csc.exe` on Windows).

The Ceescript compiler produces a native program for its host platform. Linux metadata creates a `.desktop` entry beside the executable. Windows metadata and `.ico` icons are embedded in the `.exe` using LLVM's resource compiler. macOS metadata creates a `.app` bundle with an `Info.plist`, `PkgInfo`, and optional `.icns` icon. Cross-compilation of Ceescript programs is not implemented yet.