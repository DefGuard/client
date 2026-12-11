//! The DMG build updates itself in place with the Tauri updater and restarts.
//! A failure keeps the app running and is reported through the update state.

use std::time::{Duration, Instant};

use defguard_client_common::{release::parse_release_version, RELEASES_DOWNLOAD_URL};
use objc2_foundation::{ns_string, NSUserDefaults};
use tauri::{AppHandle, Runtime, Url};
use tauri_plugin_updater::UpdaterExt;

use super::{set_stage, ActiveStage, UpdateCapability, UpdateFailure, UpdateResult};
use crate::commands::get_latest_app_version;

const PROGRESS_INTERVAL: Duration = Duration::from_millis(200);

fn fatal(message: impl Into<String>) -> UpdateFailure {
    UpdateFailure {
        message: message.into(),
        retryable: false,
        version: None,
    }
}

fn transient(err: impl ToString) -> UpdateFailure {
    UpdateFailure {
        message: err.to_string(),
        retryable: true,
        version: None,
    }
}

/// Signature, release and platform errors fail the same way on every try.
fn plugin_failure(err: tauri_plugin_updater::Error) -> UpdateFailure {
    use tauri_plugin_updater::Error;

    UpdateFailure {
        retryable: matches!(err, Error::Network(_) | Error::Reqwest(_) | Error::Io(_)),
        message: err.to_string(),
        version: None,
    }
}

pub(super) async fn run(app: &AppHandle) -> Result<(), UpdateFailure> {
    if !has_pubkey(app) {
        return Err(fatal("Automatic updates are unavailable in this build"));
    }
    if disabled_by_policy() {
        return Err(fatal(
            "Automatic updates are disabled by your administrator",
        ));
    }
    let latest = get_latest_app_version(app.clone())
        .await
        .map_err(transient)?;
    install(app, &latest.version)
        .await
        .map_err(|failure| failure.for_release(Some(&latest.version)))
}

async fn install(app: &AppHandle, version: &str) -> Result<(), UpdateFailure> {
    let endpoint = manifest_url(version)?;
    let update = app
        .updater_builder()
        .endpoints(vec![endpoint])
        .and_then(|builder| builder.build())
        .map_err(|err| fatal(err.to_string()))?
        .check()
        .await
        .map_err(plugin_failure)?
        .ok_or_else(|| fatal("Already running the latest version"))?;

    let version = update.version.clone();
    info!("Downloading version {version}");
    set_stage(
        app,
        ActiveStage::Downloading {
            version: version.clone(),
            downloaded: 0,
            total: None,
        },
    );
    let mut downloaded = 0;
    let mut last_report = Instant::now();
    // on_download_finish runs before the plugin checks the signature
    let bundle = update
        .download(
            |chunk, total| {
                downloaded += chunk as u64;
                if last_report.elapsed() < PROGRESS_INTERVAL {
                    return;
                }
                last_report = Instant::now();
                set_stage(
                    app,
                    ActiveStage::Downloading {
                        version: version.clone(),
                        downloaded,
                        total,
                    },
                );
            },
            || {
                set_stage(
                    app,
                    ActiveStage::Verifying {
                        version: version.clone(),
                    },
                );
            },
        )
        .await
        .map_err(plugin_failure)?;
    set_stage(
        app,
        ActiveStage::Installing {
            version: version.clone(),
        },
    );
    update.install(bundle).map_err(plugin_failure)?;
    info!("Installed version {version}, restarting the application.");
    app.restart();
}

/// The app restarts itself after a successful update, a failure is reported before that.
pub(super) async fn last_result() -> Option<UpdateResult> {
    None
}

pub(super) async fn capability(app: &AppHandle) -> UpdateCapability {
    UpdateCapability {
        supported: has_pubkey(app),
        disabled_by_policy: disabled_by_policy(),
    }
}

/// CI publishes `latest.json` with each release.
fn manifest_url(version: &str) -> Result<Url, UpdateFailure> {
    let version = parse_release_version(version).map_err(fatal)?;
    Url::parse(&format!("{RELEASES_DOWNLOAD_URL}/v{version}/latest.json"))
        .map_err(|err| fatal(err.to_string()))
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
