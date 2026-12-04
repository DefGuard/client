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
