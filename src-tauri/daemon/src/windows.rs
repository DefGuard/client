use std::{
    ffi::OsString,
    result::Result,
    sync::{mpsc, Arc, RwLock},
    time::Duration,
};

use clap::Parser;
use defguard_client_service_locations::{
    reconciler::{run_reconciler, ReconcileSignal},
    windows::{watch_for_login_logoff, watch_for_network_change},
    ServiceLocationError, ServiceLocationManager,
};
use tokio::runtime::Runtime;
use tracing::{debug, error, info, warn};
use windows_service::{
    define_windows_service,
    service::{
        PowerEventParam, ServiceControl, ServiceControlAccept, ServiceExitCode, ServiceState,
        ServiceStatus, ServiceType,
    },
    service_control_handler::{register, ServiceControlHandlerResult},
    service_dispatcher,
};

use crate::{
    config::Config,
    daemon::{run_server, DaemonError, SERVICE_LOCATION_RECONCILE_INTERVAL},
    utils::logging_setup,
};

static SERVICE_NAME: &str = "DefguardService";
const SERVICE_TYPE: ServiceType = ServiceType::OWN_PROCESS;
/// How long a stop waits for interfaces to be torn down. Each can take a few seconds, as its DNS
/// records are deleted first. Whatever is left is cleaned up when the service starts again.
const TEARDOWN_TIMEOUT: Duration = Duration::from_secs(20);

/// Why the service stops.
enum Exit {
    /// Asked to stop.
    Stop,
    /// A task the service can't run without has ended.
    Failed,
}

/// A status to report to the service control manager.
fn status(
    current_state: ServiceState,
    controls_accepted: ServiceControlAccept,
    checkpoint: u32,
    wait_hint: Duration,
) -> ServiceStatus {
    ServiceStatus {
        service_type: SERVICE_TYPE,
        current_state,
        controls_accepted,
        exit_code: ServiceExitCode::Win32(0),
        checkpoint,
        wait_hint,
        process_id: None,
    }
}

pub fn run() -> Result<(), windows_service::Error> {
    // Register generated `ffi_service_main` with the system and start the service, blocking
    // this thread until the service is stopped.
    service_dispatcher::start(SERVICE_NAME, ffi_service_main)
}

define_windows_service!(ffi_service_main, service_main);

pub fn service_main(_arguments: Vec<OsString>) {
    if let Err(err) = run_service() {
        error!("Error while running the service. {err}");
        panic!("{err}");
    }
}

