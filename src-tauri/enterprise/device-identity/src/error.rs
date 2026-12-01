use thiserror::Error;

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
