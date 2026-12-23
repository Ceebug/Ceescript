# Ceescript language guide

Ceescript is a case-insensitive programming language. Source files use the `.cs` extension. This guide describes the language syntax and behaviour as the language is designed to work.

## 1. Basic program structure

A Ceescript program is a sequence of statements. Every statement ends with a semicolon (`;`). Blocks use braces (`{` and `}`).

```cs
print "Hello!";
print "This is another statement.";
```

Keywords and identifiers are case-insensitive. These statements use the same keyword:

```cs
print "Hello";
PRINT "Hello";
PrInT "Hello";
```

Names are also case-insensitive, so `score`, `Score`, and `SCORE` refer to the same name in the same scope.

## 2. Comments

A comment begins with `#` and ends at the next `#`. Comments can span multiple lines. A closing `#` is required.

```cs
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

```cs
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

```cs
score = 10;
score = 15;
print "Score: (score)";
```

Public variables are global. A public variable declared inside a function is still global rather than belonging only to that function.

A variable can be read by code that has access to its scope and has not been shadowed by a same-named private variable.

### 4.2 Constants

Use two equals signs when declaring a constant:

```cs
maxPlayers == 8;
appName == "Ceescript demo";
```

A constant cannot be reassigned. Attempting to assign a new value to it is an error.

```cs
maxPlayers == 8;
# maxPlayers = 10;  This would be an error. #
```

### 4.3 Private variables

Use `pvar` or `privatevar` to declare a private variable:

```cs
pvar temporary = 5;
privatevar message = "Only this file can access this root variable";
```

At the root of a file, a private variable is file-private: it can be used by that file but is not exposed to files importing it.

Inside a function, a private variable belongs to that function invocation. It is destroyed when that invocation exits. A function's private variables are not visible to other functions, including functions called by that function.

A public and private variable may have the same name. The private variable takes precedence in its own scope; the public variable remains a separate value.

```cs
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

```cs
message = "A string";
paragraph = "First line
Second line";
```

### 5.1 String escapes

A slash (`/`) escapes the character immediately after it. The newline escape is `/n`.

```cs
print "First line/nSecond line";
print "A literal slash sequence: //n";
```

Each additional slash escapes the next slash. This lets a string contain a literal slash followed by text that would otherwise be interpreted as an escape.

### 5.2 Insert a function result

Place a function call inside parentheses within a string to insert its returned value:

```cs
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

```cs
print "<#ff8800>Orange text";
print "<##202020>Text on a dark background";
print "<#73a7ff>Blue text<##101820> on a dark background";
```

The hexadecimal value specifies the colour. A later tag changes that colour again.

### 5.4 Text style tags

Text can also be styled with MiniMessage-style tags. Each opening tag enables a style, and its matching closing tag disables that style:

| Style | Opening tag | Closing tag | ANSI enable / disable |
|---|---|---|---|
| Bold | `<bold>` or `<b>` | `</bold>` or `</b>` | `1` / `22` |
| Italic | `<italic>` or `<i>` | `</italic>` or `</i>` | `3` / `23` |
| Underline | `<underline>` or `<u>` | `</underline>` or `</u>` | `4` / `24` |
| Strikethrough | `<strikethrough>` or `<st>` | `</strikethrough>` or `</st>` | `9` / `29` |

```cs
print "<bold>Important</bold> normal text";
print "<i>Italic</i> and <u>underlined</u>";
print "<st>Deprecated</st> <b>Current</b>";
```

The tags are converted to ANSI escape sequences when text is written to the terminal. They work with `print`, `stdout.write`, and `stderr.write`. Closing a tag disables only its corresponding style rather than resetting every active style.

## 6. Output and terminal display

### 6.1 Print

`print` writes text to the terminal:

```cs
print "Hello, world!";
name = "Ceescript";
print "Welcome to (name)";
```

### 6.2 Clear the screen

The following commands are aliases and clear the terminal:

```cs
cls;
clearscreen;
clear;
```

### 6.3 Replace the screen

The following commands replace the current screen contents with the supplied string or variable:

```cs
rpls "Dashboard";
replacescreen dashboard;
rplacescreen "Status: ready";
```

### 6.4 Read terminal dimensions

`getConsoleSize` returns the terminal dimensions in monospace character cells.

```cs
dimensions = getConsoleSize();
width = getConsoleSize(x);
height = getConsoleSize(y);
```

With no argument, the function returns both dimensions (x and y). Pass `x` to obtain the width or `y` to obtain the height.

### 6.5 List selection input

`listInput` displays a selectable list. It has no title. The user navigates with the arrow keys. The selected entry is highlighted by swapping its foreground and background colours.

```cs
choice = listInput("Start", "Settings", "Quit");
```

A list entry can have a human-readable display name associated with its value:

```cs
listvaluehumanname = name,
```

The selected value is returned. The display name is what the user sees in the list.

### 6.6 Prompted input

`input(prompt)` displays the prompt followed by a space, then reads the user's input:

```cs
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

```cs
total = 5 + 3 * 2;
adjusted = (5 + 3) * 2;
remainder = 10 % 3;
```

### 7.2 Compound assignment and increment

```cs
score = 10;
score += 5;
sc