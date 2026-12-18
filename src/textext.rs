//! Text Extractor (wie PowerToys): Win+Shift+T friert den Bildschirm ein,
//! ein gezogenes Rechteck wird per Windows-OCR (Windows.Media.Ocr, Teil von
//! Windows, kein Zusatzpaket) gelesen und der Text in die Zwischenablage gelegt.
//!
//! Speicher: Im Leerlauf gibt es nichts – kein Fenster, keinen Thread, keinen
//! Timer, keine OCR-Engine. Erst der Tastendruck legt das Bildschirmfoto und
//! das Auswahlfenster an; beides wird beim Schließen freigegeben (RAII). Die
//! Texterkennung läuft auf einem kurzlebigen Thread, der danach endet und
//! OCR-Engine, Bild und Puffer freigibt. Nach der ersten Nutzung bleibt nur
//! die (geteilte, nicht private) OCR-DLL von Windows eingeblendet.

use std::cell::RefCell;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture, SetFocus, VK_ESCAPE};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::util::{self, w16};

/// Ergebnis des OCR-Threads an die Leiste (wParam von `bar::WM_BAR_TEXTEXT`).
pub const DONE_COPIED: usize = 1;
pub const DONE_EMPTY: usize = 2;
pub const DONE_FAILED: usize = 3;

/// Kleinste sinnvolle Auswahl (Pixel); kleiner = Klick, nichts erkennen.
const MIN_SEL: i32 = 4;
/// Obergrenze für den an OCR gereichten Ausschnitt, falls Windows keine nennt.
const FALLBACK_MAX_DIM: u32 = 2600;

/// Läuft gerade ein Auswahlfenster oder eine Erkennung? Dann ignorieren wir
/// weitere Tastendrücke (höchstens ein Puffer gleichzeitig).
static BUSY: AtomicBool = AtomicBool::new(false);
static CLASS_DONE: AtomicBool = AtomicBool::new(false);

/// Eingefrorenes Bildschirmfoto: Speicher-DC mit ausgewählter Bitmap.
/// Drop stellt die Auswahl wieder her und gibt beide frei.
struct Capture {
    dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    /// Linke obere Ecke des virtuellen Bildschirms (kann negativ sein).
    x: i32,
    y: i32,
    w: i32,
    h: i32,
}

impl Capture {
    unsafe fn take() -> Option<Capture> {
        let x = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let y = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let w = GetSystemMetrics(SM_CXVIRTUALSCREEN);
        let h = GetSystemMetrics(SM_CYVIRTUALSCREEN);
        if w <= 0 || h <= 0 {
            return None;
        }
        let screen = GetDC(null_mut());
        if screen.is_null() {
            return None;
        }
        let dc = CreateCompatibleDC(screen);
        let bmp = if dc.is_null() { null_mut() } else { CreateCompatibleBitmap(screen, w, h) };
        if bmp.is_null() {
            if !dc.is_null() {
                DeleteDC(dc);
            }
            ReleaseDC(null_mut(), screen);
            util::log("Text Extractor: Bildschirmfoto nicht angelegt");
            return None;
        }
        let old = SelectObject(dc, bmp);
        let ok = BitBlt(dc, 0, 0, w, h, screen, x, y, SRCCOPY | CAPTUREBLT) != 0;
        ReleaseDC(null_mut(), screen);
        let c = Capture { dc, bmp, old, x, y, w, h };
        if !ok {
            util::log(&format!("Text Extractor: BitBlt fehlgeschlagen ({})", GetLastError()));
            return None; // Drop räumt auf.
        }
        Some(c)
    }

