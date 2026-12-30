use std::{
    env,
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};

use std::fs;

fn host_target_triple() -> &'static str {
    #[cfg(all(target_os = "windows", target_arch = "aarch64"))]
    { "aarch64-pc-windows-msvc" }
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    { "x86_64-w64-windows-gnu" }
    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    { "aarch64-unknown-linux-musl" }
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    { "x86_64-unknown-linux-musl" }
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    { "aarch64-apple-darwin" }
    #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
    { "x86_64-apple-darwin" }
}

#[test]
fn comprehensive_source_file_compiles_for_the_host_target() {
    let source = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("testfile.ces");
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let output = env::temp_dir().join(format!(
        "ceescript-comprehensive-{}-{nonce}{}",
        std::process::id(),
        if cfg!(target_os = "windows") { ".exe" } else { "" }
    ));

    let result = Command::new(env!("CARGO_BIN_EXE_csc"))
        .arg(&source)
        .arg("--target")
        .arg(host_target_triple())
        .arg("--ol")
        .arg("2")
        .arg("--o")
        .arg(&output)
        .output()
        .expect("failed to start Ceescript compiler");

    assert!(
        result.status.success(),
        "tests/testfile.ces must compile for target {}; compiler output:\n{}",
        host_target_triple(),
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(output.is_file(), "compiler did not create its output executable");
    assert!(
        fs::metadata(&output).unwrap().len() > 0,
        "compiler created an empty output executable"
    );
    fs::remove_file(output).unwrap();
}

#[test]
fn help_is_available_with_the_double_dash_h_alias() {
    let result = Command::new(env!("CARGO_BIN_EXE_csc"))
        .arg("--h")
        .output()
        .expect("failed to start Ceescript compiler");
    assert!(result.status.success(), "--h should display help successfully");
    assert!(
        String::from_utf8_lossy(&result.stdout).contains("--h, --help"),
        "--h help output should document the new alias"
    );
}


#[test]
fn version_flag_prints_the_compiler_version_exactly_once() {
    let result = Command::new(env!("CARGO_BIN_EXE_csc"))
        .arg("--version")
        .output()
        .expect("failed to start Ceescript compiler");
    assert!(result.status.success(), "--version should exit successfully");
    assert_eq!(
        String::from_utf8_lossy(&result.stdout),
        format!("CSC {}\n", env!("CARGO_PKG_VERSION")),
        "--version must print exactly one version line"
    );
}

#[test]
fn legacy_single_dash_option_aliases_are_rejected() {
    for option in ["-o", "-ol", "-h"] {
        let result = Command::new(env!("CARGO_BIN_EXE_csc"))
            .arg(option)
            .output()
            .expect("failed to start Ceescript compiler");
        assert!(
            !result.status.success(),
            "legacy option {option} should no longer be accepted"
        );
        assert!(
            String::from_utf8_lossy(&result.stderr).contains("Unknown option"),
            "legacy option {option} should produce an unknown-option error"
        );
    }
}


#[test]
fn reload_short_alias_is_accepted() {
    let source = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("testfile.ces");
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let output = env::temp_dir().join(format!(
        "ceescript-reload-alias-{}-{nonce}{}",
        std::process::id(),
        if cfg!(target_os = "windows") { ".exe" } else { "" }
    ));

    let result = Command::new(env!("CARGO_BIN_EXE_csc"))
        .arg(&source)
        .arg("--r")
        .arg("--o")
        .arg(&output)
        .output()
        .expect("failed to start Ceescript compiler");

    assert!(
        result.status.success(),
        "--r should be accepted; compiler output:\\n{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(output.is_file(), "--r compilation should create its output");
    fs::remove_file(output).unwrap();
}
