//! Command-to-edge and command-to-reply delay helpers.

use crate::burst::SerialBurst;

/// Delay from a sent burst's host sample to the next logic edge.
#[derive(Clone, Debug, PartialEq)]
pub struct CommandEdgeDelay {
    pub command: String,
    pub command_sample: u64,
    pub edge_sample: u64,
    pub delta_samples: u64,
    pub delta_seconds: f64,
}

/// Delay from a sent burst to the next received burst on the same port.
#[derive(Clone, Debug, PartialEq)]
pub struct CommandReplyDelay {
    pub command: String,
    pub reply: String,
    pub command_sample: u64,
    pub reply_sample: u64,
    pub delta_samples: u64,
    pub delta_seconds: f64,
}

/// Measures sent-burst host time to the next edge on a chosen logic channel.
///
/// `edge_sample` is the electrical time from probed samples. Sniff time remains
/// the command label origin; USB-serial latency is documented separately.
pub fn command_to_edge(
    sent: &SerialBurst,
    edge_sample: Option<u64>,
    sample_rate_hz: u64,
) -> CommandEdgeDelay {
    let command_sample = sent.start_sample.unwrap_or(0);
    let edge = edge_sample.unwrap_or(command_sample);
    let delta = edge.saturating_sub(command_sample);
    CommandEdgeDelay {
        command: sent.text(),
        command_sample,
        edge_sample: edge,
        delta_samples: delta,
        delta_seconds: samples_to_seconds(delta, sample_rate_hz),
    }
}

/// Measures sent-burst to the next received burst on that port.
pub fn command_to_reply(
    sent: &SerialBurst,
    reply: &SerialBurst,
    sample_rate_hz: u64,
) -> Option<CommandReplyDelay> {
    if sent.direction != crate::SerialDirection::Sent
        || reply.direction != crate::SerialDirection::Received
        || sent.port != reply.port
    {
        return None;
    }
    let command_sample = sent.start_sample?;
    let reply_sample = reply.start_sample?;
    if reply_sample < command_sample {
        return None;
    }
    let delta = reply_sample - command_sample;
    Some(CommandReplyDelay {
        command: sent.text(),
        reply: reply.text(),
        command_sample,
        reply_sample,
        delta_samples: delta,
        delta_seconds: samples_to_seconds(delta, sample_rate_hz),
    })
}

/// Finds the first received burst on the same port at or after the sent burst.
pub fn next_reply<'a>(
    sent: &SerialBurst,
    bursts: &'a [SerialBurst],
) -> Option<&'a SerialBurst> {
    bursts.iter().find(|burst| {
        burst.port == sent.port
            && burst.direction == crate::SerialDirection::Received
            && burst.start_host_time_ns >= sent.start_host_time_ns
            && burst.start_event_id != sent.start_event_id
    })
}

fn samples_to_seconds(samples: u64, sample_rate_hz: u64) -> f64 {
    samples as f64 / sample_rate_hz.max(1) as f64
}
