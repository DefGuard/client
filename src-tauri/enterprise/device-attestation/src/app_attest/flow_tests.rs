use defguard_client_core::database::models::device_identity::DeviceIdentity;
use defguard_client_proto::defguard::{
    client::v1::device_identity_material::Backend as Material,
    client_types::AttestationStartResponse,
    enterprise::attestation::v2::{
        attestation_challenge, attestation_challenge_solution::Result as Proof,
        attestation_identity, AppleAttestationIdentity, AttestationChallenge,
        AttestationChallengeSolution, AttestationIdentity,
    },
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::{sqlite::SqlitePoolOptions, SqlitePool};
use wiremock::{
    matchers::{method, path},
    Mock, ResponseTemplate,
};

use crate::{attest_device, AttestationOutcome, IdentityBackend};

// The daemon mocks are for the Linux tests.
#[allow(dead_code)]
#[path = "../integration_tests/support.rs"]
mod support;

use support::{verified, Registration, DEVICE_ID, SESSION_ID};

const CORE_DATA: &[u8] = b"core-attestation-data";

/// The leaf's nonce extension holds SHA-256(authData || SHA-256(data)).
fn binds(attestation_object: &[u8], data: &[u8]) -> bool {
    let object: ciborium::Value = ciborium::from_reader(attestation_object).unwrap();
    let auth_data = object
        .as_map()
        .unwrap()
        .iter()
        .find_map(|(key, value)| (key.as_text() == Some("authData")).then_some(value))
        .and_then(ciborium::Value::as_bytes)
        .expect("authData bytes");
    let nonce = Sha256::digest([auth_data.as_slice(), &Sha256::digest(data)].concat());
    let extension = [&[0x30, 0x24, 0xa1, 0x22, 0x04, 0x20][..], &nonce].concat();
    attestation_object
        .windows(extension.len())
        .any(|window| window == extension)
}

async fn memory_pool() -> SqlitePool {
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .unwrap();
    sqlx::migrate!("../../migrations").run(&pool).await.unwrap();
    pool
}

async fn mount_core(registration: &Registration) {
    let challenge = AttestationChallenge {
        session_id: SESSION_ID.into(),
        data: CORE_DATA.to_vec(),
        expires_at: 1_900_000_000,
        challenge: Some(attestation_challenge::Challenge::AppleAppAttest(())),
    };
    Mock::given(method("POST"))
        .and(path("/api/v1/enrollment/attestation/start"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(AttestationStartResponse {
                challenge: Some(challenge),
            }),
        )
        .expect(1)
        .mount(&registration.proxy)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/v1/enrollment/attestation/finish"))
        .respond_with(verified())
        .expect(1)
        .mount(&registration.proxy)
        .await;
}

async fn request_body(registration: &Registration, endpoint: &str) -> Value {
    let requests = registration.proxy.received_requests().await.unwrap();
    let request = requests
        .iter()
        .find(|request| request.url.path() == endpoint)
        .unwrap_or_else(|| panic!("no request to {endpoint}"));
    serde_json::from_slice(&request.body).unwrap()
}

#[tokio::test]
#[ignore = "Requires a macOS 27+ App Attest host and an app bundle launch"]
async fn test_enrollment_attests_a_new_app_attest_key_with_core_data() {
    let pool = memory_pool().await;
    let registration = Registration::new(&pool, "apple-user", false).await;
    mount_core(&registration).await;

    assert_eq!(
        attest_device(
            &registration.session,
            &pool,
            registration.instance.id,
            registration.core_device_id,
            IdentityBackend::AppAttest,
        )
        .await,
        AttestationOutcome::Attested
    );

    let stored = DeviceIdentity::find_by_instance_id(&pool, registration.instance.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored.core_device_id, DEVICE_ID);
    assert_eq!(stored.identity_id.as_deref(), Some("core-identity"));
    let Some(Material::AppleAppAttestKeyId(key_id)) = stored.material.backend else {
        panic!("stored material is not an App Attest key ID");
    };
    registration.assert_registration_retained(&pool).await;

    let public = AttestationIdentity {
        backend: Some(attestation_identity::Backend::AppleAppAttest(
            AppleAttestationIdentity { key_id },
        )),
    };
    assert_eq!(
        request_body(&registration, "/api/v1/enrollment/attestation/start").await,
        json!({"device_id": DEVICE_ID, "attestation_identity": public})
    );

    let finish = request_body(&registration, "/api/v1/enrollment/attestation/finish").await;
    assert_eq!(finish["device_id"], json!(DEVICE_ID));
    let solution: AttestationChallengeSolution =
        serde_json::from_value(finish["solution"].clone()).unwrap();
    assert_eq!(solution.session_id, SESSION_ID);
    let Some(Proof::AppleAppAttest(evidence)) = solution.result else {
        panic!("Finish has no App Attest evidence");
    };
    assert!(binds(&evidence.attestation_object, CORE_DATA));
    assert!(!binds(&evidence.attestation_object, b"other-data"));
}
