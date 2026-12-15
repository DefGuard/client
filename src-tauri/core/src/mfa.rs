//! Connect-time VPN MFA over HTTP.
//!
//! Synchronous (request/response) MFA functions for TOTP and email methods,
//! plus long-running flows for OpenID (poll loop) and mobile approve (WebSocket).

use std::time::Duration;

use defguard_client_common::tls::websocket_client_config;
use defguard_client_proto::defguard::{
    client_types::{
        mfa_flow_start_response,
        mfa_flow_step_finish_request::Submission as MfaFlowFinishSubmission, mfa_step_result,
        mfa_step_started, ClientMfaFinishRequest, ClientMfaFinishResponse, ClientMfaStartRequest,
        ClientMfaStartResponse, MfaAdvanced, MfaCodeCredential, MfaCompleted, MfaFido2Assertion,
        MfaFlowRemoteRejected, MfaFlowStartRequest, MfaFlowStartResponse, MfaFlowStepFinishRequest,
        MfaFlowStepFinishResponse, MfaFlowStepStartRequest, MfaFlowStepStartResponse, MfaMethod,
        MfaRemoteRejectionReason, MfaStartRejectionReason, MfaStepRejection, MfaStepResult,
        MfaStepStarted,
    },
    enterprise::{
        attestation::v2::{PossessionChallenge, PossessionChallengeSolution},
        posture::v2::DevicePostureData,
    },
};
use futures_util::{SinkExt, StreamExt};
use reqwest::{Response, StatusCode, Url};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::{
    net::TcpStream,
    select,
    time::{sleep, Instant},
};
use tokio_tungstenite::{
    connect_async_tls_with_config,
    tungstenite::{Error as WsError, Message},
    Connector, MaybeTlsStream, WebSocketStream,
};
use tokio_util::sync::CancellationToken;

use crate::{
    database::models::Id,
    mfa_contract::MfaContract,
    proxy::{construct_platform_header, http_client, read_error_message},
    version::{CLIENT_PLATFORM_HEADER, CLIENT_VERSION_HEADER, PKG_VERSION},
};

const ATTEMPT_LIMIT_MESSAGE: &str = "Too many failed MFA attempts. Please try connecting again.";

/// Registration guidance for an unavailable mobile-approve step.
///
/// Both MFA start paths use this message when they report that case.
const MOBILE_NOT_REGISTERED_MESSAGE: &str =
    "No mobile authenticator is registered for your account. \
     Register one in the Defguard mobile app, then retry.";

/// Error type returned by MFA operations.
///
/// Serialized as a tagged JSON union so the TypeScript frontend can
/// match on the `type` field to show context-specific messages.
#[derive(Debug, Error, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum MfaError {
    #[error("{message}")]
    NetworkError { message: String },

    #[error("Proxy error (HTTP {status}): {message}")]
    ProxyError { status: u16, message: String },

    #[error("MFA rejected: {message}")]
    MfaRejected { message: String },

    #[error("Posture check failed: {message}")]
    PostureRejected { message: String },

    #[error("Could not prove device identity: {message}")]
    DeviceProofFailed { message: String },

    #[error("{message}")]
    AttemptLimit { message: String },

    #[error("The Defguard mobile app must be updated to approve this connection")]
    MobileClientOutdated,

    #[error("MFA operation timed out")]
    Timeout,

    #[error("MFA operation cancelled")]
    Cancelled,

    #[error("{message}")]
    Other { message: String },
}

fn mfa_http_client() -> Result<&'static reqwest::Client, MfaError> {
    http_client().map_err(|err| MfaError::NetworkError {
        message: format!("Failed to initialize HTTP client: {err}"),
    })
}

pub struct MfaStartRequest {
    pub location_id: i64,
    pub pubkey: String,
    pub posture_data: Option<DevicePostureData>,
    pub selected_methods: Vec<MfaMethod>,
}

#[derive(Debug)]
pub struct MfaStepStartResponse {
    pub step_attempt_id: Option<String>,
    pub challenge: Option<String>,
    pub credential_ids: Vec<String>,
}

#[derive(Debug)]
pub struct MfaStartResponse {
    pub token: String,
    pub first_step: MfaStepStartResponse,
}

