use defguard_client_proto::defguard::{
    client::v1::{
        desktop_daemon_service_client::DesktopDaemonServiceClient, AttestDeviceIdentityRequest,
        CreateDeviceIdentityResponse, DeviceIdentityMaterial,
    },
    enterprise::attestation::v2::{
        attestation_challenge_solution, attestation_identity, AttestationChallenge,
        AttestationChallengeSolution, AttestationIdentity, IdentityErrorCode,
    },
};
use tonic::{transport::Channel, Code, Status};

#[cfg(target_os = "macos")]
use crate::app_attest;

pub enum IdentityBackend {
    /// TPM access needs the service's privileges.
    Daemon(DesktopDaemonServiceClient<Channel>),
    /// App Attest keys are bound to the app bundle.
    #[cfg(target_os = "macos")]
    AppAttest,
}

impl From<DesktopDaemonServiceClient<Channel>> for IdentityBackend {
    fn from(daemon: DesktopDaemonServiceClient<Channel>) -> Self {
        Self::Daemon(daemon)
    }
}

impl IdentityBackend {
    pub(crate) async fn create(
        &mut self,
    ) -> Result<CreateDeviceIdentityResponse, IdentityErrorCode> {
        match self {
            Self::Daemon(daemon) => daemon
                .create_device_identity(())
                .await
                .map(tonic::Response::into_inner)
                .map_err(|status| status_code(&status)),
            #[cfg(target_os = "macos")]
            Self::AppAttest => app_attest::create().await,
        }
    }

    pub(crate) async fn attest(
        &mut self,
        material: &DeviceIdentityMaterial,
        challenge: AttestationChallenge,
    ) -> Result<AttestationChallengeSolution, IdentityErrorCode> {
        match self {
            Self::Daemon(daemon) => daemon
                .attest_device_identity(AttestDeviceIdentityRequest {
                    identity: Some(material.clone()),
                    challenge: Some(challenge),
                })
                .await
                .map(tonic::Response::into_inner)
                .map_err(|status| status_code(&status)),
            #[cfg(target_os = "macos")]
            Self::AppAttest => Ok(app_attest::attest(material, challenge).await),
        }
    }

    pub(crate) fn accepts_public(&self, public: &AttestationIdentity) -> bool {
        match (self, &public.backend) {
            (Self::Daemon(_), Some(attestation_identity::Backend::Tpm(tpm))) => {
                !tpm.ek_public.is_empty() && !tpm.ak_public.is_empty()
            }
            #[cfg(target_os = "macos")]
            (Self::AppAttest, Some(attestation_identity::Backend::AppleAppAttest(apple))) => {
                !apple.key_id.is_empty()
            }
            _ => false,
        }
    }

    pub(crate) fn is_evidence(&self, result: &attestation_challenge_solution::Result) -> bool {
        match self {
            Self::Daemon(_) => matches!(result, attestation_challenge_solution::Result::Tpm(_)),
            #[cfg(target_os = "macos")]
            Self::AppAttest => matches!(
                result,
                attestation_challenge_solution::Result::AppleAppAttest(_)
            ),
        }
    }
}

// The daemon maps backend errors with `creation_error` in daemon/src/device_identity/linux.rs,
// so keep this inverse in sync with it.
pub(crate) fn status_code(status: &Status) -> IdentityErrorCode {
    match status.code() {
        Code::Unavailable => IdentityErrorCode::TemporarilyUnavailable,
        Code::DeadlineExceeded => IdentityErrorCode::Timeout,
        Code::ResourceExhausted => IdentityErrorCode::RateLimited,
        Code::PermissionDenied => IdentityErrorCode::PermissionDenied,
        Code::Unimplemented => IdentityErrorCode::Unsupported,
        Code::FailedPrecondition => IdentityErrorCode::IdentityLost,
        Code::InvalidArgument => IdentityErrorCode::InvalidChallenge,
        _ => IdentityErrorCode::BackendFailure,
    }
}
