use defguard_client_device_identity::{
    attest_identity, create_identity, AttestationChallenge, AttestationRequest,
    AttestationResponse, DeviceIdentityError, Identity,
};
use defguard_client_proto::defguard::{
    client::v1::{device_identity_material, CreateDeviceIdentityResponse, DeviceIdentityMaterial},
    enterprise::attestation::v2::{
        attestation_challenge, attestation_challenge_solution, attestation_identity,
        AppleAttestationIdentity, AppleEvidence, AttestationChallenge as ProtoChallenge,
        AttestationChallengeSolution, AttestationIdentity, IdentityErrorCode,
    },
};

#[cfg(test)]
mod flow_tests;
#[cfg(test)]
mod tests;

pub(crate) async fn create() -> Result<CreateDeviceIdentityResponse, IdentityErrorCode> {
    let Identity::AppleAppAttest { key_id } = create_identity()
        .await
        .map_err(|error| error_code(&error))?
    else {
        return Err(IdentityErrorCode::BackendFailure);
    };
    Ok(CreateDeviceIdentityResponse {
        identity: Some(DeviceIdentityMaterial {
            backend: Some(device_identity_material::Backend::AppleAppAttestKeyId(
                key_id.clone(),
            )),
        }),
        attestation_identity: Some(AttestationIdentity {
            backend: Some(attestation_identity::Backend::AppleAppAttest(
                AppleAttestationIdentity { key_id },
            )),
        }),
    })
}

pub(crate) async fn attest(
    material: &DeviceIdentityMaterial,
    challenge: ProtoChallenge,
) -> AttestationChallengeSolution {
    let result = match attest_key(material, challenge.challenge, challenge.data).await {
        Ok(attestation_object) => {
            attestation_challenge_solution::Result::AppleAppAttest(AppleEvidence {
                attestation_object,
            })
        }
        Err(error) => attestation_challenge_solution::Result::Error(error_code(&error).into()),
    };
    AttestationChallengeSolution {
        session_id: challenge.session_id,
        result: Some(result),
    }
}

async fn attest_key(
    material: &DeviceIdentityMaterial,
    challenge: Option<attestation_challenge::Challenge>,
    data: Vec<u8>,
) -> Result<Vec<u8>, DeviceIdentityError> {
    let Some(device_identity_material::Backend::AppleAppAttestKeyId(key_id)) = &material.backend
    else {
        return Err(DeviceIdentityError::IdentityLost);
    };
    let Some(attestation_challenge::Challenge::AppleAppAttest(())) = challenge else {
        return Err(DeviceIdentityError::InvalidChallenge);
    };
    let identity = Identity::AppleAppAttest {
        key_id: key_id.clone(),
    };
    let request = AttestationRequest {
        data,
        challenge: AttestationChallenge::AppleAppAttest,
    };
    match attest_identity(&identity, &request).await? {
        AttestationResponse::AppleAppAttest(evidence) => Ok(evidence.attestation_object),
        AttestationResponse::Tpm { .. } => Err(DeviceIdentityError::BackendFailure),
    }
}

// The crate cannot depend on the daemon, so keep this in sync with `error_code` in
// daemon/src/device_identity/linux.rs.
fn error_code(error: &DeviceIdentityError) -> IdentityErrorCode {
    match error {
        DeviceIdentityError::Unavailable => IdentityErrorCode::Unavailable,
        DeviceIdentityError::TemporarilyUnavailable => IdentityErrorCode::TemporarilyUnavailable,
        DeviceIdentityError::Timeout => IdentityErrorCode::Timeout,
        DeviceIdentityError::RateLimited => IdentityErrorCode::RateLimited,
        DeviceIdentityError::PermissionDenied => IdentityErrorCode::PermissionDenied,
        DeviceIdentityError::Unsupported => IdentityErrorCode::Unsupported,
        DeviceIdentityError::IdentityLost => IdentityErrorCode::IdentityLost,
        DeviceIdentityError::InvalidChallenge => IdentityErrorCode::InvalidChallenge,
        DeviceIdentityError::BackendFailure => IdentityErrorCode::BackendFailure,
    }
}
