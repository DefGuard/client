use std::fmt;

use serde::{Deserialize, Serialize};
use sqlx::{prelude::Type, query, query_as, query_scalar, types::Json, SqliteExecutor};

use super::{location::LocationMfaMethod, Id, NoId};
use crate::{
    mfa_contract::MfaContract,
    proto::{
        self,
        client_types::{
            DeviceStatus as ProtoDeviceStatus, OpenIdProviderKind as ProtoOpenIdProviderKind,
        },
    },
};

#[derive(Serialize, Deserialize, Debug)]
pub struct Instance<I = NoId> {
    pub id: I,
    pub name: String,
    pub uuid: String,
    pub url: String,
    pub proxy_url: String,
    pub username: String,
    pub token: Option<String>,
    pub client_traffic_policy: ClientTrafficPolicy,
    pub enterprise_enabled: bool,
    pub disable_tunnels: bool,
    pub openid_display_name: Option<String>,
    pub openid_provider_kind: OpenIdProviderKind,
    /// None when the proxy never sent MfaUserState.
    pub mfa_configured_methods: Option<Json<Vec<LocationMfaMethod>>>,
    pub mfa_contract: MfaContract,
    /// None when this Core cannot configure MFA from the client.
    pub mfa_capabilities: Option<Json<MfaCapabilities>>,
    /// None when Core predates the report, read as configured.
    pub smtp_configured: Option<bool>,
    /// None when Core predates the report, read as available.
    pub openid_available: Option<bool>,
    /// None until Core reports it or device verification decides it.
    pub device_status: Option<DeviceStatus>,
}

/// Factors a Core accepts in an MFA configuration session, static per Core version. Only
/// factors this client also drives may be offered, so callers intersect with their own lists.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct MfaCapabilities {
    pub setup_methods: Vec<LocationMfaMethod>,
    pub authorize_methods: Vec<LocationMfaMethod>,
}

impl MfaCapabilities {
    #[must_use]
    pub fn can_set_up(&self, method: LocationMfaMethod) -> bool {
        self.setup_methods.contains(&method)
    }

    #[must_use]
    pub fn can_authorize(&self, method: LocationMfaMethod) -> bool {
        self.authorize_methods.contains(&method)
    }
}

fn sorted_methods(
    methods: impl Iterator<Item = proto::client_types::MfaMethod>,
) -> Vec<LocationMfaMethod> {
    let mut methods: Vec<_> = methods.map(LocationMfaMethod::from).collect();
    methods.sort_unstable();
    methods
}

/// Keeps "not reported" distinct from "reported as none", and sorts so a reordered report is
/// not mistaken for a change.
#[must_use]
pub fn mfa_configured_methods(
    instance_info: &proto::client_types::InstanceInfo,
) -> Option<Vec<LocationMfaMethod>> {
    instance_info
        .mfa_user_state
        .as_ref()
        .map(|state| sorted_methods(state.configured_methods()))
}

/// Same contract as [mfa_configured_methods]. Methods this client does not know are dropped.
#[must_use]
pub fn mfa_capabilities(
    instance_info: &proto::client_types::InstanceInfo,
) -> Option<MfaCapabilities> {
    instance_info
        .mfa_capabilities
        .as_ref()
        .map(|capabilities| MfaCapabilities {
            setup_methods: sorted_methods(capabilities.setup_methods()),
            authorize_methods: sorted_methods(capabilities.authorize_methods()),
        })
}

fn is_mfa_config_response_authoritative_for_method(method: LocationMfaMethod) -> bool {
    crate::mfa_config::AUTHORIZING_METHODS.contains(&method.into())
}

/// None when Core sends no status or one this client does not know, both read as no report.
#[must_use]
pub fn reported_device_status(
    instance_info: &proto::client_types::InstanceInfo,
) -> Option<DeviceStatus> {
    match ProtoDeviceStatus::try_from(instance_info.device_status?).ok()? {
        ProtoDeviceStatus::Unknown => None,
        ProtoDeviceStatus::Unverified => Some(DeviceStatus::Unverified),
        ProtoDeviceStatus::Verified => Some(DeviceStatus::Verified),
        ProtoDeviceStatus::Blocked => Some(DeviceStatus::Blocked),
    }
}

impl<I> Instance<I> {
    /// An MFA configuration session reports current state only for
    /// [`AUTHORIZING_METHODS`](crate::mfa_config::AUTHORIZING_METHODS), so saved methods outside
    /// that list are kept.
    pub fn merge_mfa_configured_methods(&mut self, reported_methods: &[LocationMfaMethod]) -> bool {
        let Some(mut methods) = self
            .mfa_configured_methods
            .as_ref()
            .map(|json| json.0.clone())
        else {
            return false;
        };

        methods.retain(|method| !is_mfa_config_response_authoritative_for_method(*method));
        methods.extend(
            reported_methods
                .iter()
                .copied()
                .filter(|method| is_mfa_config_response_authoritative_for_method(*method)),
        );
        methods.sort_unstable();
        methods.dedup();

        if self
            .mfa_configured_methods
            .as_ref()
            .is_some_and(|saved| saved.0 == methods)
        {
            return false;
        }

        self.mfa_configured_methods = Some(Json(methods));
        true
    }

    pub fn add_mfa_configured_method(&mut self, method: LocationMfaMethod) -> bool {
        let Some(methods) = self.mfa_configured_methods.as_mut().map(|json| &mut json.0) else {
            return false;
        };
        if methods.contains(&method) {
            return false;
        }
        methods.push(method);
        methods.sort_unstable();
        true
    }

    #[must_use]
    pub fn is_device_blocked(&self) -> bool {
        self.device_status == Some(DeviceStatus::Blocked)
    }

    /// Returns whether any MFA field changed, factor availability included.
    pub fn sync_mfa_state(&mut self, instance_info: &proto::client_types::InstanceInfo) -> bool {
        let configured_methods = mfa_configured_methods(instance_info);
        let capabilities = mfa_capabilities(instance_info);
        let changed = self.mfa_configured_methods.as_ref().map(|json| &json.0)
            != configured_methods.as_ref()
            || self.mfa_capabilities.as_ref().map(|json| &json.0) != capabilities.as_ref()
            || self.smtp_configured != instance_info.smtp_configured
            || self.openid_available != instance_info.openid_available;
        self.mfa_configured_methods = configured_methods.map(Json);
        self.mfa_capabilities = capabilities.map(Json);
        self.smtp_configured = instance_info.smtp_configured;
        self.openid_available = instance_info.openid_available;
        changed
    }
}

