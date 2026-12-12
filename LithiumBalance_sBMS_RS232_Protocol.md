# Lithium Balance s-BMS — BMCU RS232 Diagnostic / Configuration Protocol

*Reverse-engineered from `BMCU 6.18.0.hex` (PIC18F4680 application image, 0x1200–0xFFFF).*

The **RS232 port** is the BMCU's diagnostic and configuration link to the Windows
**Diagnostic Software 6.18.0 Pro** (the "s-BMS PC tool"). It is a point-to-point link to a
single PC and carries a superset of the slave-bus traffic: the PC can read and write the BMCU's
own registers, reach every slave board and the on-board measurement unit *through* the BMCU, set
the state of charge, and start a firmware update. The **RS485 port** is a separate, multi-drop
bus to the slave LMU boards and is documented in
[`LithiumBalance_sBMS_RS485_Protocol.md`](LithiumBalance_sBMS_RS485_Protocol.md).

This document assumes you have read the RS485 protocol document: the **frame format (§2)**,
**CRC (§3)** and **addressing (§4)** there are identical on this port and are only summarised
here. The focus below is on what is specific to the diagnostic port: the PC's address, how the
BMCU routes and answers PC frames, the status broadcast, the command/parameter message, the
configuration model, and firmware-update entry.

Confidence markers (same convention as the RS485 document):

- **[C]** confirmed directly from the disassembly (byte layout, constants, control flow)
- **[I]** inferred from how the firmware uses the data — verify on real hardware
- **[V]** verified against the running system (hardware capture / behaviour of the PC tool)

---

## 1. Physical layer  [C]

The BMCU has a **single PIC18 EUSART**. It is shared between the RS485 slave bus and the RS232
diagnostic bus; the firmware selects which transceiver the UART drives with a port pin
(see §1.1). Both buses therefore run at the same line settings:

| Item | Value | |
|---|---|---|
| Interface | RS232 (point-to-point to the PC; appears as a COM port) | [C] |
| UART | PIC18 EUSART, async, 8 data bits, no parity, 1 stop (8N1) | [C] |
| Baud rate | **38 400 baud** nominal (38 462 actual, +0.16 %). SPBRG = 25, BRGH = 1, BRG16 = 0, Fosc = 16 MHz | [C] |
| Character set | Printable ASCII, except for the 2 raw CRC bytes and the raw `CR` terminator | [C] |
| Flow control | None | [C] |

The PC tool's title bar shows e.g. *"Connected COM3"*; on the test bench the link was a USB-serial
adapter to this COM port. [V]

### 1.1 Bus selection on the BMCU (for reference)

The single EUSART is multiplexed onto the two buses by two pins. The exact board wiring can't be
fully determined from firmware alone — check it on the PCB — but the firmware's behaviour is:

| Pin | Behaviour in firmware | Reading |
|---|---|---|
| **RD3** | **Cleared** at the start of a frame destined for the PC (`p` status broadcasts, and while a valid PC frame addressed with `SRC = FE` is being serviced); **set** for normal slave-bus frames (routine at `0xFB0E`). | Selector between the **RS232 (diagnostic)** side and the **RS485 (slave)** side. RD3 low ⇒ RS232. [I] |
| **RC1** | Set high (with a ~50-cycle settle) before every transmission; cleared by the TX-complete ISR after the final `CR`, **except** for `p` frames and frames addressed to `0x21`, where it stays asserted. | RS485 transmit driver-enable (DE). Not needed on the point-to-point RS232 side, which is why `p` frames leave it asserted. [I] |

Because the RS232 link is point-to-point, there is no driver-enable turnaround and no bus
contention to arbitrate: the PC and the BMCU simply take turns (§6).

---

## 2. Frame format  [C]

**Identical to the RS485 port.** Every frame is:

```
+-----+--------+--------+-------------------+-------+-------+----+
| CMD | DEST   | SRC    | PAYLOAD (ASCII)   | CRC_H | CRC_L | CR |
| 1 B | 2 hex  | 2 hex  | 0 … ~90 chars     | raw   | raw   |0x0D|
+-----+--------+--------+-------------------+-------+-------+----+
```

| Field | Size | Encoding |
|---|---|---|
| `CMD` | 1 char | ASCII command letter (§5) |
| `DEST` | 2 chars | Destination address, ASCII hex |
| `SRC` | 2 chars | Source address, ASCII hex |
| `PAYLOAD` | variable | Command-specific; numbers are ASCII hex |
| `CRC_H`,`CRC_L` | 2 bytes | **Binary** CRC-16, high byte first (§3) |
| `CR` | 1 byte | `0x0D`, end of frame |

