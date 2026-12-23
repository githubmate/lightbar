//! Autostart-Programme beim Anmelden – sonst Explorers Aufgabe. Nur wenn
//! Lightbar als Shell registriert ist und von der Anmeldung gestartet wurde
//! (`--login`), einmal, auf einem eigenen Thread.
//!
//! Wie Explorer: `Run` (Benutzer, Computer, 32-Bit-Ansicht) und die
//! `Policies\Explorer\Run`-Einträge, `RunOnce` des Benutzers (Eintrag wird vor
//! dem Start gelöscht) und die beiden Autostart-Ordner. In den Einstellungen
//! (Apps → Autostart) abgeschaltete Einträge bleiben aus. Danach die
//! Autostart-Aufgaben der Store-Apps (`storetasks`).
//!
//! Protokolliert werden nur Anzahlen, keine Programmnamen oder Pfade.

use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::System::Environment::ExpandEnvironmentStringsW;
use windows_sys::Win32::System::Registry::*;
use windows_sys::Win32::System::Threading::*;

use crate::util::{log, w16};

const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN32: &str = r"Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Run";
const RUN_ONCE: &str = r"Software\Microsoft\Windows\CurrentVersion\RunOnce";
const POLICY_RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Policies\Explorer\Run";
const APPROVED: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved";

unsafe fn values(root: HKEY, path: &str) -> Vec<(String, Vec<u8>)> {
    let mut key: HKEY = null_mut();
    if RegOpenKeyExW(root, w16(path).as_ptr(), 0, KEY_READ, &mut key) != ERROR_SUCCESS {
        return vec![];
    }
    let mut out = Vec::new();
    for i in 0.. {
        let mut name = [0u16; 512];
        let mut name_len = name.len() as u32;
        let mut data = vec![0u8; 8192];
        let mut data_len = data.len() as u32;
        let r = RegEnumValueW(key, i, name.as_mut_ptr(), &mut name_len, null(), null_mut(), data.as_mut_ptr(), &mut data_len);
        if r == ERROR_NO_MORE_ITEMS {
            break;
        }
        if r != ERROR_SUCCESS {
            continue;
        }
        data.truncate(data_len as usize);
        out.push((String::from_utf16_lossy(&name[..name_len as usize]), data));
    }
    RegCloseKey(key);
    out
}

fn utf16_string(data: &[u8]) -> String {
    let w: Vec<u16> = data.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    let len = w.iter().position(|&c| c == 0).unwrap_or(w.len());
    String::from_utf16_lossy(&w[..len])
}

/// In „Autostart“ abgeschaltet? Erstes Byte ungerade = aus (rein, testbar).
fn disabled_flag(data: &[u8]) -> bool {
    data.first().is_some_and(|b| b & 1 == 1)
}

unsafe fn disabled(sub: &str, name: &str) -> bool {
    [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE].iter().any(|&root| values(root, &format!(r"{APPROVED}\{sub}")).iter().any(|(n, d)| n.eq_ignore_ascii_case(name) && disabled_flag(d)))
}

unsafe fn expand(s: &str) -> String {
    let src = w16(s);
    let mut buf = vec![0u16; 4096];
    let n = ExpandEnvironmentStringsW(src.as_ptr(), buf.as_mut_ptr(), buf.len() as u32) as usize;
    if n == 0 || n > buf.len() {
        return s.to_string();
    }
    String::from_utf16_lossy(&buf[..n - 1])
}

/// Befehlszeile starten (wie Explorer: ohne Shell, mit eigenem Prozess),
/// über einen kurzlebigen Zwischenprozess (siehe `detached`).
pub(crate) unsafe fn run_command(cmd: &str) -> bool {
    detached("cmd", cmd).unwrap_or_else(|| run_direct(cmd))
}

/// Datei öffnen wie ein Doppelklick (Autostart-Ordner), ebenfalls abgekoppelt.
unsafe fn open_detached(path: &str) -> bool {
    detached("open", path).unwrap_or_else(|| crate::util::shell_exec("open", path, ""))
}

/// Zwischenprozess: `lightbar.exe --detach cmd|open <Ziel>`.
pub const DETACH_ARG: &str = "--detach";

/// Startet das Ziel über `lightbar.exe --detach …`, der es startet und sofort
/// endet. So ist Lightbar nicht der (lebende) Elternprozess: Der Task-Manager
/// ordnet Programme sonst samt all ihren Hilfsprozessen (WebView2 & Co.) unter
/// Lightbar ein und zählt ihren Speicher dort mit. Explorer nimmt er von
/// dieser Gruppierung aus, Lightbar als Shell nicht.
/// `None`, wenn der Zwischenprozess nicht lief (dann direkt starten).
unsafe fn detached(mode: &str, target: &str) -> Option<bool> {
    let exe = std::env::current_exe().ok()?;
    let status = std::process::Command::new(exe).args([DETACH_ARG, mode, target]).status().ok()?;
    // Exit-Code 2: unbekannter Modus (ältere exe nach Update) – direkt starten.
    match status.code() {
        Some(0) => Some(true),
        Some(1) => Some(false),
        _ => None,
    }
}

/// Im Zwischenprozess (`main`, vor allem anderen): Ziel starten, Exit-Code
/// 0 = gestartet, 1 = fehlgeschlagen, 2 = unbekannter Modus.
pub fn detach_main(args: &[String]) -> i32 {
    let ok = match (args.first().map(String::as_str), args.get(1)) {
        (Some("cmd"), Some(cmd)) => unsafe { run_direct(cmd) },
        (Some("open"), Some(path)) => unsafe { open_now(path) },
        (Some(crate::storetasks::ARG), None) => crate::storetasks::helper_main(),
        (Some(crate::shellkeys::RUN_ARG), None) => unsafe { crate::shellkeys::run_dialog_main() },
        _ => return 2,
    };
    if ok { 0 } else { 1 }
}

