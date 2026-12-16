use crate::config::{data_dir, Config};
use crate::install;
use crate::providers::{self, PROVIDERS};
use crate::proxy::{Mode, Outcome, Shared};
use crate::sysdns;
use crate::tray::{self, Signals, TrayStatus};
use crate::worker::{self, Cmd, Event};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use eframe::egui::{self, Align, Color32, FontFamily, FontId, Layout, Margin, RichText, Sense, Stroke, Vec2};
use std::sync::atomic::Ordering::Relaxed;
use std::sync::mpsc::{Receiver, Sender};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

const BG: Color32 = Color32::from_rgb(0x0E, 0x10, 0x16);
const CARD: Color32 = Color32::from_rgb(0x16, 0x1A, 0x24);
const CARD_HOVER: Color32 = Color32::from_rgb(0x1C, 0x21, 0x2E);
const SELECTED: Color32 = Color32::from_rgb(0x15, 0x22, 0x3B);
const BORDER: Color32 = Color32::from_rgb(0x25, 0x2B, 0x3A);
const TEXT: Color32 = Color32::from_rgb(0xE6, 0xE8, 0xEE);
const MUTED: Color32 = Color32::from_rgb(0x8D, 0x95, 0xA8);
const DIM: Color32 = Color32::from_rgb(0x5A, 0x63, 0x77);
const ACCENT: Color32 = Color32::from_rgb(0x3B, 0x82, 0xF6);
const GREEN: Color32 = Color32::from_rgb(0x4A, 0xDE, 0x80);
const RED: Color32 = Color32::from_rgb(0xEF, 0x44, 0x44);
const YELLOW: Color32 = Color32::from_rgb(0xFA, 0xCC, 0x15);

#[derive(PartialEq, Clone, Copy)]
enum Tab {
    Home,
    Activity,
    Settings,
}

enum Status {
    Off,
    Busy(String),
    On { provider: usize, mode: Mode, system_dns: bool, latency_ms: u32 },
}

#[derive(Clone)]
enum Probe {
    Untested,
    Testing,
    Done(Result<u32, String>),
}

pub struct NunuApp {
    cfg: Config,
    selected: usize,
    shared: Arc<Shared>,
    cmds: Sender<Cmd>,
    events: Receiver<Event>,
    worker: Option<JoinHandle<()>>,
    status: Status,
    tab: Tab,
    notice: Option<(String, bool)>,
    probes: Vec<Probe>,
    admin: bool,
    autostart: bool,
    hwnd: isize,
    /// Start-in-tray: hide the (off-screen) window the first time eframe shows it.
    hide_once_shown: bool,
}

fn bold() -> FontFamily {
    FontFamily::Name("bold".into())
}

fn setup_style(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    let read = |name: &str| std::fs::read(format!(r"C:\Windows\Fonts\{name}")).ok();
    if let Some(regular) = read("segoeui.ttf") {
        fonts.font_data.insert("ui".into(), Arc::new(egui::FontData::from_owned(regular)));
        fonts.families.entry(FontFamily::Proportional).or_default().insert(0, "ui".into());
    }
    let mut bold_family = Vec::new();
    if let Some(semibold) = read("seguisb.ttf").or_else(|| read("segoeuib.ttf")) {
        fonts.font_data.insert("ui-bold".into(), Arc::new(egui::FontData::from_owned(semibold)));
        bold_family.push("ui-bold".to_string());
    }
    bold_family.extend(fonts.families[&FontFamily::Proportional].iter().cloned());
    fonts.families.insert(bold(), bold_family);
    ctx.set_fonts(fonts);

    ctx.style_mut(|s| {
        s.visuals = egui::Visuals::dark();
        s.visuals.panel_fill = BG;
        s.visuals.window_fill = CARD;
        s.visuals.extreme_bg_color = Color32::from_rgb(0x0B, 0x0D, 0x12);
        s.visuals.selection.bg_fill = ACCENT;
        let w = &mut s.visuals.widgets;
        w.noninteractive.fg_stroke.color = TEXT;
        w.inactive.weak_bg_fill = CARD;
        w.inactive.bg_fill = CARD;
        w.inactive.bg_stroke = Stroke::new(1.0_f32, BORDER);
        w.inactive.fg_stroke.color = TEXT;
        w.hovered.weak_bg_fill = CARD_HOVER;
        w.hovered.bg_fill = CARD_HOVER;
        w.hovered.bg_stroke = Stroke::new(1.0_f32, ACCENT.gamma_multiply(0.6));
        w.active.weak_bg_fill = SELECTED;
        w.active.bg_fill = SELECTED;
        s.spacing.item_spacing = Vec2::new(8.0, 8.0);
        s.spacing.button_padding = Vec2::new(12.0, 6.0);
        s.text_styles.insert(egui::TextStyle::Body, FontId::proportional(14.0));
        s.text_styles.insert(egui::TextStyle::Button, FontId::proportional(14.0));
        s.text_styles.insert(egui::TextStyle::Small, FontId::proportional(11.5));
    });
}

