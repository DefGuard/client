//! Client side of the Windows self-update: tracks the service's progress for the UI, and hands
//! over to the standalone update window when the installer is about to run.

use std::sync::{
    atomic::{AtomicBool, Ordering},
    Mutex, MutexGuard, PoisonError,
};

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};
use tokio_util::sync::CancellationToken;

use crate::{error::Error, events::EventKey};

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
    },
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
        if let Err(message) = result {
            error!("Update failed: {message}");
            set_state(&app, UpdateState::Failed { message });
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

pub async fn capability() -> UpdateCapability {
    platform::capability().await
}

/// Removes update window copies left behind by earlier updates.
pub fn clean_up() {
    platform::clean_up();
}

#[cfg(windows)]
mod platform {
    use std::{
        env, fs, io,
        os::windows::process::CommandExt,
        path::{Path, PathBuf},
        process::Command,
    };

    use defguard_client_common::{UPDATE_WINDOW_ARG, VERSION};
    use defguard_client_core::{
        connection::daemon_client::DAEMON_CLIENT,
        proto::client::v1::{UpdateProgress, UpdateStage},
    };
    use tauri::AppHandle;

    use super::{set_state, UpdateCapability, UpdateResult, UpdateState};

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

    pub(super) async fn run(app: &AppHandle) -> Result<(), String> {
        let mut stream = DAEMON_CLIENT
            .clone()
            .start_update(())
            .await
            .map_err(|status| status.message().to_owned())?
            .into_inner();
        while let Some(progress) = stream
            .message()
            .await
            .map_err(|status| status.message().to_owned())?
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
        Err("The Defguard service stopped the update unexpectedly.".into())
    }

    fn window_dir() -> PathBuf {
        env::temp_dir().join(WINDOW_DIR)
    }

    /// Runs a copy of this executable, since the installer replaces the original.
    fn spawn_update_window(version: &str) -> io::Result<()> {
        let exe = env::current_exe()?;
        let dir = window_dir();
        fs::create_dir_all(&dir)?;
        let copy = dir.join(format!("defguard-update-window-{}.exe", std::process::id()));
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

    pub(super) async fn capability() -> UpdateCapability {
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

    /// The installed client, for an update window whose service never came back.
    pub(crate) fn launch_client(exe: &Path) {
        if let Err(err) = Command::new(exe)
            .arg(defguard_client_common::UPDATED_ARG)
            .spawn()
        {
            error!("Failed to start {}: {err}", exe.display());
        }
    }
}

#[cfg(not(windows))]
mod platform {
    use tauri::AppHandle;

    use super::{UpdateCapability, UpdateResult};

    pub(super) async fn run(_app: &AppHandle) -> Result<(), String> {
        Err("Automatic updates are only supported on Windows".into())
    }

    pub(super) fn clean_up() {}

    pub(super) async fn last_result() -> UpdateResult {
        UpdateResult {
            version: String::new(),
            succeeded: false,
            message: "Automatic updates are only supported on Windows".into(),
        }
    }

    pub(super) async fn capability() -> UpdateCapability {
        UpdateCapability {
            supported: false,
            disabled_by_policy: false,
        }
    }
}

#[cfg(windows)]
pub(crate) use platform::launch_client;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_active_stages_count_as_running() {
        assert!(!UpdateState::Idle.is_running());
        assert!(!UpdateState::Failed {
            message: String::new()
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
}
