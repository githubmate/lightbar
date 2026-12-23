//! Shell-Testmodus (`--shell-test`): Lightbar als einzige Shell dieser
//! Sitzung, ohne Explorer – aber ohne jede Änderung an der Registry.
//!
//! - Beim Start wird Explorers Shell regulär beendet (dieselbe Nachricht wie
//!   "Explorer beenden" im Kontextmenü der Taskleiste mit Strg+Umschalt). Ein
//!   reguläres Ende startet Winlogon nicht neu.
//! - ShellExperienceHost (zeichnet Toasts und das Benachrichtigungscenter)
//!   wird geprüft und, falls er fehlt, gestartet.
//! - Endet Lightbar regulär, startet es Explorer wieder. Stürzt es ab, startet
//!   der Wächter Lightbar neu (wieder im Testmodus); gibt er auf, startet er
//!   Explorer. Notfalls: Strg+Umschalt+Esc → Neuen Task ausführen → explorer.exe.
//!
//! Der Modus wird über eine Umgebungsvariable an Wächter und Neustarts
//! weitergegeben, nicht an Programme, die Lightbar startet.

use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::System::Threading::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::util::{log, w16};

pub const ARG: &str = "--shell-test";
/// Umgebungsvariable für Wächter und vom Wächter neu gestartete Instanzen.
pub const ENV: &str = "LIGHTBAR_SHELL_TEST";

static ACTIVE: AtomicBool = AtomicBool::new(false);
/// Ein Beenden von Explorer läuft gerade (zwischen `enter` und `on_stopped`).
static STOPPING: AtomicBool = AtomicBool::new(false);

/// Explorers "Explorer beenden" (WM_USER + 436 an Shell_TrayWnd).
const WM_EXIT_EXPLORER: u32 = 0x5B4;
/// So lange darf Explorer zum Beenden brauchen (auf dem Testgerät > 10 s).
const EXIT_WAIT_MS: u32 = 15_000;
/// Nach dem Beenden-Zwang noch so lange auf das Prozessende warten.
const KILL_WAIT_MS: u32 = 5_000;

/// Beim Start: Testmodus aus Argument oder Umgebung übernehmen. Die
/// Umgebungsvariable wird danach entfernt; `child_env` setzt sie gezielt.
pub fn init() {
    // Als Shell registriert (`--install-shell`): auch ohne Argument als Shell
    // starten – sonst liefe Lightbar nach einem manuellen Start neben Explorer.
    let on = std::env::args().nth(1).as_deref() == Some(ARG) || std::env::var_os(ENV).is_some() || (std::env::args().len() == 1 && crate::shellreg::installed());
    std::env::remove_var(ENV);
    ACTIVE.store(on, Ordering::Relaxed);
}

pub fn active() -> bool {
    ACTIVE.load(Ordering::Relaxed)
}

/// Für Wächter und Neustarts: Testmodus weitergeben.
pub fn child_env(cmd: &mut std::process::Command) {
    if active() {
        cmd.env(ENV, "1");
    }
}

/// Explorers Shell_TrayWnd (nicht unseres; `ours` darf null sein).
unsafe fn explorer_tray(ours: HWND) -> HWND {
    let class = w16("Shell_TrayWnd");
    let mut h = null_mut();
    loop {
        h = FindWindowExW(null_mut(), h, class.as_ptr(), null());
        if h.is_null() || (h != ours && !not_explorer(h)) {
            return h;
        }
    }
}

/// Leiste von Lightbar oder vom Store-App-Host (`apphost`), nicht von Explorer.
unsafe fn not_explorer(h: HWND) -> bool {
    let mut pid = 0u32;
    GetWindowThreadProcessId(h, &mut pid);
    pid == GetCurrentProcessId() || process_name(pid).is_some_and(|n| n == "lightbar.exe" || n == crate::apphost::EXE)
}

/// Gehört das Fenster zum Store-App-Host? Nur im Shell-Modus gibt es ihn.
pub(crate) unsafe fn host_window(h: HWND) -> bool {
    if !active() {
        return false;
    }
    let mut pid = 0u32;
    GetWindowThreadProcessId(h, &mut pid);
    process_name(pid).is_some_and(|n| n == crate::apphost::EXE)
}

