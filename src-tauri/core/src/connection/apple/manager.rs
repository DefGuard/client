use std::{
    ptr,
    sync::{mpsc::channel, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

use block2::RcBlock;
use objc2::rc::Retained;
use objc2_foundation::{NSArray, NSError, NSString};
use objc2_network_extension::NETunnelProviderManager;

use super::{id_from_manager, LOCATION_ID, TUNNEL_ID};
use crate::database::models::Id;

const MANAGER_LOOKUP_TIMEOUT: Duration = Duration::from_secs(5);
/// No reload on a miss this soon after a load, as each load leaks sessions.
const MIN_REFRESH_INTERVAL: Duration = Duration::from_secs(10);

/// Loaded once and reused: each `loadAllFromPreferences` leaks a session per manager, and every
/// leaked session keeps receiving VPN status changes.
pub struct ManagerCache {
    managers: Vec<Retained<NETunnelProviderManager>>,
    loaded_at: Option<Instant>,
}

// SAFETY: managers already crossed threads before, from the main-thread completion handler.
unsafe impl Send for ManagerCache {}

static MANAGER_CACHE: Mutex<ManagerCache> = Mutex::new(ManagerCache {
    managers: Vec::new(),
    loaded_at: None,
});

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
    fn load_all() -> Result<Vec<Retained<NETunnelProviderManager>>, String> {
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
        rx.recv_timeout(MANAGER_LOOKUP_TIMEOUT)
            .ok()
            .flatten()
            .ok_or_else(|| "failed to load tunnel provider managers from system settings".into())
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

    /// On a miss, re-reads system settings, as the CLI may have created the manager.
    pub fn find_or_refresh(
        &mut self,
        key: &str,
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
        self.refresh()?;
        Ok(self.find(key, value))
    }

    /// Keeps cached managers, since observers watch their connections.
    fn refresh(&mut self) -> Result<(), String> {
        let location_key = NSString::from_str(LOCATION_ID);
        let tunnel_key = NSString::from_str(TUNNEL_ID);
        for manager in Self::load_all()? {
            let cached = id_from_manager(&manager, &location_key)
                .is_some_and(|id| self.find(LOCATION_ID, id).is_some())
                || id_from_manager(&manager, &tunnel_key)
                    .is_some_and(|id| self.find(TUNNEL_ID, id).is_some());
            if !cached {
                self.managers.push(manager);
            }
        }
        self.loaded_at = Some(Instant::now());
        Ok(())
    }

    pub fn insert(&mut self, manager: Retained<NETunnelProviderManager>) {
        self.managers.push(manager);
    }

    pub fn forget(&mut self, manager: &NETunnelProviderManager) {
        self.managers.retain(|cached| !ptr::eq(&**cached, manager));
    }

    /// Also removes from system settings. Returns `false` if not found.
    pub fn remove(&mut self, key: &str, value: Id) -> bool {
        let Some(manager) = self.find(key, value) else {
            return false;
        };
        unsafe { manager.removeFromPreferencesWithCompletionHandler(None) };
        self.forget(&manager);
        true
    }

    /// Removes managers missing from the database. Both ID slices must be sorted.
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
