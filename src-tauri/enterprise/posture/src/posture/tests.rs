use serde_json::json;
use wiremock::{
    matchers::{body_partial_json, method, path},
    Mock, MockServer, ResponseTemplate,
};

use super::*;

async fn request(server: &MockServer) -> Result<Option<String>, Error> {
    request_posture_authorization(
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

    let err = request_posture_authorization(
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

fn original_request() -> DevicePostureCheckRequest {
    DevicePostureCheckRequest {
        location_id: 42,
        pubkey: "device-key".into(),
        token: Some("polling-token".into()),
        device_posture_data: Some(DevicePostureData {
            os_type: "linux".into(),
            ..Default::default()
        }),
        possession_challenge_solution: None,
    }
}

fn challenge() -> PossessionChallenge {
    PossessionChallenge {
        challenge_id: "attempt-id".into(),
        data: vec![0, 7, 255],
        expires_at: 99,
    }
}

fn proof(challenge: PossessionChallenge) -> PossessionChallengeSolution {
    use defguard_client_proto::defguard::enterprise::attestation::v2::{
        possession_challenge_solution, Signature, SignatureAlgorithm,
    };
    PossessionChallengeSolution {
        identity_id: "device-id".into(),
        challenge_id: challenge.challenge_id,
        result: Some(possession_challenge_solution::Result::Signature(
            Signature {
                algorithm: SignatureAlgorithm::EcdsaSha256 as i32,
                signature: vec![1, 2, 3],
            },
        )),
    }
}

fn challenge_response() -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(DevicePostureCheckResponse {
        preshared_key: String::new(),
        possession_challenge: Some(challenge()),
    })
}

#[tokio::test]
async fn test_posture_retries_with_proof_and_unchanged_request() {
    use wiremock::matchers::body_json;

    let server = MockServer::start().await;
    let initial = original_request();
    let mut expected_retry = initial.clone();
    expected_retry.possession_challenge_solution = Some(proof(challenge()));
    Mock::given(method("POST"))
        .and(path(POSTURE_ENDPOINT))
        .and(body_json(initial.clone()))
        .respond_with(challenge_response())
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path(POSTURE_ENDPOINT))
        .and(body_json(expected_retry))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"preshared_key": "session-key"})),
        )
        .expect(1)
        .mount(&server)
        .await;

    let result = authorize_with_proof(&server.uri(), initial, async |received| {
        assert_eq!(received, challenge());
        Ok(proof(received))
    })
    .await
    .unwrap();
    assert_eq!(result.as_deref(), Some("session-key"));
}

#[tokio::test]
async fn test_posture_without_challenge_does_not_invoke_signer() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path(POSTURE_ENDPOINT))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"preshared_key": "session-key"})),
        )
        .expect(1)
        .mount(&server)
        .await;
    assert_eq!(
        authorize_with_proof(&server.uri(), original_request(), async |_| {
            panic!("a posture approval must not invoke the signer")
        })
        .await
        .unwrap()
        .as_deref(),
        Some("session-key")
    );
}

#[tokio::test]
async fn test_posture_stops_when_proof_cannot_be_built() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path(POSTURE_ENDPOINT))
        .respond_with(challenge_response())
        .expect(1)
        .mount(&server)
        .await;
    assert!(
        matches!(authorize_with_proof(&server.uri(), original_request(), async |_| {
        Err(Error::PostureCheckFailed("Identity unavailable".into()))
    }).await, Err(Error::PostureCheckFailed(message)) if message == "Identity unavailable")
    );
}

#[tokio::test]
async fn test_posture_rejects_a_second_challenge() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path(POSTURE_ENDPOINT))
        .respond_with(challenge_response())
        .expect(2)
        .mount(&server)
        .await;
    assert!(matches!(
        authorize_with_proof(&server.uri(), original_request(), async |received| {
            Ok(proof(received))
        })
        .await,
        Err(Error::PostureCheckFailed(_))
    ));
}

#[tokio::test]
async fn test_service_location_still_rejects_a_challenge() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path(POSTURE_ENDPOINT))
        .respond_with(challenge_response())
        .expect(1)
        .mount(&server)
        .await;
    assert!(matches!(
        request(&server).await,
        Err(Error::PostureCheckFailed(message))
            if message == "Device identity proof is not supported for service locations"
    ));
}

#[tokio::test]
async fn test_posture_rejects_an_approval_that_also_contains_a_challenge() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path(POSTURE_ENDPOINT))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(DevicePostureCheckResponse {
                preshared_key: "session-key".into(),
                possession_challenge: Some(challenge()),
            }),
        )
        .expect(1)
        .mount(&server)
        .await;

    let result = authorize_with_proof(&server.uri(), original_request(), async |_| {
        panic!("a response containing both a PSK and a challenge must not invoke the signer")
    })
    .await;
    assert!(matches!(result, Err(Error::PostureCheckFailed(_))));
}
