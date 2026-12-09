//! Client side of the self-update: tracks progress for the UI. On Windows the service installs the
//! update and this hands over to the standalone update window, the macOS DMG build updates itself.

use std::{
    io,
    path::Path,
    process::Command,
    sync::{
        atomic::{AtomicBool, Ordering},
        Mutex, MutexGuard, PoisonError,
    },
};

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_notification::NotificationExt;
use tokio_util::sync::CancellationToken;

use crate::{error::Error, events::EventKey, window_manager::FULL_VIEW_WINDOW_ID};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(tag = "stage", rename_all = "snake_case")]
pub enum UpdateState {
    #[default]
    Idle,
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
    Failed {
        message: String,
        retryable: bool,
    },
}

#[derive(Debug)]
pub struct UpdateFailure {
    pub message: String,
    pub retryable: bool,
}

impl UpdateState {
    #[must_use]
    pub fn is_running(&self) -> bool {
        !matches!(self, Self::Idle | Self::Failed { .. })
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
    if let Err(err) = app.emit(EventKey::UpdateStateChanged.into(), &state) {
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

/// Starts the update in the background, its progress arrives as `UpdateStateChanged` events.
pub fn start(app: &AppHandle) -> Result<(), Error> {
    let updater = app.state::<Updater>();
    let token = {
        let mut state = lock(&updater.state);
        if state.is_running() {
            return Err(Error::CommandError(
                "An update is already in progress".into(),
            ));
        }
        *state = UpdateState::Checking;
        let token = CancellationToken::new();
        *lock(&updater.cancel) = Some(token.clone());
        token
    };
    set_state(app, UpdateState::Checking);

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
        if let Err(UpdateFailure { message, retryable }) = result {
            error!("Update failed: {message}");
            notify_failure(&app, &message);
            set_state(&app, UpdateState::Failed { message, retryable });
        }
    });
    Ok(())
}

/// The update's outcome, once, for a client relaunched by the service after an update.
pub async fn take_result(app: &AppHandle) -> Option<UpdateResult> {
    if !app.state::<Updater>().take_launched_after_update() {
        return None;
    }
    Some(platform::last_result().await)
}

pub async fn capability(app: &AppHandle) -> UpdateCapability {
    platform::capability(app).await
}

/// Removes update window copies left behind by earlier updates.
pub fn clean_up() {
    platform::clean_up();
}

#[cfg(windows)]
mod platform {
    use std::{env, fs, io, os::windows::process::CommandExt, path::PathBuf, process::Command};

    use defguard_client_common::{UPDATE_WINDOW_ARG, UPDATE_WINDOW_EXE_PREFIX, VERSION};
    use defguard_client_core::{
        connection::daemon_client::DAEMON_CLIENT,
        proto::client::v1::{UpdateProgress, UpdateStage},
    };
    use tauri::AppHandle;
    use tonic::{Code, Status};

    use super::{set_state, UpdateCapability, UpdateFailure, UpdateResult, UpdateState};

    const WINDOW_DIR: &str = "defguard-update";
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;

    fn state_for(progress: &UpdateProgress) -> UpdateState {
        let version = progress.version.clone();
        match progress.stage() {
            UpdateStage::Checking => UpdateState::Checking,
            UpdateStage::Downloading => UpdateState::Downloading {
                version,
                downloaded: progress.downloaded_bytes,
                total: progress.total_bytes,
            },
            UpdateStage::Verifying => UpdateState::Verifying { version },
            UpdateStage::Installing => UpdateState::Installing { version },
        }
    }

    /// Policy, version, signature and missing installer errors fail the same way on every try.
    pub(super) fn failure_for(status: &Status) -> UpdateFailure {
        UpdateFailure {
            message: status.message().to_owned(),
            retryable: matches!(
                status.code(),
                Code::Unavailable
                    | Code::Internal
                    | Code::Unknown
                    | Code::DeadlineExceeded
                    | Code::Aborted
            ),
        }
    }

