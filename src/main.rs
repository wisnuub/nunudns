#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod config;
mod dnsmsg;
mod install;
mod providers;
mod proxy;
mod sysdns;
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
    let minimized = args.iter().any(|a| a == "--minimized");

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("NunuDNS")
            .with_inner_size([460.0, 740.0])
            .with_min_inner_size([400.0, 620.0])
            .with_icon(icon()),
        ..Default::default()
    };
    eframe::run_native(
        "NunuDNS",
        options,
        Box::new(move |cc| {
            if minimized {
                cc.egui_ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
            }
            Ok(Box::new(ui::NunuApp::new(cc)))
        }),
    )
}
