//! Coordinates device identity RPCs in the daemon.
//!
//! A TPM has limited slots for sessions and loaded objects. Identity creation
//! and proof operations share a lock so concurrent RPCs do not compete for those slots.
//! Cancelling an RPC does not stop TPM work that is already running, so the task
//! performing the operation owns the lock until that work finishes.

#[cfg(any(target_os = "linux", windows))]
use std::{future::Future, sync::Arc};

use defguard_client_proto::defguard::{
    client::v1::{
        AttestDeviceIdentityRequest, CreateDeviceIdentityResponse,
        ProveDeviceIdentityPossessionRequest,
    },
    enterprise::attestation::v2::{AttestationChallengeSolution, Signature},
};
#[cfg(any(target_os = "linux", windows))]
use tokio::sync::Mutex;
use tonic::Status;

#[cfg(any(target_os = "linux", windows))]
mod tpm;

/// Serializes local TPM operations without retaining identity material between RPCs.
#[derive(Default)]
pub(crate) struct DeviceIdentityService {
    #[cfg(any(target_os = "linux", windows))]
    operation: Arc<Mutex<()>>,
}

impl DeviceIdentityService {
    #[cfg(any(target_os = "linux", windows))]
    pub(crate) async fn create(&self) -> Result<CreateDeviceIdentityResponse, Status> {
        self.run(tpm::create()).await
    }

    #[cfg(any(target_os = "linux", windows))]
    pub(crate) async fn attest(
        &self,
        request: AttestDeviceIdentityRequest,
    ) -> Result<AttestationChallengeSolution, Status> {
        // Reject incomplete IPC requests before taking the TPM operation lock.
        let request = tpm::prepare(request)?;
        self.run(tpm::attest(request)).await
    }

    #[cfg(any(target_os = "linux", windows))]
    pub(crate) async fn prove_possession(
        &self,
        request: ProveDeviceIdentityPossessionRequest,
    ) -> Result<Signature, Status> {
        // Reject incomplete requests before acquiring the lock shared with enrollment.
        let (identity, challenge) = tpm::prepare_possession(request)?;
        self.run(tpm::prove_possession(identity, challenge)).await
    }

    #[cfg(not(any(target_os = "linux", windows)))]
    pub(crate) async fn prove_possession(
        &self,
        _request: ProveDeviceIdentityPossessionRequest,
    ) -> Result<Signature, Status> {
        Err(Status::unimplemented(
            "TPM possession is only supported on Linux and Windows",
        ))
    }

    #[cfg(any(target_os = "linux", windows))]
    async fn run<T, F>(&self, operation: F) -> Result<T, Status>
    where
        T: Send + 'static,
        F: Future<Output = Result<T, Status>> + Send + 'static,
    {
        let guard = Arc::clone(&self.operation).lock_owned().await;
        // Cancelling an RPC does not stop spawn_blocking, so its task must retain the TPM lock.
        tokio::spawn(async move {
            let _operation = guard;
            operation.await
        })
        .await
        .map_err(|_| Status::internal("Device identity operation task failed"))?
    }

    #[cfg(not(any(target_os = "linux", windows)))]
    pub(crate) async fn create(&self) -> Result<CreateDeviceIdentityResponse, Status> {
        Err(Status::unimplemented(
            "Device identity is only supported on Linux and Windows",
        ))
    }

    #[cfg(not(any(target_os = "linux", windows)))]
    pub(crate) async fn attest(
        &self,
        _request: AttestDeviceIdentityRequest,
    ) -> Result<AttestationChallengeSolution, Status> {
        Err(Status::unimplemented(
            "Device identity is only supported on Linux and Windows",
        ))
    }
}
