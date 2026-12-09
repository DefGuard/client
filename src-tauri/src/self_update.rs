//! In-place updates for the DMG build. pkgs.defguard.net picks the release, as on Windows.

use defguard_client_core::error::Error;
use objc2_foundation::{ns_string, NSUserDefaults};
use tauri::{AppHandle, Runtime, Url};
use tauri_plugin_updater::UpdaterExt;

use defguard_client_common::{release::parse_release_version, RELEASES_DOWNLOAD_URL};

use crate::commands::get_latest_app_version;

/// Returns the installed version. `on_download` gets the version and the downloaded and total
/// bytes, `on_downloaded` runs before the new bundle replaces the app.
pub async fn install(
    app: &AppHandle,
    mut on_download: impl FnMut(&str, u64, Option<u64>),
    on_downloaded: impl FnOnce(&str),
) -> Result<String, Error> {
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
    let version = update.version.clone();
    let mut downloaded = 0;
    update
        .download_and_install(
            |chunk, total| {
                downloaded += chunk as u64;
                on_download(&version, downloaded, total);
            },
            || on_downloaded(&version),
        )
        .await
        .map_err(fail)?;
    Ok(update.version)
}

/// CI publishes `latest.json` with each release.
fn manifest_url(version: &str) -> Result<Url, Error> {
    let version =
        parse_release_version(version).map_err(|err| Error::CommandError(err.to_string()))?;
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
pub fn disabled_by_policy() -> bool {
    NSUserDefaults::standardUserDefaults().boolForKey(ns_string!("DisableAutoUpdate"))
}
