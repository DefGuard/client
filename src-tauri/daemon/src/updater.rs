//! Windows self-update.
//!
//! The MSI installs per-machine, so installing needs admin rights. The service runs as LocalSystem
//! and installs updates itself, so users without admin rights still get them without a UAC prompt.
//! Any local user can reach the named pipe, so the service decides on its own what to install:
//! callers can't pass a version, URL or path.

use std::{
    collections::HashMap,
    ffi::c_void,
    fs::{self, File, OpenOptions},
    io::{self, Write},
    mem::{size_of, zeroed},
    os::windows::{fs::OpenOptionsExt, io::AsRawHandle, process::CommandExt},
    path::{Path, PathBuf},
    process::{Child, Command},
    ptr::{null, null_mut},
    slice,
    sync::{
        atomic::{AtomicBool, Ordering},
        Mutex,
    },
    thread,
    time::{Duration, Instant},
};

use defguard_client_common::{
    release::parse_release_version, PROGRAM_DATA_DIR, UPDATED_ARG, UPDATE_CHECK_PRODUCT,
    UPDATE_CHECK_URL, UPDATE_WINDOW_EXE_PREFIX, VERSION,
};
use defguard_client_proto::defguard::client::v1::{
    UpdateOutcome, UpdateProgress, UpdateStage, UpdateStatus,
};
use known_folders::{get_known_folder_path, KnownFolder};
use reqwest::{Client, StatusCode};
use semver::Version;
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;
use tonic::Status;
use tracing::{debug, error, info, warn};
use windows_sys::Win32::{
    Foundation::{
        CloseHandle, GetLastError, CERT_E_REVOKED, CRYPT_E_NO_REVOCATION_CHECK,
        CRYPT_E_REVOCATION_OFFLINE, ERROR_SUCCESS, HANDLE,
    },
    Security::{
        Cryptography::{CertNameToStrW, CERT_X500_NAME_STR, X509_ASN_ENCODING},
        WinTrust::{
            WTHelperGetProvSignerFromChain, WTHelperProvDataFromStateData, WinVerifyTrust,
            WINTRUST_ACTION_GENERIC_VERIFY_V2, WINTRUST_DATA, WINTRUST_DATA_0,
            WINTRUST_DATA_REVOCATION_CHECKS, WINTRUST_FILE_INFO, WTD_CHOICE_FILE, WTD_REVOKE_NONE,
            WTD_REVOKE_WHOLECHAIN, WTD_STATEACTION_CLOSE, WTD_STATEACTION_VERIFY, WTD_UI_NONE,
        },
    },
    Storage::FileSystem::{CreateDirectoryW, FILE_SHARE_READ},
    System::{
        Environment::{CreateEnvironmentBlock, DestroyEnvironmentBlock},
        Registry::{RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD},
        RemoteDesktop::{
            WTSEnumerateProcessesW, WTSFreeMemory, WTSGetActiveConsoleSessionId, WTSQueryUserToken,
            WTS_PROCESS_INFOW,
        },
        Threading::{
            CreateProcessAsUserW, OpenProcess, QueryFullProcessImageNameW, TerminateProcess,
            WaitForSingleObject, CREATE_NEW_PROCESS_GROUP, CREATE_UNICODE_ENVIRONMENT,
            DETACHED_PROCESS, PROCESS_INFORMATION, PROCESS_NAME_WIN32,
            PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
            STARTUPINFOW,
        },
    },
};

use crate::{
    named_pipe::PipeClient,
    win_util::{owned_by_local_system, pin_dir, to_wide, SecurityDescriptor},
};

const DOWNLOAD_URL_BASE: &str = "https://github.com/DefGuard/client/releases/download";
const MAX_PACKAGE_SIZE: u64 = 512 * 1024 * 1024;
const POLICY_KEY: &str = r"SOFTWARE\Policies\Defguard";
const POLICY_DISABLE_VALUE: &str = "DisableAutoUpdate";
const UPDATES_SUBDIR: &str = "updates";
const MARKER_FILE: &str = "pending.json";
const INSTALL_LOG_FILE: &str = "install.log";
const CLIENT_EXE: &str = "defguard-client.exe";
/// Owned by SYSTEM, accessible to SYSTEM and Administrators only, nothing inherited.
const UPDATES_DIR_SDDL: &str = "O:SYG:SYD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)";
/// Gives the installer time to finish and release the package after the new service starts.
const POST_UPDATE_DELAY: Duration = Duration::from_secs(15);
/// The requesting client quits on its own once it learns the installer is next.
const REQUESTER_EXIT_TIMEOUT: Duration = Duration::from_secs(30);
const CLIENT_TERMINATE_TIMEOUT: Duration = Duration::from_secs(5);
const PROGRESS_INTERVAL: Duration = Duration::from_millis(200);