pub enum MfaFinishSubmission {
    Code(String),
    Fido2(MfaFido2Assertion),
}

pub struct MfaFinishRequest {
    pub token: String,
    pub step_attempt_id: Option<String>,
    pub submission: Option<MfaFinishSubmission>,
}

#[derive(Debug)]
pub enum MfaFinishResponse {
    Legacy { preshared_key: String },
    MultiStep { result: MfaStepResult },
}

#[derive(Clone)]
pub struct MfaAuthSession {
    pub contract: MfaContract,
    pub step_attempt_id: Option<String>,
    pub instance_id: Id,
    pub location_id: Id,
    pub proxy_url: Url,
}

#[derive(Deserialize)]
struct LegacyMobileMfaResponse {
    #[serde(rename = "type")]
    kind: String,
    preshared_key: String,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum MultiStepMobileMfaResponse {
    MfaResult { result: MultiStepMobileMfaResult },
    MfaRejected { rejected: MfaFlowRemoteRejected },
}

#[derive(Deserialize)]
struct MultiStepMobileMfaResult {
    outcome: MultiStepMobileMfaOutcome,
}

#[derive(Deserialize)]
enum MultiStepMobileMfaOutcome {
    Advanced(MfaAdvanced),
    Completed(MfaCompleted),
}

fn decode_multi_step_mobile_mfa_frame(text: &str) -> Result<MfaFinishResponse, MfaError> {
    let response: MultiStepMobileMfaResponse =
        serde_json::from_str(text).map_err(|_| MfaError::Other {
            message: "Invalid multi-step mobile MFA response".into(),
        })?;
    let result = match response {
        MultiStepMobileMfaResponse::MfaResult { result } => result,
        MultiStepMobileMfaResponse::MfaRejected { rejected } => {
            return Err(match rejected.reason() {
                MfaRemoteRejectionReason::MfaRemoteRejectionMobileClientOutdated => {
                    MfaError::MobileClientOutdated
                }
                _ => MfaError::MfaRejected {
                    message: "Mobile approval rejected".into(),
                },
            });
        }
    };
    let outcome = match result.outcome {
        MultiStepMobileMfaOutcome::Advanced(advanced) => {
            mfa_step_result::Outcome::Advanced(advanced)
        }
        MultiStepMobileMfaOutcome::Completed(completed) if completed.preshared_key.is_empty() => {
            return Err(MfaError::MfaRejected {
                message: "mobile approval failed: Edge returned an empty preshared key".into(),
            });
        }
        MultiStepMobileMfaOutcome::Completed(completed) => {
            mfa_step_result::Outcome::Completed(completed)
        }
    };

    Ok(MfaFinishResponse::MultiStep {
        result: MfaStepResult {
            outcome: Some(outcome),
        },
    })
}

fn standard_headers() -> Vec<(&'static str, String)> {
    vec![
        (CLIENT_VERSION_HEADER, PKG_VERSION.to_string()),
        (CLIENT_PLATFORM_HEADER, construct_platform_header()),
    ]
}

/// Check an MFA response status and map it to `MfaError`.
async fn check_mfa_response(response: Response) -> Result<Response, MfaError> {
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }

    let message = read_error_message(response).await;

    match status {
        // A 403 means either a posture failure or an attempt-limit error. The message tells them apart.
        StatusCode::FORBIDDEN if message == ATTEMPT_LIMIT_MESSAGE => {
            Err(MfaError::AttemptLimit { message })
        }
        StatusCode::FORBIDDEN => Err(MfaError::PostureRejected { message }),
        StatusCode::UNAUTHORIZED => Err(MfaError::MfaRejected { message }),
        _ if status.is_client_error() => Err(MfaError::MfaRejected { message }),
        _ => Err(MfaError::ProxyError {
            status: status.as_u16(),
            message,
        }),
    }
}

#[derive(Clone, Copy)]
enum MfaRoute {
    Start,
    StepStart,
    Finish,
    Remote,
}

impl std::fmt::Display for MfaRoute {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::Start => "MFA start",
            Self::StepStart => "MFA step start",
            Self::Finish => "MFA finish",
            Self::Remote => "MFA remote",
        })
    }
}

