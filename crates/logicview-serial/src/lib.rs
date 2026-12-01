//! Host serial-port monitoring for LogicView capture sessions.
//!
//! This crate records traffic another program already owns (COM / USB-serial),
//! aligned to the same time axis as a logic capture. It is **not** the UART
//! pin decoder that runs over probed TX/RX samples.
//!
//! # Timing
//!
//! Sniff timestamps mark when the host finished the I/O request, not the UART
//! start bit on the wire. USB-serial stacks commonly add a fraction of a
//! millisecond to a few milliseconds of latency. Use the sniffed bytes to label
//! the command; use a probed logic edge as the electrical time.
//!
//! Sample placement uses the capture origin set when a record **arms**
//! (including its pre-trigger interval):
//! `sample = (host_time - capture_origin) × sample_rate_hz`.
//! Repeat and loop each get their own origin. Events outside the retained
//! record stay in the log but are not drawn.

mod backends;
mod burst;
mod measure;
mod time;

pub use backends::{
    active_backend, com_sort_key, describe_com_port, InjectorBackend, LinuxBackend, MonitorMode,
    SerialBackend, SerialPortInfo, WindowsBackend, BACKEND_NAME,
};
pub use burst::{
    assign_samples, group_bursts, search_lines, SerialBurst, DEFAULT_IDLE_GAP_NS,
};
pub use measure::{
    command_to_edge, command_to_reply, next_reply, CommandEdgeDelay, CommandReplyDelay,
};
pub use pattern::{event_matches_pattern, pattern_bytes, pattern_matches};
pub use time::{host_time_to_sample, sample_in_record};

mod pattern;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Errors from listing ports, starting a monitor, or ingesting events.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum SerialError {
    #[error("{0}")]
    Message(String),
    #[error("passive sniff is unavailable on this platform without a filter driver or observer")]
    PassiveUnavailable,
    #[error("unknown serial port {0}")]
    UnknownPort(String),
}

impl SerialError {
    pub fn msg(text: impl Into<String>) -> Self {
        Self::Message(text.into())
    }
}

/// Direction of a sniffed host serial event.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SerialDirection {
    Sent,
    Received,
    Control,
}

impl SerialDirection {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Sent => "sent",
            Self::Received => "received",
            Self::Control => "control",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "sent" | "tx" | "out" => Some(Self::Sent),
            "received" | "rx" | "in" => Some(Self::Received),
            "control" | "ctrl" => Some(Self::Control),
            _ => None,
        }
    }
}

/// Bytes or a short control description carried by one serial event.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SerialPayload {
    Bytes {
        /// Raw payload bytes (JSON encodes as an array of numbers).
        data: Vec<u8>,
    },
    Control {
        description: String,
    },
}

impl SerialPayload {
    pub fn bytes(data: impl Into<Vec<u8>>) -> Self {
        Self::Bytes { data: data.into() }
    }

    pub fn control(description: impl Into<String>) -> Self {
        Self::Control {
            description: description.into(),
        }
    }

    pub fn as_bytes(&self) -> Option<&[u8]> {
        match self {
            Self::Bytes { data } => Some(data),
            Self::Control { .. } => None,
        }
    }

    pub fn label(&self) -> String {
        match self {
            Self::Bytes { data } => bytes_label(data),
            Self::Control { description } => description.clone(),
        }
    }
}

/// One sniffed host serial event retained on the capture session log.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SerialEvent {
    pub id: u64,
    pub port: String,
    pub direction: SerialDirection,
    /// Host clock nanoseconds in the same domain as `capture_origin_ns`.
    pub host_time_ns: u64,
    pub payload: SerialPayload,
}

impl SerialEvent {
    pub fn text(&self) -> String {
        self.payload.label()
    }
}

/// What a backend can offer without claiming unsupported passive sniff.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackendCapabilities {
    pub name: String,
    pub passive_available: bool,
    pub virtual_port_available: bool,
    pub injector_available: bool,
    /// Shown in the UI when passive sniff cannot run.
    pub passive_message: String,
}

/// Formats printable ASCII when possible, otherwise a compact hex dump.
pub fn bytes_label(data: &[u8]) -> String {
    if data.is_empty() {
        return String::new();
    }
    if data
        .iter()
        .all(|b| (0x20..=0x7e).contains(b) || *b == b'\n' || *b == b'\r' || *b == b'\t')
    {
        let mut text = String::from_utf8_lossy(data).into_owned();
        text = text.replace('\r', "\\r").replace('\n', "\\n").replace('\t', "\\t");
        return text;
    }
    hex_encode(data)
}

