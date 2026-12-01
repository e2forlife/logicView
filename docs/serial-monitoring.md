# Host serial monitoring

LogicView can record host serial traffic (COM / USB-serial) that another program
already owns, on the same time axis as a logic capture. Use it for
command→pin and command→reply delay diagnostics.

This is **not** the UART decoder that runs on probed TX/RX samples. Pin
decoders are unchanged.

## Timing and latency

Sniff timestamps mark when the **host finished the I/O request**, not the UART
start bit on the wire. USB-serial stacks commonly add a **fraction of a
millisecond to a few milliseconds** of latency between the electrical edge and
the host completion time.

Practical workflow:

1. Label the command from sniffed bytes (host time).
2. Use a probed logic edge as the electrical time.
3. Measure command→edge and command→reply with the serial measurement tools.
   Cursor pairs still measure the same sample span.

Sample placement:

```text
sample = (host_time - capture_origin) × sample_rate_hz
```

`capture_origin` is the start of the record including the pre-trigger
interval. It is set when capture **arms**. Repeat and loop each get their own
origin. Events outside the retained record stay in the serial log but are not
drawn on the waveform.

## Selecting sniff ports and devices

Serial sniffers are a **device type** in the device selection dropdown (alongside
pods and demos). Available ports are listed under **Sniff serial port**; green
checks mark the current selection, and selection may be empty. Checking a port
adds that sniffer as a session device and places its **TX host / RX host** lanes
on the waveform immediately.

## Trigger on serial value

In the Triggers panel, enable **Trigger on serial value** and enter a text or
hex pattern (`CMD`, `A0-10-5A`). Capture arms, waits in `waiting_trigger` until
a matching sent/received burst arrives, then marks the trigger and continues.
The match is aligned to the pre-trigger position using the existing
`capture_origin` rules. The injector demo path can fire the trap without a real
COM port.

## Modes

| Mode | Meaning |
|------|---------|
| **Injector / demo** | In-process source for tests and demos. No hardware or driver. |
| **Passive sniff** | Observe without locking out the owner (no exclusive `CreateFile` on Windows; no second read that consumes the queue on Linux). |
| **Virtual port** | Explicit PTY / virtual COM forwarder. The other app must open the virtual side. This is **not** passive sniff; the UI labels it clearly. |

### Platform backends

- **Injector** — fully implemented; used by workspace tests and the Measure panel demo button.
- **Linux** — port discovery is present; process-observe / usbmon hooks are stubbed. Virtual-port (PTY) mode is explicit and stubbed until wired.
- **Windows** — enumerates every COM port Windows exposes (SetupAPI via `serialport`: CDC, FTDI, CP210x, CH340, motherboard UART, etc.) **without opening** the port, so Device Manager ports appear as selectable `serial:COM…` devices even when another app owns them. Passive signed filter driver is still required for passive byte capture; without it the UI lists the port, places TX/RX lanes, and reports that sniff is unavailable. This build does **not** ship an unsigned/bundled kernel driver and does **not** claim Sysinternals PortMon works on 64-bit Windows.

## Persistence and export

Serial events are stored optionally in `.lvcap` as `serial/log.json`. Older
captures without that member still open. Reloading restores lanes and
measurement inputs. CSV export appends a serial-event section.

Serial bytes are **not** written into `LogicStore`.

## MCP

- `list_serial_ports` — discover host ports (plus the injector demo port).
- `read_serial_events` — read the session log with annotation-style filters
  (`session`, `port`, `direction`, sample `start`/`end`, `offset`, `limit`).
