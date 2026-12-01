//! In-place updates for the Developer ID (DMG) build, handled by Sparkle 2.
//!
//! Sparkle.framework is loaded at runtime instead of linked, so builds without it still run with
//! updates unavailable. Sparkle verifies, installs (asking for an admin password when the app
//! isn't writable) and relaunches the app.

use std::cell::OnceCell;

use objc2::{
    msg_send,
    rc::{Allocated, Retained},
    runtime::{AnyClass, AnyObject},
    MainThreadMarker,
};
use objc2_app_kit::NSApplication;
use objc2_foundation::{ns_string, NSBundle, NSUserDefaults};

thread_local! {
    // Main thread only. Sparkle stops if its controller is released.
    static CONTROLLER: OnceCell<Option<Retained<AnyObject>>> = const { OnceCell::new() };
}

/// Starts Sparkle. The marker keeps the controller on the main thread, where Sparkle expects it.
pub fn init(_mtm: MainThreadMarker) {
    CONTROLLER.with(|cell| {
        cell.get_or_init(load_controller);
    });
}

pub fn available() -> bool {
    !disabled_by_policy() && CONTROLLER.with(|cell| matches!(cell.get(), Some(Some(_))))
}

/// Shows Sparkle's update window, which takes over from here.
pub fn check_for_updates(mtm: MainThreadMarker) -> Result<(), &'static str> {
    if disabled_by_policy() {
        return Err("Automatic updates are disabled by your administrator");
    }
    CONTROLLER.with(|cell| {
        let Some(Some(controller)) = cell.get() else {
            return Err("Automatic updates are unavailable in this build");
        };
        // The app has no Dock icon, so bring Sparkle's window to the front explicitly.
        #[allow(deprecated)]
        NSApplication::sharedApplication(mtm).activateIgnoringOtherApps(true);
        let sender: Option<&AnyObject> = None;
        // SAFETY: `checkForUpdates:` takes a nullable sender and returns nothing.
        unsafe {
            let _: () = msg_send![controller, checkForUpdates: sender];
        }
        Ok(())
    })
}

fn load_controller() -> Option<Retained<AnyObject>> {
    let main = NSBundle::mainBundle();
    // CI adds the key; without it Sparkle shows an error alert on every launch.
    if main
        .objectForInfoDictionaryKey(ns_string!("SUPublicEDKey"))
        .is_none()
    {
        debug!("No Sparkle public key in Info.plist, updates unavailable");
        return None;
    }
    let path = main
        .privateFrameworksPath()?
        .stringByAppendingPathComponent(ns_string!("Sparkle.framework"));
    let Some(framework) = NSBundle::bundleWithPath(&path) else {
        debug!("Sparkle.framework not bundled, updates unavailable");
        return None;
    };
    // SAFETY: loads our own signed, bundled framework; its initializers have no preconditions.
    if !unsafe { framework.load() } {
        warn!("Failed to load Sparkle.framework, updates unavailable");
        return None;
    }
    let class = AnyClass::get(c"SPUStandardUpdaterController")?;
    let none: Option<&AnyObject> = None;
    // SAFETY: matches -[SPUStandardUpdaterController
    // initWithStartingUpdater:updaterDelegate:userDriverDelegate:], both delegates nullable.
    let controller: Option<Retained<AnyObject>> = unsafe {
        let allocated: Allocated<AnyObject> = msg_send![class, alloc];
        msg_send![
            allocated,
            initWithStartingUpdater: true,
            updaterDelegate: none,
            userDriverDelegate: none
        ]
    };
    if controller.is_some() {
        info!("Sparkle updater started");
    }
    controller
}

/// Same name as the Windows policy value; configuration profiles override user defaults.
fn disabled_by_policy() -> bool {
    NSUserDefaults::standardUserDefaults().boolForKey(ns_string!("DisableAutoUpdate"))
}
