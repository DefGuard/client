//! The caller owns and persists identity data.
//! Backends must run blocking platform calls outside async executor threads.

use thiserror::Error;

#[cfg(any(windows, target_os = "linux"))]
mod ek_chain;

#[cfg(target_os = "linux")]
#[path = "backend/linux/mod.rs"]
mod backend;
#[cfg(target_os = "macos")]
#[path = "backend/macos.rs"]
mod backend;
#[cfg(windows)]
#[path = "backend/windows/mod.rs"]
mod backend;

/// Platform mechanism used to protect the device identity
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackendKind {
    /// TPM 2.0 accessed through the platform transport
    Tpm,
    /// Apple App Attest using a Secure Enclave-bound key
    /// MacOS 27+ only
    AppleAppAttest,
}

/// Protocol used by Core to verify hardware-backed identity
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttestationMethod {
    /// Credential activation followed by identity key certification
    TpmKeyAttestation,
    /// Key attestation issued through Apple services
    AppleAppAttest,
}

/// Client-reported capabilities
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Capabilities {
    /// Backend used on this platform
    pub backend: BackendKind,
    /// Attestation method available from this backend, or None when unsupported.
    pub attestation_method: Option<AttestationMethod>,
    /// Raw and interpreted platform-specific capabilities
    pub details: PlatformCapabilities,
}

/// Backend-specific capability details
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlatformCapabilities {
    /// Capabilities queried from TPM 2.0
    Tpm(TpmCapabilities),
    /// Capabilities reported by Apple platform APIs
    Apple(AppleCapabilities),
}

/// Runtime availability of Apple attestation services
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppleCapabilities {
    /// Runtime App Attest support
    pub app_attest_supported: bool,
}

/// TPM capability snapshot including raw identifiers and checked profiles
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TpmCapabilities {
    /// Reported TPM algorithms and their raw attribute flags
    pub algorithms: Vec<AlgorithmCapability>,
    /// Elliptic curves reported as supported by the TPM
    pub ecc_curves: Vec<EccCurveId>,
    /// Manufacturer, firmware, limits and other fixed TPM properties
    pub fixed_properties: Vec<TpmProperty>,
    /// TPM state properties captured at query time
    pub variable_properties: Vec<TpmProperty>,
    /// Supported commands and their raw attributes
    pub commands: Vec<CommandCapability>,
    /// Hash algorithms and PCR allocation bitmaps
    pub pcr_banks: Vec<PcrBankCapability>,
    /// Profile checks, including profiles not yet checked
    pub profiles: Vec<ProfileSupport>,
}

/// Algorithm and attributes reported by TPM2_GetCapability
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AlgorithmCapability {
    /// Raw TPM_ALG_ID preserves identifiers unknown to this library
    pub id: AlgorithmId,
    /// Raw TPMA_ALGORITHM bitmask
    pub flags: u32,
}

/// TPM algorithm identifier, including values unknown to this library
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AlgorithmId(
    /// Raw 16-bit identifier defined by the TPM specification
    pub u16,
);

/// TPM elliptic curve identifier, including unknown values
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct EccCurveId(
    /// Raw 16-bit identifier defined by the TPM specification
    pub u16,
);

/// Raw property reported by TPM2_GetCapability
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TpmProperty {
    /// Raw TPM_PT property identifier
    pub id: u32,
    /// Property value as returned by the TPM
    pub value: u32,
}

/// Attributes of a command supported by the TPM
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandCapability {
    /// Raw TPMA_CC includes the command index and its attributes
    pub attributes: u32,
}

/// Available platform configuration registers for one hash algorithm
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PcrBankCapability {
    /// Hash algorithm identifying this PCR bank
    pub hash_algorithm: AlgorithmId,
    /// TPMS_PCR_SELECTION bitmap, each set bit identifies an available PCR
    pub selection: Vec<u8>,
}

/// Library-defined combination of key and signature parameters
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProfileId {
    /// ECC NIST P-256 with ECDSA and SHA-256
    #[default]
    EcdsaP256Sha256,
    /// RSA-2048 with RSASSA-PKCS1-v1_5 and SHA-256
    RsaSsa2048Sha256,
}

/// Result of checking a profile, distinct from individual algorithm availability
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SupportStatus {
    /// The profile parameter combination passed the support check
    Supported,
    /// The profile parameter combination was rejected as unsupported
    Unsupported,
    /// No support check has been performed for this profile
    NotChecked,
}

/// Support assessment for one library-defined profile
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileSupport {
    /// Parameter combination being assessed
    pub profile: ProfileId,
    /// Whether support was confirmed, rejected or not checked
    pub support: SupportStatus,
}

/// Caller-owned data needed to reuse an identity across operations and restarts.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Identity {
    Tpm(TpmIdentity),
    AppleAppAttest { key_id: String },
}

