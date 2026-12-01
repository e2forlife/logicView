//! Host-clock to capture-sample conversion.

/// Maps a host timestamp onto the capture sample axis.
///
/// Returns `None` when the event is before `capture_origin_ns` (before the
/// armed record, including its pre-trigger interval).
pub fn host_time_to_sample(
    host_time_ns: u64,
    capture_origin_ns: u64,
    sample_rate_hz: u64,
) -> Option<u64> {
    if sample_rate_hz == 0 || host_time_ns < capture_origin_ns {
        return None;
    }
    let delta_ns = host_time_ns - capture_origin_ns;
    Some(delta_ns.saturating_mul(sample_rate_hz) / 1_000_000_000)
}

/// Reports whether a mapped sample falls inside the retained record `[0, len)`.
pub fn sample_in_record(sample: u64, record_len: u64) -> bool {
    sample < record_len
}
