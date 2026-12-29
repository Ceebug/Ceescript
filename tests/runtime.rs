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
        .arg("--o")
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
fn declarations_conflicting_with_functions_are_rejected_without_executing_branches() {
    let directory = temporary_directory("runtime-static-symbol-conflict");
    let (_, output) = compile_with_flags(&directory, r#"
if false { sharedName = 1; }
fn sharedName { return 2; exit; }
"#, &[]);
    assert!(!output.status.success(), "variable/function name conflict was not detected statically");
    fs::remove_dir_all(directory).unwrap();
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
fn private_function_keywords_are_file_scoped_and_not_exported() {
    let directory = temporary_directory("private-functions");
    fs::create_dir_all(directory.join("modules")).unwrap();
    fs::write(directory.join("modules/first.ces"), r#"
privatefunction secret { return "first"; exit; }
fn firstPublic { return secret(); exit; }
"#).unwrap();
    fs::write(directory.join("modules/second.ces"), r#"
pfn secret { return "second"; exit; }
fn secondPublic { return secret(); exit; }
"#).unwrap();
    let source = r#"
privatefunc privateFuncOne { return "one"; exit; }
privatefn privateFnOne { return "two"; exit; }
pfunction pFunctionOne { return "three"; exit; }
pfunc pFuncOne { return "four"; exit; }
pfn pFnOne { return "five"; exit; }
fn callsPrivateFunctions {
    print privateFuncOne();
    print privateFnOne();
    print pFunctionOne();
    print pFuncOne();
    print pFnOne();
    exit;
}
from "modules/first.ces" import firstPublic;
from "modules/second.ces" import secondPublic;
callsPrivateFunctions();
print firstPublic();
print secondPublic();
"#;
    let executable = compile(&directory, source);
    let output = Command::new(&executable).current_dir(&directory).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(stdout_text(&output), "one\ntwo\nthree\nfour\nfive\nfirst\nsecond\n");

    let denied = compile_with_flags(&directory, r#"from "modules/first.ces" import secret; print secret();"#, &[]).1;
    assert!(!denied.status.success(), "private function was exported");
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn runtime_dependent_branches_assign_values_that_are_used_after_the_branch() {
    let directory = temporary_directory("runtime-branch-assignment");
    let executable = compile(&directory, r#"
if args.get(0) = "yes" {
    selected = "yes";
} else {
    selected = "no";
}
print selected;
"#);
    for (argument, expected) in [("yes", "yes\n"), ("no", "no\n")] {
        let output = Command::new(&executable).arg(argument).output().unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        assert_eq!(stdout_text(&output), expected);
    }
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn private_variables_can_be_declared_inside_runtime_dependent_if_branches() {
    let directory = temporary_directory("private-runtime-if");
    let executable = compile(&directory, r#"
fn show value {
    if value > 0 {
        pvar branchLocal = "inside";
        print branchLocal;
    } else {
        pvar otherLocal = "else";
        print otherLocal;
    }
    exit;
}
show(1);
show(0);
"#);
    let output = Command::new(&executable).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(stdout_text(&output), "inside\nelse\n");
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn imported_private_variables_are_visible_only_to_their_own_module_code() {
    let directory = temporary_directory("imported-private-variable-scope");
    fs::create_dir_all(directory.join("modules")).unwrap();
    fs::write(directory.join("modules/secrets.ces"), r#"
pvar secret = "module secret";
fn revealSecret { return secret; exit; }
"#).unwrap();
    let executable = compile(&directory, r#"
from "modules/secrets.ces" import revealSecret;
print revealSecret();
"#);
    let output = Command::new(&executable).current_dir(&directory).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(stdout_text(&output), "module secret\n");

    let (_, denied) = compile_with_flags(&directory, r#"
from "modules/secrets.ces" import revealSecret;
print secret;
"#, &[]);
    assert!(!denied.status.success(), "imported pvar leaked into the importing file");
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn imported_private_functions_remain_module_scoped() {
    let directory = temporary_directory("imported-private-function-scope");
    fs::create_dir_all(directory.join("modules")).unwrap();
    fs::write(directory.join("modules/private_functions.ces"), r#"
pfn secretHelper { return "private helper"; exit; }
fn publicFunction { return secretHelper(); exit; }
"#).unwrap();
    let executable = compile(&directory, r#"
from "modules/private_functions.ces" import publicFunction;
print publicFunction();
"#);
    let output = Command::new(&executable).current_dir(&directory).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(stdout_text(&output), "private helper\n");
    let (_, denied) = compile_with_flags(&directory, r#"
from "modules/private_functions.ces" import publicFunction;
print secretHelper();
"#, &[]);
    assert!(!denied.status.success(), "imported private function leaked into the importing file");
    fs::remove_dir_all(directory).unwrap();
}
#[test]
fn static_string_slice_accepts_runtime_numeric_indices() {
    let directory = temporary_directory("static-string-runtime-slice");
    let executable = compile(&directory, r#"
index = 1;
print "abcdef".slice(index, index + 3);
index++;
print "abcdef".slice(index, index + 3);
"#);
    let output = Command::new(&executable).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(stdout_text(&output), "bcd\ncde\n");
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn string_methods_work_on_literals_static_and_runtime_strings() {
    let directory = temporary_directory("string-methods");
    let executable = compile(&directory, r#"
print "0123456789abcdef".indexOf("c");
print "0123456789abcdef".length;
print "0123456789abcdef".length();
print "0123456789abcdef".slice(10, 13);
runtimeText = args.get(0);
needle = args.get(1);
print runtimeText.length;
print runtimeText.length();
print runtimeText.slice(1, 3);
runtimeStart = stringToNumber(args.get(2));
runtimeEnd = stringToNumber(args.get(3));
print runtimeText.slice(runtimeStart, runtimeEnd);
print runtimeText.slice(runtimeStart);
print runtimeText.indexOf(needle);
print runtimeText.indexOf("🙂");
"#);
    let output = Command::new(&executable).args(["Aλ🙂Z", "λ", "1", "3"]).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(stdout_text(&output), "12\n16\n16\nabc\n4\n4\nλ🙂\nλ🙂\nλ🙂Z\n1\n2\n");
    fs::remove_dir_all(directory).unwrap();
}


#[test]
fn embedded_standard_library_exports_functions_aliases_and_constants_only() {
    let directory = temporary_directory("embedded-standard-library");
    let executable = compile(&directory, r##"
print hexToNumber("2a");
print hexToNumber("FF");
print hexToNumber("#2a");
print hexToNumber("0x2a");
print numberToHex(255);
print numberToHex(0);
print intToHex(42);
print hexToInt("10");
print toLowerCase("MiXeD");
print toUpperCase("MiXeD");
print toLower("ABC");
print toUpper("abc");
print libraryName;
print libraryVersion;
runtimeText = args.get(0);
print toLowerCase(runtimeText);
print toUpperCase(runtimeText);
print hexToNumber(args.get(1));
runtimeNumber = stringToNumber(args.get(2));
print numberToHex(runtimeNumber);
randomValue = randomInt(stringToNumber(args.get(3)), stringToNumber(args.get(4)));
if randomValue < 10 or randomValue > 20 {
    print "random-out-of-range";
} else {
    print "random-in-range";
}
randomAlias = randomNumber(1, 1);
print randomAlias;
"##);
    let output = Command::new(&executable).args(["MiXeD", "deadbeef", "4095", "10", "20"]).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(stdout_text(&output), "42\n255\n42\n42\nff\n0\n2a\n16\nmixed\nMIXED\nabc\nABC\nCeescript Standard Library\n1.0.0\nmixed\nMIXED\n3735928559\nfff\nrandom-in-range\n1\n");

    let private_hidden = compile_with_flags(&directory, "print __hexDigits;", &[]).1;
    assert!(!private_hidden.status.success(), "libs.ces private root variable leaked");
    let private_function_hidden = compile_with_flags(&directory, "print __hexDigitValue(\"a\");", &[]).1;
    assert!(!private_function_hidden.status.success(), "libs.ces private function leaked");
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
fn string_to_number_accepts_runtime_strings_and_supports_arithmetic() {
    let directory = temporary_directory("runtime-string-to-number");
    let executable = compile(&directory, r#"
parsed = stringToNumber(args.get(0));
print parsed;
formatted = numberToString(parsed);
print formatted;
print "Parsed: (parsed)";
result = parsed * 2 + 1;
print result;
print abs(parsed - 15);
print floor(parsed / 5);
print pow(parsed, 2);
print parsed % 5;
if result = 25 {
    print "numeric comparison passed";
} else {
    print "numeric comparison failed";
}
"#);
    let result = Command::new(&executable).arg("12").output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    assert_eq!(stdout_text(&result), "12\n12\nParsed: 12\n25\n3\n2\n144\n2\nnumeric comparison passed\n");

    let invalid = Command::new(&executable).arg("not-a-number").output().unwrap();
    assert_eq!(invalid.status.code(), Some(1));
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn runtime_strings_can_be_interpolated_and_written() {
    let directory = temporary_directory("runtime-string-interpolation");
    fs::write(directory.join("value.txt"), "from disk").unwrap();
    let executable = compile(&directory, r#"
value = file.read("value.txt");
message = "Value: (value)!";
print message;
file.write("copy.txt" "Prefix (value) suffix" overwrite);
"#);
    let result = Command::new(&executable).current_dir(&directory).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    assert_eq!(stdout_text(&result), "Value: from disk!\n");
    assert_eq!(fs::read_to_string(directory.join("copy.txt")).unwrap(), "Prefix from disk suffix");
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn comprehensive_installed_compiler_smoke_program_runs_end_to_end() {
    let directory = temporary_directory("comprehensive-smoke");
    let child_directory = directory.join("child");
    fs::create_dir_all(&child_directory).unwrap();
    let child_source = fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/smoke-child.ces")
    ).unwrap();
    let child = compile(&child_directory, &child_source);
    let smoke_source = fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/smoke.ces")
    ).unwrap();
    let executable = compile(&directory, &smoke_source);
    let mut process = Command::new(&executable)
        .arg(&child)
        .arg("12")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    process.stdin.take().unwrap().write_all(b"hello from stdin\n2\n").unwrap();
    let result = process.wait_with_output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    let stdout = String::from_utf8_lossy(&result.stdout).replace("\r\n", "\n");
    let stderr = String::from_utf8_lossy(&result.stderr);
    for marker in [
        "SMOKE:language\n", "SMOKE:string-comparison\n", "SMOKE:interpolation:smoke value\n",
        "SMOKE:number:12:25\n", "SMOKE:number-comparison\n", "SMOKE:file-list\n",
        "SMOKE:environment\n", "SMOKE:process\n", "SMOKE:input:hello from stdin\n",
        "SMOKE:list-input:second\n", "SMOKE:complete\n",
    ] {
        assert!(stdout.contains(marker), "missing {marker:?} in smoke output:\n{stdout}");
    }
    assert!(stdout.contains("argument with spaces\nunicode λ\n"), "child arguments were not passed correctly:\n{stdout}");
    assert!(stderr.contains("SMOKE:stderr"), "stderr smoke marker missing: {stderr}");
    assert!(stderr.contains("Warning: SMOKE:warning"), "warning API did not run: {stderr}");
    assert!(stderr.contains("Info: SMOKE:information"), "information API did not run: {stderr}");
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn runtime_string_comparisons_support_equality_and_ordering() {
    let directory = temporary_directory("runtime-string-comparisons");
    fs::write(directory.join("value.txt"), "cedar").unwrap();
    let executable = compile(&directory, r#"
value = file.read("value.txt");
print value = "cedar";
print value != "oak";
print value > "birch";
print value < "dogwood";
print value >= "cedar";
print value <= "cedar";
other = args.get(0);
print value = other;
"#);
    let result = Command::new(&executable)
        .current_dir(&directory)
        .arg("cedar")
        .output()
        .unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    assert_eq!(stdout_text(&result), "true\ntrue\ntrue\ntrue\ntrue\ntrue\ntrue\n");
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn runtime_boolean_comparisons_can_be_interpolated() {
    let directory = temporary_directory("runtime-boolean-interpolation");
    fs::write(directory.join("value.txt"), "cedar").unwrap();
    let executable = compile(&directory, r#"
matched = file.read("value.txt") = "cedar";
print "Matches: (matched)";
"#);
    let result = Command::new(&executable).current_dir(&directory).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    assert_eq!(stdout_text(&result), "Matches: true\n");
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn runtime_string_comparisons_drive_if_branches() {
    let directory = temporary_directory("runtime-string-if");
    fs::write(directory.join("value.txt"), "cedar").unwrap();
    let executable = compile(&directory, r#"
value = file.read("value.txt");
same = value = "cedar";
combined = same and value != "oak";
if combined {
    print "matched";
} else {
    print "not matched";
}
if value != "cedar" {
    print "incorrect";
} else {
    print "correct";
}
"#);
    let result = Command::new(&executable).current_dir(&directory).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    assert_eq!(stdout_text(&result), "matched\ncorrect\n");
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
    let mut entries: Vec<_> = stdout_text(&result).trim_end_matches('\n').split('\x1f').map(str::to_owned).collect();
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
fn file_is_dir_and_runtime_directory_arrays_support_array_methods() {
    let directory = temporary_directory("file-is-dir-array-methods");
    fs::create_dir(directory.join("nested")).unwrap();
    fs::write(directory.join("alpha.txt"), "alpha").unwrap();
    let executable = compile(&directory, r#"
print file.isDir("nested");
print file.isDir("alpha.txt");
print file.isDir("missing");
entries = file.list(".");
print entries.length();
print entries.includes("alpha.txt");
print entries.indexOf("alpha.txt");
print entries[0];
choice = listInput(entries);
print "selected:(choice)";
"#);
    let mut child = Command::new(&executable).current_dir(&directory).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    child.stdin.take().unwrap().write_all(b"1\n").unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let stdout = stdout_text(&output);
    assert!(stdout.starts_with("true\nfalse\nfalse\n"), "{stdout}");
    assert!(stdout.contains("true\n"), "{stdout}");
    assert!(stdout.contains("selected:"), "{stdout}");
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn strings_support_unicode_length_slice_and_character_indexing() {
    let directory = temporary_directory("string-index-slice");
    let executable = compile(&directory, r#"
staticText = "Aλ🙂Z";
print staticText.length();
print staticText[1];
print staticText.slice(1, 3);
runtimeText = args.get(0);
print runtimeText.length();
print runtimeText[1];
print runtimeText.slice(1, 3);
"#);
    let output = Command::new(&executable).arg("Aλ🙂Z").output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(stdout_text(&output), "4\nλ\nλ🙂\n4\nλ\nλ🙂\n");
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn get_key_returns_an_empty_runtime_array_without_a_terminal() {
    let directory = temporary_directory("get-key-non-terminal");
    let executable = compile(&directory, r#"
keys = getKey();
print keys.length();
print keys.includes("w");
print keys.indexOf("up");
"#);
    let output = Command::new(&executable).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(stdout_text(&output), "0\nfalse\n-1\n");
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn cursor_visibility_calls_compile_and_execute_without_a_terminal() {
    let directory = temporary_directory("cursor-visibility");
    let executable = compile(&directory, "cursor.hide(); cursor.show(); print \"cursor ok\";");
    let output = Command::new(&executable).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(stdout_text(&output), "\x1b[?25l\x1b[?25hcursor ok\n");
    fs::remove_dir_all(directory).unwrap();
}

fn compile_with_flags(directory: &Path, source: &str, flags: &[&str]) -> (PathBuf, Output) {
    let source_path = directory.join("program.ces");
    let output_path = directory.join(if cfg!(windows) { "program.exe" } else { "program" });
    fs::write(&source_path, source).unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_csc"))
        .arg(&source_path).args(flags).arg("--o").arg(&output_path).output().unwrap();
    (output_path, result)
}

fn serve_http_responses(responses: Vec<(u16, String)>) -> (String, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let worker = thread::spawn(move || {
        for (status, body) in responses {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0u8; 4096];
            let _ = stream.read(&mut request);
            let reason = if status == 200 { "OK" } else { "Not Found" };
            write!(stream, "HTTP/1.1 {status} {reason}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.as_bytes().len()).unwrap();
        }
    });
    (format!("http://{address}"), worker)
}

#[test]
fn local_imports_resolve_relative_paths_and_global_library_is_automatic() {
    let directory = temporary_directory("local-imports");
    fs::create_dir(directory.join("modules")).unwrap();
    fs::write(directory.join("modules/nested.ces"), r#"fn nestedValue { return "local import"; exit; }"#).unwrap();
    fs::write(directory.join("modules/main.ces"), r#"from "nested.ces" import nestedValue; fn importedValue { return nestedValue(); exit; }"#).unwrap();
    let executable = compile(&directory, r#"from "modules/main.ces" import importedValue; print importedValue(); print isEmpty("");"#);
    let output = Command::new(executable).current_dir(&directory).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(stdout_text(&output), "local import\ntrue\n");
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn remote_imports_cache_offline_resolve_relative_urls_and_reload() {
    let directory = temporary_directory("remote-imports");
    let first_main = r#"from "nested.ces" import *; fn remoteValue { return nestedValue(); exit; }"#.to_owned();
    let first_nested = r#"fn nestedValue { return "cached version"; exit; }"#.to_owned();
    let updated_main = r#"fn remoteValue { return "reloaded version"; exit; }"#.to_owned();
    let (base, server) = serve_http_responses(vec![(200, first_main), (200, first_nested), (200, updated_main)]);
    let remote_url = format!("{base}/modules/main.ces");
    let source = format!(r#"from "{remote_url}" import *; print remoteValue();"#);
    let (executable, compiled) = compile_with_flags(&directory, &source, &[]);
    assert!(compiled.status.success(), "{}", String::from_utf8_lossy(&compiled.stderr));
    let first_run = Command::new(&executable).output().unwrap();
    assert_eq!(stdout_text(&first_run), "cached version\n");

    let offline_directory = temporary_directory("remote-imports-offline");
    let (offline_executable, offline_compiled) = compile_with_flags(&offline_directory, &source, &[]);
    assert!(offline_compiled.status.success(), "cached import failed offline: {}", String::from_utf8_lossy(&offline_compiled.stderr));
    let offline_run = Command::new(&offline_executable).output().unwrap();
    assert_eq!(stdout_text(&offline_run), "cached version\n");

    let reload_directory = temporary_directory("remote-imports-reload");
    let (reload_executable, reload_compiled) = compile_with_flags(&reload_directory, &source, &["--reload"]);
    assert!(reload_compiled.status.success(), "reload failed: {}", String::from_utf8_lossy(&reload_compiled.stderr));
    server.join().unwrap();
    let reloaded_run = Command::new(&reload_executable).output().unwrap();
    assert_eq!(stdout_text(&reloaded_run), "reloaded version\n");

    fs::remove_dir_all(directory).unwrap();
    fs::remove_dir_all(offline_directory).unwrap();
    fs::remove_dir_all(reload_directory).unwrap();
}

#[test]
fn remote_import_http_errors_include_the_url_and_status() {
    let directory = temporary_directory("remote-import-404");
    let (base, server) = serve_http_responses(vec![(404, "missing".into())]);
    let source = format!(r#"from "{base}/missing.ces" import *; print "never";"#);
    let (_, result) = compile_with_flags(&directory, &source, &[]);
    server.join().unwrap();
    assert!(!result.status.success());
    let error = String::from_utf8_lossy(&result.stderr);
    assert!(error.contains("HTTP status 404"), "{error}");
    assert!(error.contains("missing.ces"), "{error}");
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
fn documented_operators_conditionals_and_math_functions_execute() {
    let directory = temporary_directory("documented-language-operators");
    let executable = compile(&directory, r#"
score = 10;
score += 5;
score -= 2;
score++;
score--;
print score;
if score => 12 & true {
    print "greater-equal-alias-and";
} elif score = 11 {
    print "wrong-elif";
} else if score =< 12 | false {
    print "less-equal-alias-or";
} else {
    print "wrong-else";
}
if true && false {
    print "wrong-double-and";
} else {
    print "double-and";
}
if false || true {
    print "double-or";
}
print abs(-12);
print round(3.5);
print floor(3.9);
print ceil(3.1);
print sin(0);
print cos(0);
print tan(0);
print asin(0);
print acos(1);
print atan(0);
print sqrt(16);
print pow(2, 3);
"#);
    let output = Command::new(&executable).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(stdout_text(&output), "13\ngreater-equal-alias-and\ndouble-and\ndouble-or\n12\n4\n3\n4\n0\n1\n0\n0\n0\n0\n4\n8\n");
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn documented_exit_and_exitapp_codes_are_honoured() {
    let directory = temporary_directory("documented-exit-codes");
    let exit_executable = compile(&directory, "print \"before\"; exit 3; print \"after\";");
    let exit_output = Command::new(&exit_executable).output().unwrap();
    assert_eq!(exit_output.status.code(), Some(3));
    assert_eq!(stdout_text(&exit_output), "before\n");

    let app_executable = compile(&directory, "fn stopApplication { exitapp 7; } stopApplication(); print \"unreachable\";");
    let app_output = Command::new(&app_executable).output().unwrap();
    assert_eq!(app_output.status.code(), Some(7));
    assert_eq!(stdout_text(&app_output), "");
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn functions_can_return_runtime_values_from_both_conditional_branches() {
    let directory = temporary_directory("runtime-conditional-function-return");
    let executable = compile(&directory, r#"
fn choose value {
    if value = "yes" {
        return "YES";
    } else {
        return "NO";
    }
    exit;
}
print choose(args.get(0));
"#);
    for (argument, expected) in [("yes", "YES\n"), ("no", "NO\n")] {
        let output = Command::new(&executable).arg(argument).output().unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        assert_eq!(stdout_text(&output), expected);
    }
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn recursive_user_functions_execute_with_runtime_arguments() {
    let directory = temporary_directory("runtime-recursive-function-arguments");
    let executable = compile(&directory, r#"
fn factorial n {
    if n <= 1 {
        return 1;
    } else {
        return n * factorial(n - 1);
    }
    exit;
}
print factorial(stringToNumber(args.get(0)));
"#);
    let output = Command::new(&executable).arg("6").output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(stdout_text(&output), "720\n");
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
fn mutually_recursive_functions_execute_with_runtime_arguments() {
    let directory = temporary_directory("runtime-mutual-recursion");
    let executable = compile(&directory, r#"
fn isEven n {
    if n <= 0 { return true; } else { return isOdd(n - 1); }
    exit;
}
fn isOdd n {
    if n <= 0 { return false; } else { return isEven(n - 1); }
    exit;
}
print isEven(10);
print isOdd(10);
print isEven(7);
"#);
    let result = Command::new(&executable).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    assert_eq!(stdout_text(&result), "true\nfalse\nfalse\n");
    fs::remove_dir_all(directory).unwrap();
}
#[test]
fn compound_assignments_snapshot_the_left_value_and_own_string_parameters() {
    let directory = temporary_directory("runtime-compound-assignment-order");
    let executable = compile(&directory, r#"
counter = 10;
fn updateCounter {
    counter = 11;
    return 2;
    exit;
}
counter += updateCounter();
print counter;

message = "A";
fn updateMessage {
    message = "B";
    return "C";
    exit;
}
message += updateMessage();
print message;

fn append value {
    value += "!";
    return value;
    exit;
}
original = "base";
result = append(original);
print original;
print result;
fn replace value {
    value = "new";
    return value;
    exit;
}
replaced = replace(original);
print original;
print replaced;
"#);
    let output = Command::new(&executable).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(stdout_text(&output), "12\nAC\nbase\nbase!\nbase\nnew\n");
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn array_parameters_are_owned_mutable_runtime_values() {
    let directory = temporary_directory("runtime-array-parameter-ownership");
    let executable = compile(&directory, r#"
fn appendItem values {
    values.append(3);
    return values;
    exit;
}
original = [1, 2];
updated = appendItem(original);
print original;
print updated;
"#);
    let output = Command::new(&executable).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(stdout_text(&output), "[1, 2]\n[1, 2, 3]\n");
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn global_null_values_keep_their_runtime_tag() {
    let directory = temporary_directory("runtime-global-null-value");
    let executable = compile(&directory, r#"
value = null;
print value;
value = "text";
print value;
value = null;
print value;
"#);
    let output = Command::new(&executable).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(stdout_text(&output), "null\ntext\nnull\n");
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn runtime_errors_restore_the_callers_source_location_after_function_returns() {
    let directory = temporary_directory("runtime-caller-error-location");
    let executable = compile(&directory, r#"
fn returnOne {
    return 1;
    exit;
}
print returnOne() + args.get(0);
"#);
    let result = Command::new(&executable).output().unwrap();
    assert_eq!(result.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&result.stderr).contains("at line 6, column 1"),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn global_constant_reassignment_uses_located_runtime_diagnostics() {
    let directory = temporary_directory("global-constant-reassignment");
    let executable = compile(
        &directory,
        r#"
value == 1;
value = 2;
"#,
    );
    let result = Command::new(&executable).output().unwrap();
    assert_eq!(result.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(stderr.contains("at line 3, column 1"), "{stderr}");
    assert!(stderr.contains("Cannot reassign constant 'value'"), "{stderr}");
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn local_constant_reassignment_uses_located_runtime_diagnostics() {
    let directory = temporary_directory("local-constant-reassignment");
    let executable = compile(
        &directory,
        r#"
fn mutate {
    value == 1;
    value = 2;
    exit;
}
mutate();
"#,
    );
    let result = Command::new(&executable).output().unwrap();
    assert_eq!(result.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(stderr.contains("at line 4, column 5"), "{stderr}");
    assert!(stderr.contains("Cannot reassign constant 'value'"), "{stderr}");
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn nested_array_elements_can_be_mutated_in_place() {
    let directory = temporary_directory("runtime-nested-array-mutation");
    let executable = compile(&directory, r#"
nested = [[1, 2], [3, 4]];
ignored = nested[0].append(9);
ignored = nested[1].prepend(0);
print nested;
"#);
    let output = Command::new(&executable).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(stdout_text(&output), "[[1, 2, 9], [0, 3, 4]]\n");
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn recursive_and_nested_array_runtime_fixtures_execute_correctly() {
    let directory = temporary_directory("runtime-fixture-execution");

    let recursion = compile(&directory, include_str!("fixtures/runtime_recursion.ces"));
    let result = Command::new(&recursion)
        .args(["0", "8", "5"])
        .output()
        .unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    assert_eq!(stdout_text(&result), "0\n120\ntrue\n");

    let string_recursion = compile(&directory, include_str!("fixtures/runtime_string_recursion.ces"));
    let result = Command::new(&string_recursion)
        .args(["ha", "3"])
        .output()
        .unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    assert_eq!(stdout_text(&result), "hahaha\n");

    let nested_arrays = compile(&directory, include_str!("fixtures/runtime_nested_arrays.ces"));
    let result = Command::new(&nested_arrays).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    assert_eq!(stdout_text(&result), "[1, 2]\n2\n");

    let deep_arrays = compile(&directory, r#"
deep = [[[1, 2], [3, 4]], [[5, 6], [7, 8]]];
fn makeNested {
    return [[9, 10], [11, 12]];
    exit;
}
returnedNested = makeNested();
print returnedNested[1][0];
print deep[1][0][1];
print deep[1][0][1] + 1;
print deep[0][1];
"#);
    let result = Command::new(&deep_arrays).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    assert_eq!(stdout_text(&result), "11\n6\n7\n[3, 4]\n");

    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn compiling_programs_does_not_execute_runtime_statements() {
    let directory = temporary_directory("runtime-only-no-compile-execution");
    let source = directory.join("program.ces");
    let executable = directory.join(if cfg!(windows) { "program.exe" } else { "program" });
    fs::write(
        &source,
        r#"
print "runtime output";
stdout.write("stream output");
stderr.write("stream diagnostic");
file.write("compile-marker.txt" "written at runtime" overwrite);
"#,
    ).unwrap();
    let compilation = Command::new(env!("CARGO_BIN_EXE_csc"))
        .arg(&source)
        .arg("--o")
        .arg(&executable)
        .output()
        .unwrap();
    assert!(
        compilation.status.success(),
        "{}",
        String::from_utf8_lossy(&compilation.stderr)
    );
    assert!(!String::from_utf8_lossy(&compilation.stdout).contains("runtime output"));
    assert!(!String::from_utf8_lossy(&compilation.stdout).contains("stream output"));
    assert!(!String::from_utf8_lossy(&compilation.stderr).contains("stream diagnostic"));
    let marker = directory.join("compile-marker.txt");
    assert!(!marker.exists(), "file.write ran while the program was being compiled");
    let result = Command::new(&executable).current_dir(&directory).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    assert_eq!(stdout_text(&result), "runtime output\nstream output");
    assert_eq!(String::from_utf8(result.stderr).unwrap(), "stream diagnostic");
    assert_eq!(fs::read_to_string(&marker).unwrap(), "written at runtime");
    fs::remove_dir_all(directory).unwrap();
}
#[test]
fn input_process_network_and_filesystem_side_effects_wait_for_runtime() {
    let directory = temporary_directory("runtime-side-effect-boundary");
    let child_directory = directory.join("child");
    let parent_directory = directory.join("parent");
    fs::create_dir_all(&child_directory).unwrap();
    fs::create_dir_all(&parent_directory).unwrap();

    let process_marker = child_directory.join("process-started.txt");
    let child_source = "print \"child started\"; file.write(\"process-started.txt\" \"started\" overwrite);";
    let child = compile(&child_directory, &child_source);
    assert!(!process_marker.exists(), "process child ran while its executable was compiled");
    let direct_child = Command::new(&child).current_dir(&child_directory).output().unwrap();
    assert!(direct_child.status.success(), "{}", String::from_utf8_lossy(&direct_child.stderr));
    assert_eq!(stdout_text(&direct_child), "child started\n");
    assert!(process_marker.exists(), "compiled child did not write its marker when run directly; stderr={}", String::from_utf8_lossy(&direct_child.stderr));
    fs::remove_file(&process_marker).unwrap();

    let reservation = UdpSocket::bind(("127.0.0.1", 0)).unwrap();
    let port = reservation.local_addr().unwrap().port();
    drop(reservation);

    let answer_path = directory.join("answer.txt");
    let parent_source = r#"
answer = input("runtime prompt");
print args.get(0);
child = process.start(args.get(0));
status = process.wait(child);
print status;
socket = net.udp.open(stringToNumber(args.get(3)));
net.close(socket);
file.write(args.get(2), answer, overwrite);
"#;
    let source_path = parent_directory.join("program.ces");
    let executable = parent_directory.join(if cfg!(windows) { "program.exe" } else { "program" });
    fs::write(&source_path, parent_source).unwrap();
    let compile_result = Command::new(env!("CARGO_BIN_EXE_csc"))
        .arg(&source_path)
        .arg("--o")
        .arg(&executable)
        .output()
        .unwrap();
    assert!(compile_result.status.success(), "{}", String::from_utf8_lossy(&compile_result.stderr));
    assert!(!process_marker.exists(), "process.start ran while the parent was compiled");
    assert!(!answer_path.exists(), "file.write ran while the parent was compiled");
    assert!(
        !String::from_utf8_lossy(&compile_result.stdout).contains("runtime prompt"),
        "input prompt was emitted during compilation"
    );
    let rebound = UdpSocket::bind(("127.0.0.1", port));
    assert!(rebound.is_ok(), "net.udp.open bound its port during compilation");
    drop(rebound);

    let mut child_process = Command::new(&executable)
        .current_dir(&child_directory)
        .args([
            child.to_string_lossy().as_ref(),
            process_marker.to_string_lossy().as_ref(),
            answer_path.to_string_lossy().as_ref(),
            &port.to_string(),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child_process.stdin.take().unwrap().write_all(b"runtime answer\n").unwrap();
    let output = child_process.wait_with_output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert!(String::from_utf8_lossy(&output.stdout).contains("runtime prompt"));
    assert!(process_marker.exists(), "process child did not run; stdout={} stderr={}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    assert_eq!(fs::read_to_string(&process_marker).unwrap(), "started");
    assert_eq!(fs::read_to_string(&answer_path).unwrap(), "runtime answer");

    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn user_functions_can_return_null_at_runtime() {
    let directory = temporary_directory("runtime-function-null-return");
    let executable = compile(&directory, r#"
fn returnNull { return null; exit; }
if returnNull() = null { print "null"; } else { print "not null"; }
"#);
    let result = Command::new(&executable).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    assert_eq!(stdout_text(&result), "null\n");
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
fn binary_operands_are_evaluated_left_to_right_and_logical_operators_short_circuit() {
    let directory = temporary_directory("runtime-binary-evaluation-order");
    let executable = compile(&directory, r#"
counter = 0;
fn next { counter += 1; return counter; exit; }
fn mark value { print value; return value; exit; }
print next() + next();
print mark("left") + mark("right");
counter = 0;
if false & next() = 1 { print "unexpected"; } else { print counter; }
"#);
    let result = Command::new(&executable).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    assert_eq!(stdout_text(&result), "3\nleft\nright\nleftright\n0\n");
    fs::remove_dir_all(directory).unwrap();
}
#[test]
fn user_function_arguments_are_evaluated_left_to_right() {
    let directory = temporary_directory("runtime-call-argument-order");
    let executable = compile(&directory, r#"
counter = 0;
fn next { counter += 1; return counter; exit; }
fn report first second { print first; print second; return first + second; exit; }
print report(next(), next());
"#);
    let result = Command::new(&executable).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    assert_eq!(stdout_text(&result), "1\n2\n3\n");
    fs::remove_dir_all(directory).unwrap();
}
#[test]
fn numeric_binary_operands_are_evaluated_left_to_right() {
    let directory = temporary_directory("numeric-binary-order");
    let executable = compile(
        &directory,
        r#"
counter = 0;
fn next {
    counter++;
    return counter;
    exit;
}
print next() - next();
print counter;
counter = 0;
print next() + next();
print counter;
"#,
    );
    let result = Command::new(&executable).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    assert_eq!(stdout_text(&result), "-1\n2\n3\n2\n");
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn builtin_arguments_are_evaluated_left_to_right() {
    let directory = temporary_directory("runtime-builtin-argument-order");
    let executable = compile(&directory, r#"
counter = 0;
fn next {
    counter++;
    return counter;
    exit;
}
print pow(next(), next());
print counter;
counter = 0;
print pow(next() + next(), next());
print counter;
counter = 0;
print "abcdef".slice(next(), next());
print counter;
"#);
    let result = Command::new(&executable).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    assert_eq!(stdout_text(&result), "1\n2\n27\n3\nb\n2\n");
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn environment_builtin_arguments_are_evaluated_left_to_right() {
    let directory = temporary_directory("runtime-environment-argument-order");
    let executable = compile(&directory, r#"
counter = 0;
fn nextText {
    counter++;
    return numberToString(counter);
    exit;
}
env.set(nextText(), nextText());
print env.get("1");
"#);
    let result = Command::new(&executable).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    assert_eq!(stdout_text(&result), "2\n");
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
fn invalid_list_input_string_parameters_fail_at_runtime() {
    let directory = temporary_directory("invalid-list-input-parameter");
    let executable = compile(
        &directory,
        r#"
fn choose choices {
    return listInput(choices);
    exit;
}
choice = choose("");
print choice;
"#,
    );
    let result = Command::new(&executable).output().unwrap();
    assert_eq!(result.status.code(), Some(1));
    assert_eq!(stdout_text(&result), "");
    assert!(String::from_utf8_lossy(&result.stderr).contains("listInput failed"));
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn invalid_list_input_choices_fail_at_runtime_with_a_source_location() {
    let directory = temporary_directory("invalid-list-input");
    let executable = compile(&directory, "choice = listInput(\"16\", \"\"); print choice;");
    let result = Command::new(&executable).output().unwrap();
    assert_eq!(result.status.code(), Some(1));
    assert_eq!(stdout_text(&result), "");
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(stderr.contains("at line 1, column 1"), "{stderr}");
    assert!(stderr.contains("listInput failed"), "{stderr}");
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn invalid_number_to_hex_values_fail_at_runtime() {
    let directory = temporary_directory("invalid-number-to-hex");
    for (label, source_text) in [
        ("negative", "numberToHexString(-1);"),
        ("fractional", "numberToHexString(1.5);"),
        ("overflow", "numberToHexString(18446744073709551616);"),
    ] {
        let case_directory = directory.join(label);
        fs::create_dir_all(&case_directory).unwrap();
        let executable = compile(&case_directory, source_text);
        let result = Command::new(&executable).output().unwrap();
        assert_eq!(result.status.code(), Some(1), "{label}");
        assert!(
            String::from_utf8_lossy(&result.stderr).contains("numberToHexString expects a non-negative whole number"),
            "{label}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
    }
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn invalid_string_random_byte_counts_fail_at_runtime() {
    let directory = temporary_directory("invalid-random-string-count");
    let executable = compile(&directory, "random.secure(\"not-a-count\"); print \"continued\";");
    let result = Command::new(&executable).output().unwrap();
    assert_eq!(result.status.code(), Some(1));
    assert_eq!(stdout_text(&result), "");
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(stderr.contains("at line 1, column 1"), "{stderr}");
    assert!(stderr.contains("random.secure expects a whole byte count"), "{stderr}");
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn invalid_sleep_duration_fails_at_runtime_with_a_source_location() {
    let directory = temporary_directory("invalid-runtime-sleep");
    let executable = compile(&directory, "time.sleep(-1); print \"continued\";");
    let result = Command::new(&executable).output().unwrap();
    assert_eq!(result.status.code(), Some(1));
    assert_eq!(stdout_text(&result), "");
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(stderr.contains("at line 1, column 1"), "{stderr}");
    assert!(stderr.contains("time.sleep expects a non-negative whole number"), "{stderr}");
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn environment_update_failures_exit_with_source_locations() {
    let directory = temporary_directory("invalid-env-set");
    let executable = compile(&directory, "env.set(\"\", \"value\"); print \"continued\";");
    let result = Command::new(&executable).output().unwrap();
    assert_eq!(result.status.code(), Some(1));
    assert_eq!(stdout_text(&result), "");
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(stderr.contains("at line 1, column 1"), "{stderr}");
    assert!(stderr.contains("env.set failed"), "{stderr}");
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
    assert!(String::from_utf8_lossy(&result.stderr).contains("at line 1, column 1"));

    let missing_argument = compile(&directory, "print args.get(0);");
    let result = Command::new(&missing_argument).output().unwrap();
    assert_eq!(result.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&result.stderr).contains("at line 1, column 1"));
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn lexer_errors_use_user_source_lines_after_the_embedded_standard_library() {
    let directory = temporary_directory("lexer-user-source-location");
    let source = directory.join("program.ces");
    fs::write(&source, "print \"unterminated").unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_csc"))
        .arg(&source)
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert!(
        String::from_utf8_lossy(&result.stderr).contains("Line 1, column 7: Unterminated string literal"),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn runtime_errors_report_locations_inside_user_functions() {
    let directory = temporary_directory("runtime-function-error-location");
    let executable = compile(&directory, r#"
fn fail {
    print args.get(0);
    exit;
}
fail();
"#);
    let result = Command::new(&executable).output().unwrap();
    assert_eq!(result.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&result.stderr).contains("at line 3, column 5"),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn network_operations_reject_non_integer_handles() {
    let directory = temporary_directory("network-invalid-handles");
    let executable = compile(&directory, "print net.close(1.5); print net.send(1.5, \"text\"); print net.udp.send(1.5, \"text\" \"localhost\" 1);");
    let result = Command::new(&executable).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    assert_eq!(stdout_text(&result), "-1\n-1\n-1\n");
    fs::remove_dir_all(directory).unwrap();
}
#[test]
fn process_wait_and_kill_reject_non_integer_handles() {
    let directory = temporary_directory("process-invalid-handles");
    let executable = compile(&directory, "print process.wait(1.5); print process.kill(1.5); print process.wait(999999999999999999999999999999999999999999999999999999999999);");
    let result = Command::new(&executable).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    assert_eq!(stdout_text(&result), "-1\n-1\n-1\n");
    fs::remove_dir_all(directory).unwrap();
}
#[test]
fn process_start_passes_arguments_without_shell_interpretation() {
    let directory = temporary_directory("runtime-process-arguments");
    let child_source = r#"
first = args.get(0);
second = args.get(1);
print first;
print second;
"#;
    let child_directory = directory.join("child");
    fs::create_dir_all(&child_directory).unwrap();
    let child = compile(&child_directory, child_source);
    let parent_directory = directory.join("parent");
    fs::create_dir_all(&parent_directory).unwrap();
    let parent = compile(&parent_directory, r#"
child = process.start(args.get(0), "argument with spaces", "unicode λ");
status = process.wait(child);
print status;
print process.wait(child);
"#);
    let result = Command::new(&parent).arg(&child).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    assert_eq!(stdout_text(&result), "argument with spaces\nunicode λ\n0\n-1\n");
    fs::remove_dir_all(directory).unwrap();
}

#[cfg(unix)]
#[test]
fn process_wait_returns_the_child_exit_code() {
    let directory = temporary_directory("runtime-process-exit-code");
    let executable = compile(&directory, "child = process.start(\"//usr//bin//false\"); status = process.wait(child); print status;");
    let result = Command::new(&executable).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    assert_eq!(stdout_text(&result), "1\n");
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
        "line = stdin.read(); stdout.write(line); stderr.write(\"diagnostic 😀\");",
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
        .write_all("input from stdin 😀\n".as_bytes())
        .unwrap();
    let result = child.wait_with_output().unwrap();
    assert!(result.status.success());
    assert_eq!(result.stdout, "input from stdin 😀".as_bytes());
    assert_eq!(result.stderr, "diagnostic 😀".as_bytes());
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn warn_and_info_emit_runtime_diagnostics_to_stderr() {
    let directory = temporary_directory("warn-info");
    let executable = compile(
        &directory,
        r#"
warn("check this");
info("startup complete");
"#,
    );
    let result = Command::new(&executable).output().unwrap();
    assert!(result.status.success());
    assert_eq!(stdout_text(&result), "");
    assert_eq!(
        String::from_utf8(normalized_text(&result.stderr)).unwrap(),
        "Warning: check this\nInfo: startup complete\n"
    );
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn error_statement_raises_a_runtime_error_and_stops_execution() {
    let directory = temporary_directory("error-statement");
    let executable = compile(
        &directory,
        r#"
error "configuration invalid";
print "must not execute";
"#,
    );
    let result = Command::new(&executable).output().unwrap();
    assert_eq!(result.status.code(), Some(1));
    assert_eq!(stdout_text(&result), "");
    assert!(
        String::from_utf8_lossy(&result.stderr).contains("configuration invalid"),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn filesystem_create_write_append_rename_and_delete_run_at_runtime() {
    let directory = temporary_directory("filesystem-statement-success");
    let executable = compile(
        &directory,
        r#"
file.create("created.txt");
file.write("created.txt" "first" overwrite);
file.write("created.txt" "-second" append);
file.rename("created.txt" "renamed.txt");
print file.read("renamed.txt");
file.delete("renamed.txt");
"#,
    );
    let result = Command::new(&executable).current_dir(&directory).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    assert_eq!(stdout_text(&result), "first-second\n");
    assert!(!directory.join("created.txt").exists());
    assert!(!directory.join("renamed.txt").exists());
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn filesystem_statement_arguments_are_evaluated_left_to_right() {
    let directory = temporary_directory("filesystem-argument-order");
    let executable = compile(
        &directory,
        r#"
counter = 0;
fn nextPath {
    counter++;
    return "first.txt";
    exit;
}
fn nextContents {
    counter++;
    return numberToString(counter);
    exit;
}
fn nextDestination {
    counter++;
    return "second.txt";
    exit;
}
file.write(nextPath(), nextContents(), overwrite);
file.rename(nextPath(), nextDestination());
print counter;
print file.read("second.txt");
file.delete("second.txt");
"#,
    );
    let result = Command::new(&executable).current_dir(&directory).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    assert_eq!(stdout_text(&result), "4\n2\n");
    assert!(!directory.join("second.txt").exists());
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn filesystem_statement_failures_exit_with_located_runtime_errors() {
    let directory = temporary_directory("filesystem-statement-failures");
    let cases = [
        ("write", "file.write(\"missing//file.txt\" \"text\" overwrite);", "file.write failed"),
        ("create", "file.create(\"missing//file.txt\");", "file.create failed"),
        ("delete", "file.delete(\"missing//file.txt\");", "file.delete failed"),
        ("rename", "file.rename(\"missing//file.txt\" \"renamed.txt\");", "file.rename failed"),
        ("read", "print file.read(\"missing.txt\");", "file.read failed"),
        ("list", "print file.list(\"missing-directory\");", "file.list failed"),
    ];
    for (label, source, expected_error) in cases {
        let case_directory = directory.join(label);
        fs::create_dir_all(&case_directory).unwrap();
        let executable = compile(&case_directory, source);
        let result = Command::new(&executable).current_dir(&case_directory).output().unwrap();
        assert_eq!(result.status.code(), Some(1), "{label}: {}", String::from_utf8_lossy(&result.stderr));
        assert_eq!(stdout_text(&result), "", "{label} continued after failure");
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert!(stderr.contains("at line 1, column 1"), "{label}: {stderr}");
        assert!(stderr.contains(expected_error), "{label}: {stderr}");
    }
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn stdout_and_stderr_write_emit_text_without_adding_newlines() {
    let directory = temporary_directory("stream-write");
    let executable = compile(
        &directory,
        r#"
stdout.write("first");
stdout.write(" second");
stderr.write("diagnostic");
"#,
    );
    let result = Command::new(&executable).output().unwrap();
    assert!(result.status.success());
    assert_eq!(stdout_text(&result), "first second");
    assert_eq!(String::from_utf8(result.stderr).unwrap(), "diagnostic");
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn stream_write_functions_reject_non_string_arguments() {
    let directory = temporary_directory("stream-write-type");
    for (label, source_text, expected) in [
        ("number", "stdout.write(42);", "stdout.write argument must be a string"),
        ("null", "stdout.write(null);", "stdout.write argument must be a string"),
        ("array", "stdout.write([1, 2]);", "stdout.write argument must be a string"),
        ("missing", "stdout.write();", "stdout.write expects exactly one string argument"),
    ] {
        let case_directory = directory.join(label);
        fs::create_dir_all(&case_directory).unwrap();
        let source = case_directory.join("program.ces");
        fs::write(&source, source_text).unwrap();
        let result = Command::new(env!("CARGO_BIN_EXE_csc"))
            .arg(&source)
            .arg("--o")
            .arg(case_directory.join(if cfg!(windows) { "program.exe" } else { "program" }))
            .output()
            .unwrap();
        assert!(!result.status.success(), "{label} unexpectedly compiled");
        assert!(
            String::from_utf8_lossy(&result.stderr).contains(expected),
            "{label}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
    }
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn equality_does_not_coerce_values_across_runtime_types() {
    let directory = temporary_directory("typed-equality");
    let executable = compile(
        &directory,
        r#"
print "1" = 1;
print true = 1;
print null = "null";
print [1] = "[1]";
counter = 0;
fn next {
    counter++;
    return counter;
    exit;
}
print next() = "x";
print counter;
"#,
    );
    let result = Command::new(&executable).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    assert_eq!(stdout_text(&result), "false\nfalse\nfalse\nfalse\nfalse\n1\n");
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn boolean_and_relational_operators_reject_incompatible_types() {
    let directory = temporary_directory("typed-operators");
    for (label, source_text) in [
        ("and-number", "print 1 && true;"),
        ("or-string", "print \"yes\" || false;"),
        ("relational-string-number", "print \"1\" > 0;"),
        ("relational-booleans", "print true < false;"),
        ("boolean-add", "print true + 1;"),
    ] {
        let case_directory = directory.join(label);
        fs::create_dir_all(&case_directory).unwrap();
        let source = case_directory.join("program.ces");
        fs::write(&source, source_text).unwrap();
        let result = Command::new(env!("CARGO_BIN_EXE_csc"))
            .arg(&source)
            .arg("--o")
            .arg(case_directory.join(if cfg!(windows) { "program.exe" } else { "program" }))
            .output()
            .unwrap();
        assert!(
            !result.status.success(),
            "{label} unexpectedly compiled: {}",
            String::from_utf8_lossy(&result.stderr)
        );
    }
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn if_and_while_use_runtime_ceescript_truthiness() {
    let directory = temporary_directory("runtime-condition-truthiness");
    let executable = compile(&directory, r#"
if args.get(0) {
    print "non-empty string";
} else {
    print "empty string";
}
if stringToNumber(args.get(1)) {
    print "non-zero number";
} else {
    print "zero number";
}
if 0 / 0 {
    print "NaN was truthy";
} else {
    print "NaN was falsy";
}
if null {
    print "null was truthy";
} else {
    print "null was falsy";
}
if [] {
    print "empty array was truthy";
} else {
    print "empty array was falsy";
}
if [1] {
    print "non-empty array";
}
if true {
    print "true boolean";
}
if false {
    print "false boolean was truthy";
}
counter = stringToNumber(args.get(1));
while counter {
    print "while ran";
    counter = 0;
}
"#);
    for (arguments, expected) in [
        (["hello", "2"], "non-empty string\nnon-zero number\nNaN was falsy\nnull was falsy\nempty array was falsy\nnon-empty array\ntrue boolean\nwhile ran\n"),
        (["", "0"], "empty string\nzero number\nNaN was falsy\nnull was falsy\nempty array was falsy\nnon-empty array\ntrue boolean\n"),
    ] {
        let output = Command::new(&executable).args(arguments).output().unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        assert_eq!(stdout_text(&output), expected);
    }
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn process_network_and_serial_builtins_validate_argument_types() {
    let directory = temporary_directory("native-handle-argument-types");
    for (label, source_text, expected) in [
        ("process-handle", "process.wait(\"bad\");", "process.wait expects a numeric process handle"),
        ("process-path", "process.start(42);", "process.start executable path must be a string"),
        ("tcp-host", "net.tcp.connect(42, 80);", "net.tcp.connect host must be a string"),
        ("tcp-port", "net.tcp.connect(\"localhost\", \"80\");", "net.tcp.connect port must be a number"),
        ("network-text", "net.send(1, 42);", "net.send text must be a string"),
        ("network-limit", "net.receive(1, \"4\");", "net.receive expects numeric handle and byte count arguments"),
        ("udp-port", "net.udp.open(\"9000\");", "net.udp.open port must be a number"),
        ("serial-port", "serial.write(42, 9600, \"text\");", "serial port must be a string"),
        ("serial-baud", "serial.write(\"COM1\", \"9600\", \"text\");", "serial baud rate must be a number"),
    ] {
        let case_directory = directory.join(label);
        fs::create_dir_all(&case_directory).unwrap();
        let source = case_directory.join("program.ces");
        fs::write(&source, source_text).unwrap();
        let result = Command::new(env!("CARGO_BIN_EXE_csc"))
            .arg(&source)
            .arg("--o")
            .arg(case_directory.join(if cfg!(windows) { "program.exe" } else { "program" }))
            .output()
            .unwrap();
        assert!(!result.status.success(), "{label} unexpectedly compiled");
        assert!(
            String::from_utf8_lossy(&result.stderr).contains(expected),
            "{label}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
    }
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn conversion_builtins_reject_wrong_argument_types() {
    let directory = temporary_directory("conversion-argument-types");
    for (label, source_text, expected) in [
        ("number-to-string", "numberToString(\"42\");", "numbertostring expects a number argument"),
        ("number-to-hex", "numberToHexString(\"42\");", "numbertohexstring expects a number argument"),
        ("string-to-number", "stringToNumber(42);", "stringtonumber expects a string argument"),
        ("hex-to-number", "hexStringToNumber(42);", "hexstringtonumber expects a string argument"),
    ] {
        let case_directory = directory.join(label);
        fs::create_dir_all(&case_directory).unwrap();
        let source = case_directory.join("program.ces");
        fs::write(&source, source_text).unwrap();
        let result = Command::new(env!("CARGO_BIN_EXE_csc"))
            .arg(&source)
            .arg("--o")
            .arg(case_directory.join(if cfg!(windows) { "program.exe" } else { "program" }))
            .output()
            .unwrap();
        assert!(!result.status.success(), "{label} unexpectedly compiled");
        assert!(
            String::from_utf8_lossy(&result.stderr).contains(expected),
            "{label}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
    }
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn error_builtin_preserves_styled_runtime_messages() {
    let directory = temporary_directory("styled-runtime-error");
    let executable = compile(&directory, "error(\"<bold>boom</bold>\");");
    let result = Command::new(&executable).output().unwrap();
    assert_eq!(result.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(stderr.contains("boom"), "{stderr}");
    assert!(stderr.contains("\x1b[1m"), "{stderr}");
    assert!(stderr.contains("\x1b[22m"), "{stderr}");
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn error_builtin_rejects_non_string_messages() {
    let directory = temporary_directory("error-message-type");
    let source = directory.join("program.ces");
    fs::write(&source, "error 42;").unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_csc"))
        .arg(&source)
        .arg("--o")
        .arg(directory.join(if cfg!(windows) { "program.exe" } else { "program" }))
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert!(
        String::from_utf8_lossy(&result.stderr).contains("error expects a string message"),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn prompt_and_console_axis_builtins_reject_non_string_arguments() {
    let directory = temporary_directory("string-only-prompt-builtins");
    for (label, source_text, expected) in [
        ("input", "input(42);", "input expects exactly one string prompt"),
        ("console-size", "getConsoleSize(42);", "getConsoleSize axis must be a string"),
    ] {
        let case_directory = directory.join(label);
        fs::create_dir_all(&case_directory).unwrap();
        let source = case_directory.join("program.ces");
        fs::write(&source, source_text).unwrap();
        let result = Command::new(env!("CARGO_BIN_EXE_csc"))
            .arg(&source)
            .arg("--o")
            .arg(case_directory.join(if cfg!(windows) { "program.exe" } else { "program" }))
            .output()
            .unwrap();
        assert!(!result.status.success(), "{label} unexpectedly compiled");
        assert!(
            String::from_utf8_lossy(&result.stderr).contains(expected),
            "{label}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
    }
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn stream_write_functions_accept_runtime_strings_and_preserve_style_tags() {
    let directory = temporary_directory("stream-write-runtime-string");
    let executable = compile(
        &directory,
        r#"
fn emit message {
    stdout.write(message);
    exit;
}
emit("<bold>ready</bold>");
stderr.write("<italic>warning</italic>");
"#,
    );
    let result = Command::new(&executable).output().unwrap();
    assert!(result.status.success());
    assert_eq!(String::from_utf8(result.stdout).unwrap(), "\x1b[1mready\x1b[22m");
    assert_eq!(String::from_utf8(result.stderr).unwrap(), "\x1b[3mwarning\x1b[23m");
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
        "connection = net.tcp.connect(\"127.0.0.1\" {port}); net.send(connection \"ping\"); response = net.receive(connection 4); print response; print net.close(connection); print net.close(connection);"
    );
    let executable = compile(&directory, &source);
    let result = Command::new(&executable).output().unwrap();
    assert!(result.status.success());
    assert_eq!(stdout_text(&result), "pong\n0\n-1\n");
    server.join().unwrap();
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn unclosed_tcp_handles_are_released_when_the_program_exits() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = thread::spawn(move || {
        let (mut connection, _) = listener.accept().unwrap();
        let mut byte = [0u8; 1];
        assert_eq!(connection.read(&mut byte).unwrap(), 0);
    });

    let directory = temporary_directory("runtime-tcp-exit-cleanup");
    let executable = compile(&directory, &format!(
        "connection = net.tcp.connect(\"127.0.0.1\" {port}); print \"connected\";"
    ));
    let result = Command::new(&executable).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    assert_eq!(stdout_text(&result), "connected\n");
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
        "socket = net.udp.open(0); print \"opened\"; net.udp.send(socket \"ping\" \"127.0.0.1\" {port}); print \"sent\"; response = net.udp.receive(socket 4); print response; print net.close(socket); print net.close(socket);"
    );
    let executable = compile(&directory, &source);
    let result = Command::new(&executable).output().unwrap();
    assert!(
        result.status.success(),
        "UDP program failed; stdout: {:?}; stderr: {}",
        stdout_text(&result),
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(stdout_text(&result), "opened\nsent\npong\n0\n-1\n");
    server_thread.join().unwrap();
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn unclosed_udp_handles_are_released_when_the_program_exits() {
    let reservation = UdpSocket::bind(("127.0.0.1", 0)).unwrap();
    let port = reservation.local_addr().unwrap().port();
    drop(reservation);

    let directory = temporary_directory("runtime-udp-exit-cleanup");
    let executable = compile(&directory, &format!(
        "socket = net.udp.open({port}); print \"opened\";"
    ));
    let result = Command::new(&executable).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    assert_eq!(stdout_text(&result), "opened\n");

    let rebound = UdpSocket::bind(("127.0.0.1", port));
    assert!(rebound.is_ok(), "runtime did not release its unclosed UDP socket");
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
        .arg("--o")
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
fn variadic_array_mutation_arguments_are_evaluated_left_to_right() {
    let directory = temporary_directory("runtime-array-mutation-argument-order");
    let executable = compile(&directory, r#"
counter = 0;
fn next {
    counter++;
    return counter;
    exit;
}
items = [0];
items.append(next(), next());
print items;
items.splice(1, 1, next(), next());
print items;
counter = 0;
ordered = [next(), next()];
print ordered;
"#);
    let result = Command::new(&executable).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    assert_eq!(stdout_text(&result), "[0, 1, 2]\n[0, 3, 4, 2]\n[1, 2]\n");
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn numeric_array_elements_participate_in_runtime_arithmetic() {
    let directory = temporary_directory("runtime-numeric-array-indexing");
    let executable = compile(&directory, r#"
numbers = [10, 20, 30];
print numbers[1] + 2;
print numbers[0] * numbers[2];
labels = ["hello", "world"];
print labels[0] + "!";
"#);
    let result = Command::new(&executable).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    assert_eq!(stdout_text(&result), "22\n300\nhello!\n");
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
fn list_input_choices_are_evaluated_left_to_right() {
    let directory = temporary_directory("runtime-list-input-argument-order");
    let executable = compile(&directory, r#"
counter = 0;
fn nextChoice {
    counter++;
    if counter = 1 {
        return "first";
    } else {
        return "second";
    }
    exit;
}
choice = listInput(nextChoice(), nextChoice());
print "counter";
print counter;
print "choice";
print choice;
"#);
    let mut child = Command::new(&executable)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(b"2\n").unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(stdout_text(&output), "1) first\n2) second\nChoose an option (1-2): counter\n2\nchoice\nsecond\n");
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

#[test]
fn mutually_recursive_user_functions_execute_with_runtime_arguments() {
    let directory = temporary_directory("runtime-mutually-recursive-functions");
    let executable = compile(&directory, r#"
fn isEven n {
    if n <= 0 {
        return true;
    } else {
        return isOdd(n - 1);
    }
    exit;
}
fn isOdd n {
    if n <= 0 {
        return false;
    } else {
        return isEven(n - 1);
    }
    exit;
}
print isEven(stringToNumber(args.get(0)));
"#);
    let output = Command::new(&executable).arg("8").output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(stdout_text(&output), "true\n");
    fs::remove_dir_all(directory).unwrap();
}


#[test]
fn user_functions_execute_inside_runtime_branches() {
    let directory = temporary_directory("runtime-function-branch");
    let executable = compile(&directory, r#"
fn report value {
    print value;
    return value;
    exit;
}
if args.get(0) = "yes" {
    print report("selected");
} else {
    print "skipped";
}
"#);
    let skipped = Command::new(&executable).arg("no").output().unwrap();
    assert!(skipped.status.success(), "{}", String::from_utf8_lossy(&skipped.stderr));
    assert_eq!(stdout_text(&skipped), "skipped\n");

    let selected = Command::new(&executable).arg("yes").output().unwrap();
    assert!(selected.status.success(), "{}", String::from_utf8_lossy(&selected.stderr));
    assert_eq!(stdout_text(&selected), "selected\nselected\n");
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn user_functions_execute_for_each_runtime_loop_iteration() {
    let directory = temporary_directory("runtime-function-loop");
    let executable = compile(&directory, r#"
fn report value {
    print value;
    return value;
    exit;
}
count = stringToNumber(args.get(0));
while count > 0 {
    print report(count);
    count--;
}
"#);
    let output = Command::new(&executable).arg("3").output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(stdout_text(&output), "3\n3\n2\n2\n1\n1\n");
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn nested_loop_control_targets_the_innermost_loop_and_function_exit_stays_local() {
    let directory = temporary_directory("runtime-nested-loop-control");
    let executable = compile(&directory, r#"
fn worker {
    pvar outer = 0;
    while outer < 2 {
        outer++;
        pvar inner = 0;
        while inner < 4 {
            inner++;
            if inner = 2 {
                continue;
            }
            if inner = 4 {
                break;
            }
            print "loop (outer):(inner)";
        }
    }
    print "worker finished";
    exit;
}
worker();
print "caller continued";
"#);
    let output = Command::new(&executable).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(
        stdout_text(&output),
        "loop 1:1\nloop 1:3\nloop 2:1\nloop 2:3\nworker finished\ncaller continued\n"
    );
    fs::remove_dir_all(directory).unwrap();
}
