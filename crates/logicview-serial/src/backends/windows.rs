//! Windows serial filter-driver hook, COM-port discovery, and Bridge capture.
//!
//! Port **listing** uses Windows COM enumeration (via the `serialport` crate's
//! SetupAPI path) and never opens the port. **Bridge / virtual-port** mode
//! opens the COM explicitly and forwards over a local TCP endpoint — that path
//! captures traffic end-to-end and is **not** passive sniff. A signed serial
//! filter would publish [`FilterDriverEvent`]s for true Eltima-style spy later.

use super::bridge::PortBridge;
use super::{MonitorMode, SerialBackend, SerialPortInfo};
use crate::{BackendCapabilities, SerialDirection, SerialError, SerialEvent, SerialPayload};
use serde::{Deserialize, Serialize};

/// Event record a serial filter driver would produce for LogicView.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FilterDriverEvent {
    pub port: String,
    pub direction: SerialDirection,
    pub host_time_ns: u64,
    pub payload: SerialPayload,
}

/// Windows backend: COM discovery, Bridge capture, filter-driver stub.
#[derive(Default)]
pub struct WindowsBackend {
    selected: Vec<String>,
    mode: MonitorMode,
    running: bool,
    driver_present: bool,
    baud: u32,
    bridge: Option<PortBridge>,
    bridge_endpoint: Option<String>,
    last_error: Option<String>,
}

impl WindowsBackend {
    pub fn new() -> Self {
        Self {
            selected: Vec::new(),
            mode: MonitorMode::Passive,
            running: false,
            driver_present: false,
            baud: 115_200,
            bridge: None,
            bridge_endpoint: None,
            last_error: None,
        }
    }

    pub fn set_driver_present(&mut self, present: bool) {
        self.driver_present = present;
    }

    pub fn set_baud(&mut self, baud: u32) {
        if baud > 0 {
            self.baud = baud;
        }
    }

    pub fn bridge_endpoint(&self) -> Option<&str> {
        self.bridge_endpoint.as_deref()
    }

    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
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

    pub fn discover() -> Vec<SerialPortInfo> {
        discover_host_ports()
    }

    fn start_bridge(&mut self, ports: &[String]) -> Result<(), SerialError> {
        self.stop_bridge();
        match PortBridge::start(ports, self.baud) {
            Ok(bridge) => {
                self.bridge_endpoint = bridge.listen_addr().map(str::to_string);
                self.bridge = Some(bridge);
                self.last_error = None;
                Ok(())
            }
            Err(err) => {
                self.last_error = Some(err.to_string());
                Err(err)
            }
        }
    }

    fn stop_bridge(&mut self) {
        if let Some(mut bridge) = self.bridge.take() {
            bridge.stop();
        }
        self.bridge_endpoint = None;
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
                "Passive sniff (Eltima-style spy) needs a signed LogicView serial filter driver — this build does not ship one, and PortMon is not supported on 64-bit Windows. Use Bridge mode: LogicView opens the COM and your other app connects to the local TCP endpoint shown in status. That is explicit bridge capture, not passive sniff.".into()
            },
        }
    }

    fn list_ports(&self) -> Vec<SerialPortInfo> {
        Self::discover()
    }

    fn start(&mut self, ports: &[String], mode: MonitorMode) -> Result<(), SerialError> {
        self.selected = ports.to_vec();
        self.mode = mode;
        match mode {
            MonitorMode::Injector => {
                self.stop_bridge();
                self.running = true;
                Ok(())
            }
            MonitorMode::VirtualPort => {
                self.start_bridge(ports)?;
                self.running = true;
                Ok(())
            }
            MonitorMode::Passive => {
                if !self.driver_present {
                    // Prefer working Bridge capture over empty passive lanes.
                    self.start_bridge(ports)?;
                    self.mode = MonitorMode::VirtualPort;
                    self.running = true;
                    self.last_error = Some(
                        "Passive sniff unavailable; started Bridge mode instead (opens the COM, not spy)."
                            .into(),
                    );
                    return Ok(());
                }
                self.stop_bridge();
                self.running = true;
                Ok(())
            }
        }
    }

    fn stop(&mut self) -> Result<(), SerialError> {
        self.running = false;
        self.selected.clear();
        self.stop_bridge();
        Ok(())
    }

    fn poll(&mut self) -> Vec<SerialEvent> {
        self.bridge
            .as_mut()
            .map(PortBridge::poll)
            .unwrap_or_default()
    }

    fn is_running(&self) -> bool {
        self.running
    }

    fn bridge_endpoint(&self) -> Option<String> {
        self.bridge_endpoint.clone()
    }

    fn status_message(&self) -> Option<String> {
        self.last_error.clone()
    }
}