fn hex_encode(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len() * 2);
    for byte in data {
        out.push_str(&format!("{byte:02X}"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backends::InjectorBackend;

    #[test]
    fn host_time_maps_with_pre_trigger_origin() {
        let origin = 1_000_000_000u64;
        let rate = 1_000_000u64;
        // 2 ms after origin → 2000 samples at 1 MHz.
        let sample = host_time_to_sample(origin + 2_000_000, origin, rate).unwrap();
        assert_eq!(sample, 2000);
        assert!(host_time_to_sample(origin - 1, origin, rate).is_none());
        assert!(!sample_in_record(2000, 2000));
        assert!(sample_in_record(1999, 2000));
    }

    #[test]
    fn repeat_runs_use_separate_origins() {
        let rate = 2_000_000u64;
        let first = host_time_to_sample(5_000_000, 0, rate).unwrap();
        let second = host_time_to_sample(15_000_000, 10_000_000, rate).unwrap();
        assert_eq!(first, 10_000);
        assert_eq!(second, 10_000);
        assert_ne!(first, host_time_to_sample(15_000_000, 0, rate).unwrap());
    }

    #[test]
    fn burst_grouping_and_search_lines() {
        let events = vec![
            SerialEvent {
                id: 1,
                port: "COM3".into(),
                direction: SerialDirection::Sent,
                host_time_ns: 0,
                payload: SerialPayload::bytes(b"HE"),
            },
            SerialEvent {
                id: 2,
                port: "COM3".into(),
                direction: SerialDirection::Sent,
                host_time_ns: 100_000,
                payload: SerialPayload::bytes(b"LLO\n"),
            },
            SerialEvent {
                id: 3,
                port: "COM3".into(),
                direction: SerialDirection::Sent,
                host_time_ns: 5_000_000,
                payload: SerialPayload::bytes(b"NEXT"),
            },
            SerialEvent {
                id: 4,
                port: "COM3".into(),
                direction: SerialDirection::Control,
                host_time_ns: 5_100_000,
                payload: SerialPayload::control("baud 115200 8N1"),
            },
        ];
        let bursts = group_bursts(&events, 1_000_000);
        assert_eq!(bursts.len(), 2);
        assert_eq!(bursts[0].payload, b"HELLO\n");
        assert!(bursts[0].ends_with_newline);
        assert_eq!(bursts[1].payload, b"NEXT");
        let lines = search_lines(&bursts);
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].text(), "HELLO\\n");
    }

    #[test]
    fn command_to_edge_and_reply_deltas() {
        let sent = SerialBurst {
            port: "ttyUSB0".into(),
            direction: SerialDirection::Sent,
            start_event_id: 1,
            end_event_id: 1,
            start_host_time_ns: 1_000_000,
            end_host_time_ns: 1_000_000,
            start_sample: Some(1000),
            end_sample: Some(1001),
            payload: b"PING\n".to_vec(),
            ends_with_newline: true,
        };
        let edge = command_to_edge(&sent, Some(1250), 1_000_000);
        assert_eq!(edge.delta_samples, 250);
        assert!((edge.delta_seconds - 0.00025).abs() < 1e-12);
        let reply = SerialBurst {
            port: "ttyUSB0".into(),
            direction: SerialDirection::Received,
            start_event_id: 2,
            end_event_id: 2,
            start_host_time_ns: 1_500_000,
            end_host_time_ns: 1_500_000,
            start_sample: Some(1500),
            end_sample: Some(1501),
            payload: b"PONG\n".to_vec(),
            ends_with_newline: true,
        };
        let delay = command_to_reply(&sent, &reply, 1_000_000).unwrap();
        assert_eq!(delay.delta_samples, 500);
        assert!((delay.delta_seconds - 0.0005).abs() < 1e-12);
    }

    #[test]
    fn injector_lists_and_emits_events() {
        let mut backend = InjectorBackend::new();
        backend.add_port("demo-serial", true);
        let ports = backend.list_ports();
        assert_eq!(ports.len(), 1);
        backend
            .start(&["demo-serial".into()], MonitorMode::Injector)
            .unwrap();
        backend.inject_sent("demo-serial", 10, b"AB");
        backend.inject_received("demo-serial", 20, b"CD");
        backend.inject_control("demo-serial", 5, "baud 9600 8N1");
        let events = backend.poll();
        assert_eq!(events.len(), 3);
        assert_eq!(events[0].direction, SerialDirection::Control);
        assert_eq!(events[1].direction, SerialDirection::Sent);
        assert_eq!(events[2].payload.as_bytes(), Some(b"CD".as_slice()));
    }
}
