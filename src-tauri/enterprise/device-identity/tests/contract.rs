#[path = "contract/possession.rs"]
mod possession;
mod support;
#[cfg(any(target_os = "linux", windows))]
#[path = "contract/tpm.rs"]
mod tpm;

use defguard_client_device_identity::{
    attest_identity, attestation_identity, capabilities, create_identity, AttestationIdentity,
    AttestationMethod, AttestationResponse, BackendKind, Identity, PlatformCapabilities, ProfileId,
    StorageParent, SupportStatus,
};
use support::{prepare_attestation, verify_attestation};

// Hardware operations share limited TPM slots and App Attest service quotas.
static HARDWARE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn expected_backend() -> BackendKind {
    if cfg!(target_os = "macos") {
        BackendKind::AppleAppAttest
    } else {
        BackendKind::Tpm
    }
}

#[tokio::test]
#[ignore = "Requires a supported TPM or configured macOS App Attest host"]
async fn test_capabilities_report_the_platform_backend_and_required_profile() {
    let _hardware = HARDWARE.lock().await;
    let caps = capabilities()
        .await
        .expect("query an available hardware backend");
    assert_eq!(caps.backend, expected_backend());
    match (&caps.backend, &caps.details) {
        (BackendKind::Tpm, PlatformCapabilities::Tpm(tpm)) => {
            assert_eq!(expected_backend(), BackendKind::Tpm);
            assert_eq!(
                caps.attestation_method,
                Some(AttestationMethod::TpmKeyAttestation)
            );
            assert!(tpm
                .algorithms
                .iter()
                .any(|algorithm| algorithm.id.0 == 0x0023));
            assert!(tpm
                .algorithms
                .iter()
                .any(|algorithm| algorithm.id.0 == 0x0018));
            assert!(tpm
                .algorithms
                .iter()
                .any(|algorithm| algorithm.id.0 == 0x000b));
            assert!(tpm.ecc_curves.iter().any(|curve| curve.0 == 0x0003));
            assert!(tpm.profiles.iter().any(|profile| {
                profile.profile == ProfileId::EcdsaP256Sha256
                    && profile.support == SupportStatus::Supported
            }));
        }
        (BackendKind::AppleAppAttest, PlatformCapabilities::Apple(apple)) => {
            assert_eq!(expected_backend(), BackendKind::AppleAppAttest);
            assert!(apple.app_attest_supported);
            assert_eq!(
                caps.attestation_method,
                Some(AttestationMethod::AppleAppAttest)
            );
        }
        _ => panic!("backend kind and capability details must agree"),
    }
}

#[tokio::test]
#[ignore = "Requires TPM key creation or a configured App Attest host"]
async fn test_created_identity_has_stable_public_enrollment_data() {
    let _hardware = HARDWARE.lock().await;
    let identity = create_identity().await.expect("create an identity");
    let first = attestation_identity(&identity)
        .await
        .expect("read public identity data");
    let second = attestation_identity(&identity)
        .await
        .expect("read public identity data again");
    assert_eq!(first, second);
    match first {
        AttestationIdentity::Tpm(metadata) => {
            assert_eq!(expected_backend(), BackendKind::Tpm);
            let Identity::Tpm(stored) = &identity else {
                panic!("expected TPM identity data");
            };
            assert_ne!(stored.ek.template, [] as [u8; 0]);
            assert_eq!(stored.ek.public, metadata.ek_public);
            assert_eq!(
                stored.ek.certificate_chain_der,
                metadata.ek_certificate_chain_der
            );
            match &stored.storage_parent {
                StorageParent::Transient { template } => assert_ne!(template.as_slice(), []),
                StorageParent::Persistent { handle, name } => {
                    assert_eq!(*handle, 0x8100_0001);
                    assert_ne!(name.as_slice(), []);
                }
            }
            assert_ne!(stored.ak.private, [] as [u8; 0]);
            assert_ne!(stored.identity_key.private, [] as [u8; 0]);
            assert_eq!(stored.ak.public, metadata.ak_public);
            support::tpm::signing_key(&stored.identity_key.public, false)
                .expect("identity must be an unrestricted TPM-generated ECDSA P-256/SHA-256 key");
            assert_ne!(metadata.ek_public, [] as [u8; 0]);
            support::tpm::signing_key(&metadata.ak_public, true)
                .expect("AK must be a restricted TPM-generated ECDSA P-256/SHA-256 key");
        }
        AttestationIdentity::AppleAppAttest { key_id } => {
            assert_eq!(expected_backend(), BackendKind::AppleAppAttest);
            let Identity::AppleAppAttest { key_id: stored } = &identity else {
                panic!("expected App Attest identity data");
            };
            assert_eq!(&key_id, stored);
            use base64::Engine;
            let key_id = base64::engine::general_purpose::STANDARD
                .decode(key_id)
                .expect("App Attest key ID must be Base64");
            assert_eq!(key_id.len(), 32);
        }
    }
}

#[tokio::test]
#[ignore = "Requires TPM credential activation or live Apple attestation and trusted fixtures"]
async fn test_attestation_verifies_and_rejects_changed_data_or_evidence() {
    let _hardware = HARDWARE.lock().await;
    let identity = create_identity().await.expect("create an identity");
    let metadata = attestation_identity(&identity)
        .await
        .expect("read public identity data");
    let (request, secret) = prepare_attestation(&metadata);
    let response = attest_identity(&identity, &request)
        .await
        .expect("generate attestation");
    verify_attestation(&metadata, &request, secret.as_ref(), &response)
        .unwrap_or_else(|error| panic!("valid attestation must verify: {error}"));

    let mut changed_request = request.clone();
    changed_request.data[0] ^= 1;
    assert!(verify_attestation(&metadata, &changed_request, secret.as_ref(), &response).is_err());

    let mut changed_response = response.clone();
    match &mut changed_response {
        AttestationResponse::Tpm { evidence, .. } => evidence.signature.bytes[0] ^= 1,
        AttestationResponse::AppleAppAttest(evidence) => evidence.attestation_object[0] ^= 1,
    }
    assert!(verify_attestation(&metadata, &request, secret.as_ref(), &changed_response).is_err());

    let mut changed_response = response.clone();
    if let AttestationResponse::Tpm {
        activation_secret, ..
    } = &mut changed_response
    {
        activation_secret[0] ^= 1;
        assert!(
            verify_attestation(&metadata, &request, secret.as_ref(), &changed_response).is_err()
        );
    }
}
