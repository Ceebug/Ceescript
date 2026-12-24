#![cfg(not(all(target_os = "windows", target_arch = "aarch64")))]

// Runtime integration tests compile and execute generated applications. Windows ARM64
// application code generation is currently unsupported by Cranelift, so this entire
// integration-test target is skipped there until that backend limitation is resolved.

use std::{
    fs,
    io::{Read, Write},
    net::{TcpListener, UdpSocket},
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

fn stdout_text(output: &Output) -> String {
    String::from_utf8(output.stdout.clone()).unwrap().replace("\r\n", "\n")
}

fn normalized_text(bytes: &[u8]) -> Vec<u8> {
    String::from_utf8(bytes.to_vec()).unwrap().replace("\r\n", "\n").into_bytes()
}

fn temporary_directory(label: &str) -> PathBuf {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let path =
        std::env::temp_dir().join(format!("ceescript-{label}-{}-{nonce}", std::process::id()));
    fs::create_dir_all(&path).unwrap();
    path
}

fn compile(directory: &Path, source: &str) -> PathBuf {
    let source_path = directory.join("program.ces");
    let output_path = directory.join(if cfg!(windows) {
        "program.exe"
    } else {
        "program"
    });
    fs::write(&source_path, source).unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_csc"))
        .arg(&source_path)
        .arg("-o")
        .arg(&output_path)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "compiler failed: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    output_path
}

#[test]
fn private_variables_shadow_public_values_and_are_scoped_to_function_calls() {
    let directory = temporary_directory("private-variables");
    let executable = compile(&directory, r#"
value = "public";
fn example {
    pvar value = "private";
    print value;
    exit;
}
fn invocation {
    pvar local = "fresh";
    local = "updated";
    print local;
    exit;
}
example();
print value;
invocation();
invocation();
"#);
    let result = Command::new(&executable).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    assert_eq!(stdout_text(&result), "private\npublic\nupdated\nupdated\n");
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn runtime_file_read_and_returned_strings_work_after_compilation() {
    let directory = temporary_directory("runtime-read");
    let executable = compile(
        &directory,
        "contents = file.read(\"input.txt\"); mode = env.get(\"CEE_TEST_MODE\"); file.write(\"copy.txt\" contents overwrite); file.write(\"input.txt\" \"changed after assignment\" overwrite); env.set(\"CEE_TEST_MODE\" \"changed\"); print contents; print mode;",
    );

    // The input deliberately does not exist until after compilation.
    fs::write(directory.join("input.txt"), "created after compilation").unwrap();
    let result = Command::new(&executable)
        .current_dir(&directory)
        .env("CEE_TEST_MODE", "value captured at assignment")
        .output()
        .unwrap();
    assert!(result.status.success());
    assert_eq!(
        stdout_text(&result),
        "created after compilation\nvalue captured at assignment\n"
    );
    assert_eq!(
        fs::read_to_string(directory.join("copy.txt")).unwrap(),
        "created after compilation"
    );
    assert_eq!(
        fs::read_to_string(directory.join("input.txt")).unwrap(),
        "changed after assignment"
    );
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn file_list_returns_immediate_directory_entry_names() {
    let directory = temporary_directory("file-list");
    fs::write(directory.join("alpha.txt"), "alpha").unwrap();
    fs::write(directory.join("zeta space.txt"), "zeta").unwrap();
    fs::write(directory.join("é.txt"), "unicode").unwrap();
    fs::create_dir(directory.join("nested-folder")).unwrap();

    let executable = compile(&directory, "entries = file.list(\".\"); print entries;");
    let result = Command::new(&executable).current_dir(&directory).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    let mut entries: Vec<_> = stdout_text(&result).lines().map(str::to_owned).collect();
    entries.sort();
    let executable_name = if cfg!(windows) { "program.exe" } else { "program" };
    let mut expected = vec!["alpha.txt", "nested-folder", "program.ces", "zeta space.txt", "é.txt"];
    expected.push(executable_name);
    expected.sort();
    assert_eq!(entries, expected);

    let missing_executable = compile(&directory, "print file.list(\"missing-directory\");");
    let missing_result = Command::new(&missing_executable).current_dir(&directory).output().unwrap();
    assert!(!missing_result.status.success());

    let empty = temporary_directory("file-list-empty");
    fs::create_dir(empty.join("empty")).unwrap();
    let empty_executable = compile(&empty, "print file.list(\"empty\");");
    let empty_result = Command::new(&empty_executable).current_dir(&empty).output().unwrap();
    assert!(empty_result.status.success());
    assert_eq!(stdout_text(&empty_result), "\n");

    fs::remove_dir_all(directory).unwrap();
    fs::remove_dir_all(empty).unwrap();
}

#[test]
fn environment_and_command_line_strings_are_runtime_values() {
    let directory = temporary_directory("runtime-values");
    let executable = compile(
        &directory,
        "argument = args.get(0); mode = env.get(\"CEE_TEST_MODE\"); env.set(\"CEE_TEST_MUTATION\" \"set-inside-program\"); changed = env.get(\"CEE_TEST_MUTATION\"); print argument; print mode; print changed; file.write(\"values.txt\" argument overwrite); env.remove(\"CEE_TEST_MUTATION\");",
    );
    let result = Command::new(&executable)
        .current_dir(&directory)
        .arg("argument-from-launch")
        .env("CEE_TEST_MODE", "environment-from-launch")
        .output()
        .unwrap();
    assert!(result.status.success());
    assert_eq!(
        stdout_text(&result),
        "argument-from-launch\nenvironment-from-launch\nset-inside-program\n"
    );
    assert_eq!(
        fs::read_to_string(directory.join("values.txt")).unwrap(),
        "argument-from-launch"
    );

    let remove_executable = compile(
        &directory,
        "env.remove(\"CEE_TEST_MUTATION\"); print env.get(\"CEE_TEST_MUTATION\");",
    );
    let result = Command::new(&remove_executable)
        .env("CEE_TEST_MUTATION", "must-be-removed")
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(1));
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn user_functions_support_parameters_returns_aliases_and_string_interpolation() {
    let directory = temporary_directory("runtime-functions");
    let executable = compile(
        &directory,
        r#"
fn add a b {
    result = a + b;
    return result;
    exit;
}

fn getName {
    return "Ceebug";
    exit;
}

fn greet name {
    print "Hello, (name)!";
    exit;
    print "this must not print";
}

fn returnDoesNotExit {
    return 42;
    print "return keeps running";
    exit;
}

function alias sum = add;
answer = sum(5 10 999);
print answer;
greet "there";
print "Hello, (getName())!";
value = returnDoesNotExit();
print value;
"#,
    );
    let result = Command::new(&executable).output().unwrap();
    assert!(result.status.success());
    assert_eq!(
        stdout_text(&result),
        "15\nHello, there!\nHello, Ceebug!\nreturn keeps running\n42\n"
    );
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn user_functions_can_call_themselves_recursively() {
    let directory = temporary_directory("runtime-function-recursion");
    let executable = compile(
        &directory,
        "fn factorial n { if n <= 1 { return 1; } else { previous = factorial(n - 1); return n * previous; } exit; } answer = factorial(5); print answer;",
    );
    let result = Command::new(&executable).output().unwrap();
    assert!(result.status.success());
    assert_eq!(stdout_text(&result), "120\n");
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn functions_receive_null_for_missing_parameters_and_can_check_them() {
    let directory = temporary_directory("runtime-function-missing-parameter");
    let executable = compile(
        &directory,
        "fn greet name { if name = null { print \"missing name\"; } else { print name; } exit; } greet; greet \"world\";",
    );
    let result = Command::new(&executable).output().unwrap();
    assert!(result.status.success());
    assert_eq!(stdout_text(&result), "missing name\nworld\n");
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn functions_can_be_called_before_declaration_and_aliases_can_chain() {
    let directory = temporary_directory("runtime-function-forward-declaration");
    let executable = compile(
        &directory,
        "answer = first(2 3); print answer; function alias first = second; function alias second = add; fn add a b { return a + b; exit; }",
    );
    let result = Command::new(&executable).output().unwrap();
    assert!(result.status.success());
    assert_eq!(stdout_text(&result), "5\n");
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn one_argument_function_calls_can_omit_parentheses_for_variables() {
    let directory = temporary_directory("runtime-function-one-arg-variable");
    let executable = compile(
        &directory,
        "fn show value { print value; exit; } message = \"variable argument\"; show message;",
    );
    let result = Command::new(&executable).output().unwrap();
    assert!(result.status.success());
    assert_eq!(stdout_text(&result), "variable argument\n");
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn zero_argument_functions_and_bare_function_calls_work() {
    let directory = temporary_directory("runtime-function-bare-call");
    let executable = compile(
        &directory,
        "fn announce { print \"announced\"; exit; } announce; print \"finished\";",
    );
    let result = Command::new(&executable).output().unwrap();
    assert!(result.status.success());
    assert_eq!(stdout_text(&result), "announced\nfinished\n");
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn while_loops_increment_continue_and_break_work() {
    let directory = temporary_directory("runtime-while");
    let executable = compile(
        &directory,
        "count = 0; total = 0; while count < 5 { count++; if count = 3 { continue; } total += count; if count = 4 { break; } print count; } print total;",
    );
    let result = Command::new(&executable).output().unwrap();
    assert!(result.status.success());
    assert_eq!(stdout_text(&result), "1\n2\n7\n");
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn sleep_runs_in_the_executable_and_preserves_statement_order() {
    let directory = temporary_directory("runtime-sleep");
    let executable = compile(
        &directory,
        "print \"start\"; time.sleep(80); print \"finish\";",
    );
    let started = Instant::now();
    let result = Command::new(&executable).output().unwrap();
    let elapsed = started.elapsed();
    assert!(result.status.success());
    assert_eq!(stdout_text(&result), "start\nfinish\n");
    assert!(
        elapsed >= Duration::from_millis(70),
        "sleep returned too early: {elapsed:?}"
    );
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn missing_runtime_file_and_argument_fail_when_program_runs() {
    let directory = temporary_directory("runtime-errors");
    let missing_file = compile(&directory, "print file.read(\"missing.txt\");");
    let result = Command::new(&missing_file)
        .current_dir(&directory)
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(1));

    let missing_argument = compile(&directory, "print args.get(0);");
    let result = Command::new(&missing_argument).output().unwrap();
    assert_eq!(result.status.code(), Some(1));
    fs::remove_dir_all(directory).unwrap();
}

#[cfg(unix)]
#[test]
fn process_start_wait_and_kill_work_without_a_shell() {
    let directory = temporary_directory("runtime-process");
    let executable = compile(
        &directory,
        "finished = process.start(\"//usr//bin//true\"); process.wait(finished); running = process.start(\"//usr//bin//yes\"); process.kill(running); process.wait(running); print \"processes handled\";",
    );
    let result = Command::new(&executable)
        .stdout(Stdio::null())
        .output()
        .unwrap();
    assert!(result.status.success());

    let missing = compile(
        &directory,
        "child = process.start(\"//definitely//not//a//real//executable\"); process.wait(child);",
    );
    let result = Command::new(&missing).output().unwrap();
    assert_eq!(result.status.code(), Some(1));
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn standard_input_and_output_stream_functions_work() {
    let directory = temporary_directory("runtime-stdio");
    let executable = compile(
        &directory,
        "line = stdin.read(); stdout.write(line); stderr.write(\"diagnostic\");",
    );
    let mut child = Command::new(&executable)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"input from stdin\n")
        .unwrap();
    let result = child.wait_with_output().unwrap();
    assert!(result.status.success());
    assert_eq!(result.stdout, b"input from stdin");
    assert_eq!(result.stderr, b"diagnostic");
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn tcp_connect_send_receive_and_close_work() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = thread::spawn(move || {
        let (mut connection, _) = listener.accept().unwrap();
        let mut request = [0u8; 4];
        connection.read_exact(&mut request).unwrap();
        assert_eq!(&request, b"ping");
        connection.write_all(b"pong").unwrap();
    });

    let directory = temporary_directory("runtime-tcp");
    let source = format!(
        "connection = net.tcp.connect(\"127.0.0.1\" {port}); net.send(connection \"ping\"); response = net.receive(connection 4); print response; net.close(connection);"
    );
    let executable = compile(&directory, &source);
    let result = Command::new(&executable).output().unwrap();
    assert!(result.status.success());
    assert_eq!(stdout_text(&result), "pong\n");
    server.join().unwrap();
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn udp_open_send_receive_and_close_work() {
    let server = UdpSocket::bind(("127.0.0.1", 0)).unwrap();
    let port = server.local_addr().unwrap().port();
    let server_thread = thread::spawn(move || {
        let mut request = [0u8; 16];
        let (length, client) = server.recv_from(&mut request).unwrap();
        assert_eq!(&request[..length], b"ping");
        server.send_to(b"pong", client).unwrap();
    });

    let directory = temporary_directory("runtime-udp");
    let source = format!(
        "socket = net.udp.open(0); print \"opened\"; net.udp.send(socket \"ping\" \"127.0.0.1\" {port}); print \"sent\"; response = net.udp.receive(socket 4); print response; net.close(socket);"
    );
    let executable = compile(&directory, &source);
    let result = Command::new(&executable).output().unwrap();
    assert!(
        result.status.success(),
        "UDP program failed; stdout: {:?}; stderr: {}",
        stdout_text(&result),
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(stdout_text(&result), "opened\nsent\npong\n");
    server_thread.join().unwrap();
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn secure_random_returns_the_requested_number_of_hex_encoded_bytes() {
    let directory = temporary_directory("runtime-random");
    let executable = compile(&directory, "secret = random.secure(32); print secret;");
    let result = Command::new(&executable).output().unwrap();
    assert!(result.status.success());
    let output = String::from_utf8(result.stdout).unwrap();
    let secret = output.trim_end();
    assert_eq!(secret.len(), 64);
    assert!(
        secret
            .chars()
            .all(|character| character.is_ascii_hexdigit())
    );
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn text_style_tags_emit_matching_ansi_enable_and_disable_codes() {
    let directory = temporary_directory("runtime-text-styles");
    let executable = compile(
        &directory,
        "print \"<bold>bold</bold> <italic>italic</italic> <underline>underlined</underline> <strikethrough>struck</strikethrough>\"; stdout.write(\"<b>short bold</b> <i>short italic</i> <u>short underline</u> <st>short strike</st>\"); stderr.write(\"<bold>warning</bold>\");",
    );
    let result = Command::new(&executable).output().unwrap();
    assert!(result.status.success());
    assert_eq!(
        normalized_text(&result.stdout),
        b"\x1b[1mbold\x1b[22m \x1b[3mitalic\x1b[23m \x1b[4munderlined\x1b[24m \x1b[9mstruck\x1b[29m\n\x1b[1mshort bold\x1b[22m \x1b[3mshort italic\x1b[23m \x1b[4mshort underline\x1b[24m \x1b[9mshort strike\x1b[29m"
    );
    assert_eq!(result.stderr, b"\x1b[1mwarning\x1b[22m");
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn system_and_terminal_information_are_available_at_runtime() {
    let directory = temporary_directory("runtime-system-info");
    let executable = compile(&directory, "print system.info(); print terminal.info();");
    let result = Command::new(&executable).output().unwrap();
    assert!(result.status.success());
    let output = String::from_utf8(result.stdout).unwrap();
    assert!(output.contains("OS: "), "missing OS information: {output}");
    assert!(
        output.contains("Architecture: "),
        "missing architecture information: {output}"
    );
    assert!(
        output.contains("interactive: "),
        "missing terminal information: {output}"
    );
    assert!(
        output.contains("columns: "),
        "missing terminal dimensions: {output}"
    );
    fs::remove_dir_all(directory).unwrap();
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn file_watch_waits_for_a_directory_change() {
    let directory = temporary_directory("runtime-file-watch");
    let watched = directory.join("watched");
    fs::create_dir(&watched).unwrap();
    let watched_source_path = watched.display().to_string().replace('/', "//");
    let executable = compile(
        &directory,
        &format!("event = file.watch(\"{watched_source_path}\"); print event;"),
    );
    let child = Command::new(&executable)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    thread::sleep(Duration::from_millis(120));
    fs::write(watched.join("created.txt"), "change").unwrap();
    let result = child.wait_with_output().unwrap();
    assert!(result.status.success());
    let event = String::from_utf8(result.stdout).unwrap();
    assert!(
        ["created\n", "modified\n", "deleted\n", "renamed\n"].contains(&event.as_str()),
        "unexpected file-watch event: {event:?}"
    );
    fs::remove_dir_all(directory).unwrap();
}

#[cfg(unix)]
#[test]
fn signal_wait_catches_a_termination_signal() {
    let directory = temporary_directory("runtime-signal");
    let executable = compile(
        &directory,
        "received = signal.wait(\"terminate\"); print received;",
    );
    let child = Command::new(&executable)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    thread::sleep(Duration::from_millis(150));
    let status = Command::new("kill")
        .arg("-TERM")
        .arg(child.id().to_string())
        .status()
        .unwrap();
    assert!(status.success());
    let result = child.wait_with_output().unwrap();
    assert!(result.status.success());
    assert_eq!(stdout_text(&result), "terminate\n");
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn serial_read_reports_an_unavailable_device_at_runtime() {
    let directory = temporary_directory("runtime-serial");
    let executable = compile(
        &directory,
        "data = serial.read(\"//dev//ceescript-no-such-serial-device\" 9600 32); print data;",
    );
    let result = Command::new(&executable).output().unwrap();
    assert_eq!(result.status.code(), Some(1));
    fs::remove_dir_all(directory).unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn bluetooth_scan_and_pair_use_the_platform_command() {
    use std::os::unix::fs::PermissionsExt;

    let directory = temporary_directory("runtime-bluetooth");
    let bin = directory.join("bin");
    fs::create_dir(&bin).unwrap();
    let command = bin.join("bluetoothctl");
    fs::write(
        &command,
        "#!/bin/sh\nif [ \"$1\" = \"devices\" ]; then echo 'Device 00:11:22:33:44:55 Test Device'; fi\nif [ \"$1\" = \"pair\" ]; then printf '%s' \"$2\" > \"$PAIR_LOG\"; fi\nexit 0\n",
    )
    .unwrap();
    let mut permissions = fs::metadata(&command).unwrap().permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&command, permissions).unwrap();

    let executable = compile(
        &directory,
        "devices = bluetooth.scan(); print devices; result = bluetooth.pair(\"00:11:22:33:44:55\"); print result;",
    );
    let pair_log = directory.join("pair-arguments.txt");
    let result = Command::new(&executable)
        .env(
            "PATH",
            format!(
                "{}:{}",
                bin.display(),
                std::env::var("PATH").unwrap_or_default()
            ),
        )
        .env("PAIR_LOG", &pair_log)
        .output()
        .unwrap();
    assert!(result.status.success());
    let output = String::from_utf8(result.stdout).unwrap();
    assert!(
        output.contains("Test Device") && output.ends_with("paired\n"),
        "unexpected Bluetooth output: {output:?}; stderr: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(fs::read_to_string(pair_log).unwrap(), "00:11:22:33:44:55");
    fs::remove_dir_all(directory).unwrap();
}

#[cfg(target_os = "macos")]
#[test]
fn macos_bluetooth_discovery_uses_system_profiler() {
    let directory = temporary_directory("runtime-macos-bluetooth");
    let executable = compile(&directory, "devices = bluetooth.scan(); print devices;");
    let result = Command::new(&executable).output().unwrap();
    assert!(
        result.status.success(),
        "macOS Bluetooth discovery failed: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(
        !result.stdout.is_empty(),
        "system_profiler returned no Bluetooth information"
    );
    fs::remove_dir_all(directory).unwrap();
}

#[cfg(target_os = "macos")]
#[test]
fn macos_application_metadata_creates_a_valid_app_bundle() {
    let directory = temporary_directory("runtime-macos-app");
    let source = directory.join("program.ces");
    let bundle = directory.join("Sample.app");
    fs::write(&source, "print \"hello from macOS\";").unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_csc"))
        .arg(&source)
        .arg("-o")
        .arg(&bundle)
        .arg("--app-name")
        .arg("Sample App")
        .arg("--app-version")
        .arg("1.2.3")
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "macOS app bundle creation failed: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    let executable = bundle.join("Contents/MacOS/Sample");
    assert!(executable.is_file(), "app executable was not created");
    let plist = fs::read_to_string(bundle.join("Contents/Info.plist")).unwrap();
    assert!(plist.contains("<string>Sample App</string>"));
    assert!(plist.contains("<string>1.2.3</string>"));
    fs::remove_dir_all(directory).unwrap();
}


#[test]
fn arrays_support_literals_mutation_search_slicing_and_indexing() {
    let directory = temporary_directory("arrays");
    let executable = compile(&directory, r#"
items = ["red", "green", 3, true, null];
items.push("blue");
first = items.shift();
items.unshift("orange");
hasGreen = items.includes("green");
greenIndex = items.indexOf("green");
itemCount = items.length();
part = items.slice(0, 2);
removed = items.splice(1, 1, "purple");
last = items.pop();
print items;
print first;
print hasGreen;
print greenIndex;
print itemCount;
print part;
print removed;
print last;
print items[0];
"#);
    let result = Command::new(&executable).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    assert_eq!(stdout_text(&result), "[orange, purple, 3, true, null]\nred\ntrue\n1\n6\n[orange, green]\n[green]\nblue\norange\n");
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn arrays_support_variadic_mutations_and_negative_slice_positions() {
    let directory = temporary_directory("array-extended");
    let executable = compile(&directory, r#"
items = ["c", "d"];
items.unshift("a", "b");
items.push("e", "f");
tail = items.slice(-3);
removed = items.splice(-2, 1, "x", "y");
print items;
print tail;
print removed;
print items.includes("f");
print items.indexOf("missing");
"#);
    let output = Command::new(&executable).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(stdout_text(&output), "[a, b, c, d, x, y, f]\n[d, e, f]\n[e]\ntrue\n-1\n");
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn list_input_supports_non_interactive_selection_and_rpls_replaces_output() {
    let directory = temporary_directory("terminal-builtins");
    let executable = compile(&directory, r#"
choice = listInput("16", "24", "32", "48", "64");
print choice;
rpls "Screen replaced";
"#);
    let result = Command::new(&executable)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut child = result;
    child.stdin.take().unwrap().write_all(b"5\n").unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    assert_eq!(stdout_text(&output), "1) 16\n2) 24\n3) 32\n4) 48\n5) 64\nChoose an option (1-5): 64\nScreen replaced\n");
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn input_prompt_and_dynamic_secure_random_selection_work() {
    let directory = temporary_directory("input-and-dynamic-random");
    let executable = compile(&directory, r#"
byteCount = listInput("16", "24", "32");
token = random.secure(byteCount);
file.write("token.txt" token overwrite);
task = input("Task");
file.write("task.txt" task overwrite);
"#);
    let mut child = Command::new(&executable)
        .current_dir(&directory)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(b"2\nWrite examples\n").unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(fs::metadata(directory.join("token.txt")).unwrap().len(), 48);
    assert_eq!(fs::read_to_string(directory.join("task.txt")).unwrap(), "Write examples");
    assert!(stdout_text(&output).contains("Task "));
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn hex_foreground_and_background_tags_emit_truecolour_ansi() {
    let directory = temporary_directory("hex-colours");
    let executable = compile(&directory, "print \"<#ff8800>orange <##202020>background\";");
    let output = Command::new(&executable).output().unwrap();
    assert!(output.status.success());
    assert_eq!(normalized_text(&output.stdout), b"\x1b[38;2;255;136;0morange \x1b[48;2;32;32;32mbackground\n");
    fs::remove_dir_all(directory).unwrap();
}


#[test]
fn process_start_accepts_a_runtime_command_line_path() {
    let directory = temporary_directory("process-runtime-path");
    let executable = compile(&directory, "program = args.get(0); child = process.start(program); process.wait(child); print \"finished\";");
    let result = Command::new(&executable)
        .arg(if cfg!(windows) { "C:\\Windows\\System32\\whoami.exe" } else { "/usr/bin/true" })
        .output()
        .unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    assert!(stdout_text(&result).ends_with("finished\n"));
    fs::remove_dir_all(directory).unwrap();
}

#[cfg(unix)]
#[test]
fn signal_wait_can_be_used_as_a_standalone_statement() {
    let directory = temporary_directory("signal-standalone");
    let executable = compile(&directory, "signal.wait(\"terminate\"); print \"signal received\";");
    let child = Command::new(&executable).stdout(Stdio::piped()).spawn().unwrap();
    thread::sleep(Duration::from_millis(100));
    let status = Command::new("kill")
        .args(["-TERM", &child.id().to_string()])
        .status()
        .unwrap();
    assert!(status.success());
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    assert_eq!(stdout_text(&output), "terminate\nsignal received\n");
    fs::remove_dir_all(directory).unwrap();
}
#[test]
fn closable_hex_colour_tags_reset_foreground_and_background() {
    let directory = temporary_directory("closable-hex-colours");
    let executable = compile(
        &directory,
        "print \"<#ff0000>red</#> plain <##000000>dark</##> normal\";",
    );
    let output = Command::new(&executable).output().unwrap();
    assert!(output.status.success());
    assert_eq!(
        normalized_text(&output.stdout),
        b"\x1b[38;2;255;0;0mred\x1b[39m plain \x1b[48;2;0;0;0mdark\x1b[49m normal\n"
    );
    fs::remove_dir_all(directory).unwrap();
}

#[cfg(unix)]
#[test]
fn udp_sockets_support_ipv6_loopback() {
    let server = UdpSocket::bind("[::1]:0").unwrap();
    let port = server.local_addr().unwrap().port();
    let server_thread = thread::spawn(move || {
        let mut request = [0u8; 32];
        let (length, client) = server.recv_from(&mut request).unwrap();
        assert_eq!(&request[..length], b"ipv6 ping");
        server.send_to(b"ipv6 pong", client).unwrap();
    });

    let directory = temporary_directory("udp-ipv6");
    let source = format!(
        "socket = net.udp.open(0); net.udp.send(socket \"ipv6 ping\" \"::1\" {port}); response = net.udp.receive(socket 32); print response; net.close(socket);"
    );
    let executable = compile(&directory, &source);
    let output = Command::new(&executable).output().unwrap();
    assert!(
        output.status.success(),
        "IPv6 UDP failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(stdout_text(&output), "ipv6 pong\n");
    server_thread.join().unwrap();
    fs::remove_dir_all(directory).unwrap();
}
