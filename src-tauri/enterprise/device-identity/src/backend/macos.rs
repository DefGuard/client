use std::sync::mpsc;

use block2::RcBlock;
use objc2_device_check::{DCAppAttestService, DCError, DCErrorDomain};
use objc2_foundation::{NSError, NSString};
use tracing::warn;

use crate::{
    AppleCapabilities, AttestationIdentity, AttestationMethod, AttestationRequest,
    AttestationResponse, BackendKind, Capabilities, DeviceIdentityError, Identity,
    PlatformCapabilities, PossessionChallenge, PossessionProof,
};

pub(super) async fn capabilities() -> Result<Capabilities, DeviceIdentityError> {
    let app_attest_supported = tokio::task::spawn_blocking(is_app_attest_supported)
        .await
        .map_err(|_| DeviceIdentityError::BackendFailure)?;
    Ok(Capabilities {
        backend: BackendKind::AppleAppAttest,
        attestation_method: app_attest_supported.then_some(AttestationMethod::AppleAppAttest),
        details: PlatformCapabilities::Apple(AppleCapabilities {
            app_attest_supported,
        }),
    })
}

/// True does not guarantee that `attestKey` succeeds.
fn is_app_attest_supported() -> bool {
    unsafe { DCAppAttestService::sharedService().isSupported() }
}

pub(super) async fn create_identity() -> Result<Identity, DeviceIdentityError> {
    tokio::task::spawn_blocking(generate_key)
        .await
        .map_err(|_| DeviceIdentityError::BackendFailure)?
        .map(|key_id| Identity::AppleAppAttest { key_id })
}

fn generate_key() -> Result<String, DeviceIdentityError> {
    let (sender, receiver) = mpsc::channel();
    let handler = RcBlock::new(move |key_id: *mut NSString, error: *mut NSError| {
        let result = match unsafe { (key_id.as_ref(), error.as_ref()) } {
            (Some(key_id), None) => Ok(key_id.to_string()),
            (_, error) => Err(map_error(error)),
        };
        let _ = sender.send(result);
    });
    unsafe { DCAppAttestService::sharedService().generateKeyWithCompletionHandler(&handler) };
    // Without this drop, `recv` hangs if App Attest never calls the handler.
    drop(handler);
    receiver
        .recv()
        .map_err(|_| DeviceIdentityError::BackendFailure)?
}

fn map_error(error: Option<&NSError>) -> DeviceIdentityError {
    let Some(error) = error else {
        return DeviceIdentityError::BackendFailure;
    };
    warn!(
        domain = %error.domain(),
        code = error.code(),
        description = %error.localizedDescription(),
        "App Attest call failed"
    );
    if &*error.domain() != unsafe { DCErrorDomain } {
        return DeviceIdentityError::BackendFailure;
    }
    match DCError(error.code()) {
        DCError::FeatureUnsupported => DeviceIdentityError::Unsupported,
        DCError::InvalidKey => DeviceIdentityError::IdentityLost,
        DCError::ServerUnavailable => DeviceIdentityError::TemporarilyUnavailable,
        _ => DeviceIdentityError::BackendFailure,
    }
}

pub(super) async fn attestation_identity(
    identity: &Identity,
) -> Result<AttestationIdentity, DeviceIdentityError> {
    let Identity::AppleAppAttest { key_id } = identity else {
        return Err(DeviceIdentityError::Unsupported);
    };
    Ok(AttestationIdentity::AppleAppAttest {
        key_id: key_id.clone(),
    })
}

pub(super) async fn attest_identity(
    _identity: &Identity,
    _request: &AttestationRequest,
) -> Result<AttestationResponse, DeviceIdentityError> {
    Err(DeviceIdentityError::Unsupported)
}

pub(super) async fn prove_possession(
    _identity: &Identity,
    _challenge: &PossessionChallenge,
) -> Result<PossessionProof, DeviceIdentityError> {
    Err(DeviceIdentityError::Unsupported)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{TpmEndorsementKey, TpmIdentity, TpmKeyBlobs};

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

    #[tokio::test]
    async fn test_attestation_identity_rejects_other_backends_and_returns_key_id() {
        let blobs = TpmKeyBlobs {
            public: Vec::new(),
            private: Vec::new(),
        };
        let tpm = Identity::Tpm(TpmIdentity {
            ek: TpmEndorsementKey {
                template: Vec::new(),
                public: Vec::new(),
                certificate_chain_der: Vec::new(),
            },
            srk_template: Vec::new(),
            ak: blobs.clone(),
            identity_key: blobs,
        });
        assert_eq!(
            attestation_identity(&tpm).await,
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
}
