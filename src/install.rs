use crate::sysdns::powershell;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

const TASK_NAME: &str = "NunuDNS";

fn programs_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    base.join("Programs").join("NunuDNS")
}

fn shortcut_path() -> PathBuf {
    let base = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_default();
    base.join(r"Microsoft\Windows\Start Menu\Programs\NunuDNS.lnk")
}

fn ps_quote(p: &Path) -> String {
    format!("'{}'", p.display().to_string().replace('\'', "''"))
}

pub fn installed_exe() -> PathBuf {
    programs_dir().join("NunuDNS.exe")
}

pub fn start_menu_installed() -> bool {
    shortcut_path().exists() && installed_exe().exists()
}

/// Copies this exe to %LOCALAPPDATA%\Programs\NunuDNS and adds a Start menu shortcut.
pub fn install_start_menu() -> Result<PathBuf, String> {
    let current = std::env::current_exe().map_err(|e| e.to_string())?;
    let target = installed_exe();
    let same = current.canonicalize().ok() == target.canonicalize().ok();
    if !same {
        std::fs::create_dir_all(programs_dir()).map_err(|e| e.to_string())?;
        std::fs::copy(&current, &target).map_err(|e| format!("copying NunuDNS.exe: {e} (close other NunuDNS windows first)"))?;
    }
    let script = format!(
        "$s = (New-Object -ComObject WScript.Shell).CreateShortcut({lnk}); $s.TargetPath = {exe}; $s.WorkingDirectory = {dir}; $s.Description = 'Encrypted DNS for Windows'; $s.Save()",
        lnk = ps_quote(&shortcut_path()),
        exe = ps_quote(&target),
        dir = ps_quote(&programs_dir()),
    );
    powershell(&script)?;
    Ok(target)
}

pub fn uninstall_start_menu() {
    let _ = std::fs::remove_file(shortcut_path());
}

/// Windows 11 puts new tray icons in the hidden overflow. Pin ours to the taskbar once per
/// exe location; after that the user's own choice in Windows Settings is left alone.
pub fn pin_tray_icon_once() {
    let Ok(exe) = std::env::current_exe() else { return };
    let marker = crate::config::data_dir().join("tray-pinned.txt");
    let done = std::fs::read_to_string(&marker).unwrap_or_default();
    let key = exe.display().to_string().to_lowercase();
    if done.lines().any(|l| l == key) {
        return;
    }
    let script = format!(
        r#"$exe = {exe}; $hit = $false
Get-ChildItem 'HKCU:\Control Panel\NotifyIconSettings' -ErrorAction SilentlyContinue | ForEach-Object {{
  if ((Get-ItemProperty $_.PSPath).ExecutablePath -eq $exe) {{ Set-ItemProperty $_.PSPath -Name IsPromoted -Value 1 -Type DWord; $hit = $true }}
}}
if ($hit) {{ 'pinned' }}"#,
        exe = ps_quote(&exe)
    );
    if powershell(&script).is_ok_and(|out| out == "pinned") {
        let _ = std::fs::write(&marker, format!("{done}{key}\n"));
    }
}

fn schtasks(args: &[&str]) -> Result<(), String> {
    let out = Command::new("schtasks").args(args).creation_flags(0x0800_0000).output().map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

pub fn autostart_enabled() -> bool {
    schtasks(&["/Query", "/TN", TASK_NAME]).is_ok()
}

/// A logon task with highest privileges, so it starts elevated without a UAC prompt.
pub fn set_autostart(enable: bool) -> Result<(), String> {
    if !enable {
        return schtasks(&["/Delete", "/TN", TASK_NAME, "/F"]);
    }
    let exe = install_start_menu()?;
    let action = format!("\"{}\" --minimized", exe.display());
    schtasks(&["/Create", "/TN", TASK_NAME, "/TR", &action, "/SC", "ONLOGON", "/RL", "HIGHEST", "/F"])
}
