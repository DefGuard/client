#![cfg(target_os = "linux")]

use std::{
    env, fs,
    path::Path,
    process::{Child, Command},
    thread,
    time::{Duration, Instant},
};

use defguard_client_device_identity::{attestation_identity, create_identity, AttestationIdentity};
use picky_asn1_x509::SubjectPublicKeyInfo;
use tss_esapi::{
    abstraction::{ek, AsymmetricAlgorithmSelection},
    attributes::NvIndexAttributes,
    constants::PropertyTag,
    handles::KeyHandle,
    interface_types::{
        algorithm::HashingAlgorithm,
        ecc::EccCurve,
        resource_handles::{NvAuth, Provision},
    },
    structures::{Auth, NvPublic},
    Context,
};

const TEST_NAME: &str = "test_returns_all_ek_certificates_from_nv";
const FIXTURE_DIR: &str = "DEFGUARD_EK_CHAIN_TEST_DIR";
const EK_CERT: u32 = 0x01C0_000A;
const FIRST_FRAGMENT: u32 = 0x01C0_0100;
const SECOND_FRAGMENT: u32 = 0x01C0_0102;
const OUTSIDE_CHAIN: u32 = 0x01C0_0200;

struct Emulator(Child);

impl Drop for Emulator {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[tokio::test]
#[ignore = "Requires swtpm, the swtpm TCTI, and OpenSSL CLI"]
async fn test_returns_all_ek_certificates_from_nv() {
    // Use a child process to set TSS2_TCTI before the public API reads it. The
    // parent never changes process-wide settings or uses the system TPM.
    if let Some(dir) = env::var_os(FIXTURE_DIR) {
        check_chain(Path::new(&dir)).await;
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let (port, control_port) = (0..32)
        .find_map(|_| {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").ok()?;
            let port = listener.local_addr().ok()?.port();
            let control_port = port.checked_add(1)?;
            std::net::TcpListener::bind(("127.0.0.1", control_port)).ok()?;
            Some((port, control_port))
        })
        .expect("reserve adjacent loopback ports for the swtpm TCTI");
    let mut emulator = Emulator(
        Command::new("swtpm")
            .current_dir(dir.path())
            .args(["socket", "--tpm2", "--tpmstate", "dir=."])
            .args([
                "--server",
                &format!("type=tcp,bindaddr=127.0.0.1,port={port}"),
            ])
            .args([
                "--ctrl",
                &format!("type=tcp,bindaddr=127.0.0.1,port={control_port}"),
            ])
            .args([
                "--flags",
                "not-need-init,startup-clear",
                "--pid",
                "file=swtpm.pid",
            ])
            .spawn()
            .expect("start an isolated swtpm"),
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    while !dir.path().join("swtpm.pid").exists() {
        assert!(
            emulator.0.try_wait().unwrap().is_none(),
            "swtpm exited during startup"
        );
        assert!(Instant::now() < deadline, "swtpm did not start");
        thread::sleep(Duration::from_millis(10));
    }
    let status = Command::new(env::current_exe().unwrap())
        .args(["--exact", TEST_NAME, "--ignored", "--nocapture"])
        .env(FIXTURE_DIR, dir.path())
        .env("TSS2_TCTI", format!("swtpm:host=127.0.0.1,port={port}"))
        .status()
        .unwrap();
    assert!(status.success(), "EK certificate chain contract failed");
}

async fn check_chain(dir: &Path) {
    let tcti = env::var("TSS2_TCTI").unwrap();
    assert!(tcti.starts_with("swtpm:host=127.0.0.1,port="));
    let mut ctx = Context::new(tcti.parse().unwrap()).unwrap();
    let ek = ek::create_ek_object_2(
        &mut ctx,
        AsymmetricAlgorithmSelection::Ecc(EccCurve::NistP256),
        None,
    )
    .unwrap();
    let public = ctx
        .execute_with_temporary_object(ek.into(), |ctx, handle| {
            ctx.read_public(KeyHandle::from(handle))
                .map(|(public, _, _)| public)
        })
        .unwrap();
    let spki = SubjectPublicKeyInfo::try_from(public).unwrap();
    fs::write(dir.join("ek.spki"), picky_asn1_der::to_vec(&spki).unwrap()).unwrap();
    openssl(
        dir,
        &[
            "pkey", "-pubin", "-inform", "DER", "-in", "ek.spki", "-out", "ek.pub",
        ],
    );

    // Build an EK certificate for this emulator's key and two distinct issuer
    // certificates. An out-of-range certificate must not be included.
    openssl(
        dir,
        &[
            "req",
            "-new",
            "-x509",
            "-newkey",
            "ec",
            "-pkeyopt",
            "ec_paramgen_curve:prime256v1",
            "-noenc",
            "-subj",
            "/CN=Test root",
            "-addext",
            "basicConstraints=critical,CA:TRUE",
            "-keyout",
            "root.key",
            "-out",
            "root.pem",
        ],
    );
    fs::write(
        dir.join("ca.ext"),
        "basicConstraints=critical,CA:TRUE\nkeyUsage=critical,keyCertSign\n",
    )
    .unwrap();
    for (name, parent, subj) in [
        ("first", "root", "/CN=First issuer"),
        ("second", "first", "/CN=Second issuer"),
    ] {
        openssl(
            dir,
            &[
                "req",
                "-new",
                "-newkey",
                "ec",
                "-pkeyopt",
                "ec_paramgen_curve:prime256v1",
                "-noenc",
                "-subj",
                subj,
                "-keyout",
                &format!("{name}.key"),
                "-out",
                &format!("{name}.csr"),
            ],
        );
        openssl(
            dir,
            &[
                "x509",
                "-req",
                "-in",
                &format!("{name}.csr"),
                "-CA",
                &format!("{parent}.pem"),
                "-CAkey",
                &format!("{parent}.key"),
                "-extfile",
                "ca.ext",
                "-out",
                &format!("{name}.pem"),
            ],
        );
    }
    openssl(
        dir,
        &[
            "x509",
            "-new",
            "-force_pubkey",
            "ek.pub",
            "-subj",
            "/CN=Test EK",
            "-CA",
            "second.pem",
            "-CAkey",
            "second.key",
            "-outform",
            "DER",
            "-out",
            "ek.der",
        ],
    );
    for name in ["root", "first", "second"] {
        openssl(
            dir,
            &[
                "x509",
                "-in",
                &format!("{name}.pem"),
                "-outform",
                "DER",
                "-out",
                &format!("{name}.der"),
            ],
        );
    }
    let leaf = fs::read(dir.join("ek.der")).unwrap();
    let first = fs::read(dir.join("first.der")).unwrap();
    let second = fs::read(dir.join("second.der")).unwrap();
    let outside = fs::read(dir.join("root.der")).unwrap();
    let chain = [&second[..], &first[..]].concat();
    let (head, tail) = chain.split_at(second.len() / 2);
    let leaf_index = provision(&mut ctx, EK_CERT, &leaf, None);
    provision(&mut ctx, FIRST_FRAGMENT, head, None);
    let last = provision(&mut ctx, SECOND_FRAGMENT, tail, None);
    provision(&mut ctx, OUTSIDE_CHAIN, &outside, None);

    let second_certificate_offset = u16::try_from(second.len() - head.len()).unwrap();
    assert_eq!(read_chain().await, [leaf.clone(), second, first]);

    // A corrupt final fragment must not leak a partially parsed issuer chain.
    ctx.execute_with_nullauth_session(|ctx| {
        ctx.nv_write(
            NvAuth::Owner,
            last,
            [0_u8].as_slice().try_into()?,
            second_certificate_offset,
        )
    })
    .unwrap();
    assert_eq!(read_chain().await.as_slice(), std::slice::from_ref(&leaf));

    // Reprovision each index with non-empty authorization and DA protection.
    // A buggy read with empty authorization would change the hardware counter.
    let counter = || {
        // Use a fresh ESAPI context so property caching cannot hide an increment.
        Context::new(tcti.parse().unwrap())
            .unwrap()
            .get_tpm_property(PropertyTag::LockoutCounter)
            .unwrap()
            .unwrap()
    };
    let before = counter();
    let auth = || Auth::try_from(b"fixture-nv-password".as_slice()).unwrap();
    ctx.execute_with_nullauth_session(|ctx| ctx.nv_undefine_space(Provision::Owner, last))
        .unwrap();
    provision(&mut ctx, SECOND_FRAGMENT, tail, Some(auth()));
    assert_eq!(read_chain().await.as_slice(), std::slice::from_ref(&leaf));
    assert_eq!(counter(), before, "issuer read changed the DA counter");

    ctx.execute_with_nullauth_session(|ctx| ctx.nv_undefine_space(Provision::Owner, leaf_index))
        .unwrap();
    provision(&mut ctx, EK_CERT, &leaf, Some(auth()));
    assert!(read_chain().await.is_empty());
    assert_eq!(
        counter(),
        before,
        "EK certificate read changed the DA counter"
    );
}

fn provision(
    ctx: &mut Context,
    index: u32,
    bytes: &[u8],
    auth: Option<Auth>,
) -> tss_esapi::handles::NvIndexHandle {
    let attributes = NvIndexAttributes::builder()
        .with_owner_write(true)
        .with_auth_read(true)
        .with_no_da(auth.is_none())
        .build()
        .unwrap();
    let public = NvPublic::builder()
        .with_nv_index(index.try_into().unwrap())
        .with_index_name_algorithm(HashingAlgorithm::Sha256)
        .with_index_attributes(attributes)
        .with_data_area_size(bytes.len())
        .build()
        .unwrap();
    ctx.execute_with_nullauth_session(|ctx| {
        let handle = ctx.nv_define_space(Provision::Owner, auth, public)?;
        for (i, chunk) in bytes.chunks(256).enumerate() {
            ctx.nv_write(
                NvAuth::Owner,
                handle,
                chunk.try_into()?,
                (i * 256).try_into().unwrap(),
            )?;
        }
        Ok::<_, tss_esapi::Error>(handle)
    })
    .unwrap()
}

async fn read_chain() -> Vec<Vec<u8>> {
    let identity = create_identity()
        .await
        .expect("create identity on the emulator");
    let AttestationIdentity::Tpm(metadata) = attestation_identity(&identity).await.unwrap() else {
        panic!("expected TPM attestation metadata");
    };
    metadata.ek_certificate_chain_der
}

fn openssl(dir: &Path, args: &[&str]) {
    let output = Command::new("openssl")
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "openssl {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}
