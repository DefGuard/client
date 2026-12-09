//! Interchangeability and communication with VPNExtension (written in Swift).

use std::{
    collections::HashMap,
    ptr::NonNull,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, channel, Receiver, RecvTimeoutError, Sender},
        Arc, LazyLock, Mutex,
    },
    time::{Duration, Instant},
};

const OBSERVER_CLEANUP_INTERVAL: Duration = Duration::from_secs(30);
const STATS_TIMEOUT: Duration = Duration::from_secs(2);
const MANAGER_LOOKUP_TIMEOUT: Duration = Duration::from_secs(5);

use block2::RcBlock;
use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_foundation::{
    ns_string, NSArray, NSData, NSDate, NSError, NSNotification, NSNotificationCenter, NSNumber,
    NSObjectProtocol, NSOperationQueue, NSRunLoop, NSString,
};
use objc2_network_extension::{
    NETunnelProviderManager, NETunnelProviderProtocol, NETunnelProviderSession, NEVPNConnection,
    NEVPNStatusDidChangeNotification,
};
use serde::Deserialize;
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};

use crate::{
    database::{
        models::{location::Location, tunnel::Tunnel, Id},
        DB_POOL,
    },
    ConnectionType,
};

pub const PLUGIN_BUNDLE_ID: &str = "net.defguard.VPNExtension";
pub const LOCATION_ID: &str = "locationId";
pub const TUNNEL_ID: &str = "tunnelId";

