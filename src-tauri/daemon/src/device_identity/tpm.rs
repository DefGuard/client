//! Converts daemon IPC messages to and from the TPM backend.
//!
//! The caller persists the reloadable identity material and sends it back for each
//! proof operation. The daemon keeps no identity store.

use defguard_client_device_identity as backend;
use defguard_client_proto::defguard::{
    client::v1::{self as ipc, tpm_identity_material::StorageParent},
    enterprise::attestation::v2 as proto,
};
use tonic::Status;

#[cfg(test)]
mod tests;

/// The inputs for a TPM operation after checking the required IPC fields.
pub(super) struct PreparedAttestation {
    /// Core's challenge ID. The daemon echoes it without passing it to the TPM.
    session_id: String,
    identity: backend::Identity,
    request: backend::AttestationRequest,
}

pub(super) async fn create() -> Result<ipc::CreateDeviceIdentityResponse, Status> {
    let identity = backend::create_identity().await.map_err(identity_error)?;
    let public = backend::attestation_identity(&identity)
        .await
        .map_err(identity_error)?;
    let backend::AttestationIdentity::Tpm(public) = public else {
        return Err(Status::unimplemented("Only TPM identities are supported"));
    };
    // Return reloadable material to the local caller separately from the public
    // EK and AK metadata it may send to Core.
    Ok(ipc::CreateDeviceIdentityResponse {
        identity: Some(encode_identity(identity)?),
        attestation_identity: Some(proto::AttestationIdentity {
            backend: Some(proto::attestation_identity::Backend::Tpm(
                proto::TpmAttestationIdentity {
                    ek_public: public.ek_public,
                    ek_certificate_chain_der: public.ek_certificate_chain_der,
                    ak_public: public.ak_public,
                },
            )),
        }),
    })
}

fn encode_identity(identity: backend::Identity) -> Result<ipc::DeviceIdentityMaterial, Status> {
    let backend::Identity::Tpm(identity) = identity else {
        return Err(Status::unimplemented("Only TPM identities are supported"));
    };
    let storage_parent = match identity.storage_parent {
        backend::StorageParent::Transient { template } => StorageParent::SrkTemplate(template),
        backend::StorageParent::Persistent { handle, name } => {
            StorageParent::PersistentSrk(ipc::TpmPersistentSrk { handle, name })
        }
    };
    Ok(ipc::DeviceIdentityMaterial {
        backend: Some(ipc::device_identity_material::Backend::Tpm(
            ipc::TpmIdentityMaterial {
                ek: Some(ipc::TpmEndorsementKeyMaterial {
                    template: identity.ek.template,
                    public: identity.ek.public,
                    certificate_chain_der: identity.ek.certificate_chain_der,
                }),
                storage_parent: Some(storage_parent),
                ak: Some(encode_key(identity.ak)),
                identity_key: Some(encode_key(identity.identity_key)),
            },
        )),
    })
}

fn encode_key(key: backend::TpmKeyBlobs) -> ipc::TpmKeyBlobs {
    ipc::TpmKeyBlobs {
        public: key.public,
        private: key.private,
    }
}

fn require_bytes(bytes: Vec<u8>, field: &'static str) -> Result<Vec<u8>, Status> {
    if bytes.is_empty() {
        Err(Status::invalid_argument(format!("Missing {field}")))
    } else {
        Ok(bytes)
    }
}

fn decode_key(key: ipc::TpmKeyBlobs) -> Result<backend::TpmKeyBlobs, Status> {
    Ok(backend::TpmKeyBlobs {
        public: require_bytes(key.public, "TPM key public blob")?,
        private: require_bytes(key.private, "TPM key private blob")?,
    })
}