#[must_use]
pub fn mfa_contract_from_instance_info(
    instance_info: &proto::client_types::InstanceInfo,
) -> MfaContract {
    if instance_info.mfa_user_state.is_some() {
        MfaContract::MultiStep
    } else {
        MfaContract::Legacy
    }
}

impl fmt::Display for Instance<Id> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}(ID: {})", self.name, self.id)
    }
}

impl From<proto::client_types::InstanceInfo> for Instance<NoId> {
    fn from(instance_info: proto::client_types::InstanceInfo) -> Self {
        let client_traffic_policy = ClientTrafficPolicy::from(&instance_info);
        let mfa_configured_methods = mfa_configured_methods(&instance_info).map(Json);
        let mfa_contract = mfa_contract_from_instance_info(&instance_info);
        let mfa_capabilities = mfa_capabilities(&instance_info).map(Json);
        let openid_provider_kind = instance_info.openid_provider_kind().into();
        let device_status = reported_device_status(&instance_info);
        Self {
            id: NoId,
            name: instance_info.name,
            uuid: instance_info.id,
            url: instance_info.url,
            proxy_url: instance_info.proxy_url,
            username: instance_info.username,
            token: None,
            client_traffic_policy,
            enterprise_enabled: instance_info.enterprise_enabled,
            disable_tunnels: instance_info.disable_tunnels.unwrap_or(false),
            openid_display_name: instance_info.openid_display_name,
            openid_provider_kind,
            mfa_configured_methods,
            mfa_contract,
            mfa_capabilities,
            smtp_configured: instance_info.smtp_configured,
            openid_available: instance_info.openid_available,
            device_status,
        }
    }
}

impl Instance<Id> {
    pub async fn save<'e, E>(&mut self, executor: E) -> Result<(), sqlx::Error>
    where
        E: SqliteExecutor<'e>,
    {
        query!(
            "UPDATE instance SET name = $1, uuid = $2, url = $3, proxy_url = $4, username = $5, \
            client_traffic_policy = $6, enterprise_enabled = $7, disable_tunnels = $8, token = $9, \
            openid_display_name = $10, openid_provider_kind = $11, mfa_configured_methods = $12, \
            mfa_capabilities = $13, mfa_contract = $14, smtp_configured = $15, \
            openid_available = $16 WHERE id = $17;",
            self.name,
            self.uuid,
            self.url,
            self.proxy_url,
            self.username,
            self.client_traffic_policy,
            self.enterprise_enabled,
            self.disable_tunnels,
            self.token,
            self.openid_display_name,
            self.openid_provider_kind,
            self.mfa_configured_methods,
            self.mfa_capabilities,
            self.mfa_contract,
            self.smtp_configured,
            self.openid_available,
            self.id
        )
        .execute(executor)
        .await?;
        Ok(())
    }

