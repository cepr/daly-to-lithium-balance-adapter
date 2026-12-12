//! Serial worker: polls the cells of every LMU through the BMCU, one request at a time.

use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use bridge_core::sbms::{Receiver, parse};
use eframe::egui;
use serialport::{ClearBuffer, DataBits, FlowControl, Parity, SerialPort, StopBits};

use crate::model::{LinkState, Model};
use crate::protocol::{Reply, ReplyError, cell_request, decode_reply, nak_reason};

/// 38 400 baud 8N1, no flow control (RS232 doc §1).
const BAUD: u32 = 38_400;
/// Wait for a reply. A forwarded read goes PC → BMCU → LMU → BMCU → PC, and the BMCU allows the
/// LMU 140 ms per attempt (RS232 doc §9).
const REPLY_TIMEOUT: Duration = Duration::from_millis(500);
/// Read timeout of the port, so the stop flag is checked often.
const READ_TIMEOUT: Duration = Duration::from_millis(20);

pub struct Link {
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl Link {
    /// Open `port` and poll LMUs 1…`n_lmu`, starting a new sweep at most every `interval`.
    pub fn start(port: String, n_lmu: u8, interval: Duration, model: Arc<Mutex<Model>>, ctx: egui::Context) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let worker = Worker { model, ctx, stop: stop.clone(), rx: Receiver::new() };
        let handle = thread::Builder::new()
            .name("serial".into())
            .spawn(move || worker.run(&port, n_lmu, interval))
            .expect("spawn serial thread");
        Self { stop, handle: Some(handle) }
    }

    pub fn is_running(&self) -> bool {
        self.handle.as_ref().is_some_and(|h| !h.is_finished())
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

struct Worker {
    model: Arc<Mutex<Model>>,
    ctx: egui::Context,
    stop: Arc<AtomicBool>,
    rx: Receiver,
}

impl Worker {
    fn model(&self) -> std::sync::MutexGuard<'_, Model> {
        self.model.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn set_state(&self, state: LinkState) {
        self.model().link = state;
        self.ctx.request_repaint();
    }

    fn run(mut self, name: &str, n_lmu: u8, interval: Duration) {
        let port = serialport::new(name, BAUD)
            .data_bits(DataBits::Eight)
            .parity(Parity::None)
            .stop_bits(StopBits::One)
            .flow_control(FlowControl::None)
            .timeout(READ_TIMEOUT)
            .open();
        let mut port = match port {
            Ok(p) => p,
            Err(e) => return self.set_state(LinkState::Error(format!("{name}: {e}"))),
        };
        let _ = port.clear(ClearBuffer::All);
        {
            let mut m = self.model();
            m.clear();
            m.link = LinkState::Polling(name.to_owned());
        }
        match self.poll(&mut *port, n_lmu, interval) {
            Ok(()) => self.set_state(LinkState::Disconnected),
            Err(e) => self.set_state(LinkState::Error(format!("{name}: {e}"))),
        }
    }

    fn poll(&mut self, port: &mut dyn SerialPort, n_lmu: u8, interval: Duration) -> io::Result<()> {
        while !self.stop.load(Ordering::Relaxed) {
            let sweep = Instant::now();
            for lmu in 1..=n_lmu {
                if self.stop.load(Ordering::Relaxed) {
                    return Ok(());
                }
                self.transact(port, lmu)?;
            }
            self.model().stats.sweep_s = Some(sweep.elapsed().as_secs_f64());
            // Pace the sweeps, without hammering the BMCU, which forwards between its own polls.
            while sweep.elapsed() < interval && !self.stop.load(Ordering::Relaxed) {
                thread::sleep(Duration::from_millis(10).min(interval.saturating_sub(sweep.elapsed())));
            }
        }
        Ok(())
    }

    /// Send the cell read of `lmu` and wait for its reply or the timeout.
    fn transact(&mut self, port: &mut dyn SerialPort, lmu: u8) -> io::Result<()> {
        port.write_all(&cell_request(lmu))?;
        port.flush()?;
        self.model().stats.requests += 1;
        let deadline = Instant::now() + REPLY_TIMEOUT;
        let mut buf = [0u8; 256];
        let mut done = false;
        while !done {
            if Instant::now() >= deadline || self.stop.load(Ordering::Relaxed) {
                self.model().stats.timeouts += 1;
                break;
            }
            let n = match port.read(&mut buf) {
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::TimedOut || e.kind() == io::ErrorKind::Interrupted => 0,
                Err(e) => return Err(e),
            };
            // Handle every frame in the buffer, also those after the reply (e.g. a `p`).
            for &b in &buf[..n] {
                if let Some(raw) = self.rx.push(b) {
                    let raw = raw.to_vec();
                    done |= self.handle(&raw, lmu);
                }
            }
        }
        self.ctx.request_repaint();
        Ok(())
    }

    /// Account for one received frame. Returns whether it ends the wait for `lmu`'s reply.
    fn handle(&mut self, raw: &[u8], lmu: u8) -> bool {
        let mut m = self.model();
        let t = m.now();
        let Some(f) = parse(raw) else {
            m.stats.malformed += 1;
            return false;
        };
        match decode_reply(&f, lmu) {
            Ok(Reply::Cells(cells)) => {
                m.stats.replies += 1;
                m.record(lmu, &cells, t);
                true
            }
            Ok(Reply::Nak { from, cmd, code }) => {
                m.stats.naks += 1;
                let who = if from == lmu { format!("LMU {lmu}") } else { format!("BMCU (for LMU {lmu})") };
                let text = format!("NAK '{}{}' from {who}: {}", cmd as char, code as char, nak_reason(code));
                m.stats.last_nak = Some((t, text));
                true
            }
            Err(ReplyError::BadCrc) => {
                m.stats.crc_errors += 1;
                true
            }
            Err(ReplyError::Malformed) => {
                m.stats.malformed += 1;
                true
            }
            Err(ReplyError::NotForUs) => {
                if f.cmd == b'p' {
                    m.stats.p_frames += 1;
                } else if f.crc_ok {
                    m.stats.other += 1;
                } else {
                    m.stats.crc_errors += 1;
                }
                false
            }
        }
    }
}