fn route_path(contract: MfaContract, route: MfaRoute) -> Option<&'static str> {
    match (contract, route) {
        (MfaContract::Legacy, MfaRoute::Start) => Some("api/v1/client-mfa/start"),
        (MfaContract::Legacy, MfaRoute::Finish) => Some("api/v1/client-mfa/finish"),
        (MfaContract::Legacy, MfaRoute::Remote) => Some("api/v1/client-mfa/remote"),
        (MfaContract::MultiStep, MfaRoute::Start) => Some("api/v1/mfa-flow/start"),
        (MfaContract::MultiStep, MfaRoute::StepStart) => Some("api/v1/mfa-flow/step-start"),
        (MfaContract::MultiStep, MfaRoute::Finish) => Some("api/v1/mfa-flow/step-finish"),
        (MfaContract::MultiStep, MfaRoute::Remote) => Some("api/v1/mfa-flow/remote"),
        (MfaContract::Legacy, MfaRoute::StepStart) => None,
    }
}

fn route_url(proxy_url: &Url, contract: MfaContract, route: MfaRoute) -> Result<Url, MfaError> {
    let path = route_path(contract, route).ok_or_else(|| MfaError::Other {
        message: "The legacy MFA contract does not support step start".into(),
    })?;
    proxy_url.join(path).map_err(|e| MfaError::Other {
        message: format!("Failed to build {route} URL: {e}"),
    })
}

fn started_step(step: MfaStepStarted) -> Result<MfaStepStartResponse, MfaError> {
    if step.step_attempt_id.is_empty() {
        return Err(MfaError::Other {
            message: "MFA flow response did not include a step attempt ID".into(),
        });
    }
    let (challenge, credential_ids) = match step.challenge {
        Some(mfa_step_started::Challenge::Signature(challenge)) => {
            (Some(challenge.challenge), Vec::new())
        }
        Some(mfa_step_started::Challenge::Fido2(challenge)) => {
            (Some(challenge.challenge), challenge.credential_ids)
        }
        None => (None, Vec::new()),
    };
    Ok(MfaStepStartResponse {
        step_attempt_id: Some(step.step_attempt_id),
        challenge,
        credential_ids,
    })
}