type ObserverSender = Mutex<Sender<(&'static str, Id)>>;
type ObserverReceiver = Mutex<Option<Receiver<(&'static str, Id)>>>;

pub static OBSERVER_COMMS: LazyLock<(ObserverSender, ObserverReceiver)> = LazyLock::new(|| {
    let (tx, rx) = mpsc::channel();
    (Mutex::new(tx), Mutex::new(Some(rx)))
});

type VpnStateReceiver = Mutex<Option<UnboundedReceiver<()>>>;

pub static VPN_STATE_UPDATE_COMMS: LazyLock<(UnboundedSender<()>, VpnStateReceiver)> =
    LazyLock::new(|| {
        let (tx, rx) = unbounded_channel();
        (tx, Mutex::new(Some(rx)))
    });

/// Thread responsible for observing VPN status changes.
/// This is intentionally a blocking function, as it uses the Objective-C objects which are not
/// thread safe.
pub fn observer_thread(
    initial_managers: HashMap<(&'static str, Id), Retained<NETunnelProviderManager>>,
) {
    debug!("Starting VPN connection observer thread");
    let receiver = {
        let mut rx_opt = OBSERVER_COMMS
            .1
            .lock()
            .expect("Failed to lock observer receiver");
        rx_opt.take().expect("Receiver already taken")
    };

    let mut observers = HashMap::new();

    // spawn initial observers for existing managers
    for ((key, value), manager) in initial_managers {
        debug!("Spawning initial observer for manager with key: {key}, value: {value}");
        let connection = unsafe { manager.connection() };
        let observer = create_observer(&connection);
        debug!("Registered initial observer for manager with key: {key}, value: {value}");
        observers.insert((key, value), observer);
    }

    loop {
        match receiver.recv_timeout(OBSERVER_CLEANUP_INTERVAL) {
            Ok(message) => {
                debug!("Received message to observe the following connection: {message:?}");

                let (key, value) = message;

                if observers.contains_key(&(key, value)) {
                    debug!(
                        "Observer for manager with key: {key}, value: {value} already exists,
                        skipping",
                    );
                    continue;
                }

                let Some(manager) = manager_for_key_and_value(key, value) else {
                    warn!(
                        "No manager found for key: {key}, value: {value}, skipping observer \
                        registration"
                    );
                    continue;
                };
                let connection = unsafe { manager.connection() };
                let observer = create_observer(&connection);

                observers.insert((key, value), observer);
                debug!("Registered observer for manager with key: {key}, value: {value}");
            }
            Err(RecvTimeoutError::Timeout) => {
                debug!("Performing periodic cleanup of dead observers");
                let mut dead_keys = Vec::new();

                for (key, value) in observers.keys() {
                    if manager_for_key_and_value(key, *value).is_none() {
                        debug!(
                            "Manager for key: {key}, value: {value} no longer exists, marking for
                            removal"
                        );
                        dead_keys.push((*key, *value));
                    }
                }

                for dead_key in dead_keys {
                    if let Some(_observer) = observers.remove(&dead_key) {
                        debug!(
                            "Removed dead VPN connection observer for key: {}, value: {}",
                            dead_key.0, dead_key.1
                        );
                    }
                }
            }
            Err(RecvTimeoutError::Disconnected) => {
                error!("Observer receiver channel disconnected, exiting observer thread");
                break;
            }
        }
    }

    debug!("Exiting VPN connection observer thread");
}

/// Run a blocking NetworkExtension call, such as [`tunnel_stats`] or a manager lookup, on tokio's
/// blocking pool. These calls wait for a completion handler on the main run loop; on a tokio
/// worker they would hold the worker until then, starving other async tasks.
/// Returns `None` if the call panicked.
pub async fn run_blocking<T, F>(call: F) -> Option<T>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    match tokio::task::spawn_blocking(call).await {
        Ok(value) => Some(value),
        Err(err) => {
            error!("Blocking NetworkExtension call failed: {err}");
            None
        }
    }
}

/// Run [`NSRunLoop`] until semaphore becomes `true`.
pub fn spawn_runloop_and_wait_for(semaphore: &Arc<AtomicBool>) {
    run_runloop_until(semaphore, None);
}

/// Run [`NSRunLoop`] until semaphore becomes `true` or `timeout` passes.
/// Returns `true` if the semaphore was set in time.
pub fn spawn_runloop_and_wait_at_most(semaphore: &Arc<AtomicBool>, timeout: Duration) -> bool {
    run_runloop_until(semaphore, Some(Instant::now() + timeout))
}

fn run_runloop_until(semaphore: &Arc<AtomicBool>, deadline: Option<Instant>) -> bool {
    const ONE_SECOND: f64 = 1.;
    let run_loop = NSRunLoop::currentRunLoop();
    let mut date = NSDate::dateWithTimeIntervalSinceNow(ONE_SECOND);
    loop {
        run_loop.runUntilDate(&date);
        if semaphore.load(Ordering::Acquire) {
            return true;
        }
        if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
            return false;
        }
        date = date.dateByAddingTimeInterval(ONE_SECOND);
    }
}

/// Tunnel statistics shared with VPNExtension (written in Swift).
#[derive(Deserialize)]
#[repr(C)]
#[serde(rename_all = "camelCase")]
pub struct Stats {
    pub location_id: Option<Id>,
    pub tunnel_id: Option<Id>,
    pub tx_bytes: u64,
    pub rx_bytes: u64,
    pub last_handshake: u64,
    pub listen_port: Option<u16>,
    pub persistent_keep_alive: Option<u16>,
}

/// Retrieve VPN tunnel statistics from VPNExtension.
pub fn tunnel_stats(id: Id, connection_type: &ConnectionType) -> Option<Stats> {
    let plugin_bundle_id = ns_string!(PLUGIN_BUNDLE_ID);

    let manager = manager_for_key_and_value(
        match connection_type {
            ConnectionType::Location => LOCATION_ID,
            ConnectionType::Tunnel => TUNNEL_ID,
        },
        id,
    )?;

    let vpn_protocol = (unsafe { manager.protocolConfiguration() })?;
    let Ok(tunnel_protocol) = vpn_protocol.downcast::<NETunnelProviderProtocol>() else {
        error!("Failed to downcast to NETunnelProviderProtocol");
        return None;
    };

    // Sometimes all managers from all apps come through, so filter by bundle ID.
    if let Some(bundle_id) = unsafe { tunnel_protocol.providerBundleIdentifier() } {
        if &*bundle_id != plugin_bundle_id {
            return None;
        }
    }

    let Ok(session) = unsafe { manager.connection() }.downcast::<NETunnelProviderSession>() else {
        error!("Failed to downcast to NETunnelProviderSession");
        return None;
    };

    let (tx, rx) = channel();
    let response_handler = RcBlock::new(move |data_ptr: *mut NSData| {
        let stats = if let Some(data) = unsafe { data_ptr.as_ref() } {
            serde_json::from_slice(data.to_vec().as_slice())
                .inspect_err(|_| warn!("Failed to deserialize tunnel stats"))
                .ok()
        } else {
            debug!("No data received in tunnel stats response, skipping");
            None
        };
        let _ = tx.send(stats);
    });

    let message_data = NSData::new();
    if unsafe {
        session.sendProviderMessage_returnError_responseHandler(
            &message_data,
            None,
            Some(&response_handler),
        )
    } {
        debug!("Message sent to NETunnelProviderSession");
        match rx.recv_timeout(STATS_TIMEOUT) {
            Ok(stats) => stats,
            Err(err) => {
                warn!("No tunnel stats response from VPNExtension: {err}");
                None
            }
        }
    } else {
        error!("Failed to send to NETunnelProviderSession while requesting stats");
        None
    }
}

/// Handle VPN status change.
fn vpn_status_change_handler(notification: &NSNotification) {
    let name = notification.name();
    debug!("Received VPN status change notification: {name:?}");
    VPN_STATE_UPDATE_COMMS
        .0
        .send(())
        .expect("Failed to send to state update channel");
    debug!("Sent status update request to channel");
}

/// Observe VPN status change.
fn create_observer(object: &NEVPNConnection) -> Retained<ProtocolObject<dyn NSObjectProtocol>> {
    let center = NSNotificationCenter::defaultCenter();
    let block = RcBlock::new(move |notification: NonNull<NSNotification>| {
        vpn_status_change_handler(unsafe { notification.as_ref() });
    });
    let queue = NSOperationQueue::mainQueue();
    unsafe {
        let name = NEVPNStatusDidChangeNotification;
        center.addObserverForName_object_queue_usingBlock(
            Some(name),
            Some(object),
            Some(&queue),
            &block,
        )
    }
}

#[must_use]
pub fn get_managers_for_tunnels_and_locations(
    tunnels: &[Tunnel<Id>],
    locations: &[Location<Id>],
) -> HashMap<(&'static str, Id), Retained<NETunnelProviderManager>> {
    let mut managers = HashMap::new();

    for location in locations {
        if let Some(manager) = manager_for_key_and_value(LOCATION_ID, location.id) {
            managers.insert((LOCATION_ID, location.id), manager);
        }
    }

    for tunnel in tunnels {
        if let Some(manager) = manager_for_key_and_value(TUNNEL_ID, tunnel.id) {
            managers.insert((TUNNEL_ID, tunnel.id), manager);
        }
    }

    managers
}

/// Try to get `Id` out of manager. ID is embedded in configuration dictionary under `key`.
fn id_from_manager(manager: &NETunnelProviderManager, key: &NSString) -> Option<Id> {
    let plugin_bundle_id = ns_string!(PLUGIN_BUNDLE_ID);

    let vpn_protocol = (unsafe { manager.protocolConfiguration() })?;
    let Ok(tunnel_protocol) = vpn_protocol.downcast::<NETunnelProviderProtocol>() else {
        error!("Failed to downcast to NETunnelProviderProtocol");
        return None;
    };
    // Sometimes all managers from all apps come through, so filter by bundle ID.
    if let Some(bundle_id) = unsafe { tunnel_protocol.providerBundleIdentifier() } {
        if &*bundle_id != plugin_bundle_id {
            return None;
        }
    }

    if let Some(config_dict) = unsafe { tunnel_protocol.providerConfiguration() } {
        if let Some(any_object) = config_dict.objectForKey(key) {
            let Ok(id) = any_object.downcast::<NSNumber>() else {
                warn!("Failed to downcast ID to NSNumber");
                return None;
            };
            return Some(id.as_i64());
        }
    }

    None
}

/// Try to find [`NETunnelProviderManager`] in system settings that matches key and value.
/// Key is usually `locationId` or `tunnelId`.
#[must_use]
pub fn manager_for_key_and_value(
    key: &str,
    value: Id,
) -> Option<Retained<NETunnelProviderManager>> {
    let key_string = NSString::from_str(key);
    let (tx, rx) = channel();

    // Every path must reply, as `handler` keeps the sender alive until this function returns, so
    // a missing reply would only end with the timeout. Send errors are ignored: once the receiver
    // timed out nobody is listening, and a panic must not unwind into Objective-C.
    let handler = RcBlock::new(
        move |managers_ptr: *mut NSArray<NETunnelProviderManager>, error_ptr: *mut NSError| {
            if !error_ptr.is_null() {
                error!("Failed to load tunnel provider managers.");
                let _ = tx.send(None);
                return;
            }

            let Some(managers) = (unsafe { managers_ptr.as_ref() }) else {
                error!("No managers");
                let _ = tx.send(None);
                return;
            };

            for manager in managers {
                if let Some(id) = id_from_manager(&manager, &key_string) {
                    if id == value {
                        // This is the manager we were looking for.
                        let _ = tx.send(Some(manager));
                        return;
                    }
                }
            }

            let _ = tx.send(None);
        },
    );
    unsafe {
        NETunnelProviderManager::loadAllFromPreferencesWithCompletionHandler(&handler);
    }

    // The completion handler runs on the main run loop, so waiting without a limit while the main
    // thread waits on us would freeze the app.
    match rx.recv_timeout(MANAGER_LOOKUP_TIMEOUT) {
        Ok(manager) => manager,
        Err(err) => {
            warn!("No tunnel provider managers loaded for {key} {value}: {err}");
            None
        }
    }
}

/// Synchronize locations and tunnels with system settings.
pub async fn sync_locations_and_tunnels(mtu: Option<u32>) -> Result<(), sqlx::Error> {
    // Update location settings.
    let all_locations = Location::all(&*DB_POOL, false).await?;
    for location in &all_locations {
        // For syncing, set `preshred_key` to `None`.
        let Ok(tunnel_config) = location.tunnel_configuration(None, mtu, None).await else {
            error!(
                "Failed to convert location {} to tunnel configuration.",
                location.name
            );
            continue;
        };
        if let Err(err) = tunnel_config.save() {
            error!("{err}");
        }
    }

    // Update tunnel settings.
    let all_tunnels = Tunnel::all(&*DB_POOL).await?;
    for tunnel in &all_tunnels {
        let Ok(tunnel_config) = tunnel.tunnel_configuration(mtu, None) else {
            error!(
                "Failed to convert tunnel {} to tunnel configuration.",
                tunnel.name
            );
            continue;
        };
        if let Err(err) = tunnel_config.save() {
            error!("{err}");
        }
    }

    debug!("Saved all configurations with system settings.");

    // Convert to Vec<Id>.
    let mut all_location_ids = all_locations
        .into_iter()
        .map(|entry| entry.id)
        .collect::<Vec<_>>();
    let mut all_tunnel_ids = all_tunnels
        .into_iter()
        .map(|entry| entry.id)
        .collect::<Vec<_>>();
    // For faster lookup using binary search (see below).
    all_location_ids.sort_unstable();
    all_tunnel_ids.sort_unstable();

    // Same contract as in `manager_for_key_and_value`: reply on every path, ignore send errors.
    let (tx, rx) = channel();
    let handler = RcBlock::new(
        move |managers_ptr: *mut NSArray<NETunnelProviderManager>, error_ptr: *mut NSError| {
            if !error_ptr.is_null() {
                error!("Failed to load tunnel provider managers.");
                let _ = tx.send(());
                return;
            }

            let Some(managers) = (unsafe { managers_ptr.as_ref() }) else {
                error!("No managers");
                let _ = tx.send(());
                return;
            };

            let location_key = NSString::from_str(LOCATION_ID);
            let tunnel_key = NSString::from_str(TUNNEL_ID);
            for manager in managers {
                if let Some(id) = id_from_manager(&manager, &location_key) {
                    if all_location_ids.binary_search(&id).is_ok() {
                        // Known location - skip.
                        continue;
                    }
                }
                if let Some(id) = id_from_manager(&manager, &tunnel_key) {
                    if all_tunnel_ids.binary_search(&id).is_ok() {
                        // Known tunnel - skip.
                        continue;
                    }
                }
                unsafe { manager.removeFromPreferencesWithCompletionHandler(None) };
            }

            let _ = tx.send(());
        },
    );
    unsafe {
        NETunnelProviderManager::loadAllFromPreferencesWithCompletionHandler(&handler);
    }

    if let Err(err) = rx.recv_timeout(MANAGER_LOOKUP_TIMEOUT) {
        warn!("Skipped removing unknown configurations from system settings: {err}");
        return Ok(());
    }

    debug!("Removed unknown configurations from system settings.");

    Ok(())
}

#[cfg(test)]
mod tests {
    use std::{
        sync::{
            atomic::{AtomicBool, Ordering},
            Arc,
        },
        time::{Duration, Instant},
    };

    use super::{spawn_runloop_and_wait_at_most, Stats};

    #[test]
    fn test_wait_at_most_returns_once_semaphore_is_set() {
        let semaphore = Arc::new(AtomicBool::new(false));
        let semaphore_clone = Arc::clone(&semaphore);
        let setter = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            semaphore_clone.store(true, Ordering::Release);
        });

        assert!(spawn_runloop_and_wait_at_most(
            &semaphore,
            Duration::from_secs(10)
        ));
        setter.join().unwrap();
    }

    #[test]
    fn test_wait_at_most_gives_up_after_timeout() {
        let semaphore = Arc::new(AtomicBool::new(false));
        let started = Instant::now();

        assert!(!spawn_runloop_and_wait_at_most(
            &semaphore,
            Duration::from_millis(200)
        ));
        // The run loop wakes up at least once a second, so it may overshoot by up to that much.
        assert!(started.elapsed() < Duration::from_secs(3));
    }

    #[test]
    fn test_stats_deserialize_listen_port_and_keepalive() {
        let stats: Stats = serde_json::from_str(
            r#"{"txBytes":1,"rxBytes":2,"lastHandshake":3,"locationId":7,
                "listenPort":51820,"persistentKeepAlive":25}"#,
        )
        .unwrap();
        assert_eq!(stats.location_id, Some(7));
        assert_eq!(stats.listen_port, Some(51820));
        assert_eq!(stats.persistent_keep_alive, Some(25));

        // VPNExtension builds without these fields still send stats.
        let stats: Stats =
            serde_json::from_str(r#"{"txBytes":1,"rxBytes":2,"lastHandshake":3,"tunnelId":4}"#)
                .unwrap();
        assert_eq!(stats.tunnel_id, Some(4));
        assert_eq!(stats.listen_port, None);
        assert_eq!(stats.persistent_keep_alive, None);
    }
}