pub type ProgressSender = mpsc::Sender<Result<UpdateProgress, Status>>;

static UPDATE_IN_PROGRESS: AtomicBool = AtomicBool::new(false);
static LAST_OUTCOME: Mutex<Option<UpdateOutcome>> = Mutex::new(None);

#[derive(Debug, thiserror::Error)]
pub enum UpdateError {
    #[error("automatic updates are disabled by policy")]
    DisabledByPolicy,
    #[error("an update is already in progress")]
    InProgress,
    #[error("already running the latest version ({0})")]
    UpToDate(String),
    #[error("no installer is published for architecture {0}")]
    UnsupportedArch(&'static str),
    #[error("no {arch} installer is published for version {version}")]
    MissingAsset { version: String, arch: &'static str },
    #[error("update check failed: {0}")]
    Check(String),
    #[error("download failed: {0}")]
    Download(String),
    #[error("installer signature rejected: {0}")]
    Signature(String),
    #[error("the client cancelled the update")]
    Cancelled,
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),
}

impl From<UpdateError> for Status {
    fn from(err: UpdateError) -> Self {
        let msg = err.to_string();
        match err {
            UpdateError::DisabledByPolicy
            | UpdateError::InProgress
            | UpdateError::UpToDate(_)
            | UpdateError::UnsupportedArch(_) => Status::failed_precondition(msg),
            UpdateError::MissingAsset { .. } => Status::not_found(msg),
            UpdateError::Check(_) | UpdateError::Download(_) => Status::unavailable(msg),
            UpdateError::Signature(_) => Status::permission_denied(msg),
            UpdateError::Cancelled => Status::cancelled(msg),
            UpdateError::Io(_) => Status::internal(msg),
        }
    }
}

#[derive(Deserialize)]
struct LatestVersion {
    version: String,
}

/// Left behind for the service started by the installer, so it can report and clean up.
#[derive(Default, Serialize, Deserialize)]
struct PendingUpdate {
    version: String,
    /// Sessions whose client was closed for the installer. Older markers lack it.
    #[serde(default)]
    sessions: Vec<u32>,
}

#[must_use]
pub fn status() -> UpdateStatus {
    UpdateStatus {
        disabled_by_policy: disabled_by_policy(),
        in_progress: UPDATE_IN_PROGRESS.load(Ordering::SeqCst),
        last_outcome: last_outcome().clone(),
    }
}

fn last_outcome() -> std::sync::MutexGuard<'static, Option<UpdateOutcome>> {
    LAST_OUTCOME
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Starts downloading the latest release and reports progress through the returned channel.
///
/// Dropping the receiver before `Installing` cancels the update. After `Installing` the service
/// waits for `caller` to exit, closes the remaining clients and runs the installer.
pub fn start_update(
    caller: Option<PipeClient>,
) -> Result<mpsc::Receiver<Result<UpdateProgress, Status>>, UpdateError> {
    if disabled_by_policy() {
        return Err(UpdateError::DisabledByPolicy);
    }
    if UPDATE_IN_PROGRESS.swap(true, Ordering::SeqCst) {
        return Err(UpdateError::InProgress);
    }
    *last_outcome() = None;
    info!("Update requested by {caller:?}");

    let (tx, rx) = mpsc::channel(16);
    tokio::spawn(async move {
        tokio::select! {
            result = prepare_and_launch(InProgressGuard, caller, &tx) => {
                if let Err(err) = result {
                    error!("Update failed: {err}");
                    let _ = tx.send(Err(err.into())).await;
                }
            }
            () = tx.closed() => info!("The client cancelled the update"),
        }
    });
    Ok(rx)
}

/// Clears `UPDATE_IN_PROGRESS` on drop. The installer watcher holds it until msiexec exits.
struct InProgressGuard;

impl Drop for InProgressGuard {
    fn drop(&mut self) {
        UPDATE_IN_PROGRESS.store(false, Ordering::SeqCst);
    }
}

async fn send_progress(
    tx: &ProgressSender,
    stage: UpdateStage,
    version: &str,
    downloaded_bytes: u64,
    total_bytes: Option<u64>,
) -> Result<(), UpdateError> {
    let progress = UpdateProgress {
        stage: stage.into(),
        version: version.to_owned(),
        downloaded_bytes,
        total_bytes,
    };
    tx.send(Ok(progress))
        .await
        .map_err(|_| UpdateError::Cancelled)
}

async fn prepare_and_launch(
    guard: InProgressGuard,
    caller: Option<PipeClient>,
    tx: &ProgressSender,
) -> Result<(), UpdateError> {
    send_progress(tx, UpdateStage::Checking, "", 0, None).await?;
    let arch = msi_arch()?;
    let client = Client::builder()
        .connect_timeout(Duration::from_secs(30))
        .read_timeout(Duration::from_secs(60))
        .build()
        .map_err(|err| UpdateError::Check(err.to_string()))?;
    let latest = latest_version(&client).await?;
    let current = Version::parse(VERSION)
        .map_err(|err| UpdateError::Check(format!("invalid current version {VERSION}: {err}")))?;
    if latest <= current {
        return Err(UpdateError::UpToDate(current.to_string()));
    }
    let version = latest.to_string();
    info!("Updating from {current} to {version}");

    let dir = UpdatesDir::recreate()?;

    let msi_name = format!("Defguard_{version}_{arch}_en-US.msi");
    let url = format!("{DOWNLOAD_URL_BASE}/v{version}/{msi_name}");
    let msi_path = dir.join(&msi_name);
    let missing = UpdateError::MissingAsset {
        version: version.clone(),
        arch,
    };
    let file = download(&client, &url, &msi_path, &version, missing, tx).await?;

    send_progress(tx, UpdateStage::Verifying, &version, 0, None).await?;
    // Revocation checks block, so keep them off the async workers.
    let verify_path = msi_path.clone();
    let file = tokio::task::spawn_blocking(move || verify_publisher(file, &verify_path))
        .await
        .map_err(|err| UpdateError::Signature(err.to_string()))??;
    info!("Installer {msi_name} is signed by the same publisher as this service");

    // Nothing can be awaited past this point, the update can't be cancelled anymore.
    send_progress(tx, UpdateStage::Installing, &version, 0, None).await?;
    thread::spawn(move || install(guard, caller, dir, file, &msi_path, version));
    Ok(())
}

fn install(
    guard: InProgressGuard,
    caller: Option<PipeClient>,
    dir: UpdatesDir,
    package: File,
    msi_path: &Path,
    version: String,
) {
    if let Some(caller) = caller {
        wait_for_exit(caller.pid, REQUESTER_EXIT_TIMEOUT);
    }
    let mut sessions = close_clients();
    sessions.extend(caller.map(|caller| caller.session_id));
    sessions.sort_unstable();
    sessions.dedup();
    let pending = PendingUpdate { version, sessions };

    let started = serde_json::to_vec(&pending)
        .map_err(io::Error::other)
        .and_then(|marker| fs::write(dir.join(MARKER_FILE), marker))
        .and_then(|()| spawn_installer(&dir, msi_path));
    match started {
        Ok(child) => watch_installer(child, guard, package, dir),
        Err(err) => {
            error!("Failed to start the installer: {err}");
            let _ = fs::remove_file(dir.join(MARKER_FILE));
            drop(package);
            conclude(
                pending,
                Some(format!("The installer couldn't be started: {err}")),
                Duration::ZERO,
                dir,
            );
            drop(guard);
        }
    }
}

/// Reports the outcome of an update started by the previous service and relaunches the clients.
///
/// Called on service start. The marker only exists if this service started the installer.
pub fn finish_pending_update() {
    match UpdatesDir::open() {
        Ok(dir) => report_and_relaunch(dir, POST_UPDATE_DELAY, None),
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => warn!("Ignoring updates directory: {err}"),
    }
}

fn report_and_relaunch(dir: UpdatesDir, delay: Duration, installer_failure: Option<String>) {
    let marker = dir.join(MARKER_FILE);
    let Ok(contents) = fs::read(&marker) else {
        return;
    };
    if let Err(err) = fs::remove_file(&marker) {
        // Without this the client would be relaunched on every service start.
        error!("Failed to remove update marker {}: {err}", marker.display());
        return;
    }
    let (pending, failure) = match serde_json::from_slice::<PendingUpdate>(&contents) {
        Ok(pending) if pending.version == VERSION => (pending, None),
        Ok(pending) => {
            let failure = installer_failure.unwrap_or_else(|| {
                format!(
                    "The update to {} did not complete, Defguard {VERSION} is still installed.",
                    pending.version
                )
            });
            (pending, Some(failure))
        }
        Err(err) => {
            warn!("Ignoring unreadable update marker: {err}");
            (
                PendingUpdate::default(),
                Some("The update result is unknown.".into()),
            )
        }
    };
    conclude(pending, failure, delay, dir);
}

/// Publishes the outcome and brings back the clients that quit for the installer. The MSI's own
/// launch action can't do this: msiexec runs as SYSTEM and can't reach the users' sessions.
fn conclude(pending: PendingUpdate, failure: Option<String>, delay: Duration, dir: UpdatesDir) {
    match &failure {
        None => info!("Updated to version {VERSION}"),
        Some(failure) => warn!(
            "{failure} Installer log: {}",
            dir.join(INSTALL_LOG_FILE).display()
        ),
    }
    let failed = failure.is_some();
    *last_outcome() = Some(UpdateOutcome {
        version: pending.version.clone(),
        succeeded: !failed,
        message: failure.unwrap_or_default(),
        finished: false,
    });

    thread::spawn(move || {
        thread::sleep(delay);
        relaunch_clients(&pending.sessions, failed);
        if let Some(outcome) = last_outcome().as_mut() {
            outcome.finished = true;
        }
        dir.remove_packages();
    });
}

fn msi_arch() -> Result<&'static str, UpdateError> {
    match std::env::consts::ARCH {
        "x86_64" => Ok("x64"),
        "aarch64" => Ok("arm64"),
        other => Err(UpdateError::UnsupportedArch(other)),
    }
}