Notes that matter on the diagnostic port:

- The BMCU sends **one lone `CR` just before every frame** it transmits, to resync the receiver. [C]
- When receiving, the BMCU only starts a frame on one of the command letters **`w q r ! # a`**
  (parser at `0x9ED8`, comparison at `0x9F44`). Any other byte — including a stray `CR` or a
  `p`/`i`/`:` — is ignored until one of those appears. So the PC may freely prefix a `CR`. [C]
- The BMCU stores at most **90 payload characters**; its RX ring buffer is **100 bytes**
  (`0x578`, ISR at `0xDB76`). [C]
- The BMCU emits hex digits in **upper case**. The PC tool sends register addresses and the
  byte-count digit in **lower case** (e.g. `q01FE0e0E`, `w01FE046c…`); the BMCU and the slaves
  accept both cases. [V]

---

## 3. CRC  [C]

**Identical to the RS485 port.** CRC-16, polynomial **0xAC9A** (MSB-first, non-reflected),
init 0xFFFF, no reflection, no final XOR, over `CMD` through the last payload byte. Each of the
two CRC bytes equal to `0x00`, `0x0D` or `0x1B` is incremented by 1 before sending/compare, to
keep NUL, CR and ESC out of the frame. Table at flash `0x1B33`; CRC engine at `0xF1DE`, byte
fix-up at `0xF474`.

Reference implementation and `build()` helper: see RS485 document §3. The examples in this
document were generated with it; the CRC on `q01FE0e0E` is `7D 2C`, matching the RS485 document's
own example, so the two ports share one CRC exactly. [C]

---

## 4. Addressing from the PC's point of view  [C]

The address byte scheme is the same table as on the slave bus; what changes is that the PC is a
party on it:

| Address | Meaning on the diagnostic port |
|---|---|
| `0x00` | **The BMCU itself** (master). The PC addresses `DEST = 00` to read/write BMCU registers. The BMCU answers with `SRC = 00`. |
| `0x01`–`0x20` | **Slave LMU boards.** A PC frame to one of these is **forwarded** by the BMCU onto the RS485 bus unchanged (§5.3); the slave must reply to `DEST = FE` so the answer reaches the PC. |
| `0x21` | **On-board pack voltage / current unit** on the BMCU board (RS485 Appendix B). The PC can read/write it through the BMCU the same way as a slave. |
| `0xFE` | **The diagnostic PC tool.** Every frame the PC sends carries `SRC = FE`; every reply meant for the PC (and the `p` broadcast) is sent to `DEST = FE`. |
| `0xFF` | Broadcast (the BMCU also accepts it as addressed to itself). |

How the BMCU dispatches a received PC frame (parser `0x9ED8`–`0xA462`):

- `DEST = 00` (or `FF`) → **served locally** by the BMCU's own `q`/`w`/`a` server.
- `DEST` in `01…21` → **forwarded** onto the slave bus with the original `CMD`, `DEST`, `SRC`
  (= `FE`) and payload, and a freshly computed CRC; the slave's reply (addressed to `FE`) is
  relayed back out. [C][V]
- Any other `DEST` → the frame is dropped at the next `CR`.

> The BMCU answers `q`/`w` addressed to itself with the same `r`/`!`/`#` format a slave uses, so
> at frame level the BMCU's server and an LMU are interchangeable. [C]

---

## 5. Command set on the diagnostic port

`AAA` is a 12-bit register address (3 ASCII-hex chars). `N` is **one hex char equal to the byte
count minus 1** (`0` = 1 byte … `F` = 16 bytes). Each data byte is 2 hex chars.

### 5.1 PC → BMCU

| CMD | Name | Payload | Expected reply |
|---|---|---|---|
| `q` (0x71) | **Read registers** | `AAA N` | `r` frame |
| `w` (0x77) | **Write registers** | `AAA N` + (N+1)×`HH` | `!` (ACK) or `#` (NAK) |
| `a` (0x61) | **Command / parameter message** | `SSSS` sub-type + data (§5.4) | `r`/`!` depending on sub-type |

`q`/`w` with `DEST` in `01…21` are forwarded to the slave bus (§4); with `DEST = 00` they are
served by the BMCU itself (§7). `r` and `!`/`#` sent by the PC are accepted as frame starts by
the parser but are only meaningful when the PC is standing in for a node during a firmware
update bridge (§8).

### 5.2 BMCU → PC

