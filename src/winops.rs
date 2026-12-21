//! Fenster-Kürzel, die sonst Explorer bedient – nur im Shell-Modus genutzt:
//! Win+D (Desktop anzeigen und zurück) und Win+Pfeil (Andocken, Maximieren,
//! Wiederherstellen, Minimieren).

use std::ptr::null_mut;
use std::sync::Mutex;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

/// Von Win+D minimierte Fenster (vorderstes zuerst), für das Zurückholen.
static MINIMIZED: Mutex<Vec<isize>> = Mutex::new(Vec::new());

/// Fenster, das zur Taskleiste gehört: sichtbar, ohne Besitzer, keine
/// Werkzeugleiste, nicht von Lightbar.
pub(crate) unsafe fn is_app_window(h: HWND) -> bool {
    if IsWindowVisible(h) == 0 || !GetWindow(h, GW_OWNER).is_null() {
        return false;
    }
    let ex = GetWindowLongW(h, GWL_EXSTYLE) as u32;
    if ex & WS_EX_TOOLWINDOW != 0 {
        return false;
    }
    let mut pid = 0u32;
    GetWindowThreadProcessId(h, &mut pid);
    pid != windows_sys::Win32::System::Threading::GetCurrentProcessId()
}

/// Win+D: Alle Fenster minimieren; nochmal gedrückt die zuvor minimierten
/// wiederherstellen (solange keins davon inzwischen wieder offen ist).
pub unsafe fn toggle_desktop() {
    let saved = MINIMIZED.lock().map(|mut v| std::mem::take(&mut *v)).unwrap_or_default();
    let still = !saved.is_empty() && saved.iter().all(|&h| IsWindow(h as HWND) == 0 || IsIconic(h as HWND) != 0);
    if still {
        // Hinterstes zuerst, damit die Reihenfolge stimmt; das vorderste aktiv.
        for (i, &h) in saved.iter().enumerate().rev() {
            // Unsichtbare gehören zu einem anderen Desktop (`vdesk`).
            if IsWindow(h as HWND) != 0 && IsWindowVisible(h as HWND) != 0 {
                if i == 0 {
                    crate::util::restore_window(h as HWND);
                } else {
                    ShowWindow(h as HWND, SW_SHOWNOACTIVATE);
                }
            }
        }
        return;
    }
    unsafe extern "system" fn each(h: HWND, lp: LPARAM) -> BOOL {
        let v = &mut *(lp as *mut Vec<isize>);
        if is_app_window(h) && IsIconic(h) == 0 && GetWindowLongW(h, GWL_STYLE) as u32 & WS_MINIMIZEBOX != 0 {
            v.push(h as isize);
        }
        1
    }
    let mut v: Vec<isize> = Vec::new();
    EnumWindows(Some(each), &mut v as *mut Vec<isize> as LPARAM);
    for &h in &v {
        crate::util::minimize_window(h as HWND);
    }
    if let Ok(mut m) = MINIMIZED.lock() {
        *m = v;
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
#[repr(usize)]
pub enum Snap {
    Left = 0,
    Right,
    Up,
    Down,
}

/// Rechteck für das Andocken an eine Hälfte des Arbeitsbereichs (rein, testbar).
pub fn half(work: RECT, left: bool) -> RECT {
    let mid = work.left + (work.right - work.left) / 2;
    if left {
        RECT { right: mid, ..work }
    } else {
        RECT { left: mid, ..work }
    }
}

impl Snap {
    pub fn from_wparam(w: usize) -> Option<Snap> {
        [Snap::Left, Snap::Right, Snap::Up, Snap::Down].get(w).copied()
    }
}

/// Win+Shift+S (nur im Shell-Modus): Ohne Explorer startet weder
/// `ms-screenclip:` noch das Overlay hinter „Neu“ im Snipping Tool (beides
/// geht über den Aktivierungsdienst in Explorer, 0x80040900). Daher Lightbars
/// eigene Rechteckauswahl: Bild in die Zwischenablage und als PNG.
pub unsafe fn snip() {
    crate::textext::start_snip();
}

/// Win+Pfeil auf das aktive Fenster.
pub unsafe fn snap(dir: Snap) {
    let h = GetForegroundWindow();
    if h.is_null() || !is_app_window(h) {
        return;
    }
    let sizable = GetWindowLongW(h, GWL_STYLE) as u32 & WS_THICKFRAME != 0;
    match dir {
        Snap::Up if sizable => {
            ShowWindow(h, SW_MAXIMIZE);
        }
        Snap::Down => {
            ShowWindow(h, if IsZoomed(h) != 0 { SW_RESTORE } else { SW_MINIMIZE });
        }
        Snap::Left | Snap::Right if sizable => {
            let mut mi: MONITORINFO = std::mem::zeroed();
            mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
            GetMonitorInfoW(MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST), &mut mi);
            if IsZoomed(h) != 0 || IsIconic(h) != 0 {
                ShowWindow(h, SW_RESTORE);
            }
            let r = half(mi.rcWork, dir == Snap::Left);
            SetWindowPos(h, null_mut(), r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn halves_split_the_work_area() {
        let w = RECT { left: 0, top: 0, right: 1921, bottom: 1032 };
        assert_eq!(half(w, true).right, 960);
        assert_eq!(half(w, false).left, 960);
        assert_eq!(half(w, false).right, 1921);
        assert_eq!(half(w, true).bottom, 1032);
    }
}
