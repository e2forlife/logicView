//! Platform backends for passive sniff, virtual-port/bridge, and injector modes.

mod bridge;
mod injector;
mod linux;
mod windows;

pub use bridge::PortBridge;
pub use injector::InjectorBackend;
pub use linux::LinuxBackend;
pub use windows::{com_sort_key, describe_com_port, WindowsBackend};

use crate::{BackendCapabilities, SerialError, SerialEvent};
use serde::{Deserialize, Serialize};

/// How the monitor attaches to host serial traffic.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum MonitorMode {
    /// Observe without opening the real port exclusively.
    #[default]
    Passive,
    /// Explicit virtual/PTY forwarder. The other app must open the virtual side.
    /// This is **not** passive sniff; the UI must label it clearly.
    VirtualPort,
    /// In-process injector for tests and demos (no hardware or driver).
    Injector,
}

impl MonitorMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Passive => "passive",
            Self::VirtualPort => "virtual_port",
            Self::Injector => "injector",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "passive" | "sniff" => Some(Self::Passive),
            "virtual_port" | "virtual" | "pty" => Some(Self::VirtualPort),
            "injector" | "demo" | "inject" => Some(Self::Injector),
            _ => None,
        }
    }
}

/// A discoverable host serial endpoint.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SerialPortInfo {
    pub id: String,
    pub name: String,
    /// True when another process appears to own the port (best-effort).
    pub busy: bool,
    pub note: String,
}

/// Backend contract shared by injector, Linux, and Windows implementations.
pub trait SerialBackend: Send {
    fn name(&self) -> &'static str;
    fn capabilities(&self) -> BackendCapabilities;
    fn list_ports(&self) -> Vec<SerialPortInfo>;
    fn start(&mut self, ports: &[String], mode: MonitorMode) -> Result<(), SerialError>;
    fn stop(&mut self) -> Result<(), SerialError>;
    fn poll(&mut self) -> Vec<SerialEvent>;
    fn is_running(&self) -> bool;
    /// Local TCP endpoint for Bridge / virtual-port mode, when running.
    fn bridge_endpoint(&self) -> Option<String> {
        None
    }
    /// Latest backend warning (e.g. passive→bridge fallback).
    fn status_message(&self) -> Option<String> {
        None
    }
}

/// Stable name of the compile-time default backend for UI messaging.
#[cfg(target_os = "windows")]
pub const BACKEND_NAME: &str = "windows";
#[cfg(target_os = "linux")]
pub const BACKEND_NAME: &str = "linux";
#[cfg(not(any(target_os = "windows", target_os = "linux")))]
pub const BACKEND_NAME: &str = "injector";

/// Builds the platform default backend. Tests and demos can still construct
/// [`InjectorBackend`] directly.
pub fn active_backend() -> Box<dyn SerialBackend> {
    #[cfg(target_os = "windows")]
    {
        Box::new(WindowsBackend::new())
    }
    #[cfg(target_os = "linux")]
    {
        Box::new(LinuxBackend::new())
    }
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    {
        Box::new(InjectorBackend::new())
    }
}