async fn latest_version(client: &Client) -> Result<Version, UpdateError> {
    let request = HashMap::from([
        ("product", UPDATE_CHECK_PRODUCT),
        ("client_version", VERSION),
        ("operating_system", std::env::consts::OS),
    ]);
    let check = |err: reqwest::Error| UpdateError::Check(err.to_string());
    let response = client
        .post(UPDATE_CHECK_URL)
        .timeout(Duration::from_secs(30))
        .json(&request)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(check)?
        .json::<LatestVersion>()
        .await
        .map_err(check)?;

    parse_release_version(&response.version).map_err(|err| UpdateError::Check(err.to_string()))
}

/// Downloads the installer and returns a read-only handle that blocks writes by others.
/// Keep it open until msiexec exits so the file can't be swapped after verification.
async fn download(
    client: &Client,
    url: &str,
    path: &Path,
    version: &str,
    missing: UpdateError,
    tx: &ProgressSender,
) -> Result<File, UpdateError> {
    debug!("Downloading installer from {url}");
    let fail = |err: reqwest::Error| UpdateError::Download(err.to_string());
    let too_large = || UpdateError::Download("installer is too large".into());
    let response = client.get(url).send().await.map_err(fail)?;
    if response.status() == StatusCode::NOT_FOUND {
        return Err(missing);
    }
    let mut response = response.error_for_status().map_err(fail)?;
    let total_bytes = response.content_length();
    if total_bytes.is_some_and(|len| len > MAX_PACKAGE_SIZE) {
        return Err(too_large());
    }
    send_progress(tx, UpdateStage::Downloading, version, 0, total_bytes).await?;

    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .share_mode(FILE_SHARE_READ)
        .open(path)?;
    let mut downloaded = 0u64;
    let mut last_report = Instant::now();
    while let Some(chunk) = response.chunk().await.map_err(fail)? {
        downloaded += chunk.len() as u64;
        if downloaded > MAX_PACKAGE_SIZE {
            return Err(too_large());
        }
        file.write_all(&chunk)?;
        if last_report.elapsed() >= PROGRESS_INTERVAL {
            last_report = Instant::now();
            send_progress(
                tx,
                UpdateStage::Downloading,
                version,
                downloaded,
                total_bytes,
            )
            .await?;
        }
    }
    send_progress(
        tx,
        UpdateStage::Downloading,
        version,
        downloaded,
        Some(downloaded),
    )
    .await?;
    debug!("Downloaded {downloaded} bytes to {}", path.display());

    // Only SYSTEM and Administrators can write here between close and reopen.
    let path = path.to_owned();
    let file = tokio::task::spawn_blocking(move || {
        file.sync_all()?;
        drop(file);
        OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(&path)
    })
    .await
    .map_err(|err| UpdateError::Download(err.to_string()))??;
    Ok(file)
}

