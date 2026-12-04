use std::{fs, process::Command};

use p256::pkcs8::{der::pem, LineEnding};

use super::super::{check, TestResult};

pub(super) fn verify_certificate_chain(chain: &[&[u8]]) -> TestResult<()> {
    let root = std::env::var_os("DEFGUARD_APP_ATTEST_ROOT_CA").ok_or(
        "set DEFGUARD_APP_ATTEST_ROOT_CA to the trusted Apple App Attestation Root CA PEM",
    )?;
    let directory = tempfile::tempdir().map_err(|error| error.to_string())?;
    let leaf = directory.path().join("leaf.pem");
    let intermediates = directory.path().join("intermediates.pem");
    fs::write(&leaf, pem(chain[0])?).map_err(|error| error.to_string())?;
    fs::write(
        &intermediates,
        chain[1..]
            .iter()
            .map(|cert| pem(cert))
            .collect::<TestResult<String>>()?,
    )
    .map_err(|error| error.to_string())?;
    let output = Command::new("openssl")
        .arg("verify")
        .arg("-no-CApath")
        .arg("-no-CAstore")
        .arg("-CAfile")
        .arg(root)
        .arg("-untrusted")
        .arg(intermediates)
        .arg(leaf)
        .output()
        .map_err(|error| format!("run OpenSSL to validate Apple certificates: {error}"))?;
    check(
        output.status.success(),
        &format!(
            "Apple certificate validation failed: {}",
            String::from_utf8_lossy(&output.stderr)
        ),
    )
}

fn pem(der: &[u8]) -> TestResult<String> {
    pem::encode_string("CERTIFICATE", LineEnding::LF, der).map_err(|error| error.to_string())
}