/// Start MFA using the persisted contract and answer at most one possession challenge.
///
/// The caller supplies `solve` because the enterprise posture crate owns device signing
/// and already depends on this crate. This also lets tests supply a proof without a TPM.
pub async fn mfa_start(
    contract: MfaContract,
    proxy_url: Url,
    request: MfaStartRequest,
    solve: impl AsyncFnOnce(
        PossessionChallenge,
    ) -> Result<PossessionChallengeSolution, crate::error::Error>,
) -> Result<MfaStartResponse, MfaError> {
    let Some(first_method) = request.selected_methods.first().copied() else {
        return Err(MfaError::Other {
            message: "MFA method plan is empty".into(),
        });
    };
    if contract == MfaContract::Legacy && request.selected_methods.contains(&MfaMethod::Fido2) {
        return Err(MfaError::Other {
            message: "FIDO2 requires the multi-step MFA contract".into(),
        });
    }
    let selected_methods = request
        .selected_methods
        .iter()
        .map(|method| *method as i32)
        .collect::<Vec<_>>();
    let url = route_url(&proxy_url, contract, MfaRoute::Start)?;
    match contract {
        MfaContract::Legacy => {
            #[allow(deprecated)]
            let request = ClientMfaStartRequest {
                location_id: request.location_id,
                pubkey: request.pubkey,
                method: first_method as i32,
                posture_data: request.posture_data,
            };
            let response: ClientMfaStartResponse = send_mfa_start(
                mfa_http_client()?.post(url).json(&request),
                first_method as i32,
            )
            .await?
            .json()
            .await
            .map_err(|e| MfaError::Other {
                message: format!("Invalid MFA start response: {e}"),
            })?;
            if response.token.is_empty() {
                return Err(MfaError::Other {
                    message: "MFA start response did not include a token".into(),
                });
            }
            Ok(MfaStartResponse {
                token: response.token,
                first_step: MfaStepStartResponse {
                    step_attempt_id: None,
                    challenge: response.challenge,
                    credential_ids: Vec::new(),
                },
            })
        }
        MfaContract::MultiStep => {
            let location_id = request.location_id;
            debug!("Starting multi-step MFA for location {location_id}");
            let mut request = MfaFlowStartRequest {
                location_id: request.location_id,
                pubkey: request.pubkey,
                posture_data: request.posture_data,
                selected_methods: selected_methods.clone(),
                possession_challenge_solution: None,
            };
            let mut response = send_mfa_flow_start(&url, &request, first_method as i32).await?;
            if let Some(mfa_flow_start_response::Outcome::PossessionChallenge(challenge)) =
                response.outcome
            {
                if challenge.challenge_id.is_empty() || challenge.data.is_empty() {
                    error!("Invalid device identity challenge for MFA location {location_id}");
                    return Err(MfaError::Other {
                        message: "Invalid device identity challenge".into(),
                    });
                }
                debug!("Answering device identity challenge for MFA location {location_id}");
                let solution = solve(challenge).await.map_err(|error| {
                    error!("Could not build device identity proof for MFA location {location_id}");
                    match error {
                        crate::error::Error::PostureCheckFailed(message) => {
                            MfaError::DeviceProofFailed { message }
                        }
                        error => MfaError::Other {
                            message: error.to_string(),
                        },
                    }
                })?;
                // Add only the proof so the posture data and ordered MFA plan still match the
                // challenge. Proceed to MFA only after Core accepts the retry.
                request.possession_challenge_solution = Some(solution);
                debug!("Retrying MFA start with device identity proof for location {location_id}");
                response = send_mfa_flow_start(&url, &request, first_method as i32)
                    .await
                    .inspect_err(|error| match error {
                        MfaError::MfaRejected { .. }
                        | MfaError::PostureRejected { .. }
                        | MfaError::AttemptLimit { .. }
                        | MfaError::MobileClientOutdated => {
                            warn!("MFA start retry rejected for location {location_id}");
                        }
                        MfaError::NetworkError { .. } => {
                            error!(
                                "MFA start retry could not reach proxy for location {location_id}"
                            );
                        }
                        MfaError::ProxyError { status, .. } => {
                            error!(
                                "MFA start retry failed for location {location_id}: HTTP {status}"
                            );
                        }
                        _ => error!("Invalid MFA start retry response for location {location_id}"),
                    })?;
            }
            let accepted = match response.outcome {
                Some(mfa_flow_start_response::Outcome::Accepted(accepted)) => accepted,
                Some(mfa_flow_start_response::Outcome::Rejected(rejected)) => {
                    warn!("Multi-step MFA start rejected for location {location_id}");
                    let messages = rejected
                        .rejections
                        .iter()
                        .map(|rejection| {
                            rejection_message(
                                rejection,
                                selected_methods.get(rejection.step as usize).copied(),
                            )
                        })
                        .collect::<Vec<_>>();
                    return Err(MfaError::MfaRejected {
                        message: messages.join(" "),
                    });
                }
                Some(mfa_flow_start_response::Outcome::PossessionChallenge(_)) => {
                    error!(
                        "MFA start retry returned a second challenge for location {location_id}"
                    );
                    return Err(MfaError::Other {
                        message: "Core returned a second device identity challenge".into(),
                    });
                }
                None => {
                    return Err(MfaError::Other {
                        message: "MFA flow start response did not include an outcome".into(),
                    });
                }
            };
            if accepted.token.is_empty() {
                return Err(MfaError::Other {
                    message: "MFA flow start response did not include a token".into(),
                });
            }
            let first_step = accepted.first_step.ok_or_else(|| MfaError::Other {
                message: "MFA flow start response did not include the first step".into(),
            })?;
            let first_step = started_step(first_step)?;
            info!("Started multi-step MFA for location {location_id}");
            Ok(MfaStartResponse {
                token: accepted.token,
                first_step,
            })
        }
    }
}

async fn send_mfa_start(
    mut builder: reqwest::RequestBuilder,
    first_method: i32,
) -> Result<Response, MfaError> {
    for (key, value) in standard_headers() {
        builder = builder.header(key, value);
    }
    let response = builder.send().await.map_err(|e| MfaError::NetworkError {
        message: format!("Failed to reach proxy: {e}"),
    })?;
    check_mfa_response(response)
        .await
        .map_err(|error| rewrap_mobile_start_error(first_method, error))
}

