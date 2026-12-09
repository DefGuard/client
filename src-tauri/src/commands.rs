use core::fmt;
use std::{collections::HashMap, env, future::Future, str::FromStr, sync::Arc};

use chrono::{DateTime, Duration, Utc};
use defguard_client_common::{UPDATE_CHECK_PRODUCT, UPDATE_CHECK_URL};
#[cfg(not(target_os = "macos"))]
use defguard_client_core::connection::daemon_client::DAEMON_CLIENT;
use defguard_client_core::{
    connection::{
        active_connections::{find_connection, get_connection_id_by_type, ACTIVE_CONNECTIONS},
        disconnect_interface, ConflictingConnection, ConnectionTarget,
    },
    enrollment::{self},
    mfa::{self, MfaAuthSession},
    mfa_config::{self, AuthorizeProof, MfaConfigError, MfaConfigSession, SetupProof},
    mfa_contract::MfaContract,
};
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
use defguard_client_device_attestation::{attest_device, AttestationOutcome};
use defguard_client_fido2::{pin_policy, Assertion, Fido2Error, PinPolicy, PlatformContext};
use defguard_client_posture::authorize_posture_session;
#[cfg(not(target_os = "macos"))]
use defguard_client_proto::defguard::client::v1::{
    DeleteServiceLocationsRequest, RemoveInterfaceRequest,
};
use defguard_client_proto::defguard::{
    client_types::{
        mfa_step_result, AdminInfo, CodeMfaSetupFinishResponse, CodeMfaSetupStartResponse,
        DeviceConfigResponse, EnrollmentSettings, InitialUserInfo,
        InstanceInfo as ProtoInstanceInfo, MfaConfigAuthorizeResponse, MfaFido2Assertion,
        MfaMethod,
    },
    enterprise::posture::v2::DevicePostureData,
};
use defguard_client_provisioning::{clear_provisioning_config, ProvisioningConfig};
use reqwest::Url;
use serde::{Deserialize, Serialize};
use struct_patch::Patch;
use tauri::{AppHandle, Emitter, Manager, State, WebviewWindow};
#[cfg(all(target_os = "macos", feature = "macos_installer"))]
use tauri_plugin_opener::OpenerExt;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

#[cfg(all(target_os = "macos", feature = "macos_installer"))]
use crate::system_extension::{settings_url, vpn_extension_ready};
use crate::{
    app_config::{AppConfig, AppConfigPatch},
    appstate::{AppState, Ceremony},
    database::{
        models::{
            connection::{ActiveConnection, Connection, ConnectionInfo},
            instance::{mfa_contract_from_instance_info, Instance, InstanceInfo},
            location::{
                AutoConnectBlock, AutoConnectContext, Location, LocationMfaMethod, LocationMfaMode,
                LocationMfaStep,
            },
            location_stats::LocationStats,
            tunnel::{Tunnel, TunnelConnection, TunnelConnectionInfo, TunnelStats},
            wireguard_keys::WireguardKeys,
            Id, NoId,
        },
        DB_POOL,
    },
    error::Error,
    events::{
        notify_auto_connect_disabled, AddInstancePayload, EventKey, TunnelsDisabledPayload,
        TunnelsEnabledPayload,
    },
    fido2_window::{platform_context, WindowLevelGuard},
    into_location,
    log_watcher::{
        global_log_watcher::{spawn_global_log_watcher_task, stop_global_log_watcher_task},
        service_log_watcher::stop_log_watcher_task,
    },
    periodic::config::{
        do_update_instance, poll_instance_with_events, sync_service_locations_best_effort,
        InstanceUpdate,
    },
    proxy::construct_platform_header,
    tauri_err_to_app_err,
    tray::{configure_tray_icon, reload_tray_menu},
    utils::{
        get_location_interface_details, get_tunnel_interface_details, get_tunnel_or_location_name,
        handle_connection_for_location, handle_connection_for_tunnel,
    },
    wg_config::parse_wireguard_config,
    CommonConnection, CommonConnectionInfo, CommonLocationStats, ConnectionType,
};
#[cfg(not(target_os = "macos"))]
use crate::{periodic::config::sync_service_locations, utils::execute_command};

#[derive(Debug, Serialize, thiserror::Error)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ConnectError {
    #[error("Posture check failed: {message}")]
    PostureCheckFailed { message: String },
    #[error("Service unavailable: {message}")]
    ServiceUnavailable { message: String },
    #[error("{message}")]
    RouteConflict {
        message: String,
        conflicts: Vec<ConflictingConnection>,
    },
    #[error("{message}")]
    SystemExtensionDisabled { message: String },
    #[error("{message}")]
    DeviceBlocked { message: String },
    #[error("{message}")]
    Other { message: String },
}

#[cfg(all(target_os = "macos", feature = "macos_installer"))]
fn system_extension_disabled() -> ConnectError {
    ConnectError::SystemExtensionDisabled {
        message: "The Defguard network extension is not enabled in System Settings.".into(),
    }
}

#[tauri::command]
pub fn open_system_extension_settings(app: AppHandle) -> Result<(), Error> {
    #[cfg(all(target_os = "macos", feature = "macos_installer"))]
    {
        app.opener()
            .open_url(settings_url(), None::<&str>)
            .map_err(|err| Error::CommandError(err.to_string()))?;
    }

    #[cfg(not(all(target_os = "macos", feature = "macos_installer")))]
    let _ = app;

    Ok(())
}

impl From<Error> for ConnectError {
    fn from(error: Error) -> Self {
        match error {
            Error::DeviceBlocked => Self::DeviceBlocked {
                message: error.to_string(),
            },
            Error::PostureCheckFailed(message) => Self::PostureCheckFailed { message },
            Error::ServiceUnavailable(message) => Self::ServiceUnavailable { message },
            Error::RouteConflict { ref conflicts, .. } => Self::RouteConflict {
                conflicts: conflicts.clone(),
                message: error.to_string(),
            },
            error => Self::Other {
                message: error.to_string(),
            },
        }
    }
}

impl From<sqlx::Error> for ConnectError {
    fn from(error: sqlx::Error) -> Self {
        Error::from(error).into()
    }
}

/// Serialize a structured error (e.g. `MfaError`, `EnrollmentError`) to JSON so
/// the frontend can match on its tagged `type`, falling back to the Display
/// string if serialization somehow fails.
pub(crate) fn err_to_json<E: Serialize + fmt::Display>(e: E) -> String {
    serde_json::to_string(&e).unwrap_or_else(|_| e.to_string())
}

fn mfa_config_other(message: impl Into<String>) -> String {
    err_to_json(MfaConfigError::Other {
        message: message.into(),
    })
}

/// Look up a cloned enrollment session by its opaque string id. Used by the
/// enrollment commands that need read access to the in-memory session.
fn get_enrollment_session(
    state: &AppState,
    session_id: &str,
) -> Result<enrollment::EnrollmentSession, String> {
    let uid = Uuid::parse_str(session_id).map_err(|e| format!("Invalid session ID: {e}"))?;
    state
        .enrollment_sessions
        .lock()
        .expect("enrollment_sessions mutex poisoned")
        .get(&uid)
        .cloned()
        .ok_or_else(|| "Enrollment session not found".to_string())
}

fn get_mfa_auth_session(
    state: &AppState,
    token: &str,
    instance_id: Id,
    location_id: Id,
) -> Result<Arc<MfaAuthSession>, String> {
    let route = state
        .mfa_auth_sessions
        .lock()
        .expect("mfa_auth_sessions mutex poisoned")
        .get(token)
        .cloned()
        .ok_or_else(|| "MFA session route is unavailable; restart authentication".to_string())?;
    if route.instance_id != instance_id || route.location_id != location_id {
        return Err("MFA session route is unavailable; restart authentication".into());
    }
    Ok(route)
}

fn mfa_route_step_attempt_id(
    route: &MfaAuthSession,
    requested: Option<String>,
) -> Result<Option<String>, String> {
    match route.contract {
        MfaContract::Legacy if requested.is_some() => {
            Err("Legacy MFA session does not use a step attempt ID".into())
        }
        MfaContract::Legacy => Ok(None),
        MfaContract::MultiStep => {
            let step_attempt_id = route
                .step_attempt_id
                .clone()
                .filter(|id| !id.is_empty())
                .ok_or_else(|| {
                    "MFA session route is unavailable; restart authentication".to_string()
                })?;
            if matches!(requested.as_deref(), Some(requested) if requested != step_attempt_id) {
                return Err("MFA step changed; restart authentication".into());
            }
            Ok(Some(step_attempt_id))
        }
    }
}

fn remember_mfa_auth_session(
    state: &AppState,
    token: String,
    route: MfaAuthSession,
) -> Arc<MfaAuthSession> {
    let route = Arc::new(route);
    state
        .mfa_auth_sessions
        .lock()
        .expect("mfa_auth_sessions mutex poisoned")
        .insert(token, route.clone());
    route
}

fn forget_mfa_auth_session_if_current(
    state: &AppState,
    token: &str,
    expected_route: &Arc<MfaAuthSession>,
) -> bool {
    let mut sessions = state
        .mfa_auth_sessions
        .lock()
        .expect("mfa_auth_sessions mutex poisoned");
    if matches!(sessions.get(token), Some(current) if Arc::ptr_eq(current, expected_route)) {
        sessions.remove(token);
        true
    } else {
        false
    }
}

fn mfa_error_is_terminal(error: &mfa::MfaError) -> bool {
    match error {
        mfa::MfaError::Cancelled
        | mfa::MfaError::AttemptLimit { .. }
        | mfa::MfaError::PostureRejected { .. }
        | mfa::MfaError::DeviceProofFailed { .. }
        | mfa::MfaError::MfaRejected { .. }
        | mfa::MfaError::MobileClientOutdated
        | mfa::MfaError::Other { .. } => true,
        mfa::MfaError::NetworkError { .. }
        | mfa::MfaError::ProxyError { .. }
        | mfa::MfaError::Timeout => false,
    }
}

fn mfa_code_error_is_terminal(error: &mfa::MfaError) -> bool {
    !matches!(error, mfa::MfaError::MfaRejected { message } if {
        let message = message.trim();
        message.eq_ignore_ascii_case("unauthorized") || message.eq_ignore_ascii_case("invalid code")
    }) && mfa_error_is_terminal(error)
}

/// Bring up a location connection with an already-obtained preshared key and
/// refresh the tray. Shared by `connect` and the MFA finish flows so the
/// preshared key never has to cross back into the frontend.
async fn connect_location_with_psk(
    location: Location<Id>,
    preshared_key: Option<String>,
    handle: &AppHandle,
) -> Result<(), Error> {
    handle_connection_for_location(location.clone(), preshared_key, handle).await?;
    reload_tray_menu(handle).await;
    info!("Connected to location {location}");
    configure_tray_icon(handle).await?;
    Ok(())
}

pub(crate) async fn connect_location(
    location: Location<Id>,
    handle: &AppHandle,
) -> Result<(), ConnectError> {
    if location.is_service_location() {
        error!(
            "Refusing to connect location {location} from the app: it is a service \
            location, managed by the background service"
        );
        return Err(Error::InvalidInput(format!(
            "Location \"{}\" is a service location and is managed by the defguard service",
            location.name
        ))
        .into());
    }
    Instance::ensure_device_not_blocked(&*DB_POOL, location.instance_id).await?;
    // MFA flows bring the tunnel up themselves, only posture-only locations resolve a PSK here
    let preshared_key = if location.posture_check_required {
        authorize_posture_session(&location).await?
    } else {
        None
    };
    connect_location_with_psk(location, preshared_key, handle).await?;
    Ok(())
}

/// Open new WireGuard connection.
#[tauri::command(async)]
pub async fn connect(
    location_id: Id,
    connection_type: ConnectionType,
    handle: AppHandle,
) -> Result<(), ConnectError> {
    debug!("Received a command to connect to a {connection_type} with ID {location_id}");
    #[cfg(all(target_os = "macos", feature = "macos_installer"))]
    {
        if !vpn_extension_ready().await {
            warn!("Refusing to connect: the VPN system extension is not enabled");
            return Err(system_extension_disabled());
        }
    }

    if connection_type == ConnectionType::Location {
        if let Some(location) = Location::find_by_id(&*DB_POOL, location_id).await? {
            debug!(
                "Identified location with ID {location_id} as \"{}\", handling connection.",
                location.name
            );
            connect_location(location, &handle).await?;
        } else {
            error!(
                "Location with ID {location_id} not found in the database, aborting connection \
                attempt"
            );
            return Err(Error::NotFound.into());
        }
    } else if let Some(tunnel) = Tunnel::find_by_id(&*DB_POOL, location_id).await? {
        Instance::ensure_tunnels_enabled(&*DB_POOL).await?;
        debug!(
            "Identified tunnel with ID {location_id} as \"{}\", handling connection...",
            tunnel.name
        );
        handle_connection_for_tunnel(tunnel.clone(), &handle).await?;
        info!("Successfully connected to tunnel {tunnel}");
        // Update tray icon to reflect connection state.
        configure_tray_icon(&handle).await?;
    } else {
        error!("Tunnel {location_id} not found");
        return Err(Error::NotFound.into());
    }

    Ok(())
}

/// Checks run before starting MFA, which reaches `connect` only after the user authenticates.
#[tauri::command(async)]
pub async fn check_can_connect(location_id: Id) -> Result<(), ConnectError> {
    #[cfg(all(target_os = "macos", feature = "macos_installer"))]
    {
        if !vpn_extension_ready().await {
            return Err(system_extension_disabled());
        }
    }

    let location = Location::find_by_id(&*DB_POOL, location_id)
        .await?
        .ok_or(Error::NotFound)?;
    ConnectionTarget::Location(location)
        .ensure_no_route_conflict(&DB_POOL, None)
        .await?;
    Ok(())
}

#[tauri::command(async)]
pub async fn start_global_logwatcher(handle: AppHandle) -> Result<(), Error> {
    let result = spawn_global_log_watcher_task(&handle, tracing::Level::DEBUG).await;
    if let Err(err) = result {
        error!("Error while spawning the global log watcher task: {err}");
    }
    Ok(())
}

#[tauri::command]
pub fn stop_global_logwatcher(handle: AppHandle) -> Result<(), Error> {
    stop_global_log_watcher_task(&handle)
}

#[tauri::command(async)]
pub async fn disconnect(
    location_id: Id,
    connection_type: ConnectionType,
    handle: AppHandle,
) -> Result<(), Error> {
    let state = handle.state::<AppState>();
    let name = get_tunnel_or_location_name(location_id, connection_type).await;
    debug!("Received a command to disconnect from the {connection_type} {name}({location_id})");

    debug!(
        "Removing active connection for {connection_type} {name}({location_id}) from the \
        application's state, if it exists..."
    );
    if let Some(connection) = state.remove_connection(location_id, connection_type).await {
        debug!(
            "Found and removed active connection from the application's state for \
            {connection_type} {name}({location_id})"
        );
        trace!("Connection: {connection:?}");
        let teardown = disconnect_interface(&connection).await;
        debug!(
            "Emitting the event informing the frontend about the disconnection from \
            {connection_type} {name}({location_id})"
        );
        handle
            .emit(EventKey::ConnectionChanged.into(), ())
            .map_err(tauri_err_to_app_err)?;
        debug!("Event emitted successfully");
        stop_log_watcher_task(&handle, &connection.interface_name)?;
        reload_tray_menu(&handle).await;
        if connection_type == ConnectionType::Location {
            let name = get_tunnel_or_location_name(location_id, connection_type).await;
            if let Err(err) = maybe_update_instance_config(location_id, &handle).await {
                match err {
                    Error::CoreNotEnterprise => {
                        debug!(
                            "Tried to fetch instance config from core after disconnecting from \
                            {name}(ID: {location_id}), but the core is not enterprise, so we \
                            can't fetch the config."
                        );
                    }
                    Error::NoToken => {
                        debug!(
                            "Tried to fetch instance config from core after disconnecting from \
                            {name}(ID: {location_id}), but this location's instance has no \
                            polling token, so we can't fetch the config."
                        );
                    }
                    _ => {
                        warn!(
                            "Error while trying to fetch instance config after disconnecting \
                            from {name}(ID: {location_id}): {err}"
                        );
                    }
                }
            };
        }
        // Update tray icon to reflect connection state.
        configure_tray_icon(&handle).await?;

        teardown?;
        info!("Disconnected from {connection_type} {name}(ID: {location_id})");

        Ok(())
    } else {
        warn!(
            "Couldn't disconnect from {connection_type} {name}(ID: {location_id}), as no active \
            connection was found."
        );
        Err(Error::NotFound)
    }
}

pub async fn disconnect_all_tunnels(handle: &AppHandle) -> Result<(), Error> {
    let state = handle.state::<AppState>();
    let tunnel_ids = get_connection_id_by_type(ConnectionType::Tunnel).await;
    if tunnel_ids.is_empty() {
        debug!("No active tunnels to disconnect, emitting TunnelsDisabled event anyway");
        TunnelsDisabledPayload::emit(handle, Vec::new());
        return Ok(());
    }

    let mut names = Vec::new();
    for tunnel_id in &tunnel_ids {
        let name = get_tunnel_or_location_name(*tunnel_id, ConnectionType::Tunnel).await;
        debug!("Tunnels are disabled, disconnecting tunnel {name}(ID: {tunnel_id})");
        if let Some(connection) = state
            .remove_connection(*tunnel_id, ConnectionType::Tunnel)
            .await
        {
            // Work through the whole batch; a failed removal is already logged in detail.
            if let Err(err) = disconnect_interface(&connection).await {
                error!("Failed to disconnect tunnel {name}(ID: {tunnel_id}): {err}");
            }
            stop_log_watcher_task(handle, &connection.interface_name)?;
            info!("Tunnel {name}(ID: {tunnel_id}) disconnected (disabled by server administrator)");
            names.push(name);
        }
    }

    TunnelsDisabledPayload::emit(handle, names);
    handle
        .emit(EventKey::ConnectionChanged.into(), ())
        .map_err(tauri_err_to_app_err)?;
    reload_tray_menu(handle).await;
    configure_tray_icon(handle).await?;
    Ok(())
}

