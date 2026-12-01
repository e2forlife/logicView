//! Session-owned host serial log and measurement helpers.
//!
//! Serial bytes stay out of [`logicview_capture::LogicStore`]. The engine keeps
//! the raw event log on the session slot, maps host times onto the armed
//! capture origin, and exposes annotation-style rows for waveform lanes.

use logicview_analysis::find_edge;
use logicview_serial::{
    active_backend, assign_samples, command_to_edge, command_to_reply, event_matches_pattern,
    group_bursts, next_reply, search_lines, BackendCapabilities, InjectorBackend, MonitorMode,
    SerialBackend, SerialBurst, SerialDirection, SerialEvent, SerialPayload,
    SerialPortInfo, DEFAULT_IDLE_GAP_NS,
};
use logicview_store::SerialLogData;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use super::{AnnotationRow, Engine, EngineError, Shared, Slot};
use logicview_capture::Phase;

/// Value-pattern trigger over sniffed host serial traffic.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct SerialTrigger {
    pub enabled: bool,
    /// Text or hex (`A0-10-5A`) pattern to trap in sent/received payloads.
    pub pattern: String,
    /// `sent`, `received`, or empty for either.
    #[serde(default)]
    pub direction: Option<String>,
    /// Limit matching to one port when set.
    #[serde(default)]
    pub port: Option<String>,
}

/// Client-facing serial monitor status for the side panel.
#[derive(Clone, Debug, Serialize)]
pub struct SerialStatus {
    pub backend: String,
    pub capabilities: BackendCapabilities,
    pub mode: MonitorMode,
    pub selected_ports: Vec<String>,
    pub running: bool,
    pub capture_origin_ns: Option<u64>,
    pub event_count: usize,
    pub baud_note: Option<String>,
    pub message: String,
    pub trigger: SerialTrigger,
    /// Local TCP endpoint for Bridge mode (`127.0.0.1:port`), when active.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bridge_endpoint: Option<String>,
}

/// Annotation-style lane row for sent/received bursts.
#[derive(Clone, Debug, Serialize)]
pub struct SerialLaneRow {
    pub port: String,
    pub direction: String,
    pub start_sample: u64,
    pub end_sample: u64,
    pub text: String,
    pub event_id: u64,
    pub host_time_ns: u64,
}

/// Result of command→edge / command→reply measurement for the drawer.
#[derive(Clone, Debug, Serialize)]
pub struct SerialCommandMeasure {
    pub command: String,
    pub port: String,
    pub command_sample: u64,
    pub edge_sample: Option<u64>,
    pub edge_delta_samples: Option<u64>,
    pub edge_delta_seconds: Option<f64>,
    pub reply_text: Option<String>,
    pub reply_sample: Option<u64>,
    pub reply_delta_samples: Option<u64>,
    pub reply_delta_seconds: Option<f64>,
}

/// Host serial state owned by one capture session.
pub(crate) struct SessionSerial {
    pub selected_ports: Vec<String>,
    pub mode: MonitorMode,
    pub events: Vec<SerialEvent>,
    pub capture_origin_ns: Option<u64>,
    pub next_id: u64,
    pub idle_gap_ns: u64,
    /// Injector used for demos/tests; platform backend for live monitoring.
    pub injector: InjectorBackend,
    pub backend: Box<dyn SerialBackend>,
    pub use_injector: bool,
    pub trigger: SerialTrigger,
    pub trigger_match_host_ns: Option<u64>,
}

impl SessionSerial {
    pub fn new() -> Self {
        Self {
            selected_ports: Vec::new(),
            mode: MonitorMode::Injector,
            events: Vec::new(),
            capture_origin_ns: None,
            next_id: 1,
            idle_gap_ns: DEFAULT_IDLE_GAP_NS,
            injector: InjectorBackend::new(),
            backend: active_backend(),
            use_injector: true,
            trigger: SerialTrigger::default(),
            trigger_match_host_ns: None,
        }
    }

    pub fn clear_events(&mut self) {
        self.events.clear();
        self.next_id = 1;
    }

    pub fn arm_origin(&mut self, origin_ns: u64) {
        self.capture_origin_ns = Some(origin_ns);
    }

    pub fn append(&mut self, mut event: SerialEvent) {
        if event.id == 0 {
            event.id = self.next_id;
            self.next_id = self.next_id.saturating_add(1);
        } else {
            self.next_id = self.next_id.max(event.id.saturating_add(1));
        }
        self.events.push(event);
    }

