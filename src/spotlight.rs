//! Zeigt, wo ein Fenster liegt, solange die Maus auf seiner Kachel in der
//! Vorschau steht (`preview.rs`): an seinem Platz erscheint sein Live-Bild mit
//! einem Rahmen in der Akzentfarbe, auch wenn andere Fenster es verdecken.
//!
//! Das Fenster selbst wird nicht angefasst: kein Fokuswechsel, keine neue
//! Reihenfolge, kein Stilwechsel. Das Bild zeichnet DWM (Miniatur in
//! Originalgröße). Klicks gehen hindurch. Das Hinweisfenster gibt es nur,
//! solange etwas hervorgehoben ist; sonst bleibt nichts im Speicher.
//!
//! Minimierte Fenster erscheinen dort, wo sie beim Wiederherstellen landen: mit
//! dem Standbild, das DWM von ihnen hält (oft verkleinert, also unscharf), sonst
//! mit Symbol und Titel. Sie bleiben dabei minimiert.

use std::cell::Cell;
use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::util::*;

const CLASS: &str = "LightbarSpotlight";
/// Rahmenstärke (logisch).
const FRAME: i32 = 4;

thread_local! {
    static OVERLAY: Cell<HWND> = const { Cell::new(null_mut()) };
    static THUMB: Cell<isize> = const { Cell::new(0) };
    /// Rahmenstärke des offenen Hinweisfensters in Pixeln.
    static THICK: Cell<i32> = const { Cell::new(0) };
    /// Statt eines Bildes zu zeichnen: Fenster (für den Titel), App-Symbol und
    /// DPI. Das Symbol gehört der Vorschau und lebt länger als die Hervorhebung.
    static LABEL: Cell<Option<(HWND, HICON, u32)>> = const { Cell::new(None) };
}

pub fn visible() -> bool {
    !OVERLAY.get().is_null()
}

pub unsafe fn create(inst: HINSTANCE) {
    register_class(inst, &w16(CLASS), Some(wndproc), 0);
}

pub unsafe fn hide() {
    LABEL.set(None);
    let thumb = THUMB.replace(0);
    if thumb != 0 {
        DwmUnregisterThumbnail(thumb);
    }
    let h = OVERLAY.replace(null_mut());
    if !h.is_null() {
        DestroyWindow(h);
    }
}

/// `target` an seinem Platz hervorheben, direkt unter der Leiste `bar`: Leiste
/// und Vorschau bleiben frei, auch über einem maximierten Fenster. `icon` steht
/// für ein minimiertes Fenster, von dem es kein Bild gibt.
pub unsafe fn show(target: HWND, bar: HWND, icon: HICON, dpi: u32) {
    let mut cloaked: u32 = 0;
    DwmGetWindowAttribute(target, DWMWA_CLOAKED as u32, &mut cloaked as *mut u32 as *mut c_void, 4);
    if cloaked != 0 || IsWindowVisible(target) == 0 {
        hide();
        return;
    }
    let iconic = IsIconic(target) != 0;
    let Some((window, frame, maximized)) = (if iconic { restored_bounds(target) } else { bounds(target) }) else {
        hide();
        return;
    };
    let (w, h) = (frame.right - frame.left, frame.bottom - frame.top);
    let t = px(dpi, FRAME);
    if w <= 2 * t || h <= 2 * t {
        hide();
        return;
    }

    let mut overlay = OVERLAY.get();
    if overlay.is_null() {
        overlay = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT | WS_EX_LAYERED,
            w16(CLASS).as_ptr(),
            null(),
            WS_POPUP,
            frame.left,
            frame.top,
            w,
            h,
            null_mut(),
            null_mut(),
            GetModuleHandleW(null()),
            null(),
        );
        if overlay.is_null() {
            return;
        }
        crate::anim::make_opaque(overlay);
        OVERLAY.set(overlay);
    }
    THICK.set(t);
    // Ecken wie beim Fenster: maximiert eckig, sonst rund.
    let corners: u32 = if maximized { 1 } else { 2 };
    DwmSetWindowAttribute(overlay, 33, &corners as *const u32 as _, 4);
    let border = accent();
    DwmSetWindowAttribute(overlay, 34, &border as *const u32 as _, 4);

    let mut thumb: isize = 0;
    let mut size: SIZE = zeroed();
    let registered = DwmRegisterThumbnail(overlay, target, &mut thumb) == 0;
    if registered {
        DwmQueryThumbnailSourceSize(thumb, &mut size);
    } else if !iconic {
        // Ohne Bild würde nur eine leere Fläche das Fenster verdecken.
        hide();
        return;
    }
    // Minimiert und kein Bild oder nur eine flache Titelleiste (wie in der Vorschau).
    let label = iconic && (!registered || size.cx <= 0 || size.cy < 40);
    LABEL.set(label.then_some((target, icon, dpi)));
    // Der Rahmen liegt innen auf dem Rand des Fensters, damit er auch an
    // Bildschirmkanten ganz zu sehen ist; das Bild bleibt dabei deckungsgleich.
    let inner = RECT { left: frame.left + t, top: frame.top + t, right: frame.right - t, bottom: frame.bottom - t };
    let source = crate::crop::source_rect(inner, basis(window, frame, (size.cx, size.cy)), (size.cx, size.cy));
    let props = DWM_THUMBNAIL_PROPERTIES {
        dwFlags: DWM_TNP_RECTDESTINATION | DWM_TNP_RECTSOURCE | DWM_TNP_VISIBLE | DWM_TNP_OPACITY | DWM_TNP_SOURCECLIENTAREAONLY,
        rcDestination: RECT { left: t, top: t, right: w - t, bottom: h - t },
        rcSource: source,
        opacity: 255,
        fVisible: (!label) as BOOL,
        fSourceClientAreaOnly: 0,
    };
    if registered {
        DwmUpdateThumbnailProperties(thumb, &props);
    }
    let old = THUMB.replace(thumb);
    if old != 0 {
        DwmUnregisterThumbnail(old);
    }
    SetWindowPos(overlay, if bar.is_null() { HWND_TOPMOST } else { bar }, frame.left, frame.top, w, h, SWP_NOACTIVATE | SWP_SHOWWINDOW);
    InvalidateRect(overlay, null(), 0);
    UpdateWindow(overlay);
}

