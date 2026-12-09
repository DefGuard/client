use defguard_client_device_identity::{
    attestation_identity, create_identity, prove_possession, PossessionChallenge, PossessionProof,
};

use super::{
    support::{challenge_data, enroll},
    HARDWARE,
};

#[tokio::test]
#[ignore = "Requires two hardware identities and independently verified attestations"]
async fn test_possession_proof_binds_the_exact_data_and_registered_key() {
    let _hardware = HARDWARE.lock().await;
    let (identity, verifier) = enroll().await;
    let (_, mut other_verifier) = enroll().await;
    let challenge = PossessionChallenge {
        data: challenge_data("possession"),
    };
    let proof = prove_possession(&identity, &challenge)
        .await
        .expect("generate possession proof");

    let mut valid_verifier = verifier.clone();
    valid_verifier
        .verify_proof(&challenge.data, &proof)
        .expect("valid proof must verify");

    let mut changed_data = challenge.data.clone();
    changed_data[0] ^= 1;
    assert!(verifier
        .clone()
        .verify_proof(&changed_data, &proof)
        .is_err());
    assert!(other_verifier
        .verify_proof(&challenge.data, &proof)
        .is_err());

    let mut corrupted = proof.clone();
    match &mut corrupted {
        PossessionProof::Signature(signature) => signature.bytes[0] ^= 1,
        PossessionProof::AppleAssertion(assertion) => assertion.assertion_object[0] ^= 1,
    }
    assert!(verifier
        .clone()
        .verify_proof(&challenge.data, &corrupted)
        .is_err());

    let next = prove_possession(&identity, &challenge)
        .await
        .expect("generate another proof");
    valid_verifier
        .verify_proof(&challenge.data, &next)
        .expect("subsequent proof must verify");
    if matches!(next, PossessionProof::AppleAssertion(_)) {
        assert!(valid_verifier.verify_proof(&challenge.data, &next).is_err());
    }
}

#[tokio::test]
#[ignore = "Requires hardware key creation and a verified identity"]
async fn test_creating_another_identity_preserves_the_existing_identity() {
    let _hardware = HARDWARE.lock().await;
    let (first, mut verifier) = enroll().await;
    let metadata = attestation_identity(&first)
        .await
        .expect("read first identity metadata");
    let second = create_identity().await.expect("create a second identity");
    assert_ne!(first, second);
    assert_eq!(
        metadata,
        attestation_identity(&first)
            .await
            .expect("reload first identity metadata")
    );
    let challenge = PossessionChallenge {
        data: challenge_data("identity-preservation"),
    };
    let proof = prove_possession(&first, &challenge)
        .await
        .expect("use first identity after creating another");
    verifier
        .verify_proof(&challenge.data, &proof)
        .expect("first identity must retain its original key");
}