fn card<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    egui::Frame::new()
        .fill(CARD)
        .stroke(Stroke::new(1.0_f32, BORDER))
        .corner_radius(12)
        .inner_margin(Margin::same(16))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        })
        .inner
}

fn section_title(ui: &mut egui::Ui, text: &str) {
    ui.label(RichText::new(text).size(13.0).color(MUTED).family(bold()));
}

fn status_dot(ui: &mut egui::Ui, color: Color32, pulse: bool) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
    let c = rect.center();
    let halo = if pulse {
        let t = ui.input(|i| i.time) as f32;
        0.15 + 0.35 * ((t * 4.0).sin() * 0.5 + 0.5)
    } else {
        0.25
    };
    ui.painter().circle_filled(c, 8.0, color.gamma_multiply(halo));
    ui.painter().circle_filled(c, 4.5, color);
}

fn stat(ui: &mut egui::Ui, value: String, caption: &str) {
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 2.0;
        ui.label(RichText::new(value).size(17.0).color(TEXT).family(bold()));
        ui.label(RichText::new(caption).size(11.5).color(DIM));
    });
}

fn cell(ui: &mut egui::Ui, width: f32, align: Align, add: impl FnOnce(&mut egui::Ui)) {
    let layout = if align == Align::Max { Layout::right_to_left(Align::Center) } else { Layout::left_to_right(Align::Center) };
    ui.allocate_ui_with_layout(Vec2::new(width, 22.0), layout, |ui| {
        ui.set_width(width);
        add(ui)
    });
}

impl NunuApp {
    pub fn new(cc: &eframe::CreationContext<'_>, signals: Signals, start_in_tray: bool) -> Self {
        setup_style(&cc.egui_ctx);
        let cfg = Config::load();
        let shared = Arc::new(Shared::default());
        let tray_status = Arc::new(TrayStatus::default());
        let (cmds, events, worker) = worker::spawn(shared.clone(), tray_status.clone(), cc.egui_ctx.clone());

        let hwnd = cc
            .window_handle()
            .ok()
            .and_then(|h| match h.as_raw() {
                RawWindowHandle::Win32(w) => Some(w.hwnd.get()),
                _ => None,
            })
            .unwrap_or(0);
        if hwnd != 0 {
            tray::hook_session_end(hwnd);
            tray::spawn(signals, tray_status, cmds.clone(), hwnd, cc.egui_ctx.clone());
        }

        let mut app = Self {
            selected: providers::index_of(&cfg.provider),
            cfg,
            shared,
            cmds,
            events,
            worker: Some(worker),
            status: Status::Off,
            tab: Tab::Home,
            notice: None,
            probes: vec![Probe::Untested; PROVIDERS.len()],
            admin: sysdns::is_admin(),
            autostart: install::autostart_enabled(),
            hwnd,
            hide_once_shown: start_in_tray && hwnd != 0,
        };
        if !PROVIDERS[app.selected].supports(app.cfg.mode) {
            app.cfg.mode = Mode::Doh;
        }
        if app.cfg.connect_on_launch {
            app.connect();
        }
        app
    }

    fn send(&self, cmd: Cmd) {
        let _ = self.cmds.send(cmd);
    }

    fn connect(&mut self) {
        self.status = Status::Busy(format!("Connecting to {}", PROVIDERS[self.selected].name));
        self.send(Cmd::Connect { provider: self.selected, mode: self.cfg.mode });
    }

    fn handle(&mut self, ev: Event) {
        match ev {
            Event::Busy(s) => self.status = Status::Busy(s),
            Event::Connected { provider, mode, system_dns, latency_ms } => {
                self.status = Status::On { provider, mode, system_dns, latency_ms };
            }
            Event::Disconnected => self.status = Status::Off,
            Event::Notice(s) => self.notice = Some((s, false)),
            Event::Error(s) => self.notice = Some((s, true)),
            Event::Probe { provider, result } => self.probes[provider] = Probe::Done(result),
        }
    }

