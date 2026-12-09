use defguard_client_proto::defguard::enterprise::attestation::v2::PossessionChallenge;
use serde_json::json;
use wiremock::{
    matchers::{body_partial_json, method, path},
    Mock, MockServer, ResponseTemplate,
};

use super::*;

async fn request(server: &MockServer) -> Result<Option<String>, Error> {
    authorize_service_location(
        &server.uri(),
        "device-key".into(),
        42,
        "polling-token".into(),
        DevicePostureData::default(),
    )
    .await
}

#[tokio::test]
async fn test_approved_posture_returns_preshared_key() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path(POSTURE_ENDPOINT))
        .and(body_partial_json(json!({
            "location_id": 42,
            "pubkey": "device-key",
            "token": "polling-token",
            "device_posture_data": {},
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "preshared_key": "session-key",
        })))
        .mount(&server)
        .await;

    assert_eq!(
        request(&server).await.unwrap().as_deref(),
        Some("session-key")
    );
}

#[tokio::test]
async fn test_approval_with_empty_key_returns_none() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path(POSTURE_ENDPOINT))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "preshared_key": "",
        })))
        .mount(&server)
        .await;

    assert_eq!(request(&server).await.unwrap(), None);
}

#[tokio::test]
async fn test_forbidden_response_is_a_posture_failure() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path(POSTURE_ENDPOINT))
        .respond_with(ResponseTemplate::new(403).set_body_json(json!({
            "error": "disk encryption required",
        })))
        .mount(&server)
        .await;

    let err = request(&server).await.unwrap_err();
    assert!(matches!(
        err,
        Error::PostureCheckFailed(message) if message == "disk encryption required"
    ));
}

#[tokio::test]
async fn test_server_error_is_service_unavailable() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path(POSTURE_ENDPOINT))
        .respond_with(ResponseTemplate::new(500))
        .mount(&server)
        .await;

    assert!(matches!(
        request(&server).await.unwrap_err(),
        Error::ServiceUnavailable(_)
    ));
}

#[tokio::test]
async fn test_malformed_success_response_is_an_http_error() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path(POSTURE_ENDPOINT))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "unexpected": true })))
        .mount(&server)
        .await;

    assert!(matches!(
        request(&server).await.unwrap_err(),
        Error::HttpError(_)
    ));
}

#[tokio::test]
async fn test_transport_failure_is_service_unavailable() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let unavailable_url = format!("http://{}", listener.local_addr().unwrap());
    drop(listener);

    let err = authorize_service_location(
        &unavailable_url,
        "device-key".into(),
        42,
        "polling-token".into(),
        DevicePostureData::default(),
    )
    .await
    .unwrap_err();

    assert!(matches!(err, Error::ServiceUnavailable(_)));
}

#[tokio::test]
async fn test_service_location_still_rejects_a_challenge() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path(POSTURE_ENDPOINT))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(DevicePostureCheckResponse {
                preshared_key: String::new(),
                possession_challenge: Some(PossessionChallenge {
                    challenge_id: "attempt-id".into(),
                    data: vec![0, 7, 255],
                    expires_at: 99,
                }),
            }),
        )
        .expect(1)
        .mount(&server)
        .await;
    assert!(matches!(
        request(&server).await,
        Err(Error::PostureCheckFailed(message))
            if message == "Device identity proof is not supported for service locations"
    ));
}
