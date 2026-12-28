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
/// Snip (Win+Shift+S im Shell-Modus): in der Zwischenablage und als PNG gespeichert.
pub const DONE_SNIP_SAVED: usize = 4;
/// Snip nur in der Zwischenablage (Speichern scheiterte).
pub const DONE_SNIP_COPIED: usize = 5;
/// Snip weder kopiert noch gespeichert.
pub const DONE_SNIP_FAILED: usize = 6;

/// Kleinste sinnvolle Auswahl (Pixel); kleiner = Klick, nichts erkennen.
const MIN_SEL: i32 = 4;
/// Obergrenze für den an OCR gereichten Ausschnitt, falls Windows keine nennt.
const FALLBACK_MAX_DIM: u32 = 2600;

/// Läuft gerade ein Auswahlfenster oder eine Erkennung? Dann ignorieren wir
/// weitere Tastendrücke (höchstens ein Puffer gleichzeitig).
static BUSY: AtomicBool = AtomicBool::new(false);
static CLASS_DONE: AtomicBool = AtomicBool::new(false);
/// Ordner des letzten gespeicherten Snips, für den Hinweis (relativ zum
/// Benutzerprofil, z. B. „OneDrive\Pictures\Screenshots“ bei umgeleiteten Bildern).
static SNIP_FOLDER: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());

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

/// Was mit der Auswahl geschieht.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Mode {
    /// Text Extractor: OCR, Text in die Zwischenablage.
    Text,
    /// Bildschirmausschnitt (Ersatz für das Snipping-Tool-Overlay, das ohne
    /// Explorer nicht startet): Bild in die Zwischenablage und als PNG.
    Snip,
}

struct State {
    mode: Mode,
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
    begin(Mode::Text);
}

/// Win+Shift+S im Shell-Modus (UI-Thread der Leiste). Das Overlay des
/// Snipping Tools (ScreenClippingHost) wird über den Aktivierungsdienst in
/// Explorer gestartet; ohne Explorer blinkt das Tool bei „Neu“ nur kurz.
pub unsafe fn start_snip() {
    begin(Mode::Snip);
}

/// Win+Druck im Shell-Modus: alle Bildschirme ohne Auswahl in die
/// Zwischenablage und als PNG.
pub unsafe fn full_screenshot() {
    if BUSY.swap(true, Ordering::AcqRel) {
        return;
    }
    let px = Capture::take().and_then(|c| c.pixels(&RECT { left: 0, top: 0, right: c.w, bottom: c.h }, u32::MAX));
    match px {
        Some((buf, w, h)) => save_snip(buf, w, h),
        None => BUSY.store(false, Ordering::Release),
    }
}