    /// Ausschnitt (Client-Koordinaten) als BGRA, oben beginnend, höchstens
    /// `max_dim` an der längeren Seite (sonst verkleinert).
    unsafe fn pixels(&self, r: &RECT, max_dim: u32) -> Option<(Vec<u8>, i32, i32)> {
        let (sw, sh) = (r.right - r.left, r.bottom - r.top);
        if sw <= 0 || sh <= 0 {
            return None;
        }
        let long = sw.max(sh) as u32;
        let (dw, dh) = if long > max_dim.max(1) {
            let f = max_dim as f64 / long as f64;
            (((sw as f64 * f) as i32).max(1), ((sh as f64 * f) as i32).max(1))
        } else {
            (sw, sh)
        };
        let mut bi: BITMAPINFO = zeroed();
        bi.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
        bi.bmiHeader.biWidth = dw;
        bi.bmiHeader.biHeight = -dh; // oben beginnend
        bi.bmiHeader.biPlanes = 1;
        bi.bmiHeader.biBitCount = 32;
        bi.bmiHeader.biCompression = BI_RGB;
        let mut bits: *mut core::ffi::c_void = null_mut();
        let dib = CreateDIBSection(self.dc, &bi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        if dib.is_null() || bits.is_null() {
            if !dib.is_null() {
                DeleteObject(dib);
            }
            return None;
        }
        let tmp = CreateCompatibleDC(self.dc);
        if tmp.is_null() {
            DeleteObject(dib);
            return None;
        }
        let old = SelectObject(tmp, dib);
        let ok = if (dw, dh) == (sw, sh) {
            BitBlt(tmp, 0, 0, dw, dh, self.dc, r.left, r.top, SRCCOPY) != 0
        } else {
            SetStretchBltMode(tmp, HALFTONE);
            SetBrushOrgEx(tmp, 0, 0, null_mut());
            StretchBlt(tmp, 0, 0, dw, dh, self.dc, r.left, r.top, sw, sh, SRCCOPY) != 0
        };
        GdiFlush();
        let out = ok.then(|| {
            let len = dw as usize * dh as usize * 4;
            let mut v = std::slice::from_raw_parts(bits as *const u8, len).to_vec();
            // GDI lässt Alpha auf 0; für Bgra8 deckend setzen.
            v.chunks_exact_mut(4).for_each(|p| p[3] = 255);
            v
        });
        SelectObject(tmp, old);
        DeleteDC(tmp);
        DeleteObject(dib);
        out.map(|v| (v, dw, dh))
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            DeleteObject(self.bmp);
            DeleteDC(self.dc);
        }
    }
}

