//! Windows serial filter-driver hook and COM-port discovery.
//!
//! Port **listing** uses Windows COM enumeration (via the `serialport` crate's
//! SetupAPI path) and never opens the port, so another program's handle is not
//! stolen. A signed serial upper/lower filter (or equivalent) would publish the
//! event stream defined here for passive sniff. This build does **not** ship an
//! unsigned or bundled kernel driver, and must not claim Sysinternals PortMon
//! works on 64-bit Windows. When no driver is present the UI still lists every
//! COM Windows exposes and reports that passive sniff is unavailable separately.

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

/// Windows backend: real COM discovery plus filter-driver connection stub.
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

    /// Discovers COM ports Windows exposes without opening them.
    pub fn discover() -> Vec<SerialPortInfo> {
        discover_host_ports()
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
                "Passive sniff unavailable: no signed LogicView serial filter driver is installed. Sysinternals PortMon is not supported on 64-bit Windows. COM ports are still listed for selection and waveform lanes; use the injector for demos, or explicit virtual-port mode when the other app opens a virtual COM you create — that is not passive sniff.".into()
            },
        }
    }

    fn list_ports(&self) -> Vec<SerialPortInfo> {
        Self::discover()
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
        " Passive sniff still requires a signed filter driver; selection and waveform lanes work without it.",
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
            // Listing never opens the handle, so busy is unknown here.
            busy: false,
            note,
        });
    }
    out.sort_by(|a, b| com_sort_key(&a.id).cmp(&com_sort_key(&b.id)));
    out
}

#[cfg(not(target_os = "windows"))]
fn discover_host_ports() -> Vec<SerialPortInfo> {
    // WindowsBackend is only selected by active_backend() on Windows. Keep an
    // empty discover path so the module compiles in Linux CI.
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
    fn describe_includes_usb_ids_without_claiming_passive() {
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
        assert!(note.contains("without opening"));
        assert!(note.contains("filter driver"));
    }
}
