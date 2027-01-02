//! Zeigt, wo ein Fenster liegt, solange die Maus auf seiner Kachel in der
//! Vorschau steht (`preview.rs`): an seinem Platz erscheint sein Live-Bild mit
//! einem Rahmen in der Akzentfarbe, auch wenn andere Fenster es verdecken.
//!
//! Das Fenster selbst wird nicht angefasst: kein Fokuswechsel, keine neue
//! Reihenfolge, kein Stilwechsel. Das Bild zeichnet DWM (Miniatur in
//! Originalgröße). Klicks gehen hindurch. Das Hinweisfenster gibt es nur,
//! solange etwas hervorgehoben ist; sonst bleibt nichts im Speicher.
//!
//! Minimierte Fenster haben keinen Platz auf dem Bildschirm und werden nicht
//! hervorgehoben.

use std::cell::Cell;
use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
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
}

pub fn visible() -> bool {
    !OVERLAY.get().is_null()
}

pub unsafe fn create(inst: HINSTANCE) {
    register_class(inst, &w16(CLASS), Some(wndproc), 0);
}

pub unsafe fn hide() {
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
/// und Vorschau bleiben frei, auch über einem maximierten Fenster.
pub unsafe fn show(target: HWND, bar: HWND, dpi: u32) {
    let mut cloaked: u32 = 0;
    DwmGetWindowAttribute(target, DWMWA_CLOAKED as u32, &mut cloaked as *mut u32 as *mut c_void, 4);
    let mut window: RECT = zeroed();
    if cloaked != 0 || IsWindowVisible(target) == 0 || IsIconic(target) != 0 || GetWindowRect(target, &mut window) == 0 {
        hide();
        return;
    }
    // Sichtbarer Rahmen ohne die unsichtbaren Ränder zum Ziehen.
    let mut frame: RECT = zeroed();
    if DwmGetWindowAttribute(target, DWMWA_EXTENDED_FRAME_BOUNDS as u32, &mut frame as *mut RECT as *mut c_void, size_of::<RECT>() as u32) != 0 {
        frame = window;
    }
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
    let corners: u32 = if IsZoomed(target) != 0 { 1 } else { 2 };
    DwmSetWindowAttribute(overlay, 33, &corners as *const u32 as _, 4);
    let border = accent();
    DwmSetWindowAttribute(overlay, 34, &border as *const u32 as _, 4);

    let mut thumb: isize = 0;
    if DwmRegisterThumbnail(overlay, target, &mut thumb) != 0 {
        // Ohne Bild würde nur eine leere Fläche das Fenster verdecken.
        hide();
        return;
    }
    let mut size: SIZE = zeroed();
    DwmQueryThumbnailSourceSize(thumb, &mut size);
    // Der Rahmen liegt innen auf dem Rand des Fensters, damit er auch an
    // Bildschirmkanten ganz zu sehen ist; das Bild bleibt dabei deckungsgleich.
    let inner = RECT { left: frame.left + t, top: frame.top + t, right: frame.right - t, bottom: frame.bottom - t };
    let source = crate::crop::source_rect(inner, basis(window, frame, (size.cx, size.cy)), (size.cx, size.cy));
    let props = DWM_THUMBNAIL_PROPERTIES {
        dwFlags: DWM_TNP_RECTDESTINATION | DWM_TNP_RECTSOURCE | DWM_TNP_VISIBLE | DWM_TNP_OPACITY | DWM_TNP_SOURCECLIENTAREAONLY,
        rcDestination: RECT { left: t, top: t, right: w - t, bottom: h - t },
        rcSource: source,
        opacity: 255,
        fVisible: 1,
        fSourceClientAreaOnly: 0,
    };
    DwmUpdateThumbnailProperties(thumb, &props);
    let old = THUMB.replace(thumb);
    if old != 0 {
        DwmUnregisterThumbnail(old);
    }
    SetWindowPos(overlay, if bar.is_null() { HWND_TOPMOST } else { bar }, frame.left, frame.top, w, h, SWP_NOACTIVATE | SWP_SHOWWINDOW);
    InvalidateRect(overlay, null(), 0);
    UpdateWindow(overlay);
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
    }
}
