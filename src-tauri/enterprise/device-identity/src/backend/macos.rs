use objc2_device_check::DCAppAttestService;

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
    Err(DeviceIdentityError::Unsupported)
}

pub(super) async fn attestation_identity(
    _identity: &Identity,
) -> Result<AttestationIdentity, DeviceIdentityError> {
    Err(DeviceIdentityError::Unsupported)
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
}