#[tauri::command(async)]
pub async fn disconnect_locations(location_ids: Vec<Id>, handle: AppHandle) -> Result<(), Error> {
    debug!(
        "Received a command to disconnect {} location(s): {location_ids:?}",
        location_ids.len()
    );
    let state = handle.state::<AppState>();
    let mut any_disconnected = false;

    for location_id in location_ids {
        match Location::find_by_id(&*DB_POOL, location_id).await? {
            Some(location) if location.is_service_location() => {
                debug!(
                    "Skipping service location {location}(ID: {location_id}) in \
                    disconnect_locations"
                );
                continue;
            }
            None => {
                debug!("Location with ID {location_id} not found in the database, skipping.");
                continue;
            }
            _ => {}
        }

        let name = get_tunnel_or_location_name(location_id, ConnectionType::Location).await;
        debug!("Disconnecting from location {name}(ID: {location_id})");

        if let Some(connection) = state
            .remove_connection(location_id, ConnectionType::Location)
            .await
        {
            // Work through the whole batch; a failed removal is already logged in detail.
            if let Err(err) = disconnect_interface(&connection).await {
                error!("Failed to disconnect location {name}(ID: {location_id}): {err}");
            }
            stop_log_watcher_task(&handle, &connection.interface_name)?;
            if let Err(err) = maybe_update_instance_config(location_id, &handle).await {
                match err {
                    Error::CoreNotEnterprise => {
                        debug!(
                            "Tried to fetch instance config from core after disconnecting from \
                            {name}(ID: {location_id}), but the core is not enterprise."
                        );
                    }
                    Error::NoToken => {
                        debug!(
                            "Tried to fetch instance config from core after disconnecting from \
                            {name}(ID: {location_id}), but the instance has no polling token."
                        );
                    }
                    _ => {
                        warn!(
                            "Error while trying to fetch instance config after disconnecting \
                            from {name}(ID: {location_id}): {err}"
                        );
                    }
                }
            }
            info!("Disconnected from location {name}(ID: {location_id})");
            any_disconnected = true;
        } else {
            debug!("No active connection found for location {name}(ID: {location_id}), skipping.");
        }
    }

    if any_disconnected {
        handle
            .emit(EventKey::ConnectionChanged.into(), ())
            .map_err(tauri_err_to_app_err)?;
        reload_tray_menu(&handle).await;
        configure_tray_icon(&handle).await?;
    }

    Ok(())
}

/// Triggers poll on location's instance config. Config will be updated if there are no more active
/// connections for this instance.
async fn maybe_update_instance_config(location_id: Id, handle: &AppHandle) -> Result<(), Error> {
    let Some(location) = Location::find_by_id(&*DB_POOL, location_id).await? else {
        error!("Location {location_id} not found, skipping config update check");
        return Err(Error::NotFound);
    };
    refresh_instance_config(location.instance_id, handle).await
}

/// Emits `InstanceUpdate` so the frontend refetches whatever the poll changed.
async fn refresh_instance_config(instance_id: Id, handle: &AppHandle) -> Result<(), Error> {
    let mut transaction = DB_POOL.begin().await?;
    let Some(mut instance) = Instance::find_by_id(&mut *transaction, instance_id).await? else {
        error!("Instance {instance_id} not found, skipping config update check");
        return Err(Error::NotFound);
    };
    let (instance_changed, auto_connect_disabled) =
        poll_instance_with_events(&mut transaction, &mut instance, handle).await?;
    transaction.commit().await?;
    notify_auto_connect_disabled(handle, &auto_connect_disabled);

    sync_service_locations_best_effort(&DB_POOL, &instance).await;
    if instance_changed {
        reload_tray_menu(handle).await;
    }

    handle
        .emit(EventKey::InstanceUpdate.into(), ())
        .map_err(tauri_err_to_app_err)?;
    Ok(())
}

/// What an MFA configuration step learned about the account's configured methods.
enum MfaMethodsChange<'a> {
    /// The full report from an MFA configuration session.
    Session(&'a [LocationMfaMethod]),
    /// A factor the account now holds.
    Added(LocationMfaMethod),
}

/// Best effort: a failure is logged and never fails the MFA configuration step.
async fn save_mfa_configured_methods(
    instance_id: Id,
    change: MfaMethodsChange<'_>,
    handle: &AppHandle,
) {
    match update_mfa_configured_methods(instance_id, change).await {
        Ok(true) => {
            reload_tray_menu(handle).await;
            if let Err(err) = handle.emit(EventKey::InstanceUpdate.into(), ()) {
                warn!("Failed to emit instance-update event: {err}");
            }
        }
        Ok(false) => {}
        Err(err) => {
            warn!("Failed to save configured MFA methods for instance {instance_id}: {err}");
        }
    }
}

async fn update_mfa_configured_methods(
    instance_id: Id,
    change: MfaMethodsChange<'_>,
) -> Result<bool, Error> {
    // IMMEDIATE takes the write lock before the read, so a poll cannot commit in between.
    let mut transaction = DB_POOL.begin_with("BEGIN IMMEDIATE").await?;
    let mut instance = Instance::find_by_id(&mut *transaction, instance_id)
        .await?
        .ok_or(Error::NotFound)?;
    let changed = match change {
        MfaMethodsChange::Session(methods) => instance.merge_mfa_configured_methods(methods),
        MfaMethodsChange::Added(method) => instance.add_mfa_configured_method(method),
    };
    if changed {
        Instance::update_mfa_configured_methods(
            &mut *transaction,
            instance_id,
            instance.mfa_configured_methods.as_ref(),
        )
        .await?;
    }
    transaction.commit().await?;
    Ok(changed)
}

#[derive(Serialize)]
pub struct SaveDeviceConfigResponse {
    locations: Vec<Location<Id>>,
    instance: Instance<Id>,
}

/// Drops the in-memory provisioning config after any instance is saved, and removes
/// `provisioning.json` only when the saved instance was enrolled with its token.
/// Errors are logged, never returned, because the instance is already committed.
fn clear_provisioning_after_instance_save(handle: &AppHandle, saved_instance_uuid: &str) {
    let app_state = handle.state::<AppState>();
    match app_state.provisioning_config.lock() {
        Ok(mut provisioning_config) => {
            if provisioning_config.take().is_some() {
                debug!("Cleared in-memory provisioning config after saving an instance");
            }
        }
        Err(_) => warn!("Failed to clear in-memory provisioning config"),
    }

    let Ok(mut provisioning_instance_id) = app_state.provisioning_instance_id.lock() else {
        warn!("Failed to check provisioning instance ID");
        return;
    };
    if provisioning_instance_id.as_deref() == Some(saved_instance_uuid) {
        match handle.path().app_data_dir() {
            Ok(app_data_dir) => {
                if let Err(err) = clear_provisioning_config(&app_data_dir) {
                    warn!(
                        "Failed to remove provisioning config file from {}: {err}",
                        app_data_dir.display()
                    );
                }
            }
            Err(err) => {
                warn!("Failed to resolve app data directory for provisioning cleanup: {err}");
            }
        }
        *provisioning_instance_id = None;
    }
}

#[tauri::command(async)]
pub async fn save_device_config(
    private_key: String,
    response: DeviceConfigResponse,
    handle: AppHandle,
) -> Result<SaveDeviceConfigResponse, Error> {
    persist_device_config(private_key, response, handle).await
}

async fn persist_device_config(
    private_key: String,
    response: DeviceConfigResponse,
    handle: AppHandle,
) -> Result<SaveDeviceConfigResponse, Error> {
    let instance = write_device_config(&DB_POOL, private_key, response).await?;
    apply_device_config(instance, handle).await
}

async fn write_device_config(
    pool: &sqlx::SqlitePool,
    private_key: String,
    response: DeviceConfigResponse,
) -> Result<Instance<Id>, Error> {
    debug!(
        "Saving device configuration with {} locations",
        response.configs.len()
    );

    // The instance, WireGuard keys, and locations must commit together.
    let mut transaction = pool.begin().await?;
    let instance_info = response.instance.ok_or_else(|| {
        Error::ResourceNotFound("instance info in device config response".to_string())
    })?;
    let mut instance = Instance::from(instance_info);
    if response.token.is_some() {
        debug!(
            "The newly saved device config has a polling token, automatic configuration polling \
            will be possible if the core has an enterprise license."
        );
    } else {
        warn!(
            "Missing polling token for instance {}, Core and/or Edge services may need an update, \
            configuration polling won't work",
            instance.name,
        );
    }
    instance.token = response.token;

    debug!("Saving instance {}", instance.name);
    let instance = instance.save(&mut *transaction).await?;
    debug!("Saved instance {}", instance.name);

    let device = response.device.ok_or_else(|| {
        Error::ResourceNotFound("device info in device config response".to_string())
    })?;
    let keys = WireguardKeys::new(instance.id, device.pubkey, private_key);
    debug!("Saving WireGuard keys for instance {}", instance.id);
    keys.save(&mut *transaction).await?;
    for dev_config in response.configs {
        let new_location = into_location(dev_config, instance.id);
        debug!(
            "Saving location {} for instance {}({})",
            new_location.name, instance.name, instance.id
        );
        let new_location = new_location.save(&mut *transaction).await?;
        debug!(
            "Saved location {} for instance {}({})",
            new_location.name, instance.name, instance.id
        );
    }
    transaction.commit().await?;

    info!("Saved WireGuard configuration for local instance {instance}");
    Ok(instance)
}

async fn apply_device_config(
    instance: Instance<Id>,
    handle: AppHandle,
) -> Result<SaveDeviceConfigResponse, Error> {
    clear_provisioning_after_instance_save(&handle, &instance.uuid);

    if Instance::tunnels_disabled(&*DB_POOL).await? {
        disconnect_all_tunnels(&handle).await?;
    }

    let locations = push_service_locations(&instance).await?;

    handle
        .emit(EventKey::InstanceUpdate.into(), ())
        .map_err(tauri_err_to_app_err)?;
    let res = SaveDeviceConfigResponse {
        locations,
        instance,
    };
    reload_tray_menu(&handle).await;

    Ok(res)
}

#[cfg(target_os = "macos")]
async fn push_service_locations(_instance: &Instance<Id>) -> Result<Vec<Location<Id>>, Error> {
    // Nothing here... yet

    Ok(Vec::new())
}

/// Pushes the instance's service locations to the daemon and returns all of its locations.
///
/// Delegates to [`sync_service_locations`] rather than building its own request, so the pushed
/// field set cannot drift from the config-sync path.
#[cfg(not(target_os = "macos"))]
async fn push_service_locations(instance: &Instance<Id>) -> Result<Vec<Location<Id>>, Error> {
    let locations = Location::find_by_instance_id(&*DB_POOL, instance.id, true).await?;
    trace!("Created following locations: {locations:#?}");

    sync_service_locations(&DB_POOL, instance).await?;

    Ok(locations)
}

/// `connected_location_ids` is read once by the caller, so a listing does not take the
/// connections lock per instance.
pub(crate) async fn build_instance_info(
    instance: Instance<Id>,
    connected_location_ids: &[Id],
) -> Result<InstanceInfo<Id>, Error> {
    let locations = Location::find_by_instance_id(&*DB_POOL, instance.id, false).await?;
    let connected = locations
        .iter()
        .any(|location| connected_location_ids.contains(&location.id));
    let keys = WireguardKeys::find_by_instance_id(&*DB_POOL, instance.id)
        .await?
        .ok_or(Error::NotFound)?;
    let device_verification_available = instance.enterprise_enabled && instance.token.is_some();
    Ok(InstanceInfo {
        id: instance.id,
        uuid: instance.uuid,
        name: instance.name,
        url: instance.url,
        proxy_url: instance.proxy_url,
        active: connected,
        pubkey: keys.pubkey,
        client_traffic_policy: instance.client_traffic_policy,
        enterprise_enabled: instance.enterprise_enabled,
        disable_tunnels: instance.disable_tunnels,
        openid_display_name: instance.openid_display_name,
        openid_provider_kind: instance.openid_provider_kind,
        mfa_configured_methods: instance.mfa_configured_methods.map(|json| json.0),
        mfa_capabilities: instance.mfa_capabilities.map(|json| json.0),
        smtp_configured: instance.smtp_configured,
        openid_available: instance.openid_available,
        device_status: instance.device_status,
        device_verification_available,
    })
}

#[tauri::command(async)]
pub async fn all_instances() -> Result<Vec<InstanceInfo<Id>>, Error> {
    debug!("Getting information about all instances.");
    let instances = Instance::all(&*DB_POOL).await?;
    trace!(
        "Found {} instances to return information about.",
        instances.len()
    );
    trace!("Instances found: {instances:#?}");
    let mut instance_info = Vec::new();
    let connection_ids = get_connection_id_by_type(ConnectionType::Location).await;
    for instance in instances {
        instance_info.push(build_instance_info(instance, &connection_ids).await?);
    }
    debug!(
        "Returning information about {} instances",
        instance_info.len()
    );
    trace!("Returning following instances information: {instance_info:#?}");
    Ok(instance_info)
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct LocationInfo {
    pub id: Id,
    pub instance_id: Id,
    pub name: String,
    pub address: String,
    pub endpoint: String,
    pub active: bool,
    pub route_all_traffic: bool,
    pub connection_type: ConnectionType,
    pub pubkey: String,
    pub network_id: Id,
    pub location_mfa_mode: LocationMfaMode,
    pub posture_check_required: bool,
    pub mfa_method: Option<LocationMfaMethod>,
    pub mfa_steps: Vec<LocationMfaStep>,
    pub mfa_step_plan: Vec<LocationMfaMethod>,
    pub auto_connect: bool,
    pub auto_connect_blocked: Option<AutoConnectBlock>,
    pub routes_all_traffic: bool,
}

impl LocationInfo {
    /// Label used in system tray menu.
    pub(crate) fn menu_label(&self) -> String {
        format!(
            "{}: {}",
            if self.active { "Disconnect" } else { "Connect" },
            self.name
        )
    }
}

impl fmt::Display for LocationInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.name)
    }
}

pub(crate) async fn load_auto_connect_context() -> Result<AutoConnectContext, Error> {
    let mut connection = DB_POOL.acquire().await?;
    AutoConnectContext::load(&mut connection).await
}

/// `connected_location_ids` and `auto_connect_context` are read once by the caller, so a listing
/// does not query them per location.
pub(crate) fn build_location_info(
    location: Location<Id>,
    connected_location_ids: &[Id],
    auto_connect_context: &AutoConnectContext,
) -> LocationInfo {
    let mfa_steps = location.effective_mfa_steps();
    let auto_connect_blocked = auto_connect_context.block(&location);
    if location.auto_connect && auto_connect_blocked.is_some() {
        warn!("Location {location} is set to auto-connect while it can't, showing it as off");
    }
    LocationInfo {
        auto_connect: location.auto_connect && auto_connect_blocked.is_none(),
        auto_connect_blocked,
        routes_all_traffic: auto_connect_context.routes_all_traffic(&location),
        id: location.id,
        instance_id: location.instance_id,
        name: location.name,
        address: location.address,
        endpoint: location.endpoint,
        active: connected_location_ids.contains(&location.id),
        route_all_traffic: location.route_all_traffic,
        connection_type: ConnectionType::Location,
        pubkey: location.pubkey,
        network_id: location.network_id,
        location_mfa_mode: location.location_mfa_mode,
        posture_check_required: location.posture_check_required,
        mfa_method: location.mfa_method,
        mfa_steps,
        mfa_step_plan: location.mfa_step_plan.0,
    }
}

#[tauri::command(async)]
pub async fn all_locations(instance_id: Id) -> Result<Vec<LocationInfo>, Error> {
    let Some(instance) = Instance::find_by_id(&*DB_POOL, instance_id).await? else {
        error!(
            "Tried to get all locations for the instance with ID {instance_id}, but the \
            instance was not found."
        );
        return Err(Error::NotFound);
    };
    trace!(
        "Getting information about all locations for instance {}.",
        instance.name
    );
    let locations = Location::find_by_instance_id(&*DB_POOL, instance_id, false).await?;
    trace!(
        "Found {} locations for instance {instance} to return information about.",
        locations.len()
    );
    let active_locations_ids = get_connection_id_by_type(ConnectionType::Location).await;
    let auto_connect_context = load_auto_connect_context().await?;
    let location_info = locations
        .into_iter()
        .map(|location| build_location_info(location, &active_locations_ids, &auto_connect_context))
        .collect::<Vec<_>>();
    trace!(
        "Returning information about {} locations for instance {instance}",
        location_info.len()
    );
    trace!("Locations returned:\n{location_info:#?}");

    Ok(location_info)
}

/// Returns `true` if there is at least one visible (non-service) location across all instances.
/// Shares the same visibility filter as [`all_locations`] (`include_service_locations = false`).
#[tauri::command(async)]
pub async fn has_any_visible_locations() -> Result<bool, Error> {
    trace!("Checking whether any visible locations exist.");
    let instances = Instance::all(&*DB_POOL).await?;
    for instance in &instances {
        let locations = Location::find_by_instance_id(&*DB_POOL, instance.id, false).await?;
        if !locations.is_empty() {
            trace!(
                "Found at least one visible location in instance {}.",
                instance.name
            );
            return Ok(true);
        }
    }
    trace!("No visible locations found.");
    Ok(false)
}

#[derive(Serialize, Debug)]
pub struct LocationInterfaceDetails {
    pub location_id: Id,
    // client interface config
    pub name: String,    // interface name generated from location name
    pub pubkey: String,  // own pubkey of client interface
    pub address: String, // IP within WireGuard network assigned to the client
    pub dns: Option<String>,
    pub listen_port: Option<u32>,
    // peer config
    pub peer_pubkey: String,
    pub peer_endpoint: String,
    pub allowed_ips: String,
    pub persistent_keepalive_interval: Option<u16>,
    pub last_handshake: Option<i64>,
    pub mfa_method: Option<LocationMfaMethod>,
}

#[tauri::command(async)]
pub async fn location_interface_details(
    location_id: Id,
    connection_type: ConnectionType,
) -> Result<LocationInterfaceDetails, Error> {
    match connection_type {
        ConnectionType::Location => get_location_interface_details(location_id, &DB_POOL).await,
        ConnectionType::Tunnel => get_tunnel_interface_details(location_id, &DB_POOL).await,
    }
}

