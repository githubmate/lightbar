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

/// Explorers "Explorer beenden" (WM_USER + 436 an Shell_TrayWnd).
const WM_EXIT_EXPLORER: u32 = 0x5B4;
/// So lange darf Explorer zum Beenden brauchen (auf dem Testgerät > 10 s).
const EXIT_WAIT_MS: u32 = 15_000;
/// Nach dem Beenden-Zwang noch so lange auf das Prozessende warten.
const KILL_WAIT_MS: u32 = 5_000;

/// Beim Start: Testmodus aus Argument oder Umgebung übernehmen. Die
/// Umgebungsvariable wird danach entfernt; `child_env` setzt sie gezielt.
pub fn init() {
    let on = std::env::args().nth(1).as_deref() == Some(ARG) || std::env::var_os(ENV).is_some();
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
        if h.is_null() || (h != ours && !is_lightbar(h)) {
            return h;
        }
    }
}

unsafe fn is_lightbar(h: HWND) -> bool {
    let mut pid = 0u32;
    GetWindowThreadProcessId(h, &mut pid);
    pid == GetCurrentProcessId() || process_name(pid).is_some_and(|n| n == "lightbar.exe")
}

unsafe fn process_name(pid: u32) -> Option<String> {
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
pub unsafe fn start_explorer() {
    if !explorer_tray(null_mut()).is_null() {
        return;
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
}

/// Läuft ein Prozess dieses Namens in unserer Sitzung?
unsafe fn running_in_session(name: &str) -> bool {
    use windows_sys::Win32::System::Diagnostics::ToolHelp::*;
    use windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId;
    let mut mine = 0u32;
    if ProcessIdToSessionId(GetCurrentProcessId(), &mut mine) == 0 {
        return false;
    }
    let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
    if snap == INVALID_HANDLE_VALUE {
        return false;
    }
    let mut e: PROCESSENTRY32W = std::mem::zeroed();
    e.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
    let mut found = false;
    let mut ok = Process32FirstW(snap, &mut e) != 0;
    while ok && !found {
        let n = e.szExeFile.iter().position(|&c| c == 0).unwrap_or(e.szExeFile.len());
        if String::from_utf16_lossy(&e.szExeFile[..n]).eq_ignore_ascii_case(name) {
            let mut s = 0u32;
            found = ProcessIdToSessionId(e.th32ProcessID, &mut s) != 0 && s == mine;
        }
        ok = Process32NextW(snap, &mut e) != 0;
    }
    CloseHandle(snap);
    found
}

/// Paketfamilie des ShellExperienceHost (Toasts, Benachrichtigungscenter).
const EXPERIENCE_HOST_FAMILY: &str = "Microsoft.Windows.ShellExperienceHost_cw5n1h2txyewy";
const EXPERIENCE_HOST_EXE: &str = "ShellExperienceHost.exe";

/// App-IDs aus dem Manifest des Pakets (`<Application Id="…"`), damit nicht
/// nur eine geratene AUMID probiert wird.
fn experience_host_app_ids() -> Vec<String> {
    let windir = std::env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".into());
    let manifest = std::path::Path::new(&windir).join("SystemApps").join(EXPERIENCE_HOST_FAMILY).join("AppxManifest.xml");
    let text = std::fs::read_to_string(&manifest).unwrap_or_default();
    let mut ids: Vec<String> = text
        .split("<Application ")
        .skip(1)
        .filter_map(|a| a.split("Id=\"").nth(1)?.split('"').next().map(str::to_string))
        .collect();
    if ids.is_empty() {
        log(&format!("Shell-Test: Manifest des Toast-Hosts nicht lesbar ({})", manifest.display()));
        ids.push("App".into());
    }
    ids
}

/// Toasts zeichnet ShellExperienceHost. Ohne Explorer läuft er nicht von
/// selbst; hier werden nacheinander alle bekannten Wege probiert und jedes
/// Ergebnis protokolliert (der Test auf echter Hardware entscheidet, ob
/// einer davon reicht). Läuft auf einem eigenen Thread: Zwischen den
/// Versuchen wird je 3 s gewartet.
pub unsafe fn ensure_experience_host() {
    if running_in_session(EXPERIENCE_HOST_EXE) {
        log("Shell-Test: ShellExperienceHost läuft");
        return;
    }
    std::thread::spawn(|| unsafe {
        use windows::core::HSTRING;
        use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_LOCAL_SERVER, COINIT_APARTMENTTHREADED};
        use windows::Win32::UI::Shell::{ApplicationActivationManager, IApplicationActivationManager, AO_NONE, AO_NOERRORUI};
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let settle = || {
            std::thread::sleep(std::time::Duration::from_secs(3));
            running_in_session(EXPERIENCE_HOST_EXE)
        };
        let manager = CoCreateInstance::<_, IApplicationActivationManager>(&ApplicationActivationManager, None, CLSCTX_LOCAL_SERVER);
        for id in experience_host_app_ids() {
            let aumid = format!("{EXPERIENCE_HOST_FAMILY}!{id}");
            let r = manager.as_ref().map_err(Clone::clone).and_then(|m| m.ActivateApplication(&HSTRING::from(aumid.as_str()), &HSTRING::new(), AO_NONE | AO_NOERRORUI));
            let hr = r.as_ref().err().map_or(0, |e| e.code().0);
            let up = settle();
            log(&format!("Shell-Test: Toast-Host über Aktivierung von {aumid}: 0x{hr:08X}, läuft danach: {up}"));
            if up {
                return;
            }
        }
        for uri in ["ms-actioncenter:", "ms-actioncenter:controlcenter"] {
            let ok = crate::util::shell_exec("open", uri, "");
            let up = settle();
            log(&format!("Shell-Test: Toast-Host über {uri}: gestartet {ok}, läuft danach: {up}"));
            if up {
                return;
            }
        }
        log("Shell-Test: Toast-Host ließ sich nicht starten");
    });
}

/// Nach dem Anlegen der Leiste: Explorers Shell regulär beenden. Gewartet
/// wird auf einem eigenen Thread (auf das Prozess-Handle, kein Abfragen im
/// Takt), damit die Leiste bedienbar bleibt – Explorer braucht dafür auf dem
/// Testgerät mehr als 10 s. Das Ergebnis kommt als `bar::WM_BAR_SHELL_STOPPED`
/// (wParam 1 = Explorer beendet). `false`: Explorer ließ sich nicht einmal
/// bitten – dann läuft Lightbar wie gewohnt daneben.
pub unsafe fn enter(ours: HWND) -> bool {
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
    let (proc, bar) = (proc as isize, ours as isize);
    std::thread::spawn(move || unsafe {
        let t = std::time::Instant::now();
        let mut done = WaitForSingleObject(proc as HANDLE, EXIT_WAIT_MS) == WAIT_OBJECT_0;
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
    });
    true
}

/// Aus der Leiste, wenn `WM_BAR_SHELL_STOPPED` kommt. `false`: Explorer läuft
/// noch – der Aufrufer übernimmt dann wie gewohnt (verstecken).
pub unsafe fn on_stopped(ours: HWND, done: bool) -> bool {
    if !done && !explorer_tray(ours).is_null() {
        log("Shell-Test: Explorer endet nicht – Lightbar läuft neben Explorer weiter");
        ACTIVE.store(false, Ordering::Relaxed);
        return false;
    }
    finish_enter();
    true
}

unsafe fn finish_enter() {
    // Ohne Explorer zeichnet Windows keine Toasts: Lightbar übernimmt das.
    crate::toasts::start(windows_sys::Win32::System::LibraryLoader::GetModuleHandleW(null()));
    ensure_experience_host();
    crate::shell::announce_tray();
}
