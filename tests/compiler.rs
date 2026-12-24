use std::{
    env,
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};

#[cfg(not(all(windows, target_arch = "aarch64")))]
use std::fs;

#[test]
fn comprehensive_source_file_compiles_without_running_it() {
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
        if cfg!(windows) { ".exe" } else { "" }
    ));

    let result = Command::new(env!("CARGO_BIN_EXE_csc"))
        .arg(&source)
        .arg("-o")
        .arg(&output)
        .output()
        .expect("failed to start Ceescript compiler");

    #[cfg(all(windows, target_arch = "aarch64"))]
    {
        assert!(
            !result.status.success(),
            "Windows ARM64 application compilation must be rejected explicitly"
        );
        assert!(
            String::from_utf8_lossy(&result.stderr)
                .contains("Compiling Ceescript applications for Windows ARM64 is not supported yet."),
            "compiler should explain the unsupported target; output:\n{}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert!(!output.exists(), "compiler must not create an application output");
    }

    #[cfg(not(all(windows, target_arch = "aarch64")))]
    {
        assert!(
            result.status.success(),
            "tests/testfile.ces must compile successfully; compiler output:\n{}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert!(output.is_file(), "compiler did not create its output executable");
        fs::remove_file(output).unwrap();
    }
}