struct State {
    cap: Capture,
    anchor: Option<POINT>,
    cur: POINT,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

fn sel_rect(a: POINT, b: POINT) -> RECT {
    RECT { left: a.x.min(b.x), top: a.y.min(b.y), right: a.x.max(b.x), bottom: a.y.max(b.y) }
}

/// Bereich, der neu gezeichnet werden muss, wenn sich die Auswahl ändert
/// (Rahmenbreite eingerechnet).
fn dirty(a: &RECT, b: &RECT, pad: i32) -> RECT {
    RECT { left: a.left.min(b.left) - pad, top: a.top.min(b.top) - pad, right: a.right.max(b.right) + pad, bottom: a.bottom.max(b.bottom) + pad }
}

/// Win+Shift+T (UI-Thread der Leiste).
pub unsafe fn start() {
    if BUSY.swap(true, Ordering::AcqRel) {
        return;
    }
    let Some(cap) = Capture::take() else {
        BUSY.store(false, Ordering::Release);
        return;
    };
    let inst = GetModuleHandleW(null());
    let class = w16("LightbarTextExtractor");
    if !CLASS_DONE.swap(true, Ordering::AcqRel) {
        util::register_class(inst, &class, Some(proc_), 0);
    }
    let (x, y, w, h) = (cap.x, cap.y, cap.w, cap.h);
    STATE.with(|s| *s.borrow_mut() = Some(State { cap, anchor: None, cur: POINT { x: 0, y: 0 } }));
    let hwnd = CreateWindowExW(WS_EX_TOPMOST | WS_EX_TOOLWINDOW, class.as_ptr(), null(), WS_POPUP, x, y, w, h, null_mut(), null_mut(), inst, null());
    if hwnd.is_null() {
        util::log(&format!("Text Extractor: Fenster nicht angelegt ({})", GetLastError()));
        STATE.with(|s| s.borrow_mut().take());
        BUSY.store(false, Ordering::Release);
        return;
    }
    ShowWindow(hwnd, SW_SHOW);
    util::force_foreground(hwnd);
    SetFocus(hwnd);
}

/// Auswahlfenster schließen; das Bildschirmfoto wird in WM_NCDESTROY frei.
unsafe fn close(hwnd: HWND, keep_busy: bool) {
    if !keep_busy {
        BUSY.store(false, Ordering::Release);
    }
    ReleaseCapture();
    DestroyWindow(hwnd);
}

unsafe fn finish(hwnd: HWND) {
    let max_dim = windows::Media::Ocr::OcrEngine::MaxImageDimension().unwrap_or(FALLBACK_MAX_DIM);
    let px = STATE.with(|s| {
        let s = s.borrow();
        let st = s.as_ref()?;
        let a = st.anchor?;
        let r = sel_rect(a, st.cur);
        if r.right - r.left < MIN_SEL || r.bottom - r.top < MIN_SEL {
            return None;
        }
        st.cap.pixels(&r, max_dim)
    });
    let Some((buf, w, h)) = px else {
        close(hwnd, false);
        return;
    };
    // Bildschirmfoto sofort freigeben, nur der Ausschnitt lebt weiter.
    close(hwnd, true);
    let spawned = std::thread::Builder::new().name("textext".into()).stack_size(256 * 1024).spawn(move || {
        let _com = util::ComGuard::mta();
        let res = recognize(buf, w, h);
        let done = match res {
            Ok(t) if !t.trim().is_empty() => {
                unsafe { util::set_clipboard_text(null_mut(), &t) };
                (DONE_COPIED, t.chars().count())
            }
            Ok(_) => (DONE_EMPTY, 0),
            Err(e) => {
                util::log(&format!("Text Extractor: OCR fehlgeschlagen: {e}"));
                (DONE_FAILED, 0)
            }
        };
        unsafe { PostMessageW(crate::bar::hwnd(), crate::bar::WM_BAR_TEXTEXT, done.0, done.1 as isize) };
        BUSY.store(false, Ordering::Release);
    });
    if let Err(e) = spawned {
        util::log(&format!("Text Extractor: Thread nicht gestartet: {e}"));
        BUSY.store(false, Ordering::Release);
    }
}

/// Texterkennung (eigener Thread, MTA). Zeilen mit CRLF getrennt.
fn recognize(buf: Vec<u8>, w: i32, h: i32) -> windows::core::Result<String> {
    use windows::Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap};
    use windows::Media::Ocr::OcrEngine;
    use windows::Storage::Streams::DataWriter;
    let engine = OcrEngine::TryCreateFromUserProfileLanguages()?;
    let bitmap = {
        let writer = DataWriter::new()?;
        writer.WriteBytes(&buf)?;
        drop(buf);
        let ibuf = writer.DetachBuffer()?;
        SoftwareBitmap::CreateCopyFromBuffer(&ibuf, BitmapPixelFormat::Bgra8, w, h)?
    };
    let result = engine.RecognizeAsync(&bitmap)?.get()?;
    let lines = result.Lines()?;
    let mut out = String::new();
    for line in lines {
        if !out.is_empty() {
            out.push_str("\r\n");
        }
        out.push_str(&line.Text()?.to_string_lossy());
    }
    Ok(out)
}

/// Rückmeldung des OCR-Threads (UI-Thread der Leiste).
pub unsafe fn done(code: usize, chars: isize) {
    let text = match code {
        DONE_COPIED => tf!("Text kopiert ({} Zeichen)", "Text copied ({} characters)", chars),
        DONE_EMPTY => t!("Kein Text erkannt", "No text found").to_string(),
        _ => t!("Texterkennung nicht verfügbar", "Text recognition unavailable").to_string(),
    };
    crate::taskview::osd_text(text);
}

