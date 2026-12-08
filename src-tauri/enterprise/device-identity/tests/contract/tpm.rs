use defguard_client_device_identity::{
    attest_identity, attestation_identity, create_identity, prove_possession, AttestationChallenge,
    DeviceIdentityError, Identity, PossessionChallenge, StorageParent,
};

use super::{
    support::{challenge_data, enroll, prepare_attestation, verify_attestation},
    HARDWARE,
};

#[tokio::test]
#[ignore = "Requires a TPM with RSA-2048 or P-256 EK and credential activation"]
async fn test_tpm_rejects_a_corrupted_credential_challenge() {
    let _hardware = HARDWARE.lock().await;
    let identity = create_identity().await.expect("create an identity");
    let metadata = attestation_identity(&identity)
        .await
        .expect("read EK and AK");
    let (request, secret) = prepare_attestation(&metadata);
    let mut bad_blob = request.clone();
    let AttestationChallenge::Tpm(credential) = &mut bad_blob.challenge else {
        panic!("expected TPM challenge");
    };
    credential.credential_blob[0] ^= 1;
    assert_eq!(
        attest_identity(&identity, &bad_blob).await.err(),
        Some(DeviceIdentityError::InvalidChallenge)
    );

    let mut bad_seed = request.clone();
    let AttestationChallenge::Tpm(credential) = &mut bad_seed.challenge else {
        panic!("expected TPM challenge");
    };
    credential.encrypted_secret[0] ^= 1;
    assert_eq!(
        attest_identity(&identity, &bad_seed).await.err(),
        Some(DeviceIdentityError::InvalidChallenge)
    );
    let response = attest_identity(&identity, &request)
        .await
        .expect("attest after rejected challenges");
    verify_attestation(&metadata, &request, secret.as_ref(), &response)
        .expect("verify attestation after failed activation attempts");
}

#[tokio::test]
#[ignore = "Requires a TPM with empty Owner and Endorsement authorization"]
async fn test_attestation_rejects_damaged_identity_without_replacing_keys() {
    let _hardware = HARDWARE.lock().await;
    let identity = create_identity().await.expect("create an identity");
    let metadata = attestation_identity(&identity)
        .await
        .expect("read enrollment data");
    let (request, secret) = prepare_attestation(&metadata);
    for damaged in 0..4 {
        let mut changed = identity.clone();
        let Identity::Tpm(stored) = &mut changed else {
            panic!("expected TPM identity data")
        };
        match damaged {
            0 => stored.ek.public[0] ^= 1,
            1 => match &mut stored.storage_parent {
                StorageParent::Transient { template } => *template = vec![0],
                StorageParent::Persistent { name, .. } => name[2] ^= 1,
            },
            2 => stored.ak.private[0] ^= 1,
            3 => stored.identity_key.private[0] ^= 1,
            _ => unreachable!(),
        }
        assert_eq!(
            attest_identity(&changed, &request).await.err(),
            Some(DeviceIdentityError::IdentityLost)
        );
    }
    let response = attest_identity(&identity, &request)
        .await
        .expect("use the original identity after failures");
    verify_attestation(&metadata, &request, secret.as_ref(), &response)
        .expect("verify the original keys after failed attempts");
}

#[tokio::test]
#[ignore = "Requires a TPM with empty Owner and Endorsement authorization"]
async fn test_tpm_possession_needs_no_ek_or_ak_and_rejects_damaged_identity() {
    let _hardware = HARDWARE.lock().await;
    let (mut identity, mut verifier) = enroll().await;
    let Identity::Tpm(stored) = &mut identity else {
        panic!("expected TPM identity")
    };
    stored.ek.template.clear();
    stored.ek.public.clear();
    stored.ek.certificate_chain_der.clear();
    stored.ak.public.clear();
    stored.ak.private.clear();
    let challenge = PossessionChallenge {
        data: challenge_data("possession-without-attestation-keys"),
    };
    let proof = prove_possession(&identity, &challenge)
        .await
        .expect("sign without EK or AK data");
    verifier
        .verify_proof(&challenge.data, &proof)
        .expect("verify the identity key signature");
    for damaged in 0..3 {
        let mut changed = identity.clone();
        let Identity::Tpm(stored) = &mut changed else {
            unreachable!()
        };
        match damaged {
            0 => match &mut stored.storage_parent {
                StorageParent::Transient { template } => *template = vec![0],
                StorageParent::Persistent { name, .. } => name[2] ^= 1,
            },
            1 => stored.identity_key.public = vec![0],
            2 => stored.identity_key.private[0] ^= 1,
            _ => unreachable!(),
        }
        assert_eq!(
            prove_possession(&changed, &challenge).await.err(),
            Some(DeviceIdentityError::IdentityLost)
        );
    }
    let proof = prove_possession(&identity, &challenge)
        .await
        .expect("sign after rejected identity data");
    verifier
        .verify_proof(&challenge.data, &proof)
        .expect("verify the original key after failures");
}
