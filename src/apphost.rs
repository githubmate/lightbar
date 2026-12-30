//! Host for Store apps in shell mode: Windows' own `ShellAppRuntime.exe`.
//!
//! Store apps and the Settings app are activated by a service that normally
//! lives inside Explorer. Without Explorer every activation fails with
//! 0x80040900. Windows 11 ships the same service in a separate system program
//! for custom shells, `%WINDIR%\System32\ShellAppRuntime.exe`. Lightbar starts
//! it once Explorer is gone and ends it before Explorer comes back.
//!
//! The host owns the session's shell window (`GetShellWindow`), and that is
//! also how its state is read: no thread, timer or handle is kept. If the
//! host is missing, fails to start or ends, Lightbar falls back to what it did
//! before (app execution aliases, Control Panel). Switch: bar menu, or
//! `store_apps=0` in settings.txt.
//!
//! At its start the host would also run the startup apps (Run keys and Store
//! apps' startup tasks), once per session. Lightbar already does that
//! (`startup`), so it first sets the marker by which the host sees that they
//! have run. The user's RunOnce entries ignore the marker; those are left to
//! the host (`runs_run_once`). Found by reading ShellAppRuntime.exe
//! 10.0.26100.10248 with Microsoft's public symbols.
//!
//! Lightbar must never call `SetShellWindow` itself: the host fails then.

use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::System::Threading::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::util::log;

pub const EXE: &str = "shellappruntime.exe";
/// The host usually creates its shell window within this time.
const START_WAIT: Duration = Duration::from_secs(15);
/// Right after Windows starts it can take over a minute. Until this limit a
/// living host counts as `starting`.
pub const START_LIMIT: Duration = Duration::from_secs(180);
const EXIT_WAIT_MS: u32 = 1500;

/// Process id last recognised as the host (0 = none), so that `ready` needs no
/// process query.
static HOST_PID: AtomicU32 = AtomicU32::new(0);
static STARTING: AtomicBool = AtomicBool::new(false);

fn path() -> std::path::PathBuf {
    let windir = std::env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".into());
    std::path::Path::new(&windir).join("System32").join("ShellAppRuntime.exe")
}

/// Part of Windows 11; older versions don't have it.
pub fn available() -> bool {
    path().exists()
}

/// Will the host run the user's RunOnce entries at sign-in?
pub fn runs_run_once() -> bool {
    crate::settings::get().store_apps && available()
}

/// Registry key whose existence says "startup apps have run in this session".
fn marker(session: u32) -> String {
    format!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\SessionInfo\{session}\RunStuffHasBeenRun")
}

/// Set the marker. Volatile, like Windows' own: gone after sign-out.
unsafe fn mark_startup_done() -> bool {
    use windows_sys::Win32::System::Registry::*;
    use windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId;
    let mut session = 0u32;
    if ProcessIdToSessionId(GetCurrentProcessId(), &mut session) == 0 {
        return false;
    }
    let mut key: HKEY = null_mut();
    let path = crate::util::w16(&marker(session));
    if RegCreateKeyExW(HKEY_CURRENT_USER, path.as_ptr(), 0, std::ptr::null(), REG_OPTION_VOLATILE, KEY_READ, std::ptr::null(), &mut key, null_mut()) != ERROR_SUCCESS {
        return false;
    }
    RegCloseKey(key);
    true
}

/// Pid of the host if it owns the shell window, else 0.
unsafe fn owner() -> u32 {
    let h = GetShellWindow();
    if h.is_null() {
        return 0;
    }
    let mut pid = 0u32;
    GetWindowThreadProcessId(h, &mut pid);
    if pid != 0 && (pid == HOST_PID.load(Ordering::Relaxed) || crate::shellmode::process_name(pid).is_some_and(|n| n == EXE)) {
        HOST_PID.store(pid, Ordering::Relaxed);
        return pid;
    }
    0
}

/// Can Store apps be activated without Explorer right now?
pub fn ready() -> bool {
    crate::shellmode::active() && unsafe { owner() } != 0
}

/// Is the host on its way, so that waiting for `ready` makes sense?
pub fn starting() -> bool {
    STARTING.load(Ordering::Acquire) && !ready()
}

