#[cfg(not(target_os = "macos"))]
use std::str::FromStr;
use std::{collections::HashMap, fmt};

use defguard_wireguard_rs::net::IpAddrMask;
#[cfg(not(target_os = "macos"))]
use defguard_wireguard_rs::{key::Key, peer::Peer, InterfaceConfiguration};
use serde::{Deserialize, Serialize};
use sqlx::{
    prelude::Type, query, query_as, query_scalar, types::Json, SqliteConnection, SqliteExecutor,
};

#[cfg(not(target_os = "macos"))]
use super::wireguard_keys::WireguardKeys;
use super::{Id, NoId};
use crate::{
    database::{
        models::instance::{ClientTrafficPolicy, Instance},
        DbPool,
    },
    error::Error,
    proto::client_types::{
        LocationMfaMode as ProtoLocationMfaMode, MfaMethod as ProtoMfaMethod,
        MfaStep as ProtoMfaStep, ServiceLocationMode as ProtoServiceLocationMode,
    },
};
#[cfg(not(target_os = "macos"))]
use crate::{DEFAULT_ROUTE_IPV4, DEFAULT_ROUTE_IPV6};

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize, Type)]
#[repr(u32)]
#[serde(rename_all = "lowercase")]
pub enum LocationMfaMode {
    Disabled = 1,
    Internal = 2,
    External = 3,
}

impl From<ProtoLocationMfaMode> for LocationMfaMode {
    fn from(value: ProtoLocationMfaMode) -> Self {
        match value {
            ProtoLocationMfaMode::Unspecified | ProtoLocationMfaMode::Disabled => {
                LocationMfaMode::Disabled
            }
            ProtoLocationMfaMode::Internal => LocationMfaMode::Internal,
            ProtoLocationMfaMode::External => LocationMfaMode::External,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize, Type)]
#[repr(u32)]
#[serde(rename_all = "lowercase")]
pub enum ServiceLocationMode {
    Disabled = 1,
    PreLogon = 2,
    AlwaysOn = 3,
}

impl From<ProtoServiceLocationMode> for ServiceLocationMode {
    fn from(value: ProtoServiceLocationMode) -> Self {
        match value {
            ProtoServiceLocationMode::Unspecified | ProtoServiceLocationMode::Disabled => {
                ServiceLocationMode::Disabled
            }
            ProtoServiceLocationMode::Prelogon => ServiceLocationMode::PreLogon,
            ProtoServiceLocationMode::Alwayson => ServiceLocationMode::AlwaysOn,
        }
    }
}

/// Discriminants match the proto `MfaMethod` enum, except for `Fido2`, which the
/// protocol does not carry yet and which is therefore handled entirely on the
/// client.
#[derive(
    Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord, Hash, Type,
)]
#[repr(u32)]
#[serde(rename_all = "lowercase")]
pub enum LocationMfaMethod {
    Totp = 0,
    Email = 1,
    Oidc = 2,
    Biometric = 3,
    MobileApprove = 4,
    Fido2 = 5,
}

impl LocationMfaMethod {
    #[must_use]
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Totp => "totp",
            Self::Email => "email",
            Self::Oidc => "oidc",
            Self::Biometric => "biometric",
            Self::MobileApprove => "mobile",
            Self::Fido2 => "fido2",
        }
    }
}

impl From<ProtoMfaMethod> for LocationMfaMethod {
    fn from(value: ProtoMfaMethod) -> Self {
        match value {
            ProtoMfaMethod::Totp => Self::Totp,
            ProtoMfaMethod::Email => Self::Email,
            ProtoMfaMethod::Oidc => Self::Oidc,
            ProtoMfaMethod::Biometric => Self::Biometric,
            ProtoMfaMethod::MobileApprove => Self::MobileApprove,
            ProtoMfaMethod::Fido2 => Self::Fido2,
        }
    }
}

impl From<LocationMfaMethod> for ProtoMfaMethod {
    fn from(value: LocationMfaMethod) -> Self {
        match value {
            LocationMfaMethod::Totp => Self::Totp,
            LocationMfaMethod::Email => Self::Email,
            LocationMfaMethod::Oidc => Self::Oidc,
            LocationMfaMethod::Biometric => Self::Biometric,
            LocationMfaMethod::MobileApprove => Self::MobileApprove,
            LocationMfaMethod::Fido2 => Self::Fido2,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, Eq, Hash, PartialEq)]
pub struct LocationMfaStepMethod {
    pub method: LocationMfaMethod,
    pub configured: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize, Eq, Hash, PartialEq)]