/// Sort key so COM10 follows COM9 numerically when possible.
pub fn com_sort_key(id: &str) -> (u32, String) {
    let upper = id.to_ascii_uppercase();
    let num = upper
        .strip_prefix("COM")
        .and_then(|rest| rest.parse::<u32>().ok())
        .unwrap_or(u32::MAX);
    (num, upper)
}

/// Builds a display name / note for a discovered Windows COM port.
pub fn describe_com_port(
    port_name: &str,
    kind: &str,
    product: Option<&str>,
    manufacturer: Option<&str>,
    vid: Option<u16>,
    pid: Option<u16>,
) -> (String, String) {
    let label = product
        .filter(|text| !text.trim().is_empty())
        .or_else(|| manufacturer.filter(|text| !text.trim().is_empty()))
        .unwrap_or(kind);
    let name = if label.eq_ignore_ascii_case(port_name) {
        port_name.to_string()
    } else {
        format!("{label} ({port_name})")
    };
    let mut note = String::from(
        "Listed from Windows COM enumeration without opening the port.",
    );
    if let (Some(vid), Some(pid)) = (vid, pid) {
        note.push_str(&format!(" USB VID:{vid:04X} PID:{pid:04X}."));
    } else if !kind.is_empty() {
        note.push_str(&format!(" Type: {kind}."));
    }
    note.push_str(
        " Use Bridge mode to capture (opens COM + local TCP). Passive sniff needs a signed filter driver.",
    );
    (name, note)
}

#[cfg(target_os = "windows")]
fn discover_host_ports() -> Vec<SerialPortInfo> {
    use serialport::SerialPortType;

    let Ok(ports) = serialport::available_ports() else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(ports.len());
    for port in ports {
        let (kind, product, manufacturer, vid, pid) = match &port.port_type {
            SerialPortType::UsbPort(info) => (
                "USB serial",
                info.product.as_deref(),
                info.manufacturer.as_deref(),
                Some(info.vid),
                Some(info.pid),
            ),
            SerialPortType::PciPort => ("PCI serial", None, None, None, None),
            SerialPortType::BluetoothPort => ("Bluetooth serial", None, None, None, None),
            SerialPortType::Unknown => ("COM port", None, None, None, None),
        };
        let (name, note) =
            describe_com_port(&port.port_name, kind, product, manufacturer, vid, pid);
        out.push(SerialPortInfo {
            id: port.port_name,
            name,
            busy: false,
            note,
        });
    }
    out.sort_by(|a, b| com_sort_key(&a.id).cmp(&com_sort_key(&b.id)));
    out
}

#[cfg(not(target_os = "windows"))]
fn discover_host_ports() -> Vec<SerialPortInfo> {
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn com_ports_sort_numerically() {
        let mut ids = ["COM10", "COM2", "COM1"].map(str::to_string).to_vec();
        ids.sort_by(|a, b| com_sort_key(a).cmp(&com_sort_key(b)));
        assert_eq!(ids, ["COM1", "COM2", "COM10"]);
    }

    #[test]
    fn describe_includes_usb_ids_and_bridge_hint() {
        let (name, note) = describe_com_port(
            "COM5",
            "USB serial",
            Some("CP210x USB to UART Bridge"),
            Some("Silicon Labs"),
            Some(0x10C4),
            Some(0xEA60),
        );
        assert_eq!(name, "CP210x USB to UART Bridge (COM5)");
        assert!(note.contains("VID:10C4"));
        assert!(note.contains("PID:EA60"));
        assert!(note.contains("Bridge mode"));
        assert!(note.contains("filter driver"));
    }
}
