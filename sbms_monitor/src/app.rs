//! The window: connection bar, cell table and voltage-vs-time plot.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use bridge_core::CELLS_PER_LMU;
use eframe::egui::{self, Color32, RichText};
use egui_plot::{HoverPosition, ItemId, Line, Plot};

use crate::link::Link;
use crate::model::{LinkState, Model, PackStats, WINDOW_S};
use crate::protocol::Cell;

/// One colour per LMU (Tableau 10).
const LMU_COLORS: [Color32; 10] = [
    Color32::from_rgb(0x4E, 0x79, 0xA7),
    Color32::from_rgb(0xF2, 0x8E, 0x2B),
    Color32::from_rgb(0xE1, 0x57, 0x59),
    Color32::from_rgb(0x76, 0xB7, 0xB2),
    Color32::from_rgb(0x59, 0xA1, 0x4F),
    Color32::from_rgb(0xED, 0xC9, 0x48),
    Color32::from_rgb(0xB0, 0x7A, 0xA1),
    Color32::from_rgb(0xFF, 0x9D, 0xA7),
    Color32::from_rgb(0x9C, 0x75, 0x5F),
    Color32::from_rgb(0xBA, 0xB0, 0xAC),
];
const MIN_COLOR: Color32 = Color32::from_rgb(0x50, 0xA0, 0xFF);
const MAX_COLOR: Color32 = Color32::from_rgb(0xFF, 0x5A, 0x5A);
const FLAG_COLOR: Color32 = Color32::from_rgb(0xFF, 0xA0, 0x20);
/// How long a NAK stays in the status bar.
const NAK_SHOWN_S: f64 = 10.0;

fn lmu_color(lmu_index: usize) -> Color32 {
    LMU_COLORS[lmu_index % LMU_COLORS.len()]
}

pub struct App {
    model: Arc<Mutex<Model>>,
    link: Option<Link>,
    port: String,
    ports: Vec<String>,
    n_lmu: u8,
    interval: Duration,
    /// Plot visibility of each LMU's cells.
    shown: Vec<bool>,
    /// Cell whose curve was hovered in the plot last frame.
    plot_hover: Option<usize>,
}

impl App {
    pub fn new(ctx: &egui::Context, port: Option<String>, n_lmu: u8, interval: Duration) -> Self {
        let mut app = Self {
            model: Arc::new(Mutex::new(Model::new(n_lmu as usize))),
            link: None,
            port: port.clone().unwrap_or_default(),
            ports: Vec::new(),
            n_lmu,
            interval,
            shown: vec![true; n_lmu as usize],
            plot_hover: None,
        };
        app.refresh_ports();
        if app.port.is_empty() {
            app.port = app.ports.first().cloned().unwrap_or_default();
        }
        if port.is_some() {
            app.connect(ctx);
        }
        app
    }

    fn refresh_ports(&mut self) {
        self.ports =
            serialport::available_ports().map(|v| v.into_iter().map(|p| p.port_name).collect()).unwrap_or_default();
    }

    fn connected(&self) -> bool {
        self.link.as_ref().is_some_and(Link::is_running)
    }

    fn connect(&mut self, ctx: &egui::Context) {
        self.link = None;
        self.link =
            Some(Link::start(self.port.trim().to_owned(), self.n_lmu, self.interval, self.model.clone(), ctx.clone()));
    }