    fn is_on(&self) -> bool {
        matches!(self.status, Status::On { .. })
    }

    fn header(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("NunuDNS").size(26.0).color(TEXT).family(bold()));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(RichText::new(concat!("v", env!("CARGO_PKG_VERSION"))).size(11.0).color(DIM));
            });
        });
        ui.label(RichText::new("Encrypted DNS for Windows").size(13.0).color(MUTED));
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            for (tab, label) in [(Tab::Home, "Home"), (Tab::Activity, "Activity"), (Tab::Settings, "Settings")] {
                let active = self.tab == tab;
                let button = egui::Button::new(RichText::new(label).size(14.0).color(if active { TEXT } else { MUTED }))
                    .fill(if active { CARD } else { Color32::TRANSPARENT })
                    .stroke(Stroke::new(1.0_f32, if active { BORDER } else { Color32::TRANSPARENT }))
                    .corner_radius(8)
                    .min_size(Vec2::new(88.0, 30.0));
                if ui.add(button).clicked() {
                    self.tab = tab;
                }
            }
        });
        ui.add_space(10.0);
    }

    fn notice_bar(&mut self, ui: &mut egui::Ui) {
        let Some((msg, is_error)) = self.notice.clone() else { return };
        let (fill, edge) = if is_error {
            (Color32::from_rgb(0x2E, 0x14, 0x18), RED.gamma_multiply(0.5))
        } else {
            (Color32::from_rgb(0x12, 0x1E, 0x33), ACCENT.gamma_multiply(0.5))
        };
        egui::Frame::new()
            .fill(fill)
            .stroke(Stroke::new(1.0_f32, edge))
            .corner_radius(10)
            .inner_margin(Margin::symmetric(12, 10))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal_top(|ui| {
                    let text_width = ui.available_width() - 28.0;
                    ui.allocate_ui(Vec2::new(text_width, 0.0), |ui| {
                        ui.set_width(text_width);
                        ui.add(egui::Label::new(RichText::new(msg).size(12.5).color(TEXT)).wrap());
                    });
                    let close = egui::Button::new(RichText::new("x").size(13.0).color(MUTED)).frame(false);
                    if ui.add(close).on_hover_text("Dismiss").clicked() {
                        self.notice = None;
                    }
                });
            });
        ui.add_space(10.0);
    }

    fn home(&mut self, ui: &mut egui::Ui) {
        let busy = matches!(self.status, Status::Busy(_));

        card(ui, |ui| {
            let (color, title, title_color) = match &self.status {
                Status::Off => (DIM, "Not protected".to_string(), TEXT),
                Status::Busy(s) => (YELLOW, format!("{s}..."), YELLOW),
                Status::On { system_dns: true, .. } => (GREEN, "Protected".to_string(), GREEN),
                Status::On { .. } => (YELLOW, "Proxy running, Windows DNS unchanged".to_string(), YELLOW),
            };
            ui.horizontal(|ui| {
                status_dot(ui, color, busy);
                ui.label(RichText::new(title).size(18.0).color(title_color).family(bold()));
            });
            let detail = match &self.status {
                Status::On { provider, mode, latency_ms, .. } => {
                    format!("{} via {}, {} ms", PROVIDERS[*provider].name, mode.label(), latency_ms)
                }
                _ => "DNS lookups go to your internet provider without encryption.".to_string(),
            };
            ui.label(RichText::new(detail).size(12.5).color(MUTED));

            if self.is_on() {
                ui.add_space(8.0);
                let s = &self.shared.stats;
                let (queries, cached, errors) = (s.queries.load(Relaxed), s.cached.load(Relaxed), s.errors.load(Relaxed));
                let n = s.upstream_count.load(Relaxed);
                let avg = if n > 0 { s.upstream_ms.load(Relaxed) / n } else { 0 };
                let hit = if queries > 0 { cached * 100 / queries } else { 0 };
                ui.columns(4, |c| {
                    stat(&mut c[0], queries.to_string(), "Lookups");
                    stat(&mut c[1], format!("{hit}%"), "From cache");
                    stat(&mut c[2], format!("{avg} ms"), "Avg lookup");
                    stat(&mut c[3], errors.to_string(), "Failed");
                });
            }
        });

        ui.add_space(12.0);
        let (label, fill) = match self.status {
            Status::Off => ("Connect", ACCENT),
            Status::On { .. } => ("Disconnect", RED),
            Status::Busy(_) => ("Please wait", BORDER),
        };
        let button = egui::Button::new(RichText::new(label).size(16.0).color(Color32::WHITE).family(bold()))
            .fill(fill)
            .corner_radius(12);
        let size = Vec2::new(ui.available_width(), 50.0);
        if ui.add_enabled_ui(!busy, |ui| ui.add_sized(size, button)).inner.clicked() {
            if self.is_on() {
                self.status = Status::Busy("Disconnecting".into());
                self.send(Cmd::Disconnect);
            } else {
                self.notice = None;
                self.connect();
            }
        }

        ui.add_space(16.0);
        section_title(ui, "PROTOCOL");
        ui.horizontal(|ui| {
            let gap = ui.spacing().item_spacing.x;
            let width = (ui.available_width() - gap * 2.0) / 3.0;
            for mode in Mode::ALL {
                let active = self.cfg.mode == mode;
                let label = if mode == Mode::Doh { "DoH" } else { mode.label() };
                let button = egui::Button::new(RichText::new(label).size(13.5).color(if active { TEXT } else { MUTED }))
                    .fill(if active { SELECTED } else { CARD })
                    .stroke(Stroke::new(1.0_f32, if active { ACCENT } else { BORDER }))
                    .corner_radius(10);
                let response = ui.add_enabled_ui(!busy, |ui| ui.add_sized([width, 38.0], button)).inner;
                if response.on_hover_text(mode.label()).clicked() && !active {
                    self.set_mode(mode);
                }
            }
        });
        let hint = match self.cfg.mode {
            Mode::Doh => "Encrypted over HTTPS, so your internet provider can't read, block or tamper with lookups.",
            Mode::DnsCrypt => "Encrypted and signed by the DNS server. Offered by AdGuard and Quad9.",
            Mode::Plain => "Not encrypted. Only changes which server answers, and some providers intercept it.",
        };
        ui.label(RichText::new(hint).size(12.0).color(DIM));

        ui.add_space(12.0);
        ui.horizontal(|ui| {
            section_title(ui, "DNS SERVER");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let testing = self.probes.iter().any(|p| matches!(p, Probe::Testing));
                let test = egui::Button::new(RichText::new("Test speed").size(12.5).color(MUTED)).corner_radius(8);
                if ui.add_enabled(!testing, test).clicked() {
                    let mode = self.cfg.mode;
                    for (probe, p) in self.probes.iter_mut().zip(PROVIDERS) {
                        *probe = if p.supports(mode) { Probe::Testing } else { Probe::Untested };
                    }
                    self.send(Cmd::ProbeAll(mode));
                }
            });
        });

        let mut clicked = None;
        for (i, p) in PROVIDERS.iter().enumerate() {
            let selected = i == self.selected;
            let usable = p.supports(self.cfg.mode);
            let frame = egui::Frame::new()
                .fill(if selected { SELECTED } else { CARD })
                .stroke(Stroke::new(1.0_f32, if selected { ACCENT } else { BORDER }))
                .corner_radius(10)
                .inner_margin(Margin::symmetric(14, 9))
                .multiply_with_opacity(if usable { 1.0 } else { 0.45 });
            let response = frame
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 1.0;
                            ui.label(RichText::new(p.name).size(14.5).color(if usable { TEXT } else { MUTED }).family(bold()));
                            ui.label(RichText::new(p.description).size(12.0).color(if usable { MUTED } else { DIM }));
                        });
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| match &self.probes[i] {
                            _ if !usable => {
                                ui.label(RichText::new("No DNSCrypt").size(12.0).color(DIM));
                            }
                            Probe::Untested => {}
                            Probe::Testing => {
                                ui.label(RichText::new("testing").size(12.0).color(DIM));
                            }
                            Probe::Done(Ok(ms)) => {
                                let c = if *ms < 80 { GREEN } else if *ms < 200 { YELLOW } else { RED };
                                ui.label(RichText::new(format!("{ms} ms")).size(12.5).color(c).family(bold()));
                            }
                            Probe::Done(Err(e)) => {
                                ui.label(RichText::new("unreachable").size(12.0).color(RED)).on_hover_text(e);
                            }
                        });
                    });
                })
                .response
                .interact(Sense::click())
                .on_hover_cursor(if usable { egui::CursorIcon::PointingHand } else { egui::CursorIcon::NotAllowed });
            let response = if usable { response } else { response.on_hover_text("Not available over DNSCrypt. Use DoH for this server.") };
            if response.clicked() && usable && !selected && !busy {
                clicked = Some(i);
            }
            ui.add_space(-2.0);
        }
        if let Some(i) = clicked {
            self.selected = i;
            self.cfg.provider = PROVIDERS[i].name.to_string();
            self.cfg.save();
            if self.is_on() {
                self.connect();
            }
        }
    }

    fn set_mode(&mut self, mode: Mode) {
        self.cfg.mode = mode;
        self.probes.iter_mut().for_each(|p| *p = Probe::Untested);
        if !PROVIDERS[self.selected].supports(mode) {
            let from = PROVIDERS[self.selected].name;
            self.selected = PROVIDERS.iter().position(|p| p.supports(mode)).unwrap_or(0);
            self.cfg.provider = PROVIDERS[self.selected].name.to_string();
            self.notice = Some((format!("{from} doesn't offer {}, switched to {}.", mode.label(), self.cfg.provider), false));
        }
        self.cfg.save();
        if self.is_on() {
            self.connect();
        }
    }

    fn activity(&mut self, ui: &mut egui::Ui) {
        let log: Vec<_> = self.shared.log.lock().unwrap().iter().rev().cloned().collect();
        ui.horizontal(|ui| {
            section_title(ui, &format!("RECENT LOOKUPS ({})", log.len()));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.add(egui::Button::new(RichText::new("Clear").size(12.5).color(MUTED)).corner_radius(8)).clicked() {
                    self.shared.log.lock().unwrap().clear();
                }
            });
        });
        if log.is_empty() {
            ui.add_space(30.0);
            ui.vertical_centered(|ui| {
                let text = if self.is_on() { "Waiting for lookups..." } else { "Connect to see live DNS lookups here." };
                ui.label(RichText::new(text).color(DIM));
            });
            return;
        }
        card(ui, |ui| {
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                let gap = ui.spacing().item_spacing.x;
                let (time_w, type_w, result_w) = (58.0, 48.0, 84.0);
                let name_w = (ui.available_width() - time_w - type_w - result_w - gap * 3.0).max(60.0);
                for e in &log {
                    ui.horizontal(|ui| {
                        cell(ui, time_w, Align::Min, |ui| {
                            ui.label(RichText::new(&e.time).monospace().size(11.0).color(DIM));
                        });
                        cell(ui, name_w, Align::Min, |ui| {
                            ui.add(egui::Label::new(RichText::new(&e.name).size(13.0).color(TEXT)).truncate());
                        });
                        cell(ui, type_w, Align::Min, |ui| {
                            ui.label(RichText::new(&e.qtype).size(11.5).color(MUTED));
                        });
                        cell(ui, result_w, Align::Max, |ui| {
                            let (text, color) = match &e.outcome {
                                Outcome::Cached => ("cached".to_string(), GREEN),
                                Outcome::Resolved { ms, rcode: 0 } => (format!("{ms} ms"), TEXT),
                                Outcome::Resolved { rcode: 3, .. } => ("not found".to_string(), MUTED),
                                Outcome::Resolved { rcode, .. } => (format!("error {rcode}"), YELLOW),
                                Outcome::Failed(_) => ("failed".to_string(), RED),
                            };
                            let label = ui.label(RichText::new(text).size(12.0).color(color));
                            if let Outcome::Failed(err) = &e.outcome {
                                label.on_hover_text(err);
                            }
                        });
                    });
                }
            });
        });
    }

    fn settings(&mut self, ui: &mut egui::Ui) {
        section_title(ui, "STARTUP");
        card(ui, |ui| {
            if ui.checkbox(&mut self.cfg.connect_on_launch, "Connect automatically when NunuDNS opens").changed() {
                self.cfg.save();
            }
            let mut autostart = self.autostart;
            let toggle = ui.add_enabled(self.admin, egui::Checkbox::new(&mut autostart, "Start with Windows"));
            if toggle.changed() {
                match install::set_autostart(autostart) {
                    Ok(()) => self.autostart = autostart,
                    Err(e) => self.notice = Some((format!("Could not change startup setting: {e}"), true)),
                }
            }
            ui.label(RichText::new("Starts in the system tray at sign-in, with administrator rights and no UAC prompt.").size(12.0).color(DIM));

            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if install::start_menu_installed() {
                    ui.label(RichText::new("In the Start menu").color(GREEN));
                    if ui.add(egui::Button::new(RichText::new("Remove").size(12.5).color(MUTED)).corner_radius(8)).clicked() {
                        install::uninstall_start_menu();
                    }
                } else if ui.add(egui::Button::new("Add to Start menu").corner_radius(8)).clicked() {
                    match install::install_start_menu() {
                        Ok(path) => self.notice = Some((format!("Added to the Start menu. Installed at {}", path.display()), false)),
                        Err(e) => self.notice = Some((format!("Could not add to the Start menu: {e}"), true)),
                    }
                }
            });
        });

        ui.add_space(14.0);
        section_title(ui, "SYSTEM TRAY");
        card(ui, |ui| {
            ui.label(
                RichText::new("Closing this window keeps NunuDNS running in the system tray. Click the tray icon to open it again, or right-click it to connect, disconnect or quit.")
                    .size(12.5)
                    .color(MUTED),
            );
            ui.add_space(4.0);
            if ui.add(egui::Button::new("Quit NunuDNS").corner_radius(8)).on_hover_text("Restores Windows DNS and exits").clicked() {
                tray::signal_quit();
            }
        });

        ui.add_space(14.0);
        section_title(ui, "TROUBLESHOOTING");
        card(ui, |ui| {
            if ui.add(egui::Button::new("Clear DNS cache").corner_radius(8)).clicked() {
                self.send(Cmd::FlushCache);
            }
            ui.add_space(4.0);
            let reset = egui::Button::new(RichText::new("Reset Windows DNS to automatic").color(RED)).corner_radius(8);
            if ui.add_enabled(!matches!(self.status, Status::Busy(_)), reset).clicked() {
                self.send(Cmd::ResetWindowsDns);
            }
            ui.label(RichText::new("Use this if websites stop loading, for example after a crash or another DNS app.").size(12.0).color(DIM));
        });

        ui.add_space(14.0);
        section_title(ui, "ABOUT");
        card(ui, |ui| {
            let admin = if self.admin { ("Yes", GREEN) } else { ("No, Windows DNS can't be changed", YELLOW) };
            ui.horizontal(|ui| {
                ui.label(RichText::new("Administrator:").color(MUTED));
                ui.label(RichText::new(admin.0).color(admin.1));
            });
            ui.horizontal(|ui| {
                ui.label(RichText::new("Listens on:").color(MUTED));
                ui.label(RichText::new(format!("127.0.0.1:{0} and [::1]:{0}", worker::PORT)).color(TEXT));
            });
            ui.horizontal(|ui| {
                ui.label(RichText::new("Settings folder:").color(MUTED));
                if ui.link(data_dir().display().to_string()).clicked() {
                    let _ = std::process::Command::new("explorer").arg(data_dir()).spawn();
                }
            });
        });
    }
}