#[tauri::command(async)]
pub async fn update_instance(
    instance_id: Id,
    response: DeviceConfigResponse,
    app_handle: AppHandle,
) -> Result<(), Error> {
    debug!("Received command to update instance with id {instance_id}");
    trace!("Processing following response:\n {response:#?}");
    if let Some(mut instance) = Instance::find_by_id(&*DB_POOL, instance_id).await? {
        debug!("The instance with id {instance_id} to update was found: {instance}");
        // Core deleted the previous token when it issued this one, so it must be kept even if
        // the rest of the update fails.
        if let Some(token) = response.token.as_deref() {
            Instance::update_token(&*DB_POOL, instance_id, token).await?;
        }
        instance.mfa_contract = response
            .instance
            .as_ref()
            .map(mfa_contract_from_instance_info)
            .ok_or_else(|| {
                Error::ResourceNotFound("instance info in device config response".to_string())
            })?;
        let mut transaction = DB_POOL.begin().await?;
        let InstanceUpdate {
            locations_changed,
            auto_connect_disabled,
        } = do_update_instance(&mut transaction, &mut instance, response).await?;
        transaction.commit().await?;
        notify_auto_connect_disabled(&app_handle, &auto_connect_disabled);

        sync_service_locations_best_effort(&DB_POOL, &instance).await;

        if locations_changed {
            if let Err(err) = app_handle.emit(EventKey::InstanceUpdated.into(), ()) {
                error!("Failed to emit instance-updated event: {err}");
            }
        }
        app_handle
            .emit(EventKey::InstanceUpdate.into(), ())
            .map_err(tauri_err_to_app_err)?;
        reload_tray_menu(&app_handle).await;
        Ok(())
    } else {
        error!("Instance to update with id {instance_id} was not found, aborting update");
        Err(Error::NotFound)
    }
}

/// If `datetime` is Some, parses the date string, otherwise returns `DateTime` one hour ago.
pub(crate) fn parse_timestamp(from: Option<String>) -> Result<DateTime<Utc>, Error> {
    Ok(match from {
        Some(from) => DateTime::<Utc>::from_str(&from).map_err(|_| Error::Datetime)?,
        None => Utc::now() - Duration::hours(1),
    })
}

#[tauri::command(async)]
pub async fn location_stats(
    location_id: Id,
    connection_type: ConnectionType,
    from: Option<String>,
) -> Result<Vec<CommonLocationStats<Id>>, Error> {
    trace!("Location stats command received");
    let from = parse_timestamp(from)?.naive_utc();
    let aggregation = crate::get_aggregation(from)?;
    let stats = match connection_type {
        ConnectionType::Location => {
            LocationStats::all_by_location_id(&*DB_POOL, location_id, &from, &aggregation, None)
                .await?
                .into_iter()
                .map(Into::into)
                .collect()
        }
        ConnectionType::Tunnel => {
            TunnelStats::all_by_tunnel_id(&*DB_POOL, location_id, &from, &aggregation)
                .await?
                .into_iter()
                .map(Into::into)
                .collect()
        }
    };

    Ok(stats)
}

#[tauri::command(async)]
pub async fn all_connections(
    location_id: Id,
    connection_type: ConnectionType,
) -> Result<Vec<CommonConnectionInfo>, Error> {
    debug!("Retrieving connections for location {location_id}");
    let connections = match connection_type {
        ConnectionType::Location => ConnectionInfo::all_by_location_id(&*DB_POOL, location_id)
            .await?
            .into_iter()
            .map(Into::into)
            .collect::<Vec<_>>(),
        ConnectionType::Tunnel => TunnelConnectionInfo::all_by_tunnel_id(&*DB_POOL, location_id)
            .await?
            .into_iter()
            .map(Into::into)
            .collect::<Vec<_>>(),
    };
    debug!("Connections retrieved({})", connections.len());
    trace!("Connections found:\n{connections:#?}");
    Ok(connections)
}

#[tauri::command(async)]
pub async fn all_tunnel_connections(location_id: Id) -> Result<Vec<TunnelConnectionInfo>, Error> {
    debug!("Retrieving connections for location {location_id}");
    let connections = TunnelConnectionInfo::all_by_tunnel_id(&*DB_POOL, location_id).await?;
    debug!("Tunnel connections retrieved({})", connections.len());
    trace!("Connections found:\n{connections:#?}");
    Ok(connections)
}

#[tauri::command(async)]
pub async fn active_connection(
    location_id: Id,
    connection_type: ConnectionType,
) -> Result<Option<ActiveConnection>, Error> {
    let name = get_tunnel_or_location_name(location_id, connection_type).await;
    debug!("Checking if there is an active connection for location {name}(ID: {location_id})");
    let connection = find_connection(location_id, connection_type).await;
    if connection.is_some() {
        debug!("Found active connection for location {name}(ID: {location_id})");
    }
    trace!("Connection retrieved:\n{connection:#?}");
    debug!(
        "Active connection information for location {name}(ID: {location_id}) has been found, \
        returning connection information",
    );
    Ok(connection)
}

#[tauri::command(async)]
pub async fn last_connection(
    location_id: Id,
    connection_type: ConnectionType,
) -> Result<Option<CommonConnection<Id>>, Error> {
    let name = get_tunnel_or_location_name(location_id, connection_type).await;

    debug!(
        "Retrieving last connection information for {connection_type} {name}(ID: {location_id})"
    );
    if connection_type == ConnectionType::Location {
        if let Some(connection) = Connection::latest_by_location_id(&*DB_POOL, location_id).await? {
            debug!(
                "Last connection to {connection_type} {name} has been made at {}",
                connection.end
            );
            Ok(Some(connection.into()))
        } else {
            debug!("No previous connections to {connection_type} {name} have been found.");
            Ok(None)
        }
    } else if let Some(connection) =
        TunnelConnection::latest_by_tunnel_id(&*DB_POOL, location_id).await?
    {
        debug!(
            "Last connection to {connection_type} {name} has been made at {}",
            connection.end
        );
        Ok(Some(connection.into()))
    } else {
        debug!("No previous connections to {connection_type} {name} have been found.");
        Ok(None)
    }
}

#[tauri::command(async)]
pub async fn update_location_routing(
    location_id: Id,
    route_all_traffic: bool,
    connection_type: ConnectionType,
    handle: AppHandle,
) -> Result<bool, Error> {
    debug!("Updating location routing {location_id} with {connection_type}");
    let name = get_tunnel_or_location_name(location_id, connection_type).await;

    match connection_type {
        ConnectionType::Location => {
            let auto_connect_disabled =
                Location::update_routing(&DB_POOL, location_id, route_all_traffic).await?;
            debug!("Location routing updated for location {name}(ID: {location_id})");
            handle
                .emit(EventKey::LocationUpdate.into(), ())
                .map_err(tauri_err_to_app_err)?;
            // System Settings connects use the stored profile as-is.
            #[cfg(target_os = "macos")]
            if let Some(location) = Location::find_by_id(&*DB_POOL, location_id).await? {
                let mtu = handle.state::<AppState>().mtu();
                let saved = location
                    .tunnel_configuration(None, mtu, None)
                    .await
                    .and_then(|config| config.save());
                if let Err(err) = saved {
                    warn!("Failed to update system VPN profile for {name}: {err}");
                }
            }
            Ok(auto_connect_disabled)
        }
        ConnectionType::Tunnel => {
            if let Some(mut tunnel) = Tunnel::find_by_id(&*DB_POOL, location_id).await? {
                tunnel.route_all_traffic = route_all_traffic;
                tunnel.save(&*DB_POOL).await?;
                info!("Tunnel routing updated for tunnel {location_id}");
                handle
                    .emit(EventKey::LocationUpdate.into(), ())
                    .map_err(tauri_err_to_app_err)?;
                #[cfg(target_os = "macos")]
                {
                    let mtu = handle.state::<AppState>().mtu();
                    let saved = tunnel
                        .tunnel_configuration(mtu, None)
                        .and_then(|config| config.save());
                    if let Err(err) = saved {
                        warn!("Failed to update system VPN profile for {name}: {err}");
                    }
                }
                Ok(false)
            } else {
                error!("Couldn't update tunnel routing: tunnel with id {location_id} not found.");
                Err(Error::NotFound)
            }
        }
    }
}

#[tauri::command(async)]
pub async fn set_location_mfa_step_plan(
    location_id: Id,
    mfa_step_plan: Vec<LocationMfaMethod>,
    handle: AppHandle,
) -> Result<(), Error> {
    debug!("Received command to set MFA step plan for location {location_id}");
    Location::set_mfa_step_plan(&DB_POOL, location_id, mfa_step_plan).await?;
    debug!("MFA step plan updated for location (ID: {location_id})");
    handle
        .emit(EventKey::LocationUpdate.into(), ())
        .map_err(tauri_err_to_app_err)?;
    Ok(())
}

#[tauri::command(async)]
pub async fn set_location_auto_connect(
    location_id: Id,
    auto_connect: bool,
    handle: AppHandle,
) -> Result<(), Error> {
    debug!("Received command to set auto-connect {auto_connect} for location {location_id}");
    Location::set_auto_connect(&DB_POOL, location_id, auto_connect).await?;
    debug!("Auto-connect updated for location (ID: {location_id})");
    handle
        .emit(EventKey::LocationUpdate.into(), ())
        .map_err(tauri_err_to_app_err)?;
    Ok(())
}

#[cfg(target_os = "macos")]
#[tauri::command(async)]
pub async fn delete_instance(instance_id: Id, handle: AppHandle) -> Result<(), Error> {
    let app_state = handle.state::<AppState>();
    let mut transaction = DB_POOL.begin().await?;

    let Some(instance) = Instance::find_by_id(&mut *transaction, instance_id).await? else {
        error!("Couldn't delete instance: instance with ID {instance_id} could not be found.");
        return Err(Error::NotFound);
    };
    debug!("The instance that is being deleted has been identified as {instance}");

    let instance_locations =
        Location::find_by_instance_id(&mut *transaction, instance_id, false).await?;
    if !instance_locations.is_empty() {
        debug!(
            "Found locations associated with the instance {instance}, closing their connections."
        );
    }
    for location in instance_locations {
        if let Some(_connection) = app_state
            .remove_connection(location.id, ConnectionType::Location)
            .await
        {
            let result = location.stop_vpn_tunnel();
            error!("stop_tunnel() for location returned {result:?}");
            if !result {
                return Err(Error::InternalError("Error from tunnel".into()));
            }
            location.remove_config();
        }
    }

    let was_disabled = Instance::tunnels_disabled(&*DB_POOL).await?;
    instance.delete(&mut *transaction).await?;

    transaction.commit().await?;

    if was_disabled && !Instance::tunnels_disabled(&*DB_POOL).await? {
        TunnelsEnabledPayload::emit(&handle);
    }

    reload_tray_menu(&handle).await;

    configure_tray_icon(&handle).await?;

    handle
        .emit(EventKey::InstanceUpdate.into(), ())
        .map_err(tauri_err_to_app_err)?;
    info!("Successfully deleted instance {instance}.");
    Ok(())
}

#[cfg(not(target_os = "macos"))]
#[tauri::command(async)]
pub async fn delete_instance(instance_id: Id, handle: AppHandle) -> Result<(), Error> {
    debug!("Deleting instance with ID {instance_id}");
    let app_state = handle.state::<AppState>();
    let mut client = DAEMON_CLIENT.clone();
    let mut transaction = DB_POOL.begin().await?;

    let Some(instance) = Instance::find_by_id(&mut *transaction, instance_id).await? else {
        error!("Couldn't delete instance: instance with ID {instance_id} could not be found.");
        return Err(Error::NotFound);
    };
    debug!("The instance that is being deleted has been identified as {instance}");

    let instance_locations =
        Location::find_by_instance_id(&mut *transaction, instance_id, false).await?;
    if !instance_locations.is_empty() {
        debug!(
            "Found locations associated with the instance {instance}, closing their connections."
        );
    }
    for location in instance_locations {
        if let Some(connection) = app_state
            .remove_connection(location.id, ConnectionType::Location)
            .await
        {
            debug!("Found active connection for location {location}, closing...");
            let request = RemoveInterfaceRequest {
                interface_name: connection.interface_name.clone(),
                endpoint: location.endpoint.clone(),
            };
            client.remove_interface(request).await.map_err(|status| {
                error!(
                    "Error occurred while removing interface {} for location {location}, \
                    status: {status}",
                    connection.interface_name
                );
                Error::InternalError(format!(
                    "There was an error while removing interface for location {location}, \
                    error message: {}. Check logs for more details.",
                    status.message()
                ))
            })?;
            info!(
                "The connection to location {location} has been closed, as it was associated \
                with the instance {instance} that is being deleted."
            );
        }
    }
    let was_disabled = Instance::tunnels_disabled(&*DB_POOL).await?;
    instance.delete(&mut *transaction).await?;

    transaction.commit().await?;

    if was_disabled && !Instance::tunnels_disabled(&*DB_POOL).await? {
        TunnelsEnabledPayload::emit(&handle);
    }

    client
        .delete_service_locations(DeleteServiceLocationsRequest {
            instance_id: instance.uuid.clone(),
        })
        .await
        .map_err(|err| {
            error!(
                "Error while deleting service locations from the daemon for instance {}({}): {err}",
                instance.name, instance.id,
            );
            Error::InternalError(err.to_string())
        })?;

    reload_tray_menu(&handle).await;

    configure_tray_icon(&handle).await?;

    handle
        .emit(EventKey::InstanceUpdate.into(), ())
        .map_err(tauri_err_to_app_err)?;
    info!("Successfully deleted instance {instance}.");
    Ok(())
}

#[tauri::command]
pub fn parse_tunnel_config(filename: &str, config: &str) -> Result<Tunnel, Error> {
    debug!("Parsing config file");
    let tunnel_config = parse_wireguard_config(filename, config).map_err(|error| {
        error!("{error}");
        Error::ConfigParseError(error.to_string())
    })?;
    info!("Config file parsed");
    Ok(tunnel_config)
}

#[tauri::command(async)]
pub async fn update_tunnel(mut tunnel: Tunnel<Id>, handle: AppHandle) -> Result<(), Error> {
    Instance::ensure_tunnels_enabled(&*DB_POOL).await?;
    debug!("Received tunnel configuration to update: {tunnel}");
    tunnel.save(&*DB_POOL).await?;
    info!("The tunnel {tunnel} configuration has been updated.");
    handle
        .emit(EventKey::LocationUpdate.into(), ())
        .map_err(tauri_err_to_app_err)?;
    Ok(())
}