    fn top_bar(&mut self, ui: &mut egui::Ui, m: &Model, t: f64) {
        ui.horizontal(|ui| {
            ui.label("Port");
            let connected = self.connected();
            ui.add_enabled(
                !connected,
                egui::TextEdit::singleline(&mut self.port).desired_width(180.0).hint_text("/dev/ttyUSB0"),
            );
            ui.add_enabled_ui(!connected, |ui| {
                egui::ComboBox::from_id_salt("ports").selected_text("…").width(40.0).show_ui(ui, |ui| {
                    for p in &self.ports {
                        ui.selectable_value(&mut self.port, p.clone(), p);
                    }
                    if self.ports.is_empty() {
                        ui.weak("no serial port found");
                    }
                });
                if ui.button("⟳").on_hover_text("Refresh the port list").clicked() {
                    self.refresh_ports();
                }
            });
            if connected {
                if ui.button("Disconnect").clicked() {
                    self.link = None;
                }
            } else if ui.add_enabled(!self.port.trim().is_empty(), egui::Button::new("Connect")).clicked() {
                self.connect(ui.ctx());
            }
            ui.separator();
            match &m.link {
                LinkState::Disconnected => ui.weak("Disconnected"),
                LinkState::Polling(p) => ui.label(format!("Polling LMUs 1…{} on {p}, 38400 8N1", m.n_lmu)),
                LinkState::Error(e) => ui.colored_label(MAX_COLOR, e),
            };
        });
        let s = &m.stats;
        ui.horizontal(|ui| {
            let sweep = s.sweep_s.map_or("–".to_owned(), |v| format!("{v:.2} s"));
            ui.weak(format!(
                "requests {} · replies {} · timeouts {} · CRC errors {} · malformed {} · NAKs {} · p frames {} · other {} · sweep {sweep}",
                s.requests, s.replies, s.timeouts, s.crc_errors, s.malformed, s.naks, s.p_frames, s.other
            ));
        });
        if let Some((when, text)) = &s.last_nak
            && t - when < NAK_SHOWN_S
        {
            ui.colored_label(FLAG_COLOR, text);
        } else if s.replies == 0 && s.timeouts > 0 {
            ui.colored_label(FLAG_COLOR, "No reply yet: check the RS232 wiring and that the BMCU is powered.");
        }
    }

