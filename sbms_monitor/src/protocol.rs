//! Cell-voltage reads through the BMCU's RS232 diagnostic port.
//!
//! The PC (address `FE`) sends `q <lmu> FE 7D0 F`; the BMCU forwards it unchanged onto the
//! slave bus and relays the LMU's `r FE <lmu> 7D0 F` + 16 bytes back
//! (`LithiumBalance_sBMS_RS232_Protocol.md` §4, §5.3). The 16 bytes are 8 × uint16 big-endian
//! cell voltages in mV, with the value codes of the RS485 document §7.1.
//!
//! Framing and CRC come from `bridge-core` (`firmware/core/src/sbms.rs`).

use bridge_core::CELLS_PER_LMU;
use bridge_core::sbms::{CR, Frame, FrameBuf, hex_value};

/// Address of the diagnostic PC on the s-BMS bus.
pub const PC: u8 = 0xFE;
/// Address of the BMCU itself; it signs the NAKs it sends on its own behalf.
pub const BMCU: u8 = 0x00;
/// `AAA N` of the cell read: registers `0x7D0`–`0x7DF`, 16 bytes.
const CELL_READ: &[u8] = b"7D0F";

/// One cell reading, decoded from its raw register value (RS485 doc §7.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cell {
    /// A normal reading, in mV.
    Mv(u16),
    /// `0x2000`: the cell input is not fitted / unused.
    NotFitted,
    /// `0x4000`: the LMU reports a measurement fault.
    Fault,
    /// Bit 15 set: a flagged/invalid reading; the value (mV) is in the lower 15 bits.
    Flagged(u16),
}

impl Cell {
    pub fn from_raw(raw: u16) -> Self {
        match raw {
            0x2000 => Cell::NotFitted,
            0x4000 => Cell::Fault,
            r if r & 0x8000 != 0 => Cell::Flagged(r & 0x7FFF),
            r => Cell::Mv(r),
        }
    }

    /// The voltage in mV, if the reading carries one (as the BMCU uses it for min / max).
    pub fn mv(self) -> Option<u16> {
        match self {
            Cell::Mv(v) | Cell::Flagged(v) => Some(v),
            Cell::NotFitted | Cell::Fault => None,
        }
    }
}

pub type Cells = [Cell; CELLS_PER_LMU];

/// The request for the 8 cell voltages of an LMU, with a leading lone `CR` to resync the
/// BMCU's receiver (RS232 doc §2: the BMCU ignores it).
pub fn cell_request(lmu: u8) -> Vec<u8> {
    let mut f = FrameBuf::new(b'q', lmu, PC);
    f.push_str(CELL_READ);
    let mut out = vec![CR];
    out.extend_from_slice(f.finish());
    out
}