| CMD | Name | Payload | Notes |
|---|---|---|---|
| `r` (0x72) | **Read response** | `AAA N` + (N+1)×`HH` | Answer to a `q`. `AAA N` echoes the request; then the data bytes. |
| `!` (0x21) | **ACK** | 1 char = the acknowledged command (`w`, `a`, …) | Ends a successful `w`/`a`. |
| `#` (0x23) | **NAK** | 1 char = rejected command + 1 char error code | Error codes: `'C'` (0x43) CRC error; `'D'` (0x44) request can't be served (register not handled, access locked, or forwarding disabled). The BMCU builds these at `0xA390`/`0xA4A0`. |
| `p` (0x70) | **Status broadcast** | ASCII-hex status fields (§6) | Periodic, to `DEST = FE`. |
| `d` (0x64) | **Debug / echo** | tool-specific | Emitted by the frame builder's debug path; not used in normal monitoring. [I] |

### 5.3 Forwarding (PC → slave, through the BMCU)  [C][V]

When the PC addresses a slave (`DEST` 01–20) or the on-board unit (`0x21`), the BMCU
re-transmits the frame on the RS485 bus **unchanged** — same `CMD`, `DEST`, `SRC = FE`, same
payload — with a recomputed CRC, and relays the reply back to the PC. The internal "forward"
handling is the `0x01` code described in RS485 §5.3. The slave must therefore **address its
reply to `FE`, not `00`**, or it never reaches the PC.

This is how the PC tool reaches the per-LMU **Local cell settings** registers (`q xx FE …` /
`w xx FE …`, RS485 §7.5) and the device-`0x21` diagnostic registers (RS485 Appendix B).

### 5.4 The `a` command (command / parameter message)  [C]

`a` carries a 4-hex-char sub-type, then sub-type-specific data. Handler at `0xA28A`.

| Sub-type | Payload after sub-type | Action | Confidence |
|---|---|---|---|
| `0001` | 1 data byte `HH` = SoC in % | **Set state of charge.** If the value is `0…100`, the BMCU overwrites its SoC (identifier **2021**) with it and recomputes the remaining charge as `capacity × SoC` (same code path as the CAN SoC-set in `0x119`, RS485 §7.6, routine `0xEF98`). Values ≥ 101 are ignored. | [C] / unit [V] |
| `0002` | 3 data bytes | Writes a 24-bit value into BMCU RAM `0x81:0x82:0x83` and raises internal action code `0xFD` (dispatcher `0xBAC2`). Meaning not traced — do not rely on it. | [I] |

Example — set SoC to 100 % (0x64) on the BMCU:

```
→ a 00 FE 0001 64     "a00FE000164" 37 92 0D
← ! FE 00 a           (ACK)
```

> Other `a` sub-types may exist in the PC tool. Only `0001` was traced end-to-end. Treat the
> rest as unknown until captured.

---

## 6. The `p` status broadcast  [C] layout partially [I]

The BMCU periodically pushes a `p` frame to the PC (`DEST = FE`, `SRC = 00`) as a heartbeat
carrying a snapshot of the pack. It is **output only** — the PC never sends `p`, and the BMCU's
parser does not accept `p` as a frame start. Builder at `0x92EE`.

The payload is a sequence of ASCII-hex fields assembled from the BMCU's live RAM mirrors. The
fields that are individually confirmed from the builder are:

| Field group | Source (BMCU RAM) | Content | Confidence |
|---|---|---|---|
| Error bitmap | `0xE4`–`0xE7` | 32-bit **error flags**, same bits as CAN identifier **2012** (`Error_Flags`, 0x201) | [C] |
| Warning bitmap | `0x39`–`0x3B` | 24-bit **warning flags** | [C] |
| Pack capacity | EEPROM `0xEC`/`0xED` | configured capacity (identifier for `Amp_H` scaling) | [C] |
| SoC | `0xFD` | state of charge % (identifier **2021**) | [C] |
| Current / accumulator | `0x1F5` (4 nibbles), `0x1F6` (4 nibbles) | pack current / coulomb-count-related values | [I] |
| Voltages | `0x3F:0x40`, `0x41:0x42`, `0x54`, `0x55`, `0x4A`, … | pack / cell summary values | [I] |

The **exact field order, widths and scaling of the `p` payload were not fully resolved from the
builder** (the hex-append helper `0xF184` reuses the value/length registers in a way that is easy
to misread statically). The field *meanings* above are reliable; the precise byte layout should
be confirmed by capturing real `p` frames on the COM port. For monitoring, the CAN bus
(documented in `Battery_canbus_protocol.html`) carries the same quantities in a fully specified
layout and is the better source for exact values.

The displayed fields in the PC tool's **Status / Pack data** panel (SoC, Current, Voltage,
highest/lowest/average cell, highest/lowest/average temperature, System status text, Errors /
Warnings counts) are populated from this broadcast plus `q` reads of the BMCU's live registers. [V]