unsafe fn paint(hwnd: HWND) {
    let mut ps: PAINTSTRUCT = zeroed();
    let dc = BeginPaint(hwnd, &mut ps);
    if dc.is_null() {
        return;
    }
    let dpi = windows_sys::Win32::UI::HiDpi::GetDpiForWindow(hwnd).max(96);
    STATE.with(|s| {
        let s = s.borrow();
        let Some(st) = s.as_ref() else { return };
        let p = &ps.rcPaint;
        BitBlt(dc, p.left, p.top, p.right - p.left, p.bottom - p.top, st.cap.dc, p.left, p.top, SRCCOPY);
        if let Some(a) = st.anchor {
            let r = sel_rect(a, st.cur);
            let brush = CreateSolidBrush(util::accent());
            if !brush.is_null() {
                let t = util::px(dpi, 2).max(1);
                for i in 0..t {
                    let f = RECT { left: r.left - i, top: r.top - i, right: r.right + i + 1, bottom: r.bottom + i + 1 };
                    FrameRect(dc, &f, brush);
                }
                DeleteObject(brush);
            }
        }
    });
    EndPaint(hwnd, &ps);
}

unsafe extern "system" fn proc_(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => {
            paint(hwnd);
            0
        }
        WM_ERASEBKGND => 1,
        WM_SETCURSOR => {
            SetCursor(LoadCursorW(null_mut(), IDC_CROSS));
            1
        }
        WM_LBUTTONDOWN => {
            let (x, y) = util::xy(lp);
            STATE.with(|s| {
                if let Some(st) = s.borrow_mut().as_mut() {
                    st.anchor = Some(POINT { x, y });
                    st.cur = POINT { x, y };
                }
            });
            SetCapture(hwnd);
            0
        }
        WM_MOUSEMOVE => {
            let (x, y) = util::xy(lp);
            let dpi = windows_sys::Win32::UI::HiDpi::GetDpiForWindow(hwnd).max(96);
            let pad = util::px(dpi, 2) + 2;
            let inv = STATE.with(|s| {
                let mut s = s.borrow_mut();
                let st = s.as_mut()?;
                let a = st.anchor?;
                let old = sel_rect(a, st.cur);
                st.cur = POINT { x, y };
                Some(dirty(&old, &sel_rect(a, st.cur), pad))
            });
            if let Some(r) = inv {
                InvalidateRect(hwnd, &r, 0);
            }
            0
        }
        WM_LBUTTONUP => {
            let (x, y) = util::xy(lp);
            STATE.with(|s| {
                if let Some(st) = s.borrow_mut().as_mut() {
                    st.cur = POINT { x, y };
                }
            });
            finish(hwnd);
            0
        }
        WM_RBUTTONDOWN => {
            close(hwnd, false);
            0
        }
        WM_KEYDOWN if wp == VK_ESCAPE as usize => {
            close(hwnd, false);
            0
        }
        // Fokus verloren (z. B. Alt+Tab, Sperrbildschirm): abbrechen statt
        // ein eingefrorenes Bild über dem Desktop stehen zu lassen.
        WM_ACTIVATE if (wp & 0xFFFF) as u32 == WA_INACTIVE => {
            PostMessageW(hwnd, WM_CLOSE, 0, 0);
            0
        }
        WM_CANCELMODE | WM_DISPLAYCHANGE => {
            PostMessageW(hwnd, WM_CLOSE, 0, 0);
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_CLOSE => {
            close(hwnd, false);
            0
        }
        WM_NCDESTROY => {
            // Bildschirmfoto (GDI) freigeben – nach dem letzten WM_PAINT.
            let st = STATE.with(|s| s.borrow_mut().take());
            drop(st);
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selection_is_normalized() {
        let r = sel_rect(POINT { x: 50, y: 10 }, POINT { x: 5, y: 40 });
        assert_eq!((r.left, r.top, r.right, r.bottom), (5, 10, 50, 40));
    }

    #[test]
    fn dirty_covers_both_with_padding() {
        let a = RECT { left: 10, top: 10, right: 20, bottom: 20 };
        let b = RECT { left: 15, top: 5, right: 30, bottom: 18 };
        let d = dirty(&a, &b, 3);
        assert_eq!((d.left, d.top, d.right, d.bottom), (7, 2, 33, 23));
    }
}
