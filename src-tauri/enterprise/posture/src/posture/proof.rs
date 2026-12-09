use defguard_client_core::error::Error;
use defguard_client_proto::defguard::enterprise::{
    attestation::v2::{PossessionChallenge, PossessionChallengeSolution},
    posture::v2::DevicePostureCheckRequest,
};

use super::{log_posture_failure, posture_url, send_posture_request};

#[cfg(test)]
mod tests;

pub(super) async fn authorize_with_proof(
    proxy_url: &str,
    mut request: DevicePostureCheckRequest,
    solve: impl AsyncFn(PossessionChallenge) -> Result<PossessionChallengeSolution, Error>,
) -> Result<Option<String>, Error> {
    let location_id = request.location_id;
    debug!("Authorizing posture session for location {location_id}");
    let result = async {
        let url = posture_url(proxy_url)?;
        let mut response = send_posture_request(&url, &request).await?;
        let mut retried = false;
        while let Some(challenge) = response.possession_challenge.take() {
            if !response.preshared_key.is_empty()
                || challenge.challenge_id.is_empty()
                || challenge.data.is_empty()
            {
                return Err(Error::PostureCheckFailed(
                    "Invalid device identity challenge".into(),
                ));
            }
            debug!("Answering device identity challenge for location {location_id}");
            request.possession_challenge_solution = Some(solve(challenge).await?);
            info!("Built device identity proof for location {location_id}");
            response = match send_posture_request(&url, &request).await {
                Err(Error::PostureCheckFailed(reason)) if !retried => {
                    warn!("Core rejected the device identity proof for location {location_id}, retrying with a new challenge: {reason}");
                    retried = true;
                    request.possession_challenge_solution = None;
                    send_posture_request(&url, &request).await?
                }
                response => {
                    let response = response?;
                    if response.possession_challenge.is_some() {
                        return Err(Error::PostureCheckFailed(
                            "Core returned a second device identity challenge".into(),
                        ));
                    }
                    response
                }
            };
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