/// Fensterrechteck, sichtbarer Rahmen (ohne die unsichtbaren Ränder zum Ziehen)
/// und ob maximiert – für ein Fenster, das auf dem Bildschirm steht.
unsafe fn bounds(target: HWND) -> Option<(RECT, RECT, bool)> {
    let mut window: RECT = zeroed();
    if GetWindowRect(target, &mut window) == 0 {
        return None;
    }
    let mut frame: RECT = zeroed();
    if DwmGetWindowAttribute(target, DWMWA_EXTENDED_FRAME_BOUNDS as u32, &mut frame as *mut RECT as *mut c_void, size_of::<RECT>() as u32) != 0 {
        frame = window;
    }
    Some((window, frame, IsZoomed(target) != 0))
}

/// Wie `bounds`, aber für ein minimiertes Fenster: wo es wieder erscheinen wird.
/// Sein eigenes Rechteck liegt weit außerhalb des Bildschirms.
unsafe fn restored_bounds(target: HWND) -> Option<(RECT, RECT, bool)> {
    let mut wp: WINDOWPLACEMENT = zeroed();
    wp.length = size_of::<WINDOWPLACEMENT>() as u32;
    let mut mi: MONITORINFO = zeroed();
    mi.cbSize = size_of::<MONITORINFO>() as u32;
    // Bei minimierten Fenstern zählt hier der Platz vor dem Minimieren.
    let monitor = MonitorFromWindow(target, MONITOR_DEFAULTTONEAREST);
    if GetWindowPlacement(target, &mut wp) == 0 || GetMonitorInfoW(monitor, &mut mi) == 0 {
        return None;
    }
    if wp.flags & WPF_RESTORETOMAXIMIZED != 0 {
        return Some((mi.rcWork, mi.rcWork, true));
    }
    let border = if GetWindowLongW(target, GWL_STYLE) as u32 & WS_THICKFRAME != 0 {
        let dpi = GetDpiForWindow(target).max(96);
        // Eine Linie des Randes ist sichtbar.
        (GetSystemMetricsForDpi(SM_CXSIZEFRAME, dpi) + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi) - 1).max(0)
    } else {
        0
    };
    let (window, frame) = restored(wp.rcNormalPosition, mi.rcMonitor, mi.rcWork, border);
    Some((window, frame, false))
}

/// Gemerkte Normallage in Bildschirmkoordinaten: Fenster und sichtbarer Rahmen.
/// Windows zählt sie ab dem Arbeitsbereich, nicht ab der Bildschirmecke.
fn restored(normal: RECT, monitor: RECT, work: RECT, border: i32) -> (RECT, RECT) {
    let (dx, dy) = (work.left - monitor.left, work.top - monitor.top);
    let window = RECT { left: normal.left + dx, top: normal.top + dy, right: normal.right + dx, bottom: normal.bottom + dy };
    (window, RECT { left: window.left + border, right: window.right - border, bottom: window.bottom - border, ..window })
}

