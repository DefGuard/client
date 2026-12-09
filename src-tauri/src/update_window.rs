//! The standalone "update in progress" window, run from a copy of the client while the installer
//! replaces the original. It has no database, tray or single-instance lock. It closes once the
//! update succeeds, and after a failure it stays open so the user restarts the client from it.

use std::{
    path::PathBuf,
    sync::atomic::{AtomicBool, Ordering},
};

use defguard_client_core::proto::client::v1::UpdateOutcome;
use serde::Serialize;
use tauri::{AppHandle, Builder, Emitter, Manager, State, WebviewUrl, WebviewWindowBuilder};

use crate::{error::Error, events::EventKey};

pub const UPDATE_WINDOW_ID: &str = "update-progress";
const WINDOW_WIDTH: f64 = 400.0;
const WINDOW_HEIGHT: f64 = 360.0;
#[cfg(windows)]
const POLL_INTERVAL: std::time::Duration = std::time::Duration::from_secs(2);
/// Covers a service that never came back.
#[cfg(windows)]
const GIVE_UP_AFTER: std::time::Duration = std::time::Duration::from_secs(10 * 60);

/// Mirrors `UpdateWindowState` in new-ui/src/shared/rust-api/types.ts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateWindowState {
    InProgress,
    Failed,
}

struct UpdateWindow {
    client_exe: PathBuf,
    failed: AtomicBool,
}

impl UpdateWindow {
    fn state(&self) -> UpdateWindowState {
        if self.failed.load(Ordering::SeqCst) {
            UpdateWindowState::Failed
        } else {
            UpdateWindowState::InProgress
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Verdict {
    Succeeded,
    Failed,
}

/// The service clears the outcome when an update starts, so any outcome belongs to this one.
/// A failure doesn't wait for `finished`, the service leaves the client's relaunch to this window.
fn verdict(outcome: Option<&UpdateOutcome>, version: &str) -> Option<Verdict> {
    let outcome = outcome?;
    if !outcome.succeeded {
        return Some(Verdict::Failed);
    }
    (outcome.finished && outcome.version == version).then_some(Verdict::Succeeded)
}

fn update_window_ui_url() -> WebviewUrl {
    if cfg!(any(defguard_client_dev)) {
        WebviewUrl::External("http://localhost:5072/update-progress/".parse().unwrap())
    } else {
        WebviewUrl::App("update-progress/".into())
    }
}

/// Shows the window until the update to `version` finishes. `client_exe` is the installed client.
pub fn run(version: String, client_exe: PathBuf) {
    Builder::default()
        .plugin(
            tauri_plugin_log::Builder::new()
                .level(log::LevelFilter::Info)
                .target(tauri_plugin_log::Target::new(
                    tauri_plugin_log::TargetKind::LogDir {
                        file_name: Some("defguard-update-window".into()),
                    },
                ))
                .build(),
        )
        .manage(UpdateWindow {
            client_exe,
            failed: AtomicBool::new(false),
        })
        .invoke_handler(tauri::generate_handler![
            get_update_window_state,
            restart_from_update_window
        ])
        .setup(move |app| {
            let mut window =
                WebviewWindowBuilder::new(app, UPDATE_WINDOW_ID, update_window_ui_url())
                    .title("Defguard")
                    .inner_size(WINDOW_WIDTH, WINDOW_HEIGHT)
                    .resizable(false)
                    .maximizable(false)
                    .minimizable(false)
                    .decorations(false)
                    .always_on_top(true)
                    .center();
            // Kept apart from the client's own profile, which the relaunched client needs.
            if let Ok(dir) = app.path().app_local_data_dir() {
                window = window.data_directory(dir.join("update-window"));
            }
            window.build()?;
            info!("Showing the update window for version {version}");

            let handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                match wait_for_update(&version).await {
                    Verdict::Succeeded => handle.exit(0),
                    Verdict::Failed => show_failure(&handle),
                }
            });
            Ok(())
        })
        .build(crate::gui::tauri_context())
        .expect("Failed to build the update window")
        .run(|_, _| {});
}

fn show_failure(app: &AppHandle) {
    app.state::<UpdateWindow>()
        .failed
        .store(true, Ordering::SeqCst);
    if let Err(err) = app.emit(
        EventKey::UpdateWindowStateChanged.into(),
        UpdateWindowState::Failed,
    ) {
        error!("Failed to emit the update window state: {err}");
    }
}

#[tauri::command]
fn get_update_window_state(window: State<'_, UpdateWindow>) -> UpdateWindowState {
    window.state()
}

#[tauri::command]
fn restart_from_update_window(
    app: AppHandle,
    window: State<'_, UpdateWindow>,
) -> Result<(), Error> {
    info!(
        "Restarting {} from the update window",
        window.client_exe.display()
    );
    if let Err(err) = crate::updater::launch_client(&window.client_exe) {
        error!("Failed to start {}: {err}", window.client_exe.display());
        return Err(err.into());
    }
    app.exit(0);
    Ok(())
}

#[cfg(windows)]
async fn wait_for_update(version: &str) -> Verdict {
    use defguard_client_core::connection::daemon_client::DAEMON_CLIENT;
    use tokio::time::{sleep, Instant};

    let deadline = Instant::now() + GIVE_UP_AFTER;
    loop {
        sleep(POLL_INTERVAL).await;
        // Fails while the installer replaces the service.
        if let Ok(response) = DAEMON_CLIENT.clone().get_update_status(()).await {
            let outcome = response.into_inner().last_outcome;
            match verdict(outcome.as_ref(), version) {
                Some(Verdict::Succeeded) => {
                    info!("The update to {version} finished, closing the update window");
                    return Verdict::Succeeded;
                }
                Some(Verdict::Failed) => {
                    let message = outcome.map(|outcome| outcome.message).unwrap_or_default();
                    warn!("The update to {version} failed: {message}");
                    return Verdict::Failed;
                }
                None => {}
            }
        }
        if Instant::now() >= deadline {
            warn!("No update result after {GIVE_UP_AFTER:?}, showing the failure");
            return Verdict::Failed;
        }
    }
}

#[cfg(not(windows))]
async fn wait_for_update(_version: &str) -> Verdict {
    Verdict::Succeeded
}

#[cfg(test)]
mod tests {
    use super::*;

    fn outcome(version: &str, succeeded: bool, finished: bool) -> UpdateOutcome {
        UpdateOutcome {
            version: version.into(),
            succeeded,
            message: String::new(),
            finished,
        }
    }

    #[test]
    fn keeps_waiting_without_an_outcome() {
        assert_eq!(verdict(None, "2.4.0"), None);
    }

    #[test]
    fn fails_on_any_failed_outcome() {
        for failed in [
            outcome("2.4.0", false, false),
            outcome("2.4.0", false, true),
            outcome("", false, false),
            outcome("2.3.0", false, true),
        ] {
            assert_eq!(verdict(Some(&failed), "2.4.0"), Some(Verdict::Failed));
        }
    }

    #[test]
    fn succeeds_once_the_client_is_relaunched() {
        assert_eq!(verdict(Some(&outcome("2.4.0", true, false)), "2.4.0"), None);
        assert_eq!(
            verdict(Some(&outcome("2.4.0", true, true)), "2.4.0"),
            Some(Verdict::Succeeded)
        );
        assert_eq!(verdict(Some(&outcome("2.3.0", true, true)), "2.4.0"), None);
    }
}