pub struct LocationMfaStep {
    pub methods: Vec<LocationMfaStepMethod>,
}

impl From<ProtoMfaStep> for LocationMfaStep {
    fn from(value: ProtoMfaStep) -> Self {
        Self {
            methods: value
                .methods
                .iter()
                .map(|entry| LocationMfaStepMethod {
                    method: entry.method().into(),
                    configured: entry.configured,
                })
                .collect(),
        }
    }
}

#[must_use]
pub fn legacy_mfa_steps(mode: LocationMfaMode) -> Vec<LocationMfaStep> {
    let methods = match mode {
        LocationMfaMode::Disabled => return Vec::new(),
        LocationMfaMode::Internal => vec![
            LocationMfaMethod::Totp,
            LocationMfaMethod::Email,
            LocationMfaMethod::MobileApprove,
        ],
        LocationMfaMode::External => vec![LocationMfaMethod::Oidc],
    };
    vec![LocationMfaStep {
        methods: methods
            .into_iter()
            .map(|method| LocationMfaStepMethod {
                method,
                configured: true,
            })
            .collect(),
    }]
}

#[must_use]
pub fn infer_mfa_method(
    mode: LocationMfaMode,
    method: Option<LocationMfaMethod>,
) -> Option<LocationMfaMethod> {
    match mode {
        LocationMfaMode::Disabled => method,
        LocationMfaMode::Internal => match method {
            Some(LocationMfaMethod::Oidc) | None => Some(LocationMfaMethod::Totp),
            Some(m) => Some(m),
        },
        LocationMfaMode::External => Some(LocationMfaMethod::Oidc),
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, Eq, Hash, PartialEq)]
pub struct Location<I = NoId> {
    pub id: I,
    pub instance_id: Id,
    // Native ID of network from Defguard
    pub network_id: Id,
    pub name: String,
    pub address: String,
    pub pubkey: String, // Remote
    pub endpoint: String,
    pub allowed_ips: String,
    pub dns: Option<String>,
    pub route_all_traffic: bool,
    pub keepalive_interval: i64,
    pub location_mfa_mode: LocationMfaMode,
    pub service_location_mode: ServiceLocationMode,
    pub mfa_method: Option<LocationMfaMethod>,
    #[serde(default)]
    pub posture_check_required: bool,
    #[serde(default)]
    pub mfa_steps: Json<Vec<LocationMfaStep>>,
    #[serde(default)]
    pub mfa_step_plan: Json<Vec<LocationMfaMethod>>,
    /// MTU suggested by Defguard Core for this location. Used only when MTU not set in the
    /// application settings.
    #[serde(default)]
    pub client_mtu: Option<u32>,
    #[serde(default)]
    pub auto_connect: bool,
}

impl<I> Location<I> {
    #[must_use]
    pub fn effective_mfa_steps(&self) -> Vec<LocationMfaStep> {
        if self.mfa_steps.0.is_empty() {
            legacy_mfa_steps(self.location_mfa_mode)
        } else {
            self.mfa_steps.0.clone()
        }
    }

    #[must_use]
    pub fn mfa_enabled(&self) -> bool {
        !self.effective_mfa_steps().is_empty()
    }
}

impl fmt::Display for Location<Id> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}(ID: {})", self.name, self.id)
    }
}

impl fmt::Display for Location<NoId> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.name)
    }
}

impl Location<Id> {
    /// Ignores service locations
    pub async fn all<'e, E>(executor: E, include_service_locations: bool) -> sqlx::Result<Vec<Self>>
    where
        E: SqliteExecutor<'e>,
    {
        let max_service_location_mode =
            Self::get_service_location_mode_filter(include_service_locations);
        query_as!(
            Self,
            "SELECT id, instance_id, name, address, pubkey, endpoint, allowed_ips, dns, \
            network_id, route_all_traffic, keepalive_interval, \
            location_mfa_mode \"location_mfa_mode: LocationMfaMode\", \
            service_location_mode \"service_location_mode: ServiceLocationMode\", \
            mfa_method \"mfa_method: _\", posture_check_required, mfa_steps \"mfa_steps: _\", \
            mfa_step_plan \"mfa_step_plan: _\", client_mtu \"client_mtu: _\", auto_connect \
            FROM location WHERE service_location_mode <= $1 \
            ORDER BY name ASC",
            max_service_location_mode
        )
        .fetch_all(executor)
        .await
    }