#[tauri::command(async)]
pub async fn save_tunnel(tunnel: Tunnel<NoId>, handle: AppHandle) -> Result<(), Error> {
    Instance::ensure_tunnels_enabled(&*DB_POOL).await?;
    debug!("Received tunnel configuration to save: {tunnel}");
    let tunnel = tunnel.save(&*DB_POOL).await?;
    info!("The tunnel {tunnel} configuration has been saved.");
    handle
        .emit(EventKey::LocationUpdate.into(), ())
        .map_err(tauri_err_to_app_err)?;
    Ok(())
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct TunnelInfo<I = NoId> {
    pub id: I,
    pub name: String,
    pub address: String,
    pub endpoint: String,
    pub active: bool,
    pub route_all_traffic: bool,
    pub connection_type: ConnectionType,
}

#[tauri::command(async)]
pub async fn all_tunnels() -> Result<Vec<TunnelInfo<Id>>, Error> {
    // Soft-hide: report no tunnels (rather than erroring) so callers render an empty
    // list. Mutating/connecting commands hard-refuse via `ensure_tunnels_enabled`.
    if Instance::tunnels_disabled(&*DB_POOL).await? {
        return Ok(Vec::new());
    }
    trace!("Getting information about all tunnels");

    let tunnels = Tunnel::all(&*DB_POOL).await?;
    trace!("Found ({}) tunnels to get information about", tunnels.len());
    let mut tunnel_info = Vec::new();
    let active_tunnel_ids = get_connection_id_by_type(ConnectionType::Tunnel).await;

    for tunnel in tunnels {
        tunnel_info.push(TunnelInfo {
            id: tunnel.id,
            name: tunnel.name,
            address: tunnel.address,
            endpoint: tunnel.endpoint,
            route_all_traffic: tunnel.route_all_traffic,
            active: active_tunnel_ids.contains(&tunnel.id),
            connection_type: ConnectionType::Tunnel,
        });
    }

    trace!(
        "Returning information about all ({}) tunnels",
        tunnel_info.len()
    );
    Ok(tunnel_info)
}

#[tauri::command(async)]
pub async fn tunnel_details(tunnel_id: Id) -> Result<Tunnel<Id>, Error> {
    Instance::ensure_tunnels_enabled(&*DB_POOL).await?;
    debug!("Retrieving details about tunnel with ID {tunnel_id}.");

    if let Some(tunnel) = Tunnel::find_by_id(&*DB_POOL, tunnel_id).await? {
        debug!("The tunnel {tunnel} has been found, returning its details.");
        Ok(tunnel)
    } else {
        error!("Tunnel with ID {tunnel_id} not found, cannot retrieve its details.");
        Err(Error::NotFound)
    }
}

#[tauri::command(async)]
pub async fn delete_tunnel(tunnel_id: Id, handle: AppHandle) -> Result<(), Error> {
    debug!("Deleting tunnel with ID {tunnel_id}");
    let app_state = handle.state::<AppState>();
    let mut transaction = DB_POOL.begin().await?;

    let Some(tunnel) = Tunnel::find_by_id(&mut *transaction, tunnel_id).await? else {
        error!("The tunnel to delete with ID {tunnel_id} could not be found, cannot delete.");
        return Err(Error::NotFound);
    };
    debug!(
        "The tunnel to delete with ID {tunnel_id} has been identified as {tunnel}, proceeding \
        with deletion."
    );
    #[allow(unused_variables)]
    if let Some(connection) = app_state
        .remove_connection(tunnel_id, ConnectionType::Tunnel)
        .await
    {
        debug!(
            "Found active connection for tunnel {tunnel} which is being deleted, closing the \
            connection."
        );

        #[cfg(target_os = "macos")]
        {
            tunnel.remove_config();
        }

        #[cfg(not(target_os = "macos"))]
        {
            if let Some(pre_down) = &tunnel.pre_down {
                debug!(
                    "Executing defined PreDown command before removing the interface {} for the \
                    tunnel {tunnel}: {pre_down}",
                    connection.interface_name
                );
                let _ = execute_command(pre_down);
                info!(
                    "Executed defined PreDown command before removing the interface {} for the \
                    tunnel {tunnel}: {pre_down}",
                    connection.interface_name
                );
            }
            let request = RemoveInterfaceRequest {
                interface_name: connection.interface_name.clone(),
                endpoint: tunnel.endpoint.clone(),
            };
            DAEMON_CLIENT
                .clone()
                .remove_interface(request)
                .await
                .map_err(|status| {
                    error!(
                        "An error occurred while removing interface {} for tunnel {tunnel}, \
                        status: {status}",
                        connection.interface_name
                    );
                    Error::InternalError(format!(
                        "An error occurred while removing interface {} for tunnel {tunnel}, error \
                        message: {}. Check logs for more details.",
                        connection.interface_name,
                        status.message()
                    ))
                })?;
            info!(
                "Network interface {} has been removed and the connection to tunnel {tunnel} has been \
            closed.",
                connection.interface_name
            );
            if let Some(post_down) = &tunnel.post_down {
                debug!(
                    "Executing defined PostDown command after removing the interface {} for the \
                tunnel {tunnel}: {post_down}",
                    connection.interface_name
                );
                let _ = execute_command(post_down);
                info!(
                    "Executed defined PostDown command after removing the interface {} for the \
                tunnel {tunnel}: {post_down}",
                    connection.interface_name
                );
            }
        }
    }
    tunnel.delete(&mut *transaction).await?;

    transaction.commit().await?;

    handle
        .emit(EventKey::LocationUpdate.into(), ())
        .map_err(tauri_err_to_app_err)?;

    info!("Successfully deleted tunnel {tunnel}");
    Ok(())
}

#[tauri::command]
pub fn open_link(link: &str) -> Result<(), Error> {
    match webbrowser::open(link) {
        Ok(()) => Ok(()),
        Err(e) => Err(Error::CommandError(e.to_string())),
    }
}

#[derive(Serialize, Deserialize, Debug)]
pub struct AppVersionInfo {
    pub version: String,
    pub release_date: String,
    pub release_notes_url: String,
    pub update_url: String,
    pub summary: Option<String>,
}

fn reported_app_version(package_version: &str) -> String {
    defguard_client_core::version::select_reported_app_version(
        package_version,
        option_env!("DEFGUARD_CLIENT_BUILD_VERSION"),
    )
}

#[tauri::command]
#[must_use]
pub fn get_client_build_version() -> String {
    reported_app_version(defguard_client_core::version::PKG_VERSION)
}

#[tauri::command(async)]
pub async fn get_latest_app_version(handle: AppHandle) -> Result<AppVersionInfo, Error> {
    let app_version = reported_app_version(&handle.package_info().version.to_string());
    let operating_system = env::consts::OS;

    let mut request_data = HashMap::new();
    request_data.insert("product", UPDATE_CHECK_PRODUCT);
    request_data.insert("client_version", &app_version);
    request_data.insert("operating_system", operating_system);

    debug!(
        "Fetching latest application version, client metadata: current version: {app_version} \
        and operating system: {operating_system}"
    );

    let client = reqwest::Client::new();
    let res = client
        .post(UPDATE_CHECK_URL)
        .json(&request_data)
        .send()
        .await;

    if let Ok(response) = res {
        let response_json = response.json::<AppVersionInfo>().await;

        let response = response_json.map_err(|err| {
            error!("Failed to deserialize latest application version response {err}");
            Error::CommandError(err.to_string())
        })?;

        info!(
            "The latest release version of the application available for download is {}, it was \
            released on {}.",
            response.version, response.release_date
        );
        Ok(response)
    } else {
        let err = res.err().unwrap();
        error!("Failed to fetch latest application version {err}");
        Err(Error::CommandError(err.to_string()))
    }
}

/// Whether `start_update` can install updates in place in this build.
#[tauri::command]
pub fn can_install_update(handle: AppHandle) -> bool {
    #[cfg(windows)]
    {
        let _ = handle;
        true
    }
    #[cfg(all(target_os = "macos", feature = "macos_installer"))]
    {
        crate::self_update::available(&handle)
    }
    #[cfg(not(any(windows, all(target_os = "macos", feature = "macos_installer"))))]
    {
        let _ = handle;
        false
    }
}

/// Returns the version being installed; the app then quits or restarts.
#[tauri::command(async)]
pub async fn start_update(handle: AppHandle) -> Result<String, Error> {
    #[cfg(windows)]
    {
        let version = DAEMON_CLIENT
            .clone()
            .start_update(())
            .await
            .map_err(|status| {
                error!("The service failed to start the update: {status}");
                Error::CommandError(status.message().to_string())
            })?
            .into_inner()
            .version;
        info!("The service is installing version {version}, quitting the application.");
        // The service relaunches the app once the installer is done.
        after_response(move || handle.exit(0));
        Ok(version)
    }
    #[cfg(all(target_os = "macos", feature = "macos_installer"))]
    {
        let version = crate::self_update::install(&handle).await?;
        info!("Installed version {version}, restarting the application.");
        after_response(move || handle.restart());
        Ok(version)
    }
    #[cfg(not(any(windows, all(target_os = "macos", feature = "macos_installer"))))]
    {
        let _ = handle;
        Err(Error::CommandError(
            "Automatic updates are not supported in this build".into(),
        ))
    }
}

/// Lets the UI receive the response first.
#[cfg(any(windows, all(target_os = "macos", feature = "macos_installer")))]
fn after_response(action: impl FnOnce() + Send + 'static) {
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        action();
    });
}

#[tauri::command]
pub fn command_get_app_config(app_state: State<'_, AppState>) -> Result<AppConfig, Error> {
    debug!("Running command get app config.");
    let res = app_state.app_config.lock().unwrap().clone();
    trace!("Returning config: {res:?}");
    Ok(res)
}

#[tauri::command(async)]
pub async fn command_set_app_config(
    config_patch: AppConfigPatch,
    emit_event: bool,
    app_handle: AppHandle,
) -> Result<AppConfig, Error> {
    let app_state = app_handle.state::<AppState>();
    debug!("Command set app config received.");
    trace!("Command payload: {config_patch:?}");
    let res = {
        let mut app_config = app_state.app_config.lock().unwrap();
        app_config.apply(config_patch);
        let config_dir = app_handle
            .path()
            .app_data_dir()
            .expect("Failed to access app data");
        app_config.save(&config_dir);
        app_config.clone()
    };
    info!("Config changed successfully");
    if emit_event {
        match app_handle.emit(EventKey::ApplicationConfigChanged.into(), ()) {
            Ok(()) => debug!("Config changed event emitted successfully"),
            Err(err) => {
                error!("Failed to emit config change event. Reason: {err}");
            }
        }
    }
    Ok(res)
}

#[tauri::command]
pub fn get_provisioning_config(
    app_state: State<'_, AppState>,
) -> Result<Option<ProvisioningConfig>, Error> {
    debug!("Running command get_provisioning_config.");
    let res = app_state
        .provisioning_config
        .lock()
        .map_err(|_err| {
            error!("Failed to acquire lock on client provisioning config");
            Error::StateLockFail
        })?
        .clone();
    trace!("Returning config: {res:?}");
    Ok(res)
}

#[tauri::command]
pub fn take_pending_add_instance(
    app_state: State<'_, AppState>,
) -> Result<Option<AddInstancePayload>, Error> {
    debug!("Running command take_pending_add_instance.");
    let pending = app_state
        .pending_add_instance
        .lock()
        .map_err(|_err| {
            error!("Failed to acquire lock on pending add-instance deep link");
            Error::StateLockFail
        })?
        .take();
    Ok(pending)
}

#[tauri::command]
#[must_use]
pub fn get_platform_header() -> String {
    construct_platform_header()
}

#[tauri::command(async)]
pub async fn get_posture_data() -> Result<DevicePostureData, Error> {
    debug!("Received a command to prepare posture report");
    defguard_client_posture::get_posture_data().await
}

#[derive(Debug, Serialize)]
pub struct ActiveConnectionSummary {
    pub id: Id,
    pub name: String,
    pub connection_type: ConnectionType,
}

#[tauri::command(async)]
pub async fn all_active_connections() -> Result<Vec<ActiveConnectionSummary>, Error> {
    debug!("Getting information about all active connections.");
    let connections = ACTIVE_CONNECTIONS.lock().await;
    let mut result = Vec::with_capacity(connections.len());
    for conn in connections.iter() {
        if conn.connection_type == ConnectionType::Location {
            match Location::find_by_id(&*DB_POOL, conn.location_id).await? {
                Some(location) if location.is_service_location() => continue,
                None => continue,
                _ => {}
            }
        }
        let name = get_tunnel_or_location_name(conn.location_id, conn.connection_type).await;
        result.push(ActiveConnectionSummary {
            id: conn.location_id,
            name,
            connection_type: conn.connection_type,
        });
    }
    debug!("Returning {} active connections", result.len());
    Ok(result)
}

/// Returned by the `enrollment_start` Tauri command.
#[derive(Clone, Debug, Serialize)]
pub struct EnrollmentStartResult {
    pub session_id: String,
    pub user: InitialUserInfo,
    pub admin: AdminInfo,
    pub settings: EnrollmentSettings,
    pub instance: ProtoInstanceInfo,
    pub deadline_timestamp: i64,
    pub final_page_content: String,
}

#[tauri::command(async)]
pub async fn enrollment_start(
    proxy_url: String,
    token: String,
    state: State<'_, AppState>,
) -> Result<EnrollmentStartResult, String> {
    debug!("Starting enrollment at {proxy_url}");
    let uses_provisioning_token = if let Ok(provisioning_config) = state.provisioning_config.lock()
    {
        provisioning_config
            .as_ref()
            .is_some_and(|config| config.enrollment_token == token)
    } else {
        warn!("Failed to read in-memory provisioning config");
        false
    };
    let url = Url::parse(&proxy_url).map_err(|e| format!("Invalid proxy URL: {e}"))?;
    let (session, response) = enrollment::enrollment_start(url, token)
        .await
        .map_err(err_to_json)?;
    let session_uuid = Uuid::new_v4();
    let session_id = session_uuid.to_string();
    state
        .enrollment_sessions
        .lock()
        .expect("enrollment_sessions mutex poisoned")
        .insert(session_uuid, session);
    let login = response
        .user
        .as_ref()
        .map_or("<unknown>", |u| u.login.as_str());
    info!("Enrollment started for user {login}, session {session_id}");
    let provisioning_instance_id = response
        .instance
        .as_ref()
        .map(|instance| instance.id.clone());
    let user = response
        .user
        .ok_or_else(|| "Proxy did not return user info".to_string())?;
    let admin = response
        .admin
        .ok_or_else(|| "Proxy did not return admin info".to_string())?;
    let settings = response
        .settings
        .ok_or_else(|| "Proxy did not return enrollment settings".to_string())?;
    let instance = response
        .instance
        .ok_or_else(|| "Proxy did not return instance info".to_string())?;
    if uses_provisioning_token {
        if let Some(instance_id) = provisioning_instance_id {
            match state.provisioning_instance_id.lock() {
                Ok(mut provisioning_instance_id) => *provisioning_instance_id = Some(instance_id),
                Err(_) => warn!("Failed to remember provisioning instance id"),
            }
        }
    }
    Ok(EnrollmentStartResult {
        session_id,
        user,
        admin,
        settings,
        instance,
        deadline_timestamp: response.deadline_timestamp,
        final_page_content: response.final_page_content,
    })
}

/// Registers a device, saves its configuration, and attempts attestation before returning.
#[tauri::command(async)]
pub async fn enrollment_create_device(
    session_id: String,
    name: String,
    pubkey: String,
    private_key: String,
    state: State<'_, AppState>,
    handle: AppHandle,
) -> Result<(), String> {
    debug!("Enrolling device \"{name}\"");
    let session = get_enrollment_session(&state, &session_id).inspect_err(|_| {
        warn!("Cannot enroll device \"{name}\": enrollment session unavailable");
    })?;
    register_and_save_device(
        || &DB_POOL,
        session.clone(),
        name,
        pubkey,
        private_key,
        |instance| async move { apply_device_config(instance, handle).await.map(|_| ()) },
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        |instance_id, core_device_id| async move {
            #[cfg(not(target_os = "macos"))]
            let backend = DAEMON_CLIENT.clone();
            #[cfg(target_os = "macos")]
            let backend = defguard_client_device_attestation::IdentityBackend::AppAttest;
            attest_device(&session, &DB_POOL, instance_id, core_device_id, backend).await
        },
    )
    .await
}