pub(crate) unsafe fn process_name(pid: u32) -> Option<String> {
    let proc = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
    if proc.is_null() {
        return None;
    }
    let mut buf = [0u16; 1024];
    let mut len = buf.len() as u32;
    let ok = QueryFullProcessImageNameW(proc, PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut len);
    CloseHandle(proc);
    if ok == 0 {
        return None;
    }
    let path = String::from_utf16_lossy(&buf[..len as usize]).to_lowercase();
    Some(path.rsplit('\\').next().unwrap_or(&path).to_string())
}

/// Explorer als Shell starten, falls keine Explorer-Shell läuft.
///
/// Ist Lightbar als Shell registriert (`shellreg`), würde `explorer.exe` nur
/// ein Ordnerfenster. Dann wird der Eintrag vorher entfernt; `keep` setzt ihn
/// wieder, sobald Explorers Leiste da ist (Beenden über das Menü: nächste
/// Anmeldung wieder mit Lightbar). Ohne `keep` (Wächter gibt auf) bleibt er
/// entfernt: Bis zur erneuten Registrierung ist Explorer wieder die Shell.
pub unsafe fn start_explorer(keep: bool) {
    if !explorer_tray(null_mut()).is_null() {
        return;
    }
    // Der Store-App-Host besitzt das Shell-Fenster; Explorer würde sonst nur
    // ein Ordnerfenster.
    crate::apphost::stop();
    let registered = crate::shellreg::value().filter(|_| crate::shellreg::installed());
    if registered.is_some() {
        let ok = crate::shellreg::set(None);
        log(&format!("Shell-Registrierung für Explorers Start entfernt: {ok} (wird wieder gesetzt: {keep})"));
    }
    let windir = std::env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".into());
    let exe = std::path::Path::new(&windir).join("explorer.exe");
    // Welche explorer.exe noch laufen, hilft beim Deuten: Eine verbliebene
    // (Ordnerfenster) kann den Start an sich ziehen, statt eine Shell zu werden.
    let others = running_in_session("explorer.exe");
    match std::process::Command::new(&exe).spawn() {
        Ok(_) => log(&format!("Shell-Test: Explorer wieder gestartet (andere explorer.exe liefen: {others})")),
        Err(e) => log(&format!("Shell-Test: Explorer konnte nicht gestartet werden ({e})")),
    }
    if let (Some(v), true) = (registered, keep) {
        // Explorer liest den Eintrag beim Start: erst wieder setzen, wenn seine
        // Leiste steht (höchstens 30 s; nur dieses eine Mal beim Beenden).
        let t = std::time::Instant::now();
        while explorer_tray(null_mut()).is_null() && t.elapsed().as_secs() < 30 {
            std::thread::sleep(std::time::Duration::from_millis(250));
        }
        let ok = crate::shellreg::set(Some(&v));
        log(&format!("Shell-Registrierung wieder gesetzt: {ok} (Explorer-Leiste nach {} ms)", t.elapsed().as_millis()));
    }
}

/// Von der Anmeldung als registrierte Shell gestartet?
pub fn login() -> bool {
    std::env::args().nth(2).as_deref() == Some(crate::shellreg::LOGIN_ARG)
}

/// Winlogon mitteilen, dass die Shell bereit ist (wie Explorer und andere
/// Shells; ohne Wirkung, wenn es die Ereignisse nicht gibt).
pub unsafe fn signal_ready() {
    for name in ["Global\\msgina: ShellReadyEvent", "Local\\ShellDesktopSwitchEvent"] {
        let h = OpenEventW(EVENT_MODIFY_STATE, 0, w16(name).as_ptr());
        if !h.is_null() {
            SetEvent(h);
            CloseHandle(h);
        }
    }
}

/// Läuft ein Prozess dieses Namens in unserer Sitzung?
unsafe fn running_in_session(name: &str) -> bool {
    !pids_in_session(name).is_empty()
}

