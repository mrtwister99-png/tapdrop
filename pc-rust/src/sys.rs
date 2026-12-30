//! Systémové věci pro Windows: autostart, zobrazení okna, otevření v Průzkumníku.

use std::path::Path;

pub const WINDOW_TITLE: &str = "TapDrop";

#[cfg(windows)]
pub fn set_autostart(enable: bool) {
    use winreg::{enums::*, RegKey};
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    match hkcu.create_subkey("Software\\Microsoft\\Windows\\CurrentVersion\\Run") {
        Ok((key, _)) => {
            if enable {
                if let Ok(exe) = std::env::current_exe() {
                    let v = format!("\"{}\" --minimized", exe.display());
                    if let Err(e) = key.set_value("TapDrop", &v) {
                        tracing::warn!("Autostart: {e}");
                    }
                }
            } else {
                let _ = key.delete_value("TapDrop");
            }
        }
        Err(e) => tracing::warn!("Autostart registr: {e}"),
    }
}
#[cfg(not(windows))]
pub fn set_autostart(_enable: bool) {}

/// Zobrazí okno přímo přes Win32 (funguje i když je okno skryté a smyčka egui nekreslí).
#[cfg(windows)]
pub fn win_show() {
    use windows_sys::Win32::UI::WindowsAndMessaging::*;
    let title: Vec<u16> = WINDOW_TITLE.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let hwnd = FindWindowW(std::ptr::null(), title.as_ptr());
        if !hwnd.is_null() {
            ShowWindow(hwnd, SW_SHOW);
            ShowWindow(hwnd, SW_RESTORE);
            SetForegroundWindow(hwnd);
        }
    }
}
#[cfg(not(windows))]
pub fn win_show() {}

/// Otevře složku a soubor v ní označí. Když už soubor neexistuje, otevře aspoň složku.
#[cfg(windows)]
pub fn reveal(path: &Path) {
    use std::os::windows::process::CommandExt;
    // Průzkumník nerozumí lomítkům „/“
    let path = &std::path::PathBuf::from(path.to_string_lossy().replace('/', "\\"));
    if !path.exists() {
        if let Some(dir) = path.parent() {
            open_dir(dir);
        }
        return;
    }
    // uvozovky musí být jen kolem cesty, jinak Průzkumník u cest s mezerou otevře Dokumenty
    let _ = std::process::Command::new("explorer").raw_arg(format!("/select,\"{}\"", path.display())).spawn();
}
#[cfg(not(windows))]
pub fn reveal(_path: &Path) {}

pub fn open_dir(path: &Path) {
    let _ = std::process::Command::new("explorer").arg(path).spawn();
}