---

## 7. BMCU register / data-identifier model (`q`/`w` to `DEST = 00`)  [C] / [I]

The BMCU exposes a **12-bit register space** to the PC, addressed exactly like a slave's. It is
organised the same way as an LMU's map (RS485 §7):

- **Live / measured values** live in the high register range (around `0x7D0`+), mirroring the
  internal "data identifier" table (identifiers **2000–2122**). These are read-only to the PC.
  The identifier ↔ quantity mapping is the one in `Battery_canbus_protocol.html` (e.g. 2008
  `Pack_Voltage`, 2010 `Pack_Current`, 2021 `SoC`, 2000/2002 cell max/min, 2012 `Error_Flags`).
  [C] for the model; [I] for the exact register number of each identifier — confirm by capture.
- **Configuration parameters** live in the low register range and are backed by non-volatile
  storage (EEPROM / on-board DataFlash). These are the values behind the PC tool's
  **System settings**, **I/O settings**, **Battery Model**, **Auto off** and **OCV Model** tabs.
  The CAN document references several by their storage offset — capacity `0xEC`, pack-voltage
  gain `0xB6`, charge/discharge current limits `0x17C`/`0x17E`, contactor-open timeout
  "parameter 559". The PC reaches them with `q 00 FE …` / `w 00 FE …`. [C] model / [I] map.

**Per-LMU configuration** (the **Local cell settings** tab) is *not* in the BMCU's own space: the
PC reads/writes it on each LMU via forwarded `q xx FE …` / `w xx FE …` frames. That register map
(`0x000`–`0x0EE`: boot/firmware version, cell enables, limits, battery-NTC enables, serial
number) is fully documented in **RS485 §7.5**. Device `0x21` has its own diagnostic registers in
**RS485 Appendix B**.

### 7.1 Access gating ("Password OK")  [C]

Some BMCU registers are only served once the tool has authenticated (the PC tool shows
*"Password OK"* in its status bar). The firmware keeps an access/lock state in a dedicated
register and in on-board DataFlash. Two registers are **always readable even while locked** so
the tool can probe the connection and the lock state:

- `0x7FC` — single-byte read, served unconditionally while locked (`q 00 FE 7FC 0`).  [C]
- `0xCD8` — served while locked only under an additional decode condition in the handler
  (`q 00 FE CD8 …`); not a plain always-on read.  [C]

Whether a PC frame is served at all is decided by an **access/lock state** the handler reads at
the start of each PC-originated frame (`SRC = FE`): when it is non-zero the frame is served
normally, when it is zero only the exempt registers above are. This is the state the PC tool's
*"Password OK"* indicator reflects. A `q`/`w` to a protected register while locked is answered
with a `#` NAK, error code `'D'`. The exact unlock exchange (the *Password* menu in the tool) is
handled through the `a`/`w` command path and a code compared against on-board storage; the
comparison itself was **not** reversed. Treat the unlock sequence as unknown. [I]

### 7.2 Example BMCU reads

```
→ q 00 FE 7FC 0        "q00FE7FC0"  (read access/lock register, 1 byte)
← r FE 00 7FC 0 HH     (BMCU → PC)

→ q 00 FE 7D0 F        "q00FE7D0F"  (read 16 bytes of the live-value block)
← r FE 00 7D0 F + 16 B
```

*(Register numbers in these examples follow the slave-bus layout; verify the exact BMCU
addresses against a capture before relying on them.)*

---

## 8. Firmware update and transparent bridge (from the PC)  [C]

The PC starts a firmware update over this port. It is selected by a BMCU mode variable and is not
part of normal operation (mode machine around `0x42E0`–`0x4528`, bridge loop `0x44E2`). The full
slave/`0x21` bootloader-entry sequences are in **RS485 §8 / Appendix B**; what the PC does on the
RS232 side is:

1. The PC commands the BMCU into update mode (via the command path). The BMCU puts the target
   into its bootloader:
   - **Slaves (mode 3):** for each address, lone `CR` then `i F0 00 <addr>`; on ACK,
     `w <addr> 00 002 0 AC`; if the `i` is not ACKed (module already in bootloader), a `:` boot
     packet instead.
   - **Device 0x21 (mode 2):** `w 21 00 002 0 AC`, then 4 × `ESC` (0x1B).
2. The BMCU then becomes a **transparent byte bridge**: every byte received from the PC is
   echoed straight to the TX line, so the PC's updater talks directly to the target bootloader
   (loop at `0x44E2`, which copies `RCREG → TXREG`).
