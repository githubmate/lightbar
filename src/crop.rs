//! Crop and Lock (wie in PowerToys, Miniatur-Modus): Win+Strg+Shift+T, dann
//! im aktiven Fenster einen Bereich aufziehen. Daraus wird ein eigenes, kleines
//! Fenster, das nur diesen Ausschnitt live zeigt – verschiebbar, mit
//! Seitenverhältnis skalierbar, standardmäßig immer im Vordergrund.
//!
//! Speicher: Das Bild kommt über die DWM-Thumbnail-API (die Grafikkarte
//! zeichnet den Ausschnitt, Lightbar kopiert keine Pixel und hält keinen
//! Puffer). Ohne offenes Ausschnittfenster läuft nichts: kein Thread, kein
//! Takt, kein Hook – nur die einmal registrierten Fensterklassen bleiben.
//! Je Ausschnittfenster gibt es einen 1-s-Takt, der prüft, ob das Quellfenster
//! noch existiert.
//!
//! Doppelklick auf das Ausschnittfenster holt das Quellfenster nach vorn.

use std::cell::RefCell;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::util::*;

/// An die Leiste gepostet (aus dem Tastaturhook): Auswahl starten.
pub const WM_BAR_CROP: u32 = WM_APP + 90;

const OVERLAY_CLASS: &str = "LightbarCropSelect";
const CROP_CLASS: &str = "LightbarCrop";
const TIMER_SOURCE: usize = 1;
/// Systemmenü-Eintrag „Immer im Vordergrund“ (Vielfaches von 16, unter 0xF000).
const IDM_TOPMOST: usize = 0x0110;
/// Farbschlüssel: so gefüllte Pixel des Auswahlfensters sind durchsichtig.
const KEY: COLORREF = rgb(255, 0, 255);
/// Kleinere Auswahl gilt als versehentlicher Klick.
const MIN_SIZE: i32 = 16;

struct Overlay {
    hwnd: HWND,
    target: HWND,
    /// Fensterposition auf dem Bildschirm (Client = Bildschirm minus Ursprung).
    origin: (i32, i32),
    drag: Option<((i32, i32), (i32, i32))>,
}

struct Crop {
    hwnd: HWND,
    source: HWND,
    thumb: isize,
    /// Breite / Höhe des Ausschnitts (für das Skalieren).
    aspect: f64,
    topmost: bool,
}