/// Start the host on a worker thread (Explorer must be gone). Repeated calls
/// are harmless; a host left by a crashed Lightbar is reused.
pub unsafe fn start() {
    if !crate::settings::get().store_apps || !crate::shellmode::active() {
        return;
    }
    if owner() != 0 {
        log("Store-App-Host läuft bereits");
        return;
    }
    if !GetShellWindow().is_null() {
        log("Store-App-Host: ein anderes Programm ist die Shell – nicht gestartet");
        return;
    }
    let exe = path();
    if !exe.exists() {
        log("Store-App-Host: ShellAppRuntime.exe fehlt (Windows 11 nötig)");
        return;
    }
    // Without the marker every startup app would run twice: better no host.
    if !mark_startup_done() {
        log("Store-App-Host: Autostart-Merker nicht setzbar – nicht gestartet");
        return;
    }
    if STARTING.swap(true, Ordering::AcqRel) {
        return;
    }
    std::thread::spawn(move || unsafe {
        let t = Instant::now();
        // Detached, so that Task Manager doesn't count the host and the apps
        // it starts as Lightbar's memory.
        let started = crate::startup::run_command(&format!("\"{}\"", exe.display()));
        // No event announces the shell window: look for it, after a while less
        // often and only as long as the host lives.
        let wanted = || crate::settings::get().store_apps && crate::shellmode::active();
        let mut late = false;
        while started && owner() == 0 && t.elapsed() < START_LIMIT && wanted() {
            if t.elapsed() < START_WAIT {
                std::thread::sleep(Duration::from_millis(100));
                continue;
            }
            if !late {
                late = true;
                log(&format!("Store-App-Host nach {} ms noch nicht bereit, warte weiter", t.elapsed().as_millis()));
                hide_minimized();
            }
            if crate::shellmode::pids_in_session(EXE).is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(500));
        }
        log(&format!("Store-App-Host gestartet: {started}, bereit: {} (nach {} ms)", owner() != 0, t.elapsed().as_millis()));
        STARTING.store(false, Ordering::Release);
        hide_minimized();
        // Switched off, or Lightbar gave up shell mode, while it was starting.
        if !wanted() {
            stop();
        }
    });
}

/// End the host, so that Explorer can become the shell again (it doesn't
/// while another program owns the shell window). Works from the watchdog too.
pub unsafe fn stop() {
    let pids = crate::shellmode::pids_in_session(EXE);
    for pid in &pids {
        let proc = OpenProcess(PROCESS_TERMINATE | PROCESS_SYNCHRONIZE, 0, *pid);
        if proc.is_null() {
            log(&format!("Store-App-Host: nicht zu beenden (Fehler {})", GetLastError()));
            continue;
        }
        // WM_QUIT to its shell window ends the host in an orderly way.
        if owner() == *pid && PostMessageW(GetShellWindow(), WM_QUIT, 0, 0) != 0 && WaitForSingleObject(proc, EXIT_WAIT_MS) == WAIT_OBJECT_0 {
            CloseHandle(proc);
            log("Store-App-Host regulär beendet");
            continue;
        }
        let ended = TerminateProcess(proc, 0) != 0 && WaitForSingleObject(proc, EXIT_WAIT_MS) == WAIT_OBJECT_0;
        CloseHandle(proc);
        log(&format!("Store-App-Host beendet (erzwungen): {ended}"));
    }
    HOST_PID.store(0, Ordering::Relaxed);
}

/// Bar menu: switch Store app support on or off, effective at once.
pub unsafe fn toggle() {
    crate::settings::update(|s| s.store_apps = !s.store_apps);
    if crate::settings::get().store_apps {
        start();
    } else {
        std::thread::spawn(|| unsafe { stop() });
    }
}

/// Run `f` on its own thread with COM: an activation can block for up to 45 s
/// if the host hangs, which must never happen on the bar's thread. The app may
/// come to the foreground, as the click that led here was ours.
pub fn in_background(f: impl FnOnce() + Send + 'static) {
    unsafe { AllowSetForegroundWindow(ASFW_ANY) };
    std::thread::spawn(move || {
        let _com = crate::util::ComGuard::sta();
        f();
    });
}

