# sBMS cell monitor

Linux GUI that reads the voltages of all 80 cells (10 LMUs × 8) through the **RS232 diagnostic
port of the BMCU**, the port the Windows *Diagnostic Software* uses. The protocol is described in
[`../LithiumBalance_sBMS_RS232_Protocol.md`](../LithiumBalance_sBMS_RS232_Protocol.md).

## Run
    cd sbms_monitor
    cargo run --release -- --port /dev/ttyUSB0

Wire a USB-RS232 adapter to the BMCU's diagnostic port (38400 8N1, no flow control). Without
`--port`, type or pick the port in the toolbar and click **Connect**. The user must be in the
`dialout` group.

Options: `--lmus N` polls LMUs 1…N (default 10), `--interval-ms T` starts a sweep over all LMUs
at most every T ms (default 250, so as not to load the BMCU, which forwards our reads between its
own polls of the slave bus).

## How it reads the cells
For each LMU, the PC (address `FE`) sends `q <lmu> FE 7D0 F`. The BMCU forwards it onto the slave
bus unchanged, and relays the LMU's reply `r FE <lmu> 7D0 F` + 8 × uint16 big-endian mV back
(RS232 doc §4, §5.3; register map in the RS485 doc §7). The next request goes out when the reply
arrives, or after 500 ms. Framing and CRC are shared with the interface-board firmware
(`bridge-core`, [`../firmware/core/src/sbms.rs`](../firmware/core/src/sbms.rs)).

The BMCU's `p` status broadcasts are counted but not decoded: their layout isn't known yet.

## Window
- **Toolbar**: port, Connect / Disconnect, link state, and counters (requests, replies,
  timeouts, CRC errors, malformed replies, NAKs, `p` frames, other frames, duration of the last
  sweep). A NAK shows in orange for 10 s. `#…D` from the BMCU (`SRC 00`) means it refused the
  request: it may be locked (the *Password* of the Windows tool, RS232 doc §7.1).
- **Table**: one row per LMU, one column per cell, in V. Hover for the global cell number.
  Pack minimum in blue, maximum in red. `n/f` = not fitted (`0x2000`), `FAULT` = measurement
  fault (`0x4000`), orange `3.301!` = flagged reading (bit 15). An LMU without a reply for 5 s
  is greyed out and left out of the summary. The checkbox shows or hides the LMU's cells on the
  plot.
- **Summary**: min and max (with cell number), Δ, average, sum and number of cells counted.
- **Plot**: voltage vs time over the last 30 s, one curve per cell, one colour per LMU. Hover a
  curve to see the cell and value; the cell is also highlighted in the table, and hovering a
  table cell highlights its curve.

## Tests
    cargo test                                   # framing, value codes, history, pack stats
    python3 fake_bmcu.py /tmp/fake_bmcu.log      # fake BMCU on a pty: prints /dev/pts/N
    cargo run -- --port /dev/pts/N

[`fake_bmcu.py`](fake_bmcu.py) answers the forwarded reads with the slave simulator's model
([`../slave_sim/`](../slave_sim/)), sends `p` frames, and every 60 s takes LMU 3 offline, makes
LMU 5 NAK, LMU 6 send bad CRCs and the BMCU refuse everything, to show each case in the window.

## Not verified on the bike yet
Whether the BMCU forwards reads from the PC while it is locked (no password entered) is not known
(RS232 doc §7.1). If every request gets `NAK 'qD' from BMCU`, that is the likely cause.