unsafe fn begin(mode: Mode) {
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
    STATE.with(|s| *s.borrow_mut() = Some(State { mode, cap, anchor: None, cur: POINT { x: 0, y: 0 } }));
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
    if STATE.with(|s| s.borrow().as_ref().map(|st| st.mode)) == Some(Mode::Snip) {
        finish_snip(hwnd);
        return;
    }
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

/// Snip: Ausschnitt in voller Größe in die Zwischenablage (UI-Thread, nur
/// Kopieren), PNG-Speichern auf einem kurzlebigen Thread.
unsafe fn finish_snip(hwnd: HWND) {
    let px = STATE.with(|s| {
        let s = s.borrow();
        let st = s.as_ref()?;
        let a = st.anchor?;
        let r = sel_rect(a, st.cur);
        if r.right - r.left < MIN_SEL || r.bottom - r.top < MIN_SEL {
            return None;
        }
        st.cap.pixels(&r, u32::MAX)
    });
    let Some((buf, w, h)) = px else {
        close(hwnd, false);
        return;
    };
    close(hwnd, true);
    save_snip(buf, w, h);
}

/// Bild kopieren und speichern; gibt `BUSY` am Ende frei.
unsafe fn save_snip(buf: Vec<u8>, w: i32, h: i32) {
    let copied = set_clipboard_dib(&buf, w, h);
    let (chosen, editor) = {
        let s = crate::settings::get();
        (s.snip_folder, s.snip_editor)
    };
    let spawned = std::thread::Builder::new().name("snip".into()).stack_size(256 * 1024).spawn(move || {
        let _com = util::ComGuard::mta();
        let saved = match screenshot_path(&chosen) {
            Some(path) => match save_png(&path, &buf, w, h) {
                Ok(()) => {
                    util::log(&format!("Snip: {}x{} gespeichert: {}", w, h, path.display()));
                    open_in_editor(editor, &path);
                    if let (Some(dir), Ok(mut f)) = (path.parent(), SNIP_FOLDER.lock()) {
                        *f = display_folder(dir, std::env::var_os("USERPROFILE").as_deref().map(std::path::Path::new));
                    }
                    true
                }
                Err(e) => {
                    util::log(&format!("Snip: PNG nicht gespeichert (0x{:08X})", e.code().0));
                    false
                }
            },
            None => {
                util::log("Snip: Ordner Bildschirmfotos nicht gefunden");
                false
            }
        };
        drop(buf);
        let code = match (copied, saved) {
            (_, true) => DONE_SNIP_SAVED,
            (true, false) => DONE_SNIP_COPIED,
            (false, false) => DONE_SNIP_FAILED,
        };
        unsafe { PostMessageW(crate::bar::hwnd(), crate::bar::WM_BAR_TEXTEXT, code, 0) };
        BUSY.store(false, Ordering::Release);
    });
    if let Err(e) = spawned {
        util::log(&format!("Snip: Thread nicht gestartet: {e}"));
        BUSY.store(false, Ordering::Release);
        done(if copied { DONE_SNIP_COPIED } else { DONE_SNIP_FAILED }, 0);
    }
}

/// BGRA (oben beginnend) als CF_DIB in unten beginnender Zeilenfolge.
fn dib_bytes(buf: &[u8], w: i32, h: i32) -> Vec<u8> {
    let stride = w as usize * 4;
    let mut hdr: BITMAPINFOHEADER = unsafe { zeroed() };
    hdr.biSize = size_of::<BITMAPINFOHEADER>() as u32;
    hdr.biWidth = w;
    hdr.biHeight = h; // unten beginnend: liest jedes Programm
    hdr.biPlanes = 1;
    hdr.biBitCount = 32;
    hdr.biCompression = BI_RGB;
    hdr.biSizeImage = (stride * h as usize) as u32;
    let mut out = Vec::with_capacity(size_of::<BITMAPINFOHEADER>() + buf.len());
    // SAFETY: BITMAPINFOHEADER ist ein POD-Struct ohne Füllbytes.
    out.extend_from_slice(unsafe { std::slice::from_raw_parts(&hdr as *const _ as *const u8, size_of::<BITMAPINFOHEADER>()) });
    for row in buf.chunks_exact(stride).rev() {
        out.extend_from_slice(row);
    }
    out
}

unsafe fn set_clipboard_dib(buf: &[u8], w: i32, h: i32) -> bool {
    use windows_sys::Win32::System::DataExchange::*;
    use windows_sys::Win32::System::Memory::*;
    const CF_DIB: u32 = 8;
    let bytes = dib_bytes(buf, w, h);
    let mem = GlobalAlloc(GMEM_MOVEABLE, bytes.len());
    if mem.is_null() {
        util::log("Snip: kein Speicher für die Zwischenablage");
        return false;
    }
    let p = GlobalLock(mem) as *mut u8;
    if p.is_null() {
        GlobalFree(mem);
        return false;
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
    GlobalUnlock(mem);
    drop(bytes);
    if OpenClipboard(crate::bar::hwnd()) == 0 {
        util::log(&format!("Snip: Zwischenablage belegt ({})", GetLastError()));
        GlobalFree(mem);
        return false;
    }
    EmptyClipboard();
    // Gehört danach der Zwischenablage; nur bei Fehler selbst freigeben.
    let ok = !SetClipboardData(CF_DIB, mem as HANDLE).is_null();
    if !ok {
        GlobalFree(mem);
    }
    CloseClipboard();
    ok
}

/// Ordner für den Hinweis: relativ zum Benutzerprofil, sonst voll.
fn display_folder(dir: &std::path::Path, profile: Option<&std::path::Path>) -> String {
    profile.and_then(|p| dir.strip_prefix(p).ok()).filter(|r| !r.as_os_str().is_empty()).unwrap_or(dir).display().to_string()
}

/// Dateiname wie bei Windows: „Screenshot 2026-12-19 135401.png“.
fn screenshot_name(y: u16, mo: u16, d: u16, h: u16, mi: u16, s: u16, n: u32) -> String {
    let base = format!("Screenshot {y:04}-{mo:02}-{d:02} {h:02}{mi:02}{s:02}");
    if n <= 1 {
        format!("{base}.png")
    } else {
        format!("{base} ({n}).png")
    }
}

/// Neuer Pfad im gewählten Ordner (`chosen`, aus den Einstellungen) oder,
/// wenn keiner gewählt ist oder er sich nicht anlegen lässt, in
/// „Bilder\Bildschirmfotos“ (bekannter Ordner, wird bei Bedarf angelegt).
unsafe fn screenshot_path(chosen: &str) -> Option<std::path::PathBuf> {
    use windows::Win32::UI::Shell::{FOLDERID_Pictures, FOLDERID_Screenshots, SHGetKnownFolderPath, KF_FLAG_CREATE};
    let folder = |id| -> Option<std::path::PathBuf> {
        let p = SHGetKnownFolderPath(id, KF_FLAG_CREATE, None).ok()?;
        let s = p.to_string().ok();
        windows::Win32::System::Com::CoTaskMemFree(Some(p.0 as _));
        s.map(std::path::PathBuf::from)
    };
    let custom = (!chosen.is_empty()).then(|| std::path::PathBuf::from(chosen)).filter(|d| {
        let ok = std::fs::create_dir_all(d).is_ok() && d.is_dir();
        if !ok {
            util::log(&format!("Snip: gewählter Ordner nicht nutzbar, nehme Bildschirmfotos: {}", d.display()));
        }
        ok
    });
    let dir = custom.or_else(|| folder(&FOLDERID_Screenshots)).or_else(|| folder(&FOLDERID_Pictures))?;
    let mut t: windows_sys::Win32::Foundation::SYSTEMTIME = zeroed();
    windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut t);
    (1..100u32)
        .map(|n| dir.join(screenshot_name(t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond, n)))
        .find(|p| !p.exists())
}

/// Gespeicherten Snip zum Bearbeiten öffnen (Markieren, Zeichnen …).
/// Ohne Explorer geht das nur über den Ausführungsalias der App mit dem Pfad
/// als Argument (Protokoll- und Dateityp-Aktivierung laufen über Explorer).
/// Snipping Tool, sonst Paint; das Bild liegt schon gespeichert und in der
/// Zwischenablage, ein Fehlschlag kostet also nichts.
fn open_in_editor(editor: crate::settings::SnipEditor, path: &std::path::Path) {
    use crate::settings::SnipEditor;
    const SNIPPING_TOOL: &str = "Microsoft.ScreenSketch_8wekyb3d8bbwe!App";
    const PAINT: &str = "Microsoft.Paint_8wekyb3d8bbwe!App";
    let file = path.to_string_lossy();
    let paint = || crate::apps::open_file_with(PAINT, &file) || unsafe { util::shell_exec("open", "mspaint.exe", &quote_arg(&file)) };
    let ok = match editor {
        SnipEditor::None => return,
        SnipEditor::SnippingTool => crate::apps::open_file_with(SNIPPING_TOOL, &file) || paint(),
        SnipEditor::Paint => paint(),
    };
    util::log(&format!("Snip: zum Bearbeiten öffnen ({}): {ok}", editor.key()));
}

/// Pfad als ein Befehlszeilenargument (Pfade enthalten kein `"`).
pub(crate) fn quote_arg(s: &str) -> String {
    format!("\"{}\"", s.trim_matches('"'))
}

/// Ordner, in dem Snips jetzt landen (für das Menü; ohne ihn anzulegen).
pub fn snip_folder_label() -> String {
    let chosen = crate::settings::get().snip_folder;
    let profile = std::env::var_os("USERPROFILE");
    let profile = profile.as_deref().map(std::path::Path::new);
    if !chosen.is_empty() {
        return display_folder(std::path::Path::new(&chosen), profile);
    }
    match util::known_folder(&windows::Win32::UI::Shell::FOLDERID_Screenshots) {
        Some(s) => display_folder(std::path::Path::new(&s), profile),
        None => t!("Bilder\\Bildschirmfotos", "Pictures\\Screenshots").to_string(),
    }
}

/// Bar-Menü „Snips → Speicherordner wählen …“: Ordnerauswahl von Windows
/// (läuft in Lightbar selbst, braucht kein Explorer). Abbrechen ändert nichts.
pub unsafe fn choose_snip_folder(owner: HWND) {
    use windows::Win32::System::Com::*;
    use windows::Win32::UI::Shell::*;
    let _com = util::ComGuard::sta();
    let res = (|| -> windows::core::Result<Option<String>> {
        let dlg: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
        dlg.SetOptions(dlg.GetOptions()? | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST)?;
        let title = w16(t!("Ordner für Snips wählen", "Choose a folder for snips"));
        dlg.SetTitle(windows::core::PCWSTR(title.as_ptr()))?;
        // Abbrechen kommt als Fehler (ERROR_CANCELLED) zurück.
        if dlg.Show(windows::Win32::Foundation::HWND(owner as _)).is_err() {
            return Ok(None);
        }
        let item = dlg.GetResult()?;
        let p = item.GetDisplayName(SIGDN_FILESYSPATH)?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as _));
        Ok(s)
    })();
    match res {
        Ok(Some(dir)) => {
            util::log(&format!("Snip: Speicherordner gewählt: {dir}"));
            crate::settings::update(|s| s.snip_folder = dir);
        }
        Ok(None) => {}
        Err(e) => util::log(&format!("Snip: Ordnerauswahl fehlgeschlagen (0x{:08X})", e.code().0)),
    }
}

