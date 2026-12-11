//! Builds without an in-place installer, the UI links to the release download instead.

use tauri::AppHandle;

use super::{UpdateCapability, UpdateFailure, UpdateResult};

pub(super) async fn run(_app: &AppHandle) -> Result<(), UpdateFailure> {
    Err(UpdateFailure {
        message: "Automatic updates are not supported in this build".into(),
        retryable: false,
        version: None,
    })
}

pub(super) async fn last_result() -> Option<UpdateResult> {
    None
}

pub(super) async fn capability(_app: &AppHandle) -> UpdateCapability {
    UpdateCapability {
        supported: false,
        disabled_by_policy: false,
    }
}
