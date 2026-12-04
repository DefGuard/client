use super::*;
use crate::{CredentialChallenge, StorageParent, TpmEndorsementKey, TpmIdentity, TpmKeyBlobs};

#[tokio::test]
async fn test_capabilities_offer_app_attest_only_when_supported() {
    let caps = capabilities().await.expect("query App Attest support");
    let PlatformCapabilities::Apple(apple) = &caps.details else {
        panic!("macOS must report Apple capability details");
    };
    assert_eq!(caps.backend, BackendKind::AppleAppAttest);
    assert_eq!(
        caps.attestation_method,
        apple
            .app_attest_supported
            .then_some(AttestationMethod::AppleAppAttest)
    );
}

#[tokio::test]
async fn test_create_identity_succeeds_only_when_app_attest_is_supported() {
    let result = create_identity().await;
    if is_app_attest_supported() {
        let Ok(Identity::AppleAppAttest { key_id }) = result else {
            panic!("expected an App Attest key ID, got {result:?}");
        };
        assert!(!key_id.is_empty());
    } else {
        assert_eq!(result, Err(DeviceIdentityError::Unsupported));
    }
}

#[test]
fn test_map_error_follows_apple_retry_rules() {
    use DeviceIdentityError::*;
    let domain = unsafe { DCErrorDomain };
    let cases = [
        (DCError::UnknownSystemFailure, BackendFailure),
        (DCError::FeatureUnsupported, Unsupported),
        (DCError::InvalidInput, BackendFailure),
        (DCError::InvalidKey, IdentityLost),
        (DCError::ServerUnavailable, TemporarilyUnavailable),
        (DCError(99), BackendFailure),
    ];
    for (code, expected) in cases {
        assert_eq!(map_error(Some(&NSError::new(code.0, domain))), expected);
    }
    let other_domain = NSString::from_str("NSCocoaErrorDomain");
    let other = NSError::new(DCError::ServerUnavailable.0, &other_domain);
    assert_eq!(map_error(Some(&other)), BackendFailure);
    assert_eq!(map_error(None), BackendFailure);
}

fn tpm_identity() -> Identity {
    let blobs = TpmKeyBlobs {
        public: Vec::new(),
        private: Vec::new(),
    };
    Identity::Tpm(TpmIdentity {
        ek: TpmEndorsementKey {
            template: Vec::new(),
            public: Vec::new(),
            certificate_chain_der: Vec::new(),
        },
        storage_parent: StorageParent::Transient {
            template: Vec::new(),
        },
        ak: blobs.clone(),
        identity_key: blobs,
    })
}

#[tokio::test]
async fn test_attestation_identity_rejects_other_backends_and_returns_key_id() {
    assert_eq!(
        attestation_identity(&tpm_identity()).await,
        Err(DeviceIdentityError::Unsupported)
    );
    let identity = Identity::AppleAppAttest {
        key_id: "a2V5".into(),
    };
    assert_eq!(
        attestation_identity(&identity).await,
        Ok(AttestationIdentity::AppleAppAttest {
            key_id: "a2V5".into()
        })
    );
}

#[tokio::test]
async fn test_attest_identity_rejects_invalid_inputs_without_hardware() {
    let tpm_request = AttestationRequest {
        data: vec![1],
        challenge: AttestationChallenge::Tpm(CredentialChallenge {
            credential_blob: vec![1],
            encrypted_secret: vec![1],
        }),
    };
    let apple = Identity::AppleAppAttest {
        key_id: "a2V5".into(),
    };
    assert_eq!(
        attest_identity(&apple, &tpm_request).await.err(),
        Some(DeviceIdentityError::InvalidChallenge)
    );
    let apple_request = AttestationRequest {
        data: vec![1],
        challenge: AttestationChallenge::AppleAppAttest,
    };
    assert_eq!(
        attest_identity(&tpm_identity(), &apple_request).await.err(),
        Some(DeviceIdentityError::Unsupported)
    );
}

#[tokio::test]
async fn test_prove_possession_rejects_a_tpm_identity_without_hardware() {
    let challenge = PossessionChallenge { data: vec![1] };
    assert_eq!(
        prove_possession(&tpm_identity(), &challenge).await.err(),
        Some(DeviceIdentityError::Unsupported)
    );
}