    pub fn to_store(&self) -> Option<SerialLogData> {
        if self.events.is_empty() && self.selected_ports.is_empty() {
            return None;
        }
        Some(SerialLogData {
            selected_ports: self.selected_ports.clone(),
            mode: self.mode,
            capture_origin_ns: self.capture_origin_ns,
            events: self.events.clone(),
        })
    }

    pub fn from_store(&mut self, data: Option<SerialLogData>) {
        self.clear_events();
        let Some(data) = data else {
            return;
        };
        self.selected_ports = data.selected_ports;
        self.mode = data.mode;
        self.capture_origin_ns = data.capture_origin_ns;
        self.events = data.events;
        self.next_id = self
            .events
            .iter()
            .map(|event| event.id)
            .max()
            .unwrap_or(0)
            .saturating_add(1);
    }

    pub fn baud_note(&self) -> Option<String> {
        self.events
            .iter()
            .rev()
            .find(|event| event.direction == SerialDirection::Control)
            .map(|event| event.text())
    }

    pub fn direction_filter(&self) -> Option<SerialDirection> {
        self.trigger
            .direction
            .as_deref()
            .and_then(SerialDirection::parse)
            .filter(|direction| *direction != SerialDirection::Control)
    }

    /// Returns the matching event when the value trigger pattern is satisfied.
    pub fn find_trigger_match(&self) -> Option<&SerialEvent> {
        if !self.trigger.enabled || self.trigger.pattern.trim().is_empty() {
            return None;
        }
        let direction = self.direction_filter();
        let port = self.trigger.port.as_deref();
        self.events.iter().find(|event| {
            event_matches_pattern(event, &self.trigger.pattern, port, direction)
        })
    }

    pub fn ingest_polled(&mut self) {
        let polled = if self.use_injector {
            self.injector.poll()
        } else {
            self.backend.poll()
        };
        for event in polled {
            self.append(event);
        }
    }

    pub fn bursts(&self, sample_rate_hz: u64) -> Vec<SerialBurst> {
        let mut bursts = group_bursts(&self.events, self.idle_gap_ns);
        assign_samples(&mut bursts, self.capture_origin_ns, sample_rate_hz);
        bursts
    }

    pub fn lane_rows(&self, sample_rate_hz: u64, record_len: u64) -> Vec<SerialLaneRow> {
        let bursts = self.bursts(sample_rate_hz);
        let mut rows = Vec::new();
        for burst in bursts {
            if burst.direction == SerialDirection::Control {
                continue;
            }
            let Some(start) = burst.start_sample else {
                continue;
            };
            if record_len == 0 || !logicview_serial::sample_in_record(start, record_len) {
                continue;
            }
            let end = burst
                .annotation_end_sample()
                .unwrap_or(start.saturating_add(1))
                .min(record_len);
            if end <= start {
                continue;
            }
            rows.push(SerialLaneRow {
                port: burst.port.clone(),
                direction: burst.direction.as_str().into(),
                start_sample: start,
                end_sample: end,
                text: burst.text(),
                event_id: burst.start_event_id,
                host_time_ns: burst.start_host_time_ns,
            });
        }
        rows
    }
}

impl Default for SessionSerial {
    fn default() -> Self {
        Self::new()
    }
}

/// Host clock nanoseconds used when arming a record.
pub(crate) fn host_now_ns() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0)
}

impl Engine {
    /// Lists host serial ports from the platform backend plus the injector demo.
    ///
    /// Platform discovery always runs even when the session prefers the injector
    /// for capture — otherwise Windows COM ports never appear beside demo-serial.
    pub async fn list_serial_ports(&self) -> Vec<SerialPortInfo> {
        let state = self.shared.state.lock().await;
        let slot = &state.slots[state.active];
        let mut ports = slot.serial.backend.list_ports();
        for port in slot.serial.injector.list_ports() {
            if !ports.iter().any(|known| known.id == port.id) {
                ports.push(port);
            }
        }
        // Always expose the injector demo port so UI/tests need no hardware.
        for port in InjectorBackend::new().list_ports() {
            if !ports.iter().any(|known| known.id == port.id) {
                ports.push(port);
            }
        }
        ports
    }

