use block2::{DynBlock, RcBlock};
use objc2::Message;
use objc2_device_check::{DCAppAttestService, DCError, DCErrorDomain};
use objc2_foundation::{NSData, NSError, NSString};
use sha2::{Digest, Sha256};
use tokio::sync::mpsc;
use tracing::warn;

use crate::{
    AppleCapabilities, AppleEvidence, AttestationChallenge, AttestationIdentity, AttestationMethod,
    AttestationRequest, AttestationResponse, BackendKind, Capabilities, DeviceIdentityError,
    Identity, PlatformCapabilities, PossessionChallenge, PossessionProof,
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
    wait_for(
        |handler| unsafe {
            DCAppAttestService::sharedService().generateKeyWithCompletionHandler(handler)
        },
        NSString::to_string,
    )
    .await
    .map(|key_id| Identity::AppleAppAttest { key_id })
}

async fn wait_for<T: Message + 'static, R: Send + 'static>(
    call: impl FnOnce(&DynBlock<dyn Fn(*mut T, *mut NSError)>),
    convert: fn(&T) -> R,
) -> Result<R, DeviceIdentityError> {
    let (sender, mut receiver) = mpsc::unbounded_channel();
    call(&RcBlock::new(move |value: *mut T, error: *mut NSError| {
        let result = match unsafe { (value.as_ref(), error.as_ref()) } {
            (Some(value), None) => Ok(convert(value)),
            (_, error) => Err(map_error(error)),
        };
        let _ = sender.send(result);
    }));
    receiver
        .recv()
        .await
        .ok_or(DeviceIdentityError::BackendFailure)?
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
    identity: &Identity,
    request: &AttestationRequest,
) -> Result<AttestationResponse, DeviceIdentityError> {
    let Identity::AppleAppAttest { key_id } = identity else {
        return Err(DeviceIdentityError::Unsupported);
    };
    let AttestationChallenge::AppleAppAttest = request.challenge else {
        return Err(DeviceIdentityError::InvalidChallenge);
    };
    wait_for(
        |handler| unsafe {
            DCAppAttestService::sharedService().attestKey_clientDataHash_completionHandler(
                &NSString::from_str(key_id),
                &NSData::with_bytes(&Sha256::digest(&request.data)),
                handler,
            )
        },
        NSData::to_vec,
    )
    .await
    .map(|attestation_object| {
        AttestationResponse::AppleAppAttest(AppleEvidence { attestation_object })
    })
}

pub(super) async fn prove_possession(
    _identity: &Identity,
    _challenge: &PossessionChallenge,
) -> Result<PossessionProof, DeviceIdentityError> {
    Err(DeviceIdentityError::Unsupported)
}

#[cfg(test)]
mod tests;