async fn send_mfa_flow_start(
    url: &Url,
    request: &MfaFlowStartRequest,
    first_method: i32,
) -> Result<MfaFlowStartResponse, MfaError> {
    send_mfa_start(
        mfa_http_client()?.post(url.clone()).json(request),
        first_method,
    )
    .await?
    .json()
    .await
    .map_err(|error| MfaError::Other {
        message: format!("Invalid MFA flow start response: {error}"),
    })
}

fn rejection_message(rejection: &MfaStepRejection, selected_method: Option<i32>) -> String {
    let step = rejection.step + 1;
    match rejection.reason() {
        MfaStartRejectionReason::MfaStartRejectionMethodNotInStep => format!(
            "The method chosen for verification step {step} is not allowed. \
             The location's MFA settings have changed, so pick a method again."
        ),
        MfaStartRejectionReason::MfaStartRejectionStepEmptyAfterLicense => format!(
            "Verification step {step} has no method available on this server. \
             Contact your administrator."
        ),
        MfaStartRejectionReason::MfaStartRejectionStepUnavailable
            if selected_method == Some(MfaMethod::MobileApprove as i32) =>
        {
            MOBILE_NOT_REGISTERED_MESSAGE.to_string()
        }
        MfaStartRejectionReason::MfaStartRejectionStepUnavailable => format!(
            "The method chosen for verification step {step} cannot be used. \
             Set it up first, or pick a different one."
        ),
        MfaStartRejectionReason::MfaStartRejectionUnspecified => {
            format!("The server rejected verification step {step}.")
        }
    }
}

pub async fn mfa_step_start(
    proxy_url: Url,
    token: String,
    method: MfaMethod,
) -> Result<MfaStepStartResponse, MfaError> {
    let request = MfaFlowStepStartRequest {
        token,
        method: method as i32,
    };
    let url = route_url(&proxy_url, MfaContract::MultiStep, MfaRoute::StepStart)?;
    let mut builder = mfa_http_client()?.post(url).json(&request);
    for (key, value) in standard_headers() {
        builder = builder.header(key, value);
    }
    let response = builder.send().await.map_err(|e| MfaError::NetworkError {
        message: format!("Failed to reach proxy: {e}"),
    })?;
    let response = check_mfa_response(response).await?;
    let response: MfaFlowStepStartResponse =
        response.json().await.map_err(|e| MfaError::Other {
            message: format!("Invalid MFA step start response: {e}"),
        })?;
    let started = response.started.ok_or_else(|| MfaError::Other {
        message: "MFA step start response did not include a step".into(),
    })?;
    started_step(started)
}

/// Turn the proxy's generic "selected MFA method is not available" rejection
/// into actionable guidance for mobile-approve MFA (the user has no registered
/// mobile authenticator). Restores the CLI behavior that was lost when this
/// logic moved into core; benefits the desktop client too. Non-mobile methods
/// keep the original message.
fn rewrap_mobile_start_error(method: i32, err: MfaError) -> MfaError {
    if method == MfaMethod::MobileApprove as i32 {
        if let MfaError::MfaRejected { message } = &err {
            if message.contains("selected MFA method is not available") {
                return MfaError::MfaRejected {
                    message: MOBILE_NOT_REGISTERED_MESSAGE.into(),
                };
            }
        }
    }
    err
}