/// Accepts the installer only if its Authenticode signer matches this service's.
///
/// Matching the subject instead of pinning a certificate keeps updates working across certificate
/// renewals. Unsigned (development) builds can't update themselves.
fn verify_publisher(file: File, path: &Path) -> Result<File, UpdateError> {
    // Only the subject is needed from our own signature, so skip its revocation round trip.
    let service_exe = std::env::current_exe()?;
    let expected = signer_subject(&service_exe, None, WTD_REVOKE_NONE)
        .map_err(|err| UpdateError::Signature(format!("this service is not signed ({err})")))?;
    let actual = signer_subject(path, Some(file.as_raw_handle()), WTD_REVOKE_WHOLECHAIN)?;
    if actual != expected {
        return Err(UpdateError::Signature(format!(
            "signed by \"{actual}\", expected \"{expected}\""
        )));
    }
    Ok(file)
}

fn trust_failure(path: &Path, status: i32) -> UpdateError {
    let reason = match status {
        CRYPT_E_REVOCATION_OFFLINE | CRYPT_E_NO_REVOCATION_CHECK => {
            "couldn't check whether its certificate was revoked, the revocation server is \
            unreachable"
                .to_owned()
        }
        CERT_E_REVOKED => "its certificate has been revoked".to_owned(),
        other => format!(
            "{} failed verification (0x{:08x})",
            path.display(),
            other as u32
        ),
    };
    UpdateError::Signature(reason)
}