impl eframe::App for NunuApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        while let Ok(ev) = self.events.try_recv() {
            self.handle(ev);
        }
        // The close button sends NunuDNS to the tray; quitting happens from the tray menu.
        if self.hwnd != 0 && ctx.input(|i| i.viewport().close_requested()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
        }
        // eframe always shows the window once the first frame is painted, so a start-in-tray
        // window is created off-screen and hidden as soon as Windows reports it visible.
        // Opening it from the tray brings it back on-screen (tray::show_window).
        if self.hide_once_shown {
            if tray::is_visible(self.hwnd) {
                self.hide_once_shown = false;
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            } else {
                ctx.request_repaint();
            }
        }
        match self.status {
            Status::On { .. } => ctx.request_repaint_after(Duration::from_millis(500)),
            Status::Busy(_) => ctx.request_repaint_after(Duration::from_millis(33)),
            Status::Off => {}
        }

        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(BG).inner_margin(Margin::same(20)))
            .show(ctx, |ui| {
                self.header(ui);
                self.notice_bar(ui);
                match self.tab {
                    Tab::Home => {
                        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| self.home(ui));
                    }
                    Tab::Activity => self.activity(ui),
                    Tab::Settings => {
                        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| self.settings(ui));
                    }
                }
            });
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.send(Cmd::Quit(None));
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}
