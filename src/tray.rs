//! System tray icon, single-instance handling and session-end cleanup.
//!
//! The tray lives on its own thread with its own Win32 message loop. eframe stops calling
//! `update` while the window is hidden, so anything that must keep working in the tray
//! (menu, icon state, show/quit requests) cannot depend on the egui frame loop.

use crate::config::Config;
use crate::providers;
use crate::worker::Cmd;
use eframe::egui;
use std::sync::atomic::{AtomicIsize, AtomicU8, Ordering::Relaxed};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, HWND, LPARAM, LRESULT, RECT, WAIT_OBJECT_0, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{MonitorFromWindow, MONITOR_DEFAULTTONULL};
use windows_sys::Win32::System::Threading::{CreateEventW, CreateMutexW, OpenEventW, SetEvent, WaitForSingleObject, EVENT_MODIFY_STATE};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallWindowProcW, DispatchMessageW, GetMessageW, GetWindowRect, IsIconic, IsWindowVisible, SetForegroundWindow, SetTimer, SetWindowLongPtrW, SetWindowPos,
    ShowWindowAsync, SystemParametersInfoW, TranslateMessage, GWLP_WNDPROC, MSG, SPI_GETWORKAREA, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER,
    SW_RESTORE, SW_SHOW, WM_QUERYENDSESSION,
};

pub const OFF: u8 = 0;
pub const BUSY: u8 = 1;
pub const ON: u8 = 2;

// Debug builds use their own names so they can run next to the installed app.
const SHOW_EVENT: &str = if cfg!(debug_assertions) { r"Local\NunuDNS.Dev.Show" } else { r"Local\NunuDNS.Show" };
const QUIT_EVENT: &str = if cfg!(debug_assertions) { r"Local\NunuDNS.Dev.Quit" } else { r"Local\NunuDNS.Quit" };
const INSTANCE_MUTEX: &str = if cfg!(debug_assertions) { r"Local\NunuDNS.Dev.Instance" } else { r"Local\NunuDNS.Instance" };

#[derive(Default)]
pub struct TrayStatus {
    state: AtomicU8,
    text: Mutex<String>,
}