    pub async fn exist<'e, E>(executor: E, include_service_locations: bool) -> sqlx::Result<bool>
    where
        E: SqliteExecutor<'e>,
    {
        let max_service_location_mode =
            Self::get_service_location_mode_filter(include_service_locations);
        let result = query_scalar!(
            "SELECT EXISTS (SELECT 1 FROM location WHERE service_location_mode <= $1)",
            max_service_location_mode
        )
        .fetch_one(executor)
        .await?;

        Ok(result != 0)
    }

    /// Find locations by name (excluding service locations).
    /// Returns all matches - callers must handle cross-instance ambiguity.
    pub async fn find_by_name<'e, E>(executor: E, name: &str) -> sqlx::Result<Vec<Self>>
    where
        E: SqliteExecutor<'e>,
    {
        let max = Self::get_service_location_mode_filter(false);
        query_as!(
            Self,
            "SELECT id, instance_id, name, address, pubkey, endpoint, allowed_ips, dns, \
            network_id, route_all_traffic, keepalive_interval, \
            location_mfa_mode \"location_mfa_mode: LocationMfaMode\", \
            service_location_mode \"service_location_mode: ServiceLocationMode\", \
            mfa_method \"mfa_method: _\", posture_check_required, mfa_steps \"mfa_steps: _\", \
            mfa_step_plan \"mfa_step_plan: _\", client_mtu \"client_mtu: _\", auto_connect \
            FROM location WHERE name = $1 AND service_location_mode <= $2 ORDER BY name ASC",
            name,
            max,
        )
        .fetch_all(executor)
        .await
    }

    pub async fn save<'e, E>(&mut self, executor: E) -> sqlx::Result<()>
    where
        E: SqliteExecutor<'e>,
    {
        // Update the existing record when there is an ID
        query!(
            "UPDATE location SET instance_id = $1, name = $2, address = $3, pubkey = $4, \
            endpoint = $5, allowed_ips = $6, dns = $7, network_id = $8, route_all_traffic = $9, \
            keepalive_interval = $10, location_mfa_mode = $11, service_location_mode = $12, \
            mfa_method = $13, posture_check_required = $14, mfa_steps = $15, \
            mfa_step_plan = $16, client_mtu = $17, auto_connect = $18 \
            WHERE id = $19",
            self.instance_id,
            self.name,
            self.address,
            self.pubkey,
            self.endpoint,
            self.allowed_ips,
            self.dns,
            self.network_id,
            self.route_all_traffic,
            self.keepalive_interval,
            self.location_mfa_mode,
            self.service_location_mode,
            self.mfa_method,
            self.posture_check_required,
            self.mfa_steps,
            self.mfa_step_plan,
            self.client_mtu,
            self.auto_connect,
            self.id,
        )
        .execute(executor)
        .await?;

        Ok(())
    }

    pub async fn find_by_id<'e, E>(executor: E, location_id: Id) -> sqlx::Result<Option<Self>>
    where
        E: SqliteExecutor<'e>,
    {
        query_as!(
            Self,
            "SELECT id \"id: _\", instance_id, name, address, pubkey, endpoint, allowed_ips, dns, \
            network_id, route_all_traffic,  keepalive_interval, \
            location_mfa_mode \"location_mfa_mode: LocationMfaMode\", \
            service_location_mode \"service_location_mode: ServiceLocationMode\",
            mfa_method \"mfa_method: _\", posture_check_required, mfa_steps \"mfa_steps: _\", \
            mfa_step_plan \"mfa_step_plan: _\", client_mtu \"client_mtu: _\", auto_connect \
            FROM location WHERE id = $1",
            location_id
        )
        .fetch_optional(executor)
        .await
    }

