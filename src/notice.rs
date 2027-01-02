//! A short note above the taskbar (title and one line), for the outcome of
//! something the user started, such as a restored workspace. Works with and
//! without Explorer. The window exists only while the note is visible; it
//! takes no focus and a click closes it. Screen readers get it as an alert.

use std::cell::RefCell;
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicPtr, Ordering};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Accessibility::NotifyWinEvent;
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::util::*;

static HWND_NOTICE: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
const TIMER: usize = 1;
const H: i32 = 64;
const PAD: i32 = 16;

thread_local! {
    static NOTE: RefCell<(String, String)> = const { RefCell::new((String::new(), String::new())) };
}

/// Longer texts stay longer: 3 to 8 seconds.
fn duration(chars: usize) -> u32 {
    (2000 + chars as u32 * 50).clamp(3000, 8000)
}

/// Show a note (UI thread). A visible one is replaced.
pub unsafe fn show(title: &str, text: &str) {
    close();
    let inst = GetModuleHandleW(null());
    let class = w16("LightbarNotice");
    register_class(inst, &class, Some(wndproc), 0);
    let bar = crate::bar::hwnd();
    let work = {
        let mut r: RECT = std::mem::zeroed();
        GetWindowRect(bar, &mut r);
        work_area_at((r.left + r.right) / 2, (r.top + r.bottom) / 2)
    };
    let name = w16(&format!("{title}: {text}"));
    let h = CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE, class.as_ptr(), name.as_ptr(), WS_POPUP, work.left, work.top, 0, 0, null_mut(), null_mut(), inst, null());
    if h.is_null() {
        return;
    }
    let dpi = GetDpiForWindow(h);
    let round_pref: u32 = 2;
    DwmSetWindowAttribute(h, 33, &round_pref as *const _ as _, 4);
    let widest = {
        let (big, small) = (make_font(dpi, 14, FW_SEMIBOLD), make_font(dpi, 12, FW_NORMAL));
        let dc = GetDC(h);
        let w = text_width(dc, title, big).max(text_width(dc, text, small));
        ReleaseDC(h, dc);
        DeleteObject(big);
        DeleteObject(small);
        w
    };
    let w = (widest + 2 * px(dpi, PAD) + 2).clamp(px(dpi, 240), (work.right - work.left - px(dpi, 24)).max(px(dpi, 240)));
    let hh = px(dpi, H);
    NOTE.with(|t| *t.borrow_mut() = (title.to_string(), text.to_string()));
    HWND_NOTICE.store(h, Ordering::Relaxed);
    SetWindowPos(h, HWND_TOPMOST, work.left + (work.right - work.left - w) / 2, work.bottom - hh - px(dpi, 24), w, hh, SWP_NOACTIVATE | SWP_SHOWWINDOW);
    SetTimer(h, TIMER, duration(title.chars().count() + text.chars().count()), None);
    NotifyWinEvent(EVENT_SYSTEM_ALERT, h, OBJID_CLIENT, CHILDID_SELF as i32);
}

unsafe fn close() {
    let h = HWND_NOTICE.swap(null_mut(), Ordering::Relaxed);
    if !h.is_null() {
        DestroyWindow(h);
    }
}

unsafe extern "system" fn wndproc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => {
            let dpi = GetDpiForWindow(h);
            paint_buffered(h, |dc, w, hh| {
                fill(dc, &RECT { left: 0, top: 0, right: w, bottom: hh }, pal().panel);
                let (big, small) = (make_font(dpi, 14, FW_SEMIBOLD), make_font(dpi, 12, FW_NORMAL));
                let flags = DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS;
                let r = RECT { left: px(dpi, PAD), top: px(dpi, 9), right: w - px(dpi, PAD), bottom: px(dpi, 33) };
                NOTE.with(|t| {
                    let t = t.borrow();
                    text(dc, &t.0, &r, big, pal().text, flags);
                    text(dc, &t.1, &RECT { top: r.bottom, bottom: hh - px(dpi, 9), ..r }, small, pal().subtext, flags);
                });
                DeleteObject(big);
                DeleteObject(small);
            });
            0
        }
        WM_ERASEBKGND => 1,
        WM_MOUSEACTIVATE => MA_NOACTIVATE as LRESULT,
        WM_LBUTTONUP | WM_RBUTTONUP | WM_TIMER => {
            close();
            0
        }
        _ => DefWindowProcW(h, msg, wp, lp),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn long_texts_stay_longer_within_limits() {
        assert_eq!(super::duration(5), 3000);
        assert_eq!(super::duration(60), 5000);
        assert_eq!(super::duration(500), 8000);
    }

    #[test]
    fn window_comes_and_goes() {
        use super::*;
        unsafe {
            show("Coding", "3 windows in place");
            let first = HWND_NOTICE.load(Ordering::Relaxed);
            assert!(IsWindowVisible(first) != 0);
            show("Coding", "4 windows in place");
            assert!(IsWindow(first) == 0);
            let h = HWND_NOTICE.load(Ordering::Relaxed);
            SendMessageW(h, WM_TIMER, TIMER, 0);
            assert!(IsWindow(h) == 0 && HWND_NOTICE.load(Ordering::Relaxed).is_null());
        }
    }
}