impl TrayStatus {
    pub fn set(&self, state: u8, text: impl Into<String>) {
        *self.text.lock().unwrap() = text.into();
        self.state.store(state, Relaxed);
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

/// Named events another NunuDNS process can set to reach this one.
pub struct Signals {
    show: isize,
    quit: isize,
}

pub enum Instance {
    First(Signals),
    AlreadyRunning,
}

pub fn claim_instance() -> Instance {
    unsafe {
        let mutex = CreateMutexW(std::ptr::null(), 0, wide(INSTANCE_MUTEX).as_ptr());
        let err = GetLastError();
        if err == ERROR_ALREADY_EXISTS || (mutex.is_null() && err == ERROR_ACCESS_DENIED) {
            return Instance::AlreadyRunning;
        }
        // The mutex handle is intentionally kept open for the life of the process.
        let show = CreateEventW(std::ptr::null(), 0, 0, wide(SHOW_EVENT).as_ptr());
        let quit = CreateEventW(std::ptr::null(), 0, 0, wide(QUIT_EVENT).as_ptr());
        Instance::First(Signals { show: show as isize, quit: quit as isize })
    }
}

fn signal(name: &str) -> bool {
    unsafe {
        let h = OpenEventW(EVENT_MODIFY_STATE, 0, wide(name).as_ptr());
        if h.is_null() {
            return false;
        }
        let ok = SetEvent(h) != 0;
        CloseHandle(h);
        ok
    }
}

pub fn signal_show() -> bool {
    signal(SHOW_EVENT)
}

pub fn signal_quit() -> bool {
    signal(QUIT_EVENT)
}

fn fired(handle: isize) -> bool {
    handle != 0 && unsafe { WaitForSingleObject(handle as _, 0) } == WAIT_OBJECT_0
}

pub fn is_visible(hwnd: isize) -> bool {
    unsafe { IsWindowVisible(hwnd as HWND) != 0 }
}

/// eframe stops running frames while the window is hidden, so a viewport command alone
/// would never be processed. Show it through Win32 first, then let egui catch up so
/// winit's own idea of visibility matches the real window.
pub fn show_window(hwnd: isize, ctx: &egui::Context) {
    let h = hwnd as HWND;
    unsafe {
        // Started off-screen (tray start) or left on a monitor that is gone: centre it.
        if MonitorFromWindow(h, MONITOR_DEFAULTTONULL).is_null() {
            let mut win: RECT = std::mem::zeroed();
            let mut work: RECT = std::mem::zeroed();
            if GetWindowRect(h, &mut win) != 0 && SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut work as *mut RECT as _, 0) != 0 {
                let (w, ht) = (win.right - win.left, win.bottom - win.top);
                let x = work.left + ((work.right - work.left - w) / 2).max(0);
                let y = work.top + ((work.bottom - work.top - ht) / 2).max(0);
                SetWindowPos(h, std::ptr::null_mut(), x, y, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
            }
        }
        ShowWindowAsync(h, SW_SHOW);
        if IsIconic(h) != 0 {
            ShowWindowAsync(h, SW_RESTORE);
        }
        SetForegroundWindow(h);
    }
    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
    ctx.request_repaint();
}

// ------------------------------------------------------------- session end

type WndProc = unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT;

static PREV_WNDPROC: AtomicIsize = AtomicIsize::new(0);

unsafe extern "system" fn session_proc(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if msg == WM_QUERYENDSESSION && crate::sysdns::has_backup() {
        // Put Windows DNS back before shutdown/sign-out, or the PC may boot with DNS
        // pointing at a proxy that isn't running.
        let _ = crate::sysdns::restore();
    }
    let prev: WndProc = std::mem::transmute(PREV_WNDPROC.load(Relaxed));
    CallWindowProcW(Some(prev), h, msg, w, l)
}

/// Must be called on the thread that owns the window.
pub fn hook_session_end(hwnd: isize) {
    unsafe {
        let ours: WndProc = session_proc;
        let prev = SetWindowLongPtrW(hwnd as HWND, GWLP_WNDPROC, ours as usize as isize);
        if prev != 0 {
            PREV_WNDPROC.store(prev, Relaxed);
        }
    }
}

// ------------------------------------------------------------- tray thread

fn icon(rgba: &[u8]) -> Icon {
    Icon::from_rgba(rgba.to_vec(), 32, 32).expect("32x32 tray icon")
}

pub fn spawn(signals: Signals, status: Arc<TrayStatus>, cmds: Sender<Cmd>, hwnd: isize, repaint: egui::Context) {
    let _ = std::thread::Builder::new().name("nunudns-tray".into()).spawn(move || run(signals, status, cmds, hwnd, repaint));
}

fn run(signals: Signals, status: Arc<TrayStatus>, cmds: Sender<Cmd>, hwnd: isize, repaint: egui::Context) {
    let icon_on = icon(include_bytes!("../assets/tray-on.rgba"));
    let icon_off = icon(include_bytes!("../assets/tray-off.rgba"));

    let open = MenuItem::new("Open NunuDNS", true, None);
    let toggle = MenuItem::new("Connect", true, None);
    let quit = MenuItem::new("Quit NunuDNS", true, None);
    let menu = Menu::new();
    if menu.append_items(&[&open, &toggle, &PredefinedMenuItem::separator(), &quit]).is_err() {
        return;
    }
    let Ok(tray) = TrayIconBuilder::new()
        .with_icon(icon_off.clone())
        .with_tooltip("NunuDNS")
        .with_menu(Box::new(menu))
        .with_menu_on_left_click(false)
        .build()
    else {
        return;
    };

    // Explorer registers the icon a moment after it appears; pin it once that has happened.
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_secs(3));
        crate::install::pin_tray_icon_once();
    });

    let show = || show_window(hwnd, &repaint);

    unsafe { SetTimer(std::ptr::null_mut(), 0, 250, None) };
    let mut shown: Option<(u8, String)> = None;
    let mut msg: MSG = unsafe { std::mem::zeroed() };
    let mut quitting = false;

    while !quitting && unsafe { GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) } > 0 {
        unsafe {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        while let Ok(ev) = TrayIconEvent::receiver().try_recv() {
            if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = ev {
                show();
            }
        }
        while let Ok(ev) = MenuEvent::receiver().try_recv() {
            if ev.id == *open.id() {
                show();
            } else if ev.id == *quit.id() {
                quitting = true;
            } else if ev.id == *toggle.id() {
                match status.state.load(Relaxed) {
                    ON => {
                        status.set(BUSY, "Disconnecting");
                        let _ = cmds.send(Cmd::Disconnect);
                    }
                    OFF => {
                        let cfg = Config::load();
                        status.set(BUSY, "Connecting");
                        let _ = cmds.send(Cmd::Connect { provider: providers::index_of(&cfg.provider), mode: cfg.mode });
                    }
                    _ => {}
                }
            }
        }
        if fired(signals.show) {
            show();
        }
        if fired(signals.quit) {
            quitting = true;
        }

        let current = (status.state.load(Relaxed), status.text.lock().unwrap().clone());
        if shown.as_ref() != Some(&current) {
            let (state, text) = &current;
            let _ = tray.set_icon(Some(if *state == ON { icon_on.clone() } else { icon_off.clone() }));
            let _ = tray.set_tooltip(Some(format!("NunuDNS: {text}")));
            toggle.set_text(if *state == ON { "Disconnect" } else { "Connect" });
            toggle.set_enabled(*state != BUSY);
            shown = Some(current);
        }
    }

    // Quit: let the worker restore Windows DNS and stop the proxy before the process ends.
    let _ = tray.set_tooltip(Some("NunuDNS: Quitting"));
    let (ack_tx, ack_rx) = channel();
    let _ = cmds.send(Cmd::Quit(Some(ack_tx)));
    let _ = ack_rx.recv_timeout(Duration::from_secs(15));
    drop(tray);
    std::process::exit(0);
}
