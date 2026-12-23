# Ceescript comprehensive compile test.
Compile this file only. It is designed to exercise language syntax and built-in calls.
Runtime service calls below are not intended to be executed during this test. #

# 1. Values, variables, constants, and comments. #
enabled = true;
disabled = false;
wholeNumber = 42;
decimalNumber = 3.14159;
textValue = "Ceescript";
emptyValue = null;
mixedArray = ["text", 12, true, null, [1, 2, 3]];
maxItems == 64;
appName == "Ceescript compile test";

pvar privateRoot = "private";
privatevar anotherPrivateRoot = 123;

# 2. Strings, escapes, interpolation, and styling tags. #
plainText = "A normal string";
multiLineText = "First line
Second line";
escapedText = "Line one/nLine two";
slashText = "A literal slash: //";
interpolatedText = "App: (appName)";
styledText = "<bold>bold</bold> <italic>italic</italic> <underline>underline</underline>";
moreStyles = "<b>bold</b> <i>italic</i> <u>underline</u> <st>strike</st>";
colouredText = "<#73a7ff>foreground <##171d24>background";
print "Compile test output";
print plainText;
stdout.write("stdout test");
stderr.write("stderr test");

# 3. Arithmetic, precedence, assignment, comparisons, and booleans. #
sum = 10 + 5;
difference = 10 - 5;
product = 10 * 5;
quotient = 10 / 5;
remainder = 10 % 3;
precedence = 5 + 3 * 2;
parenthesized = (5 + 3) * 2;
sum += 1;
sum -= 1;
sum++;
sum--;

equalResult = sum = 10;
notEqualResult = sum != 11;
greaterResult = sum > 2;
lessResult = sum < 20;
greaterEqualResult = sum >= 10;
greaterEqualAlternate = sum => 10;
lessEqualResult = sum <= 10;
# lessEqualAlternate = sum =< 10;
booleanAnd = true & false;
booleanOr = true | false;
booleanAndWord = true and false;
booleanOrWord = true or false;

# 4. Conditional branches and alternate spellings. #
if enabled = true {
    print "if branch";
} else {
    print "else branch";
}

if wholeNumber > 100 {
    print "large";
} elif wholeNumber > 50 {
    print "medium";
} else if wholeNumber = 42 {
    print "expected";
} else {
    print "other";
}

if enabled = true and disabled = false {
    print "boolean condition";
}
if appName = "Ceescript" | appName = "Other" {
    print "or condition";
}

# 5. Loops, break, and continue. #
loopCounter = 0;
while loopCounter < 3 {
    loopCounter++;
    if loopCounter = 2 {
        continue;
    }
    print loopCounter;
}

while true {
    break;
}

# 6. Functions, parameters, returns, exits, and aliases. #
fn addValues a b {
    result = a + b;
    return result;
    exit;
}

func greetUser name {
    print "Hello, (name)";
    exit;
}

function multiplyValues a b {
    return a * b;
    exit;
}

fn noArguments {
    return "done";
    exit;
}

function alias addAlias = addValues;

# Calls with multiple arguments and one argument. #
answer = addValues(5 10);
productAnswer = multiplyValues(3 4);
greetUser "Ceescript";
aliasAnswer = addAlias(1 2);
completion = noArguments();

# 7. Arrays, indexing, mutation, and array methods. #
numbers = [1, 2, 3, 4];
mixed = ["alpha", 25, true, null, [7, 8]];
firstNumber = numbers[0];
nestedNumber = mixed[4][1];
numbers.push(5);
removedLast = numbers.pop();
removedFirst = numbers.shift();
numbers.unshift(0);
containsThree = numbers.includes(3);
threeIndex = numbers.indexOf(3);
numberCount = numbers.length();
numberSlice = numbers.slice(0, 2);
numbers.splice(1, 1, 99);
negativeSlice = numbers.slice(-2);
negativeSplice = numbers.splice(-1, 1);

# 8. Mathematical built-ins and type conversions. #
absoluteValue = abs(-12);
roundedValue = round(3.5);
floorValue = floor(3.9);
ceilingValue = ceil(3.1);
sineValue = sin(1);
cosineValue = cos(1);
tangentValue = tan(1);
arcSineValue = asin(0.5);
arcCosineValue = acos(0.5);
arcTangentValue = atan(1);
squareRootValue = sqrt(16);
powerValue = pow(2, 3);
numberText = numberToString(42);
parsedNumber = stringToNumber("42");

# 9. Terminal helpers and user input. #
terminalDimensions = getConsoleSize();
terminalWidth = getConsoleSize(x);
terminalHeight = getConsoleSize(y);
selectedOption = listInput("First", "Second", "Third");
promptedText = input("Enter text:");
cls;
clearscreen;
clear;
rpls "Replacement screen";
replacescreen "Replacement screen";
rplacescreen "Replacement screen";

# 10. Filesystem API. These calls are compiled, not executed. #
fileContents = file.read("compile-test.txt");
file.write("compile-test.txt" "test contents" overwrite);
file.write("compile-test.txt" "/nmore contents" append);
file.create("compile-test-created.txt");
file.rename("compile-test-created.txt" "compile-test-renamed.txt");
file.delete("compile-test-renamed.txt");
watchEvent = file.watch(".");

# 11. Error, warning, and information handlers. 
onError {
    print "Error handler syntax";
}

onWarn {
    print "Warning handler syntax";
}
#
warn("Compile test warning");
info("Compile test information");

# 12. Program arguments, environment, time, and process management. #
environmentValue = env.get("PATH");
env.set("CEE_COMPILE_TEST" "enabled");
env.remove("CEE_COMPILE_TEST");
argumentValue = args.get(0);
time.sleep(1);
childProcess = process.start("compile-test-child");
process.wait(childProcess);
# process.kill(childProcess); #

# 13. Standard input and output streams. #
stdinValue = stdin.read();
stdout.write("stream output");
stderr.write("stream error");

# 14. TCP networking. #
tcpConnection = net.tcp.connect("127.0.0.1" 80);
net.send(tcpConnection "GET / HTTP/1.0");
tcpResponse = net.receive(tcpConnection 128);
net.close(tcpConnection);

# 15. UDP networking. #
udpSocket = net.udp.open(0);
net.udp.send(udpSocket "compile test" "127.0.0.1" 9000);
udpMessage = net.udp.receive(udpSocket 128);
net.close(udpSocket);

# 16. Random data and system/terminal information. #
randomToken = random.secure(16);
systemInformation = system.info();
terminalInformation = terminal.info();

# 17. Serial ports and Bluetooth. #
serialData = serial.read("COM1" 9600 16);
serialWriteStatus = serial.write("COM1" 9600 "test");
bluetoothDevices = bluetooth.scan();
bluetoothPairStatus = bluetooth.pair("00:11:22:33:44:55");

# 18. Signal handling. #
signalName = signal.wait("interrupt");

# 19. Function termination forms. #
fn functionExitTest {
    exit;
}

fn returnAndExitTest {
    return 0;
    exit;
}

fn applicationExitTest {
    exitapp 0;
}

# End of compile test. #
print "Ceescript compile test source parsed.";

