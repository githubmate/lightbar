//! Lightbar als Shell dieses Benutzers registrieren (nur auf ausdrücklichen
//! Wunsch: `--install-shell` / `--uninstall-shell`).
//!
//! Geschrieben wird allein `HKCU\Software\Microsoft\Windows NT\CurrentVersion\
//! Winlogon\Shell` – nur für diesen Benutzer, keine Administratorrechte, keine
//! Systemdateien. Steht dort nicht Explorer, wird ein später gestartetes
//! `explorer.exe` nur ein Ordnerfenster statt der Shell (auf dem ARM64-Gerät
//! geprüft). Genau das verhindert, dass Explorers Shell zurückkommt.
//!
//! Rückfall: Soll Explorer wieder Shell werden (Beenden über das Menü, Wächter
//! gibt auf), wird der Wert vorher entfernt – beim Beenden danach wieder
//! gesetzt, beim Aufgeben nicht. Ein Absturz mittendrin lässt ihn entfernt:
//! dann startet beim nächsten Anmelden wieder Explorer (die sichere Seite).
//!
//! Notfall: Strg+Umschalt+Esc → Neuen Task ausführen →
//! `reg delete "HKCU\Software\Microsoft\Windows NT\CurrentVersion\Winlogon" /v Shell /f`

use std::ptr::null_mut;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::System::Registry::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::util::{log, w16};

const KEY: &str = r"Software\Microsoft\Windows NT\CurrentVersion\Winlogon";
const NAME: &str = "Shell";
/// Zweites Argument im Shell-Eintrag: Start durch die Anmeldung (Autostart-
/// Programme ausführen). Neustarts durch den Wächter haben es nicht.
pub const LOGIN_ARG: &str = "--login";

/// Der Shell-Wert dieses Benutzers, falls gesetzt.
pub fn value() -> Option<String> {
    unsafe {
        let (k, n) = (w16(KEY), w16(NAME));
        let mut bytes: u32 = 0;
        if RegGetValueW(HKEY_CURRENT_USER, k.as_ptr(), n.as_ptr(), RRF_RT_REG_SZ, null_mut(), null_mut(), &mut bytes) != ERROR_SUCCESS {
            return None;
        }
        let mut buf = vec![0u16; bytes as usize / 2 + 1];
        let mut bytes = (buf.len() * 2) as u32;
        if RegGetValueW(HKEY_CURRENT_USER, k.as_ptr(), n.as_ptr(), RRF_RT_REG_SZ, null_mut(), buf.as_mut_ptr() as _, &mut bytes) != ERROR_SUCCESS {
            return None;
        }
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        Some(String::from_utf16_lossy(&buf[..len]))
    }
}

/// Zeigt der Wert auf Lightbar? (rein, testbar)
fn is_ours(v: &str) -> bool {
    v.to_ascii_lowercase().contains("lightbar.exe")
}

pub fn installed() -> bool {
    value().is_some_and(|v| is_ours(&v))
}

/// Wert setzen (`Some`) oder entfernen (`None`).
pub fn set(v: Option<&str>) -> bool {
    unsafe {
        let mut key: HKEY = null_mut();
        if RegCreateKeyExW(HKEY_CURRENT_USER, w16(KEY).as_ptr(), 0, null_mut(), 0, KEY_SET_VALUE, null_mut(), &mut key, null_mut()) != ERROR_SUCCESS {
            return false;
        }
        let n = w16(NAME);
        let ok = match v {
            Some(v) => {
                let data = w16(v);
                RegSetValueExW(key, n.as_ptr(), 0, REG_SZ, data.as_ptr() as *const u8, (data.len() * 2) as u32) == ERROR_SUCCESS
            }
            None => matches!(RegDeleteValueW(key, n.as_ptr()), ERROR_SUCCESS | ERROR_FILE_NOT_FOUND),
        };
        RegCloseKey(key);
        ok
    }
}

/// Eintrag für diese exe (rein, testbar).
fn entry(exe: &str) -> String {
    format!("\"{exe}\" {} {LOGIN_ARG}", crate::shellmode::ARG)
}

fn message(text: &str) {
    unsafe {
        MessageBoxW(null_mut(), w16(text).as_ptr(), w16("Lightbar").as_ptr(), MB_OK | MB_ICONINFORMATION | MB_SETFOREGROUND);
    }
}

const EMERGENCY: &str = "Ctrl+Shift+Esc → Run new task →\nreg delete \"HKCU\\Software\\Microsoft\\Windows NT\\CurrentVersion\\Winlogon\" /v Shell /f";

/// `--install-shell` / `--uninstall-shell`. `true`: Argument erkannt.
pub fn handle_args() -> bool {
    match std::env::args().nth(1).as_deref() {
        Some("--install-shell") => {
            let Ok(me) = std::env::current_exe() else { return true };
            let me = me.to_string_lossy().into_owned();
            match value() {
                Some(v) if !is_ours(&v) => {
                    log("Shell-Registrierung abgelehnt: ein anderer eigener Shell-Eintrag ist gesetzt");
                    message(&format!("A custom shell is already set for this user and was left unchanged:\n\n{v}"));
                }
                _ => {
                    let ok = set(Some(&entry(&me)));
                    log(&format!("Lightbar als Shell registriert: {ok}"));
                    message(&if ok {
                        format!(
                            "Lightbar is now your shell from the next sign-in (this user only).\n\n{me}\n\nDon't move or delete this file while it is registered.\nUndo: lightbar.exe --uninstall-shell\nEmergency without a taskbar:\n{EMERGENCY}"
                        )
                    } else {
                        "Could not write the registry value; nothing was changed.".into()
                    });
                }
            }
            true
        }
        Some("--uninstall-shell") => {
            let ours = installed();
            let ok = !ours || set(None);
            log(&format!("Shell-Registrierung entfernt: {ok} (war gesetzt: {ours})"));
            message(if !ours {
                "Lightbar was not registered as your shell. Nothing changed."
            } else if ok {
                "Explorer is your shell again from the next sign-in."
            } else {
                "Could not remove the registry value."
            });
            true
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entry_is_quoted_and_marks_login() {
        assert_eq!(entry(r"C:\Tools\lightbar.exe"), r#""C:\Tools\lightbar.exe" --shell-test --login"#);
        assert!(is_ours(&entry(r"C:\Tools\LightBar.EXE")));
        assert!(!is_ours("explorer.exe"));
    }
}