fn signer_subject(
    path: &Path,
    handle: Option<HANDLE>,
    revocation: WINTRUST_DATA_REVOCATION_CHECKS,
) -> Result<String, UpdateError> {
    let wide_path = to_wide(path);
    // SAFETY: all pointers passed to WinTrust point to locals that outlive the calls, and the
    // verification state is closed before returning.
    unsafe {
        let mut file_info: WINTRUST_FILE_INFO = zeroed();
        file_info.cbStruct = size_of::<WINTRUST_FILE_INFO>() as u32;
        file_info.pcwszFilePath = wide_path.as_ptr();
        file_info.hFile = handle.unwrap_or_default();

        let mut data: WINTRUST_DATA = zeroed();
        data.cbStruct = size_of::<WINTRUST_DATA>() as u32;
        data.dwUIChoice = WTD_UI_NONE;
        data.fdwRevocationChecks = revocation;
        data.dwUnionChoice = WTD_CHOICE_FILE;
        data.Anonymous = WINTRUST_DATA_0 {
            pFile: &mut file_info,
        };
        data.dwStateAction = WTD_STATEACTION_VERIFY;

        let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
        let status = WinVerifyTrust(null_mut(), &mut action, (&raw mut data).cast::<c_void>());
        let result = if status == 0 {
            subject_from_state(data.hWVTStateData)
        } else {
            Err(trust_failure(path, status))
        };

        data.dwStateAction = WTD_STATEACTION_CLOSE;
        WinVerifyTrust(null_mut(), &mut action, (&raw mut data).cast::<c_void>());
        result
    }
}

/// # Safety
/// `state` must come from a successful `WinVerifyTrust` call that hasn't been closed yet.
unsafe fn subject_from_state(state: HANDLE) -> Result<String, UpdateError> {
    let missing = || UpdateError::Signature("signer certificate not found".into());
    let provider = WTHelperProvDataFromStateData(state);
    if provider.is_null() {
        return Err(missing());
    }
    let signer = WTHelperGetProvSignerFromChain(provider, 0, 0, 0);
    if signer.is_null() || (*signer).csCertChain == 0 || (*signer).pasCertChain.is_null() {
        return Err(missing());
    }
    let cert = (*(*signer).pasCertChain).pCert;
    if cert.is_null() || (*cert).pCertInfo.is_null() {
        return Err(missing());
    }
    let subject = &raw const (*(*cert).pCertInfo).Subject;
    let len = CertNameToStrW(
        X509_ASN_ENCODING,
        subject,
        CERT_X500_NAME_STR,
        null_mut(),
        0,
    );
    if len <= 1 {
        return Err(missing());
    }
    let mut buf = vec![0u16; len as usize];
    CertNameToStrW(
        X509_ASN_ENCODING,
        subject,
        CERT_X500_NAME_STR,
        buf.as_mut_ptr(),
        len,
    );
    Ok(String::from_utf16_lossy(&buf[..len as usize - 1]))
}

fn spawn_installer(dir: &UpdatesDir, msi_path: &Path) -> io::Result<Child> {
    let log_path = dir.join(INSTALL_LOG_FILE);
    let system = get_known_folder_path(KnownFolder::System)
        .ok_or_else(|| io::Error::other("System32 folder not found"))?;
    info!(
        "Starting installer {}, log: {}",
        msi_path.display(),
        log_path.display()
    );
    // Detached so it keeps running after the installer stops this service.
    Command::new(system.join("msiexec.exe"))
        .arg("/i")
        .arg(msi_path)
        .args(["/qn", "/norestart", "/l*v"])
        .arg(&log_path)
        .creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP)
        .spawn()
}

