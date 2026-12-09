//! Builds a connection proof on demand from the instance's enrolled device identity.

#[cfg(any(target_os = "linux", windows))]
use defguard_client_core::connection::daemon_client::DAEMON_CLIENT;
use defguard_client_core::{
    database::{
        models::{device_identity::DeviceIdentity, Id},
        DB_POOL,
    },
    error::Error,
};
#[cfg(target_os = "macos")]
use defguard_client_device_identity::{
    prove_possession, DeviceIdentityError, Identity, PossessionChallenge as IdentityChallenge,
    PossessionProof,
};
#[cfg(target_os = "macos")]
use defguard_client_proto::defguard::{
    client::v1::device_identity_material, enterprise::attestation::v2::AppleAssertion,
};
use defguard_client_proto::defguard::{
    client::v1::DeviceIdentityMaterial,
    enterprise::attestation::v2::{
        possession_challenge_solution::Result as Proof, PossessionChallenge,
        PossessionChallengeSolution,
    },
};
#[cfg(any(target_os = "linux", windows))]
use defguard_client_proto::defguard::{
    client::v1::ProvePossessionRequest, enterprise::attestation::v2::SignatureAlgorithm,
};

pub async fn solve_possession_challenge(
    instance_id: Id,
    challenge: PossessionChallenge,
) -> Result<PossessionChallengeSolution, Error> {
    let identity = DeviceIdentity::find_by_instance_id(&*DB_POOL, instance_id)
        .await
        .map_err(|_| Error::InternalError("Could not read the enrolled device identity".into()))?
        .ok_or_else(|| {
            Error::PostureCheckFailed("No enrolled device identity is available".into())
        })?;
    solution(identity, challenge, prove).await
}

async fn solution(
    identity: DeviceIdentity,
    challenge: PossessionChallenge,
    prove: impl AsyncFnOnce(DeviceIdentityMaterial, Vec<u8>) -> Result<Proof, Error>,
) -> Result<PossessionChallengeSolution, Error> {
    // Core can validate proofs only for a registered identity. Local key material can exist
    // before Core acknowledges it.
    let identity_id = identity.identity_id.ok_or_else(|| {
        Error::PostureCheckFailed(
            "The enrolled device identity has not been acknowledged by Core".into(),
        )
    })?;
    Ok(PossessionChallengeSolution {
        identity_id,
        challenge_id: challenge.challenge_id,
        result: Some(prove(identity.material, challenge.data).await?),
    })
}

#[cfg(any(target_os = "linux", windows))]
async fn prove(material: DeviceIdentityMaterial, data: Vec<u8>) -> Result<Proof, Error> {
    // Send the original challenge bytes. The daemon hashes them when producing the signature.
    let signature = DAEMON_CLIENT
        .clone()
        .prove_possession(ProvePossessionRequest {
            identity: Some(material),
            data,
        })
        .await
        .map_err(|status| {
            Error::PostureCheckFailed(format!(
                "Could not prove device identity possession: {:?}",
                status.code()
            ))
        })?
        .into_inner();
    if signature.signature.is_empty()
        || signature.algorithm != SignatureAlgorithm::EcdsaSha256 as i32
    {
        return Err(Error::PostureCheckFailed(
            "The daemon returned an invalid device identity signature".into(),
        ));
    }
    Ok(Proof::Signature(signature))
}

#[cfg(target_os = "macos")]
async fn prove(material: DeviceIdentityMaterial, data: Vec<u8>) -> Result<Proof, Error> {
    prove_with(material, data, prove_possession).await
}

#[cfg(target_os = "macos")]
async fn prove_with(
    material: DeviceIdentityMaterial,
    data: Vec<u8>,
    assert: impl AsyncFnOnce(
        &Identity,
        &IdentityChallenge,
    ) -> Result<PossessionProof, DeviceIdentityError>,
) -> Result<Proof, Error> {
    let Some(device_identity_material::Backend::AppleAppAttestKeyId(key_id)) = material.backend
    else {
        return Err(Error::PostureCheckFailed(
            "The enrolled device identity is not an App Attest key".into(),
        ));
    };
    let proof = assert(
        &Identity::AppleAppAttest { key_id },
        &IdentityChallenge { data },
    )
    .await
    .map_err(|error| {
        Error::PostureCheckFailed(format!(
            "Could not prove device identity possession: {error}"
        ))
    })?;
    let PossessionProof::AppleAssertion(assertion) = proof else {
        return Err(Error::PostureCheckFailed(
            "App Attest returned an invalid device identity proof".into(),
        ));
    };
    Ok(Proof::AppleAppAttest(AppleAssertion {
        assertion_object: assertion.assertion_object,
    }))
}

#[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
async fn prove(_material: DeviceIdentityMaterial, _data: Vec<u8>) -> Result<Proof, Error> {
    Err(Error::PostureCheckFailed(
        "Device identity proof is not supported on this platform".into(),
    ))
}

#[cfg(all(test, target_os = "macos"))]
mod tests;