    pub async fn find_by_instance_id<'e, E>(
        executor: E,
        instance_id: Id,
        include_service_locations: bool,
    ) -> sqlx::Result<Vec<Self>>
    where
        E: SqliteExecutor<'e>,
    {
        let max_service_location_mode =
            Self::get_service_location_mode_filter(include_service_locations);
        query_as!(
            Self,
            "SELECT id \"id: _\", instance_id, name, address, pubkey, endpoint, allowed_ips, dns, \
            network_id, route_all_traffic, keepalive_interval, \
            location_mfa_mode \"location_mfa_mode: LocationMfaMode\", \
            service_location_mode \"service_location_mode: ServiceLocationMode\",
            mfa_method \"mfa_method: _\", posture_check_required, mfa_steps \"mfa_steps: _\", \
            mfa_step_plan \"mfa_step_plan: _\", client_mtu \"client_mtu: _\", auto_connect \
            FROM location WHERE instance_id = $1 AND service_location_mode <= $2 \
            ORDER BY name ASC",
            instance_id,
            max_service_location_mode
        )
        .fetch_all(executor)
        .await
    }

    pub async fn find_by_public_key<'e, E>(executor: E, pubkey: &str) -> sqlx::Result<Self>
    where
        E: SqliteExecutor<'e>,
    {
        query_as!(
            Self,
            "SELECT id \"id: _\", instance_id, name, address, pubkey, endpoint, allowed_ips, dns, \
            network_id, route_all_traffic, keepalive_interval, \
            location_mfa_mode \"location_mfa_mode: LocationMfaMode\", \
            service_location_mode \"service_location_mode: ServiceLocationMode\",
            mfa_method \"mfa_method: _\", posture_check_required, mfa_steps \"mfa_steps: _\", \
            mfa_step_plan \"mfa_step_plan: _\", client_mtu \"client_mtu: _\", auto_connect \
            FROM location WHERE pubkey = $1",
            pubkey
        )
        .fetch_one(executor)
        .await
    }

    pub async fn delete<'e, E>(&self, executor: E) -> sqlx::Result<()>
    where
        E: SqliteExecutor<'e>,
    {
        query!("DELETE FROM location WHERE id = $1", self.id)
            .execute(executor)
            .await?;
        Ok(())
    }

    /// Disables all traffic for locations related to the given instance
    pub async fn disable_all_traffic_for_all<'e, E>(
        executor: E,
        instance_id: Id,
    ) -> Result<(), Error>
    where
        E: SqliteExecutor<'e>,
    {
        query!(
            "UPDATE location SET route_all_traffic = 0 WHERE instance_id = $1",
            instance_id
        )
        .execute(executor)
        .await?;
        Ok(())
    }

    pub async fn effective_route_all_traffic(
        &self,
        pool: &DbPool,
        route_all_traffic: Option<bool>,
    ) -> Result<bool, Error> {
        let Some(instance) = Instance::find_by_id(pool, self.instance_id).await? else {
            error!("Instance {} not found", self.instance_id);
            return Err(Error::InternalError(format!(
                "Instance {} not found",
                self.instance_id
            )));
        };
        Ok(match instance.client_traffic_policy {
            ClientTrafficPolicy::ForceAllTraffic => true,
            ClientTrafficPolicy::DisableAllTraffic => false,
            ClientTrafficPolicy::None => route_all_traffic.unwrap_or(self.route_all_traffic),
        })
    }

    pub async fn routed_networks(
        &self,
        pool: &DbPool,
        route_all_traffic: Option<bool>,
    ) -> Result<Vec<IpAddrMask>, Error> {
        Ok(crate::routed_networks(
            &self.address,
            &self.allowed_ips,
            self.effective_route_all_traffic(pool, route_all_traffic)
                .await?,
        ))
    }

    #[cfg(not(target_os = "macos"))]
    pub async fn interface_configuration(
        &self,
        pool: &DbPool,
        interface_name: String,
        preshared_key: Option<String>,
        mtu: Option<u32>,
        route_all_traffic: Option<bool>,
    ) -> Result<InterfaceConfiguration, Error> {
        debug!("Looking for WireGuard keys for location {self} instance");
        let Some(keys) = WireguardKeys::find_by_instance_id(pool, self.instance_id).await? else {
            error!("No keys found for instance: {}", self.instance_id);
            return Err(Error::InternalError(
                "No keys found for instance".to_string(),
            ));
        };
        debug!("WireGuard keys found for location {self} instance");

        // prepare peer config
        debug!("Decoding location {self} public key: {}.", self.pubkey);
        let peer_key = Key::from_str(&self.pubkey)?;
        debug!("Location {self} public key decoded: {peer_key}");
        let mut peer = Peer::new(peer_key);

        debug!("Parsing location {self} endpoint: {}", self.endpoint);
        peer.set_endpoint(&self.endpoint)?;
        peer.persistent_keepalive_interval = Some(25);
        debug!("Parsed location {self} endpoint: {}", self.endpoint);

        if let Some(psk) = preshared_key {
            debug!("Decoding location {self} preshared key.");
            let peer_psk = Key::from_str(&psk)?;
            info!("Location {self} preshared key decoded.");
            peer.preshared_key = Some(peer_psk);
        }

        debug!("Parsing location {self} allowed IPs: {}", self.allowed_ips);
        let route_all_traffic = self
            .effective_route_all_traffic(pool, route_all_traffic)
            .await?;
        let allowed_ips = if route_all_traffic {
            debug!("Using all traffic routing for location {self}");
            vec![DEFAULT_ROUTE_IPV4.into(), DEFAULT_ROUTE_IPV6.into()]
        } else {
            debug!(
                "Using predefined location {self} traffic: {}",
                self.allowed_ips
            );
            self.allowed_ips.split(',').map(str::to_string).collect()
        };
        for allowed_ip in &allowed_ips {
            match IpAddrMask::from_str(allowed_ip) {
                Ok(addr) => {
                    peer.allowed_ips.push(addr);
                }
                Err(err) => {
                    // Handle the error from IpAddrMask::from_str, if needed
                    error!(
                        "Error parsing IP address {allowed_ip} while setting up interface for \
                        location {self}, error details: {err}"
                    );
                }
            }
        }
        debug!(
            "Parsed allowed IPs for location {self}: {:?}",
            peer.allowed_ips
        );

        let addresses = self
            .address
            .split(',')
            .map(str::trim)
            .map(IpAddrMask::from_str)
            .collect::<Result<_, _>>()
            .map_err(|err| {
                let msg = format!("Failed to parse IP addresses '{}': {err}", self.address);
                error!("{msg}");
                Error::InternalError(msg)
            })?;
        let interface_config = InterfaceConfiguration {
            name: interface_name,
            prvkey: keys.prvkey,
            addresses,
            port: 0,
            peers: vec![peer],
            mtu: self.effective_mtu(mtu),
            fwmark: None, // TODO: add
        };

        Ok(interface_config)
    }

    /// Persist a per-location MFA method override, clamped via [`infer_mfa_method`]
    /// against the location's MFA mode (`location_mfa_mode`).
    pub async fn set_mfa_method(
        pool: &DbPool,
        location_id: Id,
        method: LocationMfaMethod,
    ) -> Result<(), Error> {
        let mut location = Self::find_by_id(pool, location_id)
            .await?
            .ok_or(Error::NotFound)?;
        let inferred = infer_mfa_method(location.location_mfa_mode, Some(method));
        location.mfa_method = inferred;
        location.save(pool).await?;
        Ok(())
    }

    pub async fn set_mfa_step_plan(
        pool: &DbPool,
        location_id: Id,
        plan: Vec<LocationMfaMethod>,
    ) -> Result<(), Error> {
        let mut location = Self::find_by_id(pool, location_id)
            .await?
            .ok_or(Error::NotFound)?;
        location.mfa_step_plan = Json(plan);
        location.save(pool).await?;
        Ok(())
    }

    pub async fn set_auto_connect(
        pool: &DbPool,
        location_id: Id,
        auto_connect: bool,
    ) -> Result<(), Error> {
        // immediate lock so two concurrent requests can't both pass the all traffic check
        let mut transaction = pool.begin_with("BEGIN IMMEDIATE").await?;
        let mut location = Self::find_by_id(&mut *transaction, location_id)
            .await?
            .ok_or(Error::NotFound)?;
        if auto_connect {
            let context = AutoConnectContext::load(&mut transaction).await?;
            if let Some(block) = context.block(&location) {
                return Err(Error::InvalidInput(block.reason().into()));
            }
        }
        location.auto_connect = auto_connect;
        location.save(&mut *transaction).await?;
        transaction.commit().await?;
        Ok(())
    }

    /// Persist the route-all-traffic flag for a location, rejecting the update if
    /// the owning instance's [`ClientTrafficPolicy`] forbids the requested value.
    /// Returns whether auto-connect was turned off to avoid an all traffic collision.
    pub async fn update_routing(
        pool: &DbPool,
        location_id: Id,
        route_all_traffic: bool,
    ) -> Result<bool, Error> {
        let mut transaction = pool.begin_with("BEGIN IMMEDIATE").await?;
        let mut location = Self::find_by_id(&mut *transaction, location_id)
            .await?
            .ok_or(Error::NotFound)?;

        let instance = Instance::find_by_id(&mut *transaction, location.instance_id)
            .await?
            .ok_or(Error::NotFound)?;

        if instance.client_traffic_policy == ClientTrafficPolicy::DisableAllTraffic
            && route_all_traffic
        {
            return Err(Error::InvalidInput(
                "Instance has route_all_traffic disabled.".into(),
            ));
        }
        if instance.client_traffic_policy == ClientTrafficPolicy::ForceAllTraffic
            && !route_all_traffic
        {
            return Err(Error::InvalidInput(
                "Instance has route_all_traffic enforced.".into(),
            ));
        }

        location.route_all_traffic = route_all_traffic;
        let auto_connect_disabled = location.auto_connect
            && AutoConnectContext::load(&mut transaction)
                .await?
                .block(&location)
                .is_some();
        if auto_connect_disabled {
            info!(
                "Location {location} now routes all traffic while another all traffic location \
                is set to auto-connect, disabling its auto-connect"
            );
            location.auto_connect = false;
        }
        location.save(&mut *transaction).await?;
        transaction.commit().await?;
        Ok(auto_connect_disabled)
    }

    /// Returns a filter value that can be used in SQL queries like `service_location_mode <= ?`
    /// when querying locations to exclude (<= 1) or include service locations (all service
    /// locations modes).
    fn get_service_location_mode_filter(include_service_locations: bool) -> i32 {
        if include_service_locations {
            i32::MAX
        } else {
            ServiceLocationMode::Disabled as i32
        }
    }
}

