//! Win shortcuts that Explorer normally handles, for shell mode: Win+E, Win+R,
//! Win+P, Win+K, Win+I and Win+PrintScreen. The keyboard hook (`keyhook`) sends
//! them here as `bar::WM_BAR_SHELLKEY`; the bar and quick settings menus use the
//! same functions, because simulating the shortcut would reach nobody.
//!
//! Nothing runs or stays in memory between uses. The Run dialog is Windows' own
//! (`RunFileDlg` in shell32) and lives in a short-lived helper process
//! (`lightbar.exe --detach run`), so that programs started from it don't count as
//! Lightbar's children in Task Manager.

use std::ptr::{null, null_mut};
use std::time::{Duration, Instant};

use windows_sys::Win32::Devices::Display::*;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::menus::Item;
use crate::util::{force_foreground, log, shell_open, w16};

/// wParam of `bar::WM_BAR_SHELLKEY`.
#[derive(Clone, Copy, Debug, PartialEq)]
#[repr(usize)]
pub enum Key {
    Files,
    Run,
    Project,
    Cast,
    Settings,
    Screenshot,
}

impl Key {
    fn from_wparam(w: usize) -> Option<Key> {
        [Key::Files, Key::Run, Key::Project, Key::Cast, Key::Settings, Key::Screenshot].get(w).copied()
    }
}

/// On the bar's thread.
pub unsafe fn handle(wp: usize) {
    let Some(key) = Key::from_wparam(wp) else { return };
    // A program may only bring its window to the front if the one that starts it
    // is in front, and the key press went to the hook, not to a window of ours.
    if matches!(key, Key::Files | Key::Cast | Key::Settings) {
        force_foreground(crate::bar::hwnd());
    }
    match key {
        Key::Files => crate::apps::launch("Microsoft.Windows.Explorer"),
        Key::Run => run_dialog(),
        Key::Project => project_menu(),
        Key::Cast => cast(),
        Key::Settings => shell_open("ms-settings:", "", SW_SHOWNORMAL),
        Key::Screenshot => crate::textext::full_screenshot(),
    }
}

/// "Add a device" dialog (Miracast), which works without Explorer's cast pane.
pub unsafe fn cast() {
    shell_open("ms-settings-connectabledevices:devicediscovery", "", SW_SHOWNORMAL);
}

// ------------------------------------------------------------ Run dialog

pub const RUN_ARG: &str = "run";
const RUN_CLASS: &str = "LightbarRun";

pub unsafe fn run_dialog() {
    // Already open: bring it to the front instead of opening a second one.
    let open = FindWindowW(w16(RUN_CLASS).as_ptr(), null());
    if !open.is_null() {
        force_foreground(GetLastActivePopup(open));
        return;
    }
    let started = std::env::current_exe().and_then(|exe| std::process::Command::new(exe).args([crate::startup::DETACH_ARG, RUN_ARG]).spawn());
    if let Err(e) = started {
        log(&format!("Ausführen-Dialog nicht gestartet: {e}"));
    }
}

type RunFileDlg = unsafe extern "system" fn(HWND, HICON, *const u16, *const u16, *const u16, u32) -> i32;

/// `RunFileDlg` has no exported name, only this number (unchanged since Windows 95).
unsafe fn run_file_dlg() -> Option<RunFileDlg> {
    let lib = LoadLibraryW(w16("shell32.dll").as_ptr());
    if lib.is_null() {
        return None;
    }
    GetProcAddress(lib, 61usize as *const u8).map(|f| std::mem::transmute::<unsafe extern "system" fn() -> isize, RunFileDlg>(f))
}