/// A reply to [`cell_request`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reply {
    Cells(Cells),
    /// `#` frame: `cmd` is the rejected command, `code` is `'C'` (CRC error) or `'D'` (request
    /// can't be served: register not handled, BMCU locked, or forwarding disabled).
    Nak {
        from: u8,
        cmd: u8,
        code: u8,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplyError {
    /// Some other frame on the port: a `p` broadcast, or a reply from another node.
    NotForUs,
    /// The reply is addressed to us but its CRC is wrong.
    BadCrc,
    /// The reply is addressed to us but its payload isn't a cell read.
    Malformed,
}

/// Decode `f` as the answer to the cell read of `lmu`.
///
/// NAKs are accepted from the LMU and from the BMCU, which refuses PC frames itself when it
/// can't forward them (RS232 doc §5.2, §7.1).
pub fn decode_reply(f: &Frame<'_>, lmu: u8) -> Result<Reply, ReplyError> {
    let ours = f.dest == PC
        && match f.cmd {
            b'r' => f.src == lmu,
            b'#' => f.src == lmu || f.src == BMCU,
            _ => false,
        };
    if !ours {
        return Err(ReplyError::NotForUs);
    }
    if !f.crc_ok {
        return Err(ReplyError::BadCrc);
    }
    let p = f.payload;
    if f.cmd == b'#' {
        return match p {
            [cmd, code, ..] => Ok(Reply::Nak { from: f.src, cmd: *cmd, code: *code }),
            _ => Err(ReplyError::Malformed),
        };
    }
    if p.len() != CELL_READ.len() + 4 * CELLS_PER_LMU || !p[..4].eq_ignore_ascii_case(CELL_READ) {
        return Err(ReplyError::Malformed);
    }
    let mut cells = [Cell::NotFitted; CELLS_PER_LMU];
    for (cell, hex) in cells.iter_mut().zip(p[4..].as_chunks::<4>().0) {
        *cell = Cell::from_raw(hex_value(hex).ok_or(ReplyError::Malformed)?);
    }
    Ok(Reply::Cells(cells))
}

/// Text for a NAK error code.
pub fn nak_reason(code: u8) -> &'static str {
    match code {
        b'C' => "CRC error",
        b'D' => "request refused (BMCU locked or forwarding disabled?)",
        _ => "unknown error code",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bridge_core::sbms::{crc, parse};

    /// Build a complete frame (body + CRC + CR) the way a node would send it.
    fn frame(body: &[u8]) -> Vec<u8> {
        let mut v = body.to_vec();
        v.extend_from_slice(&crc(body));
        v.push(CR);
        v
    }

    #[test]
    fn request_for_lmu_1() {
        let mut want = vec![CR];
        want.extend_from_slice(&frame(b"q01FE7D0F"));
        assert_eq!(cell_request(1), want);
    }

    #[test]
    fn request_for_lmu_10_uses_hex_address() {
        assert!(cell_request(10).starts_with(b"\rq0AFE7D0F"));
    }

    /// The reply of RS485 doc §7.4, as an LMU sends it back to the PC.
    #[test]
    fn decodes_cell_reply() {
        let raw = frame(b"rFE017D0F0CE40CE60CE10CE80CE20CE30CE50CE7");
        let f = parse(&raw).unwrap();
        let mv = [3300, 3302, 3297, 3304, 3298, 3299, 3301, 3303].map(Cell::Mv);
        assert_eq!(decode_reply(&f, 1), Ok(Reply::Cells(mv)));
    }

    #[test]
    fn accepts_lower_case_echo() {
        let raw = frame(b"rFE027d0f0CE40CE60CE10CE80CE20CE30CE50CE7");
        assert!(matches!(decode_reply(&parse(&raw).unwrap(), 2), Ok(Reply::Cells(_))));
    }

    #[test]
    fn value_codes() {
        let raw = frame(b"rFE017D0F200040008CE40CE4000000000FFF7FFF");
        let Ok(Reply::Cells(c)) = decode_reply(&parse(&raw).unwrap(), 1) else { panic!() };
        assert_eq!(c[0], Cell::NotFitted);
        assert_eq!(c[1], Cell::Fault);
        assert_eq!(c[2], Cell::Flagged(3300));
        assert_eq!(c[3], Cell::Mv(3300));
        assert_eq!(c[2].mv(), Some(3300));
        assert_eq!(c[0].mv(), None);
        assert_eq!(c[1].mv(), None);
    }

    #[test]
    fn reply_from_other_lmu_or_broadcast_is_ignored() {
        let raw = frame(b"rFE027D0F0CE40CE60CE10CE80CE20CE30CE50CE7");
        assert_eq!(decode_reply(&parse(&raw).unwrap(), 1), Err(ReplyError::NotForUs));
        let raw = frame(b"r00017D0F0CE40CE60CE10CE80CE20CE30CE50CE7");
        assert_eq!(decode_reply(&parse(&raw).unwrap(), 1), Err(ReplyError::NotForUs));
        let raw = frame(b"pFE000000000000000032");
        assert_eq!(decode_reply(&parse(&raw).unwrap(), 1), Err(ReplyError::NotForUs));
    }

    #[test]
    fn bad_crc() {
        let mut raw = frame(b"rFE017D0F0CE40CE60CE10CE80CE20CE30CE50CE7");
        let n = raw.len();
        raw[n - 2] ^= 0x01;
        assert_eq!(decode_reply(&parse(&raw).unwrap(), 1), Err(ReplyError::BadCrc));
    }

    #[test]
    fn short_or_wrong_register_is_malformed() {
        let raw = frame(b"rFE017D0F0CE40CE6");
        assert_eq!(decode_reply(&parse(&raw).unwrap(), 1), Err(ReplyError::Malformed));
        let raw = frame(b"rFE017E0F0CE40CE60CE10CE80CE20CE30CE50CE7");
        assert_eq!(decode_reply(&parse(&raw).unwrap(), 1), Err(ReplyError::Malformed));
        let raw = frame(b"rFE017D0F0CE40CE60CE10CE80CE20CE30CE50CEX");
        assert_eq!(decode_reply(&parse(&raw).unwrap(), 1), Err(ReplyError::Malformed));
    }

    #[test]
    fn naks_from_lmu_and_bmcu() {
        let raw = frame(b"#FE00qD");
        assert_eq!(decode_reply(&parse(&raw).unwrap(), 3), Ok(Reply::Nak { from: BMCU, cmd: b'q', code: b'D' }));
        let raw = frame(b"#FE03qC");
        assert_eq!(decode_reply(&parse(&raw).unwrap(), 3), Ok(Reply::Nak { from: 3, cmd: b'q', code: b'C' }));
        let raw = frame(b"#FE04qC");
        assert_eq!(decode_reply(&parse(&raw).unwrap(), 3), Err(ReplyError::NotForUs));
    }
}