/// BGRA-Puffer als PNG (Windows Imaging Component, Teil von Windows).
fn save_png(path: &std::path::Path, buf: &[u8], w: i32, h: i32) -> windows::core::Result<()> {
    use windows::core::PCWSTR;
    use windows::Win32::Graphics::Imaging::*;
    use windows::Win32::System::Com::*;
    unsafe {
        let f: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let bmp = f.CreateBitmapFromMemory(w as u32, h as u32, &GUID_WICPixelFormat32bppBGR, w as u32 * 4, buf)?;
        let stream = f.CreateStream()?;
        let wp = w16(&path.to_string_lossy());
        stream.InitializeFromFilename(PCWSTR(wp.as_ptr()), windows::Win32::Foundation::GENERIC_WRITE.0)?;
        let enc = f.CreateEncoder(&GUID_ContainerFormatPng, std::ptr::null())?;
        enc.Initialize(&stream, WICBitmapEncoderNoCache)?;
        let mut frame = None;
        enc.CreateNewFrame(&mut frame, std::ptr::null_mut())?;
        let frame = frame.ok_or_else(windows::core::Error::empty)?;
        frame.Initialize(None)?;
        frame.WriteSource(&bmp, std::ptr::null())?;
        frame.Commit()?;
        enc.Commit()?;
        Ok(())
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
        DONE_SNIP_SAVED => {
            let folder = SNIP_FOLDER.lock().map(|f| f.clone()).unwrap_or_default();
            tf!("Ausschnitt kopiert, gespeichert in {}", "Snip copied, saved in {}", folder)
        }
        DONE_SNIP_COPIED => t!("Ausschnitt kopiert (nicht gespeichert)", "Snip copied (not saved)").to_string(),
        DONE_SNIP_FAILED => t!("Ausschnitt fehlgeschlagen", "Snip failed").to_string(),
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
    fn dib_is_bottom_up_with_header() {
        // 1x2: obere Zeile rot, untere blau (BGRA).
        let buf = [0, 0, 255, 255, 255, 0, 0, 255];
        let d = dib_bytes(&buf, 1, 2);
        let hs = size_of::<BITMAPINFOHEADER>();
        assert_eq!(d.len(), hs + 8);
        assert_eq!(&d[hs..hs + 4], &[255, 0, 0, 255]); // erst die untere Zeile
        assert_eq!(&d[hs + 4..], &[0, 0, 255, 255]);
        assert_eq!(i32::from_le_bytes(d[8..12].try_into().unwrap()), 2);
    }

    #[test]
    fn folder_is_shown_relative_to_profile() {
        use std::path::Path;
        let p = Some(Path::new(r"C:\Users\a"));
        assert_eq!(display_folder(Path::new(r"C:\Users\a\OneDrive\Pictures\Screenshots"), p), r"OneDrive\Pictures\Screenshots");
        assert_eq!(display_folder(Path::new(r"D:\Shots"), p), r"D:\Shots");
        assert_eq!(display_folder(Path::new(r"D:\Shots"), None), r"D:\Shots");
    }

    #[test]
    fn file_argument_is_quoted_once() {
        assert_eq!(quote_arg(r"C:\A B\x.png"), r#""C:\A B\x.png""#);
        assert_eq!(quote_arg(r#""C:\x.png""#), r#""C:\x.png""#);
    }

    #[test]
    fn screenshot_names_match_windows() {
        assert_eq!(screenshot_name(2026, 12, 9, 7, 5, 3, 1), "Screenshot 2026-12-09 070503.png");
        assert_eq!(screenshot_name(2026, 12, 9, 7, 5, 3, 2), "Screenshot 2026-12-09 070503 (2).png");
    }

    #[test]
    fn dirty_covers_both_with_padding() {
        let a = RECT { left: 10, top: 10, right: 20, bottom: 20 };
        let b = RECT { left: 15, top: 5, right: 30, bottom: 18 };
        let d = dirty(&a, &b, 3);
        assert_eq!((d.left, d.top, d.right, d.bottom), (7, 2, 33, 23));
    }
}
