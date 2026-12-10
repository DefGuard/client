use std::{
    ptr,
    sync::{mpsc::channel, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use block2::RcBlock;
use objc2::rc::Retained;
use objc2_foundation::{NSArray, NSError, NSString};
use objc2_network_extension::NETunnelProviderManager;

use super::{id_from_manager, LOCATION_ID, TUNNEL_ID};
use crate::database::models::Id;

const MANAGER_LOOKUP_TIMEOUT: Duration = Duration::from_secs(5);

/// Loaded once and reused: each `loadAllFromPreferences` leaks a session per manager, and every
/// leaked session keeps receiving VPN status changes.
pub struct ManagerCache {
    managers: Vec<Retained<NETunnelProviderManager>>,
    loaded: bool,
}

// SAFETY: managers already crossed threads before, from the main-thread completion handler.
unsafe impl Send for ManagerCache {}

static MANAGER_CACHE: Mutex<ManagerCache> = Mutex::new(ManagerCache {
    managers: Vec::new(),
    loaded: false,
});

impl ManagerCache {
    /// Loads under the lock, so concurrent first lookups load only once.
    pub fn lock() -> Option<MutexGuard<'static, Self>> {
        let mut cache = MANAGER_CACHE.lock().unwrap_or_else(PoisonError::into_inner);
        if !cache.loaded {
            let managers = Self::load_all()?;
            debug!(
                "Loaded {} tunnel provider managers from system settings",
                managers.len()
            );
            cache.managers = managers;
            cache.loaded = true;
        }
        Some(cache)
    }

    /// Leaks a session per manager on every call; use [`Self::lock`].
    fn load_all() -> Option<Vec<Retained<NETunnelProviderManager>>> {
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
        match rx.recv_timeout(MANAGER_LOOKUP_TIMEOUT) {
            Ok(managers) => managers,
            Err(err) => {
                warn!("No tunnel provider managers loaded from system settings: {err}");
                None
            }
        }
    }

    /// Key is usually `locationId` or `tunnelId`.
    #[must_use]
    pub fn find(&self, key: &str, value: Id) -> Option<Retained<NETunnelProviderManager>> {
        let key = NSString::from_str(key);
        self.managers
            .iter()
            .find(|manager| id_from_manager(manager, &key) == Some(value))
            .cloned()
    }

    pub fn insert(&mut self, manager: Retained<NETunnelProviderManager>) {
        self.managers.push(manager);
    }

    pub fn forget(&mut self, manager: &NETunnelProviderManager) {
        self.managers.retain(|cached| !ptr::eq(&**cached, manager));
    }

    /// Removes from system settings and the cache. Returns `false` if there was no such manager.
    pub fn remove(&mut self, key: &str, value: Id) -> bool {
        let Some(manager) = self.find(key, value) else {
            return false;
        };
        unsafe { manager.removeFromPreferencesWithCompletionHandler(None) };
        self.forget(&manager);
        true
    }

    /// Remove managers of locations and tunnels that are not in the database.
    /// Both ID slices must be sorted.
    pub(super) fn remove_unknown(&mut self, location_ids: &[Id], tunnel_ids: &[Id]) {
        let location_key = NSString::from_str(LOCATION_ID);
        let tunnel_key = NSString::from_str(TUNNEL_ID);
        self.managers.retain(|manager| {
            let known = id_from_manager(manager, &location_key)
                .is_some_and(|id| location_ids.binary_search(&id).is_ok())
                || id_from_manager(manager, &tunnel_key)
                    .is_some_and(|id| tunnel_ids.binary_search(&id).is_ok());
            if !known {
                unsafe { manager.removeFromPreferencesWithCompletionHandler(None) };
            }
            known
        });
    }
}
