#[cfg(any(all(feature = "windows-service", target_os = "windows"), test))]
pub mod acl;
mod core;
#[cfg(any(all(feature = "windows-service", target_os = "windows"), test))]
pub mod firewall;
pub mod hub;
#[cfg(any(all(feature = "windows-service", target_os = "windows"), test))]
pub mod install_copy;
#[cfg(target_os = "linux")]
pub mod linux;
mod logs;
#[cfg(any(all(feature = "windows-service", target_os = "windows"), test))]
pub mod owner;
#[cfg(all(feature = "windows-service", target_os = "windows"))]
pub mod peer;
mod protocol;
#[cfg(all(feature = "windows-service", target_os = "windows"))]
pub mod windows;
