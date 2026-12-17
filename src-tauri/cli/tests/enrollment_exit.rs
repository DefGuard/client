#![cfg(all(unix, not(target_vendor = "apple")))]

use std::process::Command;

#[test]
fn test_enrollment_without_ca_roots_exits_with_failure() {
    let dir = tempfile::tempdir().unwrap();
    let ca_file = dir.path().join("empty.pem");
    std::fs::write(&ca_file, "").unwrap();
    let ca_dir = dir.path().join("certs");
    std::fs::create_dir(&ca_dir).unwrap();
    let config = dir.path().join("config.json");
    let output = Command::new(env!("CARGO_BIN_EXE_dg"))
        .args([
            "--config",
            config.to_str().unwrap(),
            "enroll",
            "--token",
            "dummy",
            "--url",
            "https://localhost",
        ])
        .env("SSL_CERT_FILE", ca_file)
        .env("SSL_CERT_DIR", ca_dir)
        .env("RUST_LOG", "error")
        .output()
        .unwrap();
    assert_eq!(
        output.status.code(),
        Some(1),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stdout.contains("No CA certificates were loaded from the system")
            || stderr.contains("No CA certificates were loaded from the system")
    );
    assert!(!config.exists());
}