impl Location<NoId> {
    pub async fn save<'e, E>(self, executor: E) -> sqlx::Result<Location<Id>>
    where
        E: SqliteExecutor<'e>,
    {
        // Insert a new record when there is no ID
        let id = query_scalar!(
            "INSERT INTO location (instance_id, name, address, pubkey, endpoint, allowed_ips, \
            dns, network_id, route_all_traffic, keepalive_interval, location_mfa_mode, \
            service_location_mode, mfa_method, posture_check_required, mfa_steps, \
            mfa_step_plan, client_mtu, auto_connect) \
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, \
            $18) \
            RETURNING id \"id!\"",
            self.instance_id,
            self.name,
            self.address,
            self.pubkey,
            self.endpoint,
            self.allowed_ips,
            self.dns,
            self.network_id,
            self.route_all_traffic,
            self.keepalive_interval,
            self.location_mfa_mode,
            self.service_location_mode,
            self.mfa_method,
            self.posture_check_required,
            self.mfa_steps,
            self.mfa_step_plan,
            self.client_mtu,
            self.auto_connect,
        )
        .fetch_one(executor)
        .await?;

        Ok(Location::<Id> {
            id,
            instance_id: self.instance_id,
            name: self.name,
            address: self.address,
            pubkey: self.pubkey,
            endpoint: self.endpoint,
            allowed_ips: self.allowed_ips,
            dns: self.dns,
            network_id: self.network_id,
            route_all_traffic: self.route_all_traffic,
            keepalive_interval: self.keepalive_interval,
            location_mfa_mode: self.location_mfa_mode,
            service_location_mode: self.service_location_mode,
            mfa_method: self.mfa_method,
            posture_check_required: self.posture_check_required,
            mfa_steps: self.mfa_steps,
            mfa_step_plan: self.mfa_step_plan,
            client_mtu: self.client_mtu,
            auto_connect: self.auto_connect,
        })
    }
}