/// ShellExecuteEx mit SEE_MASK_NOASYNC: kehrt erst zurück, wenn der Start
/// übergeben ist – der Zwischenprozess endet gleich danach.
unsafe fn open_now(path: &str) -> bool {
    use windows_sys::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW};
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    let _com = crate::util::ComGuard::sta();
    let (verb, file) = (w16("open"), w16(path));
    let mut info: SHELLEXECUTEINFOW = std::mem::zeroed();
    info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
    info.fMask = SEE_MASK_NOASYNC;
    info.lpVerb = verb.as_ptr();
    info.lpFile = file.as_ptr();
    info.nShow = SW_SHOWNORMAL;
    ShellExecuteExW(&mut info) != 0
}

unsafe fn run_direct(cmd: &str) -> bool {
    let mut line = w16(&expand(cmd));
    let mut si: STARTUPINFOW = std::mem::zeroed();
    si.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
    let mut pi: PROCESS_INFORMATION = std::mem::zeroed();
    let ok = CreateProcessW(null(), line.as_mut_ptr(), null(), null(), 0, CREATE_DEFAULT_ERROR_MODE, null(), null(), &si, &mut pi) != 0;
    if ok {
        CloseHandle(pi.hThread);
        CloseHandle(pi.hProcess);
    }
    ok
}

fn is_lightbar(cmd: &str) -> bool {
    cmd.to_ascii_lowercase().contains("lightbar.exe")
}

unsafe fn run_all() {
    let (mut started, mut failed, mut off) = (0, 0, 0);
    let mut count = |ok: bool| if ok { started += 1 } else { failed += 1 };
    // Run-Schlüssel: Benutzer, Computer, Computer (32 Bit), Richtlinien.
    let sources: [(HKEY, &str, &str); 5] = [
        (HKEY_CURRENT_USER, RUN, "Run"),
        (HKEY_LOCAL_MACHINE, RUN, "Run"),
        (HKEY_LOCAL_MACHINE, RUN32, "Run32"),
        (HKEY_CURRENT_USER, POLICY_RUN, ""),
        (HKEY_LOCAL_MACHINE, POLICY_RUN, ""),
    ];
    for (root, path, approved) in sources {
        for (name, data) in values(root, path) {
            let cmd = utf16_string(&data);
            if cmd.is_empty() || is_lightbar(&cmd) {
                continue;
            }
            if !approved.is_empty() && disabled(approved, &name) {
                off += 1;
                continue;
            }
            count(run_command(&cmd));
        }
    }
    // RunOnce des Benutzers: wie Explorer vor dem Start löschen (Name mit „!“:
    // erst nach erfolgreichem Start).
    let mut key: HKEY = null_mut();
    // Mit Store-App-Host führt dieser sie aus (`apphost`), sonst liefen sie doppelt.
    if !crate::apphost::runs_run_once() && RegOpenKeyExW(HKEY_CURRENT_USER, w16(RUN_ONCE).as_ptr(), 0, KEY_READ | KEY_SET_VALUE, &mut key) == ERROR_SUCCESS {
        for (name, data) in values(HKEY_CURRENT_USER, RUN_ONCE) {
            let cmd = utf16_string(&data);
            let after = name.starts_with('!');
            let n = w16(&name);
            if !after {
                RegDeleteValueW(key, n.as_ptr());
            }
            let ok = !cmd.is_empty() && run_command(&cmd);
            if after && ok {
                RegDeleteValueW(key, n.as_ptr());
            }
            count(ok);
        }
        RegCloseKey(key);
    }
    // Autostart-Ordner (Benutzer und alle Benutzer).
    let folders = [
        std::env::var("APPDATA").ok().map(|a| format!(r"{a}\Microsoft\Windows\Start Menu\Programs\Startup")),
        std::env::var("ProgramData").ok().map(|a| format!(r"{a}\Microsoft\Windows\Start Menu\Programs\StartUp")),
    ];
    for dir in folders.into_iter().flatten() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.eq_ignore_ascii_case("desktop.ini") || e.path().is_dir() {
                continue;
            }
            if disabled("StartupFolder", &name) {
                off += 1;
                continue;
            }
            count(open_detached(&e.path().to_string_lossy()));
        }
    }
    log(&format!("Autostart: {started} gestartet, {failed} fehlgeschlagen, {off} abgeschaltet"));
}

/// Beim Anmelden (Lightbar als Shell): Autostart-Programme auf eigenem Thread.
pub fn spawn() {
    std::thread::spawn(|| unsafe {
        let _com = crate::util::ComGuard::sta();
        run_all();
        crate::storetasks::start();
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn approval_flags() {
        assert!(!disabled_flag(&[2, 0, 0]));
        assert!(!disabled_flag(&[6]));
        assert!(disabled_flag(&[3, 0]));
        assert!(disabled_flag(&[7]));
        assert!(!disabled_flag(&[]));
    }

    #[test]
    fn registry_strings_and_prefixes() {
        let data: Vec<u8> = "C:\\a.exe /x\0".encode_utf16().flat_map(|c| c.to_le_bytes()).collect();
        assert_eq!(utf16_string(&data), "C:\\a.exe /x");
        assert!(is_lightbar("\"C:\\x\\Lightbar.exe\""));
    }
}
