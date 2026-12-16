#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod config;
mod dnscrypt;
mod dnsmsg;
mod install;
mod providers;
mod proxy;
mod sysdns;
mod tray;
mod ui;
mod worker;

use eframe::egui;

fn icon() -> egui::IconData {
    // 64x64 RGBA rendered from the same artwork as assets/nunudns.ico.
    egui::IconData { rgba: include_bytes!("../assets/icon-64.rgba").to_vec(), width: 64, height: 64 }
}

fn main() -> eframe::Result {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--install") {
        if let Err(e) = install::install_start_menu() {
            eprintln!("{e}");
            std::process::exit(1);
        }
        return Ok(());
    }
    let quit = args.iter().any(|a| a == "--quit");
    let signals = match tray::claim_instance() {
        tray::Instance::First(signals) => signals,
        tray::Instance::AlreadyRunning => {
            // Opening NunuDNS again just brings the running copy forward.
            if quit {
                tray::signal_quit();
            } else {
                tray::signal_show();
            }
            return Ok(());
        }
    };
    if quit {
        return Ok(());
    }
    // `--minimized` (used by "Start with Windows") starts straight into the tray.
    let in_tray = args.iter().any(|a| a == "--minimized");

    let mut viewport = egui::ViewportBuilder::default()
        .with_title("NunuDNS")
        .with_inner_size([460.0, 740.0])
        .with_min_inner_size([400.0, 620.0])
        .with_icon(icon());
    if in_tray {
        // eframe shows every window after its first frame; keep that one frame off-screen.
        viewport = viewport.with_position([-32000.0, -32000.0]);
    }
    let options = eframe::NativeOptions { viewport, ..Default::default() };
    eframe::run_native("NunuDNS", options, Box::new(move |cc| Ok(Box::new(ui::NunuApp::new(cc, signals, in_tray)))))
}