/// Checks that the caller supplied the fields needed to reload the keys.
/// The backend interprets the TPM encodings and reloads the objects.
/// The EK certificate chain can be empty because it is not needed to reload the keys.
fn decode_identity(identity: ipc::DeviceIdentityMaterial) -> Result<backend::Identity, Status> {
    let Some(ipc::device_identity_material::Backend::Tpm(identity)) = identity.backend else {
        return Err(Status::invalid_argument("Missing TPM identity material"));
    };
    let ek = identity
        .ek
        .ok_or_else(|| Status::invalid_argument("Missing EK material"))?;
    let ak = identity
        .ak
        .ok_or_else(|| Status::invalid_argument("Missing AK blobs"))?;
    let identity_key = identity
        .identity_key
        .ok_or_else(|| Status::invalid_argument("Missing identity key blobs"))?;
    // Reject a missing parent before the daemon attempts to load any keys.
    let storage_parent = match identity.storage_parent {
        Some(StorageParent::SrkTemplate(template)) => backend::StorageParent::Transient {
            template: require_bytes(template, "SRK template")?,
        },
        Some(StorageParent::PersistentSrk(srk)) => {
            if !cfg!(windows) {
                return Err(Status::invalid_argument(
                    "Persistent SRK is not supported on this platform",
                ));
            }
            if srk.handle >> 24 != 0x81 || srk.name.is_empty() {
                return Err(Status::invalid_argument(
                    "Invalid persistent SRK descriptor",
                ));
            }
            backend::StorageParent::Persistent {
                handle: srk.handle,
                name: srk.name,
            }
        }
        None => return Err(Status::invalid_argument("Missing TPM storage parent")),
    };
    Ok(backend::Identity::Tpm(backend::TpmIdentity {
        ek: backend::TpmEndorsementKey {
            template: require_bytes(ek.template, "EK template")?,
            public: require_bytes(ek.public, "EK public area")?,
            certificate_chain_der: ek.certificate_chain_der,
        },
        storage_parent,
        ak: decode_key(ak)?,
        identity_key: decode_key(identity_key)?,
    }))
}

pub(super) fn prepare(
    request: ipc::AttestDeviceIdentityRequest,
) -> Result<PreparedAttestation, Status> {
    let identity = decode_identity(
        request
            .identity
            .ok_or_else(|| Status::invalid_argument("Missing identity material"))?,
    )?;
    let challenge = request
        .challenge
        .ok_or_else(|| Status::invalid_argument("Missing attestation challenge"))?;
    if challenge.session_id.is_empty() {
        return Err(Status::invalid_argument("Missing attestation challenge ID"));
    }
    // The backend hashes the exact context bytes for Certify. Core owns the
    // deadline check, so the daemon does not use its own clock here.
    let data = require_bytes(challenge.data, "attestation challenge data")?;
    let Some(proto::attestation_challenge::Challenge::Tpm(credential)) = challenge.challenge else {
        return Err(Status::invalid_argument(
            "A TPM identity requires a TPM credential challenge",
        ));
    };
    // Credential activation uses these two opaque blobs. Certify uses the
    // context bytes above to bind its signed evidence to the enrollment attempt.
    let credential = backend::CredentialChallenge {
        credential_blob: require_bytes(credential.credential_blob, "credential blob")?,
        encrypted_secret: require_bytes(credential.encrypted_secret, "encrypted secret")?,
    };
    Ok(PreparedAttestation {
        session_id: challenge.session_id,
        identity,
        request: backend::AttestationRequest {
            data,
            challenge: backend::AttestationChallenge::Tpm(credential),
        },
    })
}

pub(super) async fn attest(
    request: PreparedAttestation,
) -> Result<proto::AttestationChallengeSolution, Status> {
    // A backend failure after accepting the request is an enrollment result.
    // Echo the challenge ID so the caller can report that failure to Core.
    let result = match backend::attest_identity(&request.identity, &request.request).await {
        Ok(response) => encode_attestation(response)?,
        Err(error) => {
            proto::attestation_challenge_solution::Result::Error(error_code(&error).into())
        }
    };
    Ok(proto::AttestationChallengeSolution {
        session_id: request.session_id,
        result: Some(result),
    })
}

pub(super) fn prepare_possession(
    request: ipc::ProveDeviceIdentityPossessionRequest,
) -> Result<(backend::Identity, backend::PossessionChallenge), Status> {
    let identity = decode_identity(
        request
            .identity
            .ok_or_else(|| Status::invalid_argument("Missing identity material"))?,
    )?;
    let data = require_bytes(request.data, "possession challenge data")?;
    Ok((identity, backend::PossessionChallenge { data }))
}

