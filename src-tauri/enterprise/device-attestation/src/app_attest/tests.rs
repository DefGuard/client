use defguard_client_proto::defguard::enterprise::attestation::v2::TpmAttestationResponse;

use super::*;
use crate::{
    backend::IdentityBackend,
    backend_solution,
    tests::{challenge, public},
};

fn apple_material() -> DeviceIdentityMaterial {
    DeviceIdentityMaterial {
        backend: Some(device_identity_material::Backend::AppleAppAttestKeyId(
            "a2V5".into(),
        )),
    }
}

fn apple_challenge() -> ProtoChallenge {
    ProtoChallenge {
        challenge: Some(attestation_challenge::Challenge::AppleAppAttest(())),
        ..challenge()
    }
}

fn error(code: IdentityErrorCode) -> Option<attestation_challenge_solution::Result> {
    Some(attestation_challenge_solution::Result::Error(code.into()))
}

#[tokio::test]
async fn test_attest_reports_unusable_input_to_core_without_hardware() {
    let cases = [
        (
            apple_material(),
            challenge(),
            IdentityErrorCode::InvalidChallenge,
        ),
        (
            apple_material(),
            ProtoChallenge {
                challenge: None,
                ..challenge()
            },
            IdentityErrorCode::InvalidChallenge,
        ),
        (
            DeviceIdentityMaterial::default(),
            apple_challenge(),
            IdentityErrorCode::IdentityLost,
        ),
    ];
    for (material, challenge, code) in cases {
        let solution = attest(&material, challenge).await;
        assert_eq!(solution.session_id, "challenge-session");
        assert!(solution.result == error(code));
    }
}

#[test]
fn test_app_attest_backend_accepts_only_its_own_public_data_and_evidence() {
    let backend = IdentityBackend::AppAttest;
    let apple = |key_id: &str| AttestationIdentity {
        backend: Some(attestation_identity::Backend::AppleAppAttest(
            AppleAttestationIdentity {
                key_id: key_id.into(),
            },
        )),
    };
    assert!(backend.accepts_public(&apple("a2V5")));
    assert!(!backend.accepts_public(&apple("")));
    assert!(!backend.accepts_public(&public()));

    let tpm_evidence = AttestationChallengeSolution {
        session_id: "expected".into(),
        result: Some(attestation_challenge_solution::Result::Tpm(
            TpmAttestationResponse::default(),
        )),
    };
    let solution = backend_solution("expected", Ok(tpm_evidence), |result| {
        backend.is_evidence(result)
    });
    assert!(solution.result == error(IdentityErrorCode::BackendFailure));

    let apple_evidence = AttestationChallengeSolution {
        session_id: "expected".into(),
        result: Some(attestation_challenge_solution::Result::AppleAppAttest(
            AppleEvidence {
                attestation_object: vec![1],
            },
        )),
    };
    let solution = backend_solution("expected", Ok(apple_evidence.clone()), |result| {
        backend.is_evidence(result)
    });
    assert!(solution.result == apple_evidence.result);
}

#[tokio::test]
#[ignore = "Requires a macOS 27+ App Attest host and an app bundle launch"]
async fn test_app_attest_backend_attests_a_new_key_on_hardware() {
    let created = create().await.expect("create an App Attest key");
    let backend = IdentityBackend::AppAttest;
    let public = created.attestation_identity.expect("public identity");
    assert!(backend.accepts_public(&public));
    let material = created.identity.expect("identity material");
    let solution = attest(&material, apple_challenge()).await;
    assert_eq!(solution.session_id, "challenge-session");
    assert!(matches!(
        &solution.result,
        Some(attestation_challenge_solution::Result::AppleAppAttest(evidence))
            if !evidence.attestation_object.is_empty()
    ));
}