    pub(super) async fn run(app: &AppHandle) -> Result<(), UpdateFailure> {
        let mut stream = DAEMON_CLIENT
            .clone()
            .start_update(())
            .await
            .map_err(|status| failure_for(&status))?
            .into_inner();
        while let Some(progress) = stream
            .message()
            .await
            .map_err(|status| failure_for(&status))?
        {
            let state = state_for(&progress);
            set_state(app, state.clone());
            if let UpdateState::Installing { version } = state {
                info!("The service is installing version {version}, quitting the application.");
                if let Err(err) = spawn_update_window(&version) {
                    warn!("Failed to open the update window: {err}");
                }
                // The service starts the installer once this process is gone.
                app.exit(0);
                return Ok(());
            }
        }
        Err(UpdateFailure {
            message: "The Defguard service stopped the update unexpectedly.".into(),
            retryable: true,
        })
    }

    fn window_dir() -> PathBuf {
        env::temp_dir().join(WINDOW_DIR)
    }

    /// Runs a copy of this executable, since the installer replaces the original.
    fn spawn_update_window(version: &str) -> io::Result<()> {
        let exe = env::current_exe()?;
        let dir = window_dir();
        fs::create_dir_all(&dir)?;
        let copy = dir.join(format!(
            "{UPDATE_WINDOW_EXE_PREFIX}{}.exe",
            std::process::id()
        ));
        fs::copy(&exe, &copy)?;
        Command::new(&copy)
            .arg(UPDATE_WINDOW_ARG)
            .arg(version)
            .arg(&exe)
            .current_dir(&dir)
            .creation_flags(CREATE_NEW_PROCESS_GROUP)
            .spawn()?;
        Ok(())
    }

    pub(super) fn clean_up() {
        let Ok(entries) = fs::read_dir(window_dir()) else {
            return;
        };
        for entry in entries.flatten() {
            // Fails for a window that is still open, which is fine.
            let _ = fs::remove_file(entry.path());
        }
    }

    pub(super) async fn last_result() -> UpdateResult {
        let unknown = |message: String| UpdateResult {
            version: String::new(),
            succeeded: false,
            message,
        };
        match DAEMON_CLIENT.clone().get_update_status(()).await {
            Ok(response) => match response.into_inner().last_outcome {
                Some(outcome) => UpdateResult {
                    version: outcome.version,
                    succeeded: outcome.succeeded,
                    message: outcome.message,
                },
                None => unknown("The update result is unknown.".into()),
            },
            Err(status) => {
                error!("Failed to read the update result: {status}");
                unknown(format!(
                    "Couldn't reach the Defguard service to confirm the update to {VERSION}."
                ))
            }
        }
    }

    pub(super) async fn capability(_app: &AppHandle) -> UpdateCapability {
        match DAEMON_CLIENT.clone().get_update_status(()).await {
            Ok(response) => UpdateCapability {
                supported: true,
                disabled_by_policy: response.into_inner().disabled_by_policy,
            },
            Err(status) => {
                warn!("Failed to read update capability: {status}");
                UpdateCapability {
                    supported: false,
                    disabled_by_policy: false,
                }
            }
        }
    }
}

#[cfg(all(target_os = "macos", feature = "macos_installer"))]
mod platform {
    use std::time::{Duration, Instant};

    use tauri::AppHandle;

    use super::{set_state, UpdateCapability, UpdateFailure, UpdateResult, UpdateState};
    use crate::self_update;

    const PROGRESS_INTERVAL: Duration = Duration::from_millis(200);

    pub(super) async fn run(app: &AppHandle) -> Result<(), UpdateFailure> {
        let capability = capability(app).await;
        if !capability.supported || capability.disabled_by_policy {
            return Err(UpdateFailure {
                message: if capability.disabled_by_policy {
                    "Automatic updates are disabled by your administrator".into()
                } else {
                    "Automatic updates are unavailable in this build".into()
                },
                retryable: false,
            });
        }
        let mut last_report: Option<Instant> = None;
        let version = self_update::install(
            app,
            |version, downloaded, total| {
                if last_report.is_some_and(|at| at.elapsed() < PROGRESS_INTERVAL) {
                    return;
                }
                last_report = Some(Instant::now());
                set_state(
                    app,
                    UpdateState::Downloading {
                        version: version.to_owned(),
                        downloaded,
                        total,
                    },
                );
            },
            |version| {
                set_state(
                    app,
                    UpdateState::Installing {
                        version: version.to_owned(),
                    },
                );
            },
        )
        .await
        .map_err(|err| UpdateFailure {
            message: err.to_string(),
            retryable: true,
        })?;
        info!("Installed version {version}, restarting the application.");
        app.restart();
    }