    /// Reports backend capabilities and the session's serial selection.
    pub async fn serial_status(&self, id: Option<&str>) -> Result<SerialStatus, EngineError> {
        let state = self.shared.state.lock().await;
        let id = self.resolve(&state, id)?;
        let slot = state.slot(&id)?;
        Ok(serial_status_of(slot))
    }

    /// Selects ports and monitor mode for the next armed capture.
    ///
    /// Selected ports are mirrored as `kind = "serial"` session devices so the
    /// sniffer participates in device selection and waveform lanes.
    pub async fn configure_serial(
        &self,
        id: Option<&str>,
        ports: Vec<String>,
        mode: MonitorMode,
    ) -> Result<SerialStatus, EngineError> {
        let known = self.list_serial_ports().await;
        let mut state = self.shared.state.lock().await;
        let id = self.resolve(&state, id)?;
        let slot = state.slot_mut(&id)?;
        if slot.session.phase.is_active() {
            return Err(logicview_capture::CaptureError::Busy.into());
        }
        let demo_only = !ports.is_empty() && ports.iter().all(|port| port == "demo-serial");
        let mode = if demo_only {
            MonitorMode::Injector
        } else if mode == MonitorMode::Injector && ports.iter().any(|port| port != "demo-serial") {
            // Real ports default to Bridge so Run captures traffic.
            MonitorMode::VirtualPort
        } else {
            mode
        };
        slot.serial.mode = mode;
        slot.serial.use_injector = mode == MonitorMode::Injector || demo_only;
        slot.devices.retain(|device| device.kind != "serial");
        for port in &ports {
            let name = known
                .iter()
                .find(|item| item.id == *port)
                .map(|item| item.name.clone())
                .unwrap_or_else(|| port.clone());
            slot.devices.push(super::BoundDevice {
                id: format!("serial:{port}"),
                name: format!("Sniff {name}"),
                kind: "serial".into(),
                super_speed: false,
            });
        }
        super::sync_serial_ports_from_devices(slot);
        Ok(serial_status_of(slot))
    }

    /// Configures a host-serial value trigger (pattern trap on sniffed traffic).
    pub async fn configure_serial_trigger(
        &self,
        id: Option<&str>,
        trigger: SerialTrigger,
    ) -> Result<SerialStatus, EngineError> {
        let mut state = self.shared.state.lock().await;
        let id = self.resolve(&state, id)?;
        let slot = state.slot_mut(&id)?;
        if slot.session.phase.is_active() {
            return Err(logicview_capture::CaptureError::Busy.into());
        }
        if trigger.enabled && trigger.pattern.trim().is_empty() {
            return Err(EngineError::Device(
                "serial value trigger needs a non-empty pattern".into(),
            ));
        }
        slot.serial.trigger = trigger;
        slot.serial.trigger_match_host_ns = None;
        Ok(serial_status_of(slot))
    }

    /// Clears the session serial event log.
    pub async fn clear_serial(&self, id: Option<&str>) -> Result<SerialStatus, EngineError> {
        let mut state = self.shared.state.lock().await;
        let id = self.resolve(&state, id)?;
        let slot = state.slot_mut(&id)?;
        slot.serial.clear_events();
        Ok(serial_status_of(slot))
    }

    /// Injects a demo/test serial event into the session log.
    pub async fn inject_serial_event(
        &self,
        id: Option<&str>,
        port: &str,
        direction: SerialDirection,
        host_time_ns: u64,
        payload: SerialPayload,
    ) -> Result<SerialEvent, EngineError> {
        let mut state = self.shared.state.lock().await;
        let id = self.resolve(&state, id)?;
        let slot = state.slot_mut(&id)?;
        if !slot.serial.selected_ports.iter().any(|selected| selected == port) {
            slot.serial.selected_ports.push(port.to_string());
        }
        slot.serial.use_injector = true;
        slot.serial.mode = MonitorMode::Injector;
        let event = SerialEvent {
            id: 0,
            port: port.to_string(),
            direction,
            host_time_ns,
            payload,
        };
        slot.serial.append(event.clone());
        let stored = slot.serial.events.last().cloned().ok_or_else(|| {
            EngineError::Device("failed to append serial event".into())
        })?;
        Ok(stored)
    }

