//! Points Windows at the local proxy and puts the original settings back.
//! The original settings are written to disk *before* anything changes, so a crash or
//! a killed process is repaired on the next launch instead of leaving the PC offline.

use crate::config::data_dir;
use serde::{Deserialize, Serialize};
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Adapter {
    pub index: u32,
    pub alias: String,
    /// Statically configured servers; empty means "automatic (DHCP)".
    pub v4: Vec<String>,
    pub v6: Vec<String>,
}

pub fn is_admin() -> bool {
    unsafe { windows_sys::Win32::UI::Shell::IsUserAnAdmin() != 0 }
}

fn hidden(program: &str) -> Command {
    let mut c = Command::new(program);
    c.creation_flags(CREATE_NO_WINDOW);
    c
}

pub fn powershell(script: &str) -> Result<String, String> {
    let out = hidden("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", script])
        .output()
        .map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn netsh(args: &[&str]) -> Result<(), String> {
    let out = hidden("netsh").args(args).output().map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        let msg = String::from_utf8_lossy(&out.stdout);
        Err(msg.split_whitespace().collect::<Vec<_>>().join(" "))
    }
}

const LIST_SCRIPT: &str = r#"
$list = @(Get-NetAdapter -Physical | Where-Object Status -eq 'Up' | ForEach-Object {
  $g = $_.InterfaceGuid
  $v4 = (Get-ItemProperty -Path "HKLM:\SYSTEM\CurrentControlSet\Services\Tcpip\Parameters\Interfaces\$g" -Name NameServer -ErrorAction SilentlyContinue).NameServer
  $v6 = (Get-ItemProperty -Path "HKLM:\SYSTEM\CurrentControlSet\Services\Tcpip6\Parameters\Interfaces\$g" -Name NameServer -ErrorAction SilentlyContinue).NameServer
  [pscustomobject]@{ index = [int]$_.ifIndex; alias = [string]$_.Name; v4 = [string]$v4; v6 = [string]$v6 }
})
ConvertTo-Json -InputObject $list -Compress
"#;

#[derive(Deserialize)]
struct RawAdapter {
    index: u32,
    alias: String,
    v4: String,
    v6: String,
}

fn split_servers(s: &str) -> Vec<String> {
    s.split(|c: char| c == ',' || c.is_whitespace()).filter(|x| !x.is_empty()).map(String::from).collect()
}

/// Connected physical adapters (skips VPN/virtual ones such as Tailscale, WARP, NordLynx).
pub fn list_adapters() -> Result<Vec<Adapter>, String> {
    let json = powershell(LIST_SCRIPT)?;
    let raw: Vec<RawAdapter> = serde_json::from_str(&json).map_err(|e| format!("reading adapters: {e}"))?;
    Ok(raw
        .into_iter()
        .map(|r| Adapter { index: r.index, alias: r.alias, v4: split_servers(&r.v4), v6: split_servers(&r.v6) })
        .collect())
}

fn is_ours(servers: &[String]) -> bool {
    servers.iter().all(|s| s == "127.0.0.1" || s == "::1")
}

fn backup_path() -> PathBuf {
    data_dir().join("dns-backup.json")
}

pub fn has_backup() -> bool {
    backup_path().exists()
}

fn set_family(family: &str, index: u32, servers: &[String]) -> Result<(), String> {
    let name = format!("name={index}");
    let Some((first, rest)) = servers.split_first() else {
        return netsh(&["interface", family, "set", "dnsservers", &name, "source=dhcp"]);
    };
    netsh(&["interface", family, "set", "dnsservers", &name, "source=static", &format!("address={first}"), "register=primary", "validate=no"])?;
    for (i, s) in rest.iter().enumerate() {
        netsh(&["interface", family, "add", "dnsservers", &name, &format!("address={s}"), &format!("index={}", i + 2), "validate=no"])?;
    }
    Ok(())
}

pub fn flush_os_cache() {
    let _ = hidden("ipconfig").arg("/flushdns").output();
}

/// Saves the current settings, then sends every connected adapter's DNS to the proxy.
pub fn apply(ipv6_listener: bool) -> Result<usize, String> {
    let mut adapters = list_adapters()?;
    if adapters.is_empty() {
        return Err("No connected network adapter found.".into());
    }
    for a in &mut adapters {
        // If a previous run left 127.0.0.1 behind, the real original was automatic.
        if is_ours(&a.v4) {
            a.v4.clear();
        }
        if is_ours(&a.v6) {
            a.v6.clear();
        }
    }
    let json = serde_json::to_string_pretty(&adapters).map_err(|e| e.to_string())?;
    std::fs::write(backup_path(), json).map_err(|e| format!("saving DNS backup: {e}"))?;

    let v6_target = if ipv6_listener { "::1" } else { "none" };
    for a in &adapters {
        let result = set_family("ipv4", a.index, &["127.0.0.1".into()]).and_then(|_| {
            let name = format!("name={}", a.index);
            netsh(&["interface", "ipv6", "set", "dnsservers", &name, "source=static", &format!("address={v6_target}"), "register=primary", "validate=no"])
        });
        if let Err(e) = result {
            let _ = restore();
            return Err(format!("{}: {e}", a.alias));
        }
    }
    flush_os_cache();
    Ok(adapters.len())
}

/// Puts back whatever `apply` saved. Returns false when there was nothing to restore.
pub fn restore() -> Result<bool, String> {
    let Ok(text) = std::fs::read_to_string(backup_path()) else { return Ok(false) };
    let saved: Vec<Adapter> = serde_json::from_str(&text).map_err(|e| format!("reading DNS backup: {e}"))?;
    let errors: Vec<String> = saved
        .iter()
        .filter_map(|a| {
            set_family("ipv4", a.index, &a.v4)
                .and_then(|_| set_family("ipv6", a.index, &a.v6))
                .err()
                .map(|e| format!("{}: {e}", a.alias))
        })
        .collect();
    flush_os_cache();
    if errors.is_empty() {
        let _ = std::fs::remove_file(backup_path());
        Ok(true)
    } else {
        Err(errors.join("; "))
    }
}

/// Emergency reset: every connected adapter back to automatic DNS, backup discarded.
pub fn reset_all() -> Result<(), String> {
    for a in list_adapters()? {
        set_family("ipv4", a.index, &[]).and_then(|_| set_family("ipv6", a.index, &[])).map_err(|e| format!("{}: {e}", a.alias))?;
    }
    let _ = std::fs::remove_file(backup_path());
    flush_os_cache();
    Ok(())
}

/// True when Windows DNS points at 127.0.0.1 without a backup from us (e.g. another tool crashed).
pub fn stray_loopback() -> bool {
    list_adapters().map(|list| list.iter().any(|a| a.v4.iter().any(|s| s == "127.0.0.1"))).unwrap_or(false)
}
