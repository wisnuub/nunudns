//! Owns the proxy and runs every slow or system-changing action, one at a time,
//! so the UI never blocks and two clicks can never race each other.

use crate::providers::PROVIDERS;
use crate::proxy::{self, Mode, ProxyHandle, Shared};
use crate::sysdns;
use crate::tray::{self, TrayStatus};
use eframe::egui;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::thread::JoinHandle;

pub enum Cmd {
    Connect { provider: usize, mode: Mode },
    Disconnect,
    ProbeAll(Mode),
    FlushCache,
    ResetWindowsDns,
    /// Restore Windows DNS, stop the proxy, then acknowledge.
    Quit(Option<Sender<()>>),
}

pub enum Event {
    Busy(String),
    Connected { provider: usize, mode: Mode, system_dns: bool, latency_ms: u32 },
    Disconnected,
    Notice(String),
    Error(String),
    Probe { provider: usize, result: Result<u32, String> },
}

pub const PORT: u16 = 53;

struct Worker {
    events: Sender<Event>,
    repaint: egui::Context,
    shared: Arc<Shared>,
    tray: Arc<TrayStatus>,
    proxy: Option<ProxyHandle>,
    system_dns: bool,
    current: (usize, Mode),
}

pub fn spawn(shared: Arc<Shared>, tray: Arc<TrayStatus>, repaint: egui::Context) -> (Sender<Cmd>, Receiver<Event>, JoinHandle<()>) {
    let (cmd_tx, cmd_rx) = channel();
    let (ev_tx, ev_rx) = channel();
    tray.set(tray::OFF, "Not protected");
    let handle = std::thread::Builder::new()
        .name("nunudns-worker".into())
        .spawn(move || {
            let mut w = Worker { events: ev_tx, repaint, shared, tray, proxy: None, system_dns: false, current: (0, Mode::Doh) };
            w.recover();
            w.run(cmd_rx);
        })
        .expect("spawn worker");
    (cmd_tx, ev_rx, handle)
}

impl Worker {
    fn emit(&self, e: Event) {
        match &e {
            Event::Busy(s) => self.tray.set(tray::BUSY, s.clone()),
            Event::Connected { provider, system_dns: true, .. } => self.tray.set(tray::ON, format!("Protected by {}", PROVIDERS[*provider].name)),
            Event::Connected { .. } => self.tray.set(tray::ON, "Proxy running, Windows DNS unchanged"),
            Event::Disconnected => self.tray.set(tray::OFF, "Not protected"),
            _ => {}
        }
        let _ = self.events.send(e);
        self.repaint.request_repaint();
    }

    fn run(&mut self, cmds: Receiver<Cmd>) {
        while let Ok(cmd) = cmds.recv() {
            match cmd {
                Cmd::Connect { provider, mode } => {
                    let result = if self.proxy.is_some() { self.switch(provider, mode) } else { self.connect(provider, mode) };
                    match result {
                        Ok(ev) => self.emit(ev),
                        Err(e) => {
                            self.emit(if self.proxy.is_some() { self.connected_event() } else { Event::Disconnected });
                            self.emit(Event::Error(e));
                        }
                    }
                }
                Cmd::Disconnect => self.disconnect(),
                Cmd::ProbeAll(mode) => self.probe_all(mode),
                Cmd::FlushCache => {
                    if let Some(p) = &self.proxy {
                        p.clear_cache();
                    }
                    sysdns::flush_os_cache();
                    self.emit(Event::Notice("DNS cache cleared.".into()));
                }
                Cmd::ResetWindowsDns => self.reset_windows_dns(),
                Cmd::Quit(ack) => {
                    if self.system_dns {
                        let _ = sysdns::restore(); // on failure the backup stays for next launch
                    }
                    if let Some(p) = self.proxy.take() {
                        p.stop();
                    }
                    if let Some(ack) = ack {
                        let _ = ack.send(());
                    }
                    break;
                }
            }
        }
    }

    fn recover(&mut self) {
        if sysdns::has_backup() {
            if !sysdns::is_admin() {
                self.emit(Event::Error("Windows DNS still points to NunuDNS from a previous session. Run NunuDNS as administrator to restore it.".into()));
                return;
            }
            match sysdns::restore() {
                Ok(_) => self.emit(Event::Notice("NunuDNS did not close cleanly last time, so your previous Windows DNS settings were restored.".into())),
                Err(e) => self.emit(Event::Error(format!("Could not restore Windows DNS from the last session: {e}. Use Settings, Reset Windows DNS."))),
            }
        } else if sysdns::stray_loopback() {
            self.emit(Event::Notice(
                "Windows DNS is set to 127.0.0.1 by another program. If websites stop loading, use Settings, Reset Windows DNS.".into(),
            ));
        }
    }

