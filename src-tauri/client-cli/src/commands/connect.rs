use std::io::{stderr, stdin, IsTerminal};

use defguard_client_posture::{authorize_posture_session, get_posture_data};
use defguard_client_proto::defguard::client_types::MfaMethod;
use defguard_core::{
    connection::{active_state::active_state, bring_up, ConnectionTarget},
    database::models::{instance::Instance, location::LocationMfaMethod, Id},
    ConnectionType,
};
use secrecy::ExposeSecret;
use serde_json::{json, Value};
use tracing::info;

use crate::{
    mfa,
    mfa_code::CodeSource,
    output::CommandOutput,
    resolve::{resolve_connect_target, ResolvedTarget, TargetSpec},
    state::{CliError, State},
};

#[allow(clippy::too_many_arguments)]
pub async fn handle(
    state: &State,
    name: Option<&str>,
    tunnel: bool,
    id: Option<i64>,
    instance: Option<&str>,
    code: Option<&str>,
    code_command: Option<&str>,
    mfa_method: Option<&str>,
    mfa_steps: &[String],
    qr_file: Option<&str>,
    all_traffic: bool,
    predefined_traffic: bool,
    json: bool,
) -> Result<ConnectResult, CliError> {
    // Per-call routing override: --all-traffic = true, --predefined-traffic = false,
    // neither = None (use the location/tunnel default).
    let routing_override: Option<bool> = if all_traffic {
        Some(true)
    } else if predefined_traffic {
        Some(false)
    } else {
        None
    };

    let spec = TargetSpec {
        name: name.map(String::from),
        tunnel,
        id,
        instance: instance.map(String::from),
    };

    let target = resolve_connect_target(&spec, &state.pool).await?;

    match &target {
        ResolvedTarget::Tunnel(_) => Instance::ensure_tunnels_enabled(&state.pool).await?,
        ResolvedTarget::Location(location) => {
            Instance::ensure_device_not_blocked(&state.pool, location.instance_id).await?;
        }
    }

    // Idempotency: if the target is already connected, report and exit 0.
    let (target_id, target_connection_type, target_name) = match &target {
        ResolvedTarget::Location(loc) => (loc.id, ConnectionType::Location, loc.name.as_str()),
        ResolvedTarget::Tunnel(tun) => (tun.id, ConnectionType::Tunnel, tun.name.as_str()),
    };
    let active: Vec<(Id, ConnectionType)> = active_state(&state.pool)
        .await?
        .iter()
        .map(|c| (c.target_id, c.connection_type))
        .collect();
    if active.contains(&(target_id, target_connection_type)) {
        return Ok(ConnectResult::AlreadyConnected {
            name: target_name.to_string(),
        });
    }

    let (target_name, psk, mtu) = match &target {
        ResolvedTarget::Location(location) => {
            // Multi-step locations choose one method per step; single-step
            // locations keep the legacy method selection.
            let multistep = location.effective_mfa_steps().len() > 1;
            if multistep || location.mfa_enabled() {
                let (plan, interacted) = if multistep {
                    if mfa_method.is_some() {
                        return Err(CliError::InvalidInput(format!(
                            "Location '{}' uses multiple MFA steps; use --mfa-step instead of --mfa-method.",
                            location.name
                        )));
                    }
                    mfa::resolve_step_plan(location, mfa_steps, stdin().is_terminal())?
                } else {
                    if !mfa_steps.is_empty() {
                        return Err(CliError::InvalidInput(format!(
                            "Location '{}' has one MFA step; use --mfa-method instead of --mfa-step.",
                            location.name
                        )));
                    }
                    (vec![mfa::resolve_method(location, mfa_method)?], false)
                };

                mfa::validate_mfa_flags(&plan, &location.name, code, code_command, qr_file)?;

                // A headless process needs --qr-file before starting a mobile
                // approval step.
                if plan.contains(&MfaMethod::MobileApprove)
                    && !stderr().is_terminal()
                    && qr_file.is_none()
                {
                    return Err(CliError::InvalidInput(
                        "No QR display available (stderr is not a TTY). \
                         Use --qr-file <path> to save the QR as a PNG image."
                            .into(),
                    ));
                }

                let instance = Instance::find_by_id(&state.pool, location.instance_id)
                    .await
                    .map_err(|e| CliError::Other(format!("Failed to load instance: {e}")))?
                    .ok_or_else(|| {
                        CliError::Other(format!("Instance {} not found", location.instance_id))
                    })?;

                // When posture is also required, collect posture data and pass it
                // into the MFA start request so the server can validate both together.
                let posture_data = if location.posture_check_required {
                    Some(
                        get_posture_data()
                            .await
                            .map_err(|e| CliError::Other(e.to_string()))?,
                    )
                } else {
                    None
                };

                let psk = if multistep {
                    let psk = mfa::authorize_multistep(
                        location,
                        code_command,
                        &plan,
                        &instance,
                        posture_data,
                        &state.pool,
                        qr_file,
                        json,
                    )
                    .await?;
                    // Interactive choices are one-off; show the command needed
                    // to save the plan.
                    if interacted && !json {
                        eprintln!(
                            "Save this plan with `defguard-client location set '{}' {}`.",
                            location.name,
                            plan.iter()
                                .map(|method| format!(
                                    "--mfa-step {}",
                                    LocationMfaMethod::from(*method).as_str()
                                ))
                                .collect::<Vec<_>>()
                                .join(" ")
                        );
                    }
                    psk
                } else if plan[0] == MfaMethod::Oidc {
                    mfa::authorize_oidc(location, &instance, posture_data, &state.pool, json)
                        .await?
                } else if plan[0] == MfaMethod::MobileApprove {
                    mfa::authorize_mobile_approve(
                        location,
                        &instance,
                        posture_data,
                        qr_file,
                        &state.pool,
                        json,
                    )
                    .await?
                } else {
                    // Determine the MFA code source from CLI flags.
                    let code_source = code
                        .map(|c| CodeSource::Literal(c.to_string()))
                        .or_else(|| code_command.map(|cmd| CodeSource::Command(cmd.to_string())));

                    let source = if let Some(code_source) = code_source {
                        code_source
                    } else if stdin().is_terminal() {
                        CodeSource::Interactive
                    } else {
                        return Err(CliError::MfaInputRequired(format!(
                            "Location '{}' requires MFA but no --code, --code-command, or TTY is available.",
                            location.name
                        )));
                    };

                    mfa::authorize(
                        location,
                        &source,
                        &instance,
                        plan[0],
                        posture_data,
                        &state.pool,
                    )
                    .await?
                };
                (
                    location.name.clone(),
                    Some(psk.expose_secret().to_string()),
                    state.app_config.mtu(),
                )
            } else if location.posture_check_required {
                // Posture only (no MFA).
                let psk = authorize_posture_session(location)
                    .await
                    .map_err(|e| CliError::Other(e.to_string()))?;
                (location.name.clone(), psk, state.app_config.mtu())
            } else {
                (location.name.clone(), None, state.app_config.mtu())
            }
        }
        ResolvedTarget::Tunnel(tun) => (
            tun.name.clone(),
            tun.preshared_key.clone(),
            state.app_config.mtu(),
        ),
    };

    info!("Connecting to {target_name}...");
    let conn_target = match target {
        ResolvedTarget::Location(loc) => ConnectionTarget::Location(loc),
        ResolvedTarget::Tunnel(tun) => ConnectionTarget::Tunnel(tun),
    };

    bring_up(conn_target, psk, mtu, &state.pool, routing_override).await?;

    Ok(ConnectResult::Connected { name: target_name })
}

