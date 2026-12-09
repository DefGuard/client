use tonic::{Code, Status};

use super::failure_for;

#[test]
fn only_transient_service_errors_are_retryable() {
    for code in [Code::Unavailable, Code::Internal, Code::Unknown] {
        assert!(failure_for(&Status::new(code, "x")).retryable, "{code:?}");
    }
    for code in [
        Code::FailedPrecondition,
        Code::NotFound,
        Code::PermissionDenied,
        Code::Cancelled,
    ] {
        assert!(!failure_for(&Status::new(code, "x")).retryable, "{code:?}");
    }
    assert_eq!(
        failure_for(&Status::unavailable("download failed: timeout")).message,
        "download failed: timeout"
    );
}