/// Describes how to recover the original parent of the TPM key blobs.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum StorageParent {
    /// Marshalled input TPMT_PUBLIC for CreatePrimary in the Owner hierarchy.
    Transient { template: Vec<u8> },
    /// A provisioned object whose Name must still match before loading keys.
    Persistent {
        /// Persistent TPM object handle, independent of the local context.
        handle: u32,
        /// Binary TPM Name without the TPM2B length prefix.
        name: Vec<u8>,
    },
}

/// Caller-owned material for reloading keys on the TPM that created them.
/// Linux keys have empty authorization, so protect the stored blobs from other local users.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TpmIdentity {
    pub ek: TpmEndorsementKey,
    pub storage_parent: StorageParent,
    /// Restricted signing key used to certify the identity key.
    pub ak: TpmKeyBlobs,
    /// Unrestricted signing key that accepts software-computed challenge digests.
    pub identity_key: TpmKeyBlobs,
}

/// Public EK data and the parameters needed to recreate it in the TPM.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TpmEndorsementKey {
    /// Marshalled input TPMT_PUBLIC for CreatePrimary in the Endorsement hierarchy.
    pub template: Vec<u8>,
    /// Marshalled TPMT_PUBLIC returned by the TPM.
    pub public: Vec<u8>,
    /// Available DER certificates starting with the EK certificate, possibly empty or incomplete.
    pub certificate_chain_der: Vec<Vec<u8>>,
}

/// Both blobs are required to reload a key under its original SRK.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TpmKeyBlobs {
    /// Marshalled TPMT_PUBLIC for loading the key.
    pub public: Vec<u8>,
    /// Parent-protected TPM2B_PRIVATE contents without the outer size field.
    pub private: Vec<u8>,
}

/// Public backend data supplied to Core before generating attestation challenges
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AttestationIdentity {
    /// Endorsement and attestation keys for credential activation
    Tpm(TpmAttestationIdentity),
    /// Identifier of the key generated by App Attest
    AppleAppAttest {
        /// App Attest key identifier stored locally by the client
        key_id: String,
    },
}

/// Public TPM keys used by Core to prepare MakeCredential
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TpmAttestationIdentity {
    /// Endorsement key encoded as marshalled TPMT_PUBLIC
    pub ek_public: Vec<u8>,
    /// Available endorsement key certificates, each encoded as DER
    pub ek_certificate_chain_der: Vec<Vec<u8>>,
    /// Attestation key encoded as marshalled TPMT_PUBLIC
    pub ak_public: Vec<u8>,
}

/// Credential activation challenge prepared by Core for a specific EK and AK
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CredentialChallenge {
    /// TPM2B_ID_OBJECT contents from MakeCredential, without the outer size field.
    pub credential_blob: Vec<u8>,
    /// TPM2B_ENCRYPTED_SECRET contents without the outer size field.
    pub encrypted_secret: Vec<u8>,
}

/// Carries Core-encoded challenge data for signing with the identity key.
/// Core verifies expiry and consumes the nonce after successful verification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PossessionChallenge {
    /// Opaque Core-encoded bytes containing nonce, session and operation binding.
    /// The backend binds the proof to these exact bytes without reserializing them.
    pub data: Vec<u8>,
}

/// Backend-specific challenge supplied by Core for identity attestation
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AttestationChallenge {
    /// Credential activation challenge bound to the TPM endorsement and attestation keys
    Tpm(CredentialChallenge),
    /// App Attest uses the request data without an additional credential challenge
    AppleAppAttest,
}

/// Complete input for a stateless identity attestation operation
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttestationRequest {
    /// Opaque Core-encoded bytes containing nonce, session and operation binding.
    /// Their SHA-256 digest becomes TPM qualifyingData or App Attest clientDataHash.
    pub data: Vec<u8>,
    /// Backend-specific input for credential activation on TPM.
    /// Apple App Attest requires only the data field.
    pub challenge: AttestationChallenge,
}

/// Attestation result submitted to Core for verification
#[derive(Clone, PartialEq, Eq)]
pub enum AttestationResponse {
    /// TPM credential activation result and identity key certification
    Tpm {
        /// Recovered Core secret, sensitive until the challenge is verified
        activation_secret: Vec<u8>,
        /// Identity key certification signed by the attestation key
        evidence: TpmEvidence,
    },
    /// Apple-issued evidence for an App Attest key
    AppleAppAttest(AppleEvidence),
}

/// TPM key certification evidence accompanying the credential activation result
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TpmEvidence {
    /// Endorsement key encoded as marshalled TPMT_PUBLIC
    pub ek_public: Vec<u8>,
    /// Available endorsement key certificates, each encoded as DER
    pub ek_certificate_chain_der: Vec<Vec<u8>>,
    /// Attestation key encoded as marshalled TPMT_PUBLIC
    pub ak_public: Vec<u8>,
    /// Certified identity key encoded as marshalled TPMT_PUBLIC
    pub identity_public: Vec<u8>,
    /// Marshalled TPMS_ATTEST produced by TPM2_Certify
    pub attest: Vec<u8>,
    /// Attestation key signature over the marshalled attestation bytes
    pub signature: Signature,
}

