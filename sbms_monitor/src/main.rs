//! sBMS cell monitor: reads the cell voltages of every LMU through the Lithium Balance s-BMS
//! BMCU's RS232 diagnostic port, and shows them in a table and on a 30-second plot.
//! See `README.md` and `../LithiumBalance_sBMS_RS232_Protocol.md`.

mod app;
mod link;
mod model;
mod protocol;

use std::time::Duration;

use clap::Parser;
use eframe::egui;

#[derive(Parser)]
#[command(version, about)]
struct Args {
    /// Serial port of the BMCU's RS232 link; connects at start (e.g. /dev/ttyUSB0)
    #[arg(long)]
    port: Option<String>,
    /// Number of LMUs to poll (8 cells each)
    #[arg(long, default_value_t = bridge_core::N_LMU as u8, value_parser = clap::value_parser!(u8).range(1..=32))]
    lmus: u8,
    /// Minimum time between the starts of two sweeps over all LMUs, in ms
    #[arg(long, default_value_t = 250)]
    interval_ms: u64,
}

fn main() -> eframe::Result {
    let args = Args::parse();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_title("sBMS cell monitor").with_inner_size([1400.0, 720.0]),
        ..Default::default()
    };
    eframe::run_native(
        "sbms-monitor",
        options,
        Box::new(move |cc| {
            Ok(Box::new(app::App::new(&cc.egui_ctx, args.port, args.lmus, Duration::from_millis(args.interval_ms))))
        }),
    )
}