async fn register_and_save_device<'a>(
    pool: impl FnOnce() -> &'a sqlx::SqlitePool,
    session: enrollment::EnrollmentSession,
    name: String,
    pubkey: String,
    private_key: String,
    apply: impl AsyncFnOnce(Instance<Id>) -> Result<(), Error>,
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    attest: impl AsyncFnOnce(Id, Id) -> AttestationOutcome,
) -> Result<(), String> {
    let config = enrollment::enrollment_create_device(session, name.clone(), pubkey.clone())
        .await
        .inspect_err(|err| match err {
            enrollment::EnrollmentError::TokenExpired => {
                warn!(
                "Registration rejected for device \"{name}\": enrollment token invalid or expired"
            );
            }
            enrollment::EnrollmentError::ProxyError { status, .. }
                if (400..500).contains(status) =>
            {
                warn!("Registration rejected for device \"{name}\": proxy HTTP {status}");
            }
            enrollment::EnrollmentError::ProxyError { status, .. } => {
                error!("Registration failed for device \"{name}\": proxy HTTP {status}");
            }
            enrollment::EnrollmentError::NetworkError { .. } => {
                error!("Registration failed for device \"{name}\": network error");
            }
            _ => error!(
                "Registration failed for device \"{name}\": invalid enrollment request or response"
            ),
        })
        .map_err(err_to_json)?;

    // Use only the ID returned by Core for the WireGuard key submitted by this command.
    // Older servers or inconsistent responses can leave us without an attestation target.
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    let core_device_id = config.device.as_ref().and_then(|device| {
        if device.pubkey != pubkey {
            warn!("Core returned a different WireGuard public key for device \"{name}\" (device ID {})", device.id);
            None
        } else if device.id > 0 {
            Some(device.id)
        } else {
            None
        }
    });
    info!("Core accepted registration for device \"{name}\"");
    debug!("Saving local configuration for device \"{name}\"");
    let instance_id = async {
        let instance = write_device_config(pool(), private_key, config).await?;
        let instance_id = instance.id;
        apply(instance).await?;
        Ok::<_, Error>(instance_id)
    }
    .await
    .inspect_err(|_| error!("Could not complete configuration save for device \"{name}\""))
    .map_err(|error| error.to_string())?;
    info!("Enrolled device \"{name}\" as local instance {instance_id}");

    // The SQLite transaction is committed before any identity or remote attestation operation.
    // A failed attestation leaves the saved WireGuard configuration usable.
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    if let Some(core_device_id) = core_device_id {
        attest(instance_id, core_device_id).await;
    } else {
        debug!(
            "Skipping attestation for local instance {instance_id} without a matching Core device"
        );
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    debug!("Skipping attestation for local instance {instance_id}: unsupported platform");
    Ok(())
}

#[tauri::command(async)]
pub async fn enrollment_activate_user(
    session_id: String,
    password: Option<String>,
    phone_number: Option<String>,
    state: State<'_, AppState>,
) -> Result<(), String> {
    debug!("Activating user");
    let session = get_enrollment_session(&state, &session_id)?;
    enrollment::enrollment_activate_user(session, password, phone_number)
        .await
        .map_err(err_to_json)?;
    info!("User activated");
    Ok(())
}

#[tauri::command(async)]
pub async fn enrollment_register_mfa_start(
    session_id: String,
    method: String,
    state: State<'_, AppState>,
) -> Result<CodeMfaSetupStartResponse, String> {
    debug!("Starting MFA setup");
    let session = get_enrollment_session(&state, &session_id)?;
    enrollment::enrollment_register_mfa_start(session, method)
        .await
        .map_err(err_to_json)
}

#[tauri::command(async)]
pub async fn enrollment_register_mfa_finish(
    session_id: String,
    code: String,
    method: String,
    state: State<'_, AppState>,
) -> Result<CodeMfaSetupFinishResponse, String> {
    debug!("Finishing MFA setup");
    let session = get_enrollment_session(&state, &session_id)?;
    enrollment::enrollment_register_mfa_finish(session, code, method)
        .await
        .map_err(err_to_json)
}

#[tauri::command(async)]
pub async fn enrollment_network_info(
    session_id: String,
    pubkey: String,
    state: State<'_, AppState>,
) -> Result<DeviceConfigResponse, String> {
    info!("Fetching network info");
    let session = get_enrollment_session(&state, &session_id)?;
    enrollment::enrollment_network_info(session, pubkey)
        .await
        .map_err(err_to_json)
}

#[tauri::command(async)]
pub async fn enrollment_finish(
    session_id: String,
    state: State<'_, AppState>,
) -> Result<(), String> {
    debug!("Finishing enrollment");
    let session = {
        let uid = Uuid::parse_str(&session_id).map_err(|e| format!("Invalid session ID: {e}"))?;
        let mut sessions = state
            .enrollment_sessions
            .lock()
            .expect("enrollment_sessions mutex poisoned");
        sessions
            .remove(&uid)
            .ok_or_else(|| "Enrollment session not found".to_string())?
    };
    enrollment::enrollment_finish(session);
    info!("Enrollment finished, session {session_id} removed");
    Ok(())
}

#[derive(Clone, Serialize)]
pub struct MfaErrorPayload {
    pub error: String,
}

enum MfaTaskOutcome {
    Completed {
        preshared_key: String,
    },
    Advanced {
        next_step: u32,
        token: Option<String>,
    },
}

fn cleanup_mfa_route_for_outcome(
    state: &AppState,
    session_route: Option<(&str, &Arc<MfaAuthSession>)>,
    outcome: &Result<MfaTaskOutcome, mfa::MfaError>,
) -> bool {
    let should_cleanup = match outcome {
        Ok(MfaTaskOutcome::Completed { .. }) => true,
        Ok(MfaTaskOutcome::Advanced { .. }) => false,
        Err(error) => mfa_error_is_terminal(error),
    };
    let Some((token, route)) = session_route.filter(|_| should_cleanup) else {
        return false;
    };
    forget_mfa_auth_session_if_current(state, token, route)
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct MfaStepAdvancedPayload {
    next_step: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    token: Option<String>,
}

fn classify_mfa_response(
    response: mfa::MfaFinishResponse,
    contract: MfaContract,
) -> Result<MfaTaskOutcome, mfa::MfaError> {
    let outcome = match (contract, response) {
        (MfaContract::Legacy, mfa::MfaFinishResponse::Legacy { preshared_key }) => {
            return Ok(MfaTaskOutcome::Completed { preshared_key });
        }
        (MfaContract::MultiStep, mfa::MfaFinishResponse::MultiStep { result }) => result.outcome,
        (MfaContract::MultiStep, mfa::MfaFinishResponse::Legacy { .. })
        | (MfaContract::Legacy, mfa::MfaFinishResponse::MultiStep { .. }) => {
            return Err(mfa::MfaError::Other {
                message: "MFA finish response did not match the selected contract".into(),
            });
        }
    };

    match outcome {
        Some(mfa_step_result::Outcome::Advanced(advanced)) => Ok(MfaTaskOutcome::Advanced {
            next_step: advanced.next_step,
            token: None,
        }),
        Some(mfa_step_result::Outcome::Completed(completed)) => Ok(MfaTaskOutcome::Completed {
            preshared_key: completed.preshared_key,
        }),
        Some(mfa_step_result::Outcome::AwaitingExternal(_)) => Err(mfa::MfaError::Other {
            message: "The server returned an unexpected verification state".to_string(),
        }),
        None => Err(mfa::MfaError::Other {
            message: "MFA flow response did not include an outcome".into(),
        }),
    }
}

fn classify_fido2_response(
    response: mfa::MfaFinishResponse,
    token: String,
    contract: MfaContract,
) -> Result<MfaTaskOutcome, mfa::MfaError> {
    match classify_mfa_response(response, contract)? {
        MfaTaskOutcome::Advanced { next_step, .. } => Ok(MfaTaskOutcome::Advanced {
            next_step,
            token: Some(token),
        }),
        outcome @ MfaTaskOutcome::Completed { .. } => Ok(outcome),
    }
}

/// Bring up a location connection once MFA has passed, with the preshared key
/// obtained from the handshake. Keeps the preshared key inside the backend - it
/// is never returned to or emitted at the frontend. None is for the methods the
/// client verifies on its own, which have no proxy session to issue a key.
async fn connect_after_mfa(
    location_id: Id,
    preshared_key: Option<String>,
    handle: &AppHandle,
) -> Result<(), String> {
    let location = Location::find_by_id(&*DB_POOL, location_id)
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "Location not found".to_string())?;
    connect_location_with_psk(location, preshared_key, handle)
        .await
        // Distinct prefix so the frontend can tell a post-MFA connection
        // failure apart from an MFA/auth failure.
        .map_err(|e| format!("VPN connection failed: {e}"))
}

/// Map the frontend MFA method string to the proto `MfaMethod` enum the proxy
/// expects on the wire (a numeric enum, not a string).
fn parse_mfa_method(method: &str) -> Result<MfaMethod, String> {
    match method {
        "totp" => Ok(MfaMethod::Totp),
        "email" => Ok(MfaMethod::Email),
        "oidc" => Ok(MfaMethod::Oidc),
        "biometric" => Ok(MfaMethod::Biometric),
        "mobileapprove" => Ok(MfaMethod::MobileApprove),
        "fido2" => Ok(MfaMethod::Fido2),
        other => Err(format!("Unsupported MFA method: {other}")),
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MfaBeginStepResponse {
    token: String,
    challenge: Option<String>,
    step_attempt_id: Option<String>,
    credential_ids: Vec<String>,
}

enum MfaBeginStepInput {
    Start(Box<mfa::MfaStartRequest>),
    Continue(String),
}

fn mfa_contract_for_session(
    instance_contract: MfaContract,
    existing_session: Option<&MfaAuthSession>,
) -> MfaContract {
    existing_session.map_or(instance_contract, |session| session.contract)
}

/// Legacy sessions are bound to one method, so switching methods starts a new session.
fn reusable_mfa_continuation_token(
    mfa_contract: MfaContract,
    token: Option<String>,
) -> Option<String> {
    token.filter(|_| mfa_contract == MfaContract::MultiStep)
}

fn ensure_fido2_supported(contract: MfaContract) -> Result<(), mfa::MfaError> {
    if contract == MfaContract::Legacy {
        return Err(mfa::MfaError::Other {
            message: "FIDO2 requires the multi-step MFA contract".into(),
        });
    }
    Ok(())
}

async fn begin_mfa_step(
    contract: MfaContract,
    proxy_url: Url,
    method: MfaMethod,
    input: MfaBeginStepInput,
    instance_id: Id,
) -> Result<MfaBeginStepResponse, mfa::MfaError> {
    if method == MfaMethod::Fido2 {
        ensure_fido2_supported(contract)?;
    }
    match input {
        MfaBeginStepInput::Start(request) => {
            let response = mfa::mfa_start(contract, proxy_url, *request, async move |challenge| {
                defguard_client_posture::possession::solve(instance_id, challenge).await
            })
            .await?;
            Ok(MfaBeginStepResponse {
                token: response.token,
                challenge: response.first_step.challenge,
                step_attempt_id: response.first_step.step_attempt_id,
                credential_ids: response.first_step.credential_ids,
            })
        }
        MfaBeginStepInput::Continue(token) => {
            if contract != MfaContract::MultiStep {
                return Err(mfa::MfaError::Other {
                    message: "The legacy MFA contract does not support step start".into(),
                });
            }
            let response = mfa::mfa_step_start(proxy_url, token.clone(), method).await?;
            Ok(MfaBeginStepResponse {
                token,
                challenge: response.challenge,
                step_attempt_id: response.step_attempt_id,
                credential_ids: response.credential_ids,
            })
        }
    }
}

/// Builds the MFA start request from the method plan and device data.
async fn mfa_start_request(
    instance_id: Id,
    location_id: Id,
    step_methods: &[MfaMethod],
) -> Result<mfa::MfaStartRequest, String> {
    if step_methods.is_empty() {
        return Err("MFA method plan is empty".to_string());
    }
    let keys = WireguardKeys::find_by_instance_id(&*DB_POOL, instance_id)
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "WireGuard keys not found".to_string())?;
    let location = Location::find_by_id(&*DB_POOL, location_id)
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "Location not found".to_string())?;
    if location.instance_id != instance_id {
        return Err("Location does not belong to the instance".into());
    }
    // FIXME: ugly struct
    ConnectionTarget::Location(location.clone())
        .ensure_no_route_conflict(&DB_POOL, None)
        .await
        .map_err(|err| err.to_string())?;
    let posture_data = if location.posture_check_required {
        Some(
            defguard_client_posture::get_posture_data()
                .await
                .map_err(|e| format!("Failed to collect posture data: {e}"))?,
        )
    } else {
        None
    };
    Ok(mfa::MfaStartRequest {
        location_id: location.network_id,
        pubkey: keys.pubkey,
        posture_data,
        selected_methods: step_methods.to_vec(),
    })
}

#[tauri::command(async)]
pub async fn mfa_begin_step(
    instance_id: Id,
    location_id: Id,
    method: String,
    step_plan: Vec<String>,
    token: Option<String>,
    state: State<'_, AppState>,
) -> Result<MfaBeginStepResponse, String> {
    debug!("Beginning MFA step for location {location_id}");
    let method = parse_mfa_method(&method)?;
    let instance = Instance::find_by_id(&*DB_POOL, instance_id)
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "Instance not found".to_string())?;
    let existing = token
        .as_deref()
        .map(|token| get_mfa_auth_session(&state, token, instance_id, location_id))
        .transpose()?;
    let contract = mfa_contract_for_session(instance.mfa_contract, existing.as_deref());
    let proxy_url = match &existing {
        Some(route) => route.proxy_url.clone(),
        None => Url::parse(&instance.proxy_url).map_err(|e| format!("Invalid proxy URL: {e}"))?,
    };
    let continuation = reusable_mfa_continuation_token(contract, token.clone());
    let token_to_replace = token.clone().filter(|_| continuation.is_none());
    let input = if let Some(token) = continuation {
        MfaBeginStepInput::Continue(token)
    } else {
        let step_methods = step_plan
            .iter()
            .map(|method| parse_mfa_method(method))
            .collect::<Result<Vec<MfaMethod>, String>>()?;
        let request = mfa_start_request(instance_id, location_id, &step_methods).await?;
        MfaBeginStepInput::Start(Box::new(request))
    };

    let response =
        match begin_mfa_step(contract, proxy_url.clone(), method, input, instance_id).await {
            Ok(response) => response,
            Err(error) => {
                if mfa_error_is_terminal(&error) {
                    if let (Some(token), Some(route)) = (token.as_deref(), existing.as_ref()) {
                        forget_mfa_auth_session_if_current(&state, token, route);
                    }
                }
                return Err(err_to_json(error));
            }
        };
    if let (Some(token), Some(route)) = (token_to_replace.as_deref(), existing.as_ref()) {
        forget_mfa_auth_session_if_current(&state, token, route);
    }
    remember_mfa_auth_session(
        &state,
        response.token.clone(),
        MfaAuthSession {
            contract,
            step_attempt_id: response.step_attempt_id.clone(),
            instance_id,
            location_id,
            proxy_url,
        },
    );
    Ok(response)
}

#[tauri::command(async)]
pub async fn mfa_finish_code(
    instance_id: Id,
    location_id: Id,
    token: String,
    code: String,
    step_attempt_id: Option<String>,
    state: State<'_, AppState>,
    handle: AppHandle,
) -> Result<Option<u32>, String> {
    debug!("Finishing MFA with code for instance {instance_id}");
    let _instance = Instance::find_by_id(&*DB_POOL, instance_id)
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "Instance not found".to_string())?;
    let route = get_mfa_auth_session(&state, &token, instance_id, location_id)?;
    let step_attempt_id = mfa_route_step_attempt_id(&route, step_attempt_id)?;
    let response = match mfa::mfa_finish(
        route.contract,
        route.proxy_url.clone(),
        mfa::MfaFinishRequest {
            token: token.clone(),
            step_attempt_id,
            submission: Some(mfa::MfaFinishSubmission::Code(code)),
        },
    )
    .await
    {
        Ok(response) => response,
        Err(error) => {
            if mfa_code_error_is_terminal(&error) {
                forget_mfa_auth_session_if_current(&state, &token, &route);
            }
            return Err(err_to_json(error));
        }
    };

    let outcome = match classify_mfa_response(response, route.contract) {
        Ok(outcome) => outcome,
        Err(error) => {
            if mfa_code_error_is_terminal(&error) {
                forget_mfa_auth_session_if_current(&state, &token, &route);
            }
            return Err(err_to_json(error));
        }
    };
    match outcome {
        MfaTaskOutcome::Advanced { next_step, .. } => {
            debug!("MFA step passed, advancing to step index {next_step}");
            Ok(Some(next_step))
        }
        MfaTaskOutcome::Completed { preshared_key } => {
            forget_mfa_auth_session_if_current(&state, &token, &route);
            connect_after_mfa(location_id, Some(preshared_key), &handle).await?;
            Ok(None)
        }
    }
}

/// Runs an MFA task in the background and connects after its final result.
/// The VPN key stays in the backend. Returns the cancellation ID.
fn spawn_mfa_task<F, R>(
    handle: &AppHandle,
    location_id: Id,
    complete_event: EventKey,
    advanced_event: EventKey,
    error_event: EventKey,
    session_route: Option<(String, Arc<MfaAuthSession>)>,
    run: R,
) -> String
where
    R: FnOnce(CancellationToken) -> F + Send + 'static,
    F: Future<Output = Result<MfaTaskOutcome, mfa::MfaError>> + Send + 'static,
{
    let cancel = CancellationToken::new();
    let task_id = Uuid::new_v4().to_string();
    handle
        .state::<AppState>()
        .mfa_tasks
        .lock()
        .expect("mfa_tasks mutex poisoned")
        .insert(task_id.clone(), cancel.clone());

    let task_id_for_task = task_id.clone();
    let listen_handle = handle.clone();
    tokio::spawn(async move {
        let result = run(cancel).await;
        listen_handle
            .state::<AppState>()
            .mfa_tasks
            .lock()
            .expect("mfa_tasks mutex poisoned")
            .remove(&task_id_for_task);
        cleanup_mfa_route_for_outcome(
            &listen_handle.state::<AppState>(),
            session_route
                .as_ref()
                .map(|(token, route)| (token.as_str(), route)),
            &result,
        );
        match result {
            Ok(MfaTaskOutcome::Completed { preshared_key }) => {
                info!("MFA completed for task {task_id_for_task}");
                match connect_after_mfa(location_id, Some(preshared_key), &listen_handle).await {
                    Ok(()) => {
                        let _ = listen_handle.emit(complete_event.into(), ());
                    }
                    Err(err) => {
                        warn!("Connect after MFA failed for task {task_id_for_task}: {err}");
                        let _ =
                            listen_handle.emit(error_event.into(), MfaErrorPayload { error: err });
                    }
                }
            }
            Ok(MfaTaskOutcome::Advanced { next_step, token }) => {
                debug!(
                    "MFA step passed for task {task_id_for_task}, advancing to step {next_step}"
                );
                let _ = listen_handle.emit(
                    advanced_event.into(),
                    MfaStepAdvancedPayload { next_step, token },
                );
            }
            Err(err) => {
                warn!("MFA task {task_id_for_task} failed: {err}");
                // Emit the structured error as JSON so the frontend classifies
                // it the same way as command errors.
                let _ = listen_handle.emit(
                    error_event.into(),
                    MfaErrorPayload {
                        error: err_to_json(err),
                    },
                );
            }
        }
    });

    task_id
}

#[tauri::command(async)]
pub async fn mfa_poll_openid(
    instance_id: Id,
    location_id: Id,
    token: String,
    step_attempt_id: Option<String>,
    state: State<'_, AppState>,
    handle: AppHandle,
) -> Result<String, String> {
    debug!("Starting OpenID MFA poll for instance {instance_id}");
    let _instance = Instance::find_by_id(&*DB_POOL, instance_id)
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "Instance not found".to_string())?;
    let route = get_mfa_auth_session(&state, &token, instance_id, location_id)?;
    let step_attempt_id = mfa_route_step_attempt_id(&route, step_attempt_id)?;
    let proxy_url = route.proxy_url.clone();
    let session_token = token.clone();
    let contract = route.contract;
    Ok(spawn_mfa_task(
        &handle,
        location_id,
        EventKey::MfaOpenIdComplete,
        EventKey::MfaOpenIdStepAdvanced,
        EventKey::MfaOpenIdError,
        Some((session_token, route.clone())),
        move |cancel| async move {
            mfa::poll_openid_mfa(contract, proxy_url, token, step_attempt_id, cancel)
                .await
                .and_then(|response| classify_mfa_response(response, contract))
        },
    ))
}

#[tauri::command(async)]
pub async fn mfa_connect_mobile_approve(
    instance_id: Id,
    location_id: Id,
    token: String,
    state: State<'_, AppState>,
    handle: AppHandle,
) -> Result<String, String> {
    debug!("Starting mobile approve MFA for instance {instance_id}");
    let _instance = Instance::find_by_id(&*DB_POOL, instance_id)
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "Instance not found".to_string())?;
    let route = get_mfa_auth_session(&state, &token, instance_id, location_id)?;
    let step_attempt_id = match mfa_route_step_attempt_id(&route, None) {
        Ok(step_attempt_id) => step_attempt_id,
        Err(error) => {
            forget_mfa_auth_session_if_current(&state, &token, &route);
            return Err(error);
        }
    };
    let ws_url = match mfa::derive_ws_url(
        route.contract,
        &route.proxy_url,
        &token,
        step_attempt_id.as_deref(),
    ) {
        Ok(ws_url) => ws_url,
        Err(error) => {
            if mfa_error_is_terminal(&error) {
                forget_mfa_auth_session_if_current(&state, &token, &route);
            }
            return Err(err_to_json(error));
        }
    };
    let contract = route.contract;
    Ok(spawn_mfa_task(
        &handle,
        location_id,
        EventKey::MfaMobileComplete,
        EventKey::MfaMobileStepAdvanced,
        EventKey::MfaMobileError,
        Some((token.clone(), route.clone())),
        move |cancel| async move {
            mfa::connect_mobile_approve(contract, &ws_url, cancel)
                .await
                .and_then(|response| classify_mfa_response(response, contract))
        },
    ))
}

/// The PIN to hand the ceremony, if this platform expects one from us. A platform that runs
/// the ceremony collects it in its own dialog, so anything the frontend sent is dropped.
fn fido2_pin(pin: Option<String>) -> Result<Option<String>, &'static str> {
    if pin_policy() == PinPolicy::Platform {
        return Ok(None);
    }
    let pin = pin.unwrap_or_default().trim().to_string();
    if pin.is_empty() {
        return Err("PIN is required");
    }
    Ok(Some(pin))
}

/// one attempt per session since FIDO2 and OIDC share state on Core. claimed before the first
/// await, so a cancel racing the attempt never finds the slot empty
struct CeremonyGuard<'a> {
    state: &'a AppState,
    session: Uuid,
    id: Uuid,
    token: CancellationToken,
}

impl<'a> CeremonyGuard<'a> {
    fn register(state: &'a AppState, session: Uuid) -> Result<Self, MfaConfigError> {
        let ceremony = Ceremony {
            id: Uuid::new_v4(),
            token: CancellationToken::new(),
        };
        let mut ceremonies = state
            .mfa_config_ceremonies
            .lock()
            .expect("mfa_config_ceremonies mutex poisoned");
        // a second claim would leave the first attempt's cancel unreachable
        if ceremonies.contains_key(&session) {
            return Err(MfaConfigError::SecurityKey {
                message: "Another verification or security key registration is already in progress"
                    .to_string(),
            });
        }
        ceremonies.insert(session, ceremony.clone());
        drop(ceremonies);
        Ok(Self {
            state,
            session,
            id: ceremony.id,
            token: ceremony.token,
        })
    }

    fn token(&self) -> CancellationToken {
        self.token.clone()
    }

    fn is_cancelled(&self) -> bool {
        self.token.is_cancelled()
    }
}

impl Drop for CeremonyGuard<'_> {
    fn drop(&mut self) {
        let mut ceremonies = self
            .state
            .mfa_config_ceremonies
            .lock()
            .expect("mfa_config_ceremonies mutex poisoned");
        // A cancel may have taken our entry and a newer ceremony the slot, leave that one alone.
        if matches!(ceremonies.get(&self.session), Some(c) if c.id == self.id) {
            ceremonies.remove(&self.session);
        }
    }
}