/// In the helper process: show the dialog and wait until it is closed.
pub unsafe fn run_dialog_main() -> bool {
    use windows_sys::Win32::UI::HiDpi::{SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
    let Some(dialog) = run_file_dlg() else { return false };
    SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    let _com = crate::util::ComGuard::sta();
    // Empty owner window at the bottom left of the work area, where Windows
    // puts this dialog. It takes the foreground, the dialog inherits it.
    let inst = GetModuleHandleW(null());
    let class = w16(RUN_CLASS);
    crate::util::register_class(inst, &class, Some(DefWindowProcW), 0);
    let mut work: RECT = std::mem::zeroed();
    SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut work as *mut RECT as _, 0);
    let owner = CreateWindowExW(WS_EX_TOOLWINDOW, class.as_ptr(), null(), WS_POPUP | WS_VISIBLE, work.left, work.bottom, 0, 0, null_mut(), null_mut(), inst, null());
    if owner.is_null() {
        return false;
    }
    force_foreground(owner);
    let home = w16(&std::env::var("USERPROFILE").unwrap_or_default());
    dialog(owner, null_mut(), home.as_ptr(), null(), null(), 0);
    DestroyWindow(owner);
    // Links (ms-settings: …) are still being started in the background when the
    // dialog closes; the process must not end before that.
    let t = Instant::now();
    let mut msg: MSG = std::mem::zeroed();
    while t.elapsed() < Duration::from_secs(5) {
        MsgWaitForMultipleObjects(0, null(), 0, 250, QS_ALLINPUT);
        while PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    true
}

// ------------------------------------------------------------ Project

/// Menu order: (topology as read, flag to set it).
const TOPOLOGIES: [(DISPLAYCONFIG_TOPOLOGY_ID, SET_DISPLAY_CONFIG_FLAGS); 4] = [
    (DISPLAYCONFIG_TOPOLOGY_INTERNAL, SDC_TOPOLOGY_INTERNAL),
    (DISPLAYCONFIG_TOPOLOGY_CLONE, SDC_TOPOLOGY_CLONE),
    (DISPLAYCONFIG_TOPOLOGY_EXTEND, SDC_TOPOLOGY_EXTEND),
    (DISPLAYCONFIG_TOPOLOGY_EXTERNAL, SDC_TOPOLOGY_EXTERNAL),
];

/// How the displays are used now; `None` if Windows doesn't say.
unsafe fn topology() -> Option<DISPLAYCONFIG_TOPOLOGY_ID> {
    let (mut paths, mut modes) = (0u32, 0u32);
    if GetDisplayConfigBufferSizes(QDC_DATABASE_CURRENT, &mut paths, &mut modes) != ERROR_SUCCESS {
        return None;
    }
    let mut p: Vec<DISPLAYCONFIG_PATH_INFO> = vec![std::mem::zeroed(); paths as usize];
    let mut m: Vec<DISPLAYCONFIG_MODE_INFO> = vec![std::mem::zeroed(); modes as usize];
    let mut id = 0;
    (QueryDisplayConfig(QDC_DATABASE_CURRENT, &mut paths, p.as_mut_ptr(), &mut modes, m.as_mut_ptr(), &mut id) == ERROR_SUCCESS).then_some(id)
}

/// Win+P: choose how a second display is used, as a menu in the screen centre.
pub unsafe fn project_menu() {
    if crate::menus::menu_open() {
        return;
    }
    let now = topology();
    let labels = [
        t!("&1  Nur PC-Bildschirm", "&1  PC screen only"),
        t!("&2  Duplizieren", "&2  Duplicate"),
        t!("&3  Erweitern", "&3  Extend"),
        t!("&4  Nur zweiter Bildschirm", "&4  Second screen only"),
    ];
    let mut items = vec![Item::Label(t!("Projizieren", "Project")), Item::Sep];
    items.extend(labels.iter().zip(TOPOLOGIES).enumerate().map(|(i, (label, (id, _)))| Item::Check(i + 1, label, now == Some(id))));
    let mut work: RECT = std::mem::zeroed();
    SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut work as *mut RECT as _, 0);
    let (x, y) = ((work.left + work.right) / 2, (work.top + work.bottom) / 2);
    let picked = crate::menus::popup_at(crate::bar::hwnd(), &items, x, y);
    let Some(&(_, flag)) = picked.checked_sub(1).and_then(|i| TOPOLOGIES.get(i)) else { return };
    // Switching takes seconds and every window is told about it: not on the
    // bar's thread.
    std::thread::spawn(move || unsafe {
        let r = SetDisplayConfig(0, null(), 0, null(), SDC_APPLY | flag);
        log(&format!("Projizieren: Anordnung {flag} gesetzt (Ergebnis {r})"));
        if r != ERROR_SUCCESS as i32 {
            crate::toasts::notice(
                t!("Projizieren nicht möglich", "Could not project"),
                t!("Ist ein zweiter Bildschirm angeschlossen?", "Is a second display connected?"),
                None,
                false,
            );
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_survive_the_message() {
        for k in [Key::Files, Key::Run, Key::Project, Key::Cast, Key::Settings, Key::Screenshot] {
            assert_eq!(Key::from_wparam(k as usize), Some(k));
        }
        assert_eq!(Key::from_wparam(6), None);
    }

    #[test]
    fn windows_still_has_the_run_dialog() {
        assert!(unsafe { run_file_dlg() }.is_some());
    }
}
