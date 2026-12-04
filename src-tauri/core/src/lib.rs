use std::{fmt, path::PathBuf, str::FromStr};
#[cfg(unix)]
use std::{
    fs::{set_permissions, Permissions},
    os::unix::fs::PermissionsExt,
};

use chrono::{Duration, NaiveDateTime, Utc};
use database::models::{
    location::{infer_mfa_method, Location, LocationMfaMode, LocationMfaStep, ServiceLocationMode},
    Id,
};
use defguard_client_proto::defguard::client_types::DeviceConfig;
use defguard_wireguard_rs::net::IpAddrMask;
use serde::{Deserialize, Serialize};
use sqlx::types::Json;

pub mod app_config;
pub mod connection;
pub mod connection_ability;
pub mod database;
pub mod enrollment;
pub mod error;
pub mod events;
pub mod mfa;
pub mod mfa_config;
pub mod mfa_contract;
pub mod proxy;
#[cfg(test)]
mod test_helpers;
pub mod version;
pub mod wg_config;

// Re-export proto module for backward compatibility within core.
pub use defguard_client_proto::defguard as proto;

use crate::database::models::NoId;

#[macro_use]
extern crate log;

const BUNDLE_IDENTIFIER: &str = "net.defguard";

/// Returns the path to the user's data directory.
#[must_use]
pub fn app_data_dir() -> Option<PathBuf> {
    dirs_next::data_dir().map(|dir| dir.join(BUNDLE_IDENTIFIER))
}

/// Ensures path has appropriate permissions set (dg25-28):
/// - 700 for directories
/// - 600 for files
#[cfg(unix)]
pub fn set_perms(path: &std::path::Path) {
    let perms = if path.is_dir() { 0o700 } else { 0o600 };
    if let Err(err) = set_permissions(path, Permissions::from_mode(perms)) {
        warn!(
            "Failed to set permissions on path {}: {err}",
            path.display()
        );
    }
}

/// Location type used in commands to check if we use tunnel or location
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
pub enum ConnectionType {
    Tunnel,
    Location,
}

impl fmt::Display for ConnectionType {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            ConnectionType::Tunnel => write!(f, "tunnel"),
            ConnectionType::Location => write!(f, "location"),
        }
    }
}

/// Common fields for Tunnel and Location
#[derive(Debug, Serialize, Deserialize)]
pub struct CommonWireguardFields {
    pub instance_id: Id,
    pub network_id: Id,
    pub name: String,
    pub address: String,
    pub pubkey: String,
    pub endpoint: String,
    pub allowed_ips: String,
    pub dns: Option<String>,
    pub route_all_traffic: bool,
}

/// Common fields for Connection and TunnelConnection due to shared command
#[derive(Debug, Serialize, Deserialize)]
pub struct CommonConnection<I = NoId> {
    pub id: I,
    pub location_id: Id,
    pub start: NaiveDateTime,
    pub end: NaiveDateTime,
    pub connection_type: ConnectionType,
}

/// Common fields for LocationStats and TunnelStats due to shared command
#[derive(Debug, Serialize, Deserialize)]
pub struct CommonLocationStats<I = NoId> {
    pub id: I,
    pub location_id: Id,
    pub upload: i64,
    pub download: i64,
    pub last_handshake: i64,
    pub collected_at: NaiveDateTime,
    pub listen_port: u32,
    pub persistent_keepalive_interval: Option<u16>,
    pub connection_type: ConnectionType,
}

/// Common fields for ConnectionInfo and TunnelConnectionInfo due to shared command
#[derive(Debug, Serialize)]
pub struct CommonConnectionInfo {
    pub id: Id,
    pub location_id: Id,
    pub start: NaiveDateTime,
    pub end: NaiveDateTime,
    pub upload: Option<i64>,
    pub download: Option<i64>,
}

pub const DEFAULT_ROUTE_IPV4: &str = "0.0.0.0/0";
pub const DEFAULT_ROUTE_IPV6: &str = "::/0";

#[must_use]
pub fn is_default_route(network: &IpAddrMask) -> bool {
    network.cidr == 0
}

/// Skips entries that fail to parse
#[must_use]
pub fn routed_networks(
    address: &str,
    allowed_ips: &str,
    route_all_traffic: bool,
) -> Vec<IpAddrMask> {
    let allowed_ips = if route_all_traffic {
        format!("{DEFAULT_ROUTE_IPV4},{DEFAULT_ROUTE_IPV6}")
    } else {
        allowed_ips.to_string()
    };
    address
        .split(',')
        .chain(allowed_ips.split(','))
        .filter_map(|entry| IpAddrMask::from_str(entry.trim()).ok())
        .collect()
}

