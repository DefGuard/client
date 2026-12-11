#[cfg(all(unix, not(target_os = "macos")))]
use std::os::unix::fs::PermissionsExt;
use std::{
    collections::HashMap,
    pin::Pin,
    sync::{Arc, Mutex, RwLock},
    time::{Duration, SystemTime},
};
#[cfg(unix)]
use std::{fs, path::Path};

use defguard_client_common::dns_borrow;
#[cfg(windows)]
use defguard_client_posture::inspector::{device_posture_data, DiskEncryptionTarget};
use defguard_client_proto::{
    conversions::normalize_allowed_ips,
    defguard::{
        client::v1::{
            desktop_daemon_service_server::{DesktopDaemonService, DesktopDaemonServiceServer},
            AttestDeviceIdentityRequest, CreateDeviceIdentityResponse, CreateInterfaceRequest,
            DeleteServiceLocationsRequest, InterfaceData, ListInterfacesResponse,
            ManagedInterfaceData, ProvePossessionRequest, ReadInterfaceDataRequest,
            RemoveInterfaceRequest, SaveServiceLocationsRequest, UpdateProgress, UpdateStatus,
        },
        enterprise::attestation::v2::{AttestationChallengeSolution, Signature},
        enterprise::posture::v2::DevicePostureData,
    },
};
#[cfg(target_os = "linux")]
use defguard_client_service_locations::reconciler::{run_reconciler, ReconcileSignal};
use defguard_client_service_locations::ServiceLocationError;
#[cfg(any(windows, target_os = "linux"))]
use defguard_client_service_locations::{validate_instance_id, ServiceLocationManager};
#[cfg(target_os = "linux")]
use defguard_wireguard_rs::net::IpAddrMask;
#[cfg(not(target_os = "macos"))]
use defguard_wireguard_rs::Kernel;
#[cfg(target_os = "macos")]
use defguard_wireguard_rs::Userspace;
use defguard_wireguard_rs::{
    error::WireguardInterfaceError, InterfaceConfiguration, WGApi, WireguardInterfaceApi,
};
#[cfg(target_os = "linux")]
use nix::unistd::{chown, Group};
#[cfg(unix)]
use tokio::net::UnixListener;
#[cfg(target_os = "linux")]
use tokio::{
    signal::unix::{signal, SignalKind},
    sync::oneshot,
};
use tokio::{sync::mpsc, task::JoinHandle, time::interval};
#[cfg(unix)]
use tokio_stream::wrappers::UnixListenerStream;
use tonic::{
    codegen::tokio_stream::{wrappers::ReceiverStream, Stream},
    transport::Server,
    Code, Response, Status,
};
#[cfg(not(windows))]
use tracing::warn;
use tracing::{debug, error, info, info_span, Instrument};

#[cfg(target_os = "linux")]
use crate::ipv6_block::recover_stale_route;
#[cfg(any(windows, target_os = "linux"))]
use crate::ipv6_block::Ipv6Block;
#[cfg(windows)]
use crate::named_pipe::{get_named_pipe_server_stream, PIPE_NAME};
use crate::{config::Config, device_identity::DeviceIdentityService, VERSION};

#[cfg(unix)]
pub(super) const DAEMON_SOCKET_PATH: &str = "/var/run/defguard.socket";

#[cfg(target_os = "linux")]
pub(super) const DAEMON_SOCKET_GROUP: &str = "defguard";

/// How often the reconciler brings running tunnels back in line with what is on disk.
///
/// On Windows this is a backstop, since the watchers wake it on network, logon and resume events.
/// On Linux nothing wakes it, so this is the only trigger and sets the worst-case recovery time.
#[cfg(any(windows, target_os = "linux"))]
pub(crate) const SERVICE_LOCATION_RECONCILE_INTERVAL: Duration = Duration::from_secs(30);

#[cfg(target_os = "linux")]
fn should_block_ipv6<'a>(
    allowed_ips: impl IntoIterator<Item = &'a IpAddrMask>,
    addresses: &[IpAddrMask],
) -> bool {
    !addresses.iter().any(|address| address.address.is_ipv6())
        && allowed_ips.into_iter().any(is_ipv6_default)
}

#[cfg(target_os = "linux")]
fn is_ipv6_default(ip: &IpAddrMask) -> bool {
    ip.address.is_ipv6() && ip.address.is_unspecified() && ip.cidr == 0
}

#[cfg(target_os = "linux")]
#[derive(Debug, PartialEq)]
enum Ipv6BlockChange {
    Keep,
    ReturnRouteToTunnel,
    Replace,
    Remove,
}

/// Keep or replace the reject route while the interface's fwmark rule can still select its table.
/// Deleting it first can let IPv6 fall through to the main table.
#[cfg(target_os = "linux")]
fn ipv6_block_change(block_fwmark: Option<u32>, fwmark: u32, block_ipv6: bool) -> Ipv6BlockChange {
    match (block_fwmark == Some(fwmark), block_ipv6) {
        (true, true) => Ipv6BlockChange::Keep,
        (true, false) => Ipv6BlockChange::ReturnRouteToTunnel,
        (false, true) => Ipv6BlockChange::Replace,
        (false, false) => Ipv6BlockChange::Remove,
    }
}