    pub(super) fn clean_up() {}

    pub(super) async fn last_result() -> UpdateResult {
        UpdateResult {
            version: String::new(),
            succeeded: false,
            message: "The update result is unknown.".into(),
        }
    }

    pub(super) async fn capability(app: &AppHandle) -> UpdateCapability {
        UpdateCapability {
            supported: self_update::has_pubkey(app),
            disabled_by_policy: self_update::disabled_by_policy(),
        }
    }
}

#[cfg(not(any(windows, all(target_os = "macos", feature = "macos_installer"))))]
mod platform {
    use tauri::AppHandle;

    use super::{UpdateCapability, UpdateFailure, UpdateResult};

    pub(super) async fn run(_app: &AppHandle) -> Result<(), UpdateFailure> {
        Err(UpdateFailure {
            message: "Automatic updates are not supported in this build".into(),
            retryable: false,
        })
    }

    pub(super) fn clean_up() {}

    pub(super) async fn last_result() -> UpdateResult {
        UpdateResult {
            version: String::new(),
            succeeded: false,
            message: "Automatic updates are not supported in this build".into(),
        }
    }

    pub(super) async fn capability(_app: &AppHandle) -> UpdateCapability {
        UpdateCapability {
            supported: false,
            disabled_by_policy: false,
        }
    }
}

/// Starts the installed client from the update window, which owns the relaunch after a failed
/// update.
pub(crate) fn launch_client(exe: &Path) -> io::Result<()> {
    Command::new(exe)
        .arg(defguard_client_common::UPDATED_ARG)
        .spawn()
        .map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_active_stages_count_as_running() {
        assert!(!UpdateState::Idle.is_running());
        assert!(!UpdateState::Failed {
            message: String::new(),
            retryable: true,
        }
        .is_running());
        assert!(UpdateState::Checking.is_running());
        assert!(UpdateState::Installing {
            version: "2.4.0".into()
        }
        .is_running());
    }

    #[test]
    fn launched_after_update_is_taken_once() {
        let updater = Updater::new(true);
        assert!(updater.take_launched_after_update());
        assert!(!updater.take_launched_after_update());
    }

    #[test]
    fn serializes_states_with_a_stage_tag() {
        let json = serde_json::to_value(UpdateState::Downloading {
            version: "2.4.0".into(),
            downloaded: 10,
            total: Some(100),
        })
        .unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "stage": "downloading",
                "version": "2.4.0",
                "downloaded": 10,
                "total": 100,
            })
        );
    }

    #[test]
    fn serializes_failure_with_retryable_flag() {
        let json = serde_json::to_value(UpdateState::Failed {
            message: "download failed".into(),
            retryable: true,
        })
        .unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "stage": "failed",
                "message": "download failed",
                "retryable": true,
            })
        );
    }

    #[cfg(windows)]
    #[test]
    fn only_transient_service_errors_are_retryable() {
        use tonic::{Code, Status};

        for code in [Code::Unavailable, Code::Internal, Code::Unknown] {
            assert!(
                platform::failure_for(&Status::new(code, "x")).retryable,
                "{code:?}"
            );
        }
        for code in [
            Code::FailedPrecondition,
            Code::NotFound,
            Code::PermissionDenied,
            Code::Cancelled,
        ] {
            assert!(
                !platform::failure_for(&Status::new(code, "x")).retryable,
                "{code:?}"
            );
        }
        assert_eq!(
            platform::failure_for(&Status::unavailable("download failed: timeout")).message,
            "download failed: timeout"
        );
    }
}
