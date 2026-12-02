pub mod config;
pub mod daemon;
mod device_identity;
pub mod error;
pub mod utils;

#[cfg(any(windows, target_os = "linux"))]
mod ipv6_block;
#[cfg(windows)]
pub mod named_pipe;
#[cfg(windows)]
pub mod updater;
#[cfg(windows)]
mod win_util;
#[cfg(windows)]
pub mod windows;

pub use defguard_client_common::{check_version_flag, version_string, VERSION};
pub use error::Error;