/// Symbol und Titel in der Mitte, wenn es kein Bild gibt.
unsafe fn paint_label(dc: HDC, rc: &RECT, (target, icon, dpi): (HWND, HICON, u32)) {
    let big = px(dpi, 48);
    let (cx, cy) = ((rc.left + rc.right) / 2, (rc.top + rc.bottom) / 2);
    if !icon.is_null() {
        DrawIconEx(dc, cx - big / 2, cy - big, icon, big, big, 0, null_mut(), DI_NORMAL);
    }
    let mut buf = [0u16; 256];
    let n = GetWindowTextW(target, buf.as_mut_ptr(), buf.len() as i32).max(0) as usize;
    let pad = px(dpi, 16);
    let line = RECT { left: rc.left + pad, top: cy + px(dpi, 8), right: rc.right - pad, bottom: cy + px(dpi, 40) };
    let font = make_font(dpi, 14, FW_NORMAL);
    text(dc, &String::from_utf16_lossy(&buf[..n]), &line, font, pal().text, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);
    DeleteObject(font);
}

/// Worauf sich die Quellpixel der Miniatur beziehen: das ganze Fenster oder nur
/// sein sichtbarer Rahmen – je nachdem, wessen Größe besser passt.
fn basis(window: RECT, frame: RECT, size: (i32, i32)) -> RECT {
    let off = |r: &RECT| (r.right - r.left - size.0).abs() + (r.bottom - r.top - size.1).abs();
    if off(&window) < off(&frame) {
        window
    } else {
        frame
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        // Direkt zeichnen: Ein Puffer in Fenstergröße (`paint_buffered`) bliebe
        // sonst im Vorrat liegen.
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = zeroed();
            let dc = BeginPaint(hwnd, &mut ps);
            let mut rc: RECT = zeroed();
            GetClientRect(hwnd, &mut rc);
            let t = THICK.get();
            fill(dc, &rc, accent());
            fill(dc, &RECT { left: t, top: t, right: rc.right - t, bottom: rc.bottom - t }, pal().bg);
            if let Some(label) = LABEL.get() {
                paint_label(dc, &rc, label);
            }
            EndPaint(hwnd, &ps);
            0
        }
        WM_ERASEBKGND => 1,
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tuple(r: RECT) -> (i32, i32, i32, i32) {
        (r.left, r.top, r.right, r.bottom)
    }

    const WINDOW: RECT = RECT { left: 92, top: 100, right: 908, bottom: 708 };
    const FRAME_RECT: RECT = RECT { left: 100, top: 100, right: 900, bottom: 700 };
    const INNER: RECT = RECT { left: 104, top: 104, right: 896, bottom: 696 };

    #[test]
    fn image_lines_up_with_the_window() {
        // Quelle samt unsichtbarer Ränder: Bild beginnt hinter dem Rand.
        let b = basis(WINDOW, FRAME_RECT, (816, 608));
        assert_eq!(tuple(crate::crop::source_rect(INNER, b, (816, 608))), (12, 4, 804, 596));
        // Quelle nur sichtbarer Rahmen.
        let b = basis(WINDOW, FRAME_RECT, (800, 600));
        assert_eq!(tuple(crate::crop::source_rect(INNER, b, (800, 600))), (4, 4, 796, 596));
        // Verkleinertes Standbild eines minimierten Fensters: ganzes Bild, skaliert.
        let b = basis(WINDOW, FRAME_RECT, (200, 150));
        assert_eq!(tuple(crate::crop::source_rect(INNER, b, (200, 150))), (1, 1, 199, 149));
    }

    #[test]
    fn minimized_window_is_shown_where_it_will_return() {
        // Zweiter Bildschirm rechts, Leiste oben (48 px): Windows zählt ab darunter.
        let monitor = RECT { left: 1920, top: 0, right: 3840, bottom: 1080 };
        let work = RECT { top: 48, ..monitor };
        let normal = RECT { left: 2000, top: 100, right: 2816, bottom: 708 };
        let (window, frame) = restored(normal, monitor, work, 7);
        assert_eq!(tuple(window), (2000, 148, 2816, 756));
        assert_eq!(tuple(frame), (2007, 148, 2809, 749));
        // Leiste unten: nichts verschoben.
        let (window, _) = restored(normal, monitor, RECT { bottom: 1032, ..monitor }, 0);
        assert_eq!(tuple(window), tuple(normal));
    }
}