impl<I> Location<I> {
    /// Resolve the MTU to set on this location's interface.
    #[must_use]
    pub fn effective_mtu(&self, mtu: Option<u32>) -> Option<u32> {
        mtu.or(self.client_mtu)
    }

    pub fn is_service_location(&self) -> bool {
        self.service_location_mode != ServiceLocationMode::Disabled
            && self.location_mfa_mode == LocationMfaMode::Disabled
    }

    /// Matches the routes `routed_networks` installs, so default routes in `allowed_ips` count.
    /// Service locations ignore `route_all_traffic`, the daemon routes their `allowed_ips` as sent.
    pub fn routes_all_traffic(&self, policy: &ClientTrafficPolicy) -> bool {
        let forced = !self.is_service_location()
            && match policy {
                ClientTrafficPolicy::ForceAllTraffic => true,
                ClientTrafficPolicy::DisableAllTraffic => false,
                ClientTrafficPolicy::None => self.route_all_traffic,
            };
        crate::routed_networks(&self.address, &self.allowed_ips, forced)
            .iter()
            .any(IpAddrMask::is_default_route)
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AutoConnectBlock {
    Mfa,
    ServiceLocation,
    AllTrafficTaken,
}

impl AutoConnectBlock {
    #[must_use]
    pub fn reason(self) -> &'static str {
        match self {
            Self::Mfa => "Locations with MFA can't auto-connect.",
            Self::ServiceLocation => "Service locations can't auto-connect.",
            Self::AllTrafficTaken => {
                "Another all traffic location is already set to auto-connect or managed by the \
                service."
            }
        }
    }
}

/// Snapshot of all instances' locations, since all traffic routes collide machine-wide.
pub struct AutoConnectContext {
    policies: HashMap<Id, ClientTrafficPolicy>,
    locations: Vec<Location<Id>>,
}

impl AutoConnectContext {
    pub async fn load(connection: &mut SqliteConnection) -> Result<Self, Error> {
        let policies = Instance::all(&mut *connection)
            .await?
            .into_iter()
            .map(|instance| (instance.id, instance.client_traffic_policy))
            .collect();
        let locations = Location::all(&mut *connection, true).await?;
        Ok(Self {
            policies,
            locations,
        })
    }

