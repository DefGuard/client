//! Self-update shared by every platform: the state the UI follows and the start and cancel flow.
//! Each platform installs the update and reports its outcome its own way, see the submodules.

use std::sync::{
    atomic::{AtomicBool, Ordering},
    Mutex, MutexGuard, PoisonError,
};

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_notification::NotificationExt;
use tokio_util::sync::CancellationToken;

use crate::{error::Error, events::EventKey, window_manager::FULL_VIEW_WINDOW_ID};

#[cfg(all(target_os = "macos", feature = "macos_installer"))]
pub mod macos;
#[cfg(not(any(windows, all(target_os = "macos", feature = "macos_installer"))))]
mod unsupported;
#[cfg(windows)]
pub mod windows;

#[cfg(all(target_os = "macos", feature = "macos_installer"))]
use self::macos as platform;
#[cfg(not(any(windows, all(target_os = "macos", feature = "macos_installer"))))]
use self::unsupported as platform;
#[cfg(windows)]
use self::windows as platform;

#[cfg(test)]
mod tests;

/// `phase` lets the UI tell a running update apart without listing its stages.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(tag = "phase", rename_all = "snake_case")]
pub enum UpdateState {
    #[default]
    Idle,
    Active(ActiveStage),
    Failed {
        /// The requested release, so this failure doesn't block a newer one.
        version: String,
        message: String,
        retryable: bool,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "stage", rename_all = "snake_case")]
pub enum ActiveStage {
    Checking,
    Downloading {
        version: String,
        downloaded: u64,
        total: Option<u64>,
    },
    Verifying {
        version: String,
    },
    Installing {
        version: String,
    },
}

#[derive(Debug)]
pub struct UpdateFailure {
    pub message: String,
    pub retryable: bool,
    /// The release the platform picked, `None` if it failed before picking one.
    pub version: Option<String>,
}

#[cfg(any(windows, all(target_os = "macos", feature = "macos_installer")))]
impl UpdateFailure {
    #[must_use]
    fn for_release(mut self, version: Option<&str>) -> Self {
        if self.version.is_none() {
            self.version = version.map(str::to_owned);
        }
        self
    }
}

impl UpdateState {
    #[must_use]
    pub fn is_running(&self) -> bool {
        matches!(self, Self::Active(_))
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct UpdateCapability {
    pub supported: bool,
    pub disabled_by_policy: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct UpdateResult {
    pub version: String,
    pub succeeded: bool,
    pub message: String,
}

#[derive(Default)]
pub struct Updater {
    state: Mutex<UpdateState>,
    cancel: Mutex<Option<CancellationToken>>,
    launched_after_update: AtomicBool,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Updater {
    #[must_use]
    pub fn new(launched_after_update: bool) -> Self {
        Self {
            launched_after_update: AtomicBool::new(launched_after_update),
            ..Self::default()
        }
    }

    #[must_use]
    pub fn state(&self) -> UpdateState {
        lock(&self.state).clone()
    }

    pub fn mark_launched_after_update(&self) {
        self.launched_after_update.store(true, Ordering::SeqCst);
    }

    fn take_launched_after_update(&self) -> bool {
        self.launched_after_update.swap(false, Ordering::SeqCst)
    }

    pub fn cancel(&self) {
        if let Some(token) = lock(&self.cancel).take() {
            info!("Cancelling the update");
            token.cancel();
        }
    }
}

fn set_state(app: &AppHandle, state: UpdateState) {
    *lock(&app.state::<Updater>().state) = state.clone();
    emit_state(app, &state);
}

#[cfg(any(windows, all(target_os = "macos", feature = "macos_installer")))]
fn set_stage(app: &AppHandle, stage: ActiveStage) {
    set_state(app, UpdateState::Active(stage));
}

fn emit_state(app: &AppHandle, state: &UpdateState) {
    if let Err(err) = app.emit(EventKey::UpdateStateChanged.into(), state) {
        error!("Failed to emit the update state: {err}");
    }
}

/// The full view shows its own snackbar, so this only covers a user who isn't looking at it.
fn notify_failure(app: &AppHandle, message: &str) {
    let in_view = app
        .get_webview_window(FULL_VIEW_WINDOW_ID)
        .is_some_and(|window| {
            window.is_visible().unwrap_or(false) && window.is_focused().unwrap_or(false)
        });
    if in_view {
        return;
    }
    if let Err(err) = app
        .notification()
        .builder()
        .title("Defguard update failed")
        .body(message)
        .show()
    {
        warn!("Update failure notification not shown. Reason: {err}");
    }
}

/// Progress arrives as `UpdateStateChanged` events.
pub fn start(app: &AppHandle, version: String) -> Result<(), Error> {
    let updater = app.state::<Updater>();
    let token = {
        let mut state = lock(&updater.state);
        if state.is_running() {
            return Err(Error::CommandError(
                "An update is already in progress".into(),
            ));
        }
        *state = UpdateState::Active(ActiveStage::Checking);
        let token = CancellationToken::new();
        *lock(&updater.cancel) = Some(token.clone());
        token
    };
    emit_state(app, &UpdateState::Active(ActiveStage::Checking));

    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let result = tokio::select! {
            result = platform::run(&app) => result,
            () = token.cancelled() => {
                set_state(&app, UpdateState::Idle);
                return;
            }
        };
        *lock(&app.state::<Updater>().cancel) = None;
        if let Err(UpdateFailure {
            message,
            retryable,
            version: picked,
        }) = result
        {
            error!("Update failed: {message}");
            notify_failure(&app, &message);
            set_state(
                &app,
                UpdateState::Failed {
                    // the shown release only stands in when none was picked
                    version: picked.unwrap_or(version),
                    message,
                    retryable,
                },
            );
        }
    });
    Ok(())
}

/// The outcome of the update this client was relaunched after, reported once.
pub async fn take_result(app: &AppHandle) -> Option<UpdateResult> {
    if !app.state::<Updater>().take_launched_after_update() {
        return None;
    }
    platform::last_result().await
}

pub async fn capability(app: &AppHandle) -> UpdateCapability {
    platform::capability(app).await
}
