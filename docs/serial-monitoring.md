# Host serial monitoring

LogicView can record host serial traffic (COM / USB-serial) on the same time
axis as a logic capture for command→pin and command→reply delay diagnostics.

This is **not** the UART decoder that runs on probed TX/RX samples. Pin
decoders are unchanged.

## Timing and latency

Sniff / bridge timestamps mark when the **host finished the I/O request**, not
the UART start bit on the wire. USB-serial stacks commonly add a **fraction of a
millisecond to a few milliseconds** of latency between the electrical edge and
the host completion time.

Practical workflow:

1. Label the command from sniffed/bridged bytes (host time).
2. Use a probed logic edge as the electrical time.
3. Measure command→edge and command→reply with the serial measurement tools.
   Cursor pairs still measure the same span.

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

## Capture modes

| Mode | Meaning |
|------|---------|
| **Injector / demo** | In-process source for tests and demos. No hardware or driver. Run with `demo-serial` seeds visible CMD/ACK traffic. |
| **Bridge (virtual port)** | **Working capture path today.** LogicView **opens** the real COM/TTY and listens on a local TCP endpoint. The other program connects to that TCP end (or any TCP↔COM redirector). LV forwards bytes both ways and logs Sent/Received. **This is not passive sniff.** |
| **Passive sniff** | Eltima Advanced Serial Port Monitor–style spy: a **signed kernel filter driver** copies IRPs without exclusive `CreateFile`. This build does **not** ship an unsigned/bundled driver. Without a driver, passive mode is unavailable — use Bridge instead (UI explains this; empty spy lanes are not left silent). |

### Windows: how to capture like Eltima Spy (via Bridge)

1. In Device Manager, note the COM port (e.g. `COM5`).
2. **Close** any other app that has opened that COM exclusively.
3. In LogicView’s device menu, check the COM under **Sniff serial port** (it becomes `serial:COM5`). Mode defaults to **Bridge**.
4. Optionally keep a logic pod/demo selected for time-aligned edges.
5. Press **Run**. Status shows `Bridge TCP: tcp://127.0.0.1:#####`.
6. Point the *other* program at that TCP endpoint (native TCP client, or a
   TCP↔COM redirector such as hub4com/com0com if the app only speaks COM).
7. TX/RX bursts appear on the waveform lanes, aligned with `capture_origin`.
8. Use Triggers → **Trigger on serial value** for pattern traps; Measure →
   command→edge when a logic channel is present.

Passive Eltima-style spy (no exclusive open) remains the filter-driver path for
later; Bridge is the supported end-to-end capture until that signed driver exists.

### Platform backends

- **Injector** — fully implemented; workspace tests and demo Run seed traffic.
- **Linux** — `/dev/ttyUSB*`, `ttyACM*`, `ttyS*` discovery; Bridge opens the TTY
  + local TCP; observe/usbmon passive hooks remain stubbed.
- **Windows** — SetupAPI COM enumeration without opening ports for listing;
  Bridge opens the COM + local TCP for capture; filter-driver event stream is
  defined for a future signed driver. PortMon is **not** claimed on 64-bit Windows.

## Trigger on serial value

In the Triggers panel, enable **Trigger on serial value** and enter a text or
hex pattern (`CMD`, `A0-10-5A`). Capture arms, waits in `waiting_trigger` until
a matching sent/received burst arrives, then marks the trigger and continues.
The match is aligned to the pre-trigger position using the existing
`capture_origin` rules. The injector demo path can fire the trap without a real
COM port.

## Persistence and export

Serial events are stored optionally in `.lvcap` as `serial/log.json`. Older
captures without that member still open. Reloading restores lanes and
measurement inputs. CSV export appends a serial-event section.

Serial bytes are **not** written into `LogicStore`.

## MCP

- `list_serial_ports` — discover host ports (plus the injector demo port).
- `read_serial_events` — read the session log with annotation-style filters
  (`session`, `port`, `direction`, sample `start`/`end`, `offset`, `limit`).