    /// Sets the capture origin explicitly (tests and injector demos).
    pub async fn set_serial_capture_origin(
        &self,
        id: Option<&str>,
        origin_ns: u64,
    ) -> Result<(), EngineError> {
        let mut state = self.shared.state.lock().await;
        let id = self.resolve(&state, id)?;
        let slot = state.slot_mut(&id)?;
        slot.serial.arm_origin(origin_ns);
        Ok(())
    }

    /// Reads raw serial events with annotation-style filters.
    pub async fn read_serial_events(
        &self,
        id: Option<&str>,
        port: Option<&str>,
        direction: Option<SerialDirection>,
        start: Option<u64>,
        end: Option<u64>,
        offset: usize,
        limit: usize,
    ) -> Result<Vec<SerialEvent>, EngineError> {
        let state = self.shared.state.lock().await;
        let id = self.resolve(&state, id)?;
        let slot = state.slot(&id)?;
        let rate = slot.session.config.sample_rate_hz.max(1);
        let origin = slot.serial.capture_origin_ns;
        let limit = limit.clamp(1, 5000);
        let mut matched = Vec::new();
        for event in &slot.serial.events {
            if port.is_some_and(|want| event.port != want) {
                continue;
            }
            if direction.is_some_and(|want| event.direction != want) {
                continue;
            }
            if let Some(origin) = origin {
                if let Some(sample) =
                    logicview_serial::host_time_to_sample(event.host_time_ns, origin, rate)
                {
                    if start.is_some_and(|bound| sample < bound) {
                        continue;
                    }
                    if end.is_some_and(|bound| sample >= bound) {
                        continue;
                    }
                } else if start.is_some() || end.is_some() {
                    // Outside the record on the sample axis: keep only when no
                    // sample window was requested.
                    continue;
                }
            } else if start.is_some() || end.is_some() {
                continue;
            }
            matched.push(event.clone());
        }
        Ok(matched.into_iter().skip(offset).take(limit).collect())
    }

    /// Annotation-style lane rows for waveform drawing.
    pub async fn serial_lane_rows(
        &self,
        id: Option<&str>,
    ) -> Result<Vec<SerialLaneRow>, EngineError> {
        let state = self.shared.state.lock().await;
        let id = self.resolve(&state, id)?;
        let slot = state.slot(&id)?;
        let rate = slot.session.config.sample_rate_hz.max(1);
        let len = slot.session.store.len();
        Ok(slot.serial.lane_rows(rate, len))
    }

    /// Measures a selected sent burst against the next edge and next reply.
    pub async fn measure_serial_command(
        &self,
        id: Option<&str>,
        event_id: u64,
        channel: usize,
        rising: bool,
    ) -> Result<SerialCommandMeasure, EngineError> {
        let state = self.shared.state.lock().await;
        let id = self.resolve(&state, id)?;
        let slot = state.slot(&id)?;
        let rate = slot.session.config.sample_rate_hz.max(1);
        let bursts = slot.serial.bursts(rate);
        let sent = bursts
            .iter()
            .find(|burst| {
                burst.direction == SerialDirection::Sent
                    && (burst.start_event_id == event_id || burst.end_event_id == event_id)
            })
            .ok_or_else(|| EngineError::Device("sent burst not found".into()))?;
        let edge_sample = {
            let bytes = slot.session.store.channel_bytes(channel)?;
            let len = slot.session.store.len();
            let from = sent.start_sample.unwrap_or(0);
            find_edge(bytes, len, from, rising)
        };
        let edge = command_to_edge(sent, edge_sample, rate);
        let reply = next_reply(sent, &bursts).and_then(|burst| command_to_reply(sent, burst, rate));
        Ok(SerialCommandMeasure {
            command: edge.command,
            port: sent.port.clone(),
            command_sample: edge.command_sample,
            edge_sample: edge_sample,
            edge_delta_samples: edge_sample.map(|_| edge.delta_samples),
            edge_delta_seconds: edge_sample.map(|_| edge.delta_seconds),
            reply_text: reply.as_ref().map(|item| item.reply.clone()),
            reply_sample: reply.as_ref().map(|item| item.reply_sample),
            reply_delta_samples: reply.as_ref().map(|item| item.delta_samples),
            reply_delta_seconds: reply.as_ref().map(|item| item.delta_seconds),
        })
    }