    pub async fn update_mfa_contract<'e, E>(
        executor: E,
        id: Id,
        mfa_contract: MfaContract,
    ) -> Result<bool, sqlx::Error>
    where
        E: SqliteExecutor<'e>,
    {
        let result = query!(
            "UPDATE instance SET mfa_contract = $1 WHERE id = $2;",
            mfa_contract,
            id
        )
        .execute(executor)
        .await?;
        Ok(result.rows_affected() > 0)
    }

    /// Writes only the configured methods, so a concurrent poll's other changes survive.
    pub async fn update_mfa_configured_methods<'e, E>(
        executor: E,
        id: Id,
        mfa_configured_methods: Option<&Json<Vec<LocationMfaMethod>>>,
    ) -> Result<bool, sqlx::Error>
    where
        E: SqliteExecutor<'e>,
    {
        let result = query!(
            "UPDATE instance SET mfa_configured_methods = $1 WHERE id = $2;",
            mfa_configured_methods,
            id
        )
        .execute(executor)
        .await?;
        Ok(result.rows_affected() > 0)
    }

    pub async fn update_token<'e, E>(executor: E, id: Id, token: &str) -> Result<bool, sqlx::Error>
    where
        E: SqliteExecutor<'e>,
    {
        let result = query!("UPDATE instance SET token = $1 WHERE id = $2;", token, id)
            .execute(executor)
            .await?;
        Ok(result.rows_affected() > 0)
    }

    /// Written on its own, save leaves it alone so a poll saving a stale instance cannot undo a
    /// verification decision.
    pub async fn set_device_status<'e, E>(
        executor: E,
        id: Id,
        device_status: DeviceStatus,
    ) -> Result<bool, sqlx::Error>
    where
        E: SqliteExecutor<'e>,
    {
        let result = query!(
            "UPDATE instance SET device_status = $1 WHERE id = $2;",
            device_status,
            id
        )
        .execute(executor)
        .await?;
        Ok(result.rows_affected() > 0)
    }

    pub async fn all<'e, E>(executor: E) -> Result<Vec<Self>, sqlx::Error>
    where
        E: SqliteExecutor<'e>,
    {
        let instances = query_as!(
            Self,
            "SELECT id \"id: _\", name, uuid, url, proxy_url, username, token \"token?\", \
            client_traffic_policy, enterprise_enabled, disable_tunnels, openid_display_name, \
            openid_provider_kind \"openid_provider_kind: _\", \
            mfa_configured_methods \"mfa_configured_methods: _\", \
            mfa_capabilities \"mfa_capabilities: _\", \
            mfa_contract \"mfa_contract: _\", smtp_configured, openid_available, \
            device_status \"device_status: _\" \
            FROM instance ORDER BY name ASC;"
        )
        .fetch_all(executor)
        .await?;
        Ok(instances)
    }

    pub async fn find_by_id<'e, E>(executor: E, id: Id) -> Result<Option<Self>, sqlx::Error>
    where
        E: SqliteExecutor<'e>,
    {
        let instance = query_as!(
            Self,
            "SELECT id \"id: _\", name, uuid, url, proxy_url, username, token \"token?\", \
            client_traffic_policy, enterprise_enabled, disable_tunnels, openid_display_name, \
            openid_provider_kind \"openid_provider_kind: _\", \
            mfa_configured_methods \"mfa_configured_methods: _\", \
            mfa_capabilities \"mfa_capabilities: _\", \
            mfa_contract \"mfa_contract: _\", smtp_configured, openid_available, \
            device_status \"device_status: _\" \
            FROM instance WHERE id = $1;",
            id
        )
        .fetch_optional(executor)
        .await?;
        Ok(instance)
    }

    pub async fn find_by_name<'e, E>(executor: E, name: &str) -> Result<Option<Self>, sqlx::Error>
    where
        E: SqliteExecutor<'e>,
    {
        let instance = query_as!(
            Self,
            "SELECT id \"id: _\", name, uuid, url, proxy_url, username, token \"token?\", \
            client_traffic_policy, enterprise_enabled, disable_tunnels, openid_display_name, \
            openid_provider_kind \"openid_provider_kind: _\", \
            mfa_configured_methods \"mfa_configured_methods: _\", \
            mfa_capabilities \"mfa_capabilities: _\", \
            mfa_contract \"mfa_contract: _\", smtp_configured, openid_available, \
            device_status \"device_status: _\" \
            FROM instance WHERE name = $1;",
            name
        )
        .fetch_optional(executor)
        .await?;
        Ok(instance)
    }

    pub async fn delete_by_id<'e, E>(executor: E, id: Id) -> Result<(), sqlx::Error>
    where
        E: SqliteExecutor<'e>,
    {
        // delete instance
        query!("DELETE FROM instance WHERE id = $1", id)
            .execute(executor)
            .await?;
        Ok(())
    }

    pub async fn delete<'e, E>(&self, executor: E) -> Result<(), sqlx::Error>
    where
        E: SqliteExecutor<'e>,
    {
        Instance::delete_by_id(executor, self.id).await?;
        Ok(())
    }

    pub async fn all_with_token<'e, E>(executor: E) -> Result<Vec<Self>, sqlx::Error>
    where
        E: SqliteExecutor<'e>,
    {
        let instances = query_as!(
            Self,
            "SELECT id \"id: _\", name, uuid, url, proxy_url, username, token, \
            client_traffic_policy, enterprise_enabled, disable_tunnels, openid_display_name, \
            openid_provider_kind \"openid_provider_kind: _\", \
            mfa_configured_methods \"mfa_configured_methods: _\", \
            mfa_capabilities \"mfa_capabilities: _\", \
            mfa_contract \"mfa_contract: _\", smtp_configured, openid_available, \
            device_status \"device_status: _\" \
            FROM instance \
            WHERE token IS NOT NULL ORDER BY name ASC;"
        )
        .fetch_all(executor)
        .await?;
        Ok(instances)
    }

    /// True if ANY enrolled instance has `disable_tunnels = true`.
    /// False when there are 0 instances (no policy delivery path, so tunnels are available).
    pub async fn tunnels_disabled<'e, E>(executor: E) -> Result<bool, sqlx::Error>
    where
        E: SqliteExecutor<'e>,
    {
        let flags = query_scalar!(r#"SELECT disable_tunnels as "disable_tunnels!" FROM instance"#)
            .fetch_all(executor)
            .await?;
        Ok(!flags.is_empty() && flags.iter().any(|v| *v))
    }

    /// Hard-refuse guard for tunnel operations: returns `Error::TunnelsDisabled`
    /// when any enrolled instance disables tunnels, `Ok(())` otherwise.
    pub async fn ensure_tunnels_enabled<'e, E>(executor: E) -> Result<(), crate::error::Error>
    where
        E: SqliteExecutor<'e>,
    {
        if Self::tunnels_disabled(executor).await? {
            return Err(crate::error::Error::TunnelsDisabled);
        }
        Ok(())
    }

    pub async fn ensure_device_not_blocked<'e, E>(
        executor: E,
        instance_id: Id,
    ) -> Result<(), crate::error::Error>
    where
        E: SqliteExecutor<'e>,
    {
        let blocked = Self::find_by_id(executor, instance_id)
            .await?
            .is_some_and(|instance| instance.is_device_blocked());
        if blocked {
            warn!(
                "Refusing to connect a location of instance {instance_id}: the device is blocked"
            );
            return Err(crate::error::Error::DeviceBlocked);
        }
        Ok(())
    }
}

// This compares proto::InstanceInfo, not to be confused with regular InstanceInfo defined below
impl PartialEq<proto::client_types::InstanceInfo> for Instance<Id> {
    fn eq(&self, other: &proto::client_types::InstanceInfo) -> bool {
        let other_policy = ClientTrafficPolicy::from(other);
        self.name == other.name
            && self.uuid == other.id
            && self.url == other.url
            && self.proxy_url == other.proxy_url
            && self.username == other.username
            && self.client_traffic_policy == other_policy
            && self.enterprise_enabled == other.enterprise_enabled
            && self.disable_tunnels == other.disable_tunnels.unwrap_or(false)
            && self.openid_display_name == other.openid_display_name
            && self.openid_provider_kind == other.openid_provider_kind().into()
            && self.mfa_configured_methods.as_ref().map(|json| &json.0)
                == mfa_configured_methods(other).as_ref()
            && self.mfa_capabilities.as_ref().map(|json| &json.0)
                == mfa_capabilities(other).as_ref()
            && self.smtp_configured == other.smtp_configured
            && self.openid_available == other.openid_available
    }
}