#[derive(Debug, thiserror::Error)]
pub enum DaemonError {
    #[error(transparent)]
    WireguardError(#[from] WireguardInterfaceError),
    #[error("Unexpected error: {0}")]
    Unexpected(String),
    #[error(transparent)]
    TransportError(#[from] tonic::transport::Error),
    #[error(transparent)]
    ServiceLocationError(#[from] ServiceLocationError),
    #[cfg(windows)]
    #[error(transparent)]
    WindowsServiceError(#[from] windows_service::Error),
    #[cfg(windows)]
    #[error(transparent)]
    LogSetupError(#[from] crate::utils::LoggingSetupError),
}

type IfName = String;
#[cfg(not(target_os = "macos"))]
type WG = WGApi<Kernel>;
#[cfg(target_os = "macos")]
type WG = WGApi<Userspace>;

#[derive(Default)]
pub(crate) struct DaemonService {
    device_identity: DeviceIdentityService,
    // Map of running `WGApi`s; key is interface name.
    wgapis: Arc<RwLock<HashMap<IfName, WG>>>,
    stats_period: Duration,
    stat_tasks: Arc<Mutex<HashMap<IfName, JoinHandle<()>>>>,
    #[cfg(any(windows, target_os = "linux"))]
    ipv6_blocks: Arc<Mutex<HashMap<IfName, Ipv6Block>>>,
    #[cfg(any(windows, target_os = "linux"))]
    service_location_manager: Arc<RwLock<ServiceLocationManager>>,
}

impl DaemonService {
    #[must_use]
    pub fn new(
        config: &Config,
        #[cfg(any(windows, target_os = "linux"))] service_location_manager: Arc<
            RwLock<ServiceLocationManager>,
        >,
    ) -> Self {
        Self {
            device_identity: DeviceIdentityService::default(),
            wgapis: Arc::new(RwLock::new(HashMap::new())),
            stats_period: Duration::from_secs(config.stats_period),
            stat_tasks: Arc::new(Mutex::new(HashMap::new())),
            #[cfg(any(windows, target_os = "linux"))]
            ipv6_blocks: Arc::new(Mutex::new(HashMap::new())),
            #[cfg(any(windows, target_os = "linux"))]
            service_location_manager,
        }
    }

    #[cfg(target_os = "linux")]
    fn configure_ipv6_block(&self, ifname: &str, config: &InterfaceConfiguration, wgapi: &WG) {
        let mut blocks = match self.ipv6_blocks.lock() {
            Ok(blocks) => blocks,
            Err(err) => {
                error!("Failed to lock IPv6 blocks for interface {ifname}: {err}");
                return;
            }
        };
        let block_ipv6 = should_block_ipv6(
            config.peers.iter().flat_map(|peer| &peer.allowed_ips),
            &config.addresses,
        );
        let recover_route = !block_ipv6
            && !blocks.contains_key(ifname)
            && config
                .addresses
                .iter()
                .any(|address| address.address.is_ipv6())
            && config
                .peers
                .iter()
                .flat_map(|peer| &peer.allowed_ips)
                .any(is_ipv6_default);
        if !block_ipv6 && !blocks.contains_key(ifname) && !recover_route {
            return;
        }
        // Without the fwmark it is unknown which table an existing block protects, so keep it.
        let fwmark = match wgapi.read_interface_data() {
            Ok(host) => host.fwmark.filter(|fwmark| *fwmark != 0),
            Err(err) => {
                error!("Failed to read WireGuard data for interface {ifname}: {err}");
                return;
            }
        };
        let Some(fwmark) = fwmark else {
            if block_ipv6 {
                warn!(
                    "Cannot block IPv6 on interface {ifname}: WireGuard fwmark is missing or zero"
                );
            }
            return;
        };

        if recover_route {
            if let Err(err) = recover_stale_route(fwmark, ifname) {
                error!("Failed to recover IPv6 route for interface {ifname}: {err}");
            }
            return;
        }
        let block = blocks.remove(ifname);
        match ipv6_block_change(block.as_ref().map(Ipv6Block::fwmark), fwmark, block_ipv6) {
            Ipv6BlockChange::Keep => {
                if let Some(block) = block {
                    blocks.insert(ifname.to_owned(), block);
                }
            }
            Ipv6BlockChange::ReturnRouteToTunnel => {
                if let Some(block) = block {
                    if let Err((block, err)) = block.into_tunnel_route(ifname) {
                        error!("Failed to route IPv6 into interface {ifname}: {err}");
                        blocks.insert(ifname.to_owned(), block);
                    }
                }
            }
            Ipv6BlockChange::Replace => {
                drop(block);
                match Ipv6Block::new(fwmark) {
                    Ok(block) => {
                        blocks.insert(ifname.to_owned(), block);
                        debug!("Blocked IPv6 connections for interface {ifname}");
                    }
                    Err(err) => error!("Failed to block IPv6 on interface {ifname}: {err}"),
                }
            }
            Ipv6BlockChange::Remove => drop(block),
        }
    }
}

#[cfg(any(windows, target_os = "linux"))]
impl DaemonService {
    fn stop_stat_tasks(&self) {
        match self.stat_tasks.lock() {
            Ok(mut tasks) => {
                for (_, handle) in tasks.drain() {
                    handle.abort();
                }
            }
            Err(err) => error!("Failed to lock statistics tasks during shutdown: {err}"),
        }
    }

    /// Removes every interface, the service locations' included, in parallel: removing one can
    /// wait seconds for its DNS records to be deleted, and shutdown only allows so much time.
    fn remove_interfaces(&self) {
        let wgapis = match self.wgapis.write() {
            Ok(mut wgapis) => wgapis.drain().collect::<Vec<_>>(),
            Err(err) => {
                error!("Failed to lock WireGuard interfaces during shutdown: {err}");
                Vec::new()
            }
        };
        std::thread::scope(|scope| {
            scope.spawn(|| match self.service_location_manager.write() {
                Ok(mut manager) => manager.remove_interfaces(),
                Err(err) => {
                    error!("Failed to lock service location manager during shutdown: {err}");
                }
            });
            // `WGApi::remove_interface` takes `&mut self` under Windows.
            #[cfg_attr(not(windows), allow(unused_mut))]
            for (ifname, mut wgapi) in wgapis {
                scope.spawn(move || match wgapi.remove_interface() {
                    Ok(()) => {
                        info!("Removed WireGuard interface {ifname} during shutdown");
                        match self.ipv6_blocks.lock() {
                            Ok(mut blocks) => {
                                blocks.remove(&ifname);
                            }
                            Err(err) => {
                                error!("Failed to lock IPv6 blocks for interface {ifname}: {err}");
                            }
                        }
                    }
                    Err(err) => error!(
                        "Failed to remove WireGuard interface {ifname} during shutdown: {err}"
                    ),
                });
            }
        });

        #[cfg(target_os = "linux")]
        {
            let mut blocks = self
                .ipv6_blocks
                .lock()
                .unwrap_or_else(|err| err.into_inner());
            for (ifname, block) in blocks.drain() {
                error!("Retaining IPv6 unreachable route for {ifname}: interface teardown was not confirmed");
                // Skip Drop because a surviving fwmark rule could still select this table.
                std::mem::forget(block);
            }
        }
    }
}

/// Helper function used to perform required configuration steps for a new interface.
///
/// This allows us to roll back interface creation if some configuration step fails.
fn configure_new_interface(
    ifname: &str,
    request: &CreateInterfaceRequest,
    wgapi: &mut WG,
    interface_config: &mut InterfaceConfiguration,
) -> Result<(), Status> {
    normalize_allowed_ips(interface_config);

    // The WireGuard DNS config value can be a list of IP addresses and domain names, which will
    // be used as DNS servers and search domains respectively.
    debug!("Preparing DNS configuration for interface {ifname}");
    let (dns, search_domains) = dns_borrow(&request.dns);
    debug!(
        "DNS configuration for interface {ifname}: DNS: {dns:?}, Search domains: \
        {search_domains:?}"
    );

    let configure_interface_result = wgapi.configure_interface(interface_config);

    configure_interface_result.map_err(|err| {
        let msg = format!("Failed to configure WireGuard interface {ifname}: {err}");
        error!("{msg}");
        Status::new(Code::Internal, msg)
    })?;

    #[cfg(not(windows))]
    {
        debug!("Configuring interface {ifname} routing");
        wgapi
            .configure_peer_routing(&interface_config.peers)
            .map_err(|err| {
                let msg =
                    format!("Failed to configure routing for WireGuard interface {ifname}: {err}");
                error!("{msg}");
                Status::new(Code::Internal, msg)
            })?;
    }
    if dns.is_empty() {
        debug!(
            "No DNS configuration provided for interface {ifname}, skipping DNS \
                configuration"
        );
    } else {
        debug!(
            "The following DNS servers will be set: {dns:?}, search domains: \
                {search_domains:?}"
        );
        wgapi.configure_dns(&dns, &search_domains).map_err(|err| {
            let msg = format!("Failed to configure DNS for WireGuard interface {ifname}: {err}");
            error!("{msg}");
            Status::new(Code::Internal, msg)
        })?;
    }

    Ok(())
}

type InterfaceDataStream = Pin<Box<dyn Stream<Item = Result<InterfaceData, Status>> + Send>>;
type UpdateProgressStream = Pin<Box<dyn Stream<Item = Result<UpdateProgress, Status>> + Send>>;

pub(crate) fn setup_wgapi(ifname: &str) -> Result<WG, Status> {
    let wgapi = WG::new(ifname).map_err(|err| {
        let msg = format!("Failed to setup WireGuard API for interface {ifname}: {err}");
        error!("{msg}");
        Status::new(Code::Internal, msg)
    })?;

    Ok(wgapi)
}

#[tonic::async_trait]
impl DesktopDaemonService for DaemonService {
    type ReadInterfaceDataStream = InterfaceDataStream;
    type StartUpdateStream = UpdateProgressStream;

    #[tracing::instrument(skip_all)]
    async fn create_device_identity(
        &self,
        _request: tonic::Request<()>,
    ) -> Result<Response<CreateDeviceIdentityResponse>, Status> {
        self.device_identity.create().await.map(Response::new)
    }

    #[tracing::instrument(skip_all)]
    async fn attest_device_identity(
        &self,
        request: tonic::Request<AttestDeviceIdentityRequest>,
    ) -> Result<Response<AttestationChallengeSolution>, Status> {
        self.device_identity
            .attest(request.into_inner())
            .await
            .map(Response::new)
    }

    #[tracing::instrument(skip_all)]
    async fn prove_possession(
        &self,
        request: tonic::Request<ProvePossessionRequest>,
    ) -> Result<Response<Signature>, Status> {
        self.device_identity
            .prove_possession(request.into_inner())
            .await
            .map(Response::new)
    }

    #[cfg(not(any(windows, target_os = "linux")))]
    async fn save_service_locations(
        &self,
        _request: tonic::Request<SaveServiceLocationsRequest>,
    ) -> Result<Response<()>, Status> {
        debug!(
            "Save service location request received, this is currently not supported on Unix \
            systems"
        );
        Ok(Response::new(()))
    }

    #[cfg(not(any(windows, target_os = "linux")))]
    async fn delete_service_locations(
        &self,
        _request: tonic::Request<DeleteServiceLocationsRequest>,
    ) -> Result<Response<()>, Status> {
        debug!(
            "Delete service location request received, this is currently not supported on Unix \
            systems"
        );
        Ok(Response::new(()))
    }

    #[cfg(any(windows, target_os = "linux"))]
    async fn save_service_locations(
        &self,
        request: tonic::Request<SaveServiceLocationsRequest>,
    ) -> Result<Response<()>, Status> {
        debug!("Received a request to save service locations");
        let mut service_location = request.into_inner();
        service_location.instance_id = validate_instance_id(&service_location.instance_id)
            .map_err(|err| {
                let msg = format!("Failed to save service locations: {err}");
                error!("{msg}");
                Status::invalid_argument(msg)
            })?;

        self.service_location_manager
            .write()
            .unwrap()
            .save_service_locations(&service_location)
            .map_err(|err| {
                let msg = format!("Failed to save service locations: {err}");
                error!(msg);
                Status::internal(msg)
            })?;

        debug!("Service locations saved successfully");
        Ok(Response::new(()))
    }

    #[cfg(not(windows))]
    async fn get_posture_data(
        &self,
        _request: tonic::Request<()>,
    ) -> Result<Response<DevicePostureData>, Status> {
        warn!(
            "Daemon service received a get_posture_data request. Daemon posture requests are only \
            supported on windows systems. Unix systems perform client-side posture checks."
        );
        Err(Status::unimplemented(
            "Service-side posture checks are not supported on this platform",
        ))
    }

    #[cfg(any(windows, target_os = "linux"))]
    async fn delete_service_locations(
        &self,
        request: tonic::Request<DeleteServiceLocationsRequest>,
    ) -> Result<Response<()>, Status> {
        debug!("Received a request to delete service locations");
        let instance_id = request.into_inner().instance_id;
        let instance_id = validate_instance_id(&instance_id).map_err(|err| {
            let msg = format!("Failed to delete service locations: {err}");
            error!("{msg}");
            Status::invalid_argument(msg)
        })?;

        let mut manager = self.service_location_manager.write().unwrap();
        manager
            .disconnect_service_locations_by_instance(&instance_id)
            .map_err(|err| {
                let msg = format!("Failed to disconnect service locations: {err}");
                error!(msg);
                Status::internal(msg)
            })?;

        manager
            .delete_all_service_locations_for_instance(&instance_id)
            .map_err(|err| {
                let msg = format!("Failed to delete service locations: {err}");
                error!(msg);
                Status::internal(msg)
            })?;

        debug!("Service locations deleted successfully");
        Ok(Response::new(()))
    }

    async fn create_interface(
        &self,
        request: tonic::Request<CreateInterfaceRequest>,
    ) -> Result<Response<()>, Status> {
        debug!("Received a request to create a new interface");
        let request = request.into_inner();
        let mut config: InterfaceConfiguration = request
            .config
            .clone()
            .ok_or(Status::new(
                Code::InvalidArgument,
                "Missing interface config in request",
            ))?
            .try_into()
            .inspect_err(|err| error!("Invalid interface config in request: {err}"))?;
        let ifname = config.name.clone();
        let _span = info_span!("create_interface", interface_name = &ifname).entered();
        // Setup WireGuard API.
        let Ok(mut wgapis_map) = self.wgapis.write() else {
            error!("Failed to acquire read-write lock for WGApis");
            return Err(Status::new(Code::Internal, "read-write lock error"));
        };
        let wgapi = wgapis_map
            .entry(ifname.clone())
            .or_insert(setup_wgapi(&ifname)?);

        // create new interface
        debug!("Creating new interface {ifname}");
        wgapi.create_interface().map_err(|err| {
            let msg = format!("Failed to create WireGuard interface {ifname}: {err}");
            error!("{msg}");
            Status::new(Code::Internal, msg)
        })?;
        info!("Done creating a new interface {ifname}");

        // attempt to configure new interface
        // remove interface if configuration fails to avoid duplicate interfaces
        match configure_new_interface(&ifname, &request, wgapi, &mut config) {
            Ok(()) => info!("Finished configuring new interface {ifname}"),
            Err(err) => {
                error!("Failed to configure interface {ifname}. Error: {err}");

                debug!("Removing newly created interface {ifname} due to configuration failure");
                wgapi.remove_interface().map_err(|err| {
                    let msg = format!("Failed to remove WireGuard interface {ifname}: {err}");
                    error!("{msg}");
                    Status::new(Code::Internal, msg)
                })?;

                return Err(err);
            }
        }

        // Windows has no reject route, and the gateway drops link-local IPv6 from a tunnel
        // without an IPv6 address, so connections hang until the SYN retries run out.
        #[cfg(windows)]
        if let Ok(mut blocks) = self.ipv6_blocks.lock() {
            blocks.remove(&ifname);
            if !config.addresses.iter().any(|addr| addr.address.is_ipv6()) {
                match Ipv6Block::new(&ifname) {
                    Ok(block) => {
                        blocks.insert(ifname.clone(), block);
                        debug!("Blocked IPv6 connections through interface {ifname}");
                    }
                    Err(err) => error!("Failed to block IPv6 on interface {ifname}: {err}"),
                }
            }
        }

        #[cfg(target_os = "linux")]
        self.configure_ipv6_block(&ifname, &config, wgapi);
        debug!("Finished creating a new interface {ifname}");
        Ok(Response::new(()))
    }

    async fn remove_interface(
        &self,
        request: tonic::Request<RemoveInterfaceRequest>,
    ) -> Result<Response<()>, Status> {
        debug!("Received a request to remove an interface");
        let request = request.into_inner();
        let ifname = request.interface_name;
        let _span = info_span!("remove_interface", interface_name = &ifname).entered();
        debug!("Removing interface {ifname}");

        // Stop stats task.
        if let Ok(mut tasks) = self.stat_tasks.lock() {
            if let Some(handle) = tasks.remove(&ifname) {
                info!("Stopping statistics collector task for interface {ifname}");
                handle.abort();
            }
        }

        // `WGApi::remove_interface`` takes `&mut self` under Windows.
        #[allow(unused_mut)]
        let mut wgapi = {
            let Ok(mut wgapis_map) = self.wgapis.write() else {
                error!("Failed to acquire read-write lock for WGApis");
                return Err(Status::new(Code::Internal, "read-write lock error"));
            };
            let Some(wgapi) = wgapis_map.remove(&ifname) else {
                error!("Unknown interface {ifname}");
                return Err(Status::new(Code::Internal, "unknown interface"));
            };
            wgapi
        };

        #[cfg(not(windows))]
        {
            debug!("Cleaning up interface {ifname} routing");
            // Ignore error as this should not be considered fatal,
            // e.g. endpoint might fail to resolve DNS name.
            if let Err(err) = wgapi.remove_endpoint_routing(&request.endpoint) {
                error!(
                    "Failed to remove routing for endpoint {}: {err}",
                    request.endpoint
                );
            }
        }

        wgapi.remove_interface().map_err(|err| {
            let msg = format!("Failed to remove WireGuard interface {ifname}: {err}");
            error!("{msg}");
            Status::new(Code::Internal, msg)
        })?;

        // On Linux the unreachable route must outlive the interface's fwmark rules, or IPv6
        // falls through to the main table while the interface is being removed.
        #[cfg(any(windows, target_os = "linux"))]
        match self.ipv6_blocks.lock() {
            Ok(mut blocks) => {
                blocks.remove(&ifname);
            }
            Err(err) => error!("Failed to lock IPv6 blocks for interface {ifname}: {err}"),
        }
        debug!("Finished removing interface {ifname}");
        Ok(Response::new(()))
    }

    async fn read_interface_data(
        &self,
        request: tonic::Request<ReadInterfaceDataRequest>,
    ) -> Result<Response<Self::ReadInterfaceDataStream>, Status> {
        let request = request.into_inner();
        let ifname = request.interface_name.clone();
        debug!(
            "Received a request to start a new network usage stats data stream for interface \
            {ifname}"
        );
        let span = info_span!("read_interface_data", interface_name = &ifname);

        let wgapis = Arc::clone(&self.wgapis);
        let mut interval = interval(self.stats_period);
        let (tx, rx) = mpsc::channel(64);

        span.in_scope(|| {
            info!("Spawning statistics collector task for interface {ifname}");
        });
        let handle = tokio::spawn(
            async move {
                // Helper map to track if peer data is actually changing to avoid sending duplicate
                // stats.
                let mut peer_map = HashMap::new();

                loop {
                    // Loop delay
                    interval.tick().await;
                    debug!(
                    "Gathering network usage statistics for client's network activity on {ifname}");
                    let result = {
                        let Ok(wgapis_map) = wgapis.read() else {
                            error!("Failed to acquire read-write lock for WGApis");
                            break;
                        };
                        let Some(wgapi) = wgapis_map.get(&ifname) else {
                            error!("Unknown interface {ifname}");
                            break;
                        };
                        wgapi.read_interface_data()
                    };
                    match result {
                        Ok(mut host) => {
                            let peers = &mut host.peers;
                            debug!(
                                "Found {} peers configured on WireGuard interface",
                                peers.len()
                            );
                            // Filter out never connected peers.
                            peers.retain(|_, peer| {
                                // Last handshake time-stamp must exist.
                                if let Some(last_hs) = peer.last_handshake {
                                    // ...and not be UNIX epoch.
                                    if last_hs != SystemTime::UNIX_EPOCH
                                        && match peer_map.get(&peer.public_key) {
                                            Some(last_peer) => last_peer != peer,
                                            None => true,
                                        }
                                    {
                                        debug!(
                                            "Peer {} statistics changed; keeping it.",
                                            peer.public_key
                                        );
                                        peer_map.insert(peer.public_key.clone(), peer.clone());
                                        return true;
                                    }
                                }
                                debug!(
                                    "Peer {} statistics didn't change; ignoring it.",
                                    peer.public_key
                                );
                                false
                            });
                            if let Err(err) = tx.send(Ok(host.into())).await {
                                error!(
                                    "Couldn't send network usage stats update for {ifname}: {err}"
                                );
                                break;
                            }
                        }
                        Err(err) => {
                            error!(
                                "Failed to retrieve network usage stats for interface {ifname}: \
                                {err}"
                            );
                            break;
                        }
                    }
                    debug!("Network activity statistics for interface {ifname} sent to the client");
                }
                debug!(
                    "The client has disconnected from the network usage statistics data stream \
                for interface {ifname}, stopping the statistics data collection task."
                );
            }
            .instrument(span),
        );
        if let Ok(mut tasks) = self.stat_tasks.lock() {
            tasks.insert(request.interface_name, handle);
        }

        let output_stream = ReceiverStream::new(rx);
        Ok(Response::new(
            Box::pin(output_stream) as Self::ReadInterfaceDataStream
        ))
    }

    async fn list_interfaces(
        &self,
        _request: tonic::Request<()>,
    ) -> Result<Response<ListInterfacesResponse>, Status> {
        debug!("Received ListInterfaces request");

        // Collect interface names under a brief lock.
        let ifnames = {
            let Ok(wgapis_map) = self.wgapis.read() else {
                error!("Failed to acquire read lock for WGApis");
                return Err(Status::new(Code::Internal, "read lock error"));
            };
            wgapis_map.keys().cloned().collect::<Vec<_>>()
        };

        // Read each interface's data, acquiring and releasing the lock per interface
        // so that write operations (create/remove) can interleave.
        let mut interfaces = Vec::with_capacity(ifnames.len());
        for ifname in &ifnames {
            let data = {
                let Ok(wgapis_map) = self.wgapis.read() else {
                    error!("Failed to acquire read lock for WGApis");
                    return Err(Status::new(Code::Internal, "read lock error"));
                };
                if let Some(wgapi) = wgapis_map.get(ifname) {
                    match wgapi.read_interface_data() {
                        Ok(host) => {
                            debug!("ListInterfaces: returning data for {ifname}");
                            Some(host.into())
                        }
                        Err(err) => {
                            error!("ListInterfaces: failed to read data for {ifname}: {err}");
                            None
                        }
                    }
                } else {
                    debug!("ListInterfaces: interface {ifname} removed since snapshot");
                    None
                }
            };
            interfaces.push(ManagedInterfaceData {
                interface_name: ifname.clone(),
                data,
            });
        }
        debug!(
            "ListInterfaces: returning {} managed interface(s)",
            interfaces.len()
        );
        Ok(Response::new(ListInterfacesResponse { interfaces }))
    }

    /// Collects this device's posture data on the app's behalf.
    #[cfg(windows)]
    async fn get_posture_data(
        &self,
        _request: tonic::Request<()>,
    ) -> Result<Response<DevicePostureData>, Status> {
        debug!("Get posture data request received");
        Ok(Response::new(device_posture_data(
            DiskEncryptionTarget::ClientDatabase,
        )))
    }

    #[cfg(windows)]
    async fn start_update(
        &self,
        request: tonic::Request<()>,
    ) -> Result<Response<Self::StartUpdateStream>, Status> {
        let caller = request
            .extensions()
            .get::<Option<crate::named_pipe::PipeClient>>()
            .copied()
            .flatten();
        info!("Start update request received from {caller:?}");
        let progress = crate::updater::start_update(caller)?;
        Ok(Response::new(
            Box::pin(ReceiverStream::new(progress)) as Self::StartUpdateStream
        ))
    }

    #[cfg(not(windows))]
    async fn start_update(
        &self,
        _request: tonic::Request<()>,
    ) -> Result<Response<Self::StartUpdateStream>, Status> {
        Err(Status::unimplemented(
            "self-update is only supported on Windows",
        ))
    }

    #[cfg(windows)]
    async fn get_update_status(
        &self,
        _request: tonic::Request<()>,
    ) -> Result<Response<UpdateStatus>, Status> {
        Ok(Response::new(crate::updater::status()))
    }

    #[cfg(not(windows))]
    async fn get_update_status(
        &self,
        _request: tonic::Request<()>,
    ) -> Result<Response<UpdateStatus>, Status> {
        Err(Status::unimplemented(
            "self-update is only supported on Windows",
        ))
    }
}

#[cfg(unix)]
pub async fn run_server(config: Config) -> anyhow::Result<()> {
    debug!("Starting Defguard interface management daemon");

    #[cfg(target_os = "linux")]
    let mut interrupt = signal(SignalKind::interrupt())?;
    #[cfg(target_os = "linux")]
    let mut terminate = signal(SignalKind::terminate())?;
    #[cfg(target_os = "linux")]
    let service_location_manager = Arc::new(RwLock::new(ServiceLocationManager::init()?));

    // Remove existing socket if it exists
    if Path::new(DAEMON_SOCKET_PATH).exists() {
        debug!("Removing existing socket file at {DAEMON_SOCKET_PATH}");
        fs::remove_file(DAEMON_SOCKET_PATH)?;
    }

    debug!("Binding socket file at {DAEMON_SOCKET_PATH}");
    let uds = UnixListener::bind(DAEMON_SOCKET_PATH)?;

    #[cfg(target_os = "linux")]
    {
        // change owner group for socket file
        // get the group ID by name
        let group = Group::from_name(DAEMON_SOCKET_GROUP)?.ok_or_else(|| {
            error!("Group '{DAEMON_SOCKET_GROUP}' not found");
            crate::Error::Internal(format!("Group '{DAEMON_SOCKET_GROUP}' not found"))
        })?;

        // change ownership - keep current user, change group
        debug!(
            "Changing owner group of socket file at {DAEMON_SOCKET_PATH} to group \
            {DAEMON_SOCKET_GROUP}"
        );
        chown(DAEMON_SOCKET_PATH, None, Some(group.gid))?;

        // Set socket permissions to allow client access
        // 0o660 allows read/write for owner and group only
        debug!("Setting permissions for socket file at {DAEMON_SOCKET_PATH} to 0x660");
        fs::set_permissions(DAEMON_SOCKET_PATH, fs::Permissions::from_mode(0o660))?;
    }

    let daemon_service = Arc::new(DaemonService::new(
        &config,
        #[cfg(target_os = "linux")]
        Arc::clone(&service_location_manager),
    ));

    // Nothing wakes the reconciler on Linux - there are no network, logon or resume watchers - so
    // the tick is its only trigger.
    #[cfg(target_os = "linux")]
    let mut reconciler_handle = tokio::spawn(run_reconciler(
        service_location_manager,
        ReconcileSignal::default(),
        SERVICE_LOCATION_RECONCILE_INTERVAL,
    ));

    let uds_stream = UnixListenerStream::new(uds);

    info!("Defguard daemon version {VERSION} started, listening on socket {DAEMON_SOCKET_PATH}",);
    debug!("Defguard daemon configuration: {config:?}");

    let server = Server::builder()
        .trace_fn(|_| tracing::info_span!("defguard_client_service"))
        .add_service(DesktopDaemonServiceServer::from_arc(Arc::clone(
            &daemon_service,
        )));

    #[cfg(target_os = "linux")]
    {
        enum ShutdownReason {
            Signal,
            Server(Result<(), tonic::transport::Error>),
            Reconciler(Result<(), tokio::task::JoinError>),
        }

        let (shutdown_tx, shutdown_rx) = oneshot::channel();
        let server = server.serve_with_incoming_shutdown(uds_stream, async {
            let _ = shutdown_rx.await;
        });
        tokio::pin!(server);

        let reason = tokio::select! {
            _ = interrupt.recv() => {
                info!("Received SIGINT, stopping Defguard daemon");
                ShutdownReason::Signal
            }
            _ = terminate.recv() => {
                info!("Received SIGTERM, stopping Defguard daemon");
                ShutdownReason::Signal
            }
            result = &mut reconciler_handle => ShutdownReason::Reconciler(result),
            result = &mut server => ShutdownReason::Server(result),
        };

        let reconciler_error = match &reason {
            ShutdownReason::Reconciler(result) => {
                let message = match result {
                    Ok(()) => "Service location reconciler ended unexpectedly".to_string(),
                    Err(err) => format!("Service location reconciler task failed: {err}"),
                };
                error!("{message}");
                Some(message)
            }
            _ => {
                reconciler_handle.abort();
                let _ = reconciler_handle.await;
                None
            }
        };

        // close statistics streams so they do not hold up graceful server shutdown
        daemon_service.stop_stat_tasks();
        let result = match reason {
            ShutdownReason::Server(result) => result,
            _ => {
                let _ = shutdown_tx.send(());
                server.await
            }
        };
        daemon_service.remove_interfaces();

        result?;
        if let Some(message) = reconciler_error {
            return Err(anyhow::anyhow!(message));
        }
    }

    #[cfg(not(target_os = "linux"))]
    server.serve_with_incoming(uds_stream).await?;

    Ok(())
}

/// How long a stopping daemon waits for in-flight requests before tearing interfaces down anyway.
#[cfg(windows)]
const SERVER_DRAIN_TIMEOUT: Duration = Duration::from_secs(5);

/// Serves the daemon until `shutdown` resolves, then removes every interface it brought up.
///
/// A WireGuard adapter disappears with this process, but its DNS (NRPT) rules don't: left in
/// place they make the tunnel's domains unresolvable, possibly including the VPN endpoint itself.
#[cfg(windows)]
pub(crate) async fn run_server(
    config: Config,
    service_location_manager: Arc<RwLock<ServiceLocationManager>>,
    shutdown: tokio::sync::oneshot::Receiver<()>,
) -> anyhow::Result<()> {
    debug!("Starting Defguard interface management daemon");

    let stream = get_named_pipe_server_stream();
    let daemon_service = Arc::new(DaemonService::new(&config, service_location_manager));

    info!("Defguard daemon version {VERSION} started, listening on named pipe {PIPE_NAME}");
    debug!("Defguard daemon configuration: {config:?}");

    let (drain_tx, drain_rx) = tokio::sync::oneshot::channel::<()>();
    let server = Server::builder()
        .trace_fn(|_| tracing::info_span!("defguard_client_service"))
        .add_service(DesktopDaemonServiceServer::from_arc(Arc::clone(
            &daemon_service,
        )))
        .serve_with_incoming_shutdown(stream, async {
            let _ = drain_rx.await;
        });
    tokio::pin!(server);

    let result = tokio::select! {
        result = &mut server => result,
        // A dropped sender also stops the server: nothing is left to keep it running.
        _ = shutdown => {
            info!("Stopping Defguard daemon");
            // Statistics streams would otherwise hold up the graceful shutdown.
            daemon_service.stop_stat_tasks();
            let _ = drain_tx.send(());
            match tokio::time::timeout(SERVER_DRAIN_TIMEOUT, &mut server).await {
                Ok(result) => result,
                Err(_) => {
                    error!(
                        "Requests still running after {SERVER_DRAIN_TIMEOUT:?}, removing \
                        interfaces anyway"
                    );
                    Ok(())
                }
            }
        }
    };

    // Also after the server failing on its own, as the service restarts right after.
    let service = Arc::clone(&daemon_service);
    if let Err(err) = tokio::task::spawn_blocking(move || service.remove_interfaces()).await {
        error!("Failed to remove interfaces during shutdown: {err}");
    }

    result?;
    Ok(())
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_stopping_stat_tasks_closes_streams() {
        let service = DaemonService::default();
        let mut receivers = Vec::new();
        for ifname in ["wg0", "wg1"] {
            let (tx, rx) = mpsc::channel::<()>(1);
            let handle = tokio::spawn(async move {
                tx.closed().await;
            });
            service
                .stat_tasks
                .lock()
                .unwrap()
                .insert(ifname.to_string(), handle);
            receivers.push(rx);
        }

        service.stop_stat_tasks();

        assert!(service.stat_tasks.lock().unwrap().is_empty());
        for mut rx in receivers {
            assert_eq!(
                tokio::time::timeout(Duration::from_secs(1), rx.recv())
                    .await
                    .expect("statistics stream remained open"),
                None
            );
        }
    }

    use std::{
        net::{IpAddr, Ipv4Addr, Ipv6Addr},
        process::Command,
    };

    use defguard_wireguard_rs::net::IpAddrMask;

    use super::{ipv6_block_change, should_block_ipv6, Ipv6BlockChange};

    #[test]
    #[ignore = "run only in a disposable network namespace with NET_ADMIN"]
    fn test_recovers_stale_ipv6_block_after_restart() {
        let namespace = std::fs::read_link("/proc/self/ns/net").unwrap();
        if let Some(parent_namespace) = std::env::var_os("DEFGUARD_IPV6_TEST_NAMESPACE") {
            assert_ne!(
                namespace.as_os_str(),
                parent_namespace,
                "network namespace did not change"
            );
        } else {
            let status = Command::new("unshare")
                .args(["-Urn"])
                .arg(std::env::current_exe().unwrap())
                .args([
                    "--ignored",
                    "--exact",
                    "daemon::tests::test_recovers_stale_ipv6_block_after_restart",
                ])
                .env("DEFGUARD_IPV6_TEST_NAMESPACE", &namespace)
                .status()
                .unwrap();
            assert!(status.success());
            return;
        }

        fn run(program: &str, args: &[&str]) -> String {
            let output = Command::new(program).args(args).output().unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            String::from_utf8(output.stdout).unwrap()
        }

        run("ip", &["link", "add", "wgrecover", "type", "wireguard"]);
        run("wg", &["set", "wgrecover", "fwmark", "51820"]);
        run("ip", &["link", "set", "wgrecover", "up"]);
        run(
            "ip",
            &[
                "-6",
                "route",
                "add",
                "unreachable",
                "default",
                "table",
                "51820",
                "proto",
                "77",
            ],
        );
        let service = DaemonService::default();
        let wgapi = setup_wgapi("wgrecover").unwrap();
        let mut config = InterfaceConfiguration {
            name: "wgrecover".into(),
            prvkey: String::new(),
            addresses: vec![IpAddrMask::new(IpAddr::V6(Ipv6Addr::LOCALHOST), 128)],
            port: 0,
            peers: vec![defguard_wireguard_rs::peer::Peer {
                allowed_ips: vec![IpAddrMask::new(IpAddr::V6(Ipv6Addr::UNSPECIFIED), 0)],
                ..Default::default()
            }],
            mtu: None,
            fwmark: None,
        };
        assert_eq!(wgapi.read_interface_data().unwrap().fwmark, Some(51820));
        wgapi.configure_peer_routing(&config.peers).unwrap();
        assert!(run("ip", &["-6", "route", "show", "table", "51820"]).contains("proto 77"));
        service.configure_ipv6_block("wgrecover", &config, &wgapi);
        let routes = run("ip", &["-6", "route", "show", "table", "51820"]);
        assert!(routes.contains("default dev wgrecover"), "{routes}");
        assert!(!routes.contains("unreachable"), "{routes}");

        run(
            "ip",
            &[
                "-6",
                "route",
                "replace",
                "unreachable",
                "default",
                "table",
                "51820",
                "proto",
                "77",
            ],
        );
        config.peers[0].allowed_ips.clear();
        service.configure_ipv6_block("wgrecover", &config, &wgapi);
        assert!(run("ip", &["-6", "route", "show", "table", "51820"]).contains("unreachable"));

        config.peers[0]
            .allowed_ips
            .push(IpAddrMask::new(IpAddr::V6(Ipv6Addr::UNSPECIFIED), 0));
        run(
            "ip",
            &[
                "-6",
                "route",
                "replace",
                "unreachable",
                "default",
                "table",
                "51820",
                "proto",
                "78",
            ],
        );
        service.configure_ipv6_block("wgrecover", &config, &wgapi);
        assert!(run("ip", &["-6", "route", "show", "table", "51820"]).contains("proto 78"));

        run(
            "ip",
            &[
                "-6",
                "route",
                "replace",
                "unreachable",
                "default",
                "table",
                "51820",
                "proto",
                "77",
            ],
        );
        run(
            "ip",
            &[
                "-6",
                "route",
                "add",
                "unreachable",
                "default",
                "table",
                "51820",
                "proto",
                "78",
                "metric",
                "2048",
            ],
        );
        let before = run("ip", &["-6", "route", "show", "table", "51820"]);
        service.configure_ipv6_block("wgrecover", &config, &wgapi);
        assert_eq!(
            before,
            run("ip", &["-6", "route", "show", "table", "51820"])
        );
        run(
            "ip",
            &[
                "-6",
                "route",
                "del",
                "unreachable",
                "default",
                "table",
                "51820",
                "proto",
                "78",
                "metric",
                "2048",
            ],
        );
        run("ip", &["link", "set", "wgrecover", "down"]);
        service.configure_ipv6_block("wgrecover", &config, &wgapi);
        assert!(run("ip", &["-6", "route", "show", "table", "51820"]).contains("proto 77"));
    }

    #[test]
    fn test_ipv6_default_without_ipv6_address_blocks() {
        let allowed_ips = [IpAddrMask::new(IpAddr::V6(Ipv6Addr::UNSPECIFIED), 0)];

        assert!(should_block_ipv6(allowed_ips.iter(), &[]));
    }

    #[test]
    fn test_assigned_ipv6_address_disables_block() {
        let allowed_ips = [IpAddrMask::new(IpAddr::V6(Ipv6Addr::UNSPECIFIED), 0)];
        let addresses = [IpAddrMask::new(IpAddr::V6(Ipv6Addr::LOCALHOST), 128)];

        assert!(!should_block_ipv6(allowed_ips.iter(), &addresses));
    }

    #[test]
    fn test_without_ipv6_default_does_not_block() {
        let allowed_ips = [IpAddrMask::new(IpAddr::V6(Ipv6Addr::LOCALHOST), 128)];

        assert!(!should_block_ipv6(allowed_ips.iter(), &[]));
    }

    #[test]
    fn test_ipv4_default_does_not_block_ipv6() {
        let allowed_ips = [IpAddrMask::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0)];

        assert!(!should_block_ipv6(allowed_ips.iter(), &[]));
    }

    #[test]
    fn test_block_in_current_table_is_never_deleted() {
        assert_eq!(
            ipv6_block_change(Some(51820), 51820, true),
            Ipv6BlockChange::Keep
        );
        assert_eq!(
            ipv6_block_change(Some(51820), 51820, false),
            Ipv6BlockChange::ReturnRouteToTunnel
        );
    }

    #[test]
    fn test_block_in_other_table_is_replaced_or_removed() {
        assert_eq!(
            ipv6_block_change(Some(51820), 51821, true),
            Ipv6BlockChange::Replace
        );
        assert_eq!(
            ipv6_block_change(Some(51820), 51821, false),
            Ipv6BlockChange::Remove
        );
        assert_eq!(
            ipv6_block_change(None, 51820, true),
            Ipv6BlockChange::Replace
        );
    }
}
