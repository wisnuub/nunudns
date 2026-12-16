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
    const S: usize = 64;
    let mut rgba = vec![0u8; S * S * 4];
    for y in 0..S {
        for x in 0..S {
            let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
            // Shield: straight sides, pointed bottom.
            let half = if fy < 36.0 { 22.0 } else { 22.0 * (58.0 - fy) / 22.0 };
            let inside = (6.0..58.0).contains(&fy) && (fx - 32.0).abs() <= half;
            if inside {
                let t = fy / 64.0;
                let px = &mut rgba[(y * S + x) * 4..][..4];
                px.copy_from_slice(&[(59.0 + 40.0 * t) as u8, (130.0 - 40.0 * t) as u8, 246, 255]);
                // Check mark.
                let on_short = (fx - 22.0) - (fy - 30.0) < 2.5 && (fx - 22.0) - (fy - 30.0) > -2.5 && (22.0..30.0).contains(&fx);
                let on_long = (fx - 29.0) + (fy - 38.0) < 2.5 && (fx - 29.0) + (fy - 38.0) > -2.5 && (28.0..43.0).contains(&fx);
                if on_short || on_long {
                    px.copy_from_slice(&[255, 255, 255, 255]);
                }
            }
        }
    }
    egui::IconData { rgba, width: S as u32, height: S as u32 }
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