/// App Attest evidence to be validated against Apple trust anchors
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppleEvidence {
    /// CBOR attestation object returned by App Attest
    pub attestation_object: Vec<u8>,
}

/// Proof of key possession
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PossessionProof {
    /// Challenge signature verified with the registered public key
    Signature(Signature),
    /// App Attest assertion requiring signature and counter validation
    AppleAssertion(AppleAssertion),
}

/// Signature bytes with an explicit algorithm and encoding contract
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signature {
    /// Scheme and hash determining how signature bytes are interpreted
    pub algorithm: SignatureAlgorithm,
    /// Signature encoded according to the selected algorithm
    pub bytes: Vec<u8>,
}

/// Signature scheme and hash with a defined byte encoding
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignatureAlgorithm {
    /// RSASSA-PKCS1-v1_5 with SHA-256, encoded as raw RSA signature bytes
    RsaSsaSha256,
    /// ECDSA with SHA-256, encoded as ASN.1 DER rather than raw r || s
    EcdsaSha256,
}

/// App Attest assertion for a challenge under a previously attested key
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppleAssertion {
    /// CBOR assertion containing signature and authenticator data, including the counter
    pub assertion_object: Vec<u8>,
}

/// Platform-independent failure of a device identity operation
#[derive(Error, Debug, PartialEq)]
pub enum DeviceIdentityError {
    /// Required hardware or platform service is not available
    #[error("hardware identity backend is unavailable")]
    Unavailable,
    /// The service is temporarily unavailable and the operation may be retried later
    #[error("hardware identity service is temporarily unavailable")]
    TemporarilyUnavailable,
    /// The operation exceeded its time limit
    #[error("hardware identity operation timed out")]
    Timeout,
    /// The service requires a delay before another attempt
    #[error("hardware identity service rate limit exceeded")]
    RateLimited,
    /// The caller lacks permission to access the backend
    #[error("permission to access hardware identity was denied")]
    PermissionDenied,
    /// The requested operation or parameters are not supported
    #[error("hardware identity operation is not supported")]
    Unsupported,
    /// The referenced identity can no longer be used
    #[error("hardware identity is no longer available")]
    IdentityLost,
    /// The received challenge is malformed or incompatible with the identity
    #[error("hardware identity challenge is invalid")]
    InvalidChallenge,
    /// Backend failure not represented by a more specific variant
    #[error("hardware identity backend failed")]
    BackendFailure,
}

/// Queries platform capabilities and checks support for the library's key profiles.
/// Inventory failures are returned as errors.
pub async fn capabilities() -> Result<Capabilities, DeviceIdentityError> {
    backend::capabilities().await
}

/// Creates a hardware-backed identity for attestation and possession proofs.
/// TPM signing keys use ECDSA NIST P-256 with SHA-256. Apple uses an App Attest key.
///
/// TPM backends must generate a non-restricted signing key with fixedTPM,
/// fixedParent and sensitiveDataOrigin set, plus an AK for key certification.
/// Apple backends must generate an App Attest key bound to the Secure Enclave.
///
/// Returns all client-owned data needed for later attestation and possession proofs.
/// The caller must retain the complete identity. Unsupported profiles return Unsupported.
pub async fn create_identity() -> Result<Identity, DeviceIdentityError> {
    backend::create_identity().await
}

/// Returns the supplied identity's public attestation data for enrollment with Core.
pub async fn attestation_identity(
    identity: &Identity,
) -> Result<AttestationIdentity, DeviceIdentityError> {
    backend::attestation_identity(identity).await
}

/// Processes the backend challenge and generates evidence bound to the exact Core-encoded data.
/// TPM returns the activation secret and certification, while Apple returns App Attest evidence.
pub async fn attest_identity(
    identity: &Identity,
    request: &AttestationRequest,
) -> Result<AttestationResponse, DeviceIdentityError> {
    backend::attest_identity(identity, request).await
}

/// Produces a proof bound to Core's challenge using the supplied identity data.
/// Core must verify it against the previously attested key.
pub async fn prove_possession(
    identity: &Identity,
    challenge: &PossessionChallenge,
) -> Result<PossessionProof, DeviceIdentityError> {
    backend::prove_possession(identity, challenge).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_capabilities_preserve_unknown_algorithm_ids_and_flags() {
        let capabilities = TpmCapabilities {
            algorithms: vec![AlgorithmCapability {
                id: AlgorithmId(0xffff),
                flags: 0x8000_0000,
            }],
            ..Default::default()
        };

        assert_eq!(capabilities.algorithms[0].id, AlgorithmId(0xffff));
        assert_eq!(capabilities.algorithms[0].flags, 0x8000_0000);
        assert!(capabilities.profiles.is_empty());
    }
}
