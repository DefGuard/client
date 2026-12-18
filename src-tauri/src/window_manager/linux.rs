use std::time::Duration;

use tauri::{async_runtime, AppHandle, Emitter, Manager};
use tokio::time::sleep;

use super::{
    compact_window_fits, swap_to_full_view, WorkArea, COMPACT_WINDOW_HEIGHT, COMPACT_WINDOW_ID,
    COMPACT_WINDOW_WIDTH, FULL_VIEW_WINDOW_ID,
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

/// Swaps the tray window for the full view once mapped, if it does not fit the display the
/// window manager put it on.
pub(super) fn fall_back_if_tray_clipped(app: &AppHandle) {
    let app = app.clone();
    async_runtime::spawn(async move {
        sleep(TRAY_MAP_DELAY).await;
        let main_thread_app = app.clone();
        if let Err(err) = app.run_on_main_thread(move || swap_if_tray_clipped(&main_thread_app)) {
            error!("Failed to schedule the tray window fit check: {err:?}");
        }
    });
}

fn swap_if_tray_clipped(app: &AppHandle) {
    let pending_mfa = app
        .state::<AppState>()
        .tray_mfa_trigger
        .lock()
        .unwrap()
        .take();
    let Some(window) = app
        .get_webview_window(COMPACT_WINDOW_ID)
        .filter(|window| window.is_visible().unwrap_or(false))
    else {
        return;
    };
    let Ok(Some(monitor)) = window.current_monitor() else {
        return;
    };
    let work = WorkArea::from_monitor(&monitor);
    if compact_window_fits(work) {
        return;
    }
    info!(
        "Tray window ({COMPACT_WINDOW_WIDTH}x{COMPACT_WINDOW_HEIGHT}) does not fit the work area \
        {work:?} of the display it opened on, using the full view instead"
    );
    swap_to_full_view(app.clone());
    if let Some(payload) = pending_mfa {
        let _ = app.emit_to(FULL_VIEW_WINDOW_ID, EventKey::MfaTrigger.into(), &payload);
    }
}