3. **Three consecutive `ESC` bytes (0x1B 0x1B 0x1B)** from the PC end bridge mode and **reset the
   BMCU** (`RESET` at `0x4524`). The frame builder's `0xF6F6` path emits exactly three `ESC`
   bytes when the BMCU itself wants to leave the bridge.

During the bridge the BMCU drives the RS485 DE pin (RC1) to pass the PC's bytes onto whichever
bus the target is on, and selects the bus with RD3 as in §1.1.

---

## 9. Transaction rules on the diagnostic port  [C]

- **The PC is the initiator.** The BMCU only answers `q`/`w`/`a` it receives, and otherwise
  speaks on its own schedule (the `p` broadcast).
- **Timing.** Internally the firmware uses the same 10 ms tick, 140 ms reply timeout and
  3-attempt retry policy for the slave transactions it performs on the PC's behalf (RS485 §6).
  The PC tool should allow for that latency when it addresses a slave through the BMCU: a round
  trip is PC → BMCU → slave → BMCU → PC.
- **Pacing.** The BMCU will not start transmitting a new frame until the previous one has fully
  left the UART. On this point-to-point link there is no bus-arbitration delay.

---

## Appendix A — BMCU-side implementation references (diagnostic path)

| Function | Address |
|---|---|
| UART init (38.4 kbaud, 8N1, RX interrupt) | `0xF5A2` |
| RX ISR → ring buffer `0x578` (100 B) | `0xDB76` |
| TX ISR (stops after `CR`; RC1/RD3 handling) | `0x1A6E` |
| RD3 bus-select (RS232 vs RS485) | `0xFB0E` |
| RC1 driver-enable + settle | `0xFA80` |
| Frame builder (`q w a r ! # d p : 0x01`) | `0x9012` |
| `p` status-broadcast builder | `0x92EE` |
| Frame parser / command dispatch (start chars `w q r ! # a`) | `0x9ED8`–`0xA462` |
| BMCU self `w` server | `0xA0B4` |
| BMCU self `q` server (incl. always-readable `0x7FC`, `0xCD8`) | `0xA1B4` |
| `a` command handler (sub-type `0001` = set SoC) | `0xA28A` |
| NAK builders (`'C'` CRC, `'D'` can't-serve) | `0xA390` / `0xA4A0` |
| Forward to slave bus (`SRC = FE` routing) | parser `0xA0A8`+ / builder `0x9176` |
| CRC-16 / CRC byte fix-up | `0xF1DE` / `0xF474` |
| Hex encode (append) / decode | `0xF184` / `0xDD30` |
| SoC set (capacity × SoC → remaining charge) | `0xEF98` |
| Firmware-update mode machine / transparent bridge | `0x42E0`–`0x4528` |
| Three-`ESC` bridge exit + BMCU reset | `0xF6F6` / `0x4524` |

## Appendix B — Worked example frames

All CRCs below are correct for the bytes shown (generated with the §3 reference implementation).
Lower-case register/addr digits are used where the PC tool uses them.

```
Set SoC = 100 %:
→ a 00 FE 0001 64     61 30 30 46 45 30 30 30 31 36 34   37 92   0D

Read BMCU access/lock register 0x7FC (1 byte):
→ q 00 FE 7FC 0       (hex)                               ..      0D

Read device 0x21 (on-board pack unit) config at 0x000, through the BMCU:
→ q 21 FE 0000        71 32 31 46 45 30 30 30 30         DA F2   0D

Read LMU 1 serial number (forwarded; reply comes back to FE):
→ q 01 FE 0e0E        71 30 31 46 45 30 65 30 45         7D 2C   0D
← r FE 01 0e0E + 15 B  (slave → FE → PC)

Enter device-0x21 bootloader (start of a 0x21 firmware update):
→ w 21 00 002 0 AC    (then 4 × ESC)                      ..      0D
```

---

## Notes on completeness and how to verify

- The **frame format, CRC, addressing, forwarding, the `a 0001` SoC-set, the `#` error codes,
  the always-readable registers `0x7FC`/`0xCD8`, and the firmware-update bridge** are confirmed
  from the disassembly (and, where marked [V], from the running system / the PC tool).
- The **exact `p`-frame byte layout** and the **precise register numbers of the BMCU's own live
  values and configuration parameters** are the least certain parts. The data identifiers and
  their meanings are known (`Battery_canbus_protocol.html`); their RS232 register addresses and
  the `p` field order should be pinned down by capturing COM-port traffic from the real BMCU +
  PC tool. A serial capture while clicking **Read** on each tab, and while the Status panel
  updates, will resolve both quickly.
- Nothing here depends on secrets: the password/unlock exchange itself was deliberately **not**
  reversed and is marked unknown.
