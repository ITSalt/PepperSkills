#[cfg(test)]
mod tests {
    use std::process::Command;

    fn run(suite: &str) {
        let python = std::env::var_os("PYTHON").unwrap_or_else(|| "python3".into());
        let status = Command::new(python)
            .args(["-B", "-m", "unittest", "-v", suite])
            .current_dir("compat")
            .status()
            .expect("Python required for compatibility checks");
        assert!(status.success(), "{suite} failed");
    }

    #[test]
    fn snapshot_contract() {
        run("test_snapshot");
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn synthetic_kdbx_corpus() {
        run("test_corpus");
    }
}