/// Is Windows showing a toast itself? With the host running,
/// ShellExperienceHost may draw banners again; then Lightbar must not show a
/// second one. Seen by its window: visible and not cloaked.
pub unsafe fn windows_shows_toast() -> bool {
    use windows_sys::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
    let class = crate::util::w16("Windows.UI.Core.CoreWindow");
    let mut h = null_mut();
    loop {
        h = FindWindowExW(null_mut(), h, class.as_ptr(), std::ptr::null());
        if h.is_null() {
            return false;
        }
        let mut cloaked = 0u32;
        DwmGetWindowAttribute(h, DWMWA_CLOAKED as u32, &mut cloaked as *mut u32 as _, 4);
        if IsWindowVisible(h) == 0 || cloaked != 0 {
            continue;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(h, &mut pid);
        if crate::shellmode::process_name(pid).is_some_and(|n| n == "shellexperiencehost.exe") {
            return true;
        }
    }
}

/// Minimised windows disappear instead of standing as small title bars at the
/// bottom left. Explorer sets this at its start and takes it back when it
/// ends; Windows then lines up all minimised windows on screen, also those that
/// were hidden before. Setting it again doesn't hide them, so they are moved
/// off screen here, where Windows puts them otherwise. As Windows can do that
/// with a delay, this is called several times while the shell changes.
pub unsafe fn hide_minimized() {
    const ARW_HIDE: i32 = 8;
    let mut m: MINIMIZEDMETRICS = std::mem::zeroed();
    m.cbSize = std::mem::size_of::<MINIMIZEDMETRICS>() as u32;
    if SystemParametersInfoW(SPI_GETMINIMIZEDMETRICS, m.cbSize, &mut m as *mut _ as _, 0) != 0 && m.iArrange & ARW_HIDE == 0 {
        m.iArrange |= ARW_HIDE;
        let ok = SystemParametersInfoW(SPI_SETMINIMIZEDMETRICS, m.cbSize, &mut m as *mut _ as _, 0) != 0;
        log(&format!("Minimierte Fenster ausblenden (sonst Explorers Aufgabe): {ok}"));
    }
    let mut moved = 0u32;
    EnumWindows(Some(move_off_screen), &mut moved as *mut u32 as LPARAM);
    if moved != 0 {
        log(&format!("Minimierte Fenster vom Bildschirm geschoben: {moved}"));
    }
}

/// Where Windows parks minimised windows while ARW_HIDE is set.
const OFF_SCREEN: i32 = -32000;

/// Does this window stand on screen as a small box?
unsafe fn is_box(h: HWND) -> bool {
    let mut r: RECT = std::mem::zeroed();
    IsIconic(h) != 0 && IsWindowVisible(h) != 0 && GetWindowRect(h, &mut r) != 0 && r.left > OFF_SCREEN && r.top > OFF_SCREEN
}

unsafe extern "system" fn move_off_screen(h: HWND, moved: LPARAM) -> BOOL {
    if is_box(h) {
        SetWindowPos(h, null_mut(), OFF_SCREEN, OFF_SCREEN, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS);
        *(moved as *mut u32) += 1;
    }
    1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marker_is_per_session() {
        assert_eq!(marker(12), r"Software\Microsoft\Windows\CurrentVersion\Explorer\SessionInfo\12\RunStuffHasBeenRun");
    }

    #[test]
    fn host_path_matches_process_name() {
        // `process_name` returns lower case; both must name the same program.
        assert_eq!(path().file_name().map(|n| n.to_string_lossy().to_lowercase()).as_deref(), Some(EXE));
    }

    /// Real windows: a box left on screen by a shell without ARW_HIDE goes
    /// away, and the window still comes back where it was.
    #[test]
    fn boxes_of_minimised_windows_are_moved_off_screen() {
        unsafe {
            let size = std::mem::size_of::<MINIMIZEDMETRICS>() as u32;
            let mut old: MINIMIZEDMETRICS = std::mem::zeroed();
            old.cbSize = size;
            assert_ne!(SystemParametersInfoW(SPI_GETMINIMIZEDMETRICS, size, &mut old as *mut _ as _, 0), 0);
            let mut shown = old;
            shown.iArrange &= !8;
            assert_ne!(SystemParametersInfoW(SPI_SETMINIMIZEDMETRICS, size, &mut shown as *mut _ as _, 0), 0);
            let class = crate::util::w16("Static");
            let h = CreateWindowExW(0, class.as_ptr(), class.as_ptr(), WS_OVERLAPPEDWINDOW | WS_VISIBLE, 50, 60, 400, 300, null_mut(), null_mut(), null_mut(), std::ptr::null());
            assert!(!h.is_null());
            ShowWindow(h, SW_MINIMIZE);
            let before = is_box(h);
            hide_minimized();
            let after = is_box(h);
            let mut now: MINIMIZEDMETRICS = std::mem::zeroed();
            now.cbSize = size;
            SystemParametersInfoW(SPI_GETMINIMIZEDMETRICS, size, &mut now as *mut _ as _, 0);
            ShowWindow(h, SW_RESTORE);
            let mut r: RECT = std::mem::zeroed();
            GetWindowRect(h, &mut r);
            DestroyWindow(h);
            SystemParametersInfoW(SPI_SETMINIMIZEDMETRICS, size, &mut old as *mut _ as _, 0);
            assert!(before, "without ARW_HIDE a minimised window stands on screen");
            assert!(!after, "box still on screen");
            assert_ne!(now.iArrange & 8, 0);
            assert_eq!((r.left, r.top), (50, 60));
        }
    }
}
