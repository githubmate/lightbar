//! AppBar host for other apps when Explorer isn't running (shell mode).
//!
//! Apps that dock to a screen edge (Live captions, some docks and
//! launchers) ask the taskbar where they may sit (SHAppBarMessage →
//! WM_COPYDATA to Shell_TrayWnd). Normally Lightbar forwards that to
//! Explorer; without Explorer nobody answered, so those apps placed
//! themselves at a garbage position, often half off the screen. Here
//! Lightbar answers the essential requests itself: stack the app at its
//! edge (next to the bar and other AppBars), keep it on its monitor, and
//! reserve its space in the work area so maximised windows don't cover it.
//!
//! State is a small list of registered AppBars; dead ones drop out on the
//! next request. Nothing runs between requests.

use std::cell::RefCell;
use std::ffi::c_void;
use std::mem::{size_of, zeroed};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::Shell::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

/// APPBARDATA as the shell carries it between processes (hWnd 32 bit).
#[repr(C)]
#[derive(Clone, Copy)]
struct AppBarData32 {
    cb_size: u32,
    hwnd: u32,
    callback: u32,
    edge: u32,
    rc: RECT,
    lparam: i64,
}

/// APPBARMSGDATAV3: payload of WM_COPYDATA (dwData = 0) to Shell_TrayWnd.
#[repr(C)]
#[derive(Clone, Copy)]
struct AppBarMsg {
    abd: AppBarData32,
    message: u32,
    _pad: u32,
    shared: u64,
    pid: u32,
    _pad2: u32,
}

const _: () = assert!(size_of::<AppBarData32>() == 0x28 && size_of::<AppBarMsg>() == 0x40);

#[derive(Clone, Copy)]
struct Bar {
    hwnd: HWND,
    edge: u32,
    rc: RECT,
}

thread_local! {
    static BARS: RefCell<Vec<Bar>> = const { RefCell::new(Vec::new()) };
}

fn handle32(v: u32) -> HWND {
    v as i32 as isize as HWND
}

/// Thickness of an edge-docked rectangle across its edge.
fn thickness(edge: u32, r: &RECT) -> i32 {
    match edge {
        ABE_LEFT | ABE_RIGHT => r.right - r.left,
        _ => r.bottom - r.top,
    }
}

/// Place `want` (an app's proposed rectangle) at `edge` of monitor `m`,
/// after `offset` pixels already taken at that edge (the bar, other
/// AppBars). Keeps the app's thickness, limited to half the monitor. Pure.
fn place(edge: u32, want: RECT, m: RECT, offset: i32) -> RECT {
    let (mw, mh) = (m.right - m.left, m.bottom - m.top);
    let t = thickness(edge, &want).clamp(1, if matches!(edge, ABE_LEFT | ABE_RIGHT) { mw / 2 } else { mh / 2 }.max(1));
    // Along the edge: the app's span, kept on the monitor (whole edge if none).
    let (mut a, mut b) = if matches!(edge, ABE_LEFT | ABE_RIGHT) { (want.top.max(m.top), want.bottom.min(m.bottom)) } else { (want.left.max(m.left), want.right.min(m.right)) };
    if b <= a {
        (a, b) = if matches!(edge, ABE_LEFT | ABE_RIGHT) { (m.top, m.bottom) } else { (m.left, m.right) };
    }
    match edge {
        ABE_LEFT => RECT { left: m.left + offset, right: m.left + offset + t, top: a, bottom: b },
        ABE_RIGHT => RECT { right: m.right - offset, left: m.right - offset - t, top: a, bottom: b },
        ABE_TOP => RECT { top: m.top + offset, bottom: m.top + offset + t, left: a, right: b },
        _ => RECT { bottom: m.bottom - offset, top: m.bottom - offset - t, left: a, right: b },
    }
}

unsafe fn monitor_of(r: &RECT) -> (HMONITOR, RECT, RECT) {
    let mon = MonitorFromRect(r, MONITOR_DEFAULTTONEAREST);
    let mut mi: MONITORINFO = zeroed();
    mi.cbSize = size_of::<MONITORINFO>() as u32;
    GetMonitorInfoW(mon, &mut mi);
    (mon, mi.rcMonitor, mi.rcWork)
}