/// Prozesse dieses Namens in unserer Sitzung.
pub(crate) unsafe fn pids_in_session(name: &str) -> Vec<u32> {
    use windows_sys::Win32::System::Diagnostics::ToolHelp::*;
    use windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId;
    let mut found = Vec::new();
    let mut mine = 0u32;
    if ProcessIdToSessionId(GetCurrentProcessId(), &mut mine) == 0 {
        return found;
    }
    let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
    if snap == INVALID_HANDLE_VALUE {
        return found;
    }
    let mut e: PROCESSENTRY32W = std::mem::zeroed();
    e.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
    let mut ok = Process32FirstW(snap, &mut e) != 0;
    while ok {
        let n = e.szExeFile.iter().position(|&c| c == 0).unwrap_or(e.szExeFile.len());
        if String::from_utf16_lossy(&e.szExeFile[..n]).eq_ignore_ascii_case(name) {
            let mut s = 0u32;
            if ProcessIdToSessionId(e.th32ProcessID, &mut s) != 0 && s == mine {
                found.push(e.th32ProcessID);
            }
        }
        ok = Process32NextW(snap, &mut e) != 0;
    }
    CloseHandle(snap);
    found
}

/// Elternprozess (Name) eines Prozesses – zum Deuten, wer Explorer neu startet.
unsafe fn parent_name(pid: u32) -> String {
    use windows_sys::Win32::System::Diagnostics::ToolHelp::*;
    let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
    if snap == INVALID_HANDLE_VALUE {
        return "?".into();
    }
    let mut e: PROCESSENTRY32W = std::mem::zeroed();
    e.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
    let mut parent = None;
    let mut ok = Process32FirstW(snap, &mut e) != 0;
    while ok && parent.is_none() {
        if e.th32ProcessID == pid {
            parent = Some(e.th32ParentProcessID);
        }
        ok = Process32NextW(snap, &mut e) != 0;
    }
    CloseHandle(snap);
    match parent {
        Some(pp) => process_name(pp).unwrap_or_else(|| format!("beendet (PID {pp})")),
        None => "?".into(),
    }
}

/// Erneute Beenden-Versuche nach Explorers Rückkehr (Zeitpunkte).
static RETURNS: std::sync::Mutex<Vec<std::time::Instant>> = std::sync::Mutex::new(Vec::new());
/// Höchstens so oft je 10 Minuten; danach läuft Lightbar neben Explorer.
const MAX_RETURNS: usize = 3;

/// Aus der Leiste bei einem fremden "TaskbarCreated": Ist Explorers Shell
/// zurück (von Windows oder einem Programm neu gestartet), wird sie erneut
/// beendet. `true`: erledigt, der Aufrufer übernimmt nichts.
pub unsafe fn explorer_returned(ours: HWND) -> bool {
    if !active() {
        return false;
    }
    let ex = explorer_tray(ours);
    // Schon dabei (z. B. beim Start: Explorer meldet seine Leiste, während
    // Lightbar ihn gerade beendet) – kein zweites Beenden.
    if ex.is_null() || STOPPING.load(Ordering::Relaxed) {
        return true;
    }
    let mut pid = 0u32;
    GetWindowThreadProcessId(ex, &mut pid);
    let recent = {
        let Ok(mut r) = RETURNS.lock() else { return false };
        r.retain(|t| t.elapsed().as_secs() < 600);
        r.push(std::time::Instant::now());
        r.len()
    };
    log(&format!("Shell-Test: Explorer ist zurück (gestartet von {}), {recent}. Mal in 10 min", parent_name(pid)));
    if recent > MAX_RETURNS {
        log("Shell-Test: Explorer kommt immer wieder – Lightbar läuft neben Explorer weiter");
        ACTIVE.store(false, Ordering::Relaxed);
        crate::toasts::stop();
        // Wartet auf das Prozessende: nicht auf dem Thread der Leiste.
        std::thread::spawn(|| unsafe { crate::apphost::stop() });
        return false;
    }
    enter(ours)
}

const EXPERIENCE_HOST_EXE: &str = "ShellExperienceHost.exe";

