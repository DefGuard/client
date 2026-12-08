//! Best-effort device attestation after the client saves the enrollment configuration.
//!
//! The daemon performs TPM operations on Linux and Windows, and the app runs App Attest on
//! macOS. This module owns local identity persistence and sends public metadata and
//! attestation evidence to Core through the enrollment session.

use std::time::Duration;

pub use backend::IdentityBackend;
use defguard_client_core::{
    database::models::{device_identity::DeviceIdentity, instance::Instance, Id},
    enrollment::{enrollment_post, EnrollmentError, EnrollmentSession},
};
use defguard_client_proto::defguard::{
    client_types::{AttestationFinishResponse, AttestationStartResponse},
    enterprise::attestation::v2::{
        attestation_challenge_solution, AttestationChallenge, AttestationChallengeSolution,
        AttestationIdentity, AttestationStatus, IdentityErrorCode,
    },
};
use log::{debug, info, warn};
use serde_json::json;
use sqlx::SqlitePool;

#[cfg(target_os = "macos")]
mod app_attest;
mod backend;
#[cfg(test)]
mod tests;

#[cfg(all(test, any(target_os = "linux", windows)))]
mod integration_tests;

const IDENTITY_OPERATION_TIMEOUT: Duration = Duration::from_secs(60);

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
    BackendResponse,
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
    backend: impl Into<IdentityBackend>,
) -> AttestationOutcome {
    debug!("Attesting device {core_device_id} for local instance {instance_id}");
    match attest(session, pool, instance_id, core_device_id, backend.into()).await {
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
    mut backend: IdentityBackend,
) -> Result<AttestationOutcome, Failure> {
    // The caller pairs these IDs within one registration. Require the local save
    // to exist before creating identity material or starting a remote challenge.
    if core_device_id <= 0
        || Instance::find_by_id(pool, instance_id)
            .await
            .map_err(|_| Failure::ReadLocalState)?
            .is_none()
    {
        return Err(Failure::Registration);
    }

    // Keep existing material even without a Core identity ID. A previous Finish may
    // have succeeded without the client receiving or saving its acknowledgement.
    if let Some(existing) = DeviceIdentity::find_by_instance_id(pool, instance_id)
        .await
        .map_err(|_| Failure::ReadLocalState)?
    {
        if existing.core_device_id != core_device_id {
            return Err(Failure::Registration);
        }
        debug!("Local instance {instance_id} already has identity material for device {core_device_id}");
        return Ok(AttestationOutcome::Skipped);
    }

    // An unavailable backend or an older daemon can prevent key creation, so skip
    // before opening a challenge on Core and let enrollment complete.
    debug!("Preparing identity for device {core_device_id}, local instance {instance_id}");
    let created = match tokio::time::timeout(IDENTITY_OPERATION_TIMEOUT, backend.create()).await {
        Ok(Ok(response)) => response,
        Ok(Err(code)) => {
            debug!("Identity preparation skipped for device {core_device_id}, local instance {instance_id}: {code:?}");
            return Ok(AttestationOutcome::Skipped);
        }
        Err(_) => {
            debug!("Identity preparation timed out for device {core_device_id}, local instance {instance_id}");
            return Ok(AttestationOutcome::Skipped);
        }
    };
    let public = created
        .attestation_identity
        .ok_or(Failure::BackendResponse)?;
    if !backend.accepts_public(&public) {
        return Err(Failure::BackendResponse);
    }
    let mut identity = DeviceIdentity::new(
        instance_id,
        core_device_id,
        created.identity.ok_or(Failure::BackendResponse)?,
    )
    .map_err(|_| Failure::BackendResponse)?;
    // Persist the identity material before Start. If Core later accepts Finish,
    // the registered key must remain usable even if the response is lost.
    debug!("Saving identity material for device {core_device_id}, local instance {instance_id}");
    identity
        .save(pool)
        .await
        .map_err(|_| Failure::SaveIdentityMaterial)?;
    info!("Saved identity material for device {core_device_id}, local instance {instance_id}");

    // Core may see only public metadata, so Start gets the public identity and the
    // backend alone gets the local material with Core's exact challenge.
    debug!("Requesting attestation challenge for device {core_device_id}, local instance {instance_id}");
    let challenge = start(session, core_device_id, public)
        .await
        .map_err(|_| Failure::Start)?;
    if challenge.session_id.is_empty() {
        return Err(Failure::Start);
    }
    debug!(
        "Solving attestation challenge for device {core_device_id}, local instance {instance_id}"
    );
    let challenge_id = challenge.session_id.clone();
    let response = tokio::time::timeout(
        IDENTITY_OPERATION_TIMEOUT,
        backend.attest(&identity.material, challenge),
    )
    .await
    .unwrap_or(Err(IdentityErrorCode::Timeout));

    // A backend failure after Start cannot register an identity, so Core gets it as a
    // failed solution for that attempt.
    let solution = backend_solution(&challenge_id, response, |result| {
        backend.is_evidence(result)
    });
    // backend_solution returns only evidence or an error, so anything else is evidence.
    let evidence_available = match &solution.result {
        Some(attestation_challenge_solution::Result::Error(code)) => {
            let code = IdentityErrorCode::try_from(*code).ok();
            debug!("No attestation evidence for device {core_device_id}, local instance {instance_id}: code={code:?}");
            false
        }
        _ => true,
    };
    debug!("Submitting attestation result for device {core_device_id}, local instance {instance_id}: evidence available={evidence_available}");
    let response = finish(session, core_device_id, solution)
        .await
        .map_err(|_| Failure::Finish)?;

    // An HTTP success alone cannot acknowledge a key. Require local evidence and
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

fn backend_solution(
    session_id: &str,
    response: Result<AttestationChallengeSolution, IdentityErrorCode>,
    is_evidence: impl Fn(&attestation_challenge_solution::Result) -> bool,
) -> AttestationChallengeSolution {
    // Accept only the backend's evidence or error for the attempt sent to it. If the
    // response is unusable, report failure under Core's original challenge ID.
    let code = match response {
        Ok(solution)
            if solution.session_id == session_id
                && solution.result.as_ref().is_some_and(|result| {
                    is_evidence(result)
                        || matches!(result, attestation_challenge_solution::Result::Error(_))
                }) =>
        {
            return solution;
        }
        Ok(_) => IdentityErrorCode::BackendFailure,
        Err(code) => code,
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