/// Pixels already taken at `edge` of monitor `mon` before `who`: Lightbar's
/// bar (if it sits there) and AppBars registered earlier.
unsafe fn taken(edge: u32, mon: HMONITOR, who: HWND) -> i32 {
    let mut off = 0;
    let main = crate::bar::hwnd();
    if !main.is_null() && crate::display::edge().abe() == edge && MonitorFromWindow(main, MONITOR_DEFAULTTONEAREST) == mon && !crate::bar::autohide_on() {
        off += thickness(edge, &crate::bar::docked_rect(main));
    }
    BARS.with(|b| {
        for bar in b.borrow().iter() {
            if bar.hwnd == who {
                break;
            }
            if bar.edge == edge && MonitorFromRect(&bar.rc, MONITOR_DEFAULTTONEAREST) == mon {
                off += thickness(edge, &bar.rc);
            }
        }
    });
    off
}

/// Work area of monitor `mon`: shrink the sides that registered AppBars use;
/// sides without one go back to the monitor edge. The bar's own edge stays
/// as the bar keeps it (`bar::ensure_work_area`).
unsafe fn update_work_area(mon: HMONITOR, m: RECT, work: RECT) {
    let bar_edge = crate::display::edge().abe();
    let mut w = RECT { left: m.left, top: m.top, right: m.right, bottom: m.bottom };
    BARS.with(|b| {
        for bar in b.borrow().iter().filter(|bar| MonitorFromRect(&bar.rc, MONITOR_DEFAULTTONEAREST) == mon) {
            match bar.edge {
                ABE_LEFT => w.left = w.left.max(bar.rc.right),
                ABE_RIGHT => w.right = w.right.min(bar.rc.left),
                ABE_TOP => w.top = w.top.max(bar.rc.bottom),
                _ => w.bottom = w.bottom.min(bar.rc.top),
            }
        }
    });
    match bar_edge {
        ABE_LEFT => w.left = work.left.max(w.left),
        ABE_RIGHT => w.right = work.right.min(w.right),
        ABE_TOP => w.top = work.top.max(w.top),
        _ => w.bottom = work.bottom.min(w.bottom),
    }
    if (w.left, w.top, w.right, w.bottom) != (work.left, work.top, work.right, work.bottom) && w.right > w.left && w.bottom > w.top {
        SystemParametersInfoW(SPI_SETWORKAREA, 0, &mut w as *mut RECT as *mut c_void, SPIF_SENDCHANGE);
    }
}

