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
    let source_path = directory.join("program.cs");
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
    assert_eq!(stdout_text(&result), "announced\nfinished\