/// A default route conflicts only with another default route, so one "route all traffic"
/// connection can run next to split-tunnel connections.
#[must_use]
pub fn networks_conflict(a: &IpAddrMask, b: &IpAddrMask) -> bool {
    if a.address.is_ipv4() != b.address.is_ipv4() {
        return false;
    }
    if is_default_route(a) || is_default_route(b) {
        return a.cidr == b.cidr;
    }
    let cidr = a.cidr.min(b.cidr);
    IpAddrMask::new(a.address, cidr).normalized() == IpAddrMask::new(b.address, cidr).normalized()
}

pub enum DateTimeAggregation {
    Hour,
    Second,
}

impl DateTimeAggregation {
    #[must_use]
    pub fn fstring(&self) -> &'static str {
        match self {
            Self::Hour => "%Y-%m-%d %H:00:00",
            Self::Second => "%Y-%m-%d %H:%M:%S",
        }
    }
}

pub fn get_aggregation(from: NaiveDateTime) -> Result<DateTimeAggregation, error::Error> {
    let aggregation = match Utc::now().naive_utc() - from {
        duration if duration >= Duration::hours(8) => Ok(DateTimeAggregation::Hour),
        duration if duration < Duration::zero() => Err(error::Error::InternalError(format!(
            "Negative duration between dates: now ({}) and {from}",
            Utc::now().naive_utc(),
        ))),
        _ => Ok(DateTimeAggregation::Second),
    }?;
    Ok(aggregation)
}

#[must_use]
pub fn into_location(dev_config: DeviceConfig, instance_id: Id) -> Location<NoId> {
    use LocationMfaMode as MfaMode;
    use ServiceLocationMode as SLocationMode;

    #[allow(deprecated)]
    let location_mfa_mode = match dev_config.location_mfa_mode {
        Some(_location_mfa_mode) => dev_config.location_mfa_mode().into(),
        None =>
        {
            #[allow(deprecated)]
            if dev_config.mfa_enabled {
                MfaMode::Internal
            } else {
                MfaMode::Disabled
            }
        }
    };

    let service_location_mode = match dev_config.service_location_mode {
        Some(_service_location_mode) => dev_config.service_location_mode().into(),
        None => SLocationMode::Disabled,
    };

    let mut location = Location {
        id: NoId,
        instance_id,
        network_id: dev_config.network_id,
        name: dev_config.network_name,
        address: dev_config.assigned_ip,
        pubkey: dev_config.pubkey,
        endpoint: dev_config.endpoint,
        allowed_ips: dev_config.allowed_ips,
        dns: dev_config.dns,
        route_all_traffic: false,
        keepalive_interval: dev_config.keepalive_interval.into(),
        location_mfa_mode,
        service_location_mode,
        mfa_method: infer_mfa_method(location_mfa_mode, None),
        posture_check_required: dev_config.posture_check_required.unwrap_or_default(),
        mfa_steps: Json(
            dev_config
                .steps
                .into_iter()
                .map(LocationMfaStep::from)
                .collect::<Vec<_>>(),
        ),
        mfa_step_plan: Json::default(),
        client_mtu: dev_config.mtu,
        auto_connect: false,
    };
    if location.mfa_steps.0.is_empty() {
        location.mfa_steps = Json(location.effective_mfa_steps());
    }
    location
}

#[cfg(test)]
#[allow(deprecated)]
mod tests {
    use chrono::{Duration, Utc};
    use defguard_client_proto::defguard::client_types::{
        DeviceConfig, MfaMethod as ProtoMfaMethod, MfaStep as ProtoMfaStep,
        MfaStepMethod as ProtoMfaStepMethod,
    };

    use super::{get_aggregation, into_location, networks_conflict, DateTimeAggregation};
    use crate::database::models::location::{LocationMfaMethod, LocationMfaMode};

    #[test]
    fn test_networks_conflict() {
        let conflict =
            |a: &str, b: &str| networks_conflict(&a.parse().unwrap(), &b.parse().unwrap());

        assert!(conflict("10.0.0.0/8", "10.0.0.0/8"));
        assert!(conflict("10.0.0.0/8", "10.1.0.0/16"));
        assert!(conflict("10.1.0.0/16", "10.0.0.0/8"));
        assert!(!conflict("10.0.0.0/16", "10.1.0.0/16"));
        assert!(conflict("0.0.0.0/0", "0.0.0.0/0"));
        assert!(conflict("::/0", "::/0"));
        assert!(!conflict("0.0.0.0/0", "10.0.0.0/8"));
        assert!(!conflict("10.0.0.0/8", "0.0.0.0/0"));
        assert!(!conflict("0.0.0.0/0", "::/0"));
        assert!(!conflict("10.0.0.0/8", "fd00::/8"));
        assert!(conflict("10.6.0.2/24", "10.6.0.0/24"));
    }

    #[test]
    fn test_get_aggregation_hour() {
        // 8 hours or older aggregates per hour.
        let from = Utc::now().naive_utc() - Duration::hours(9);
        assert!(matches!(
            get_aggregation(from).unwrap(),
            DateTimeAggregation::Hour
        ));
    }