    /// Search lines = bursts ending at newline.
    pub async fn serial_search_lines(
        &self,
        id: Option<&str>,
    ) -> Result<Vec<SerialLaneRow>, EngineError> {
        let state = self.shared.state.lock().await;
        let id = self.resolve(&state, id)?;
        let slot = state.slot(&id)?;
        let rate = slot.session.config.sample_rate_hz.max(1);
        let len = slot.session.store.len();
        let mut bursts = slot.serial.bursts(rate);
        let lines: Vec<SerialBurst> = search_lines(&bursts)
            .into_iter()
            .cloned()
            .collect();
        let _ = &mut bursts;
        let mut rows = Vec::new();
        for burst in lines {
            let Some(start) = burst.start_sample else {
                continue;
            };
            if !logicview_serial::sample_in_record(start, len) {
                continue;
            }
            let end = burst
                .annotation_end_sample()
                .unwrap_or(start.saturating_add(1))
                .min(len);
            let text = burst.text();
            rows.push(SerialLaneRow {
                port: burst.port,
                direction: burst.direction.as_str().into(),
                start_sample: start,
                end_sample: end,
                text,
                event_id: burst.start_event_id,
                host_time_ns: burst.start_host_time_ns,
            });
        }
        Ok(rows)
    }
}

pub(crate) fn serial_status_of(slot: &Slot) -> SerialStatus {
    let caps = if slot.serial.use_injector {
        slot.serial.injector.capabilities()
    } else {
        slot.serial.backend.capabilities()
    };
    let mut message = if slot.serial.mode == MonitorMode::Passive && !caps.passive_available {
        caps.passive_message.clone()
    } else if slot.serial.mode == MonitorMode::VirtualPort {
        "Bridge mode (explicit, not passive sniff): LogicView opens the COM/TTY and forwards to a local TCP endpoint for the other app.".into()
    } else if slot.serial.mode == MonitorMode::Injector {
        "Injector / demo mode: events come from the in-process source.".into()
    } else {
        String::new()
    };
    if let Some(endpoint) = slot.serial.backend.bridge_endpoint() {
        message = format!(
            "{message} Other app → tcp://{endpoint}. Close other exclusive users of the port first."
        );
    }
    let bridge_endpoint = slot.serial.backend.bridge_endpoint();
    let backend_note = slot.serial.backend.status_message();
    let message = if message.is_empty() {
        backend_note.unwrap_or_default()
    } else if let Some(note) = backend_note {
        format!("{message} {note}")
    } else {
        message
    };
    SerialStatus {
        backend: if slot.serial.use_injector {
            "injector".into()
        } else {
            slot.serial.backend.name().into()
        },
        capabilities: caps,
        mode: slot.serial.mode,
        selected_ports: slot.serial.selected_ports.clone(),
        running: if slot.serial.use_injector {
            slot.serial.injector.is_running()
        } else {
            slot.serial.backend.is_running()
        },
        capture_origin_ns: slot.serial.capture_origin_ns,
        event_count: slot.serial.events.len(),
        baud_note: slot.serial.baud_note(),
        message,
        trigger: slot.serial.trigger.clone(),
        bridge_endpoint,
    }
}

