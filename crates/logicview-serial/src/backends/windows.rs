//! Windows serial filter-driver hook.
//!
//! A signed serial upper/lower filter (or equivalent) would publish the event
//! stream defined here. This build does **not** ship an unsigned or bundled
//! kernel driver, and must not claim Sysinternals PortMon works on 64-bit
//! Windows. When no driver is present the UI reports that passive sniff is
//! unavailable and still offers explicit virtual-port mode.

use super::{MonitorMode, SerialBackend, SerialPortInfo};
use crate::{BackendCapabilities, SerialDirection, SerialError, SerialEvent, SerialPayload};
use serde::{Deserialize, Serialize};

/// Event record a serial filter driver would produce for LogicView.
///
/// Drivers should emit these over the user-mode control channel; the engine
/// maps them onto [`SerialEvent`] without opening the real COM port.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FilterDriverEvent {
    pub port: String,
    pub direction: SerialDirection,
    pub host_time_ns: u64,
    pub payload: SerialPayload,
}

/// Windows backend: filter-driver connection stub plus virtual COM messaging.
#[derive(Debug, Default)]
pub struct WindowsBackend {
    selected: Vec<String>,
    mode: MonitorMode,
    running: bool,
    driver_present: bool,
}

impl WindowsBackend {
    pub fn new() -> Self {
        Self {
            selected: Vec::new(),
            mode: MonitorMode::Passive,
            running: false,
            // Detection of a signed LogicView serial filter is future work.
            driver_present: false,
        }
    }

    pub fn set_driver_present(&mut self, present: bool) {
        self.driver_present = present;
    }

    /// Converts a driver event into the session log shape.
    pub fn from_driver_event(id: u64, event: FilterDriverEvent) -> SerialEvent {
        SerialEvent {
            id,
            port: event.port,
            direction: event.direction,
            host_time_ns: event.host_time_ns,
            payload: event.payload,
        }
    }
}

impl SerialBackend for WindowsBackend {
    fn name(&self) -> &'static str {
        "windows"
    }

    fn capabilities(&self) -> BackendCapabilities {
        let passive = self.driver_present;
        BackendCapabilities {
            name: "windows".into(),
            passive_available: passive,
            virtual_port_available: true,
            injector_available: true,
            passive_message: if passive {
                "Signed serial filter driver detected.".into()
            } else {
                "Passive sniff unavailable: no signed LogicView serial filter driver is installed. Sysinternals PortMon is not supported on 64-bit Windows. Use the injector for demos, or explicit virtual-port mode when the other app opens a virtual COM you create — that is not passive sniff.".into()
            },
        }
    }

    fn list_ports(&self) -> Vec<SerialPortInfo> {
        // Enumeration via SetupAPI lands with the driver hook; keep a stable
        // placeholder so UI and MCP can exercise the contract without hardware.
        vec![SerialPortInfo {
            id: "COM3".into(),
            name: "COM3".into(),
            busy: true,
            note: "Placeholder; filter-driver enumeration is stubbed".into(),
        }]
    }

    fn start(&mut self, ports: &[String], mode: MonitorMode) -> Result<(), SerialError> {
        match mode {
            MonitorMode::Injector => {
                self.selected = ports.to_vec();
                self.mode = mode;
                self.running = true;
                Ok(())
            }
            MonitorMode::VirtualPort => Err(SerialError::msg(
                "virtual-port mode is explicit and not passive sniff; virtual COM pairing is stubbed in this build",
            )),
            MonitorMode::Passive => {
                if !self.driver_present {
                    return Err(SerialError::PassiveUnavailable);
                }
                self.selected = ports.to_vec();
                self.mode = mode;
                self.running = true;
                Ok(())
            }
        }
    }

    fn stop(&mut self) -> Result<(), SerialError> {
        self.running = false;
        self.selected.clear();
        Ok(())
    }

    fn poll(&mut self) -> Vec<SerialEvent> {
        Vec::new()
    }

    fn is_running(&self) -> bool {
        self.running
    }
}