fn finish_request_body(
    contract: MfaContract,
    request: MfaFinishRequest,
) -> Result<serde_json::Value, MfaError> {
    let value = match contract {
        MfaContract::Legacy => {
            if request.step_attempt_id.is_some() {
                return Err(MfaError::Other {
                    message: "Legacy MFA does not accept a step attempt ID".into(),
                });
            }
            let (code, auth_pub_key) = match request.submission {
                Some(MfaFinishSubmission::Code(code)) => (Some(code), None),
                None => (None, None),
                Some(MfaFinishSubmission::Fido2(_)) => {
                    return Err(MfaError::Other {
                        message: "FIDO2 requires the multi-step MFA contract".into(),
                    });
                }
            };
            #[allow(deprecated)]
            serde_json::to_value(ClientMfaFinishRequest {
                token: request.token,
                code,
                auth_pub_key,
            })
        }
        MfaContract::MultiStep => {
            let step_attempt_id = request
                .step_attempt_id
                .filter(|id| !id.is_empty())
                .ok_or_else(|| MfaError::Other {
                    message: "MFA flow request did not include a step attempt ID".into(),
                })?;
            let submission = request.submission.map(|submission| match submission {
                MfaFinishSubmission::Code(code) => {
                    MfaFlowFinishSubmission::Code(MfaCodeCredential { code })
                }
                MfaFinishSubmission::Fido2(assertion) => MfaFlowFinishSubmission::Fido2(assertion),
            });
            serde_json::to_value(MfaFlowStepFinishRequest {
                token: request.token,
                step_attempt_id,
                submission,
            })
        }
    };
    value.map_err(|e| MfaError::Other {
        message: format!("Failed to encode MFA finish request: {e}"),
    })
}

async fn decode_finish_response(
    contract: MfaContract,
    response: Response,
) -> Result<MfaFinishResponse, MfaError> {
    match contract {
        MfaContract::Legacy => {
            #[allow(deprecated)]
            let response: ClientMfaFinishResponse =
                response.json().await.map_err(|e| MfaError::Other {
                    message: format!("Invalid MFA finish response: {e}"),
                })?;
            Ok(MfaFinishResponse::Legacy {
                preshared_key: response.preshared_key,
            })
        }
        MfaContract::MultiStep => {
            let response: MfaFlowStepFinishResponse =
                response.json().await.map_err(|e| MfaError::Other {
                    message: format!("Invalid MFA flow finish response: {e}"),
                })?;
            let result = response.result.ok_or_else(|| MfaError::Other {
                message: "MFA flow finish response did not include a result".into(),
            })?;
            Ok(MfaFinishResponse::MultiStep { result })
        }
    }
}

pub async fn mfa_finish(
    contract: MfaContract,
    proxy_url: Url,
    request: MfaFinishRequest,
) -> Result<MfaFinishResponse, MfaError> {
    let url = route_url(&proxy_url, contract, MfaRoute::Finish)?;
    let body = finish_request_body(contract, request)?;
    let mut builder = mfa_http_client()?.post(url).json(&body);
    for (key, value) in standard_headers() {
        builder = builder.header(key, value);
    }
    let response = builder.send().await.map_err(|e| MfaError::NetworkError {
        message: format!("Failed to reach proxy: {e}"),
    })?;
    let response = check_mfa_response(response).await?;
    decode_finish_response(contract, response).await
}

#[cfg(not(test))]
pub(crate) const OIDC_POLL_INTERVAL: Duration = Duration::from_secs(5);
#[cfg(test)]
pub(crate) const OIDC_POLL_INTERVAL: Duration = Duration::from_millis(5);

#[cfg(not(test))]
pub(crate) const OIDC_POLL_TIMEOUT: Duration = Duration::from_mins(5);
#[cfg(test)]
pub(crate) const OIDC_POLL_TIMEOUT: Duration = Duration::from_millis(200);

#[cfg(not(test))]
const MOBILE_APPROVE_TIMEOUT: Duration = Duration::from_mins(2);
#[cfg(test)]
const MOBILE_APPROVE_TIMEOUT: Duration = Duration::from_secs(5);

/// Keepalive period for the mobile-approve WebSocket.
const MOBILE_APPROVE_PING_INTERVAL: Duration = Duration::from_secs(20);

