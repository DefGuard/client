//! Builds a connection proof on demand from the instance's enrolled TPM identity.

use defguard_client_core::{database::models::Id, error::Error};
use defguard_client_proto::defguard::enterprise::attestation::v2::{
    PossessionChallenge, PossessionChallengeSolution,
};

#[cfg(any(target_os = "linux", windows))]
use defguard_client_core::{
    connection::daemon_client::DAEMON_CLIENT,
    database::{models::device_identity::DeviceIdentity, DB_POOL},
};
#[cfg(any(target_os = "linux", windows))]
use defguard_client_proto::defguard::{
    client::v1::ProveDeviceIdentityPossessionRequest,
    enterprise::attestation::v2::{possession_challenge_solution, SignatureAlgorithm},
};

#[cfg(any(target_os = "linux", windows))]
pub(super) async fn solve(
    instance_id: Id,
    challenge: PossessionChallenge,
) -> Result<PossessionChallengeSolution, Error> {
    let identity = DeviceIdentity::find_by_instance_id(&*DB_POOL, instance_id)
        .await
        .map_err(|_| Error::InternalError("Could not read the enrolled device identity".into()))?
        .ok_or_else(|| {
            Error::PostureCheckFailed("No enrolled device identity is available".into())
        })?;
    // Core can validate proofs only for a registered identity. Local key material can exist
    // before Core acknowledges it.
    let identity_id = identity.identity_id.ok_or_else(|| {
        Error::PostureCheckFailed(
            "The enrolled device identity has not been acknowledged by Core".into(),
        )
    })?;
    // Send the original challenge bytes. The daemon hashes them when producing the signature.
    let signature = DAEMON_CLIENT
        .clone()
        .prove_device_identity_possession(ProveDeviceIdentityPossessionRequest {
            identity: Some(identity.material),
            data: challenge.data,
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
    Ok(PossessionChallengeSolution {
        identity_id,
        challenge_id: challenge.challenge_id,
        result: Some(possession_challenge_solution::Result::Signature(signature)),
    })
}

#[cfg(not(any(target_os = "linux", windows)))]
pub(super) async fn solve(
    _instance_id: Id,
    _challenge: PossessionChallenge,
) -> Result<PossessionChallengeSolution, Error> {
    Err(Error::PostureCheckFailed(
        "Device identity proof is not supported on this platform".into(),
    ))
}