pub(super) async fn prove_possession(
    identity: backend::Identity,
    challenge: backend::PossessionChallenge,
) -> Result<proto::Signature, Status> {
    // The backend signs a digest of the original Core bytes with the reloaded identity key.
    let proof = backend::prove_possession(&identity, &challenge)
        .await
        .map_err(identity_error)?;
    match proof {
        backend::PossessionProof::Signature(signature) => Ok(encode_signature(signature)),
        backend::PossessionProof::AppleAssertion(_) => Err(Status::internal(
            "TPM possession returned an unexpected backend",
        )),
    }
}

fn encode_signature(signature: backend::Signature) -> proto::Signature {
    let algorithm = match signature.algorithm {
        backend::SignatureAlgorithm::EcdsaSha256 => proto::SignatureAlgorithm::EcdsaSha256,
        backend::SignatureAlgorithm::RsaSsaSha256 => proto::SignatureAlgorithm::RsaSsaSha256,
    };
    proto::Signature {
        algorithm: algorithm.into(),
        signature: signature.bytes,
    }
}

fn encode_attestation(
    response: backend::AttestationResponse,
) -> Result<proto::attestation_challenge_solution::Result, Status> {
    let backend::AttestationResponse::Tpm {
        activation_secret,
        evidence,
    } = response
    else {
        return Err(Status::internal(
            "TPM attestation returned an unexpected backend",
        ));
    };
    // Preserve the backend's signature encoding. Core verifies it against the
    // original attestation bytes and the declared algorithm.
    Ok(proto::attestation_challenge_solution::Result::Tpm(
        proto::TpmAttestationResponse {
            activation_secret,
            evidence: Some(proto::TpmEvidence {
                ek_public: evidence.ek_public,
                ek_certificate_chain_der: evidence.ek_certificate_chain_der,
                ak_public: evidence.ak_public,
                identity_public: evidence.identity_public,
                attest: evidence.attest,
                signature: Some(encode_signature(evidence.signature)),
            }),
        },
    ))
}

/// Reports local TPM failures to callers that handle the connection outcome.
fn identity_error(error: backend::DeviceIdentityError) -> Status {
    use backend::DeviceIdentityError;
    let message = error.to_string();
    match error {
        DeviceIdentityError::Unavailable | DeviceIdentityError::TemporarilyUnavailable => {
            Status::unavailable(message)
        }
        DeviceIdentityError::Timeout => Status::deadline_exceeded(message),
        DeviceIdentityError::RateLimited => Status::resource_exhausted(message),
        DeviceIdentityError::PermissionDenied => Status::permission_denied(message),
        DeviceIdentityError::Unsupported => Status::unimplemented(message),
        DeviceIdentityError::IdentityLost => Status::failed_precondition(message),
        DeviceIdentityError::InvalidChallenge => Status::invalid_argument(message),
        DeviceIdentityError::BackendFailure => Status::internal(message),
    }
}

fn error_code(error: &backend::DeviceIdentityError) -> proto::IdentityErrorCode {
    use backend::DeviceIdentityError;
    match error {
        DeviceIdentityError::Unavailable => proto::IdentityErrorCode::Unavailable,
        DeviceIdentityError::TemporarilyUnavailable => {
            proto::IdentityErrorCode::TemporarilyUnavailable
        }
        DeviceIdentityError::Timeout => proto::IdentityErrorCode::Timeout,
        DeviceIdentityError::RateLimited => proto::IdentityErrorCode::RateLimited,
        DeviceIdentityError::PermissionDenied => proto::IdentityErrorCode::PermissionDenied,
        DeviceIdentityError::Unsupported => proto::IdentityErrorCode::Unsupported,
        DeviceIdentityError::IdentityLost => proto::IdentityErrorCode::IdentityLost,
        DeviceIdentityError::InvalidChallenge => proto::IdentityErrorCode::InvalidChallenge,
        DeviceIdentityError::BackendFailure => proto::IdentityErrorCode::BackendFailure,
    }
}
