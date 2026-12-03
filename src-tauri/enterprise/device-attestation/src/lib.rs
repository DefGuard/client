//! Best-effort device attestation after the client saves the enrollment configuration.
//!
//! The daemon performs TPM operations. This module owns local identity persistence and
//! sends public metadata and attestation evidence to Core through the enrollment session.

use std::time::Duration;

use defguard_client_proto::defguard::{
    client::v1::{
        desktop_daemon_service_client::DesktopDaemonServiceClient, AttestDeviceIdentityRequest,
    },
    client_types::{AttestationFinishResponse, AttestationStartResponse},
    device_identity::v2::{
        attestation_challenge_solution, attestation_identity, AttestationChallenge,
        AttestationChallengeSolution, AttestationIdentity, AttestationStatus, IdentityErrorCode,
    },
};
use serde_json::json;
use sqlx::SqlitePool;
use tonic::{transport::Channel, Code, Status};

use defguard_client_core::{
    database::models::{device_identity::DeviceIdentity, instance::Instance, Id},
    enrollment::{enrollment_post, EnrollmentError, EnrollmentSession},
};
use log::{debug, info, warn};

#[cfg(test)]
mod tests;

#[cfg(all(test, any(target_os = "linux", windows)))]
mod integration_tests;

const DAEMON_OPERATION_TIMEOUT: Duration = Duration::from_secs(60);

/// The outcome of a best-effort enrollment attestation.
#[derive(Debug, PartialEq, Eq)]
pub enum AttestationOutcome {
    Attested,
    Skipped,
    Failed,
}

#[derive(Debug)]
enum Failure {
    Registration,
    ReadLocalState,
    SaveIdentityMaterial,
    RecordVerifiedIdentity,
    DaemonResponse,
    Start,
    Finish,
    Unverified,
}

/// Attempts attestation for a newly registered device without rolling back enrollment.
/// Pass the Core device ID from CreateDevice and the local instance ID from the
/// configuration saved from that same response.
pub async fn attest_device(
    session: &EnrollmentSession,
    pool: &SqlitePool,
    instance_id: Id,
    core_device_id: Id,
    daemon: DesktopDaemonServiceClient<Channel>,
) -> AttestationOutcome {
    debug!("Attesting device {core_device_id} for local instance {instance_id}");
    if !cfg!(any(target_os = "linux", windows)) {
        debug!("Attestation skipped for device {core_device_id}, local instance {instance_id}: unsupported platform");
        return AttestationOutcome::Skipped;
    }
    match attest(session, pool, instance_id, core_device_id, daemon).await {
        Ok(outcome) => {
            match outcome {
                AttestationOutcome::Attested => {
                    info!("Attested device {core_device_id} for local instance {instance_id}");
                }
                AttestationOutcome::Skipped => {
                    debug!("Attestation skipped for device {core_device_id}, local instance {instance_id}");
                }
                AttestationOutcome::Failed => {}
            }
            outcome
        }
        Err(stage) => {
            // Log only the failing stage because upstream errors can contain submitted evidence.
            warn!("Attestation for device {core_device_id}, local instance {instance_id}, failed at stage {stage:?}");
            AttestationOutcome::Failed
        }
    }
}