/// The crate reports what went wrong, the wording lives here next to the other MFA messages.
/// `ceremony` names the half that failed, so the same mapping serves both.
fn fido2_message(err: &Fido2Error, ceremony: &str) -> String {
    match err {
        Fido2Error::NoDevice => "No security key detected".to_string(),
        // The CTAP backend cannot choose between keys yet.
        Fido2Error::MultipleDevices => {
            "More than one security key is connected. Leave only one plugged in and try again"
                .to_string()
        }
        // The key was blinking for a touch that never came.
        Fido2Error::Timeout => "Security key timed out waiting to be touched".to_string(),
        Fido2Error::NoCredentials => {
            "This security key is not registered for your account".to_string()
        }
        // The platform would not say why, and guessing would blame the user's key wrongly.
        Fido2Error::NotAllowed => {
            "Security key did not respond. Check that it is plugged in and try again".to_string()
        }
        Fido2Error::CredentialExcluded => {
            "This security key is already registered. Use a different key".to_string()
        }
        // Windows offers a phone and Windows Hello alongside the key, and only says which one
        // answered afterwards, so this is where that choice is turned back. Name the option.
        Fido2Error::NotASecurityKey => {
            "Only a hardware security key can be used. Choose \"Security key\" in the Windows \
             dialog rather than a phone or Windows Hello"
                .to_string()
        }
        Fido2Error::PinRequired => "This security key needs a PIN".to_string(),
        Fido2Error::PinInvalid | Fido2Error::PinBlocked => {
            format!("Security key rejected the PIN: {err}")
        }
        _ => format!("Security key did not {ceremony}: {err}"),
    }
}

/// Anything the user can fix is reported as a rejection rather than an internal error, so the
/// frontend offers another attempt.
fn assertion_error(err: &Fido2Error) -> mfa::MfaError {
    match err {
        Fido2Error::Cancelled => mfa::MfaError::Cancelled,
        err => mfa::MfaError::MfaRejected {
            message: fido2_message(err, "authorize the request"),
        },
    }
}

/// As on the assertion side, but a cancellation keeps its own variant rather than arriving as
/// a security key error, since the user is the one who asked for it.
fn mfa_config_fido2_error(err: &Fido2Error, ceremony: &str) -> MfaConfigError {
    match err {
        Fido2Error::Cancelled => MfaConfigError::Cancelled,
        err => MfaConfigError::SecurityKey {
            message: fido2_message(err, ceremony),
        },
    }
}

/// Data needed to complete a FIDO2 step.
struct Fido2Challenge {
    /// Session token for submitting the result.
    token: String,
    /// Step attempt ID, if this is a multi-step session.
    step_attempt_id: Option<String>,
    challenge: String,
    /// Credentials the key can use.
    credential_ids: Vec<String>,
}

/// Data needed to start a FIDO2 step.
struct Fido2Start {
    instance_id: Id,
    location_id: Id,
    methods: Vec<MfaMethod>,
    token: Option<String>,
    contract: MfaContract,
}

/// Gets the FIDO2 challenge and available credentials from Edge.
async fn fido2_challenge(
    proxy_url: &Url,
    start: Fido2Start,
) -> Result<Fido2Challenge, mfa::MfaError> {
    let Fido2Start {
        instance_id,
        location_id,
        methods,
        token,
        contract,
    } = start;
    let input = match token {
        Some(token) => MfaBeginStepInput::Continue(token),
        None => MfaBeginStepInput::Start(Box::new(
            mfa_start_request(instance_id, location_id, &methods)
                .await
                .map_err(|message| mfa::MfaError::Other { message })?,
        )),
    };
    let response = begin_mfa_step(
        contract,
        proxy_url.clone(),
        MfaMethod::Fido2,
        input,
        instance_id,
    )
    .await?;

    // A missing challenge means Edge did not recognize this as a FIDO2 step.
    let challenge = response.challenge.ok_or_else(|| mfa::MfaError::Other {
        message: "Edge did not return a FIDO2 challenge".to_string(),
    })?;
    if response.credential_ids.is_empty() {
        return Err(mfa::MfaError::Other {
            message: "Edge did not return any FIDO2 credentials".to_string(),
        });
    }

    Ok(Fido2Challenge {
        token: response.token,
        step_attempt_id: response.step_attempt_id,
        challenge,
        credential_ids: response.credential_ids,
    })
}

/// Drive the security key, returning the assertion it produced.
///
/// `pin` is `None` where the platform collects it in its own dialog.
async fn fido2_assertion(
    rp_id: String,
    challenge: Fido2Challenge,
    pin: Option<String>,
    context: PlatformContext,
    cancel: CancellationToken,
) -> Result<Assertion, mfa::MfaError> {
    defguard_client_fido2::assert_for_mfa(
        &rp_id,
        &challenge.challenge,
        &challenge.credential_ids,
        pin,
        context,
        cancel,
    )
    .await
    .map_err(|err| match err {
        // Edge is the only source of these ids, so a bad one is not the user's problem.
        Fido2Error::MalformedChallenge(detail) => mfa::MfaError::Other {
            message: format!("Edge sent a malformed FIDO2 challenge: {detail}"),
        },
        err => assertion_error(&err),
    })
}

/// Runs the FIDO2 exchange and returns the MFA result.
async fn run_fido2_mfa(
    proxy_url: Url,
    rp_id: String,
    start: Fido2Start,
    pin: Option<String>,
    window: WebviewWindow,
    cancel: CancellationToken,
    handle: AppHandle,
) -> Result<MfaTaskOutcome, mfa::MfaError> {
    let contract = start.contract;
    let instance_id = start.instance_id;
    let location_id = start.location_id;
    let challenge = tokio::select! {
        () = cancel.cancelled() => return Err(mfa::MfaError::Cancelled),
        challenge = fido2_challenge(&proxy_url, start) => challenge?,
    };
    let session_token = challenge.token.clone();
    let step_attempt_id = challenge.step_attempt_id.clone();
    let route = remember_mfa_auth_session(
        &handle.state::<AppState>(),
        session_token.clone(),
        MfaAuthSession {
            contract,
            step_attempt_id: step_attempt_id.clone(),
            instance_id,
            location_id,
            proxy_url: proxy_url.clone(),
        },
    );

    let result = async {
        // Tell the frontend to ask for a touch.
        let _ = handle.emit(EventKey::MfaFido2Touch.into(), ());

        // The prompt must not open behind the panel that asked for it.
        let _level = WindowLevelGuard::lower(&window);
        // Handed to the ceremony rather than raced against here, since only the platform can take
        // its own modal dialog down.
        let assertion = fido2_assertion(
            rp_id,
            challenge,
            pin,
            platform_context(&window),
            cancel.clone(),
        )
        .await?;

        // A platform that cannot abort a waiting key reports the cancel only once the ceremony is
        // over. Finishing here would bring the tunnel up after the user backed out.
        if cancel.is_cancelled() {
            debug!("FIDO2 MFA was cancelled, discarding the assertion");
            return Err(mfa::MfaError::Cancelled);
        }

        let Some(rp_id_hash) = assertion.authenticator_data.get(..32) else {
            return Err(mfa::MfaError::Other {
                message: "Security key returned malformed authenticator data".into(),
            });
        };
        let response = mfa::mfa_finish(
            contract,
            proxy_url,
            mfa::MfaFinishRequest {
                token: session_token.clone(),
                step_attempt_id,
                submission: Some(mfa::MfaFinishSubmission::Fido2(MfaFido2Assertion {
                    rp_id_hash: rp_id_hash.to_vec(),
                    authenticator_data: assertion.authenticator_data,
                    signature: assertion.signature,
                    credential_id: assertion.credential_id,
                })),
            },
        )
        .await?;
        classify_fido2_response(response, session_token.clone(), contract)
    }
    .await;

    cleanup_mfa_route_for_outcome(
        &handle.state::<AppState>(),
        Some((&session_token, &route)),
        &result,
    );
    result
}

/// Returns the host the security key must use for this instance.
fn fido2_rp_id(instance: &Instance<Id>) -> Result<String, String> {
    Url::parse(&instance.url)
        .map_err(|err| format!("Invalid instance URL: {err}"))?
        .host_str()
        .map(ToString::to_string)
        .ok_or_else(|| format!("Instance URL {} has no host", instance.url))
}

/// Starts FIDO2 verification in the background.
///
/// Emits `mfa-fido2-complete`, `mfa-fido2-step-advanced`, or `mfa-fido2-error` events.
/// Returns the task ID used to cancel it.
#[tauri::command(async)]
#[allow(clippy::too_many_arguments)]
pub async fn mfa_fido2_pin(
    instance_id: Id,
    location_id: Id,
    methods: Vec<String>,
    token: Option<String>,
    pin: Option<String>,
    window: WebviewWindow,
    state: State<'_, AppState>,
    handle: AppHandle,
) -> Result<String, String> {
    debug!("Starting FIDO2 MFA for location {location_id} of instance {instance_id}");
    // never log the PIN, here or below
    let pin = fido2_pin(pin).map_err(ToString::to_string)?;

    let step_methods = methods
        .iter()
        .map(|method| parse_mfa_method(method))
        .collect::<Result<Vec<MfaMethod>, String>>()?;
    let instance = Instance::find_by_id(&*DB_POOL, instance_id)
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "Instance not found".to_string())?;
    let route = token
        .as_deref()
        .map(|token| get_mfa_auth_session(&state, token, instance_id, location_id))
        .transpose()?;
    let proxy_url = match &route {
        Some(route) => route.proxy_url.clone(),
        None => {
            Url::parse(&instance.proxy_url).map_err(|err| format!("Invalid Edge URL: {err}"))?
        }
    };
    let rp_id = fido2_rp_id(&instance)?;
    let contract = route
        .as_ref()
        .map_or(instance.mfa_contract, |route| route.contract);
    ensure_fido2_supported(contract).map_err(|error| error.to_string())?;

    let session_route = token.clone().zip(route.clone());
    let start = Fido2Start {
        instance_id,
        location_id,
        methods: step_methods,
        token,
        contract,
    };

    let task_handle = handle.clone();
    Ok(spawn_mfa_task(
        &handle,
        location_id,
        EventKey::MfaFido2Complete,
        EventKey::MfaFido2StepAdvanced,
        EventKey::MfaFido2Error,
        session_route,
        move |cancel| run_fido2_mfa(proxy_url, rp_id, start, pin, window, cancel, task_handle),
    ))
}

#[tauri::command(async)]
pub async fn cancel_mfa(task_id: String, state: State<'_, AppState>) -> Result<(), String> {
    debug!("Cancelling MFA task {task_id}");
    let cancel = {
        let tasks = state.mfa_tasks.lock().expect("mfa_tasks mutex poisoned");
        tasks
            .get(&task_id)
            .cloned()
            .ok_or_else(|| "MFA task not found".to_string())?
    };
    cancel.cancel();
    Ok(())
}

#[derive(Serialize)]
pub struct MfaConfigStartResult {
    session_id: String,
    available_methods: Vec<LocationMfaMethod>,
    configured_methods: Vec<LocationMfaMethod>,
    email_fallback: bool,
    deadline_timestamp: i64,
}

fn parse_mfa_config_session_id(session_id: &str) -> Result<Uuid, String> {
    Uuid::parse_str(session_id).map_err(|e| mfa_config_other(format!("Invalid session ID: {e}")))
}

/// An absent session is reported as expired, since only a tagged error reaches the frontend's
/// recovery path.
fn get_mfa_config_session(state: &AppState, session_id: &str) -> Result<MfaConfigSession, String> {
    let uid = parse_mfa_config_session_id(session_id)?;
    let now = Utc::now().timestamp();
    let mut sessions = state
        .mfa_config_sessions
        .lock()
        .expect("mfa_config_sessions mutex poisoned");
    sessions.retain(|_, session| !session.is_expired(now));
    sessions
        .get(&uid)
        .cloned()
        .ok_or_else(|| err_to_json(MfaConfigError::SessionExpired))
}

#[tauri::command(async)]
pub async fn mfa_config_start(
    instance_id: Id,
    state: State<'_, AppState>,
    handle: AppHandle,
) -> Result<MfaConfigStartResult, String> {
    debug!("Starting MFA configuration for instance {instance_id}");
    let instance = Instance::find_by_id(&*DB_POOL, instance_id)
        .await
        .map_err(|e| mfa_config_other(e.to_string()))?
        .ok_or_else(|| mfa_config_other("Instance not found"))?;
    let keys = WireguardKeys::find_by_instance_id(&*DB_POOL, instance_id)
        .await
        .map_err(|e| mfa_config_other(e.to_string()))?
        .ok_or_else(|| {
            mfa_config_other(format!(
                "WireGuard keys not found for instance {instance_id}"
            ))
        })?;
    let token = instance
        .token
        .clone()
        .filter(|token| !token.is_empty())
        .ok_or_else(|| err_to_json(MfaConfigError::NoToken))?;
    let capabilities = instance
        .mfa_capabilities
        .map(|json| json.0)
        .ok_or_else(|| err_to_json(MfaConfigError::Unsupported))?;
    let proxy_url = Url::parse(&instance.proxy_url)
        .map_err(|e| mfa_config_other(format!("Invalid proxy URL: {e}")))?;

    let response = mfa_config::mfa_config_start(proxy_url.clone(), token, keys.pubkey)
        .await
        .map_err(err_to_json)?;

    let available_methods = mfa_config::authorizing_methods(&response, &capabilities)
        .into_iter()
        .map(LocationMfaMethod::from)
        .collect();
    let configured_methods: Vec<_> = mfa_config::session_methods(&response)
        .into_iter()
        .map(LocationMfaMethod::from)
        .collect();
    save_mfa_configured_methods(
        instance_id,
        MfaMethodsChange::Session(&configured_methods),
        &handle,
    )
    .await;

    let session = MfaConfigSession {
        instance_id,
        proxy_url,
        session_token: response.session_token,
        deadline_timestamp: response.deadline_timestamp,
        capabilities,
        email_fallback: response.email_fallback,
    };

    let session_uuid = Uuid::new_v4();
    {
        let now = Utc::now().timestamp();
        let mut sessions = state
            .mfa_config_sessions
            .lock()
            .expect("mfa_config_sessions mutex poisoned");
        sessions.retain(|_, session| !session.is_expired(now));
        sessions.insert(session_uuid, session);
    }

    info!("Started MFA configuration session for instance {instance_id}");
    Ok(MfaConfigStartResult {
        session_id: session_uuid.to_string(),
        available_methods,
        configured_methods,
        email_fallback: response.email_fallback,
        deadline_timestamp: response.deadline_timestamp,
    })
}

#[tauri::command(async)]
pub async fn mfa_config_send_code(
    session_id: String,
    state: State<'_, AppState>,
) -> Result<(), String> {
    debug!("Requesting MFA configuration email code");
    let session = get_mfa_config_session(&state, &session_id)?;
    mfa_config::mfa_config_send_code(session.proxy_url, session.session_token)
        .await
        .map_err(err_to_json)
}

#[tauri::command(async)]
pub async fn mfa_config_authorize(
    session_id: String,
    method: String,
    code: String,
    state: State<'_, AppState>,
    handle: AppHandle,
) -> Result<MfaConfigAuthorizeResponse, String> {
    debug!("Authorizing MFA configuration session");
    let method = parse_mfa_method(&method)?;
    let uid = parse_mfa_config_session_id(&session_id)?;
    let session = get_mfa_config_session(&state, &session_id)?;
    let response = mfa_config::mfa_config_authorize(
        session.proxy_url,
        session.session_token,
        AuthorizeProof::Code { method, code },
        &session.capabilities,
    )
    .await
    .map_err(err_to_json)?;

    extend_mfa_config_session(&state, uid, &response);
    if session.email_fallback && method == MfaMethod::Email {
        save_mfa_configured_methods(
            session.instance_id,
            MfaMethodsChange::Added(LocationMfaMethod::Email),
            &handle,
        )
        .await;
    }
    info!("Authorized MFA configuration session");
    Ok(response)
}

/// the new deadline bounds every setup in this session, not just the next one
fn extend_mfa_config_session(state: &AppState, uid: Uuid, response: &MfaConfigAuthorizeResponse) {
    if let Some(session) = state
        .mfa_config_sessions
        .lock()
        .expect("mfa_config_sessions mutex poisoned")
        .get_mut(&uid)
    {
        session.deadline_timestamp = response.deadline_timestamp;
    }
}

/// challenge, ceremony and assertion run in one call since the challenge is single-use.
/// abort or cancel takes a platform prompt down
#[tauri::command(async)]
pub async fn mfa_config_authorize_fido2(
    session_id: String,
    pin: Option<String>,
    window: WebviewWindow,
    state: State<'_, AppState>,
    handle: AppHandle,
) -> Result<MfaConfigAuthorizeResponse, String> {
    debug!("Authorizing MFA configuration session with a security key");
    // never log the PIN, here or below
    let pin = fido2_pin(pin).map_err(|message| {
        err_to_json(MfaConfigError::SecurityKey {
            message: message.to_string(),
        })
    })?;

    let uid = parse_mfa_config_session_id(&session_id)?;
    let ceremony = CeremonyGuard::register(&state, uid).map_err(err_to_json)?;
    let session = get_mfa_config_session(&state, &session_id)?;
    mfa_config::ensure_can_authorize_method(MfaMethod::Fido2, &session.capabilities)
        .map_err(err_to_json)?;
    let instance = Instance::find_by_id(&*DB_POOL, session.instance_id)
        .await
        .map_err(|err| mfa_config_other(err.to_string()))?
        .ok_or_else(|| mfa_config_other("Instance not found"))?;
    let rp_id = fido2_rp_id(&instance).map_err(mfa_config_other)?;

    let challenge = mfa_config::mfa_config_fido2_challenge(
        session.proxy_url.clone(),
        session.session_token.clone(),
    )
    .await
    .map_err(err_to_json)?;

    // the cancel may have landed while the challenge was in flight
    if ceremony.is_cancelled() {
        debug!("Security key verification was cancelled before the prompt opened");
        return Err(err_to_json(MfaConfigError::Cancelled));
    }

    // the key blinks from here on and gives up without a touch
    let _ = handle.emit(EventKey::MfaConfigFido2Touch.into(), ());
    // the prompt must not open behind the window that asked for it
    let level = WindowLevelGuard::lower(&window);
    let assertion = defguard_client_fido2::assert_for_mfa(
        &rp_id,
        &challenge.challenge,
        &challenge.credential_ids,
        pin,
        platform_context(&window),
        ceremony.token(),
    )
    .await
    .map_err(|err| match err {
        // Core minted the challenge, so a bad one is not the user's problem
        Fido2Error::MalformedChallenge(detail) => mfa_config_other(format!(
            "Defguard sent a malformed security key challenge: {detail}"
        )),
        err => err_to_json(mfa_config_fido2_error(&err, "authorize the request")),
    })?;
    drop(level);

    // a platform that cannot abort a waiting key reports the cancel only once the ceremony ends
    if ceremony.is_cancelled() {
        debug!("Security key verification was cancelled, discarding the assertion");
        return Err(err_to_json(MfaConfigError::Cancelled));
    }

    let response = mfa_config::mfa_config_authorize(
        session.proxy_url,
        session.session_token,
        AuthorizeProof::Fido2 {
            signature: assertion.signature,
            auth_data: assertion.authenticator_data,
            credential_id: assertion.credential_id,
        },
        &session.capabilities,
    )
    .await
    .map_err(err_to_json)?;

    extend_mfa_config_session(&state, uid, &response);
    info!("Authorized MFA configuration session with a security key");
    Ok(response)
}