    fn connected_event(&self) -> Event {
        let (provider, mode) = self.current;
        Event::Connected { provider, mode, system_dns: self.system_dns, latency_ms: 0 }
    }

    fn connect(&mut self, provider: usize, mode: Mode) -> Result<Event, String> {
        let p = &PROVIDERS[provider];
        self.emit(Event::Busy(format!("Connecting to {}", p.name)));

        let upstream = proxy::build_upstream(p, mode)?;
        let handle = proxy::start(upstream, self.shared.clone(), PORT)?;
        let latency_ms = match handle.check_current() {
            Ok(ms) => ms,
            Err(e) => {
                handle.stop();
                return Err(format!("{} is not reachable ({e}). Your DNS was not changed.", p.name));
            }
        };
        if let Err(e) = proxy::query_local(PORT) {
            handle.stop();
            return Err(format!("The local DNS listener did not answer ({e}). Your DNS was not changed."));
        }

        let mut system_dns = false;
        if sysdns::is_admin() {
            self.emit(Event::Busy("Switching Windows DNS".into()));
            if let Err(e) = sysdns::apply(handle.ipv6) {
                handle.stop();
                return Err(format!("Could not change Windows DNS: {e}"));
            }
            system_dns = true;
        } else {
            self.emit(Event::Error(
                "Not running as administrator: the proxy works on 127.0.0.1, but Windows DNS was not changed.".into(),
            ));
        }

        self.proxy = Some(handle);
        self.system_dns = system_dns;
        self.current = (provider, mode);
        Ok(Event::Connected { provider, mode, system_dns, latency_ms })
    }

    fn switch(&mut self, provider: usize, mode: Mode) -> Result<Event, String> {
        let p = &PROVIDERS[provider];
        self.emit(Event::Busy(format!("Switching to {}", p.name)));
        let upstream = proxy::build_upstream(p, mode)?;
        let handle = self.proxy.as_ref().expect("connected");
        let latency_ms = handle.check(&upstream).map_err(|e| format!("{} is not reachable ({e}). Still using the previous server.", p.name))?;
        handle.swap(upstream);
        self.current = (provider, mode);
        Ok(Event::Connected { provider, mode, system_dns: self.system_dns, latency_ms })
    }

    fn disconnect(&mut self) {
        if self.proxy.is_none() {
            self.emit(Event::Disconnected);
            return;
        }
        self.emit(Event::Busy("Restoring Windows DNS".into()));
        if self.system_dns {
            if let Err(e) = sysdns::restore() {
                // Keep serving: stopping now would leave Windows pointing at a dead proxy.
                self.emit(self.connected_event());
                self.emit(Event::Error(format!("Could not restore Windows DNS ({e}). Still connected so you stay online. Try Settings, Reset Windows DNS.")));
                return;
            }
            self.system_dns = false;
        }
        if let Some(p) = self.proxy.take() {
            p.stop();
        }
        self.emit(Event::Disconnected);
    }

    fn reset_windows_dns(&mut self) {
        if !sysdns::is_admin() {
            self.emit(Event::Error("Resetting Windows DNS needs administrator rights.".into()));
            return;
        }
        self.emit(Event::Busy("Resetting Windows DNS".into()));
        match sysdns::reset_all() {
            Ok(()) => {
                self.system_dns = false;
                if let Some(p) = self.proxy.take() {
                    p.stop();
                }
                self.emit(Event::Disconnected);
                self.emit(Event::Notice("Windows DNS is back to automatic.".into()));
            }
            Err(e) => {
                self.emit(if self.proxy.is_some() { self.connected_event() } else { Event::Disconnected });
                self.emit(Event::Error(format!("Reset failed: {e}")));
            }
        }
    }

    fn probe_all(&self, mode: Mode) {
        for (i, p) in PROVIDERS.iter().enumerate().filter(|(_, p)| p.supports(mode)) {
            let (tx, repaint) = (self.events.clone(), self.repaint.clone());
            std::thread::spawn(move || {
                let _ = tx.send(Event::Probe { provider: i, result: proxy::probe(p, mode) });
                repaint.request_repaint();
            });
        }
    }
}