thread_local! {
    static OVERLAY: RefCell<Option<Overlay>> = const { RefCell::new(None) };
    static CROPS: RefCell<Vec<Crop>> = const { RefCell::new(Vec::new()) };
    static REGISTERED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

unsafe fn register() {
    if REGISTERED.with(|r| r.replace(true)) {
        return;
    }
    let inst = GetModuleHandleW(null());
    register_class(inst, &w16(OVERLAY_CLASS), Some(overlay_proc), 0);
    register_class(inst, &w16(CROP_CLASS), Some(crop_proc), 0);
}

/// Sichtbarer Rahmen eines Fensters (ohne unsichtbaren Größenrand).
unsafe fn frame_bounds(h: HWND) -> RECT {
    let mut r: RECT = zeroed();
    if DwmGetWindowAttribute(h, DWMWA_EXTENDED_FRAME_BOUNDS as u32, &mut r as *mut RECT as _, size_of::<RECT>() as u32) != 0 {
        GetWindowRect(h, &mut r);
    }
    r
}

/// Aus dem Tastaturhook (über die Leiste): Auswahl über dem aktiven Fenster.
/// Nochmal gedrückt, während die Auswahl offen ist: abbrechen.
pub unsafe fn start() {
    if let Some(h) = OVERLAY.with(|o| o.borrow().as_ref().map(|o| o.hwnd)) {
        DestroyWindow(h);
        return;
    }
    let target = GetForegroundWindow();
    if target.is_null() || !crate::winops::is_app_window(target) || IsIconic(target) != 0 {
        return;
    }
    register();
    let mut r = frame_bounds(target);
    // Maximierte Fenster ragen über den Bildschirmrand: auf den Monitor begrenzen.
    let mut mi: MONITORINFO = zeroed();
    mi.cbSize = size_of::<MONITORINFO>() as u32;
    GetMonitorInfoW(MonitorFromWindow(target, MONITOR_DEFAULTTONEAREST), &mut mi);
    let m = mi.rcMonitor;
    r = RECT { left: r.left.max(m.left), top: r.top.max(m.top), right: r.right.min(m.right), bottom: r.bottom.min(m.bottom) };
    if r.right - r.left < MIN_SIZE || r.bottom - r.top < MIN_SIZE {
        return;
    }
    let class = w16(OVERLAY_CLASS);
    let hwnd = CreateWindowExW(
        WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED,
        class.as_ptr(),
        null(),
        WS_POPUP,
        r.left,
        r.top,
        r.right - r.left,
        r.bottom - r.top,
        null_mut(),
        null_mut(),
        GetModuleHandleW(null()),
        null(),
    );
    if hwnd.is_null() {
        return;
    }
    SetLayeredWindowAttributes(hwnd, KEY, 160, LWA_COLORKEY | LWA_ALPHA);
    OVERLAY.with(|o| *o.borrow_mut() = Some(Overlay { hwnd, target, origin: (r.left, r.top), drag: None }));
    ShowWindow(hwnd, SW_SHOW);
    force_foreground(hwnd);
    SetFocus(hwnd);
}

/// Aufgezogenes Rechteck, normalisiert (rein, testbar).
fn norm((a, b): ((i32, i32), (i32, i32))) -> RECT {
    RECT { left: a.0.min(b.0), top: a.1.min(b.1), right: a.0.max(b.0), bottom: a.1.max(b.1) }
}

unsafe fn paint_overlay(hwnd: HWND) {
    let mut ps: PAINTSTRUCT = zeroed();
    let dc = BeginPaint(hwnd, &mut ps);
    let mut c: RECT = zeroed();
    GetClientRect(hwnd, &mut c);
    let dim = rgb(0, 0, 0);
    let sel = OVERLAY.with(|o| o.borrow().as_ref().and_then(|o| o.drag.map(norm)));
    match sel {
        Some(s) => {
            // Rundherum abdunkeln, innen durchsichtig, Rahmen in Akzentfarbe –
            // ohne Überlappung, damit nichts flackert.
            fill(dc, &RECT { bottom: s.top, ..c }, dim);
            fill(dc, &RECT { top: s.bottom, ..c }, dim);
            fill(dc, &RECT { left: 0, top: s.top, right: s.left, bottom: s.bottom }, dim);
            fill(dc, &RECT { left: s.right, top: s.top, right: c.right, bottom: s.bottom }, dim);
            let b = px(GetDpiForWindow(hwnd), 2);
            let a = accent();
            fill(dc, &RECT { bottom: s.top + b, ..s }, a);
            fill(dc, &RECT { top: s.bottom - b, ..s }, a);
            fill(dc, &RECT { left: s.left, top: s.top + b, right: s.left + b, bottom: s.bottom - b }, a);
            fill(dc, &RECT { left: s.right - b, top: s.top + b, right: s.right, bottom: s.bottom - b }, a);
            fill(dc, &RECT { left: s.left + b, top: s.top + b, right: s.right - b, bottom: s.bottom - b }, KEY);
        }
        None => {
            fill(dc, &c, dim);
            let dpi = GetDpiForWindow(hwnd);
            let font = make_font(dpi, 15, 400);
            let hint = t!(
                "Bereich aufziehen, der als eigenes Fenster bleiben soll  ·  Esc bricht ab",
                "Drag to select the area to keep as its own window  ·  Esc cancels"
            );
            text(dc, hint, &c, font, WHITE, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
            DeleteObject(font as _);
        }
    }
    EndPaint(hwnd, &ps);
}

unsafe extern "system" fn overlay_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            paint_overlay(hwnd);
            0
        }
        WM_SETCURSOR => {
            SetCursor(LoadCursorW(null_mut(), IDC_CROSS));
            1
        }
        WM_LBUTTONDOWN => {
            let p = xy(lp);
            OVERLAY.with(|o| {
                if let Some(o) = o.borrow_mut().as_mut() {
                    o.drag = Some((p, p));
                }
            });
            SetCapture(hwnd);
            InvalidateRect(hwnd, null(), 0);
            0
        }
        WM_MOUSEMOVE => {
            let p = xy(lp);
            let moved = OVERLAY.with(|o| match o.borrow_mut().as_mut().and_then(|o| o.drag.as_mut()) {
                Some(d) => {
                    d.1 = p;
                    true
                }
                None => false,
            });
            if moved {
                InvalidateRect(hwnd, null(), 0);
            }
            0
        }
        WM_LBUTTONUP => {
            let done = OVERLAY.with(|o| o.borrow_mut().as_mut().and_then(|o| o.drag.take().map(|d| (o.target, o.origin, norm(d)))));
            ReleaseCapture();
            DestroyWindow(hwnd);
            if let Some((target, (ox, oy), s)) = done {
                if s.right - s.left >= MIN_SIZE && s.bottom - s.top >= MIN_SIZE && IsWindow(target) != 0 {
                    let screen = RECT { left: s.left + ox, top: s.top + oy, right: s.right + ox, bottom: s.bottom + oy };
                    create_crop(target, screen);
                }
            }
            0
        }
        WM_RBUTTONUP => {
            DestroyWindow(hwnd);
            0
        }
        WM_KEYDOWN if wp as u16 == VK_ESCAPE => {
            DestroyWindow(hwnd);
            0
        }
        // Fokus verloren (Alt+Tab, anderes Fenster angeklickt): abbrechen.
        WM_ACTIVATE if wp & 0xFFFF == WA_INACTIVE as usize => {
            if GetCapture() != hwnd {
                PostMessageW(hwnd, WM_CLOSE, 0, 0);
            }
            0
        }
        WM_DESTROY => {
            OVERLAY.with(|o| {
                if o.borrow().as_ref().is_some_and(|o| o.hwnd == hwnd) {
                    *o.borrow_mut() = None;
                }
            });
            0
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

/// Bildschirmrechteck → Quellrechteck der Miniatur (rein, testbar). DWM rechnet
/// in den Pixeln des Quellfensters ab seiner Fensterecke; bei DPI-unabhängigen
/// (von Windows skalierten) Fenstern weicht das von unseren Pixeln ab.
pub fn source_rect(sel: RECT, window: RECT, source_size: (i32, i32)) -> RECT {
    let (ww, wh) = ((window.right - window.left).max(1) as f64, (window.bottom - window.top).max(1) as f64);
    let (sx, sy) = (source_size.0 as f64 / ww, source_size.1 as f64 / wh);
    let map = |v: i32, o: i32, s: f64| ((v - o) as f64 * s).round() as i32;
    RECT {
        left: map(sel.left, window.left, sx),
        top: map(sel.top, window.top, sy),
        right: map(sel.right, window.left, sx),
        bottom: map(sel.bottom, window.top, sy),
    }
}

unsafe fn window_text(h: HWND) -> String {
    let mut buf = [0u16; 256];
    let n = GetWindowTextW(h, buf.as_mut_ptr(), buf.len() as i32).max(0) as usize;
    String::from_utf16_lossy(&buf[..n])
}

const CROP_STYLE: u32 = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_THICKFRAME;
const CROP_EX: u32 = WS_EX_TOPMOST;

unsafe fn create_crop(source: HWND, sel: RECT) {
    let class = w16(CROP_CLASS);
    let title = w16(&format!("{} {}", t!("Ausschnitt:", "Crop:"), window_text(source)));
    let hwnd = CreateWindowExW(CROP_EX, class.as_ptr(), title.as_ptr(), CROP_STYLE, sel.left, sel.top, 0, 0, null_mut(), null_mut(), GetModuleHandleW(null()), null());
    if hwnd.is_null() {
        return;
    }
    let mut thumb: isize = 0;
    if DwmRegisterThumbnail(hwnd, source, &mut thumb) != 0 {
        log("Crop and Lock: DWM-Miniatur nicht verfügbar");
        DestroyWindow(hwnd);
        return;
    }
    let mut size: SIZE = zeroed();
    DwmQueryThumbnailSourceSize(thumb, &mut size);
    let mut wr: RECT = zeroed();
    GetWindowRect(source, &mut wr);
    let src = source_rect(sel, wr, (size.cx, size.cy));
    let (w, h) = (sel.right - sel.left, sel.bottom - sel.top);
    CROPS.with(|c| c.borrow_mut().push(Crop { hwnd, source, thumb, aspect: w as f64 / h as f64, topmost: true }));

    // Titelleiste dunkel oder hell wie Lightbar, Symbol der Quelle, Eintrag fürs Systemmenü.
    let dark = !pal().light as BOOL;
    DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE as u32, &dark as *const BOOL as _, size_of::<BOOL>() as u32);
    let icon = GetClassLongPtrW(source, GCLP_HICONSM);
    let icon = if icon != 0 { icon } else { GetClassLongPtrW(source, GCLP_HICON) };
    if icon != 0 {
        SendMessageW(hwnd, WM_SETICON, ICON_SMALL as usize, icon as isize);
        SendMessageW(hwnd, WM_SETICON, ICON_BIG as usize, icon as isize);
    }
    let menu = GetSystemMenu(hwnd, 0);
    if !menu.is_null() {
        let label = w16(t!("Immer im Vordergrund", "Always on top"));
        InsertMenuW(menu, 0, MF_BYPOSITION | MF_STRING | MF_CHECKED, IDM_TOPMOST, label.as_ptr());
        InsertMenuW(menu, 1, MF_BYPOSITION | MF_SEPARATOR, 0, null());
    }

    // Client genau so groß wie der Ausschnitt, an seiner Stelle.
    let mut r = sel;
    AdjustWindowRectExForDpi(&mut r, CROP_STYLE, 0, CROP_EX, GetDpiForWindow(hwnd));
    let props = DWM_THUMBNAIL_PROPERTIES {
        dwFlags: DWM_TNP_RECTSOURCE | DWM_TNP_VISIBLE | DWM_TNP_OPACITY | DWM_TNP_SOURCECLIENTAREAONLY,
        rcDestination: zeroed(),
        rcSource: src,
        opacity: 255,
        fVisible: 1,
        fSourceClientAreaOnly: 0,
    };
    DwmUpdateThumbnailProperties(thumb, &props);
    SetWindowPos(hwnd, HWND_TOPMOST, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_SHOWWINDOW);
    SetTimer(hwnd, TIMER_SOURCE, 1000, None);
}

fn with_crop<R>(hwnd: HWND, f: impl FnOnce(&mut Crop) -> R) -> Option<R> {
    CROPS.with(|c| c.borrow_mut().iter_mut().find(|c| c.hwnd == hwnd).map(f))
}

/// Beim Ziehen am Rand das Seitenverhältnis halten (rein, testbar). `nc` =
/// Breite/Höhe des Rahmens, `aspect` = Breite/Höhe des Inhalts.
fn keep_aspect(r: &mut RECT, edge: u32, nc: (i32, i32), aspect: f64) {
    let cw = (r.right - r.left - nc.0).max(1);
    let ch = (r.bottom - r.top - nc.1).max(1);
    match edge {
        // Oben/unten gezogen: Breite folgt der Höhe.
        WMSZ_TOP | WMSZ_BOTTOM => r.right = r.left + (ch as f64 * aspect).round() as i32 + nc.0,
        // Seiten und Ecken: Höhe folgt der Breite.
        _ => {
            let h = (cw as f64 / aspect).round() as i32 + nc.1;
            if matches!(edge, WMSZ_TOP | WMSZ_TOPLEFT | WMSZ_TOPRIGHT) {
                r.top = r.bottom - h;
            } else {
                r.bottom = r.top + h;
            }
        }
    }
}

unsafe fn show_source(source: HWND) {
    if IsIconic(source) != 0 {
        ShowWindow(source, SW_RESTORE);
    }
    force_foreground(source);
}

unsafe extern "system" fn crop_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_ERASEBKGND => {
            let mut c: RECT = zeroed();
            GetClientRect(hwnd, &mut c);
            fill(wp as HDC, &c, rgb(0, 0, 0));
            1
        }
        WM_SIZE => {
            let (w, h) = ((lp & 0xFFFF) as i32, ((lp >> 16) & 0xFFFF) as i32);
            if let Some(thumb) = with_crop(hwnd, |c| c.thumb) {
                let props = DWM_THUMBNAIL_PROPERTIES {
                    dwFlags: DWM_TNP_RECTDESTINATION,
                    rcDestination: RECT { left: 0, top: 0, right: w, bottom: h },
                    rcSource: zeroed(),
                    opacity: 255,
                    fVisible: 1,
                    fSourceClientAreaOnly: 0,
                };
                DwmUpdateThumbnailProperties(thumb, &props);
            }
            0
        }
        WM_SIZING => {
            if let Some(aspect) = with_crop(hwnd, |c| c.aspect) {
                let (mut wr, mut cr): (RECT, RECT) = (zeroed(), zeroed());
                GetWindowRect(hwnd, &mut wr);
                GetClientRect(hwnd, &mut cr);
                let nc = ((wr.right - wr.left) - cr.right, (wr.bottom - wr.top) - cr.bottom);
                keep_aspect(&mut *(lp as *mut RECT), wp as u32, nc, aspect);
            }
            1
        }
        // Am Inhalt verschieben wie an der Titelleiste.
        WM_NCHITTEST => {
            let hit = DefWindowProcW(hwnd, msg, wp, lp);
            if hit == HTCLIENT as isize {
                HTCAPTION as isize
            } else {
                hit
            }
        }
        WM_NCLBUTTONDBLCLK if wp == HTCAPTION as usize => {
            if let Some(source) = with_crop(hwnd, |c| c.source) {
                show_source(source);
            }
            0
        }
        WM_SYSCOMMAND if wp & 0xFFF0 == IDM_TOPMOST => {
            if let Some(on) = with_crop(hwnd, |c| {
                c.topmost = !c.topmost;
                c.topmost
            }) {
                SetWindowPos(hwnd, if on { HWND_TOPMOST } else { HWND_NOTOPMOST }, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
                CheckMenuItem(GetSystemMenu(hwnd, 0), IDM_TOPMOST as u32, if on { MF_CHECKED } else { MF_UNCHECKED });
            }
            0
        }
        WM_TIMER if wp == TIMER_SOURCE => {
            let gone = with_crop(hwnd, |c| IsWindow(c.source) == 0).unwrap_or(true);
            if gone {
                DestroyWindow(hwnd);
            }
            0
        }
        WM_DESTROY => {
            KillTimer(hwnd, TIMER_SOURCE);
            CROPS.with(|c| {
                let mut v = c.borrow_mut();
                if let Some(i) = v.iter().position(|c| c.hwnd == hwnd) {
                    DwmUnregisterThumbnail(v[i].thumb);
                    v.swap_remove(i);
                }
                // Liste ganz freigeben, damit ohne Ausschnitt nichts übrig bleibt.
                if v.is_empty() {
                    *v = Vec::new();
                }
            });
            0
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drag_normalizes_in_any_direction() {
        let r = norm(((50, 80), (10, 20)));
        assert_eq!((r.left, r.top, r.right, r.bottom), (10, 20, 50, 80));
    }

    #[test]
    fn source_rect_is_relative_and_scaled() {
        let win = RECT { left: 100, top: 200, right: 1100, bottom: 900 };
        let sel = RECT { left: 150, top: 250, right: 650, bottom: 550 };
        // Gleiche Pixel: nur verschoben.
        let r = source_rect(sel, win, (1000, 700));
        assert_eq!((r.left, r.top, r.right, r.bottom), (50, 50, 550, 350));
        // Von Windows auf 200 % skaliertes Fenster: Quelle halb so groß.
        let r = source_rect(sel, win, (500, 350));
        assert_eq!((r.left, r.top, r.right, r.bottom), (25, 25, 275, 175));
    }

    #[test]
    fn aspect_is_kept_while_sizing() {
        let nc = (16, 39);
        // Rechts gezogen: Höhe folgt (Inhalt 400 breit, 2:1 → 200 hoch).
        let mut r = RECT { left: 0, top: 0, right: 416, bottom: 100 };
        keep_aspect(&mut r, WMSZ_RIGHT, nc, 2.0);
        assert_eq!(r.bottom, 239);
        // Unten gezogen: Breite folgt.
        let mut r = RECT { left: 0, top: 0, right: 50, bottom: 339 };
        keep_aspect(&mut r, WMSZ_BOTTOM, nc, 2.0);
        assert_eq!(r.right, 616);
        // Ecke oben links: oberer Rand bewegt sich, unterer bleibt.
        let mut r = RECT { left: 0, top: 0, right: 216, bottom: 500 };
        keep_aspect(&mut r, WMSZ_TOPLEFT, nc, 2.0);
        assert_eq!((r.top, r.bottom), (500 - 139, 500));
    }
}