/// Polls Edge until OIDC MFA advances, completes, times out, or is cancelled.
/// The browser must already be open. `AwaitingExternal` and legacy 428 responses keep polling.
pub async fn poll_openid_mfa(
    contract: MfaContract,
    proxy_url: Url,
    token: String,
    step_attempt_id: Option<String>,
    cancel: CancellationToken,
) -> Result<MfaFinishResponse, MfaError> {
    let client = mfa_http_client()?;
    let url = route_url(&proxy_url, contract, MfaRoute::Finish)?;
    let body = finish_request_body(
        contract,
        MfaFinishRequest {
            token,
            step_attempt_id,
            submission: None,
        },
    )?;
    let deadline = Instant::now() + OIDC_POLL_TIMEOUT;

    loop {
        let remaining = deadline
            .checked_duration_since(Instant::now())
            .unwrap_or_default();
        if remaining.is_zero() {
            return Err(MfaError::Timeout);
        }

        let mut request = client.post(url.clone()).json(&body);
        for (key, value) in standard_headers() {
            request = request.header(key, value);
        }

        select! {
            () = cancel.cancelled() => return Err(MfaError::Cancelled),
            result = request.send() => {
                let response = result.map_err(|err| MfaError::NetworkError {
                    message: format!("Failed to reach Edge: {err}"),
                })?;
                let status = response.status();
                if status == StatusCode::OK {
                    let response = decode_finish_response(contract, response).await?;
                    match &response {
                        MfaFinishResponse::Legacy { .. } => return Ok(response),
                        MfaFinishResponse::MultiStep { result } => match result.outcome.as_ref() {
                            Some(mfa_step_result::Outcome::AwaitingExternal(_)) => {}
                            Some(
                                mfa_step_result::Outcome::Advanced(_)
                                | mfa_step_result::Outcome::Completed(_),
                            ) => return Ok(response),
                            None => {
                                return Err(MfaError::Other {
                                    message: "The server returned an unexpected verification state".into(),
                                });
                            }
                        },
                    }
                } else if status != StatusCode::PRECONDITION_REQUIRED {
                    return Err(check_mfa_response(response).await.err().unwrap_or(
                        MfaError::Other { message: format!("Unexpected status: {status}") },
                    ));
                }
            }
        }

        select! {
            () = cancel.cancelled() => return Err(MfaError::Cancelled),
            () = sleep(OIDC_POLL_INTERVAL) => {}
        }
    }
}

/// Return the preshared key only when the MFA session completed.
#[must_use]
pub fn completed_preshared_key(response: &MfaFinishResponse) -> Option<String> {
    let key = match response {
        MfaFinishResponse::Legacy { preshared_key } => preshared_key,
        MfaFinishResponse::MultiStep { result } => match result.outcome.as_ref() {
            Some(mfa_step_result::Outcome::Completed(completed)) => &completed.preshared_key,
            _ => return None,
        },
    };
    (!key.is_empty()).then(|| key.clone())
}

/// Waits for mobile approval after the QR code is shown. Returns cancellation or
/// timeout errors when applicable.
pub async fn connect_mobile_approve(
    contract: MfaContract,
    ws_url: &str,
    cancel: CancellationToken,
) -> Result<MfaFinishResponse, MfaError> {
    let (ws_stream, _response) = connect_async_tls_with_config(
        ws_url,
        None,
        false,
        Some(Connector::Rustls(websocket_client_config().map_err(
            |err| MfaError::NetworkError {
                message: format!("Failed to initialize TLS for Edge: {err}"),
            },
        )?)),
    )
    .await
    .map_err(|err| MfaError::NetworkError {
        // Avoid logging the URL: it contains the MFA token.
        message: match &err {
            WsError::Io(io_err) => {
                format!("Failed to connect to Edge ({})", io_err.kind())
            }
            _ => "Failed to connect to Edge".to_string(),
        },
    })?;

    wait_for_mfa_outcome(contract, ws_stream, cancel).await
}

/// Derive the contract-specific WebSocket URL from the proxy base and session identifiers.
pub fn derive_ws_url(
    contract: MfaContract,
    proxy_base: &Url,
    token: &str,
    step_attempt_id: Option<&str>,
) -> Result<String, MfaError> {
    let mut ws_url = route_url(proxy_base, contract, MfaRoute::Remote)?;
    let ws_scheme = match proxy_base.scheme() {
        "https" => "wss",
        "http" => "ws",
        other => {
            return Err(MfaError::Other {
                message: format!("Invalid Edge URL scheme '{other}'; expected http or https"),
            });
        }
    };

    ws_url.set_scheme(ws_scheme).map_err(|()| MfaError::Other {
        message: "Failed to set WebSocket URL scheme".into(),
    })?;
    let mut query = ws_url.query_pairs_mut();
    query.append_pair("token", token);
    if contract == MfaContract::MultiStep {
        let step_attempt_id =
            step_attempt_id
                .filter(|id| !id.is_empty())
                .ok_or_else(|| MfaError::Other {
                    message: "MFA flow remote request did not include a step attempt ID".into(),
                })?;
        query.append_pair("step_attempt_id", step_attempt_id);
    }
    drop(query);

    Ok(ws_url.to_string())
}

