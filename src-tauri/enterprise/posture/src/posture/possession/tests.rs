use defguard_client_device_identity::AppleAssertion as IdentityAssertion;
use defguard_client_proto::defguard::client::v1::DeviceIdentityMaterial;

use super::*;

#[tokio::test]
async fn test_macos_proof_sends_the_app_attest_assertion() {
    let identity = DeviceIdentity {
        instance_id: 1,
        core_device_id: 2,
        identity_id: Some("identity-id".into()),
        material: DeviceIdentityMaterial {
            backend: Some(device_identity_material::Backend::AppleAppAttestKeyId(
                "key-id".into(),
            )),
        },
    };
    let challenge = PossessionChallenge {
        challenge_id: "challenge-id".into(),
        data: vec![1, 2, 3],
        expires_at: 0,
    };
    let solution = solution(identity, challenge, async |material, data| {
        prove_with(material, data, async |identity, challenge| {
            let key_id = "key-id".into();
            assert_eq!(identity, &Identity::AppleAppAttest { key_id });
            assert_eq!(challenge.data, [1, 2, 3]);
            Ok(PossessionProof::AppleAssertion(IdentityAssertion {
                assertion_object: vec![7, 8],
            }))
        })
        .await
    })
    .await
    .unwrap();
    assert_eq!(
        solution,
        PossessionChallengeSolution {
            identity_id: "identity-id".into(),
            challenge_id: "challenge-id".into(),
            result: Some(Proof::AppleAppAttest(AppleAssertion {
                assertion_object: vec![7, 8],
            })),
        }
    );
}

#[tokio::test]
async fn test_macos_proof_needs_an_app_attest_key() {
    for material in [
        DeviceIdentityMaterial::default(),
        DeviceIdentityMaterial {
            backend: Some(device_identity_material::Backend::Tpm(Default::default())),
        },
    ] {
        assert!(matches!(
            prove(material, vec![1]).await,
            Err(Error::PostureCheckFailed(message))
                if message == "The enrolled device identity is not an App Attest key"
        ));
    }
}
