//! Vollbildmodus und Fensterrahmen fremder App-Fenster.
//!
//! - **Vollbild für ein Fenster** (Win+Shift+F, anpassbar): Titelleiste und
//!   Rahmen weg, das Fenster bedeckt seinen ganzen Bildschirm (die Leiste
//!   blendet sich dann wie bei jedem Vollbild aus). Nochmal gedrückt: zurück.
//! - **Vollbildmodus** (Leistenmenü → Fenster): alle App-Fenster ohne
//!   Titelleiste und Rahmen, sie füllen den Arbeitsbereich (die Leiste bleibt).
//! - **Ecken, Rahmen- und Titelleistenfarbe** über DWM-Attribute (Windows 11).
//!
//! Speicher: Lightbar merkt sich nichts selbst. Den ursprünglichen Stil und die
//! Lage eines Fensters legt es als Fenster-Eigenschaft (SetPropW) am Fenster
//! selbst ab – drei Zahlen, die mit dem Fenster verschwinden. Damit überlebt der
//! Zustand auch einen Neustart von Lightbar (Absturz, Wächter): Fenster lassen
//! sich danach trotzdem wiederherstellen. Die Eigenschaften nutzen zwei feste
//! globale Atome (einmal angelegt), damit pro Fenster nichts hinzukommt.
//! Die Rahmenfarben kosten gar keinen Zustand: DWM hält sie am Fenster.
//! Kein Takt, kein Hook: angewendet wird nur beim Aktivieren eines Fensters
//! (Shell-Hook, ohnehin da) und bei Änderung einer Einstellung.

use std::ptr::null_mut;
use std::sync::atomic::{AtomicU16, AtomicU64, Ordering};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST};
use windows_sys::Win32::System::DataExchange::GlobalAddAtomW;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::settings::{FrameColor, WindowCorners};
use crate::util::w16;

// Zwei Zahlen (32 Bit) passen in eine Eigenschaft nur mit 64-Bit-Zeigern –
// Lightbar gibt es nur für ARM64 und x64.
const _: () = assert!(std::mem::size_of::<isize>() == 8);

/// Atome der Eigenschaften: Stil, linke obere und rechte untere Ecke.
static ATOMS: [AtomicU16; 3] = [AtomicU16::new(0), AtomicU16::new(0), AtomicU16::new(0)];
const PROP_NAMES: [&str; 3] = ["Lightbar.Fullscreen.Style", "Lightbar.Fullscreen.TopLeft", "Lightbar.Fullscreen.BottomRight"];

/// Bits über dem Stil (Bit 0–31) in der Stil-Eigenschaft.
const WAS_MAXIMIZED: isize = 1 << 32;
/// Ganzer Bildschirm (Kürzel) statt Arbeitsbereich (Vollbildmodus).
const WHOLE_MONITOR: isize = 1 << 33;

/// Atom als Eigenschaftsname (MAKEINTATOM). `None`, wenn Windows keins anlegt.
fn atom(i: usize) -> Option<windows_sys::core::PCWSTR> {
    let mut a = ATOMS[i].load(Ordering::Relaxed);
    if a == 0 {
        a = unsafe { GlobalAddAtomW(w16(PROP_NAMES[i]).as_ptr()) };
        if a == 0 {
            crate::util::log("Vollbild: globales Atom nicht angelegt");
            return None;
        }
        ATOMS[i].store(a, Ordering::Relaxed);
    }
    Some(a as usize as windows_sys::core::PCWSTR)
}

unsafe fn get_prop(h: HWND, i: usize) -> isize {
    atom(i).map_or(0, |a| GetPropW(h, a) as isize)
}

/// Gespeicherter Zustand eines Fensters im Vollbild (`None` = normal).
unsafe fn saved(h: HWND) -> Option<isize> {
    let v = get_prop(h, 0);
    (v != 0).then_some(v)
}

/// Von uns auf den ganzen Bildschirm gesetzt (Kürzel)?
pub unsafe fn fills_monitor(h: HWND) -> bool {
    saved(h).is_some_and(|s| s & WHOLE_MONITOR != 0)
}

