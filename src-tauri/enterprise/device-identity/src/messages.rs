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
