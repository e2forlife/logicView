//! Linux serial observe hooks and Bridge / virtual-port capture.
//!
//! Passive sniff must not reopen the real TTY exclusively and must not perform
//! a second read that consumes the owner’s queue. Until observe/usbmon lands,
//! **Bridge mode** opens the TTY explicitly and forwards over a local TCP
//! endpoint — that is not “passive sniff”.

use super::bridge::PortBridge;
use super::{MonitorMode, SerialBackend, SerialPortInfo};
use crate::{BackendCapabilities, SerialError, SerialEvent};
use std::fs;
use std::path::Path;

/// Linux backend with discoverable ports, Bridge capture, and stubbed observe hooks.
#[derive(Default)]
pub struct LinuxBackend {
    selected: Vec<String>,
    mode: MonitorMode,
    running: bool,
    baud: u32,
    bridge: Option<PortBridge>,
    bridge_endpoint: Option<String>,
    last_error: Option<String>,
}

impl LinuxBackend {
    pub fn new() -> Self {
        Self {
            baud: 115_200,
            ..Self::default()
        }
    }

    pub fn set_baud(&mut self, baud: u32) {
        if baud > 0 {
            self.baud = baud;
        }
    }

    fn discover() -> Vec<SerialPortInfo> {
        let mut ports = Vec::new();
        push_glob(&mut ports, "/dev", "ttyUSB");
        push_glob(&mut ports, "/dev", "ttyACM");
        push_glob(&mut ports, "/dev", "ttyS");
        if ports.is_empty() {
            ports.push(SerialPortInfo {
                id: "/dev/ttyUSB0".into(),
                name: "ttyUSB0 (placeholder)".into(),
                busy: false,
                note: "No serial nodes found; placeholder for UI wiring. Bridge mode opens a real TTY when present.".into(),
            });
        }
        ports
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

fn push_glob(ports: &mut Vec<SerialPortInfo>, dir: &str, prefix: &str) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(text) = name.to_str() else {
            continue;
        };
        if !text.starts_with(prefix) {
            continue;
        }
        let path = entry.path();
        let busy = path_looks_busy(&path);
        ports.push(SerialPortInfo {
            id: path.display().to_string(),
            name: text.to_string(),
            busy,
            note: if busy {
                "Appears held by another process. Bridge mode opens the TTY explicitly (not passive sniff)."
            } else {
                "Use Bridge mode to capture (opens TTY + local TCP). Passive observe/usbmon is stubbed."
            }
            .into(),
        });
    }
    ports.sort_by(|a, b| a.id.cmp(&b.id));
}

fn path_looks_busy(path: &Path) -> bool {
    let _ = path;
    false
}

impl SerialBackend for LinuxBackend {
    fn name(&self) -> &'static str {
        "linux"
    }

    fn capabilities(&self) -> BackendCapabilities {
        BackendCapabilities {
            name: "linux".into(),
            passive_available: false,
            virtual_port_available: true,
            injector_available: true,
            passive_message: "Passive sniff (process observe / usbmon) is not enabled in this build. Use Bridge mode: LogicView opens the TTY and your other app connects to the local TCP endpoint — that is not passive sniff. The injector remains available for demos.".into(),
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
                // No observe/usbmon yet — Bridge is the working capture path.
                self.start_bridge(ports)?;
                self.mode = MonitorMode::VirtualPort;
                self.running = true;
                self.last_error = Some(
                    "Passive sniff unavailable; started Bridge mode instead (opens the TTY, not spy)."
                        .into(),
                );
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