/// Waits until the session serial value trigger matches, then aligns origin /
/// trigger_sample. Returns false when the run was stopped or superseded.
pub(crate) async fn wait_for_serial_trigger(
    shared: Arc<Shared>,
    id: &str,
    generation: u64,
    stop: Arc<std::sync::atomic::AtomicBool>,
) -> bool {
    use std::sync::atomic::Ordering;
    loop {
        if stop.load(Ordering::Relaxed) {
            let mut state = shared.lock().await;
            if let Some(slot) = state.slots.iter_mut().find(|slot| slot.id == id) {
                if slot.session.generation() == generation {
                    slot.session.request_stop();
                    slot.session.finish();
                    state.running.remove(id);
                }
            }
            return false;
        }
        let matched = {
            let mut state = shared.lock().await;
            let Some(index) = state.slots.iter().position(|slot| slot.id == id) else {
                return false;
            };
            if state.slots[index].session.generation() != generation {
                return false;
            }
            state.slots[index].serial.ingest_polled();
            if let Some(event) = state.slots[index].serial.find_trigger_match().cloned() {
                apply_serial_trigger_hit(&mut state.slots[index], &event);
                let phase = state.slots[index].session.phase.as_str().to_string();
                let sample_count = state.slots[index].session.store.len();
                shared.emit(super::EngineEvent::Phase {
                    session: id.to_string(),
                    phase,
                    sample_count,
                });
                true
            } else {
                false
            }
        };
        if matched {
            return true;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
}

fn apply_serial_trigger_hit(slot: &mut Slot, event: &SerialEvent) {
    let rate = slot.session.config.sample_rate_hz.max(1);
    let total = slot.session.total_samples.max(1);
    let percent = if slot.session.config.trigger_percent.is_finite() {
        slot.session.config.trigger_percent.clamp(0.0, 100.0)
    } else {
        0.0
    };
    let trigger_sample = ((total as f64) * percent / 100.0).round() as u64;
    let trigger_sample = trigger_sample.min(total.saturating_sub(1));
    // Align capture_origin so the match lands on the pre-trigger marker.
    let origin = event
        .host_time_ns
        .saturating_sub(trigger_sample.saturating_mul(1_000_000_000) / rate);
    slot.serial.arm_origin(origin);
    slot.serial.trigger_match_host_ns = Some(event.host_time_ns);
    slot.session.trigger_sample = Some(trigger_sample);
    slot.session.config.trigger_enabled = true;
    slot.session.phase = Phase::Running;
}

pub(crate) fn arm_serial_for_capture(slot: &mut Slot, origin_ns: Option<u64>) {
    let origin = origin_ns.unwrap_or_else(host_now_ns);
    slot.serial.arm_origin(origin);
    if slot.serial.selected_ports.is_empty() {
        return;
    }
    let ports = slot.serial.selected_ports.clone();
    let demo_only = ports.iter().all(|port| port == "demo-serial");
    let mode = if demo_only {
        MonitorMode::Injector
    } else if slot.serial.mode == MonitorMode::Injector {
        // Real COM selected under injector — use Bridge so capture is not empty.
        MonitorMode::VirtualPort
    } else {
        slot.serial.mode
    };
    slot.serial.mode = mode;
    if demo_only || mode == MonitorMode::Injector {
        ensure_injector_ports(&mut slot.serial.injector, &ports);
        let _ = slot.serial.injector.start(&ports, MonitorMode::Injector);
        slot.serial.use_injector = true;
        seed_demo_serial_traffic(&mut slot.serial.injector, &ports, origin);
        return;
    }
    // Bridge / virtual-port (or passive→bridge fallback inside the backend).
    slot.serial.use_injector = false;
    let _ = slot.serial.backend.stop();
    match slot.serial.backend.start(&ports, mode) {
        Ok(()) => {
            slot.serial.mode = if slot.serial.backend.bridge_endpoint().is_some() {
                MonitorMode::VirtualPort
            } else {
                mode
            };
        }
        Err(err) => {
            // Do not silently fall back to an empty injector for real COM ports.
            tracing::warn!("serial arm failed: {err}");
        }
    }
}

fn seed_demo_serial_traffic(injector: &mut InjectorBackend, ports: &[String], origin: u64) {
    if !ports.iter().any(|port| port == "demo-serial") {
        return;
    }
    injector.inject_control("demo-serial", origin, "baud 115200 8N1 (demo run)");
    injector.inject_sent("demo-serial", origin.saturating_add(1_000_000), b"CMD\n");
    injector.inject_received(
        "demo-serial",
        origin.saturating_add(1_500_000),
        b"ACK\n",
    );
}

fn ensure_injector_ports(injector: &mut InjectorBackend, ports: &[String]) {
    for port in ports {
        injector.add_port(port.clone(), false);
    }
}

/// Maps serial lane rows into the annotation table shape for CSV/MCP reuse.
#[allow(dead_code)]
pub(crate) fn serial_as_annotations(rows: &[SerialLaneRow]) -> Vec<AnnotationRow> {
    rows.iter()
        .map(|row| {
            let mut fields = std::collections::BTreeMap::new();
            fields.insert("port".into(), row.port.clone());
            fields.insert("direction".into(), row.direction.clone());
            AnnotationRow {
                decoder: format!("serial:{}:{}", row.port, row.direction),
                protocol: "serial_host".into(),
                start_sample: row.start_sample,
                end_sample: row.end_sample,
                class: row.direction.clone(),
                text: row.text.clone(),
                texts: Vec::new(),
                fields,
            }
        })
        .collect()
}
