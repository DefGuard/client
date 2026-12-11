use std::{
    os::windows::io::{AsRawHandle, RawHandle},
    pin::Pin,
    task::{Context, Poll},
};

use async_stream::stream;
use futures_core::stream::Stream;
use tokio::{
    io::{self, AsyncRead, AsyncWrite},
    net::windows::named_pipe::NamedPipeServer,
};
use tonic::transport::server::Connected;
use tracing::{debug, error, info};
use windows_sys::Win32::{
    Foundation::{HANDLE, INVALID_HANDLE_VALUE},
    Storage::FileSystem::{FILE_FLAG_OVERLAPPED, PIPE_ACCESS_DUPLEX},
    System::Pipes::{
        CreateNamedPipeW, GetNamedPipeClientProcessId, GetNamedPipeClientSessionId, PIPE_TYPE_BYTE,
        PIPE_UNLIMITED_INSTANCES,
    },
};

use crate::win_util::{to_wide, SecurityDescriptor};

// Named-pipe name used for IPC between defguard client and windows service.
pub(super) static PIPE_NAME: &str = r"\\.\pipe\defguard_daemon";

/// SDDL defining named pipe ACL:
/// - `SY` (LocalSystem) - full control
/// - `BA` (Administrators) - full control
/// - `BU` (Built-in Users) - read/write
static SDDL: &str = "D:(A;;GA;;;SY)(A;;GA;;;BA)(A;;GRGW;;;BU)";

/// Tonic-compatible wrapper around a Windows named pipe server handle.
pub(crate) struct TonicNamedPipeServer {
    inner: NamedPipeServer,
}

impl TonicNamedPipeServer {
    pub fn new(inner: NamedPipeServer) -> Self {
        Self { inner }
    }
}

/// The process on the other end of a pipe connection, available in request extensions.
#[derive(Clone, Copy, Debug)]
pub struct PipeClient {
    pub pid: u32,
    pub session_id: u32,
}

impl Connected for TonicNamedPipeServer {
    type ConnectInfo = Option<PipeClient>;

    fn connect_info(&self) -> Self::ConnectInfo {
        let handle = self.inner.as_raw_handle();
        let mut pid = 0;
        let mut session_id = 0;
        // SAFETY: the handle belongs to a connected pipe instance owned by `self`.
        let known = unsafe {
            GetNamedPipeClientProcessId(handle, &mut pid) != 0
                && GetNamedPipeClientSessionId(handle, &mut session_id) != 0
        };
        known.then_some(PipeClient { pid, session_id })
    }
}

impl AsyncRead for TonicNamedPipeServer {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl AsyncWrite for TonicNamedPipeServer {
    /// Delegate async write to the underlying pipe.
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<Result<usize, std::io::Error>> {
        Pin::new(&mut self.inner).poll_write(cx, buf)
    }

    /// Delegate flush to the underlying pipe.
    fn poll_flush(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Result<(), std::io::Error>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    /// Delegate shutdown to the underlying pipe.
    fn poll_shutdown(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Result<(), std::io::Error>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

/// Create a secure Windows named pipe handle with appropriate ACL.
/// Uses `FILE_FLAG_OVERLAPPED` for Tokio compatibility and sets
/// `nMaxInstances = PIPE_UNLIMITED_INSTANCES` (255).
fn create_secure_pipe() -> Result<HANDLE, std::io::Error> {
    debug!("Creating secure named pipe {PIPE_NAME}");

    let descriptor = SecurityDescriptor::from_sddl(SDDL).inspect_err(|_| {
        error!("Error calling ConvertStringSecurityDescriptorToSecurityDescriptorW");
    })?;
    let attributes = descriptor.attributes();
    let name_wide = to_wide(PIPE_NAME);

    let handle = unsafe {
        CreateNamedPipeW(
            name_wide.as_ptr(),
            PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED,
            PIPE_TYPE_BYTE,
            PIPE_UNLIMITED_INSTANCES,
            65536,
            65536,
            0,
            &raw const attributes,
        )
    };

    if handle == INVALID_HANDLE_VALUE || handle.is_null() {
        error!("CreateNamedPipeW returned invalid handle: {handle:?}");
        return Err(std::io::Error::last_os_error());
    }

    info!("Created secure named pipe {PIPE_NAME}");
    Ok(handle)
}

/// Wrap a raw pipe `HANDLE` into a Tokio `NamedPipeServer`.
fn create_tokio_secure_pipe() -> Result<NamedPipeServer, std::io::Error> {
    debug!("Creating tokio secure pipe");
    let raw = create_secure_pipe()?;
    let pipe = unsafe { NamedPipeServer::from_raw_handle(raw as RawHandle)? };

    info!("Created tokio secure pipe");
    Ok(pipe)
}

/// Produce a `Stream` of connected pipe servers for `tonic::transport::Server::serve_with_incoming`.
///
/// Each loop:
/// 1. Creates a fresh listening instance.
/// 2. Awaits a client connection (`connect().await`).
/// 3. Yields the connected `TonicNamedPipeServer`.
pub(crate) fn get_named_pipe_server_stream() -> impl Stream<Item = io::Result<TonicNamedPipeServer>>
{
    debug!("Creating named pipe server stream");
    let stream = stream! {
        let mut server;
        loop {
            server = create_tokio_secure_pipe()?;
            server.connect().await?;
            yield Ok(TonicNamedPipeServer::new(server));
        }
    };
    info!("Created named pipe server stream");
    stream
}