impl Instance<NoId> {
    pub async fn save<'e, E>(self, executor: E) -> Result<Instance<Id>, sqlx::Error>
    where
        E: SqliteExecutor<'e>,
    {
        let url = self.url.clone();
        let proxy_url = self.proxy_url.clone();
        let result = query!(
            "INSERT INTO instance (name, uuid, url, proxy_url, username, token, \
            client_traffic_policy , enterprise_enabled, disable_tunnels, openid_display_name, \
            openid_provider_kind, mfa_configured_methods, mfa_capabilities, mfa_contract, \
            smtp_configured, openid_available, device_status) \
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17) \
            RETURNING id;",
            self.name,
            self.uuid,
            url,
            proxy_url,
            self.username,
            self.token,
            self.client_traffic_policy,
            self.enterprise_enabled,
            self.disable_tunnels,
            self.openid_display_name,
            self.openid_provider_kind,
            self.mfa_configured_methods,
            self.mfa_capabilities,
            self.mfa_contract,
            self.smtp_configured,
            self.openid_available,
            self.device_status
        )
        .fetch_one(executor)
        .await?;
        Ok(Instance::<Id> {
            id: result.id,
            name: self.name,
            uuid: self.uuid,
            url: self.url,
            proxy_url: self.proxy_url,
            username: self.username,
            token: self.token,
            client_traffic_policy: self.client_traffic_policy,
            enterprise_enabled: self.enterprise_enabled,
            disable_tunnels: self.disable_tunnels,
            openid_display_name: self.openid_display_name,
            openid_provider_kind: self.openid_provider_kind,
            mfa_configured_methods: self.mfa_configured_methods,
            mfa_contract: self.mfa_contract,
            mfa_capabilities: self.mfa_capabilities,
            smtp_configured: self.smtp_configured,
            openid_available: self.openid_available,
            device_status: self.device_status,
        })
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct InstanceInfo<I = NoId> {
    pub id: I,
    pub name: String,
    pub uuid: String,
    pub url: String,
    pub proxy_url: String,
    pub active: bool,
    pub pubkey: String,
    pub client_traffic_policy: ClientTrafficPolicy,
    pub enterprise_enabled: bool,
    pub disable_tunnels: bool,
    pub openid_display_name: Option<String>,
    pub openid_provider_kind: OpenIdProviderKind,
    pub mfa_configured_methods: Option<Vec<LocationMfaMethod>>,
    /// None when this Core cannot configure MFA from the client.
    pub mfa_capabilities: Option<MfaCapabilities>,
    pub smtp_configured: Option<bool>,
    pub openid_available: Option<bool>,
    pub device_status: Option<DeviceStatus>,
    /// Verification needs the polling token, which is never sent to the frontend.
    pub device_verification_available: bool,
}

impl<I> InstanceInfo<I> {
    #[must_use]
    pub fn is_device_blocked(&self) -> bool {
        self.device_status == Some(DeviceStatus::Blocked)
    }
}

impl fmt::Display for InstanceInfo<Id> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}(ID: {})", self.name, self.id)
    }
}

/// Describes allowed traffic options for clients connecting to an instance.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, Hash, Type)]
#[repr(u32)]
#[serde(rename_all = "snake_case")]
pub enum ClientTrafficPolicy {
    /// No restrictions
    None = 0,
    /// Clients are not allowed to route all traffic through the VPN.
    DisableAllTraffic = 1,
    /// Clients are forced to route all traffic through the VPN.
    ForceAllTraffic = 2,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Type)]
#[repr(u32)]
#[serde(rename_all = "lowercase")]
pub enum OpenIdProviderKind {
    Custom = 1,
    Google = 2,
    Microsoft = 3,
    Okta = 4,
    JumpCloud = 5,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Type)]
#[repr(u32)]
#[serde(rename_all = "lowercase")]
pub enum DeviceStatus {
    Unverified = 1,
    Verified = 2,
    Blocked = 3,
}

impl From<ProtoOpenIdProviderKind> for OpenIdProviderKind {
    fn from(value: ProtoOpenIdProviderKind) -> Self {
        match value {
            ProtoOpenIdProviderKind::Unspecified
            | ProtoOpenIdProviderKind::Custom
            | ProtoOpenIdProviderKind::Zitadel
            | ProtoOpenIdProviderKind::Keycloak => Self::Custom,
            ProtoOpenIdProviderKind::Google => Self::Google,
            ProtoOpenIdProviderKind::Microsoft => Self::Microsoft,
            ProtoOpenIdProviderKind::Okta => Self::Okta,
            ProtoOpenIdProviderKind::Jumpcloud => Self::JumpCloud,
        }
    }
}

/// Retrieves `ClientTrafficPolicy` from `proto::InstanceInfo` while ensuring backwards compatibility
impl From<&proto::client_types::InstanceInfo> for ClientTrafficPolicy {
    fn from(instance: &proto::client_types::InstanceInfo) -> Self {
        match (
            instance.client_traffic_policy,
            #[allow(deprecated)]
            instance.disable_all_traffic,
        ) {
            (Some(policy), _) => ClientTrafficPolicy::from(policy),
            (None, true) => ClientTrafficPolicy::DisableAllTraffic,
            (None, false) => ClientTrafficPolicy::None,
        }
    }
}

impl From<i32> for ClientTrafficPolicy {
    fn from(value: i32) -> Self {
        match value {
            1 => ClientTrafficPolicy::DisableAllTraffic,
            2 => ClientTrafficPolicy::ForceAllTraffic,
            _ => ClientTrafficPolicy::None,
        }
    }
}

impl From<Option<i32>> for ClientTrafficPolicy {
    fn from(value: Option<i32>) -> Self {
        match value {
            None => Self::None,
            Some(v) => Self::from(v),
        }
    }
}

impl From<i64> for ClientTrafficPolicy {
    fn from(value: i64) -> Self {
        Self::from(value as i32)
    }
}

#[cfg(test)]
mod tests {
    use sqlx::SqlitePool;

    use super::*;

    fn new_instance() -> Instance<NoId> {
        Instance {
            id: NoId,
            name: "instance".into(),
            uuid: "uuid-1".into(),
            url: "https://core.example".into(),
            proxy_url: "https://proxy.example".into(),
            username: "alice".into(),
            token: Some("token".into()),
            client_traffic_policy: ClientTrafficPolicy::None,
            enterprise_enabled: false,
            disable_tunnels: false,
            openid_display_name: None,
            openid_provider_kind: OpenIdProviderKind::Custom,
            mfa_configured_methods: None,
            mfa_contract: MfaContract::Legacy,
            mfa_capabilities: None,
            smtp_configured: None,
            openid_available: None,
            device_status: None,
        }
    }

    #[test]
    fn test_merge_mfa_configured_methods_replaces_empty_state() {
        let mut instance = new_instance();
        instance.mfa_configured_methods = Some(Json(vec![]));

        assert!(instance.merge_mfa_configured_methods(&[LocationMfaMethod::Totp]));
        assert_eq!(
            instance.mfa_configured_methods.unwrap().0,
            vec![LocationMfaMethod::Totp]
        );
    }

    #[test]
    fn test_merge_mfa_configured_methods_removes_stale_methods() {
        let mut instance = new_instance();
        instance.mfa_configured_methods = Some(Json(vec![
            LocationMfaMethod::Totp,
            LocationMfaMethod::Email,
            LocationMfaMethod::Biometric,
        ]));

        assert!(instance.merge_mfa_configured_methods(&[LocationMfaMethod::Totp]));
        assert_eq!(
            instance.mfa_configured_methods.unwrap().0,
            vec![LocationMfaMethod::Totp, LocationMfaMethod::Biometric]
        );
    }

