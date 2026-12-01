//! Explicit Bridge / virtual-port capture (not passive spy).
//!
//! LogicView opens the real COM/TTY, listens on a local TCP endpoint for the
//! *other* program, and forwards bytes both ways while logging Sent/Received
//! with host timestamps. This is Eltima-comparable for capture/alignment until
//! a signed filter driver exists — it is **not** passive sniff.

use crate::{SerialDirection, SerialError, SerialEvent, SerialPayload};
use std::collections::VecDeque;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const DEFAULT_BAUD: u32 = 115_200;
const READ_CHUNK: usize = 4096;

/// Running bridge over one or more host serial ports.
pub struct PortBridge {
    events: Arc<Mutex<VecDeque<SerialEvent>>>,
    stop: Arc<AtomicBool>,
    #[allow(dead_code)]
    next_id: Arc<AtomicU64>,
    workers: Vec<JoinHandle<()>>,
    listen_addr: Option<String>,
}

impl PortBridge {
    /// Opens each port, starts a TCP listen end for app traffic, and begins capture.
    pub fn start(ports: &[String], baud: u32) -> Result<Self, SerialError> {
        if ports.is_empty() {
            return Err(SerialError::msg("bridge mode needs at least one serial port"));
        }
        let baud = if baud == 0 { DEFAULT_BAUD } else { baud };
        let events = Arc::new(Mutex::new(VecDeque::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let next_id = Arc::new(AtomicU64::new(1));
        let mut workers = Vec::new();
        let mut listen_addr = None;

        for port in ports {
            let listener = TcpListener::bind("127.0.0.1:0").map_err(|err| {
                SerialError::msg(format!("bridge TCP listen failed: {err}"))
            })?;
            listener
                .set_nonblocking(true)
                .map_err(|err| SerialError::msg(format!("bridge TCP configure failed: {err}")))?;
            let addr = listener
                .local_addr()
                .map_err(|err| SerialError::msg(format!("bridge TCP address failed: {err}")))?;
            let endpoint = addr.to_string();
            if listen_addr.is_none() {
                listen_addr = Some(endpoint.clone());
            }

            let builder = serialport::new(port, baud)
                .timeout(Duration::from_millis(50));
            let serial = builder.open().map_err(|err| {
                SerialError::msg(format!(
                    "bridge could not open {port}: {err}. Close other apps using the port, then use Bridge mode (not passive sniff)."
                ))
            })?;

            push_control(
                &events,
                &next_id,
                port,
                &format!(
                    "Bridge opened {port} @ {baud} 8N1 (explicit, not passive sniff). Other app → tcp://{endpoint}"
                ),
            );

            let stop_flag = Arc::clone(&stop);
            let queue = Arc::clone(&events);
            let ids = Arc::clone(&next_id);
            let port_name = port.clone();
            workers.push(thread::spawn(move || {
                run_port(port_name, serial, listener, queue, ids, stop_flag);
            }));
        }

        Ok(Self {
            events,
            stop,
            next_id,
            workers,
            listen_addr,
        })
    }

    pub fn listen_addr(&self) -> Option<&str> {
        self.listen_addr.as_deref()
    }

    pub fn poll(&mut self) -> Vec<SerialEvent> {
        self.events
            .lock()
            .map(|mut queue| queue.drain(..).collect())
            .unwrap_or_default()
    }

    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        while let Some(handle) = self.workers.pop() {
            let _ = handle.join();
        }
        if let Ok(mut queue) = self.events.lock() {
            queue.clear();
        }
    }
}

impl Drop for PortBridge {
    fn drop(&mut self) {
        self.stop();
    }
}

fn run_port(
    port: String,
    mut serial: Box<dyn serialport::SerialPort>,
    listener: TcpListener,
    events: Arc<Mutex<VecDeque<SerialEvent>>>,
    next_id: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
) {
    let mut client: Option<TcpStream> = None;
    let mut buf = vec![0u8; READ_CHUNK];
    while !stop.load(Ordering::Relaxed) {
        if client.is_none() {
            match listener.accept() {
                Ok((stream, peer)) => {
                    let _ = stream.set_nonblocking(true);
                    push_control(
                        &events,
                        &next_id,
                        &port,
                        &format!("Bridge app connected from {peer}"),
                    );
                    client = Some(stream);
                }
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(err) => {
                    push_control(
                        &events,
                        &next_id,
                        &port,
                        &format!("Bridge TCP accept error: {err}"),
                    );
                    thread::sleep(Duration::from_millis(50));
                }
            }
        }

        // COM → app (Received from device)
        match serial.read(&mut buf) {
            Ok(0) => {}
            Ok(n) => {
                let chunk = &buf[..n];
                push_bytes(
                    &events,
                    &next_id,
                    &port,
                    SerialDirection::Received,
                    chunk,
                );
                if let Some(stream) = client.as_mut() {
                    if let Err(err) = stream.write_all(chunk) {
                        push_control(
                            &events,
                            &next_id,
                            &port,
                            &format!("Bridge TCP write failed: {err}"),
                        );
                        client = None;
                    }
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::TimedOut => {}
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(err) => {
                push_control(
                    &events,
                    &next_id,
                    &port,
                    &format!("Bridge serial read failed: {err}"),
                );
                break;
            }
        }

        // App → COM (Sent toward device)
        if let Some(stream) = client.as_mut() {
            match stream.read(&mut buf) {
                Ok(0) => {
                    push_control(&events, &next_id, &port, "Bridge app disconnected");
                    client = None;
                }
                Ok(n) => {
                    let chunk = &buf[..n];
                    push_bytes(&events, &next_id, &port, SerialDirection::Sent, chunk);
                    if let Err(err) = serial.write_all(chunk) {
                        push_control(
                            &events,
                            &next_id,
                            &port,
                            &format!("Bridge serial write failed: {err}"),
                        );
                        break;
                    }
                    let _ = serial.flush();
                }
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(err) if err.kind() == std::io::ErrorKind::TimedOut => {}
                Err(err) => {
                    push_control(
                        &events,
                        &next_id,
                        &port,
                        &format!("Bridge TCP read failed: {err}"),
                    );
                    client = None;
                }
            }
        }

        thread::sleep(Duration::from_millis(2));
    }
    push_control(&events, &next_id, &port, &format!("Bridge closed {port}"));
}

fn host_now_ns() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0)
}

fn push_control(
    events: &Arc<Mutex<VecDeque<SerialEvent>>>,
    next_id: &Arc<AtomicU64>,
    port: &str,
    text: &str,
) {
    push_event(
        events,
        next_id,
        port,
        SerialDirection::Control,
        SerialPayload::control(text),
    );
}

fn push_bytes(
    events: &Arc<Mutex<VecDeque<SerialEvent>>>,
    next_id: &Arc<AtomicU64>,
    port: &str,
    direction: SerialDirection,
    bytes: &[u8],
) {
    if bytes.is_empty() {
        return;
    }
    push_event(
        events,
        next_id,
        port,
        direction,
        SerialPayload::bytes(bytes),
    );
}

fn push_event(
    events: &Arc<Mutex<VecDeque<SerialEvent>>>,
    next_id: &Arc<AtomicU64>,
    port: &str,
    direction: SerialDirection,
    payload: SerialPayload,
) {
    let id = next_id.fetch_add(1, Ordering::Relaxed);
    let event = SerialEvent {
        id,
        port: port.to_string(),
        direction,
        host_time_ns: host_now_ns(),
        payload,
    };
    if let Ok(mut queue) = events.lock() {
        queue.push_back(event);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_events_queue_without_hardware() {
        let events = Arc::new(Mutex::new(VecDeque::new()));
        let next_id = Arc::new(AtomicU64::new(1));
        push_control(&events, &next_id, "COM5", "Bridge test");
        let queued = events.lock().unwrap();
        assert_eq!(queued.len(), 1);
        assert_eq!(queued[0].direction, SerialDirection::Control);
        assert!(queued[0].text().contains("Bridge test"));
    }
}