/// each open supersedes the previous attempt on Core, and a running poll picks it up.
/// the token stays out of the persisted frontend store but does land in browser history
#[tauri::command(async)]
pub async fn mfa_config_oidc_url(
    session_id: String,
    state: State<'_, AppState>,
) -> Result<String, String> {
    let session = get_mfa_config_session(&state, &session_id)?;
    mfa_config::ensure_can_authorize_method(MfaMethod::Oidc, &session.capabilities)
        .map_err(err_to_json)?;
    let mut url = session
        .proxy_url
        .join("openid/mfa")
        .map_err(|err| mfa_config_other(format!("Failed to build OpenID URL: {err}")))?;
    url.query_pairs_mut()
        .append_pair("token", &session.session_token);
    Ok(url.to_string())
}

/// the browser must already be open on mfa_config_oidc_url, this only waits for the login
#[tauri::command(async)]
pub async fn mfa_config_authorize_oidc(
    session_id: String,
    state: State<'_, AppState>,
) -> Result<MfaConfigAuthorizeResponse, String> {
    debug!("Waiting for OpenID to authorize the MFA configuration session");
    let uid = parse_mfa_config_session_id(&session_id)?;
    let attempt = CeremonyGuard::register(&state, uid).map_err(err_to_json)?;
    let session = get_mfa_config_session(&state, &session_id)?;

    let response = mfa_config::mfa_config_poll_oidc(
        session.proxy_url,
        session.session_token,
        session.deadline_timestamp,
        &session.capabilities,
        attempt.token(),
    )
    .await
    .map_err(err_to_json)?;

    extend_mfa_config_session(&state, uid, &response);
    info!("Authorized MFA configuration session with OpenID");
    Ok(response)
}

#[tauri::command(async)]
pub async fn mfa_config_setup_start(
    session_id: String,
    method: String,
    state: State<'_, AppState>,
) -> Result<CodeMfaSetupStartResponse, String> {
    debug!("Starting MFA factor setup");
    let method = parse_mfa_method(&method)?;
    let session = get_mfa_config_session(&state, &session_id)?;
    mfa_config::mfa_config_setup_start(
        session.proxy_url,
        session.session_token,
        method,
        &session.capabilities,
    )
    .await
    .map_err(err_to_json)
}

/// Keeps the session alive so the user can configure another factor without authorizing again.
#[tauri::command(async)]
pub async fn mfa_config_setup_finish(
    session_id: String,
    method: String,
    code: String,
    state: State<'_, AppState>,
    handle: AppHandle,
) -> Result<CodeMfaSetupFinishResponse, String> {
    debug!("Finishing MFA factor setup");
    let method = parse_mfa_method(&method)?;
    let session = get_mfa_config_session(&state, &session_id)?;
    let response = mfa_config::mfa_config_setup_finish(
        session.proxy_url,
        session.session_token,
        method,
        SetupProof::Code(code),
        &session.capabilities,
    )
    .await
    .map_err(err_to_json)?;

    save_mfa_configured_methods(
        session.instance_id,
        MfaMethodsChange::Added(method.into()),
        &handle,
    )
    .await;

    // Best effort, a stale `configured` flag must not cost the user their recovery codes.
    if let Err(err) = refresh_instance_config(session.instance_id, &handle).await {
        warn!(
            "Failed to refresh instance {} after configuring MFA: {err}",
            session.instance_id
        );
    }

    info!("Configured a new MFA factor");
    Ok(response)
}

/// Register a security key as an MFA factor for an already enrolled device.
///
/// Challenge, ceremony and attestation go in one call. `mfa_config_cancel` is what takes a
/// platform prompt down, and `mfa-config-fido2-touch` is emitted once the key starts blinking.
#[tauri::command(async)]
pub async fn mfa_config_setup_fido2(
    session_id: String,
    name: String,
    pin: Option<String>,
    window: WebviewWindow,
    state: State<'_, AppState>,
    handle: AppHandle,
) -> Result<CodeMfaSetupFinishResponse, String> {
    debug!("Starting FIDO2 MFA factor setup");
    // never log the PIN, here or below
    let pin = fido2_pin(pin).map_err(|message| {
        err_to_json(MfaConfigError::SecurityKey {
            message: message.to_string(),
        })
    })?;
    let name = name.trim().to_string();
    if name.is_empty() {
        return Err(err_to_json(MfaConfigError::SecurityKey {
            message: "Name the security key so you can recognize it later".to_string(),
        }));
    }

    let session_id_uid = parse_mfa_config_session_id(&session_id)?;
    let ceremony = CeremonyGuard::register(&state, session_id_uid).map_err(err_to_json)?;
    let session = get_mfa_config_session(&state, &session_id)?;
    // The credential is bound to the instance, not to the proxy that relays the setup.
    let instance = Instance::find_by_id(&*DB_POOL, session.instance_id)
        .await
        .map_err(|err| mfa_config_other(err.to_string()))?
        .ok_or_else(|| mfa_config_other("Instance not found"))?;
    let instance_url = Url::parse(&instance.url)
        .map_err(|err| mfa_config_other(format!("Invalid instance URL: {err}")))?;

    let started = mfa_config::mfa_config_setup_start(
        session.proxy_url.clone(),
        session.session_token.clone(),
        MfaMethod::Fido2,
        &session.capabilities,
    )
    .await
    .map_err(err_to_json)?;
    let challenge = started
        .fido2_creation_challenge
        .ok_or_else(|| mfa_config_other("Defguard did not return a security key challenge"))?;

    // the cancel may have landed while the challenge was in flight
    if ceremony.is_cancelled() {
        debug!("Security key registration was cancelled before the prompt opened");
        return Err(err_to_json(MfaConfigError::Cancelled));
    }

    // the key blinks from here on and gives up without a touch
    let _ = handle.emit(EventKey::MfaConfigFido2Touch.into(), ());
    // the prompt must not open behind the window that asked for it
    let _level = WindowLevelGuard::lower(&window);
    let attestation = defguard_client_fido2::register_security_key(
        &challenge,
        &instance_url,
        pin,
        platform_context(&window),
        ceremony.token(),
    )
    .await
    .map_err(|err| match err {
        // Core minted the challenge, so a bad one is not the user's problem
        Fido2Error::MalformedChallenge(detail) => mfa_config_other(format!(
            "Defguard sent a malformed security key challenge: {detail}"
        )),
        err => err_to_json(mfa_config_fido2_error(&err, "complete the registration")),
    })?;

    // a platform that cannot abort a waiting key reports the cancel only once the ceremony is
    // over, the last point one can be caught before the factor is submitted
    if ceremony.is_cancelled() {
        debug!("Security key registration was cancelled, discarding the attestation");
        return Err(err_to_json(MfaConfigError::Cancelled));
    }

    let response = mfa_config::mfa_config_setup_finish(
        session.proxy_url,
        session.session_token,
        MfaMethod::Fido2,
        SetupProof::Fido2 { name, attestation },
        &session.capabilities,
    )
    .await
    .map_err(err_to_json)?;

    // The cancel lost the race, and there is nothing to undo the registration with.
    if ceremony.is_cancelled() {
        warn!("Security key was registered before the cancellation arrived");
    }

    save_mfa_configured_methods(
        session.instance_id,
        MfaMethodsChange::Added(LocationMfaMethod::Fido2),
        &handle,
    )
    .await;

    // Best effort, a stale `configured` flag must not cost the user their recovery codes.
    if let Err(err) = refresh_instance_config(session.instance_id, &handle).await {
        warn!(
            "Failed to refresh instance {} after registering a security key: {err}",
            session.instance_id
        );
    }

    info!("Registered a new security key");
    Ok(response)
}

/// a ceremony may still be waiting for a touch, behind a prompt only the platform can close
fn abort_mfa_config_attempt(state: &AppState, uid: Uuid) {
    if let Some(ceremony) = state
        .mfa_config_ceremonies
        .lock()
        .expect("mfa_config_ceremonies mutex poisoned")
        .remove(&uid)
    {
        ceremony.token.cancel();
    }
}

fn cancel_mfa_config_session(state: &AppState, uid: Uuid) -> Option<MfaConfigSession> {
    let session = state
        .mfa_config_sessions
        .lock()
        .expect("mfa_config_sessions mutex poisoned")
        .remove(&uid);
    abort_mfa_config_attempt(state, uid);
    session
}

/// unlike mfa_config_cancel, the session survives for another method
#[tauri::command(async)]
pub async fn mfa_config_abort_attempt(
    session_id: String,
    state: State<'_, AppState>,
) -> Result<(), String> {
    debug!("Aborting the running MFA configuration attempt");
    let uid = parse_mfa_config_session_id(&session_id)?;
    abort_mfa_config_attempt(&state, uid);
    Ok(())
}

