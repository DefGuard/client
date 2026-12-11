use std::{
    collections::HashMap,
    sync::{mpsc::channel, LazyLock, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

use block2::RcBlock;
use objc2::rc::Retained;
use objc2_foundation::{ns_string, NSArray, NSError};
use objc2_network_extension::NETunnelProviderManager;

use super::{defguard_protocol, id_from_manager, LOCATION_ID, TUNNEL_ID};
use crate::database::models::Id;

const MANAGER_LOOKUP_TIMEOUT: Duration = Duration::from_secs(5);
/// No reload on a miss this soon after a load, as each load leaks sessions.
const MIN_REFRESH_INTERVAL: Duration = Duration::from_secs(10);

/// Loaded once and reused: each `loadAllFromPreferences` leaks a session per manager, and every
/// leaked session keeps receiving VPN status changes.
pub struct ManagerCache {
    /// Keyed by `locationId` or `tunnelId` and its value.
    managers: HashMap<(&'static str, Id), Retained<NETunnelProviderManager>>,
    loaded_at: Option<Instant>,
}

// SAFETY: managers already crossed threads before, from the main-thread completion handler.
unsafe impl Send for ManagerCache {}

static MANAGER_CACHE: LazyLock<Mutex<ManagerCache>> = LazyLock::new(|| {
    Mutex::new(ManagerCache {
        managers: HashMap::new(),
        loaded_at: None,
    })
});

fn manager_key(manager: &NETunnelProviderManager) -> Option<(&'static str, Id)> {
    id_from_manager(manager, ns_string!(LOCATION_ID))
        .map(|id| (LOCATION_ID, id))
        .or_else(|| id_from_manager(manager, ns_string!(TUNNEL_ID)).map(|id| (TUNNEL_ID, id)))
}

impl ManagerCache {
    /// Loads under the lock, so concurrent first lookups load only once.
    pub fn lock() -> Result<MutexGuard<'static, Self>, String> {
        let mut cache = MANAGER_CACHE.lock().unwrap_or_else(PoisonError::into_inner);
        if cache.loaded_at.is_none() {
            let managers = Self::load_all()?;
            debug!(
                "Loaded {} tunnel provider managers from system settings",
                managers.len()
            );
            cache.managers = managers;
            cache.loaded_at = Some(Instant::now());
        }
        Ok(cache)
    }

    /// Leaks a session per manager on every call; use [`Self::lock`].
    fn load_all() -> Result<HashMap<(&'static str, Id), Retained<NETunnelProviderManager>>, String>
    {
        let (tx, rx) = channel();

        // Every path must reply, as `handler` keeps the sender alive until this function returns,
        // so a missing reply would only end with the timeout. Send errors are ignored: once the
        // receiver timed out nobody is listening, and a panic must not unwind into Objective-C.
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

                let _ = tx.send(Some(managers.to_vec()));
            },
        );
        unsafe {
            NETunnelProviderManager::loadAllFromPreferencesWithCompletionHandler(&handler);
        }

        // The completion handler runs on the main run loop, so waiting without a limit while the
        // main thread waits on us would freeze the app.
        let managers = rx
            .recv_timeout(MANAGER_LOOKUP_TIMEOUT)
            .ok()
            .flatten()
            .ok_or("failed to load tunnel provider managers from system settings")?;

        let mut keyed = HashMap::new();
        for manager in managers {
            if let Some(key) = manager_key(&manager) {
                keyed.insert(key, manager);
            } else if defguard_protocol(&manager).is_some() {
                // No lookup could find it. Others are from other VPN apps, which macOS sometimes
                // returns too.
                unsafe { manager.removeFromPreferencesWithCompletionHandler(None) };
            }
        }
        Ok(keyed)
    }

    #[must_use]
    pub fn find(&self, key: &'static str, value: Id) -> Option<Retained<NETunnelProviderManager>> {
        self.managers.get(&(key, value)).cloned()
    }

    /// On a miss, re-reads system settings, as the CLI may have created the manager.
    pub fn find_or_refresh(
        &mut self,
        key: &'static str,
        value: Id,
    ) -> Result<Option<Retained<NETunnelProviderManager>>, String> {
        if let Some(manager) = self.find(key, value) {
            return Ok(Some(manager));
        }
        if self
            .loaded_at
            .is_some_and(|loaded_at| loaded_at.elapsed() < MIN_REFRESH_INTERVAL)
        {
            return Ok(None);
        }
        // Keep cached managers, since observers watch their connections.
        for (key, manager) in Self::load_all()? {
            self.managers.entry(key).or_insert(manager);
        }
        self.loaded_at = Some(Instant::now());
        Ok(self.find(key, value))
    }

    pub fn insert(
        &mut self,
        key: &'static str,
        value: Id,
        manager: Retained<NETunnelProviderManager>,
    ) {
        self.managers.insert((key, value), manager);
    }

    pub fn forget(&mut self, key: &'static str, value: Id) {
        self.managers.remove(&(key, value));
    }

    /// Also removes from system settings. Returns `false` if not found.
    pub fn remove(&mut self, key: &'static str, value: Id) -> bool {
        let Some(manager) = self.managers.remove(&(key, value)) else {
            return false;
        };
        unsafe { manager.removeFromPreferencesWithCompletionHandler(None) };
        true
    }

    /// Removes managers missing from the database. Both ID slices must be sorted.
    pub(super) fn remove_unknown(&mut self, location_ids: &[Id], tunnel_ids: &[Id]) {
        self.managers.retain(|&(key, id), manager| {
            let ids = if key == LOCATION_ID {
                location_ids
            } else {
                tunnel_ids
            };
            let known = ids.binary_search(&id).is_ok();
            if !known {
                unsafe { manager.removeFromPreferencesWithCompletionHandler(None) };
            }
            known
        });
    }
}
