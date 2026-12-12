//! Shared state between the serial worker and the UI: the latest cell readings, their recent
//! history for the plot, and the link counters.

use std::collections::VecDeque;
use std::time::Instant;

use bridge_core::CELLS_PER_LMU;

use crate::protocol::{Cell, Cells};

/// Time span of the plot, in seconds.
pub const WINDOW_S: f64 = 30.0;
/// An LMU without a good reply for this long is shown as stale (as the interface board does).
pub const STALE_S: f64 = 5.0;

#[derive(Debug, Default, Clone)]
pub struct CellTrace {
    pub last: Option<Cell>,
    /// `[t, volts]`, `t` in seconds on the model's clock. Holds the last [`WINDOW_S`] plus one
    /// older point, so the curve reaches the left edge of the plot.
    pub history: VecDeque<[f64; 2]>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkState {
    Disconnected,
    Polling(String),
    Error(String),
}

#[derive(Debug, Default, Clone)]
pub struct LinkStats {
    pub requests: u64,
    pub replies: u64,
    pub timeouts: u64,
    pub crc_errors: u64,
    pub malformed: u64,
    pub naks: u64,
    /// `(t, text)` of the last NAK, for the status bar.
    pub last_nak: Option<(f64, String)>,
    /// `p` status broadcasts seen (not decoded: their layout is unknown).
    pub p_frames: u64,
    /// Other valid frames that weren't the reply we waited for.
    pub other: u64,
    /// Duration of the last full sweep of all LMUs, in seconds.
    pub sweep_s: Option<f64>,
}

/// Pack summary over the cells that carry a voltage, in non-stale LMUs.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PackStats {
    /// `(cell index, mV)`, index from 0.
    pub min: (usize, u16),
    pub max: (usize, u16),
    pub avg_mv: f64,
    pub sum_mv: u32,
    pub count: usize,
}

pub struct Model {
    start: Instant,
    pub n_lmu: usize,
    /// `n_lmu × CELLS_PER_LMU` cells; cell `i` belongs to LMU `i / 8 + 1`.
    pub cells: Vec<CellTrace>,
    /// Time of the last good reply of each LMU.
    pub last_reply: Vec<Option<f64>>,
    pub link: LinkState,
    pub stats: LinkStats,
}

impl Model {
    pub fn new(n_lmu: usize) -> Self {
        Self {
            start: Instant::now(),
            n_lmu,
            cells: vec![CellTrace::default(); n_lmu * CELLS_PER_LMU],
            last_reply: vec![None; n_lmu],
            link: LinkState::Disconnected,
            stats: LinkStats::default(),
        }
    }

    /// Seconds since the model was created.
    pub fn now(&self) -> f64 {
        self.start.elapsed().as_secs_f64()
    }

    /// Forget all readings and counters (on connect).
    pub fn clear(&mut self) {
        let link = std::mem::replace(&mut self.link, LinkState::Disconnected);
        *self = Self { start: self.start, link, ..Self::new(self.n_lmu) };
    }

    /// Store a good reply from `lmu` (1-based) received at `t`.
    pub fn record(&mut self, lmu: u8, cells: &Cells, t: f64) {
        let Some(i) = (lmu as usize).checked_sub(1).filter(|&i| i < self.n_lmu) else { return };
        self.last_reply[i] = Some(t);
        for (trace, &cell) in self.cells[i * CELLS_PER_LMU..].iter_mut().zip(cells) {
            trace.last = Some(cell);
            if let Some(mv) = cell.mv() {
                trace.history.push_back([t, mv as f64 / 1000.0]);
            }
        }
        self.prune(t);
    }

    /// Drop history older than the plot window, keeping one point before it.
    pub fn prune(&mut self, t: f64) {
        for trace in &mut self.cells {
            while trace.history.len() >= 2 && trace.history[1][0] < t - WINDOW_S {
                trace.history.pop_front();
            }
        }
    }

    /// Whether LMU index `i` (0-based) has had no good reply for [`STALE_S`] (or ever).
    pub fn is_stale(&self, i: usize, t: f64) -> bool {
        self.last_reply[i].is_none_or(|r| t - r > STALE_S)
    }

    pub fn pack_stats(&self, t: f64) -> Option<PackStats> {
        let mut it = self
            .cells
            .iter()
            .enumerate()
            .filter(|(i, _)| !self.is_stale(i / CELLS_PER_LMU, t))
            .filter_map(|(i, c)| Some((i, c.last?.mv()?)));
        let first = it.next()?;
        let mut s = PackStats { min: first, max: first, avg_mv: 0.0, sum_mv: first.1 as u32, count: 1 };
        for (i, mv) in it {
            if mv < s.min.1 {
                s.min = (i, mv);
            }
            if mv > s.max.1 {
                s.max = (i, mv);
            }
            s.sum_mv += mv as u32;
            s.count += 1;
        }
        s.avg_mv = s.sum_mv as f64 / s.count as f64;
        Some(s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cells(mv: [u16; 8]) -> Cells {
        mv.map(Cell::Mv)
    }

    #[test]
    fn record_maps_lmu_to_cells() {
        let mut m = Model::new(10);
        m.record(2, &cells([3300, 3301, 3302, 3303, 3304, 3305, 3306, 3307]), 1.0);
        assert_eq!(m.cells[8].last, Some(Cell::Mv(3300)));
        assert_eq!(m.cells[15].history, [[1.0, 3.307]]);
        assert!(m.cells[0].last.is_none());
        // Out-of-range addresses are ignored.
        m.record(0, &cells([1; 8]), 1.0);
        m.record(11, &cells([1; 8]), 1.0);
    }

    #[test]
    fn history_keeps_window_plus_one_point() {
        let mut m = Model::new(1);
        for k in 0..=100 {
            m.record(1, &cells([3300; 8]), k as f64);
        }
        let h = &m.cells[0].history;
        // Window is [70, 100]: points 70…100 plus 69.
        assert_eq!(h.front().unwrap()[0], 69.0);
        assert_eq!(h.len(), 32);
    }

    #[test]
    fn codes_without_voltage_are_not_plotted() {
        let mut m = Model::new(1);
        let mut c = cells([3300; 8]);
        c[0] = Cell::NotFitted;
        c[1] = Cell::Fault;
        c[2] = Cell::Flagged(3500);
        m.record(1, &c, 0.0);
        assert!(m.cells[0].history.is_empty());
        assert!(m.cells[1].history.is_empty());
        assert_eq!(m.cells[2].history, [[0.0, 3.5]]);
    }

    #[test]
    fn stats_skip_stale_lmus_and_codes() {
        let mut m = Model::new(3);
        m.record(1, &cells([3300, 3310, 3290, 3300, 3300, 3300, 3300, 3300]), 0.0);
        let mut c = cells([3400; 8]);
        c[3] = Cell::NotFitted;
        c[4] = Cell::Fault;
        m.record(2, &c, 10.0);
        // LMU 3 never answered; LMU 1 is stale at t = 10.
        assert!(m.is_stale(0, 10.0) && !m.is_stale(1, 10.0) && m.is_stale(2, 10.0));
        let s = m.pack_stats(10.0).unwrap();
        assert_eq!((s.count, s.min, s.max, s.sum_mv), (6, (8, 3400), (8, 3400), 6 * 3400));

        let s = m.pack_stats(4.0).unwrap();
        assert_eq!((s.count, s.min, s.max), (14, (2, 3290), (8, 3400)));
        assert!(Model::new(1).pack_stats(0.0).is_none());
    }
}
