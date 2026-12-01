//! In-process injector used by tests and the demo path (no hardware or driver).

use super::{MonitorMode, SerialBackend, SerialPortInfo};
use crate::{
    BackendCapabilities, SerialDirection, SerialError, SerialEvent, SerialPayload,
};
use std::collections::VecDeque;

/// Soft serial source that accepts injected events in host-time order.
#[derive(Debug, Default)]
pub struct InjectorBackend {
    ports: Vec<SerialPortInfo>,
    selected: Vec<String>,
    running: bool,
    queue: VecDeque<SerialEvent>,
    next_id: u64,
}

impl InjectorBackend {
    pub fn new() -> Self {
        Self {
            ports: vec![SerialPortInfo {
                id: "demo-serial".into(),
                name: "Demo serial (injector)".into(),
                busy: false,
                note: "In-process injector for tests and demos".into(),
            }],
            selected: Vec::new(),
            running: false,
            queue: VecDeque::new(),
            next_id: 1,
        }
    }

    pub fn add_port(&mut self, id: impl Into<String>, busy: bool) {
        let id = id.into();
        if self.ports.iter().any(|port| port.id == id) {
            return;
        }
        self.ports.push(SerialPortInfo {
            name: id.clone(),
            id,
            busy,
            note: "Injector port".into(),
        });
    }

    pub fn inject_sent(&mut self, port: &str, host_time_ns: u64, data: &[u8]) {
        self.push(port, SerialDirection::Sent, host_time_ns, SerialPayload::bytes(data));
    }

    pub fn inject_received(&mut self, port: &str, host_time_ns: u64, data: &[u8]) {
        self.push(
            port,
            SerialDirection::Received,
            host_time_ns,
            SerialPayload::bytes(data),
        );
    }

    pub fn inject_control(&mut self, port: &str, host_time_ns: u64, description: &str) {
        self.push(
            port,
            SerialDirection::Control,
            host_time_ns,
            SerialPayload::control(description),
        );
    }

    fn push(
        &mut self,
        port: &str,
        direction: SerialDirection,
        host_time_ns: u64,
        payload: SerialPayload,
    ) {
        if !self.running {
            return;
        }
        if !self.selected.iter().any(|selected| selected == port) {
            return;
        }
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        let event = SerialEvent {
            id,
            port: port.to_string(),
            direction,
            host_time_ns,
            payload,
        };
        let idx = self
            .queue
            .iter()
            .position(|existing| existing.host_time_ns > host_time_ns)
            .unwrap_or(self.queue.len());
        self.queue.insert(idx, event);
    }
}

impl SerialBackend for InjectorBackend {
    fn name(&self) -> &'static str {
        "injector"
    }

    fn capabilities(&self) -> BackendCapabilities {
        BackendCapabilities {
            name: "injector".into(),
            passive_available: false,
            virtual_port_available: false,
            injector_available: true,
            passive_message: "Injector backend is for tests and demos only.".into(),
        }
    }

    fn list_ports(&self) -> Vec<SerialPortInfo> {
        self.ports.clone()
    }

    fn start(&mut self, ports: &[String], mode: MonitorMode) -> Result<(), SerialError> {
        if mode != MonitorMode::Injector {
            return Err(SerialError::msg(
                "injector backend only supports injector mode",
            ));
        }
        for port in ports {
            if !self.ports.iter().any(|known| &known.id == port) {
                return Err(SerialError::UnknownPort(port.clone()));
            }
        }
        self.selected = ports.to_vec();
        self.running = true;
        self.queue.clear();
        Ok(())
    }

    fn stop(&mut self) -> Result<(), SerialError> {
        self.running = false;
        self.selected.clear();
        Ok(())
    }

    fn poll(&mut self) -> Vec<SerialEvent> {
        self.queue.drain(..).collect()
    }

    fn is_running(&self) -> bool {
        self.running
    }
}