    #[test]
    fn test_merge_mfa_configured_methods_keeps_other_factors() {
        let mut instance = new_instance();
        instance.mfa_configured_methods = Some(Json(vec![
            LocationMfaMethod::Biometric,
            LocationMfaMethod::MobileApprove,
        ]));

        assert!(instance.merge_mfa_configured_methods(&[LocationMfaMethod::Totp]));
        assert_eq!(
            instance.mfa_configured_methods.unwrap().0,
            vec![
                LocationMfaMethod::Totp,
                LocationMfaMethod::Biometric,
                LocationMfaMethod::MobileApprove,
            ]
        );
    }

    #[test]
    fn test_merge_mfa_configured_methods_leaves_unreported_state_untouched() {
        let mut instance = new_instance();

        assert!(!instance.merge_mfa_configured_methods(&[LocationMfaMethod::Totp]));
        assert!(instance.mfa_configured_methods.is_none());
    }

    #[test]
    fn test_add_mfa_configured_method_sorts_and_does_not_duplicate() {
        let mut instance = new_instance();
        instance.mfa_configured_methods = Some(Json(vec![LocationMfaMethod::Fido2]));

        assert!(instance.add_mfa_configured_method(LocationMfaMethod::Totp));
        assert_eq!(
            instance.mfa_configured_methods.as_ref().unwrap().0,
            vec![LocationMfaMethod::Totp, LocationMfaMethod::Fido2]
        );
        assert!(!instance.add_mfa_configured_method(LocationMfaMethod::Fido2));
    }

    #[test]
    fn test_add_mfa_configured_method_leaves_unreported_state_untouched() {
        let mut instance = new_instance();

        assert!(!instance.add_mfa_configured_method(LocationMfaMethod::Totp));
        assert!(instance.mfa_configured_methods.is_none());
    }

    #[sqlx::test(migrations = "../migrations")]
    async fn test_instance_crud_round_trip(pool: SqlitePool) {
        let mut instance = new_instance();
        instance.mfa_contract = MfaContract::MultiStep;
        let instance = instance.save(&pool).await.unwrap();

        let found = Instance::find_by_id(&pool, instance.id)
            .await
            .unwrap()
            .expect("instance should exist");
        assert_eq!(found.uuid, "uuid-1");
        assert_eq!(found.name, "instance");
        assert_eq!(found.mfa_contract, MfaContract::MultiStep);

        let all = Instance::all(&pool).await.unwrap();
        assert_eq!(all.len(), 1);

        let by_name = Instance::find_by_name(&pool, "instance")
            .await
            .unwrap()
            .expect("instance should be found by name");
        assert_eq!(by_name.id, instance.id);

        instance.delete(&pool).await.unwrap();
        assert!(Instance::find_by_id(&pool, instance.id)
            .await
            .unwrap()
            .is_none());
    }

