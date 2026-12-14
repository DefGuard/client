use defguard_client_device_attestation::AttestationOutcome;
use defguard_client_proto::defguard::client_types::{Device, DeviceConfig, InstanceInfo};
use serde_json::json;
use sqlx::SqlitePool;
use wiremock::{
    matchers::{body_json, method, path},
    Mock, MockServer, ResponseTemplate,
};

use super::*;

const DEVICE_ID: Id = 817;
const PUBLIC_KEY: &str = "requested-wireguard-public-key";
const PRIVATE_KEY: &str = "local-wireguard-private-key";

fn configuration(pubkey: &str) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(DeviceConfigResponse {
        device: Some(Device {
            id: DEVICE_ID,
            pubkey: pubkey.into(),
            ..Default::default()
        }),
        instance: Some(InstanceInfo {
            id: "core-instance".into(),
            name: "Work".into(),
            username: "alice".into(),
            ..Default::default()
        }),
        configs: vec![DeviceConfig {
            network_id: 1,
            network_name: "office".into(),
            assigned_ip: "10.0.0.2/32".into(),
            endpoint: "vpn.example:51820".into(),
            allowed_ips: "10.0.0.0/24".into(),
            ..Default::default()
        }],
        ..Default::default()
    })
}

async fn mock_registration(
    response: ResponseTemplate,
) -> (MockServer, enrollment::EnrollmentSession) {
    let proxy = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/v1/enrollment/create_device"))
        .and(body_json(json!({"name": "laptop", "pubkey": PUBLIC_KEY})))
        .respond_with(response)
        .expect(1)
        .mount(&proxy)
        .await;
    let session = enrollment::EnrollmentSession {
        cookie: "defguard_proxy=test-cookie".into(),
        proxy_url: proxy.uri().parse().unwrap(),
        client: defguard_client_common::tls::http_client_builder()
            .unwrap()
            .build()
            .expect("HTTP client should build"),
    };
    (proxy, session)
}

async fn assert_saved(pool: &SqlitePool, instance_id: Id) {
    let instance = Instance::find_by_id(pool, instance_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(instance.uuid, "core-instance");
    let keys = WireguardKeys::find_by_instance_id(pool, instance_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(keys.prvkey, PRIVATE_KEY);
    let locations = Location::find_by_instance_id(pool, instance_id, true)
        .await
        .unwrap();
    assert_eq!(locations.len(), 1);
    assert_eq!(locations[0].name, "office");
}

#[sqlx::test(migrations = "./migrations")]
async fn attestation_observes_committed_config_and_cannot_fail_registration(pool: SqlitePool) {
    let (_proxy, session) = mock_registration(configuration(PUBLIC_KEY)).await;
    // Hold a separate connection to verify that the writes are visible outside the transaction.
    let mut reader = pool.acquire().await.unwrap();
    let mut attempted = None;
    register_and_save_device(
        || &pool,
        session,
        "laptop".into(),
        PUBLIC_KEY.into(),
        PRIVATE_KEY.into(),
        async |_| Ok(()),
        async |instance_id, device_id| {
            assert_eq!(device_id, DEVICE_ID);
            let keys = WireguardKeys::find_by_instance_id(&mut *reader, instance_id)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(keys.pubkey, PUBLIC_KEY);
            assert_eq!(keys.prvkey, PRIVATE_KEY);
            let locations = Location::find_by_instance_id(&mut *reader, instance_id, true)
                .await
                .unwrap();
            assert_eq!(locations.len(), 1);
            assert_eq!(locations[0].name, "office");
            attempted = Some(instance_id);
            AttestationOutcome::Failed
        },
    )
    .await
    .unwrap();
    assert_saved(&pool, attempted.expect("attestation was not attempted")).await;
}

#[sqlx::test(migrations = "./migrations")]
async fn registration_failure_does_not_save_or_attest(pool: SqlitePool) {
    let (_proxy, session) = mock_registration(ResponseTemplate::new(500)).await;
    let result = register_and_save_device(
        || &pool,
        session,
        "laptop".into(),
        PUBLIC_KEY.into(),
        PRIVATE_KEY.into(),
        async |_| panic!("failed registration must not apply configuration"),
        async |_, _| panic!("failed registration must not attest"),
    )
    .await;
    assert!(result.is_err());
    assert!(Instance::all(&pool).await.unwrap().is_empty());
}

#[sqlx::test(migrations = "./migrations")]
async fn failed_config_write_rolls_back_and_does_not_attest(pool: SqlitePool) {
    let (_proxy, session) = mock_registration(configuration(PUBLIC_KEY)).await;
    sqlx::query("CREATE TRIGGER reject_wireguard_keys BEFORE INSERT ON wireguard_keys BEGIN SELECT RAISE(ABORT, 'fixture write failure'); END")
        .execute(&pool).await.unwrap();
    let result = register_and_save_device(
        || &pool,
        session,
        "laptop".into(),
        PUBLIC_KEY.into(),
        PRIVATE_KEY.into(),
        async |_| panic!("failed write must not apply configuration"),
        async |_, _| panic!("failed write must not attest"),
    )
    .await;
    assert!(result.unwrap_err().contains("fixture write failure"));
    assert!(Instance::all(&pool).await.unwrap().is_empty());
}

#[sqlx::test(migrations = "./migrations")]
async fn mismatched_wireguard_key_is_saved_without_attestation(pool: SqlitePool) {
    let (_proxy, session) = mock_registration(configuration("different-wireguard-key")).await;
    let mut applied = None;
    register_and_save_device(
        || &pool,
        session,
        "laptop".into(),
        PUBLIC_KEY.into(),
        PRIVATE_KEY.into(),
        async |instance| {
            applied = Some(instance.id);
            Ok(())
        },
        async |_, _| panic!("a mismatched WireGuard key must not attest"),
    )
    .await
    .unwrap();
    assert_saved(&pool, applied.expect("configuration was not applied")).await;
}