/// Only reports if the installer exits before it stops this service, which means it failed.
fn watch_installer(mut child: Child, guard: InProgressGuard, package: File, dir: UpdatesDir) {
    thread::spawn(move || {
        let failure = match child.wait() {
            Ok(status) => {
                warn!("Installer exited with {status} while the service was still running");
                match status.code() {
                    Some(code) => format!("The installer failed with exit code {code}."),
                    None => "The installer failed.".to_owned(),
                }
            }
            Err(err) => {
                error!("Failed to wait for the installer: {err}");
                format!("The installer's result is unknown: {err}")
            }
        };
        drop(package);
        report_and_relaunch(dir, Duration::ZERO, Some(failure));
        drop(guard);
    });
}

fn disabled_by_policy() -> bool {
    let key = to_wide(POLICY_KEY);
    let value = to_wide(POLICY_DISABLE_VALUE);
    let mut data = 0u32;
    let mut size = size_of::<u32>() as u32;
    // SAFETY: `data` and `size` describe a valid u32 buffer.
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            key.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_DWORD,
            null_mut(),
            (&raw mut data).cast::<c_void>(),
            &mut size,
        )
    };
    status == ERROR_SUCCESS && data != 0
}

/// Pinned without following links or delete sharing, since users can write to ProgramData.
struct UpdatesDir {
    path: PathBuf,
    _parent: File,
    _dir: File,
}

impl UpdatesDir {
    fn parent_path() -> io::Result<PathBuf> {
        get_known_folder_path(KnownFolder::ProgramData)
            .map(|path| path.join(PROGRAM_DATA_DIR))
            .ok_or_else(|| io::Error::other("ProgramData folder not found"))
    }

    fn pin(parent: File, path: PathBuf) -> io::Result<Self> {
        let dir = pin_dir(&path)?;
        // Only SYSTEM (or an admin) can create a directory owned by SYSTEM.
        if !owned_by_local_system(&dir)? {
            return Err(io::Error::other(format!(
                "{} is not owned by SYSTEM",
                path.display()
            )));
        }
        Ok(Self {
            path,
            _parent: parent,
            _dir: dir,
        })
    }

    fn open() -> io::Result<Self> {
        let parent = Self::parent_path()?;
        Self::pin(pin_dir(&parent)?, parent.join(UPDATES_SUBDIR))
    }

    /// Starts from an empty directory, created with its restrictive ACL in one step.
    fn recreate() -> io::Result<Self> {
        let parent_path = Self::parent_path()?;
        fs::create_dir_all(&parent_path)?;
        let parent = pin_dir(&parent_path)?;
        let path = parent_path.join(UPDATES_SUBDIR);
        // An existing directory can't be trusted. This removes a link itself, not its target.
        match fs::remove_dir_all(&path) {
            Err(err) if err.kind() != io::ErrorKind::NotFound => return Err(err),
            _ => {}
        }

        let descriptor = SecurityDescriptor::from_sddl(UPDATES_DIR_SDDL)?;
        let attributes = descriptor.attributes();
        let wide_path = to_wide(&path);
        // SAFETY: both pointers are valid for the duration of the call.
        // Fails if someone recreated the directory in the meantime.
        if unsafe { CreateDirectoryW(wide_path.as_ptr(), &attributes) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Self::pin(parent, path)
    }

    fn join(&self, name: impl AsRef<Path>) -> PathBuf {
        self.path.join(name)
    }

    /// Removes downloaded packages but keeps the installer log for troubleshooting.
    fn remove_packages(&self) {
        let Ok(entries) = fs::read_dir(&self.path) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("msi"))
            {
                if let Err(err) = fs::remove_file(&path) {
                    warn!("Failed to remove installer {}: {err}", path.display());
                }
            }
        }
    }
}

fn client_exe() -> io::Result<PathBuf> {
    std::env::current_exe().map(|path| path.with_file_name(CLIENT_EXE))
}

fn wait_for_exit(pid: u32, timeout: Duration) {
    // SAFETY: the handle is checked and closed before returning.
    unsafe {
        let process = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        if process.is_null() {
            return;
        }
        let millis = u32::try_from(timeout.as_millis()).unwrap_or(u32::MAX);
        if WaitForSingleObject(process, millis) != 0 {
            warn!("Client process {pid} didn't exit within {timeout:?}");
        }
        CloseHandle(process);
    }
}