    #[sqlx::test(migrations = "../migrations")]
    async fn test_update_mfa_contract_changes_only_contract(pool: SqlitePool) {
        let instance = new_instance().save(&pool).await.unwrap();

        assert!(
            Instance::update_mfa_contract(&pool, instance.id, MfaContract::MultiStep)
                .await
                .unwrap()
        );
        let updated = Instance::find_by_id(&pool, instance.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(updated.mfa_contract, MfaContract::MultiStep);
        assert_eq!(updated.name, instance.name);
        assert_eq!(updated.proxy_url, instance.proxy_url);

        assert!(
            Instance::update_mfa_contract(&pool, instance.id, MfaContract::Legacy)
                .await
                .unwrap()
        );
        let updated = Instance::find_by_id(&pool, instance.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(updated.mfa_contract, MfaContract::Legacy);
        assert_eq!(updated.name, instance.name);
        assert_eq!(updated.proxy_url, instance.proxy_url);

        assert!(
            !Instance::update_mfa_contract(&pool, 999, MfaContract::MultiStep)
                .await
                .unwrap()
        );
    }

    #[sqlx::test(migrations = "../migrations")]
    async fn test_update_mfa_configured_methods_keeps_concurrent_changes(pool: SqlitePool) {
        let mut stale = new_instance().save(&pool).await.unwrap();
        stale.mfa_configured_methods = Some(Json(Vec::new()));
        stale.save(&pool).await.unwrap();

        let mut polled = Instance::find_by_id(&pool, stale.id)
            .await
            .unwrap()
            .unwrap();
        polled.proxy_url = "https://polled-proxy.example".into();
        polled.save(&pool).await.unwrap();

        assert!(stale.add_mfa_configured_method(LocationMfaMethod::Totp));
        assert!(Instance::update_mfa_configured_methods(
            &pool,
            stale.id,
            stale.mfa_configured_methods.as_ref()
        )
        .await
        .unwrap());

        let updated = Instance::find_by_id(&pool, stale.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            updated.mfa_configured_methods.map(|json| json.0),
            Some(vec![LocationMfaMethod::Totp])
        );
        assert_eq!(updated.proxy_url, "https://polled-proxy.example");
    }

    #[sqlx::test(migrations = "../migrations")]
    async fn test_update_token_changes_only_token(pool: SqlitePool) {
        let instance = new_instance().save(&pool).await.unwrap();

        assert!(Instance::update_token(&pool, instance.id, "rotated-token")
            .await
            .unwrap());
        let updated = Instance::find_by_id(&pool, instance.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(updated.token.as_deref(), Some("rotated-token"));
        assert_eq!(updated.proxy_url, instance.proxy_url);
        assert_eq!(updated.mfa_contract, instance.mfa_contract);
    }

    #[sqlx::test(migrations = "../migrations")]
    async fn test_device_status_survives_save(pool: SqlitePool) {
        let instance = new_instance().save(&pool).await.unwrap();
        assert_eq!(instance.device_status, None);
        assert!(!instance.is_device_blocked());

        assert!(
            Instance::set_device_status(&pool, instance.id, DeviceStatus::Blocked)
                .await
                .unwrap()
        );
        let blocked = Instance::find_by_id(&pool, instance.id)
            .await
            .unwrap()
            .unwrap();
        assert!(blocked.is_device_blocked());

        // A poll saves an instance it loaded before the block, the block must stay.
        let mut stale = instance;
        stale.name = "renamed".into();
        stale.save(&pool).await.unwrap();
        let saved = Instance::find_by_id(&pool, stale.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(saved.name, "renamed");
        assert!(saved.is_device_blocked());
        assert!(Instance::all(&pool).await.unwrap()[0].is_device_blocked());

        assert!(
            Instance::set_device_status(&pool, saved.id, DeviceStatus::Verified)
                .await
                .unwrap()
        );
        assert_eq!(
            Instance::find_by_id(&pool, saved.id)
                .await
                .unwrap()
                .unwrap()
                .device_status,
            Some(DeviceStatus::Verified)
        );
        assert!(
            !Instance::set_device_status(&pool, 999, DeviceStatus::Blocked)
                .await
                .unwrap()
        );
    }

    #[test]
    fn test_reported_device_status() {
        let mut info = proto::client_types::InstanceInfo::default();
        assert_eq!(reported_device_status(&info), None);
        info.device_status = Some(ProtoDeviceStatus::Unknown as i32);
        assert_eq!(reported_device_status(&info), None);
        info.device_status = Some(99);
        assert_eq!(reported_device_status(&info), None);
        info.device_status = Some(ProtoDeviceStatus::Unverified as i32);
        assert_eq!(
            reported_device_status(&info),
            Some(DeviceStatus::Unverified)
        );
        info.device_status = Some(ProtoDeviceStatus::Verified as i32);
        assert_eq!(reported_device_status(&info), Some(DeviceStatus::Verified));
        info.device_status = Some(ProtoDeviceStatus::Blocked as i32);
        assert_eq!(reported_device_status(&info), Some(DeviceStatus::Blocked));
        assert_eq!(
            Instance::from(info).device_status,
            Some(DeviceStatus::Blocked)
        );
    }

    #[sqlx::test(migrations = "../migrations")]
    async fn test_mfa_contract_rejects_invalid_value(pool: SqlitePool) {
        let instance = new_instance().save(&pool).await.unwrap();
        let error = sqlx::query("UPDATE instance SET mfa_contract = 2 WHERE id = $1")
            .bind(instance.id)
            .execute(&pool)
            .await
            .unwrap_err();

        assert!(error.to_string().contains("CHECK constraint failed"));
    }

    #[sqlx::test(migrations = "../migrations")]
    async fn test_openid_display_name_persisted_on_insert(pool: SqlitePool) {
        let mut instance = new_instance();
        instance.openid_display_name = Some("Defguard SSO".into());

        let saved = instance.save(&pool).await.unwrap();
        let persisted = Instance::find_by_id(&pool, saved.id)
            .await
            .unwrap()
            .expect("instance should exist");

        assert_eq!(
            persisted.openid_display_name.as_deref(),
            Some("Defguard SSO")
        );
    }

    #[test]
    fn test_client_traffic_policy_from_i32() {
        assert_eq!(ClientTrafficPolicy::from(0), ClientTrafficPolicy::None);
        assert_eq!(
            ClientTrafficPolicy::from(1),
            ClientTrafficPolicy::DisableAllTraffic
        );
        assert_eq!(
            ClientTrafficPolicy::from(2),
            ClientTrafficPolicy::ForceAllTraffic
        );
        // Unknown discriminants fall back to None.
        assert_eq!(ClientTrafficPolicy::from(99), ClientTrafficPolicy::None);
        assert_eq!(ClientTrafficPolicy::from(-1), ClientTrafficPolicy::None);
    }

    #[test]
    fn test_client_traffic_policy_from_i64() {
        assert_eq!(
            ClientTrafficPolicy::from(2_i64),
            ClientTrafficPolicy::ForceAllTraffic
        );
        assert_eq!(ClientTrafficPolicy::from(99_i64), ClientTrafficPolicy::None);
    }

    #[test]
    fn test_client_traffic_policy_from_option() {
        assert_eq!(ClientTrafficPolicy::from(None), ClientTrafficPolicy::None);
        assert_eq!(
            ClientTrafficPolicy::from(Some(2)),
            ClientTrafficPolicy::ForceAllTraffic
        );
    }

    fn base_info() -> proto::client_types::InstanceInfo {
        proto::client_types::InstanceInfo {
            id: "uuid-1".into(),
            name: "instance".into(),
            url: "https://core.example".into(),
            proxy_url: "https://proxy.example".into(),
            username: "alice".into(),
            enterprise_enabled: true,
            openid_display_name: Some("OIDC".into()),
            ..Default::default()
        }
    }

    #[test]
    fn test_client_traffic_policy_from_instance_info() {
        // Explicit policy wins over the deprecated bool, even when the bool is set.
        let mut info = base_info();
        info.client_traffic_policy = Some(2);
        #[allow(deprecated)]
        {
            info.disable_all_traffic = true;
        }
        assert_eq!(
            ClientTrafficPolicy::from(&info),
            ClientTrafficPolicy::ForceAllTraffic
        );

        // No explicit policy: the deprecated bool decides.
        let mut info = base_info();
        #[allow(deprecated)]
        {
            info.disable_all_traffic = true;
        }
        assert_eq!(
            ClientTrafficPolicy::from(&info),
            ClientTrafficPolicy::DisableAllTraffic
        );

        let info = base_info();
        assert_eq!(ClientTrafficPolicy::from(&info), ClientTrafficPolicy::None);
    }

    #[test]
    fn test_instance_from_instance_info() {
        let info = base_info();
        let instance: Instance<NoId> = info.into();

        assert_eq!(instance.uuid, "uuid-1");
        assert_eq!(instance.name, "instance");
        assert_eq!(instance.url, "https://core.example");
        assert_eq!(instance.proxy_url, "https://proxy.example");
        assert_eq!(instance.username, "alice");
        assert!(instance.token.is_none());
        assert!(instance.enterprise_enabled);
        assert_eq!(instance.openid_display_name, Some("OIDC".to_string()));
        assert_eq!(instance.client_traffic_policy, ClientTrafficPolicy::None);
        assert!(!instance.disable_tunnels);
        assert_eq!(instance.mfa_contract, MfaContract::Legacy);
        assert_eq!(instance.device_status, None);
    }

    fn new_instance_with_tunnels_disabled(disable: bool) -> Instance<NoId> {
        let mut inst = new_instance();
        inst.disable_tunnels = disable;
        inst
    }

    #[sqlx::test(migrations = "../migrations")]
    async fn test_tunnels_disabled_zero_instances(pool: SqlitePool) {
        assert!(!Instance::tunnels_disabled(&pool).await.unwrap());
    }

    #[sqlx::test(migrations = "../migrations")]
    async fn test_tunnels_disabled_one_on(pool: SqlitePool) {
        new_instance_with_tunnels_disabled(true)
            .save(&pool)
            .await
            .unwrap();
        assert!(Instance::tunnels_disabled(&pool).await.unwrap());
    }

    #[sqlx::test(migrations = "../migrations")]
    async fn test_tunnels_disabled_one_off(pool: SqlitePool) {
        new_instance_with_tunnels_disabled(false)
            .save(&pool)
            .await
            .unwrap();
        assert!(!Instance::tunnels_disabled(&pool).await.unwrap());
    }

    #[sqlx::test(migrations = "../migrations")]
    async fn test_tunnels_disabled_mixed(pool: SqlitePool) {
        new_instance_with_tunnels_disabled(true)
            .save(&pool)
            .await
            .unwrap();
        new_instance_with_tunnels_disabled(false)
            .save(&pool)
            .await
            .unwrap();
        assert!(Instance::tunnels_disabled(&pool).await.unwrap());
    }

    #[sqlx::test(migrations = "../migrations")]
    async fn test_tunnels_disabled_all_off(pool: SqlitePool) {
        new_instance_with_tunnels_disabled(false)
            .save(&pool)
            .await
            .unwrap();
        new_instance_with_tunnels_disabled(false)
            .save(&pool)
            .await
            .unwrap();
        assert!(!Instance::tunnels_disabled(&pool).await.unwrap());
    }

    #[test]
    fn test_instance_from_proto_disable_tunnels_none() {
        let info = base_info();
        let instance: Instance<NoId> = info.into();
        assert!(!instance.disable_tunnels);
    }

    #[test]
    fn test_instance_from_proto_disable_tunnels_true() {
        let mut info = base_info();
        info.disable_tunnels = Some(true);
        let instance: Instance<NoId> = info.into();
        assert!(instance.disable_tunnels);
    }

    #[test]
    fn test_instance_partial_eq_detect_disable_tunnels_flip() {
        let mut info = base_info();
        info.disable_tunnels = Some(true);
        let instance = Instance::<Id> {
            id: 1,
            name: info.name.clone(),
            uuid: info.id.clone(),
            url: info.url.clone(),
            proxy_url: info.proxy_url.clone(),
            username: info.username.clone(),
            token: Some("tok".into()),
            client_traffic_policy: ClientTrafficPolicy::None,
            enterprise_enabled: info.enterprise_enabled,
            disable_tunnels: false,
            openid_display_name: info.openid_display_name.clone(),
            openid_provider_kind: OpenIdProviderKind::Custom,
            mfa_configured_methods: None,
            mfa_contract: MfaContract::Legacy,
            mfa_capabilities: None,
            smtp_configured: None,
            openid_available: None,
            device_status: None,
        };
        // Model has false, proto has true → not equal.
        assert_ne!(instance, info);
    }

    #[test]
    fn test_instance_from_proto_mfa_user_state_absent() {
        let info = base_info();
        let instance: Instance<NoId> = info.into();
        // A proxy that never reported the state is not the same as one reporting no factors.
        assert!(instance.mfa_configured_methods.is_none());
        assert_eq!(instance.mfa_contract, MfaContract::Legacy);
    }

    #[test]
    fn test_instance_from_proto_empty_mfa_user_state_selects_multi_step() {
        let mut info = base_info();
        info.mfa_user_state = Some(proto::client_types::MfaUserState::default());

        let instance: Instance<NoId> = info.into();

        assert_eq!(instance.mfa_contract, MfaContract::MultiStep);
        assert_eq!(
            instance.mfa_configured_methods.map(|json| json.0),
            Some(vec![])
        );
    }

    #[test]
    fn test_instance_from_proto_mfa_user_state_present() {
        let mut info = base_info();
        info.mfa_user_state = Some(proto::client_types::MfaUserState {
            configured_methods: vec![
                proto::client_types::MfaMethod::Totp as i32,
                proto::client_types::MfaMethod::Fido2 as i32,
            ],
        });
        let instance: Instance<NoId> = info.into();
        assert_eq!(
            instance.mfa_configured_methods.map(|json| json.0),
            Some(vec![LocationMfaMethod::Totp, LocationMfaMethod::Fido2])
        );
        assert_eq!(instance.mfa_contract, MfaContract::MultiStep);
    }

    #[test]
    fn test_instance_partial_eq_detects_configured_methods_change() {
        let mut info = base_info();
        info.mfa_user_state = Some(proto::client_types::MfaUserState {
            configured_methods: vec![proto::client_types::MfaMethod::Totp as i32],
        });
        let mut instance = Instance::<Id> {
            id: 1,
            name: info.name.clone(),
            uuid: info.id.clone(),
            url: info.url.clone(),
            proxy_url: info.proxy_url.clone(),
            username: info.username.clone(),
            token: Some("tok".into()),
            client_traffic_policy: ClientTrafficPolicy::None,
            enterprise_enabled: info.enterprise_enabled,
            disable_tunnels: false,
            openid_display_name: info.openid_display_name.clone(),
            openid_provider_kind: OpenIdProviderKind::Custom,
            mfa_configured_methods: None,
            mfa_contract: MfaContract::Legacy,
            mfa_capabilities: None,
            smtp_configured: None,
            openid_available: None,
            device_status: None,
        };
        // Never reported vs reported as [totp], a change the poller has to persist.
        assert_ne!(instance, info);

        instance.mfa_configured_methods = Some(Json(vec![LocationMfaMethod::Totp]));
        assert_eq!(instance, info);
    }

    #[test]
    fn test_instance_partial_eq_ignores_configured_methods_order() {
        let mut info = base_info();
        info.mfa_user_state = Some(proto::client_types::MfaUserState {
            configured_methods: vec![
                proto::client_types::MfaMethod::Fido2 as i32,
                proto::client_types::MfaMethod::Totp as i32,
            ],
        });
        let instance = Instance::<Id> {
            id: 1,
            name: info.name.clone(),
            uuid: info.id.clone(),
            url: info.url.clone(),
            proxy_url: info.proxy_url.clone(),
            username: info.username.clone(),
            token: Some("tok".into()),
            client_traffic_policy: ClientTrafficPolicy::None,
            enterprise_enabled: info.enterprise_enabled,
            disable_tunnels: false,
            openid_display_name: info.openid_display_name.clone(),
            openid_provider_kind: OpenIdProviderKind::Custom,
            mfa_configured_methods: Some(Json(vec![
                LocationMfaMethod::Totp,
                LocationMfaMethod::Fido2,
            ])),
            mfa_contract: MfaContract::Legacy,
            mfa_capabilities: None,
            smtp_configured: None,
            openid_available: None,
            device_status: None,
        };
        // The same factors in another order are not a change worth a full config update.
        assert_eq!(instance, info);
    }

    fn proto_capabilities(
        setup_methods: &[i32],
        authorize_methods: &[i32],
    ) -> proto::client_types::MfaCapabilities {
        proto::client_types::MfaCapabilities {
            setup_methods: setup_methods.to_vec(),
            authorize_methods: authorize_methods.to_vec(),
        }
    }

    #[test]
    fn test_instance_from_proto_mfa_capabilities_absent() {
        let instance: Instance<NoId> = base_info().into();
        assert!(instance.mfa_capabilities.is_none());
    }

    #[test]
    fn test_instance_from_proto_mfa_capabilities_sorts_and_drops_unknown_methods() {
        let mut info = base_info();
        info.mfa_capabilities = Some(proto_capabilities(
            &[
                proto::client_types::MfaMethod::Fido2 as i32,
                99,
                proto::client_types::MfaMethod::Totp as i32,
            ],
            &[proto::client_types::MfaMethod::Oidc as i32, 99],
        ));
        let instance: Instance<NoId> = info.into();
        assert_eq!(
            instance.mfa_capabilities.map(|json| json.0),
            Some(MfaCapabilities {
                setup_methods: vec![LocationMfaMethod::Totp, LocationMfaMethod::Fido2],
                authorize_methods: vec![LocationMfaMethod::Oidc],
            })
        );
    }

    #[test]
    fn test_instance_from_proto_mfa_capabilities_empty_is_not_absent() {
        let mut info = base_info();
        info.mfa_capabilities = Some(proto_capabilities(&[], &[]));
        let instance: Instance<NoId> = info.into();
        assert_eq!(
            instance.mfa_capabilities.map(|json| json.0),
            Some(MfaCapabilities::default())
        );
    }

    #[test]
    fn test_instance_partial_eq_detects_mfa_capabilities_change() {
        let mut info = base_info();
        info.mfa_capabilities = Some(proto_capabilities(
            &[
                proto::client_types::MfaMethod::Fido2 as i32,
                proto::client_types::MfaMethod::Totp as i32,
            ],
            &[],
        ));
        let mut instance = Instance::<Id> {
            id: 1,
            name: info.name.clone(),
            uuid: info.id.clone(),
            url: info.url.clone(),
            proxy_url: info.proxy_url.clone(),
            username: info.username.clone(),
            token: Some("tok".into()),
            client_traffic_policy: ClientTrafficPolicy::None,
            enterprise_enabled: info.enterprise_enabled,
            disable_tunnels: false,
            openid_display_name: info.openid_display_name.clone(),
            openid_provider_kind: OpenIdProviderKind::Custom,
            mfa_configured_methods: None,
            mfa_contract: MfaContract::Legacy,
            mfa_capabilities: None,
            smtp_configured: None,
            openid_available: None,
            device_status: None,
        };
        // a Core upgraded to configure MFA from the client
        assert_ne!(instance, info);

        instance.mfa_capabilities = Some(Json(MfaCapabilities {
            setup_methods: vec![LocationMfaMethod::Totp, LocationMfaMethod::Fido2],
            authorize_methods: Vec::new(),
        }));
        assert_eq!(instance, info);
    }

    #[sqlx::test(migrations = "../migrations")]
    async fn test_mfa_capabilities_round_trip(pool: SqlitePool) {
        let capabilities = MfaCapabilities {
            setup_methods: vec![LocationMfaMethod::Totp, LocationMfaMethod::Fido2],
            authorize_methods: vec![LocationMfaMethod::Email, LocationMfaMethod::Oidc],
        };
        let mut instance = new_instance();
        instance.mfa_capabilities = Some(Json(capabilities.clone()));
        let mut saved = instance.save(&pool).await.unwrap();

        let persisted = Instance::find_by_id(&pool, saved.id)
            .await
            .unwrap()
            .expect("instance should exist");
        assert_eq!(
            persisted.mfa_capabilities.map(|json| json.0),
            Some(capabilities)
        );

        saved.mfa_capabilities = None;
        saved.save(&pool).await.unwrap();
        let persisted = Instance::find_by_id(&pool, saved.id)
            .await
            .unwrap()
            .expect("instance should exist");
        assert!(persisted.mfa_capabilities.is_none());
    }

    #[test]
    fn test_instance_from_proto_keeps_unreported_availability_apart() {
        let instance: Instance<NoId> = base_info().into();
        assert_eq!(instance.smtp_configured, None);
        assert_eq!(instance.openid_available, None);

        let mut info = base_info();
        info.smtp_configured = Some(false);
        info.openid_available = Some(true);
        let instance: Instance<NoId> = info.into();
        assert_eq!(instance.smtp_configured, Some(false));
        assert_eq!(instance.openid_available, Some(true));
    }

    #[test]
    fn test_sync_mfa_state_detects_availability_change() {
        let mut instance = new_instance();
        let mut info = base_info();
        assert!(!instance.sync_mfa_state(&info));

        info.smtp_configured = Some(false);
        assert!(instance.sync_mfa_state(&info));
        assert_eq!(instance.smtp_configured, Some(false));

        info.openid_available = Some(false);
        assert!(instance.sync_mfa_state(&info));
        assert_eq!(instance.openid_available, Some(false));
        assert!(!instance.sync_mfa_state(&info));
    }

    #[sqlx::test(migrations = "../migrations")]
    async fn test_mfa_availability_round_trip(pool: SqlitePool) {
        let mut instance = new_instance();
        instance.smtp_configured = Some(false);
        instance.openid_available = Some(true);
        let mut saved = instance.save(&pool).await.unwrap();

        let persisted = Instance::find_by_id(&pool, saved.id)
            .await
            .unwrap()
            .expect("instance should exist");
        assert_eq!(persisted.smtp_configured, Some(false));
        assert_eq!(persisted.openid_available, Some(true));

        saved.smtp_configured = None;
        saved.openid_available = Some(false);
        saved.save(&pool).await.unwrap();
        let persisted = Instance::find_by_id(&pool, saved.id)
            .await
            .unwrap()
            .expect("instance should exist");
        assert_eq!(persisted.smtp_configured, None);
        assert_eq!(persisted.openid_available, Some(false));
    }
}