pub enum ConnectResult {
    /// A new connection was established.
    Connected { name: String },
    /// The target was already connected (idempotent).
    AlreadyConnected { name: String },
}

impl CommandOutput for ConnectResult {
    fn human(&self) -> String {
        match self {
            ConnectResult::Connected { name } => format!("Connected to {name}"),
            ConnectResult::AlreadyConnected { name } => {
                format!("Already connected to {name}")
            }
        }
    }

    fn json(&self) -> Value {
        match self {
            ConnectResult::Connected { name } => json!({
                "connected": name,
            }),
            ConnectResult::AlreadyConnected { name } => json!({
                "connected": name,
                "already": true,
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use defguard_core::{
        app_config::AppConfig,
        database::{
            models::{
                instance::{ClientTrafficPolicy, DeviceStatus, OpenIdProviderKind},
                location::{Location, LocationMfaMode, ServiceLocationMode},
                NoId,
            },
            DbPool,
        },
        mfa_contract::MfaContract,
    };
    use sqlx::types::Json;

    use super::*;

    #[sqlx::test(migrations = "../migrations")]
    async fn test_blocked_device_is_refused_before_mfa(pool: DbPool) {
        let instance = Instance {
            id: NoId,
            name: "acme".into(),
            uuid: "uuid-acme".into(),
            url: "https://acme.example".into(),
            proxy_url: "https://proxy.acme.example".into(),
            username: "alice".into(),
            token: None,
            client_traffic_policy: ClientTrafficPolicy::None,
            enterprise_enabled: true,
            disable_tunnels: false,
            openid_display_name: None,
            openid_provider_kind: OpenIdProviderKind::Custom,
            mfa_configured_methods: None,
            mfa_contract: MfaContract::Legacy,
            mfa_capabilities: None,
            smtp_configured: None,
            openid_available: None,
            device_status: Some(DeviceStatus::Blocked),
        }
        .save(&pool)
        .await
        .unwrap();
        Location {
            id: NoId,
            instance_id: instance.id,
            network_id: 1,
            name: "office".into(),
            address: "10.0.0.2/24".into(),
            pubkey: "pk-loc-office".into(),
            endpoint: "1.2.3.4:51820".into(),
            allowed_ips: "10.0.0.0/24".into(),
            dns: None,
            route_all_traffic: false,
            keepalive_interval: 25,
            location_mfa_mode: LocationMfaMode::Internal,
            service_location_mode: ServiceLocationMode::Disabled,
            mfa_method: None,
            posture_check_required: false,
            mfa_steps: Json::default(),
            mfa_step_plan: Json::default(),
            client_mtu: None,
            auto_connect: false,
        }
        .save(&pool)
        .await
        .unwrap();
        let state = State {
            pool,
            app_config: AppConfig::default(),
        };

        let result = handle(
            &state,
            Some("office"),
            false,
            None,
            None,
            None,
            None,
            None,
            &[],
            None,
            false,
            false,
            true,
        )
        .await;

        match result {
            Err(err) => assert_eq!(
                err.to_string(),
                defguard_core::error::Error::DeviceBlocked.to_string()
            ),
            Ok(_) => panic!("a blocked device must not connect"),
        }
    }

    #[test]
    fn test_connected_human() {
        let result = ConnectResult::Connected {
            name: "office".to_string(),
        };
        assert_eq!(result.human(), "Connected to office");
    }

    #[test]
    fn test_already_connected_human() {
        let result = ConnectResult::AlreadyConnected {
            name: "office".to_string(),
        };
        assert_eq!(result.human(), "Already connected to office");
    }

    #[test]
    fn test_connected_json() {
        let result = ConnectResult::Connected {
            name: "office".to_string(),
        };
        let json = result.json();
        assert_eq!(json["connected"], "office");
        assert!(json["already"].is_null());
    }

    #[test]
    fn test_already_connected_json() {
        let result = ConnectResult::AlreadyConnected {
            name: "office".to_string(),
        };
        let json = result.json();
        assert_eq!(json["connected"], "office");
        assert_eq!(json["already"], true);
    }

    #[test]
    fn test_json_no_message_field() {
        let result = ConnectResult::Connected {
            name: "office".to_string(),
        };
        let json = result.json();
        assert!(json["message"].is_null());
    }

    #[test]
    fn test_exit_code_zero() {
        let result = ConnectResult::Connected {
            name: "office".to_string(),
        };
        assert_eq!(result.exit_code(), 0);
    }
}