/// Von uns rahmenlos in den Arbeitsbereich gesetzt (Vollbildmodus)?
pub unsafe fn fills_work_area(h: HWND) -> bool {
    saved(h).is_some_and(|s| s & WHOLE_MONITOR == 0)
}

fn pack(a: i32, b: i32) -> isize {
    ((a as u32 as u64) | ((b as u32 as u64) << 32)) as isize
}

fn unpack(v: isize) -> (i32, i32) {
    let v = v as u64;
    (v as u32 as i32, (v >> 32) as u32 as i32)
}

/// Stil ohne Titelleiste und Größenrahmen (rein, testbar).
pub fn stripped(style: u32) -> u32 {
    style & !(WS_CAPTION | WS_THICKFRAME)
}

/// Ziel für Vollbild: eigenes App-Fenster (sichtbar, ohne Besitzer, keine
/// Werkzeugleiste, nicht von Lightbar) mit Titelleiste. UWP-Rahmenfenster
/// zeichnen ihre Titelleiste selbst und vertragen keinen Stilwechsel.
unsafe fn candidate(h: HWND, need_resizable: bool) -> bool {
    if h.is_null() || IsWindowVisible(h) == 0 || IsIconic(h) != 0 || !GetWindow(h, GW_OWNER).is_null() || hung(h) {
        return false;
    }
    let ex = GetWindowLongW(h, GWL_EXSTYLE) as u32;
    if ex & (WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE) != 0 {
        return false;
    }
    let style = GetWindowLongW(h, GWL_STYLE) as u32;
    if style & WS_CAPTION != WS_CAPTION || style & WS_CHILD != 0 || (need_resizable && style & WS_THICKFRAME == 0) {
        return false;
    }
    let mut pid = 0u32;
    GetWindowThreadProcessId(h, &mut pid);
    if pid == windows_sys::Win32::System::Threading::GetCurrentProcessId() {
        return false;
    }
    let mut class = [0u16; 32];
    let n = GetClassNameW(h, class.as_mut_ptr(), class.len() as i32).max(0) as usize;
    let class = String::from_utf16_lossy(&class[..n]);
    !matches!(class.as_str(), "ApplicationFrameWindow" | "Windows.UI.Core.CoreWindow" | "Progman" | "WorkerW" | "ConsoleWindowClass" | "#32770")
}

/// Hängt die App? Stil und Lage zu ändern schickt ihr Nachrichten und
/// würde warten – dann lieber nichts tun.
unsafe fn hung(h: HWND) -> bool {
    IsHungAppWindow(h) != 0
}

/// Bildschirm oder Arbeitsbereich unter dem Fenster.
unsafe fn target_rect(h: HWND, whole: bool) -> RECT {
    let mut mi: MONITORINFO = std::mem::zeroed();
    mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
    GetMonitorInfoW(MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST), &mut mi);
    if whole {
        mi.rcMonitor
    } else {
        mi.rcWork
    }
}

unsafe fn place(h: HWND, r: RECT) {
    SetWindowPos(h, null_mut(), r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_FRAMECHANGED);
}

/// Fenster ins Vollbild: Zustand am Fenster ablegen, Rahmen weg, Fläche füllen.
unsafe fn enter(h: HWND, whole: bool) -> bool {
    let (Some(a0), Some(a1), Some(a2)) = (atom(0), atom(1), atom(2)) else { return false };
    let maximized = IsZoomed(h) != 0;
    if maximized {
        // Erst die normale Lage, damit sie beim Zurückholen stimmt.
        ShowWindow(h, SW_SHOWNOACTIVATE);
    }
    let style = GetWindowLongW(h, GWL_STYLE) as u32;
    let mut r: RECT = std::mem::zeroed();
    if GetWindowRect(h, &mut r) == 0 {
        return false;
    }
    let state = style as isize | if maximized { WAS_MAXIMIZED } else { 0 } | if whole { WHOLE_MONITOR } else { 0 };
    if SetPropW(h, a0, state as HANDLE) == 0 || SetPropW(h, a1, pack(r.left, r.top) as HANDLE) == 0 || SetPropW(h, a2, pack(r.right, r.bottom) as HANDLE) == 0 {
        // Fremdes Fenster lehnt ab (z. B. höhere Integritätsstufe): nichts ändern.
        forget(h);
        return false;
    }
    if SetWindowLongW(h, GWL_STYLE, stripped(style) as i32) == 0 {
        forget(h);
        return false;
    }
    place(h, target_rect(h, whole));
    true
}

