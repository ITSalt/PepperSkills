#[test]
#[cfg(target_os = "linux")]
fn synthetic_adapter_trials() {
    let python = std::env::var_os("PYTHON").unwrap_or_else(|| "python3".into());
    let status = std::process::Command::new(python)
        .args([
            "-B",
            "-m",
            "unittest",
            "-v",
            "test_adapter",
            "test_release",
            "test_limits",
            "test_fuzz",
            "test_primitives",
            "test_client",
            "test_edit",
        ])
        .env("KDBX_PROBE", env!("CARGO_BIN_EXE_pepper-vault-storage"))
        .current_dir("compat")
        .status()
        .expect("Python required for adapter trials");
    assert!(status.success());
}