/// Awaited rather than spawned: Core ends every MFA configuration session of the user, so an
/// end landing after the next `mfa_config_start` would kill that session too.
#[tauri::command(async)]
pub async fn mfa_config_cancel(
    session_id: String,
    state: State<'_, AppState>,
) -> Result<(), String> {
    debug!("Cancelling MFA configuration session");
    let uid = parse_mfa_config_session_id(&session_id)?;
    let Some(session) = cancel_mfa_config_session(&state, uid) else {
        return Ok(());
    };
    if session.is_expired(Utc::now().timestamp()) {
        return Ok(());
    }
    // Best effort, an older proxy lacks the route and the session dies at its deadline anyway.
    if let Err(err) = mfa_config::mfa_config_end(session.proxy_url, session.session_token).await {
        warn!("Failed to end MFA configuration session: {err}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use defguard_client_core::database::models::instance::MfaCapabilities;
    use defguard_client_proto::defguard::client_types::{
        mfa_flow_start_response, mfa_step_started, MfaAdvanced, MfaAwaitingExternal, MfaCompleted,
        MfaFido2Challenge, MfaFlowStartAccepted, MfaFlowStartResponse, MfaFlowStepStartResponse,
        MfaStepResult, MfaStepStarted,
    };
    use serde_json::json;
    use wiremock::{
        matchers::{method, path},
        Mock, MockServer, ResponseTemplate,
    };

    use super::*;

    #[test]
    fn test_fido2_requires_multi_step_contract() {
        assert!(ensure_fido2_supported(MfaContract::Legacy).is_err());
        assert!(ensure_fido2_supported(MfaContract::MultiStep).is_ok());
    }
    #[sqlx::test(migrations = "./migrations")]
    async fn test_build_location_info_uses_effective_mfa_steps(pool: sqlx::SqlitePool) {
        let location = Location {
            id: 1,
            instance_id: 2,
            network_id: 3,
            name: "loc".into(),
            address: "10.0.0.2/24".into(),
            pubkey: "pk".into(),
            endpoint: "1.2.3.4:51820".into(),
            allowed_ips: "0.0.0.0/0".into(),
            dns: None,
            route_all_traffic: false,
            keepalive_interval: 25,
            location_mfa_mode: LocationMfaMode::Internal,
            service_location_mode: crate::database::models::location::ServiceLocationMode::Disabled,
            mfa_method: Some(LocationMfaMethod::Totp),
            posture_check_required: false,
            mfa_steps: Default::default(),
            mfa_step_plan: Default::default(),
            client_mtu: None,
            auto_connect: false,
        };

        assert!(location.mfa_steps.0.is_empty());
        let mut connection = pool.acquire().await.unwrap();
        let auto_connect_context = AutoConnectContext::load(&mut connection).await.unwrap();
        let info = build_location_info(location, &[], &auto_connect_context);
        let expected = defguard_client_core::database::models::location::legacy_mfa_steps(
            LocationMfaMode::Internal,
        );
        assert_eq!(info.mfa_steps, expected);
    }

    fn mock_url(server: &MockServer) -> Url {
        Url::parse(&server.uri()).expect("MockServer URI should be valid")
    }

    fn start_request() -> mfa::MfaStartRequest {
        start_request_with_method(MfaMethod::Totp)
    }

    fn start_request_with_method(method: MfaMethod) -> mfa::MfaStartRequest {
        mfa::MfaStartRequest {
            location_id: 1,
            pubkey: "pk".into(),
            posture_data: None,
            selected_methods: vec![method],
        }
    }

    fn start_response(
        token: &str,
        challenge: Option<&str>,
        _core_version: Option<&str>,
        _proxy_version: Option<&str>,
    ) -> ResponseTemplate {
        ResponseTemplate::new(200).set_body_json(json!({
            "token": token,
            "challenge": challenge,
        }))
    }

    fn flow_start_response(token: &str, attempt_id: &str, challenge: &str) -> ResponseTemplate {
        ResponseTemplate::new(200).set_body_json(MfaFlowStartResponse {
            outcome: Some(mfa_flow_start_response::Outcome::Accepted(
                MfaFlowStartAccepted {
                    token: token.into(),
                    first_step: Some(MfaStepStarted {
                        step_attempt_id: attempt_id.into(),
                        challenge: Some(mfa_step_started::Challenge::Signature(
                            defguard_client_proto::defguard::client_types::MfaSignatureChallenge {
                                challenge: challenge.into(),
                            },
                        )),
                    }),
                },
            )),
        })
    }

    fn fido2_flow_start_response(
        token: &str,
        attempt_id: &str,
        challenge: &str,
        credential_ids: &[&str],
    ) -> ResponseTemplate {
        ResponseTemplate::new(200).set_body_json(MfaFlowStartResponse {
            outcome: Some(mfa_flow_start_response::Outcome::Accepted(
                MfaFlowStartAccepted {
                    token: token.into(),
                    first_step: Some(MfaStepStarted {
                        step_attempt_id: attempt_id.into(),
                        challenge: Some(mfa_step_started::Challenge::Fido2(MfaFido2Challenge {
                            challenge: challenge.into(),
                            credential_ids: credential_ids
                                .iter()
                                .map(|id| (*id).to_string())
                                .collect(),
                        })),
                    }),
                },
            )),
        })
    }

    fn step_response(attempt_id: &str, challenge: Option<&str>) -> ResponseTemplate {
        ResponseTemplate::new(200).set_body_json(MfaFlowStepStartResponse {
            started: Some(MfaStepStarted {
                step_attempt_id: attempt_id.into(),
                challenge: challenge.map(|challenge| {
                    mfa_step_started::Challenge::Signature(
                        defguard_client_proto::defguard::client_types::MfaSignatureChallenge {
                            challenge: challenge.into(),
                        },
                    )
                }),
            }),
        })
    }

    #[test]
    fn test_reusable_mfa_continuation_token_requires_multi_step_contract() {
        assert!(
            reusable_mfa_continuation_token(MfaContract::Legacy, Some("token-1".into())).is_none()
        );
        assert_eq!(
            reusable_mfa_continuation_token(MfaContract::MultiStep, Some("token-1".into()))
                .as_deref(),
            Some("token-1")
        );
    }

    #[test]
    fn test_existing_mfa_route_keeps_its_contract_after_instance_update() {
        let route = MfaAuthSession {
            contract: MfaContract::Legacy,
            step_attempt_id: None,
            instance_id: 1,
            location_id: 2,
            proxy_url: Url::parse("https://proxy.example.com").unwrap(),
        };
        assert_eq!(
            mfa_contract_for_session(MfaContract::MultiStep, Some(&route)),
            MfaContract::Legacy
        );
        assert_eq!(
            mfa_contract_for_session(MfaContract::MultiStep, None),
            MfaContract::MultiStep
        );
    }

    #[test]
    fn test_mfa_route_is_bound_to_its_location_and_original_proxy() {
        let state = AppState::new(AppConfig::default(), None);
        let proxy_url = Url::parse("https://original-proxy.example.com").unwrap();
        remember_mfa_auth_session(
            &state,
            "token-1".into(),
            MfaAuthSession {
                contract: MfaContract::Legacy,
                step_attempt_id: None,
                instance_id: 1,
                location_id: 2,
                proxy_url: proxy_url.clone(),
            },
        );

        let route = get_mfa_auth_session(&state, "token-1", 1, 2).unwrap();
        assert_eq!(route.proxy_url, proxy_url);
        assert!(get_mfa_auth_session(&state, "token-1", 3, 2).is_err());
        assert!(get_mfa_auth_session(&state, "unknown", 1, 2).is_err());
    }

    #[test]
    fn test_mfa_route_cleanup_does_not_remove_replacement() {
        let state = AppState::new(AppConfig::default(), None);
        let route = || MfaAuthSession {
            contract: MfaContract::MultiStep,
            step_attempt_id: Some("attempt-1".into()),
            instance_id: 1,
            location_id: 2,
            proxy_url: Url::parse("https://proxy.example.com").unwrap(),
        };
        let first = remember_mfa_auth_session(&state, "token-1".into(), route());
        let replacement = remember_mfa_auth_session(&state, "token-1".into(), route());

        let completed = Ok(MfaTaskOutcome::Completed {
            preshared_key: "key".into(),
        });
        assert!(!cleanup_mfa_route_for_outcome(
            &state,
            Some(("token-1", &first)),
            &completed,
        ));
        let current = get_mfa_auth_session(&state, "token-1", 1, 2).unwrap();
        assert!(Arc::ptr_eq(&current, &replacement));
        assert!(forget_mfa_auth_session_if_current(
            &state,
            "token-1",
            &replacement
        ));
        assert!(get_mfa_auth_session(&state, "token-1", 1, 2).is_err());
    }

    #[test]
    fn test_mfa_route_cleanup_follows_task_outcome() {
        let state = AppState::new(AppConfig::default(), None);
        let route = || MfaAuthSession {
            contract: MfaContract::MultiStep,
            step_attempt_id: Some("attempt-1".into()),
            instance_id: 1,
            location_id: 2,
            proxy_url: Url::parse("https://proxy.example.com").unwrap(),
        };

        let cancelled = remember_mfa_auth_session(&state, "token-1".into(), route());
        let cancelled_result = Err(mfa::MfaError::Cancelled);
        assert!(cleanup_mfa_route_for_outcome(
            &state,
            Some(("token-1", &cancelled)),
            &cancelled_result,
        ));

        let terminal = remember_mfa_auth_session(&state, "token-1".into(), route());
        let terminal_result = Err(mfa::MfaError::AttemptLimit {
            message: "attempt limit reached".into(),
        });
        assert!(cleanup_mfa_route_for_outcome(
            &state,
            Some(("token-1", &terminal)),
            &terminal_result,
        ));

        let retryable = remember_mfa_auth_session(&state, "token-1".into(), route());
        let retryable_result = Err(mfa::MfaError::Timeout);
        assert!(!cleanup_mfa_route_for_outcome(
            &state,
            Some(("token-1", &retryable)),
            &retryable_result,
        ));
        assert!(get_mfa_auth_session(&state, "token-1", 1, 2).is_ok());

        let advanced_result = Ok(MfaTaskOutcome::Advanced {
            next_step: 1,
            token: Some("token-1".into()),
        });
        assert!(!cleanup_mfa_route_for_outcome(
            &state,
            Some(("token-1", &retryable)),
            &advanced_result,
        ));

        let completed_result = Ok(MfaTaskOutcome::Completed {
            preshared_key: "key".into(),
        });
        assert!(cleanup_mfa_route_for_outcome(
            &state,
            Some(("token-1", &retryable)),
            &completed_result,
        ));
        assert!(get_mfa_auth_session(&state, "token-1", 1, 2).is_err());
    }

    #[test]
    fn test_mfa_error_cleanup_keeps_retryable_errors() {
        assert!(mfa_error_is_terminal(&mfa::MfaError::MobileClientOutdated));
        assert!(mfa_error_is_terminal(&mfa::MfaError::Cancelled));
        assert!(mfa_error_is_terminal(&mfa::MfaError::AttemptLimit {
            message: "attempt limit reached".into(),
        }));
        assert!(mfa_error_is_terminal(&mfa::MfaError::MfaRejected {
            message: "Unauthorized".into(),
        }));
        assert!(!mfa_code_error_is_terminal(&mfa::MfaError::MfaRejected {
            message: "Unauthorized".into(),
        }));
        assert!(!mfa_code_error_is_terminal(&mfa::MfaError::MfaRejected {
            message: "unauthorized".into(),
        }));
        assert!(!mfa_error_is_terminal(&mfa::MfaError::NetworkError {
            message: "proxy unavailable".into(),
        }));
        assert!(!mfa_error_is_terminal(&mfa::MfaError::ProxyError {
            status: 503,
            message: "unavailable".into(),
        }));
        assert!(!mfa_error_is_terminal(&mfa::MfaError::Timeout));
    }

    #[test]
    fn test_mfa_code_rejection_keeps_route_for_retry() {
        let state = AppState::new(AppConfig::default(), None);
        let route = MfaAuthSession {
            contract: MfaContract::MultiStep,
            step_attempt_id: Some("attempt-1".into()),
            instance_id: 1,
            location_id: 2,
            proxy_url: Url::parse("https://proxy.example.com").unwrap(),
        };
        let current = remember_mfa_auth_session(&state, "code-token".into(), route);

        for message in [
            "Unauthorized",
            " unauthorized ",
            "invalid code",
            " Invalid Code ",
        ] {
            let rejected = mfa::MfaError::MfaRejected {
                message: message.into(),
            };
            assert!(!mfa_code_error_is_terminal(&rejected));
            if mfa_code_error_is_terminal(&rejected) {
                forget_mfa_auth_session_if_current(&state, "code-token", &current);
            }
            assert!(get_mfa_auth_session(&state, "code-token", 1, 2).is_ok());
        }

        let session_expired = mfa::MfaError::MfaRejected {
            message: "invalid code: session expired".into(),
        };
        assert!(mfa_code_error_is_terminal(&session_expired));

        let attempt_limit = mfa::MfaError::AttemptLimit {
            message: "Too many failed MFA attempts".into(),
        };
        assert!(mfa_code_error_is_terminal(&attempt_limit));
        forget_mfa_auth_session_if_current(&state, "code-token", &current);
        assert!(get_mfa_auth_session(&state, "code-token", 1, 2).is_err());
    }

    #[test]
    fn test_mfa_route_uses_stored_attempt_and_rejects_conflicts() {
        let route = MfaAuthSession {
            contract: MfaContract::MultiStep,
            step_attempt_id: Some("attempt-1".into()),
            instance_id: 1,
            location_id: 2,
            proxy_url: Url::parse("https://proxy.example.com").unwrap(),
        };
        assert_eq!(
            mfa_route_step_attempt_id(&route, None).unwrap().as_deref(),
            Some("attempt-1")
        );
        assert_eq!(
            mfa_route_step_attempt_id(&route, Some("attempt-1".into()))
                .unwrap()
                .as_deref(),
            Some("attempt-1")
        );
        assert!(mfa_route_step_attempt_id(&route, Some("stale".into())).is_err());
    }

    #[tokio::test]
    async fn test_mfa_begin_step_starts_multi_step_first_step() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/api/v1/mfa-flow/start"))
            .respond_with(flow_start_response(
                "token-1",
                "attempt-1",
                "step-challenge",
            ))
            .expect(1)
            .mount(&server)
            .await;

        let result = begin_mfa_step(
            MfaContract::MultiStep,
            mock_url(&server),
            MfaMethod::Totp,
            MfaBeginStepInput::Start(Box::new(start_request())),
            1,
        )
        .await
        .unwrap();

        assert_eq!(result.token, "token-1");
        assert_eq!(result.challenge.as_deref(), Some("step-challenge"));
        assert_eq!(result.step_attempt_id.as_deref(), Some("attempt-1"));
        server.verify().await;
    }

    #[tokio::test]
    async fn test_mfa_begin_step_starts_multi_step_fido2_with_credentials() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/api/v1/mfa-flow/start"))
            .respond_with(fido2_flow_start_response(
                "token-1",
                "attempt-1",
                "fido2-challenge",
                &["credential-1"],
            ))
            .expect(1)
            .mount(&server)
            .await;

        let result = begin_mfa_step(
            MfaContract::MultiStep,
            mock_url(&server),
            MfaMethod::Fido2,
            MfaBeginStepInput::Start(Box::new(start_request_with_method(MfaMethod::Fido2))),
            1,
        )
        .await
        .unwrap();

        assert_eq!(result.token, "token-1");
        assert_eq!(result.challenge.as_deref(), Some("fido2-challenge"));
        assert_eq!(result.step_attempt_id.as_deref(), Some("attempt-1"));
        assert_eq!(result.credential_ids, vec!["credential-1"]);
        server.verify().await;
    }

    #[tokio::test]
    async fn test_mfa_begin_step_rejects_legacy_fido2_before_request() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/api/v1/client-mfa/start"))
            .respond_with(ResponseTemplate::new(500))
            .expect(0)
            .mount(&server)
            .await;

        let err = begin_mfa_step(
            MfaContract::Legacy,
            mock_url(&server),
            MfaMethod::Fido2,
            MfaBeginStepInput::Start(Box::new(start_request_with_method(MfaMethod::Fido2))),
            1,
        )
        .await
        .unwrap_err();

        assert!(err
            .to_string()
            .contains("FIDO2 requires the multi-step MFA contract"));
        server.verify().await;
    }

    #[tokio::test]
    async fn test_mfa_begin_step_keeps_legacy_step_zero() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/api/v1/client-mfa/start"))
            .respond_with(start_response(
                "token-1",
                Some("start-challenge"),
                None,
                None,
            ))
            .expect(1)
            .mount(&server)
            .await;

        let result = begin_mfa_step(
            MfaContract::Legacy,
            mock_url(&server),
            MfaMethod::Totp,
            MfaBeginStepInput::Start(Box::new(start_request())),
            1,
        )
        .await
        .unwrap();

        assert_eq!(result.token, "token-1");
        assert_eq!(result.challenge.as_deref(), Some("start-challenge"));
        assert!(result.step_attempt_id.is_none());
        server.verify().await;
    }

    #[tokio::test]
    async fn test_mfa_begin_step_rejects_missing_multi_step_first_step() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/api/v1/mfa-flow/start"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(MfaFlowStartResponse {
                    outcome: Some(mfa_flow_start_response::Outcome::Accepted(
                        MfaFlowStartAccepted {
                            token: "token-1".into(),
                            first_step: None,
                        },
                    )),
                }),
            )
            .expect(1)
            .mount(&server)
            .await;

        let err = begin_mfa_step(
            MfaContract::MultiStep,
            mock_url(&server),
            MfaMethod::Totp,
            MfaBeginStepInput::Start(Box::new(start_request())),
            1,
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains("first step"));
        server.verify().await;
    }

    #[tokio::test]
    async fn test_mfa_begin_step_continues_existing_token_without_start() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/api/v1/mfa-flow/step-start"))
            .respond_with(step_response("attempt-2", Some("step-challenge")))
            .expect(1)
            .mount(&server)
            .await;

        let result = begin_mfa_step(
            MfaContract::MultiStep,
            mock_url(&server),
            MfaMethod::Email,
            MfaBeginStepInput::Continue("token-2".into()),
            1,
        )
        .await
        .unwrap();

        assert_eq!(result.token, "token-2");
        assert_eq!(result.challenge.as_deref(), Some("step-challenge"));
        assert_eq!(result.step_attempt_id.as_deref(), Some("attempt-2"));
        server.verify().await;
    }

    #[tokio::test]
    async fn test_mfa_begin_step_rejects_legacy_continuation() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/api/v1/mfa-flow/step-start"))
            .respond_with(ResponseTemplate::new(500))
            .expect(0)
            .mount(&server)
            .await;

        let err = begin_mfa_step(
            MfaContract::Legacy,
            mock_url(&server),
            MfaMethod::Totp,
            MfaBeginStepInput::Continue("token-1".into()),
            1,
        )
        .await
        .unwrap_err();

        assert!(err
            .to_string()
            .contains("The legacy MFA contract does not support step start"));
        server.verify().await;
    }

    fn finish_response(outcome: Option<mfa_step_result::Outcome>) -> mfa::MfaFinishResponse {
        mfa::MfaFinishResponse::MultiStep {
            result: MfaStepResult { outcome },
        }
    }

    #[test]
    fn test_classify_mfa_response_advanced() {
        let response = finish_response(Some(mfa_step_result::Outcome::Advanced(MfaAdvanced {
            next_step: 2,
        })));

        assert!(matches!(
            classify_mfa_response(response, MfaContract::MultiStep),
            Ok(MfaTaskOutcome::Advanced {
                next_step: 2,
                token: None,
            })
        ));
    }

    #[test]
    fn test_classify_fido2_response_preserves_token_on_advanced() {
        let response = finish_response(Some(mfa_step_result::Outcome::Advanced(MfaAdvanced {
            next_step: 2,
        })));

        assert!(matches!(
            classify_fido2_response(response, "fido2-token".into(), MfaContract::MultiStep),
            Ok(MfaTaskOutcome::Advanced {
                next_step: 2,
                token: Some(token),
            }) if token == "fido2-token"
        ));
    }

    #[test]
    fn test_classify_mfa_response_completed() {
        let response = finish_response(Some(mfa_step_result::Outcome::Completed(MfaCompleted {
            preshared_key: "completed-key".into(),
        })));

        assert!(matches!(
            classify_mfa_response(response, MfaContract::MultiStep),
            Ok(MfaTaskOutcome::Completed { preshared_key }) if preshared_key == "completed-key"
        ));
    }

    #[test]
    fn test_classify_mfa_response_rejects_missing_multi_step_outcome() {
        let response = finish_response(None);
        assert!(matches!(
            classify_mfa_response(response, MfaContract::MultiStep),
            Err(mfa::MfaError::Other { message })
                if message == "MFA flow response did not include an outcome"
        ));
    }

    #[test]
    fn test_classify_mfa_response_legacy_completion() {
        let response = mfa::MfaFinishResponse::Legacy {
            preshared_key: "legacy-key".into(),
        };

        assert!(matches!(
            classify_mfa_response(response, MfaContract::Legacy),
            Ok(MfaTaskOutcome::Completed { preshared_key }) if preshared_key == "legacy-key"
        ));
    }

    #[test]
    fn test_classify_mfa_response_rejects_contract_mismatch() {
        assert!(matches!(
            classify_mfa_response(
                mfa::MfaFinishResponse::Legacy {
                    preshared_key: "legacy-key".into(),
                },
                MfaContract::MultiStep,
            ),
            Err(mfa::MfaError::Other { message })
                if message == "MFA finish response did not match the selected contract"
        ));
        assert!(matches!(
            classify_mfa_response(
                finish_response(Some(mfa_step_result::Outcome::Advanced(MfaAdvanced {
                    next_step: 1,
                }))),
                MfaContract::Legacy,
            ),
            Err(mfa::MfaError::Other { message })
                if message == "MFA finish response did not match the selected contract"
        ));
    }

    #[test]
    fn test_classify_mfa_response_rejects_awaiting_external() {
        let response = finish_response(Some(mfa_step_result::Outcome::AwaitingExternal(
            MfaAwaitingExternal {},
        )));

        assert!(matches!(
            classify_mfa_response(response, MfaContract::MultiStep),
            Err(mfa::MfaError::Other { message })
                if message == "The server returned an unexpected verification state"
        ));
    }

    fn config_session(deadline_timestamp: i64) -> MfaConfigSession {
        MfaConfigSession {
            instance_id: 1,
            proxy_url: Url::parse("https://proxy.example.com").expect("valid proxy URL"),
            session_token: "session-token".into(),
            deadline_timestamp,
            capabilities: MfaCapabilities::default(),
            email_fallback: false,
        }
    }

    fn store_config_session(state: &AppState, uid: Uuid, deadline_timestamp: i64) {
        state
            .mfa_config_sessions
            .lock()
            .expect("mfa_config_sessions mutex poisoned")
            .insert(uid, config_session(deadline_timestamp));
    }

    fn live_session(state: &AppState) -> Uuid {
        let uid = Uuid::new_v4();
        store_config_session(state, uid, Utc::now().timestamp() + 600);
        uid
    }

    fn sessions_are_empty(state: &AppState) -> bool {
        state
            .mfa_config_sessions
            .lock()
            .expect("mfa_config_sessions mutex poisoned")
            .is_empty()
    }

    fn ceremonies_are_empty(state: &AppState) -> bool {
        state
            .mfa_config_ceremonies
            .lock()
            .expect("mfa_config_ceremonies mutex poisoned")
            .is_empty()
    }

    #[test]
    fn test_mfa_config_cancel_before_the_ceremony_expires_the_session() {
        let state = AppState::new(AppConfig::default(), None);
        let uid = live_session(&state);

        cancel_mfa_config_session(&state, uid);

        // The setup claims its ceremony first, then finds the session gone.
        let err = get_mfa_config_session(&state, &uid.to_string()).unwrap_err();
        assert!(err.contains("session_expired"), "{err}");
    }

    #[test]
    fn test_mfa_config_cancel_during_the_ceremony_cancels_the_token() {
        let state = AppState::new(AppConfig::default(), None);
        let uid = live_session(&state);
        let ceremony = CeremonyGuard::register(&state, uid).expect("first ceremony registers");
        assert!(!ceremony.is_cancelled());

        cancel_mfa_config_session(&state, uid);

        // What both the pre-prompt and post-attestation checkpoints read.
        assert!(ceremony.is_cancelled());
        assert!(ceremony.token().is_cancelled());
    }

    #[test]
    fn test_mfa_config_cancel_after_the_ceremony_clears_both_maps() {
        let state = AppState::new(AppConfig::default(), None);
        let uid = live_session(&state);
        drop(CeremonyGuard::register(&state, uid).expect("ceremony registers"));

        cancel_mfa_config_session(&state, uid);

        assert!(sessions_are_empty(&state));
        assert!(ceremonies_are_empty(&state));
    }

    #[test]
    fn test_mfa_config_cancel_of_an_unknown_session_is_harmless() {
        let state = AppState::new(AppConfig::default(), None);

        cancel_mfa_config_session(&state, Uuid::new_v4());

        assert!(sessions_are_empty(&state));
        assert!(ceremonies_are_empty(&state));
    }

    #[test]
    fn test_mfa_config_abort_attempt_cancels_the_token_and_keeps_the_session() {
        let state = AppState::new(AppConfig::default(), None);
        let uid = live_session(&state);
        let attempt = CeremonyGuard::register(&state, uid).expect("attempt registers");

        abort_mfa_config_attempt(&state, uid);

        assert!(attempt.is_cancelled());
        assert!(ceremonies_are_empty(&state));
        assert!(get_mfa_config_session(&state, &uid.to_string()).is_ok());
        drop(CeremonyGuard::register(&state, uid).expect("the slot is free again"));
    }

    #[test]
    fn test_ceremony_guard_rejects_a_second_claim() {
        let state = AppState::new(AppConfig::default(), None);
        let uid = live_session(&state);
        let _first = CeremonyGuard::register(&state, uid).expect("first ceremony registers");

        // The guard is not Debug, so the error comes out by hand.
        let Err(err) = CeremonyGuard::register(&state, uid) else {
            panic!("a second claim must be refused");
        };

        assert!(matches!(err, MfaConfigError::SecurityKey { .. }));
    }

    #[test]
    fn test_ceremony_guard_drop_leaves_a_newer_ceremony_alone() {
        let state = AppState::new(AppConfig::default(), None);
        let uid = live_session(&state);
        let first = CeremonyGuard::register(&state, uid).expect("first ceremony registers");
        cancel_mfa_config_session(&state, uid);
        let second = CeremonyGuard::register(&state, uid).expect("the slot is free again");

        drop(first);

        assert!(!second.is_cancelled());
        // Read out before asserting, or a failure poisons the lock the live guard still needs.
        let held = state
            .mfa_config_ceremonies
            .lock()
            .expect("mfa_config_ceremonies mutex poisoned")
            .get(&uid)
            .map(|ceremony| ceremony.id);
        assert_eq!(held, Some(second.id));
    }

    #[test]
    fn test_parse_mfa_config_session_id_rejects_a_malformed_id() {
        assert!(parse_mfa_config_session_id("not-a-uuid").is_err());
        assert!(parse_mfa_config_session_id(&Uuid::new_v4().to_string()).is_ok());
    }

    #[test]
    fn test_get_mfa_config_session_prunes_an_expired_entry() {
        let state = AppState::new(AppConfig::default(), None);
        let uid = Uuid::new_v4();
        store_config_session(&state, uid, Utc::now().timestamp() - 1);

        let err = get_mfa_config_session(&state, &uid.to_string()).unwrap_err();

        assert!(err.contains("session_expired"), "{err}");
        assert!(sessions_are_empty(&state));
    }
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos", windows)))]
mod enrollment_tests;