    /// The cell table. Returns the cell under the pointer, if any.
    fn table(
        &mut self,
        ui: &mut egui::Ui,
        m: &Model,
        t: f64,
        stats: Option<PackStats>,
        highlight: Option<usize>,
    ) -> Option<usize> {
        let mut hovered = None;
        egui::Grid::new("cells").striped(true).spacing([10.0, 4.0]).min_col_width(44.0).show(ui, |ui| {
            ui.strong("LMU");
            for c in 1..=CELLS_PER_LMU {
                ui.strong(format!("C{c}"));
            }
            ui.end_row();
            for l in 0..m.n_lmu {
                let stale = m.is_stale(l, t);
                ui.horizontal(|ui| {
                    let (rect, _) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
                    ui.painter().rect_filled(rect, 2.0, lmu_color(l));
                    ui.checkbox(&mut self.shown[l], format!("{}", l + 1))
                        .on_hover_text("Show this LMU's cells on the plot");
                });
                for k in 0..CELLS_PER_LMU {
                    let i = l * CELLS_PER_LMU + k;
                    let mut text = match m.cells[i].last {
                        None => RichText::new("–").weak(),
                        Some(Cell::NotFitted) => RichText::new("n/f").weak(),
                        Some(Cell::Fault) => RichText::new("FAULT").color(MAX_COLOR).strong(),
                        Some(Cell::Flagged(mv)) => {
                            RichText::new(format!("{:.3}!", mv as f64 / 1000.0)).color(FLAG_COLOR)
                        }
                        Some(Cell::Mv(mv)) => {
                            let t = RichText::new(format!("{:.3}", mv as f64 / 1000.0));
                            match stats {
                                Some(s) if !stale && s.min.0 == i => t.color(MIN_COLOR).strong(),
                                Some(s) if !stale && s.max.0 == i => t.color(MAX_COLOR).strong(),
                                _ => t,
                            }
                        }
                    }
                    .monospace();
                    if stale && m.cells[i].last.is_some() {
                        text = text.color(ui.visuals().weak_text_color());
                    }
                    if highlight == Some(i) {
                        text = text.background_color(ui.visuals().selection.bg_fill);
                    }
                    let r = ui.label(text);
                    if r.hovered() {
                        hovered = Some(i);
                    }
                    let mut tip = format!("Cell {} (LMU {}, cell {})", i + 1, l + 1, k + 1);
                    match m.cells[i].last {
                        Some(Cell::NotFitted) => tip += "\nnot fitted (0x2000)",
                        Some(Cell::Fault) => tip += "\nmeasurement fault (0x4000)",
                        Some(Cell::Flagged(_)) => tip += "\nflagged reading (bit 15 set)",
                        _ => {}
                    }
                    if stale {
                        tip += "\nstale: no reply for 5 s";
                    }
                    r.on_hover_text(tip);
                }
                ui.end_row();
            }
        });
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if ui.small_button("All").clicked() {
                self.shown.fill(true);
            }
            if ui.small_button("None").clicked() {
                self.shown.fill(false);
            }
            ui.weak("on the plot · values in V");
        });
        ui.separator();
        match stats {
            None => {
                ui.weak("No cell data.");
            }
            Some(s) => {
                egui::Grid::new("summary").spacing([16.0, 4.0]).show(ui, |ui| {
                    ui.label("Min");
                    ui.colored_label(MIN_COLOR, format!("{:.3} V  (cell {})", s.min.1 as f64 / 1000.0, s.min.0 + 1));
                    ui.end_row();
                    ui.label("Max");
                    ui.colored_label(MAX_COLOR, format!("{:.3} V  (cell {})", s.max.1 as f64 / 1000.0, s.max.0 + 1));
                    ui.end_row();
                    ui.label("Δ");
                    ui.label(format!("{} mV", s.max.1 - s.min.1));
                    ui.end_row();
                    ui.label("Average");
                    ui.label(format!("{:.3} V", s.avg_mv / 1000.0));
                    ui.end_row();
                    ui.label("Sum");
                    ui.label(format!("{:.2} V  ({} cells)", s.sum_mv as f64 / 1000.0, s.count));
                    ui.end_row();
                });
            }
        }
        hovered
    }

    /// Voltage vs time over the last [`WINDOW_S`]. Returns the cell whose curve is hovered.
    fn plot(&self, ui: &mut egui::Ui, m: &Model, t: f64, highlight: Option<usize>) -> Option<usize> {
        let resp = Plot::new("cell_plot")
            .x_axis_label("time (s)")
            .y_axis_label("cell voltage (V)")
            .default_x_bounds(-WINDOW_S, 0.0)
            .auto_bounds([false, true])
            .allow_drag(false)
            .allow_zoom(false)
            .allow_scroll(false)
            .allow_boxed_zoom(false)
            .allow_double_click_reset(false)
            .label_formatter(|pos| {
                Some(match pos {
                    HoverPosition::NearDataPoint { plot_name, position, .. } => {
                        format!("{plot_name}\n{:.3} V\n{:.1} s", position.y, position.x)
                    }
                    HoverPosition::Elsewhere { position } => format!("{:.3} V\n{:.1} s", position.y, position.x),
                })
            })
            .show(ui, |pui| {
                pui.set_plot_bounds_x(-WINDOW_S..=0.0);
                for (i, trace) in m.cells.iter().enumerate() {
                    let l = i / CELLS_PER_LMU;
                    if !self.shown[l] || trace.history.is_empty() {
                        continue;
                    }
                    let points: Vec<[f64; 2]> = trace.history.iter().map(|&[ts, v]| [ts - t, v]).collect();
                    let mut color = lmu_color(l);
                    let lit = highlight == Some(i);
                    if highlight.is_some() && !lit {
                        color = color.gamma_multiply(0.35);
                    }
                    let name = format!("Cell {} (LMU {}, cell {})", i + 1, l + 1, i % CELLS_PER_LMU + 1);
                    pui.line(
                        Line::new(name, points).id(i).color(color).width(if lit { 3.0 } else { 1.2 }).highlight(lit),
                    );
                }
            });
        let hovered = resp.hovered_plot_item?;
        (0..m.cells.len()).find(|&i| ItemId::new(i) == hovered)
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let model = self.model.clone();
        let m = model.lock().unwrap_or_else(|e| e.into_inner());
        let t = m.now();
        let stats = m.pack_stats(t);
        if self.connected() {
            // Keep the time axis scrolling between replies.
            ui.ctx().request_repaint_after(Duration::from_millis(100));
        }

        egui::Panel::top("bar").show(ui, |ui| {
            ui.add_space(4.0);
            self.top_bar(ui, &m, t);
            ui.add_space(2.0);
        });
        let plot_hover = self.plot_hover;
        let table_hover = egui::Panel::left("table")
            .resizable(false)
            .show(ui, |ui| {
                ui.add_space(6.0);
                egui::ScrollArea::vertical().show(ui, |ui| self.table(ui, &m, t, stats, plot_hover)).inner
            })
            .inner;
        let highlight = table_hover.or(plot_hover);
        self.plot_hover = egui::CentralPanel::default().show(ui, |ui| self.plot(ui, &m, t, highlight)).inner;
    }
}