async fn attest(
    session: &EnrollmentSession,
    pool: &SqlitePool,
    instance_id: Id,
    core_device_id: Id,
    mut daemon: DesktopDaemonServiceClient<Channel>,
) -> Result<AttestationOutcome, Failure> {
    // The caller pairs these IDs within one registration. Require the local save
    // to exist before creating TPM material or starting a remote challenge.
    if core_device_id <= 0
        || Instance::find_by_id(pool, instance_id)
            .await
            .map_err(|_| Failure::ReadLocalState)?
            .is_none()
    {
        return Err(Failure::Registration);
    }

    // Keep existing blobs even without a Core identity ID. A previous Finish may
    // have succeeded without the client receiving or saving its acknowledgement.
    if let Some(existing) = DeviceIdentity::find_by_instance_id(pool, instance_id)
        .await
        .map_err(|_| Failure::ReadLocalState)?
    {
        if existing.core_device_id != core_device_id {
            return Err(Failure::Registration);
        }
        debug!("Local instance {instance_id} already has TPM identity material for device {core_device_id}");
        return Ok(AttestationOutcome::Skipped);
    }

    // An unavailable or older daemon can prevent key creation. Skip before opening
    // a challenge on Core so enrollment can still complete.
    debug!("Preparing TPM identity for device {core_device_id}, local instance {instance_id}");
    let created = match tokio::time::timeout(
        DAEMON_OPERATION_TIMEOUT,
        daemon.create_device_identity(()),
    )
    .await
    {
        Ok(Ok(response)) => response.into_inner(),
        Ok(Err(status)) => {
            debug!("TPM identity preparation skipped for device {core_device_id}, local instance {instance_id}: {:?}", status.code());
            return Ok(AttestationOutcome::Skipped);
        }
        Err(_) => {
            debug!("TPM identity preparation timed out for device {core_device_id}, local instance {instance_id}");
            return Ok(AttestationOutcome::Skipped);
        }
    };
    let public = created
        .attestation_identity
        .ok_or(Failure::DaemonResponse)?;
    if !matches!(&public.backend, Some(attestation_identity::Backend::Tpm(tpm))
        if !tpm.ek_public.is_empty() && !tpm.ak_public.is_empty())
    {
        return Err(Failure::DaemonResponse);
    }
    let mut identity = DeviceIdentity::new(
        instance_id,
        core_device_id,
        created.identity.ok_or(Failure::DaemonResponse)?,
    )
    .map_err(|_| Failure::DaemonResponse)?;
    // Persist the caller-owned blobs before Start. If Core later accepts Finish,
    // the registered key must remain usable even if the response is lost.
    debug!(
        "Saving TPM identity material for device {core_device_id}, local instance {instance_id}"
    );
    identity
        .save(pool)
        .await
        .map_err(|_| Failure::SaveIdentityMaterial)?;
    info!("Saved TPM identity material for device {core_device_id}, local instance {instance_id}");

    // Send only the public enrollment metadata to Start. The daemon receives the
    // local key blobs and the exact challenge returned by Core.
    debug!("Requesting attestation challenge for device {core_device_id}, local instance {instance_id}");
    let challenge = start(session, core_device_id, public)
        .await
        .map_err(|_| Failure::Start)?;
    if challenge.session_id.is_empty() {
        return Err(Failure::Start);
    }
    debug!("Asking daemon to solve attestation challenge for device {core_device_id}, local instance {instance_id}");
    let challenge_id = challenge.session_id.clone();
    let response = tokio::time::timeout(
        DAEMON_OPERATION_TIMEOUT,
        daemon.attest_device_identity(AttestDeviceIdentityRequest {
            identity: Some(identity.material.clone()),
            challenge: Some(challenge),
        }),
    )
    .await
    .unwrap_or_else(|_| Err(Status::deadline_exceeded("Device attestation timed out")));

    // Once Start succeeds, report a daemon failure to Core as a failed solution
    // for that attempt. It is not evidence that can register an identity.
    let solution = daemon_solution(&challenge_id, response.map(tonic::Response::into_inner));
    let evidence_available = matches!(
        &solution.result,
        Some(attestation_challenge_solution::Result::Tpm(_))
    );
    if let Some(attestation_challenge_solution::Result::Error(code)) = &solution.result {
        let code = IdentityErrorCode::try_from(*code).ok();
        debug!("Daemon did not produce attestation evidence for device {core_device_id}, local instance {instance_id}: code={code:?}");
    }
    debug!("Submitting attestation result for device {core_device_id}, local instance {instance_id}: evidence available={evidence_available}");
    let response = finish(session, core_device_id, solution)
        .await
        .map_err(|_| Failure::Finish)?;

    // An HTTP success alone cannot acknowledge a key. Require TPM evidence and
    // an explicit Attested result before recording the Core identity ID.
    let identity_id = verified_identity_id(&response, evidence_available).inspect_err(|_| {
        if let Some(state) = &response.identity_state {
            let status = AttestationStatus::try_from(state.attestation_status).ok();
            let code = state.error.and_then(|code| IdentityErrorCode::try_from(code).ok());
            debug!("Core did not confirm attestation for device {core_device_id}, local instance {instance_id}: status={status:?}, error={code:?}");
        } else {
            debug!("Core returned no attestation state for device {core_device_id}, local instance {instance_id}");
        }
    })?;
    identity
        .record_identity_id(pool, identity_id)
        .await
        .map_err(|_| Failure::RecordVerifiedIdentity)?;
    Ok(AttestationOutcome::Attested)
}

