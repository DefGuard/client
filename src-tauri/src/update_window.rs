//! The standalone "update in progress" window, run from a copy of the client while the installer
//! replaces the original. It has no database, tray or single-instance lock, and closes once the
//! service reports the update's outcome.

use std::path::PathBuf;

use tauri::{Builder, Manager, WebviewUrl, WebviewWindowBuilder};

pub const UPDATE_WINDOW_ID: &str = "update-progress";
const WINDOW_WIDTH: f64 = 400.0;
const WINDOW_HEIGHT: f64 = 360.0;
#[cfg(windows)]
const POLL_INTERVAL: std::time::Duration = std::time::Duration::from_secs(2);
/// The service relaunches the client itself, this only covers a service that never came back.
#[cfg(windows)]
const GIVE_UP_AFTER: std::time::Duration = std::time::Duration::from_secs(10 * 60);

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
                wait_for_update(&version, &client_exe).await;
                handle.exit(0);
            });
            Ok(())
        })
        .build(crate::gui::tauri_context())
        .expect("Failed to build the update window")
        .run(|_, _| {});
}

#[cfg(windows)]
async fn wait_for_update(version: &str, client_exe: &std::path::Path) {
    use defguard_client_core::connection::daemon_client::DAEMON_CLIENT;
    use tokio::time::{sleep, Instant};

    let deadline = Instant::now() + GIVE_UP_AFTER;
    loop {
        sleep(POLL_INTERVAL).await;
        // Fails while the installer replaces the service.
        if let Ok(response) = DAEMON_CLIENT.clone().get_update_status(()).await {
            let finished = response
                .into_inner()
                .last_outcome
                .is_some_and(|outcome| outcome.version == version && outcome.finished);
            if finished {
                info!("The update to {version} finished, closing the update window");
                return;
            }
        }
        if Instant::now() >= deadline {
            warn!("No update result after {GIVE_UP_AFTER:?}, starting the client");
            crate::updater::launch_client(client_exe);
            return;
        }
    }
}

#[cfg(not(windows))]
async fn wait_for_update(_version: &str, _client_exe: &std::path::Path) {}