/// Closes every installed client still running, so the installer can replace it, and returns
/// their sessions to relaunch it there afterwards.
fn close_clients() -> Vec<u32> {
    let Ok(expected) = client_exe() else {
        return Vec::new();
    };
    let mut sessions = Vec::new();
    for (pid, session) in client_processes() {
        // SAFETY: the handle is checked and closed before leaving the iteration.
        unsafe {
            let process = OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE | PROCESS_SYNCHRONIZE,
                0,
                pid,
            );
            if process.is_null() {
                continue;
            }
            if process_image(process).is_some_and(|image| same_path(&image, &expected)) {
                info!("Closing the client running in session {session} (pid {pid})");
                if TerminateProcess(process, 1) == 0 {
                    warn!(
                        "Failed to close the client process {pid} (error {})",
                        GetLastError()
                    );
                } else {
                    let millis = CLIENT_TERMINATE_TIMEOUT.as_millis() as u32;
                    WaitForSingleObject(process, millis);
                    sessions.push(session);
                }
            }
            CloseHandle(process);
        }
    }
    sessions
}

/// Processes named like the client, with their session.
fn client_processes() -> Vec<(u32, u32)> {
    processes_matching(|name| name.eq_ignore_ascii_case(CLIENT_EXE))
}

fn is_update_window(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    name.starts_with(UPDATE_WINDOW_EXE_PREFIX) && name.ends_with(".exe")
}

/// Sessions with an update window open, which offers the user the client's relaunch itself.
fn update_window_sessions() -> Vec<u32> {
    processes_matching(is_update_window)
        .into_iter()
        .map(|(_, session)| session)
        .collect()
}

fn processes_matching(matches: impl Fn(&str) -> bool) -> Vec<(u32, u32)> {
    let mut found = Vec::new();
    let mut info: *mut WTS_PROCESS_INFOW = null_mut();
    let mut count = 0u32;
    // SAFETY: on success the API allocates `count` entries at `info`, freed with WTSFreeMemory.
    unsafe {
        if WTSEnumerateProcessesW(null_mut(), 0, 1, &mut info, &mut count) == 0 {
            warn!("Failed to list processes (error {})", GetLastError());
            return found;
        }
        for process in slice::from_raw_parts(info, count as usize) {
            if process.pProcessName.is_null() {
                continue;
            }
            let len = (0..)
                .take_while(|&i| *process.pProcessName.add(i) != 0)
                .count();
            let name = String::from_utf16_lossy(slice::from_raw_parts(process.pProcessName, len));
            if matches(&name) {
                found.push((process.ProcessId, process.SessionId));
            }
        }
        WTSFreeMemory(info.cast());
    }
    found
}

/// # Safety
/// `process` must be a valid handle with query access.
unsafe fn process_image(process: HANDLE) -> Option<PathBuf> {
    let mut buf = vec![0u16; 1024];
    let mut len = buf.len() as u32;
    if QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut len) == 0 {
        return None;
    }
    Some(PathBuf::from(String::from_utf16_lossy(
        &buf[..len as usize],
    )))
}

fn same_path(a: &Path, b: &Path) -> bool {
    a.as_os_str()
        .to_string_lossy()
        .eq_ignore_ascii_case(&b.as_os_str().to_string_lossy())
}

/// The sessions to relaunch the client in: those it was closed in, or the console's.
fn relaunch_targets(sessions: &[u32], console: Option<u32>) -> Vec<u32> {
    if sessions.is_empty() {
        console.into_iter().collect()
    } else {
        sessions.to_vec()
    }
}

/// After a failure the update window's restart button brings the client back, so the user
/// decides when. Sessions without a window still get it, the window may have died.
fn sessions_to_relaunch(targets: Vec<u32>, window_sessions: &[u32], failed: bool) -> Vec<u32> {
    if !failed {
        return targets;
    }
    targets
        .into_iter()
        .filter(|session| {
            let has_window = window_sessions.contains(session);
            if has_window {
                info!("Update window open in session {session}, leaving the relaunch to it");
            }
            !has_window
        })
        .collect()
}

fn relaunch_clients(sessions: &[u32], failed: bool) {
    // SAFETY: no arguments, returns a session id or u32::MAX.
    let console = unsafe { WTSGetActiveConsoleSessionId() };
    let console = (console != u32::MAX).then_some(console);
    let targets = relaunch_targets(sessions, console);
    if targets.is_empty() {
        info!("No active console session, not relaunching the client");
        return;
    }
    let window_sessions = if failed {
        update_window_sessions()
    } else {
        Vec::new()
    };
    for session in sessions_to_relaunch(targets, &window_sessions, failed) {
        relaunch_client(session);
    }
}