unsafe fn forget(h: HWND) {
    for i in 0..3 {
        if let Some(a) = atom(i) {
            RemovePropW(h, a);
        }
    }
}

/// Fenster aus dem Vollbild zurück: Stil, Lage und ggf. Maximieren.
unsafe fn leave(h: HWND) {
    let Some(state) = saved(h) else { return };
    if hung(h) {
        // Zustand bleibt am Fenster; ein späterer Versuch holt es zurück.
        return;
    }
    let (left, top) = unpack(get_prop(h, 1));
    let (right, bottom) = unpack(get_prop(h, 2));
    forget(h);
    let old = state as u32;
    // Nur Titelleiste und Rahmen zurück; was die App seither selbst geändert
    // hat (z. B. WS_VISIBLE, Min/Max-Knöpfe), bleibt.
    let now = GetWindowLongW(h, GWL_STYLE) as u32;
    SetWindowLongW(h, GWL_STYLE, (now | (old & (WS_CAPTION | WS_THICKFRAME))) as i32);
    if right > left && bottom > top {
        place(h, RECT { left, top, right, bottom });
    } else {
        SetWindowPos(h, null_mut(), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED);
    }
    if state & WAS_MAXIMIZED != 0 {
        ShowWindow(h, SW_MAXIMIZE);
    }
}

/// Kürzel: aktives Fenster ins Vollbild (ganzer Bildschirm) und zurück. Im
/// Vollbildmodus wechselt es zwischen Arbeitsbereich und ganzem Bildschirm.
pub unsafe fn toggle_foreground() {
    let h = GetForegroundWindow();
    if h.is_null() {
        return;
    }
    if hung(h) {
        return;
    }
    match saved(h) {
        Some(state) if crate::settings::get().fullscreen_all => {
            let whole = state & WHOLE_MONITOR == 0;
            if let Some(a) = atom(0) {
                SetPropW(h, a, (if whole { state | WHOLE_MONITOR } else { state & !WHOLE_MONITOR }) as HANDLE);
            }
            place(h, target_rect(h, whole));
        }
        Some(_) => leave(h),
        None if candidate(h, false) && !enter(h, true) => crate::util::log("Vollbild: Fenster lässt sich nicht ändern"),
        None => {}
    }
}

/// Alle Fenster dieser Sitzung aufzählen (Aufrufer filtert).
unsafe fn top_windows() -> Vec<HWND> {
    unsafe extern "system" fn each(h: HWND, lp: LPARAM) -> BOOL {
        (*(lp as *mut Vec<HWND>)).push(h);
        1
    }
    let mut v: Vec<HWND> = Vec::new();
    EnumWindows(Some(each), &mut v as *mut Vec<HWND> as LPARAM);
    v
}

/// Ein Fenster wurde aktiv: Vollbildmodus und Rahmen darauf anwenden. Kostet
/// bei Standardeinstellungen nur das Lesen der Einstellungen.
pub unsafe fn on_activated(h: HWND) {
    if h.is_null() {
        return;
    }
    let s = crate::settings::get();
    if s.fullscreen_all && saved(h).is_none() && candidate(h, true) {
        enter(h, false);
    }
    if frames_custom(&s) {
        apply_frame(h, &s);
    }
}

/// Vollbildmodus an oder aus (Menü): alle passenden Fenster sofort.
pub unsafe fn set_fullscreen_all(on: bool) {
    crate::settings::update(|s| s.fullscreen_all = on);
    crate::util::log(&format!("Vollbildmodus: {}", if on { "an" } else { "aus" }));
    for h in top_windows() {
        match saved(h) {
            // Per Kürzel ins Vollbild gesetzte Fenster bleiben, wie sie sind.
            Some(state) if !on && state & WHOLE_MONITOR == 0 => leave(h),
            None if on && candidate(h, true) => {
                enter(h, false);
            }
            _ => {}
        }
    }
}

