"""Fake BMCU RS232 port on a pty, to try sbms-monitor without the bike.

Answers the PC's forwarded `q xx FE ...` reads with the slave simulator's model (replies go to
FE), sends a `p` broadcast every second, and repeats this fault script every 60 s:
  10..20 s  LMU 3 offline (stale after 5 s)
  25..30 s  LMU 5 NAKs
  32..34 s  LMU 6 bad CRC
  36..40 s  BMCU refuses (#FE00qD) everything
  always    LMU 1 cell 2 not fitted, LMU 2 cell 4 fault, LMU 4 cell 8 flagged

Usage: python3 sbms_monitor/fake_bmcu.py [traffic log file]
Prints the pty path to pass to `--port`.
"""
import math
import os
import select
import sys
import time
import tty

sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), ".."))
from slave_sim.sbms_protocol import FrameParser, build
from slave_sim.slave_model import Bus

log = open(sys.argv[1] if len(sys.argv) > 1 else os.devnull, "w", buffering=1)
mfd, sfd = os.openpty()
tty.setraw(mfd)
tty.setraw(sfd)
print(os.ttyname(sfd), flush=True)

bus = Bus(10)
bus.preaddress()
bus.slaves[0].cell_codes[1] = "not fitted"
bus.slaves[1].cell_codes[3] = "fault"
bus.slaves[3].cell_codes[7] = "flagged"

parser = FrameParser()
t0 = time.time()
next_p = 0.0


def wave(t):
    for s in bus.slaves:
        for c in range(8):
            g = s.index * 8 + c
            s.cells[c] = 3300 + 4 * (g - 40) + 15 * math.sin(2 * math.pi * t / (8 + g % 5) + g)


def write(data):
    os.write(mfd, b"\r" + data)
    log.write(f"{time.time() - t0:7.3f} TX {data!r}\n")


while True:
    t = time.time() - t0
    phase = t % 60
    bus.slaves[2].online = not (10 <= phase < 20)
    bus.slaves[4].nak = 25 <= phase < 30
    bus.slaves[5].bad_crc = 32 <= phase < 34
    refuse = 36 <= phase < 40
    wave(t)
    if t >= next_p:
        next_p += 1.0
        write(build("p", 0xFE, 0x00, "00000000000000000064"))
    r, _, _ = select.select([mfd], [], [], 0.02)
    if not r:
        continue
    try:
        data = os.read(mfd, 256)
    except OSError:
        continue  # no reader on the other side yet
    for kind, f in parser.feed(data):
        if kind != "frame":
            continue
        log.write(f"{t:7.3f} RX {f.raw!r} crc_ok={f.crc_ok}\n")
        if refuse:
            write(build("#", 0xFE, 0x00, f.cmd + "D"))
            continue
        rep = bus.handle(f)
        if rep.data:
            time.sleep(0.03)  # BMCU forwarding + slave reply latency
            os.write(mfd, b"\r" + rep.data)
            log.write(f"{t:7.3f} TX {rep.data!r}\n")