    #[test]
    fn test_get_aggregation_second() {
        // Recent ranges aggregate per second.
        let from = Utc::now().naive_utc() - Duration::minutes(1);
        assert!(matches!(
            get_aggregation(from).unwrap(),
            DateTimeAggregation::Second
        ));
    }

    #[test]
    fn test_get_aggregation_future_errors() {
        // A timestamp in the future yields a negative duration and is rejected.
        let from = Utc::now().naive_utc() + Duration::hours(1);
        assert!(get_aggregation(from).is_err());
    }

    fn base_dev_config() -> DeviceConfig {
        DeviceConfig {
            network_id: 7,
            network_name: "net".into(),
            endpoint: "1.2.3.4:51820".into(),
            assigned_ip: "10.6.0.2".into(),
            pubkey: "pk".into(),
            allowed_ips: "0.0.0.0/0".into(),
            keepalive_interval: 25,
            ..Default::default()
        }
    }

    #[test]
    fn test_into_location_maps_fields() {
        let location = into_location(base_dev_config(), 3);
        assert_eq!(location.instance_id, 3);
        assert_eq!(location.network_id, 7);
        assert_eq!(location.name, "net");
        assert_eq!(location.address, "10.6.0.2");
        assert_eq!(location.endpoint, "1.2.3.4:51820");
        assert_eq!(location.allowed_ips, "0.0.0.0/0");
        assert_eq!(location.keepalive_interval, 25);
        assert!(!location.route_all_traffic);
        assert!(!location.posture_check_required);
    }

    #[test]
    fn test_into_location_maps_client_mtu() {
        // Cores that don't send an MTU leave the location without one.
        let location = into_location(base_dev_config(), 3);
        assert_eq!(location.client_mtu, None);

        let mut cfg = base_dev_config();
        cfg.mtu = Some(1380);
        let location = into_location(cfg, 3);
        assert_eq!(location.client_mtu, Some(1380));
    }

    #[test]
    fn test_into_location_mfa_mode_from_deprecated_flag() {
        // With no explicit mode, the deprecated mfa_enabled flag drives the mode.
        let mut cfg = base_dev_config();
        #[allow(deprecated)]
        {
            cfg.mfa_enabled = true;
        }
        let location = into_location(cfg, 1);
        assert_eq!(location.location_mfa_mode, LocationMfaMode::Internal);
        // Internal mode with no configured method resolves to Totp.
        assert_eq!(location.mfa_method, Some(LocationMfaMethod::Totp));
    }

    #[test]
    fn test_into_location_legacy_internal_synthesizes_single_step() {
        let mut cfg = base_dev_config();
        cfg.location_mfa_mode = Some(crate::proto::client_types::LocationMfaMode::Internal as i32);
        let location = into_location(cfg, 1);
        assert_eq!(location.mfa_steps.0.len(), 1);
        assert_eq!(
            location.mfa_steps.0[0]
                .methods
                .iter()
                .map(|entry| entry.method)
                .collect::<Vec<_>>(),
            vec![
                LocationMfaMethod::Totp,
                LocationMfaMethod::Email,
                LocationMfaMethod::MobileApprove
            ]
        );
        assert!(location.mfa_steps.0[0]
            .methods
            .iter()
            .all(|entry| entry.configured));
    }

    #[test]
    fn test_into_location_legacy_disabled_has_no_steps() {
        let location = into_location(base_dev_config(), 1);
        assert_eq!(location.location_mfa_mode, LocationMfaMode::Disabled);
        assert!(location.mfa_steps.0.is_empty());
    }

    #[test]
    fn test_into_location_steps_win_over_deprecated_mode() {
        let mut cfg = base_dev_config();
        cfg.location_mfa_mode = Some(crate::proto::client_types::LocationMfaMode::Internal as i32);
        cfg.steps = vec![ProtoMfaStep {
            methods: vec![ProtoMfaStepMethod {
                method: ProtoMfaMethod::Oidc as i32,
                configured: false,
            }],
        }];
        let location = into_location(cfg, 1);
        assert_eq!(location.mfa_steps.0.len(), 1);
        assert_eq!(location.mfa_steps.0[0].methods.len(), 1);
        assert_eq!(
            location.mfa_steps.0[0].methods[0].method,
            LocationMfaMethod::Oidc
        );
        assert!(!location.mfa_steps.0[0].methods[0].configured);
    }

    #[test]
    fn test_into_location_explicit_mfa_mode() {
        let mut cfg = base_dev_config();
        cfg.location_mfa_mode = Some(crate::proto::client_types::LocationMfaMode::External as i32);
        let location = into_location(cfg, 1);
        assert_eq!(location.location_mfa_mode, LocationMfaMode::External);
        // External mode always resolves to OIDC.
        assert_eq!(location.mfa_method, Some(LocationMfaMethod::Oidc));
    }
}