/// Starts the client in a user's session, since the service runs in session 0.
fn relaunch_client(session: u32) {
    let exe = match client_exe() {
        Ok(path) => path,
        Err(err) => {
            warn!("Not relaunching the client: {err}");
            return;
        }
    };
    let Some(workdir) = exe.parent() else {
        return;
    };
    let application = to_wide(&exe);
    // CreateProcessAsUserW may write to the command line buffer.
    let mut command_line = to_wide(format!("\"{}\" {UPDATED_ARG}", exe.display()));
    let mut desktop = to_wide(r"winsta0\default");
    let workdir = to_wide(workdir);

    // SAFETY: handles and the environment block are released on every path, and all strings are
    // NUL-terminated buffers that outlive the calls.
    unsafe {
        let mut token: HANDLE = null_mut();
        if WTSQueryUserToken(session, &mut token) == 0 {
            info!(
                "No user logged on to session {session}, not relaunching the client (error {})",
                GetLastError()
            );
            return;
        }
        // Stays null on failure, which makes the process inherit this service's environment.
        let mut environment: *mut c_void = null_mut();
        CreateEnvironmentBlock(&mut environment, token, 0);

        let mut startup: STARTUPINFOW = zeroed();
        startup.cb = size_of::<STARTUPINFOW>() as u32;
        startup.lpDesktop = desktop.as_mut_ptr();
        let mut process: PROCESS_INFORMATION = zeroed();

        let created = CreateProcessAsUserW(
            token,
            application.as_ptr(),
            command_line.as_mut_ptr(),
            null(),
            null(),
            0,
            CREATE_UNICODE_ENVIRONMENT,
            environment,
            workdir.as_ptr(),
            &startup,
            &mut process,
        );
        if created == 0 {
            warn!(
                "Failed to relaunch the client in session {session} (error {})",
                GetLastError()
            );
        } else {
            info!("Relaunched the client in session {session}");
            CloseHandle(process.hProcess);
            CloseHandle(process.hThread);
        }
        if !environment.is_null() {
            DestroyEnvironmentBlock(environment);
        }
        CloseHandle(token);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_markers_without_sessions() {
        let pending: PendingUpdate = serde_json::from_str(r#"{"version":"2.4.0"}"#).unwrap();
        assert_eq!(pending.version, "2.4.0");
        assert!(pending.sessions.is_empty());
    }

    #[test]
    fn round_trips_markers_with_sessions() {
        let marker = serde_json::to_vec(&PendingUpdate {
            version: "2.4.0".into(),
            sessions: vec![1, 3],
        })
        .unwrap();
        let pending: PendingUpdate = serde_json::from_slice(&marker).unwrap();
        assert_eq!(pending.sessions, [1, 3]);
    }

    #[test]
    fn relaunches_in_the_console_session_without_recorded_sessions() {
        assert_eq!(relaunch_targets(&[], Some(1)), [1]);
        assert!(relaunch_targets(&[], None).is_empty());
        assert_eq!(relaunch_targets(&[2, 3], Some(1)), [2, 3]);
    }

    #[test]
    fn leaves_the_relaunch_to_update_windows_only_after_a_failure() {
        assert_eq!(sessions_to_relaunch(vec![1, 2], &[1], false), [1, 2]);
        assert_eq!(sessions_to_relaunch(vec![1, 2], &[1], true), [2]);
        assert_eq!(sessions_to_relaunch(vec![1, 2], &[], true), [1, 2]);
    }

    #[test]
    fn recognises_update_window_copies() {
        assert!(is_update_window("defguard-update-window-1234.exe"));
        assert!(is_update_window("Defguard-Update-Window-1234.EXE"));
        assert!(!is_update_window("defguard-client.exe"));
        assert!(!is_update_window("defguard-update-window-1234.log"));
    }

    #[test]
    fn compares_paths_case_insensitively() {
        assert!(same_path(
            Path::new(r"C:\Program Files\Defguard\defguard-client.exe"),
            Path::new(r"c:\program files\defguard\DEFGUARD-CLIENT.EXE"),
        ));
        assert!(!same_path(
            Path::new(r"C:\Temp\defguard-client.exe"),
            Path::new(r"C:\Program Files\Defguard\defguard-client.exe"),
        ));
    }
}