/// Nach dem Anlegen der Leiste: Explorers Shell regulär beenden. Gewartet
/// wird auf einem eigenen Thread (auf das Prozess-Handle, kein Abfragen im
/// Takt), damit die Leiste bedienbar bleibt – Explorer braucht dafür auf dem
/// Testgerät mehr als 10 s. Das Ergebnis kommt als `bar::WM_BAR_SHELL_STOPPED`
/// (wParam 1 = Explorer beendet). `false`: Explorer ließ sich nicht einmal
/// bitten – dann läuft Lightbar wie gewohnt daneben.
pub unsafe fn enter(ours: HWND) -> bool {
    // Läuft schon: Beim Start kann Explorers "TaskbarCreated" (siehe
    // `explorer_returned`) dem Aufruf aus `main` zuvorkommen.
    if STOPPING.load(Ordering::Relaxed) {
        return true;
    }
    let ex = explorer_tray(ours);
    if ex.is_null() {
        // Neustart durch den Wächter: Explorer ist schon weg.
        finish_enter();
        return true;
    }
    let mut pid = 0u32;
    GetWindowThreadProcessId(ex, &mut pid);
    let proc = OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_TERMINATE, 0, pid);
    if proc.is_null() || PostMessageW(ex, WM_EXIT_EXPLORER, 0, 0) == 0 {
        log(&format!("Shell-Test: Explorer ließ sich nicht beenden (Fehler {})", GetLastError()));
        if !proc.is_null() {
            CloseHandle(proc);
        }
        ACTIVE.store(false, Ordering::Relaxed);
        return false;
    }
    log("Shell-Test: Explorer wird beendet …");
    STOPPING.store(true, Ordering::Relaxed);
    let (proc, bar) = (proc as isize, ours as isize);
    std::thread::spawn(move || unsafe {
        let t = std::time::Instant::now();
        // Explorer nimmt beim Beenden zurück, dass minimierte Fenster
        // verschwinden, und kann danach noch lange hängen: bis zu seinem Ende
        // immer wieder setzen, sonst stehen sie als Kästchen unten links.
        let mut done = false;
        while !done && t.elapsed().as_millis() < EXIT_WAIT_MS as u128 {
            done = WaitForSingleObject(proc as HANDLE, 250) == WAIT_OBJECT_0;
            crate::apphost::hide_minimized();
        }
        // Explorer hängt (z. B. an einem offenen Fehlerdialog) und endet nicht
        // regulär: im Testmodus erzwingen, mit Exit-Code 0, damit Winlogon ihn
        // nicht als abgestürzt neu startet. Lightbars Ende startet ihn wieder.
        if !done {
            let killed = TerminateProcess(proc as HANDLE, 0) != 0;
            done = killed && WaitForSingleObject(proc as HANDLE, KILL_WAIT_MS) == WAIT_OBJECT_0;
            log(&format!("Shell-Test: Explorer endete nicht regulär – erzwungen: {done}"));
        }
        CloseHandle(proc as HANDLE);
        log(&format!("Shell-Test: Explorer beendet: {done} (nach {} ms)", t.elapsed().as_millis()));
        PostMessageW(bar as HWND, crate::bar::WM_BAR_SHELL_STOPPED, done as usize, 0);
        // Windows ordnet die minimierten Fenster womöglich erst danach an.
        for pause in [1, 3] {
            std::thread::sleep(std::time::Duration::from_secs(pause));
            if active() {
                crate::apphost::hide_minimized();
            }
        }
    });
    true
}

/// Aus der Leiste, wenn `WM_BAR_SHELL_STOPPED` kommt. `false`: Explorer läuft
/// noch – der Aufrufer übernimmt dann wie gewohnt (verstecken).
pub unsafe fn on_stopped(ours: HWND, done: bool) -> bool {
    STOPPING.store(false, Ordering::Relaxed);
    if !done && !explorer_tray(ours).is_null() {
        log("Shell-Test: Explorer endet nicht – Lightbar läuft neben Explorer weiter");
        ACTIVE.store(false, Ordering::Relaxed);
        return false;
    }
    finish_enter();
    true
}

unsafe fn finish_enter() {
    crate::apphost::hide_minimized();
    // Store-Apps und Einstellungen: Windows' eigener Host statt Explorer.
    crate::apphost::start();
    // Ohne Explorer zeichnet Windows keine Toasts: Lightbar übernimmt das.
    crate::toasts::start(windows_sys::Win32::System::LibraryLoader::GetModuleHandleW(null()));
    // Ob Windows' eigener Toast-Host noch läuft (nur zur Information: Starten
    // lässt er sich ohne Explorer nicht, siehe Test-Protokolle).
    log(&format!("Shell-Test: ShellExperienceHost läuft: {}", running_in_session(EXPERIENCE_HOST_EXE)));
    // Touchpad-Gesten und Tasten für die Helligkeit (sonst Explorers Aufgabe).
    crate::hidkeys::start(crate::bar::hwnd());
    crate::shell::announce_tray();
    // Schwarzer Bildschirm ohne Explorer: zeigen, dass Lightbar bereit ist.
    crate::welcome::show();
}