async fn start(
    session: &EnrollmentSession,
    device_id: Id,
    public: AttestationIdentity,
) -> Result<AttestationChallenge, EnrollmentError> {
    let response = enrollment_post(
        session,
        "api/v1/enrollment/attestation/start",
        json!({"device_id": device_id, "attestation_identity": public}),
    )
    .await?;
    let response: AttestationStartResponse =
        response.json().await.map_err(|_| EnrollmentError::Other {
            message: "Invalid attestation start response".into(),
        })?;
    response.challenge.ok_or_else(|| EnrollmentError::Other {
        message: "Missing attestation challenge".into(),
    })
}

async fn finish(
    session: &EnrollmentSession,
    device_id: Id,
    solution: AttestationChallengeSolution,
) -> Result<AttestationFinishResponse, EnrollmentError> {
    enrollment_post(
        session,
        "api/v1/enrollment/attestation/finish",
        json!({"device_id": device_id, "solution": solution}),
    )
    .await?
    .json()
    .await
    .map_err(|_| EnrollmentError::Other {
        message: "Invalid attestation finish response".into(),
    })
}

fn daemon_solution(
    session_id: &str,
    response: Result<AttestationChallengeSolution, Status>,
) -> AttestationChallengeSolution {
    // Accept evidence only for the attempt sent to the daemon. If the response is
    // unusable, report failure under Core's original challenge ID.
    let code = match response {
        Ok(solution)
            if solution.session_id == session_id
                && matches!(
                    &solution.result,
                    Some(
                        attestation_challenge_solution::Result::Tpm(_)
                            | attestation_challenge_solution::Result::Error(_)
                    )
                ) =>
        {
            return solution;
        }
        Ok(_) => IdentityErrorCode::BackendFailure,
        Err(status) => match status.code() {
            Code::Unavailable => IdentityErrorCode::TemporarilyUnavailable,
            Code::DeadlineExceeded => IdentityErrorCode::Timeout,
            Code::ResourceExhausted => IdentityErrorCode::RateLimited,
            Code::PermissionDenied => IdentityErrorCode::PermissionDenied,
            Code::Unimplemented => IdentityErrorCode::Unsupported,
            Code::FailedPrecondition => IdentityErrorCode::IdentityLost,
            Code::InvalidArgument => IdentityErrorCode::InvalidChallenge,
            _ => IdentityErrorCode::BackendFailure,
        },
    };
    AttestationChallengeSolution {
        session_id: session_id.into(),
        result: Some(attestation_challenge_solution::Result::Error(code.into())),
    }
}

fn verified_identity_id(
    response: &AttestationFinishResponse,
    evidence_available: bool,
) -> Result<&str, Failure> {
    let state = response
        .identity_state
        .as_ref()
        .ok_or(Failure::Unverified)?;
    if !evidence_available
        || state.attestation_status != i32::from(AttestationStatus::Attested)
        || state.error.is_some()
        || state.identity_id.is_empty()
    {
        return Err(Failure::Unverified);
    }
    Ok(&state.identity_id)
}