/// Answer an AppBar request (WM_COPYDATA, dwData = 0) when no Explorer
/// takes it. `None` = not an AppBar request.
pub unsafe fn serve(lp: LPARAM) -> Option<LRESULT> {
    use windows_sys::Win32::System::DataExchange::COPYDATASTRUCT;
    let cds = &*(lp as *const COPYDATASTRUCT);
    if cds.dwData != 0 || cds.cbData as usize != size_of::<AppBarMsg>() || cds.lpData.is_null() {
        return None;
    }
    let m: AppBarMsg = std::ptr::read_unaligned(cds.lpData as *const AppBarMsg);
    let who = handle32(m.abd.hwnd);
    // Lightbar's own bars manage their place themselves.
    if crate::bar::is_bar(who) {
        return Some(0);
    }
    // Crashed AppBars: free their space.
    let dead: Vec<RECT> = BARS.with(|b| {
        let mut b = b.borrow_mut();
        let dead = b.iter().filter(|x| IsWindow(x.hwnd) == 0).map(|x| x.rc).collect();
        b.retain(|x| IsWindow(x.hwnd) != 0);
        dead
    });
    for r in dead {
        let (mon, mr, work) = monitor_of(&r);
        update_work_area(mon, mr, work);
    }
    match m.message {
        ABM_NEW => {
            let known = BARS.with(|b| b.borrow().iter().any(|x| x.hwnd == who));
            if !known && IsWindow(who) != 0 {
                BARS.with(|b| b.borrow_mut().push(Bar { hwnd: who, edge: ABE_TOP, rc: zeroed() }));
            }
            Some(1)
        }
        ABM_REMOVE => {
            let old = BARS.with(|b| {
                let mut b = b.borrow_mut();
                let old = b.iter().find(|x| x.hwnd == who).map(|x| x.rc);
                b.retain(|x| x.hwnd != who);
                old
            });
            if let Some(r) = old {
                let (mon, mr, work) = monitor_of(&r);
                update_work_area(mon, mr, work);
            }
            Some(1)
        }
        ABM_QUERYPOS | ABM_SETPOS | ABM_GETTASKBARPOS => {
            if m.shared == 0 {
                return Some(0);
            }
            let data = SHLockShared(m.shared as HANDLE, m.pid) as *mut AppBarData32;
            if data.is_null() {
                return Some(0);
            }
            if m.message == ABM_GETTASKBARPOS {
                let main = crate::bar::hwnd();
                if !main.is_null() {
                    (*data).rc = crate::bar::docked_rect(main);
                    (*data).edge = crate::display::edge().abe();
                }
                SHUnlockShared(data as *const c_void);
                return Some(1);
            }
            let edge = (*data).edge.min(ABE_BOTTOM);
            let (mon, mr, work) = monitor_of(&(*data).rc);
            let rc = place(edge, (*data).rc, mr, taken(edge, mon, who));
            (*data).rc = rc;
            SHUnlockShared(data as *const c_void);
            if m.message == ABM_SETPOS {
                BARS.with(|b| {
                    let mut b = b.borrow_mut();
                    match b.iter_mut().find(|x| x.hwnd == who) {
                        Some(x) => {
                            x.edge = edge;
                            x.rc = rc;
                        }
                        None => b.push(Bar { hwnd: who, edge, rc }),
                    }
                });
                update_work_area(mon, mr, work);
            }
            Some(1)
        }
        // Always on top, no auto-hide.
        ABM_GETSTATE => Some(ABS_ALWAYSONTOP as LRESULT),
        // No auto-hide AppBars: "none" for GET, refuse SET.
        ABM_GETAUTOHIDEBAR | ABM_SETAUTOHIDEBAR | ABM_GETAUTOHIDEBAREX | ABM_SETAUTOHIDEBAREX => Some(0),
        // ACTIVATE, WINDOWPOSCHANGED, SETSTATE: nothing to do, acknowledge.
        _ => Some(1),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const M: RECT = RECT { left: 0, top: 0, right: 1920, bottom: 1080 };

    #[test]
    fn top_bar_sits_on_screen_below_others() {
        // Live captions: full width, 150 px high, proposed far above the screen.
        let want = RECT { left: -500, top: -900, right: 2500, bottom: -750 };
        let r = place(ABE_TOP, want, M, 0);
        assert_eq!((r.left, r.top, r.right, r.bottom), (0, 0, 1920, 150));
        let r = place(ABE_TOP, want, M, 48);
        assert_eq!((r.top, r.bottom), (48, 198));
    }

    #[test]
    fn bottom_bar_stacks_above_taskbar_and_is_limited() {
        let want = RECT { left: 0, top: 0, right: 1920, bottom: 2000 };
        let r = place(ABE_BOTTOM, want, M, 48);
        assert_eq!((r.bottom, r.bottom - r.top), (1032, 540));
    }

    #[test]
    fn side_bar_keeps_width_and_span() {
        let want = RECT { left: 1800, top: 100, right: 1880, bottom: 900 };
        let r = place(ABE_RIGHT, want, M, 0);
        assert_eq!((r.left, r.top, r.right, r.bottom), (1840, 100, 1920, 900));
        // Span outside the monitor: whole edge.
        let r = place(ABE_LEFT, RECT { left: 0, top: 2000, right: 60, bottom: 2100 }, M, 10);
        assert_eq!((r.left, r.top, r.right, r.bottom), (10, 0, 70, 1080));
    }
}
