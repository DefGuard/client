use std::time::Duration;

use tauri::{async_runtime, AppHandle, Emitter, Manager};
use tokio::time::sleep;

use super::{
    compact_window_fits, fit_full_view_to_work_area, swap_to_full_view, WorkArea,
    COMPACT_WINDOW_ID, FULL_VIEW_WINDOW_ID,
};
use crate::{appstate::AppState, events::EventKey};

// On Wayland GDK learns which output a window is on only after the compositor maps it. Until
// then it guesses from the window position, which Wayland always reports as the origin.
const TRAY_MAP_DELAY: Duration = Duration::from_millis(200);

// The tray icon never reports its position on Linux, and the compositor chooses the output, so
// GDK's first monitor says nothing about where the window opens. On Wayland GDK has no primary
// monitor either, so a small secondary display would block the tray window everywhere.
pub(super) fn tray_work_areas(app: &AppHandle) -> Vec<WorkArea> {
    app.available_monitors()
        .map(|monitors| monitors.iter().map(WorkArea::from_monitor).collect())
        .unwrap_or_default()
}

/// Whether some display is too small for the tray window, so where it opens matters.
pub(super) fn tray_may_be_clipped(app: &AppHandle) -> bool {
    !tray_work_areas(app).into_iter().all(compact_window_fits)
}

/// Runs [`check_tray_fit`] after `TRAY_MAP_DELAY`, by which the compositor has normally mapped the
/// tray window.
pub(super) fn schedule_tray_fit_check(app: &AppHandle) {
    let app = app.clone();
    async_runtime::spawn(async move {
        sleep(TRAY_MAP_DELAY).await;
        let main_thread_app = app.clone();
        if let Err(err) = app.run_on_main_thread(move || check_tray_fit(&main_thread_app)) {
            error!("Failed to schedule the tray window fit check: {err:?}");
        }
    });
}

/// Sends the held MFA prompt only after choosing the host window, so a single OpenID sign-in starts.
fn check_tray_fit(app: &AppHandle) {
    let host = if let Some(work) = clipped_tray_work_area(app) {
        info!("Tray window does not fit the display it opened on ({work:?}), using the full view");
        swap_to_full_view(app.clone());
        // The hidden full view measured a guessed monitor, while the compositor usually opens it
        // on the same output as the tray window.
        if let Some(full_view) = app.get_webview_window(FULL_VIEW_WINDOW_ID) {
            fit_full_view_to_work_area(&full_view, work);
        }
        FULL_VIEW_WINDOW_ID
    } else {
        COMPACT_WINDOW_ID
    };
    let pending_mfa = app
        .state::<AppState>()
        .tray_mfa_trigger
        .lock()
        .unwrap()
        .take();
    if let Some(payload) = pending_mfa {
        let _ = app.emit_to(host, EventKey::MfaTrigger.into(), &payload);
    }
}

/// `None` when the tray window is hidden or fits.
fn clipped_tray_work_area(app: &AppHandle) -> Option<WorkArea> {
    let window = app
        .get_webview_window(COMPACT_WINDOW_ID)
        .filter(|window| window.is_visible().unwrap_or(false))?;
    let monitor = window.current_monitor().ok().flatten()?;
    let work = WorkArea::from_monitor(&monitor);
    (!compact_window_fits(work)).then_some(work)
}
