//! Idle-gap burst grouping for sent and received byte streams.

use crate::{SerialDirection, SerialEvent};

/// Default idle gap used to split bursts (1 ms).
pub const DEFAULT_IDLE_GAP_NS: u64 = 1_000_000;

/// A contiguous run of same-port, same-direction byte events.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SerialBurst {
    pub port: String,
    pub direction: SerialDirection,
    pub start_event_id: u64,
    pub end_event_id: u64,
    pub start_host_time_ns: u64,
    pub end_host_time_ns: u64,
    pub start_sample: Option<u64>,
    pub end_sample: Option<u64>,
    pub payload: Vec<u8>,
    pub ends_with_newline: bool,
}

impl SerialBurst {
    pub fn text(&self) -> String {
        crate::bytes_label(&self.payload)
    }

    /// Exclusive end sample used for annotation placement.
    pub fn annotation_end_sample(&self) -> Option<u64> {
        match (self.start_sample, self.end_sample) {
            (Some(start), Some(end)) if end > start => Some(end),
            (Some(start), Some(_)) => Some(start.saturating_add(1)),
            (Some(start), None) => Some(start.saturating_add(1)),
            _ => None,
        }
    }
}

/// Groups sent/received byte events by port, direction, and idle gap.
///
/// Control events are skipped; callers keep the raw event list separately.
pub fn group_bursts(events: &[SerialEvent], idle_gap_ns: u64) -> Vec<SerialBurst> {
    let mut out = Vec::new();
    let mut current: Option<SerialBurst> = None;
    for event in events {
        if event.direction == SerialDirection::Control {
            continue;
        }
        let Some(bytes) = event.payload.as_bytes() else {
            continue;
        };
        let merge = current.as_ref().is_some_and(|burst| {
            burst.port == event.port
                && burst.direction == event.direction
                && event
                    .host_time_ns
                    .saturating_sub(burst.end_host_time_ns)
                    <= idle_gap_ns
        });
        if merge {
            let burst = current.as_mut().expect("merge implies current");
            burst.end_event_id = event.id;
            burst.end_host_time_ns = event.host_time_ns;
            burst.payload.extend_from_slice(bytes);
            burst.ends_with_newline = burst.payload.ends_with(b"\n");
        } else {
            if let Some(burst) = current.take() {
                out.push(burst);
            }
            current = Some(SerialBurst {
                port: event.port.clone(),
                direction: event.direction,
                start_event_id: event.id,
                end_event_id: event.id,
                start_host_time_ns: event.host_time_ns,
                end_host_time_ns: event.host_time_ns,
                start_sample: None,
                end_sample: None,
                payload: bytes.to_vec(),
                ends_with_newline: bytes.ends_with(b"\n"),
            });
        }
    }
    if let Some(burst) = current {
        out.push(burst);
    }
    out
}

/// Bursts that end at a newline, used as search/command lines.
pub fn search_lines(bursts: &[SerialBurst]) -> Vec<&SerialBurst> {
    bursts.iter().filter(|burst| burst.ends_with_newline).collect()
}

/// Attaches sample coordinates to bursts using the capture origin.
pub fn assign_samples(
    bursts: &mut [SerialBurst],
    capture_origin_ns: Option<u64>,
    sample_rate_hz: u64,
) {
    let Some(origin) = capture_origin_ns else {
        return;
    };
    for burst in bursts {
        burst.start_sample =
            crate::host_time_to_sample(burst.start_host_time_ns, origin, sample_rate_hz);
        burst.end_sample =
            crate::host_time_to_sample(burst.end_host_time_ns, origin, sample_rate_hz)
                .map(|sample| sample.saturating_add(1));
    }
}