    #[must_use]
    pub fn locations(&self) -> &[Location<Id>] {
        &self.locations
    }

    #[must_use]
    pub fn routes_all_traffic(&self, location: &Location<Id>) -> bool {
        self.policies
            .get(&location.instance_id)
            .is_some_and(|policy| location.routes_all_traffic(policy))
    }

    /// Checks `location` as given, so callers can pass unsaved changes.
    #[must_use]
    pub fn block(&self, location: &Location<Id>) -> Option<AutoConnectBlock> {
        if location.mfa_enabled() {
            return Some(AutoConnectBlock::Mfa);
        }
        if location.service_location_mode != ServiceLocationMode::Disabled {
            return Some(AutoConnectBlock::ServiceLocation);
        }
        let taken = self.routes_all_traffic(location)
            && self.locations.iter().any(|other| {
                other.id != location.id
                    && (other.auto_connect || other.is_service_location())
                    && self.routes_all_traffic(other)
            });
        taken.then_some(AutoConnectBlock::AllTrafficTaken)
    }

    /// Locations set to auto-connect that can't, which must never stay saved.
    pub fn invalid(&self) -> impl Iterator<Item = (&Location<Id>, AutoConnectBlock)> {
        self.locations
            .iter()
            .filter(|location| location.auto_connect)
            .filter_map(|location| self.block(location).map(|block| (location, block)))
    }
}

impl From<Location<Id>> for Location {
    fn from(location: Location<Id>) -> Self {
        Self {
            id: NoId,
            instance_id: location.instance_id,
            network_id: location.network_id,
            name: location.name,
            address: location.address,
            pubkey: location.pubkey,
            endpoint: location.endpoint,
            allowed_ips: location.allowed_ips,
            dns: location.dns,
            route_all_traffic: location.route_all_traffic,
            keepalive_interval: location.keepalive_interval,
            location_mfa_mode: location.location_mfa_mode,
            service_location_mode: location.service_location_mode,
            mfa_method: location.mfa_method,
            posture_check_required: location.posture_check_required,
            mfa_steps: location.mfa_steps,
            mfa_step_plan: location.mfa_step_plan,
            client_mtu: location.client_mtu,
            auto_connect: location.auto_connect,
        }
    }
}

#[cfg(test)]
mod tests;