/// Bildschirm, Arbeitsbereich oder Leiste geändert: Vollbild-Fenster neu einpassen.
pub unsafe fn refit_all() {
    for h in top_windows() {
        if let Some(state) = saved(h) {
            if IsWindowVisible(h) != 0 && IsIconic(h) == 0 && !hung(h) {
                place(h, target_rect(h, state & WHOLE_MONITOR != 0));
            }
        }
    }
}

/// Lightbar endet: alle Fenster zurück (Rahmenfarben zurück auf Standard).
pub unsafe fn restore_all() {
    let s = crate::settings::get();
    let frames = frames_custom(&s);
    let defaults = crate::settings::Settings { window_corners: WindowCorners::Default, window_border: FrameColor::Default, title_bar: FrameColor::Default, ..s };
    for h in top_windows() {
        if saved(h).is_some() {
            leave(h);
        }
        if frames && is_framed(h) {
            apply_frame(h, &defaults);
        }
    }
}

// --------------------------------------------------------- Fensterrahmen

const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
const DWMWA_BORDER_COLOR: u32 = 34;
const DWMWA_CAPTION_COLOR: u32 = 35;
const DWMWA_TEXT_COLOR: u32 = 36;
const COLOR_DEFAULT: u32 = 0xFFFF_FFFF;
const COLOR_NONE: u32 = 0xFFFF_FFFE;
const DARK_CAPTION: u32 = 0x0020_2020;
const WHITE: u32 = 0x00FF_FFFF;

fn frames_custom(s: &crate::settings::Settings) -> bool {
    s.window_corners != WindowCorners::Default || s.window_border != FrameColor::Default || s.title_bar != FrameColor::Default
}

/// Akzentfarben (Rahmen, Titelleiste), mit denen zuletzt alle Fenster gefärbt wurden.
static APPLIED_ACCENT: AtomicU64 = AtomicU64::new(u64::MAX);

fn accent_pair() -> u64 {
    let (line, title) = crate::theme::frame_accents();
    (line as u64) << 32 | title as u64
}

/// DWM-Werte (Ecken, Rahmen, Titelleiste, Titeltext) zu den Einstellungen (rein, testbar).
/// `line` ist die Akzentfarbe des dünnen Rahmens, `accent` die der Titelleiste.
pub fn frame_values(corners: WindowCorners, border: FrameColor, title: FrameColor, line: u32, accent: u32) -> [u32; 4] {
    let corner = match corners {
        WindowCorners::Default => 0,
        WindowCorners::Square => 1,
        WindowCorners::Round => 2,
        WindowCorners::SmallRound => 3,
    };
    let border = match border {
        FrameColor::Accent => line,
        FrameColor::None => COLOR_NONE,
        _ => COLOR_DEFAULT,
    };
    // Text schwarz oder weiß, je nach Helligkeit der Titelleiste.
    let text_on = |c: u32| {
        let (r, g, b) = (c & 0xFF, (c >> 8) & 0xFF, (c >> 16) & 0xFF);
        if r * 299 + g * 587 + b * 114 > 128_000 { 0 } else { WHITE }
    };
    let (caption, text) = match title {
        FrameColor::Accent => (accent, text_on(accent)),
        FrameColor::Dark => (DARK_CAPTION, WHITE),
        _ => (COLOR_DEFAULT, COLOR_DEFAULT),
    };
    [corner, border, caption, text]
}

