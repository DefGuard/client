#[cfg(windows)]
use defguard_client_core::connection::daemon_client::DAEMON_CLIENT;
use defguard_client_core::{
    database::{
        models::{instance::Instance, location::Location, wireguard_keys::WireguardKeys, Id},
        DB_POOL,
    },
    error::Error,
    proxy::post_with_headers,
};
use defguard_client_proto::defguard::enterprise::{
    attestation::v2::{PossessionChallenge, PossessionChallengeSolution},
    posture::v2::{DevicePostureCheckRequest, DevicePostureCheckResponse, DevicePostureData},
};
use reqwest::{StatusCode, Url};
use serde::Deserialize;

#[cfg(not(windows))]
use crate::inspector::{device_posture_data, DiskEncryptionTarget};

mod possession;

pub use possession::solve_possession_challenge;

#[cfg(test)]
mod tests;

const POSTURE_ENDPOINT: &str = "/api/v1/posture/connect";

/// Collects device posture data, sends it to the proxy, and returns the optional runtime preshared
/// key. Core approves without a key when posture checks were removed from the location.
pub async fn authorize_posture_session(location: &Location<Id>) -> Result<Option<String>, Error> {
    let instance = Instance::find_by_id(&*DB_POOL, location.instance_id)
        .await?
        .ok_or(Error::NotFound)?;

    let keys = WireguardKeys::find_by_instance_id(&*DB_POOL, location.instance_id)
        .await?
        .ok_or_else(|| {
            Error::ResourceNotFound(format!(
                "WireGuard keys not found for instance {}",
                location.instance_id
            ))
        })?;

    // Posture checks are authenticated with the instance's config polling token.
    let token = instance
        .token
        .clone()
        .filter(|token| !token.is_empty())
        .ok_or(Error::NoToken)?;

    let posture_data = get_posture_data().await?;

    let instance_id = location.instance_id;
    authorize_with_proof(
        &instance.proxy_url,
        DevicePostureCheckRequest {
            location_id: location.network_id,
            pubkey: keys.pubkey,
            device_posture_data: Some(posture_data),
            token: Some(token),
            possession_challenge_solution: None,
        },
        async move |challenge| solve_possession_challenge(instance_id, challenge).await,
    )
    .await
}

/// Sends a posture check to the proxy and returns the optional runtime preshared key on approval.
///
/// `device_pubkey` is the device's WireGuard public key. `location_id` is Core's location ID
/// (`Location::network_id`). Service locations cannot answer a possession challenge.
pub async fn authorize_service_location(
    proxy_url: &str,
    device_pubkey: String,
    location_id: Id,
    token: String,
    posture_data: DevicePostureData,
) -> Result<Option<String>, Error> {
    debug!("Authorizing posture session for location {location_id}");
    let request = DevicePostureCheckRequest {
        location_id,
        pubkey: device_pubkey,
        device_posture_data: Some(posture_data),
        token: Some(token),
        possession_challenge_solution: None,
    };
    let url = posture_url(proxy_url)?;
    let response = send_posture_request(&url, &request)
        .await
        .inspect_err(|error| {
            log_posture_failure(location_id, error);
        })?;
    if response.possession_challenge.is_some() {
        warn!("Device identity proof is not supported for service location {location_id}");
        return Err(Error::PostureCheckFailed(
            "Device identity proof is not supported for service locations".into(),
        ));
    }
    info!("Posture check approved for location {location_id}");
    Ok((!response.preshared_key.is_empty()).then_some(response.preshared_key))
}

async fn authorize_with_proof(
    proxy_url: &str,
    mut request: DevicePostureCheckRequest,
    solve: impl AsyncFnOnce(PossessionChallenge) -> Result<PossessionChallengeSolution, Error>,
) -> Result<Option<String>, Error> {
    let location_id = request.location_id;
    debug!("Authorizing posture session for location {location_id}");
    let result = async {
        let url = posture_url(proxy_url)?;
        let mut response = send_posture_request(&url, &request).await?;
        if let Some(challenge) = response.possession_challenge {
            // Core withholds the PSK while proof is pending. A response carrying both is invalid.
            if !response.preshared_key.is_empty()
                || challenge.challenge_id.is_empty()
                || challenge.data.is_empty()
            {
                return Err(Error::PostureCheckFailed(
                    "Invalid device identity challenge".into(),
                ));
            }
            // Core binds the challenge to the original posture data. Change only the solution.
            debug!("Answering device identity challenge for location {location_id}");
            request.possession_challenge_solution = Some(solve(challenge).await?);
            info!("Built device identity proof for location {location_id}");
            response = send_posture_request(&url, &request).await?;
            // Each attempt answers at most one challenge. Stop if Core asks for another proof.
            if response.possession_challenge.is_some() {
                return Err(Error::PostureCheckFailed(
                    "Core returned a second device identity challenge".into(),
                ));
            }
        }
        Ok((!response.preshared_key.is_empty()).then_some(response.preshared_key))
    }
    .await;
    match &result {
        Ok(_) => info!("Posture check approved for location {location_id}"),
        Err(error) => log_posture_failure(location_id, error),
    }
    result
}

fn log_posture_failure(location_id: Id, error: &Error) {
    if matches!(error, Error::PostureCheckFailed(_)) {
        warn!("Posture check did not approve location {location_id}");
    } else {
        error!("Could not complete posture check for location {location_id}");
    }
}

fn posture_url(proxy_url: &str) -> Result<Url, Error> {
    Url::parse(proxy_url)
        .map_err(|e| Error::InternalError(format!("Invalid proxy URL: {e}")))?
        .join(POSTURE_ENDPOINT)
        .map_err(|e| Error::InternalError(format!("Failed to build posture URL: {e}")))
}

async fn send_posture_request(
    url: &Url,
    request: &DevicePostureCheckRequest,
) -> Result<DevicePostureCheckResponse, Error> {
    let response = post_with_headers(url.clone(), request)
        .await
        .map_err(|e| Error::ServiceUnavailable(e.to_string()))?;
    match response.status() {
        StatusCode::OK => response
            .json()
            .await
            .map_err(|e| Error::HttpError(e.to_string())),
        StatusCode::FORBIDDEN => {
            #[derive(Deserialize)]
            struct PostureRejection {
                error: String,
            }
            let body: PostureRejection = response
                .json()
                .await
                .map_err(|e| Error::HttpError(e.to_string()))?;
            Err(Error::PostureCheckFailed(body.error))
        }
        status if status.is_server_error() => Err(Error::ServiceUnavailable(format!(
            "Unexpected proxy response: {status}"
        ))),
        status => Err(Error::HttpError(format!(
            "Unexpected proxy response: {status}"
        ))),
    }
}

/// Collects this device's posture data for a *user-initiated* check.
pub async fn get_posture_data() -> Result<DevicePostureData, Error> {
    #[cfg(windows)]
    {
        DAEMON_CLIENT
            .clone()
            .get_posture_data(tonic::Request::new(()))
            .await
            .map(|response| response.into_inner())
            .map_err(|err| {
                error!("Failed to get posture data from the daemon: {err}");
                Error::InternalError(format!("Failed to get posture data from the daemon: {err}"))
            })
    }
    #[cfg(not(windows))]
    {
        Ok(device_posture_data(DiskEncryptionTarget::ClientDatabase))
    }
}
