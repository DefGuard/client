//! The Windows service downloads and installs the MSI. This follows its progress, then hands over
//! to the update window, a copy of the client that stays up while the installer replaces it.
//! The service relaunches the client with `UPDATED_ARG` and keeps the outcome for it.

use std::{
    env, fs,
    io::{self, Write},
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{ChildStdin, Command, Stdio},
    sync::atomic::{AtomicU32, Ordering},
};

use defguard_client_common::{UPDATED_ARG, UPDATE_WINDOW_ARG, UPDATE_WINDOW_EXE_PREFIX, VERSION};
use defguard_client_core::{
    connection::daemon_client::DAEMON_CLIENT,
    proto::client::v1::{UpdateProgress, UpdateStage},
};
use tauri::{async_runtime::spawn_blocking, AppHandle};
use tonic::{Code, Status};
use windows_sys::Win32::System::Threading::CREATE_NEW_PROCESS_GROUP;

use super::{set_stage, ActiveStage, UpdateCapability, UpdateFailure, UpdateResult};

pub mod update_window;

#[cfg(test)]
mod tests;

const WINDOW_DIR: &str = "defguard-update";
/// Sent to a hidden update window to show it.
const SHOW_WINDOW: &str = "show";

fn stage_for(progress: &UpdateProgress) -> ActiveStage {
    let version = progress.version.clone();
    match progress.stage() {
        UpdateStage::Checking => ActiveStage::Checking,
        UpdateStage::Downloading => ActiveStage::Downloading {
            version,
            downloaded: progress.downloaded_bytes,
            total: progress.total_bytes,
        },
        UpdateStage::Verifying => ActiveStage::Verifying { version },
        UpdateStage::Installing => ActiveStage::Installing { version },
    }
}

/// Policy, version, signature and missing installer errors fail the same way on every try.
fn failure_for(status: &Status) -> UpdateFailure {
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
        version: None,
    }
}

pub(super) async fn run(app: &AppHandle) -> Result<(), UpdateFailure> {
    let mut picked: Option<String> = None;
    let mut hidden_window = None;
    let mut stream = DAEMON_CLIENT
        .clone()
        .start_update(())
        .await
        .map_err(|status| failure_for(&status))?
        .into_inner();
    while let Some(progress) = stream
        .message()
        .await
        .map_err(|status| failure_for(&status).for_release(picked.as_deref()))?
    {
        if !progress.version.is_empty() {
            picked = Some(progress.version.clone());
        }
        let stage = stage_for(&progress);
        set_stage(app, stage.clone());
        if let ActiveStage::Downloading { version, .. } = &stage {
            hidden_window.get_or_insert_with(|| {
                let version = version.clone();
                spawn_blocking(move || HiddenUpdateWindow::spawn(&version))
            });
        }
        if let ActiveStage::Installing { version } = stage {
            info!("The service is installing version {version}, quitting the application.");
            let preloaded = match hidden_window.take() {
                Some(window) => window.await.ok().and_then(Result::ok),
                None => None,
            };
            if let Err(err) = show_update_window(preloaded, &version) {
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
        version: picked,
    })
}

pub(super) async fn last_result() -> Option<UpdateResult> {
    let unknown = |message: String| UpdateResult {
        version: String::new(),
        succeeded: false,
        message,
    };
    Some(match DAEMON_CLIENT.clone().get_update_status(()).await {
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
    })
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

fn window_dir() -> PathBuf {
    env::temp_dir().join(WINDOW_DIR)
}

/// Loads its UI out of sight. Dropping it closes the pipe, which makes the window quit.
struct HiddenUpdateWindow {
    stdin: ChildStdin,
}

impl HiddenUpdateWindow {
    /// Runs a copy of this executable, since the installer replaces the original.
    fn spawn(version: &str) -> io::Result<Self> {
        // The copy of a cancelled attempt can still be running, so it can't be overwritten.
        static ATTEMPT: AtomicU32 = AtomicU32::new(0);
        let attempt = ATTEMPT.fetch_add(1, Ordering::Relaxed);

        let exe = env::current_exe()?;
        let dir = window_dir();
        fs::create_dir_all(&dir)?;
        let copy = dir.join(format!(
            "{UPDATE_WINDOW_EXE_PREFIX}{}-{attempt}.exe",
            std::process::id()
        ));
        fs::copy(&exe, &copy)?;
        let mut child = Command::new(&copy)
            .arg(UPDATE_WINDOW_ARG)
            .arg(version)
            .arg(&exe)
            .current_dir(&dir)
            .stdin(Stdio::piped())
            .creation_flags(CREATE_NEW_PROCESS_GROUP)
            .spawn()?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| io::Error::other("the update window has no stdin"))?;
        Ok(Self { stdin })
    }

    fn show(mut self) -> io::Result<()> {
        writeln!(self.stdin, "{SHOW_WINDOW}")
    }
}

fn show_update_window(preloaded: Option<HiddenUpdateWindow>, version: &str) -> io::Result<()> {
    if let Some(window) = preloaded {
        match window.show() {
            Ok(()) => return Ok(()),
            Err(err) => warn!("The preloaded update window is gone, opening a new one: {err}"),
        }
    }
    HiddenUpdateWindow::spawn(version)?.show()
}

/// Removes update window copies left behind by earlier updates.
pub fn clean_up() {
    let Ok(entries) = fs::read_dir(window_dir()) else {
        return;
    };
    for entry in entries.flatten() {
        // Fails for a window that is still open, which is fine.
        let _ = fs::remove_file(entry.path());
    }
}

/// After a failed update the window, not the service, relaunches the client.
fn launch_client(exe: &Path) -> io::Result<()> {
    Command::new(exe).arg(UPDATED_ARG).spawn().map(drop)
}
