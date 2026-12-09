//! The caller owns and persists identity data.
//! Backends must run blocking platform calls outside async executor threads.

#[cfg(any(windows, target_os = "linux"))]
mod ek_chain;

#[cfg(target_os = "linux")]
#[path = "backend/linux/mod.rs"]
mod backend;
#[cfg(target_os = "macos")]
#[path = "backend/macos/mod.rs"]
mod backend;
#[cfg(windows)]
#[path = "backend/windows/mod.rs"]
mod backend;

mod capabilities;
mod error;
mod identity;
mod messages;

pub use capabilities::*;
pub use error::DeviceIdentityError;
pub use identity::*;
pub use messages::*;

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
