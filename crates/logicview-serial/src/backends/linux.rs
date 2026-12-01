//! Linux serial observe hooks.
//!
//! Passive sniff must not reopen the real TTY exclusively and must not perform
//! a second read that consumes the owner’s queue. Future work can observe the
//! holding process or use usbmon for USB-serial. A PTY forwarder is offered only
//! as an **explicit** virtual-port mode when the user points the other app at a
//! virtual port — that path is not “passive sniff”.

use super::{MonitorMode, SerialBackend, SerialPortInfo};
use crate::{BackendCapabilities, SerialError, SerialEvent};
use std::fs;
use std::path::Path;

/// Linux backend with discoverable ports and stubbed observe/usbmon/PTY hooks.
#[derive(Debug, Default)]
pub struct LinuxBackend {
    selected: Vec<String>,
    mode: MonitorMode,
    running: bool,
}

impl LinuxBackend {
    pub fn new() -> Self {
        Self::default()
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
                note: "No serial nodes found; placeholder for UI wiring".into(),
            });
        }
        ports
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
                "Appears held by another process; observe/usbmon hooks are stubbed"
            } else {
                "Passive observe/usbmon hooks are stubbed in this build"
            }
            .into(),
        });
    }
    ports.sort_by(|a, b| a.id.cmp(&b.id));
}

fn path_looks_busy(path: &Path) -> bool {
    // Best-effort: if we cannot open O_RDWR|O_NONBLOCK|O_NOCTTY without
    // exclusive intent we still must not claim the port. Presence of a
    // holder is left to future /proc scanning; default false keeps demos calm.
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
            // Observe/usbmon land later; architecture and messaging are ready.
            passive_available: false,
            virtual_port_available: true,
            injector_available: true,
            passive_message: "Passive sniff (process observe / usbmon) is not enabled in this build. Use the injector for demos, or explicit virtual-port mode when the other app opens a PTY you create — that is not passive sniff.".into(),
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
                "virtual-port (PTY forwarder) mode is explicit and not passive sniff; PTY creation is stubbed in this build",
            )),
            MonitorMode::Passive => Err(SerialError::PassiveUnavailable),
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