fn run_service() -> Result<(), DaemonError> {
    // Create a channel to be able to wait for a stop event from the service worker.
    let (shutdown_tx, shutdown_rx) = mpsc::channel::<Exit>();
    let shutdown_tx_server = shutdown_tx.clone();
    let shutdown_tx_reconciler = shutdown_tx.clone();

    // One signal, shared by everything that can notice wake/suspend etc. events.
    let wake_reconciler = ReconcileSignal::default();
    let wake_on_power_event = wake_reconciler.clone();

    // Define system service event handler that will be receiving service events.
    let event_handler = move |control_event| -> ServiceControlHandlerResult {
        match control_event {
            // Notifies a service to report its current status information to the service
            // control manager. Always return NoError even if not implemented.
            ServiceControl::Interrogate => ServiceControlHandlerResult::NoError,

            // Pre-shutdown arrives before the OS stops services, with time to tear interfaces down.
            // Shutdown isn't accepted, but handled the same in case it is ever delivered.
            ServiceControl::Stop | ServiceControl::Preshutdown | ServiceControl::Shutdown => {
                let _ = shutdown_tx.send(Exit::Stop);
                ServiceControlHandlerResult::NoError
            }

            // Resuming from sleep leaves tunnels that were established before the suspend looking
            // alive but no longer passing traffic, so wake the reconciler rather than waiting up
            // to a full tick.
            ServiceControl::PowerEvent(param) => {
                debug!("Received power event: {param:?}");
                if matches!(
                    param,
                    PowerEventParam::ResumeAutomatic | PowerEventParam::ResumeSuspend
                ) {
                    info!("Resumed from sleep, waking the service location reconciler");
                    wake_on_power_event.notify_one();
                }
                ServiceControlHandlerResult::NoError
            }

            _ => ServiceControlHandlerResult::NotImplemented,
        }
    };

    // Register system service event handler.
    // The returned status handle should be used to report service status changes to the system.
    let status_handle = register(SERVICE_NAME, event_handler)?;

    let rt = Runtime::new();

    if let Ok(runtime) = rt {
        status_handle.set_service_status(status(
            ServiceState::Running,
            ServiceControlAccept::STOP
                | ServiceControlAccept::PRESHUTDOWN
                | ServiceControlAccept::POWER_EVENT,
            0,
            Duration::default(),
        ))?;

        let config: Config = Config::parse();
        let _guard = logging_setup(&config.log_dir, &config.log_level, config.log_max_files)?;

        crate::updater::finish_pending_update();

        // Leftover rules from a crash or reboot can make the endpoint unresolvable.
        if let Err(err) = defguard_wireguard_rs::remove_orphaned_dns_rules() {
            warn!("Failed to remove DNS rules left behind by previous connections: {err}");
        }

        let default_panic = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            default_panic(info);
            std::process::exit(1);
        }));

        let service_location_manager = match ServiceLocationManager::init() {
            Ok(api) => {
                info!("Service locations storage initialized successfully");
                Ok(api)
            }
            Err(err) => {
                error!(
                    "Failed to initialize service locations storage: {err}. Shutting down service \
                    location thread"
                );
                Err(ServiceLocationError::InitError(err.to_string()))
            }
        }?;

        let service_location_manager = Arc::new(RwLock::new(service_location_manager));

        // Spawn network change monitoring on a dedicated OS thread so the blocking
        // NotifyAddrChange syscall does not stall Tokio's async worker threads.
        // Register it first so no network event can be missed before the watcher is listening;
        // the retry loop below is the backstop for any event that slips through the startup window.
        let wake = wake_reconciler.clone();
        std::thread::Builder::new()
            .name("network-change-monitor".to_string())
            .spawn(move || {
                info!("Starting network change monitoring");
                watch_for_network_change(wake);
                error!("Network change monitoring ended unexpectedly.");
            })
            .expect("Failed to spawn network change monitor thread");

        // Spawn the reconciler. Each pass leaves already-correct locations alone, so waking it is
        // always safe. Its tick covers startup before the network is ready - typically DNS not yet
        // resolving - and backstops any event the watchers miss.
        let reconciler_handle = runtime.spawn(run_reconciler(
            service_location_manager.clone(),
            wake_reconciler.clone(),
            SERVICE_LOCATION_RECONCILE_INTERVAL,
        ));
        // Stopped before tearing down, so it can't bring service locations back up meanwhile.
        let reconciler_abort = reconciler_handle.abort_handle();
        runtime.spawn(async move {
            match reconciler_handle.await {
                Ok(()) => error!("Service location reconciler ended unexpectedly"),
                Err(err) if err.is_cancelled() => {
                    debug!("Service location reconciler stopped");
                    return;
                }
                Err(err) => error!("Service location reconciler task failed: {err}"),
            }
            let _ = shutdown_tx_reconciler.send(Exit::Failed);
        });

        // Spawn login/logoff monitoring on a dedicated OS thread so the blocking
        // WTSWaitSystemEvent syscall does not stall Tokio's async worker threads.
        let wake = wake_reconciler.clone();
        std::thread::Builder::new()
            .name("login-logoff-monitor".to_string())
            .spawn(move || {
                info!("Starting login/logoff event monitoring");
                watch_for_login_logoff(&wake);
            })
            .expect("Failed to spawn login/logoff monitor thread");

        // Spawn the main gRPC server task
        let service_location_manager_clone = service_location_manager.clone();
        let (server_shutdown_tx, server_shutdown_rx) = tokio::sync::oneshot::channel();
        let server_handle = runtime.spawn(async move {
            let result =
                run_server(config, service_location_manager_clone, server_shutdown_rx).await;

            let exit = match result {
                Err(err) => {
                    error!("Server task ended with error: {err:?}");
                    Exit::Failed
                }
                Ok(()) => {
                    warn!("Server task ended without an error.");
                    Exit::Stop
                }
            };

            let _ = shutdown_tx_server.send(exit);
        });

        // Blocks until a stop is requested or something fails; a closed channel means stop.
        let failed = matches!(shutdown_rx.recv(), Ok(Exit::Failed));

        // Tear the interfaces down before reporting the service stopped: the OS may power off
        // right after, and DNS rules left behind break name resolution until the next start.
        status_handle.set_service_status(status(
            ServiceState::StopPending,
            ServiceControlAccept::empty(),
            1,
            TEARDOWN_TIMEOUT,
        ))?;
        reconciler_abort.abort();
        let _ = server_shutdown_tx.send(());
        // the timeout must be created inside the runtime, its timer panics outside of it
        if runtime
            .block_on(async { tokio::time::timeout(TEARDOWN_TIMEOUT, server_handle).await })
            .is_err()
        {
            error!(
                "Interfaces weren't torn down within {TEARDOWN_TIMEOUT:?}, stopping anyway. Their \
                DNS rules are removed when the service starts again."
            );
        }

        if failed {
            panic!("Server has stopped working.")
        }

        status_handle.set_service_status(status(
            ServiceState::Stopped,
            ServiceControlAccept::empty(),
            0,
            Duration::default(),
        ))?;
    }

    Ok(())
}