fn mobile_approve_closed(detail: Option<String>) -> MfaError {
    let message = match detail {
        Some(detail) => {
            format!("mobile approval failed: connection closed by Edge ({detail})")
        }
        None => "mobile approval failed: connection closed by Edge".to_string(),
    };
    MfaError::MfaRejected { message }
}

fn read_error_label(err: &WsError) -> String {
    match err {
        WsError::Io(io_err) => format!("I/O error: {}", io_err.kind()),
        WsError::Protocol(protocol_err) => format!("protocol error: {protocol_err}"),
        WsError::Capacity(_) | WsError::Utf8(_) => "malformed frame from Edge".to_string(),
        _ => "stream error".to_string(),
    }
}

/// Wait on the WebSocket for an MFA outcome frame.
async fn wait_for_mfa_outcome(
    contract: MfaContract,
    ws_stream: WebSocketStream<MaybeTlsStream<TcpStream>>,
    cancel: CancellationToken,
) -> Result<MfaFinishResponse, MfaError> {
    let (mut write, mut read) = ws_stream.split();
    let deadline = Instant::now() + MOBILE_APPROVE_TIMEOUT;
    // Preserve Edge's close reason for the user-facing error.
    let mut close_detail: Option<String> = None;

    loop {
        let remaining = deadline
            .checked_duration_since(Instant::now())
            .unwrap_or_default();
        if remaining.is_zero() {
            return Err(MfaError::Timeout);
        }

        let msg = select! {
            () = sleep(remaining) => {
                return Err(MfaError::Timeout);
            }
            () = cancel.cancelled() => {
                return Err(MfaError::Cancelled);
            }
            // Keep the socket alive while the user approves; proxies may drop
            // idle connections before the MFA timeout.
            () = sleep(MOBILE_APPROVE_PING_INTERVAL) => {
                if write.send(Message::Ping(Vec::new().into())).await.is_err() {
                    return Err(mobile_approve_closed(close_detail));
                }
                continue;
            }
            msg = read.next() => {
                match msg {
                    Some(Ok(msg)) => msg,
                    Some(Err(err)) => {
                        return Err(mobile_approve_closed(
                            close_detail.or_else(|| Some(read_error_label(&err))),
                        ));
                    }
                    None => return Err(mobile_approve_closed(close_detail)),
                }
            }
        };

        match msg {
            Message::Text(text) => match contract {
                MfaContract::Legacy => {
                    match serde_json::from_str::<LegacyMobileMfaResponse>(&text) {
                        Ok(response) if response.kind == "mfa_success" => {
                            if response.preshared_key.is_empty() {
                                return Err(MfaError::MfaRejected {
                                    message: "mobile approval failed: Edge returned an empty preshared key"
                                        .into(),
                                });
                            }

                            return Ok(MfaFinishResponse::Legacy {
                                preshared_key: response.preshared_key,
                            });
                        }
                        Ok(_) => debug!("Ignoring unrecognized mobile MFA frame"),
                        Err(err) => debug!("Ignoring unrecognized mobile MFA frame: {err}"),
                    }
                }
                MfaContract::MultiStep => {
                    return decode_multi_step_mobile_mfa_frame(&text);
                }
            },
            Message::Close(_) if contract == MfaContract::MultiStep => {
                return Err(mobile_approve_closed(None));
            }
            Message::Close(frame) => {
                close_detail = Some(match frame {
                    Some(frame) if frame.reason.is_empty() => {
                        format!("code {}", u16::from(frame.code))
                    }
                    Some(frame) => format!("code {}: {}", u16::from(frame.code), frame.reason),
                    None => "no close reason".to_string(),
                });
            }
            Message::Binary(_) if contract == MfaContract::MultiStep => {
                return Err(MfaError::Other {
                    message: "Multi-step mobile MFA returned an unexpected frame".into(),
                });
            }
            _ => {}
        }
    }
}

#[cfg(test)]
#[allow(deprecated)]
mod tests;
