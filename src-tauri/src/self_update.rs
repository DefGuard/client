//! In-place updates for the DMG build. pkgs.defguard.net picks the release, as on Windows.

use defguard_client_core::error::Error;
use objc2_foundation::{ns_string, NSUserDefaults};
use tauri::{AppHandle, Runtime, Url};
use tauri_plugin_updater::UpdaterExt;

use defguard_client_common::{parse_release_version, RELEASES_DOWNLOAD_URL};

use crate::commands::get_latest_app_version;

pub fn available<R: Runtime>(app: &AppHandle<R>) -> bool {
    has_pubkey(app) && !disabled_by_policy()
}

pub async fn install(app: &AppHandle) -> Result<String, Error> {
    if !has_pubkey(app) {
        return Err(Error::CommandError(
            "Automatic updates are unavailable in this build".into(),
        ));
    }
    if disabled_by_policy() {
        return Err(Error::CommandError(
            "Automatic updates are disabled by your administrator".into(),
        ));
    }
    let fail = |err: tauri_plugin_updater::Error| {
        error!("Update failed: {err}");
        Error::CommandError(err.to_string())
    };
    let latest = get_latest_app_version(app.clone()).await?;
    let endpoint = manifest_url(&latest.version)?;
    let update = app
        .updater_builder()
        .endpoints(vec![endpoint])
        .and_then(|builder| builder.build())
        .map_err(fail)?
        .check()
        .await
        .map_err(fail)?
        .ok_or_else(|| Error::CommandError("Already running the latest version".into()))?;
    info!("Installing version {}", update.version);
    update
        .download_and_install(|_, _| {}, || {})
        .await
        .map_err(fail)?;
    Ok(update.version)
}

/// CI publishes `latest.json` with each release.
fn manifest_url(version: &str) -> Result<Url, Error> {
    let version = parse_release_version(version).map_err(Error::CommandError)?;
    Url::parse(&format!("{RELEASES_DOWNLOAD_URL}/v{version}/latest.json"))
        .map_err(|err| Error::CommandError(err.to_string()))
}

/// Only CI builds have the key.
pub fn has_pubkey<R: Runtime>(app: &AppHandle<R>) -> bool {
    app.config()
        .plugins
        .0
        .get("updater")
        .and_then(|config| config.get("pubkey"))
        .and_then(|key| key.as_str())
        .is_some_and(|key| !key.is_empty())
}

/// Configuration profiles override user defaults.
fn disabled_by_policy() -> bool {
    NSUserDefaults::standardUserDefaults().boolForKey(ns_string!("DisableAutoUpdate"))
}