/// Fenster mit DWM-Rahmen, das zur Taskleiste gehört.
unsafe fn is_framed(h: HWND) -> bool {
    if IsWindowVisible(h) == 0 || !GetWindow(h, GW_OWNER).is_null() || GetWindowLongW(h, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW != 0 {
        return false;
    }
    let mut pid = 0u32;
    GetWindowThreadProcessId(h, &mut pid);
    pid != windows_sys::Win32::System::Threading::GetCurrentProcessId() && GetWindowLongW(h, GWL_STYLE) as u32 & WS_CAPTION == WS_CAPTION
}

unsafe fn apply_frame(h: HWND, s: &crate::settings::Settings) {
    if !is_framed(h) || hung(h) {
        return;
    }
    let (line, title) = crate::theme::frame_accents();
    let v = frame_values(s.window_corners, s.window_border, s.title_bar, line, title);
    // Vor Windows 11 kennt DWM die Attribute nicht und lehnt ab – harmlos.
    for (attr, val) in [DWMWA_WINDOW_CORNER_PREFERENCE, DWMWA_BORDER_COLOR, DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR].into_iter().zip(v) {
        DwmSetWindowAttribute(h, attr, &val as *const u32 as *const _, 4);
    }
}

/// Ecken, Rahmen oder Titelleiste geändert (Menü): auf alle Fenster anwenden.
pub unsafe fn frames_changed() {
    let s = crate::settings::get();
    APPLIED_ACCENT.store(accent_pair(), Ordering::Relaxed);
    for h in top_windows() {
        apply_frame(h, &s);
    }
}

/// Windows meldet geänderte Farben oder Design: offene Fenster neu färben, aber
/// nur wenn ein Rahmen die Akzentfarbe nutzt und sie wirklich anders ist
/// (die Meldung kommt oft und mehrfach).
pub unsafe fn accent_changed() {
    let s = crate::settings::get();
    let used = s.window_border == FrameColor::Accent || s.title_bar == FrameColor::Accent;
    if used && APPLIED_ACCENT.load(Ordering::Relaxed) != accent_pair() {
        frames_changed();
    }
}

/// Beim Start: Rahmen der offenen Fenster, Vollbildmodus (Fenster, die schon
/// im Vollbild sind – z. B. nach einem Neustart von Lightbar –, bleiben so).
pub unsafe fn startup() {
    let s = crate::settings::get();
    if !s.fullscreen_all && !frames_custom(&s) {
        return;
    }
    APPLIED_ACCENT.store(accent_pair(), Ordering::Relaxed);
    for h in top_windows() {
        if s.fullscreen_all && saved(h).is_none() && candidate(h, true) {
            enter(h, false);
        }
        if frames_custom(&s) {
            apply_frame(h, &s);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pack_round_trips_negative_coordinates() {
        for (a, b) in [(0, 0), (-1920, 1080), (i32::MIN, i32::MAX), (-7, -7)] {
            assert_eq!(unpack(pack(a, b)), (a, b));
        }
    }

    #[test]
    fn state_bits_stay_above_the_style() {
        let style = WS_OVERLAPPEDWINDOW | WS_VISIBLE;
        let state = style as isize | WAS_MAXIMIZED | WHOLE_MONITOR;
        assert_eq!(state as u32, style);
        assert!(state & WAS_MAXIMIZED != 0 && state & WHOLE_MONITOR != 0);
    }

    #[test]
    fn stripping_removes_only_caption_and_frame() {
        let s = stripped(WS_OVERLAPPEDWINDOW | WS_VISIBLE);
        assert_eq!(s & (WS_CAPTION | WS_THICKFRAME), 0);
        assert_eq!(s & (WS_VISIBLE | WS_SYSMENU | WS_MINIMIZEBOX | WS_MAXIMIZEBOX), WS_VISIBLE | WS_SYSMENU | WS_MINIMIZEBOX | WS_MAXIMIZEBOX);
    }

    #[test]
    fn frame_values_follow_the_settings() {
        let accent = 0x00ED_B976; // hellblau (BGR)
        let line = 0x00D4_7800; // gewählte Farbe, kräftiger
        assert_eq!(frame_values(WindowCorners::Default, FrameColor::Default, FrameColor::Default, line, accent), [0, COLOR_DEFAULT, COLOR_DEFAULT, COLOR_DEFAULT]);
        assert_eq!(frame_values(WindowCorners::Square, FrameColor::None, FrameColor::Dark, line, accent), [1, COLOR_NONE, DARK_CAPTION, WHITE]);
        // Helle Akzentfarbe: schwarzer Text; dunkle: weißer.
        assert_eq!(frame_values(WindowCorners::Round, FrameColor::Accent, FrameColor::Accent, line, accent), [2, line, accent, 0]);
        assert_eq!(frame_values(WindowCorners::SmallRound, FrameColor::Default, FrameColor::Accent, line, 0x0040_2000)[2..], [0x0040_2000, WHITE]);
    }
}
