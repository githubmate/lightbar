//! Willkommenstext im Shell-Modus: Ohne Explorer gibt es kein Desktop-Bild,
//! der Bildschirm bleibt schwarz – man sieht nicht, dass Lightbar fertig ist.
//! Deshalb ein Fenster ganz unten über dem Hauptbildschirm mit einem Text in
//! der Mitte (Größe nach Bildschirmauflösung).
//!
//! Text aus `%APPDATA%\Lightbar\welcome.txt` (fehlt sie: Vorgabe):
//! - Zeilen mit `#` sind Kommentare.
//! - `seconds = N`: nach N Sekunden ausblenden, 0 = stehen lassen.
//! - Erste Textzeile groß, die übrigen klein. Platzhalter {user}, {date}, {time}.
//! - Keine Textzeile: kein Willkommenstext.
//!
//! Eine geänderte Datei wirkt sofort (Änderungsdatum wird im Sekundentakt
//! geprüft) und zeigt den Text auch nach dem Ausblenden wieder.
//!
//! Unter dem Text liegt der generative Hintergrund (`genbg`); ist er aus,
//! bleibt der Grund schwarz. Das Fenster bleibt dann auch ohne Text stehen.

use std::cell::RefCell;
use std::mem::zeroed;
use std::ptr::{null, null_mut};
use std::time::{Instant, SystemTime};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::SystemInformation::GetLocalTime;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::util::{font_face, log, register_class, w16};

const TIMER_TICK: usize = 1;
const TITLE_COLOR: COLORREF = 0xFFFFFF;
const BODY_COLOR: COLORREF = 0xB4B4B4;

#[derive(Debug, PartialEq)]
pub struct Welcome {
    pub title: String,
    pub body: Vec<String>,
    /// 0 = stehen lassen.
    pub seconds: u32,
}

/// Inhalt von welcome.txt lesen; `None`, wenn keine Textzeile übrig bleibt.
pub fn parse(text: &str) -> Option<Welcome> {
    let mut seconds = 0;
    let mut lines: Vec<String> = Vec::new();
    for line in text.trim_start_matches('\u{feff}').lines() {
        let line = line.trim_end();
        if line.trim_start().starts_with('#') {
            continue;
        }
        if let Some((key, value)) = line.split_once('=') {
            if key.trim().eq_ignore_ascii_case("seconds") {
                match value.trim().parse() {
                    Ok(n) => seconds = n,
                    Err(_) => log(&format!("welcome.txt: ungültige Sekundenzahl \"{}\"", value.trim())),
                }
                continue;
            }
        }
        if lines.is_empty() && line.trim().is_empty() {
            continue;
        }
        lines.push(line.trim().to_string());
    }
    while lines.last().is_some_and(|l| l.is_empty()) {
        lines.pop();
    }
    let mut it = lines.into_iter();
    let title = it.next()?;
    Some(Welcome { title, body: it.collect(), seconds })
}

/// Platzhalter ersetzen.
pub fn expand(s: &str, user: &str, date: &str, time: &str) -> String {
    s.replace("{user}", user).replace("{date}", date).replace("{time}", time)
}

/// Schriftgrößen in Pixeln (groß, klein) für einen Bildschirm. Maßstab ist
/// die Höhe, bei sehr breiten Bildschirmen die Höhe eines 16:9-Bilds gleicher
/// Breite – so wird der Text auf Hochkant- und Ultrabreit-Bildschirmen nicht
/// zu groß.
pub fn font_sizes(w: i32, h: i32) -> (i32, i32) {
    let base = h.min(w * 9 / 16).max(1);
    ((base / 14).max(20), (base / 40).max(12))
}

pub fn template() -> String {
    format!(
        "# Lightbar welcome text, shown on the black background in shell mode.\n\
         # The first text line is large, the other lines are small.\n\
         # Placeholders: {{user}} (user name), {{date}} (date), {{time}} (time).\n\
         # seconds = N hides the text after N seconds; 0 keeps it shown.\n\
         # Delete all text lines to turn the welcome text off.\n\
         # Lines starting with # are ignored. Changes show as soon as you save.\n\
         \n\
         seconds = 0\n\
         \n\
         {}\n\
         {}\n",
        t!("Willkommen, {user}", "Welcome, {user}"),
        t!("Lightbar ist bereit.", "Lightbar is ready."),
    )
}

fn path() -> Option<std::path::PathBuf> {
    crate::util::data_dir().map(|d| d.join("welcome.txt"))
}

fn stamp() -> Option<SystemTime> {
    std::fs::metadata(path()?).and_then(|m| m.modified()).ok()
}

fn load() -> Option<Welcome> {
    match path().map(std::fs::read) {
        Some(Ok(bytes)) => parse(&String::from_utf8_lossy(&bytes)),
        // Fehlt die Datei: Vorgabe (wie die Vorlage, die das Menü anlegt).
        _ => parse(&template()),
    }
}

struct State {
    hwnd: HWND,
    welcome: Option<Welcome>,
    stamp: Option<SystemTime>,
    shown: Instant,
    /// Zuletzt gezeichneter Text (Titel, Rest) – nur bei Änderung neu zeichnen.
    drawn: (String, String),
    /// Wo der Text zuletzt stand: Bei neuer Uhrzeit nur dieser Teil neu.
    text_rect: RECT,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

unsafe fn current_text(w: &Welcome) -> (String, String) {
    let mut st: SYSTEMTIME = zeroed();
    GetLocalTime(&mut st);
    let user = if crate::settings::get().presentation { t!("Benutzer", "User").to_string() } else { std::env::var("USERNAME").unwrap_or_default() };
    let (date, time) = (crate::clockfmt::long_date(&st), crate::clockfmt::time(&st, false));
    (expand(&w.title, &user, &date, &time), w.body.iter().map(|l| expand(l, &user, &date, &time)).collect::<Vec<_>>().join("\r\n"))
}

/// Fenster auf den Hauptbildschirm legen (ganz unten in der Z-Reihenfolge).
unsafe fn place(hwnd: HWND) {
    let (w, h) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
    SetWindowPos(hwnd, HWND_BOTTOM, 0, 0, w, h, SWP_NOACTIVATE);
    InvalidateRect(hwnd, null(), 0);
}

/// Nach dem Beenden von Explorer im Shell-Modus (UI-Thread).
pub unsafe fn show() {
    if STATE.with(|s| s.borrow().is_some()) {
        return;
    }
    let inst = windows_sys::Win32::System::LibraryLoader::GetModuleHandleW(null());
    let class = w16("LightbarWelcome");
    register_class(inst, &class, Some(wndproc), 0);
    let hwnd = CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, class.as_ptr(), null(), WS_POPUP, 0, 0, 0, 0, null_mut(), null_mut(), inst, null());
    if hwnd.is_null() {
        log("Willkommenstext: Fenster konnte nicht angelegt werden");
        return;
    }
    let welcome = load();
    let on = welcome.is_some();
    STATE.with(|s| *s.borrow_mut() = Some(State { hwnd, welcome, stamp: stamp(), shown: Instant::now(), drawn: Default::default(), text_rect: zeroed() }));
    // Neues Bild für diese Sitzung (Anmeldung bzw. Start des Shell-Modus).
    crate::genbg::start(hwnd);
    place(hwnd);
    if on || crate::genbg::active() {
        ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    }
    SetTimer(hwnd, TIMER_TICK, 1000, None);
}

/// Text gerade sichtbar (vorhanden und nicht abgelaufen)?
fn text_on(s: &State) -> bool {
    s.welcome.as_ref().is_some_and(|w| w.seconds == 0 || s.shown.elapsed().as_secs() < w.seconds as u64)
}

/// Nach einer Änderung am Hintergrund (Menü): Sichtbarkeit prüfen, neu zeichnen.
pub unsafe fn refresh() {
    let Some(hwnd) = STATE.with(|s| s.borrow().as_ref().map(|s| s.hwnd)) else { return };
    tick(hwnd);
    InvalidateRect(hwnd, null(), 0);
}

/// Sekundentakt: Datei geändert, Uhrzeit weiter, Zeit zum Ausblenden?
unsafe fn tick(hwnd: HWND) {
    let now = stamp();
    let changed = STATE.with(|s| {
        let mut s = s.borrow_mut();
        let Some(s) = s.as_mut() else { return false };
        if s.stamp == now {
            return false;
        }
        s.stamp = now;
        s.welcome = load();
        s.shown = Instant::now();
        s.drawn = Default::default();
        true
    });
    let (on, redraw, area) = STATE.with(|s| {
        let s = s.borrow();
        let Some(s) = s.as_ref() else { return (false, false, zeroed()) };
        let on = text_on(s);
        let want = if on { s.welcome.as_ref().map(|w| current_text(w)).unwrap_or_default() } else { Default::default() };
        (on, want != s.drawn, s.text_rect)
    });
    let backdrop = crate::genbg::active();
    if !on && !backdrop {
        if IsWindowVisible(hwnd) != 0 {
            ShowWindow(hwnd, SW_HIDE);
        }
        return;
    }
    if changed || IsWindowVisible(hwnd) == 0 {
        place(hwnd);
        ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    } else if redraw {
        // Nur der Textbereich (neue Uhrzeit, Text abgelaufen): Der Hintergrund
        // darunter wird nur in diesem Ausschnitt neu gezeichnet.
        let r = RECT { left: area.left - 8, top: area.top - 8, right: area.right + 8, bottom: area.bottom + 8 };
        InvalidateRect(hwnd, if area.right > area.left { &r } else { null() }, 0);
    }
}

unsafe fn paint(hwnd: HWND) {
    let text = STATE.with(|s| s.borrow().as_ref().filter(|s| text_on(s)).and_then(|s| s.welcome.as_ref().map(|w| current_text(w))));
    // Ruhezone hinter dem Text, solange es einen gibt – auch nach dem
    // Ausblenden, damit ein Neuzeichnen nur des Textbereichs nahtlos passt.
    let calm = STATE.with(|s| s.borrow().as_ref().is_some_and(|s| s.welcome.is_some()));
    let (title_color, body_color) = crate::genbg::text_colors().unwrap_or((TITLE_COLOR, BODY_COLOR));
    let mut rc: RECT = zeroed();
    GetClientRect(hwnd, &mut rc);
    let (w, h) = (rc.right, rc.bottom);
    let (big, small) = font_sizes(w, h);
    // Mittig im Arbeitsbereich (ohne Leiste); das Fenster liegt bei 0,0.
    let mut area: RECT = zeroed();
    if SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut area as *mut RECT as _, 0) == 0 || area.right <= area.left || area.bottom <= area.top {
        area = RECT { left: 0, top: 0, right: w, bottom: h };
    }
    let margin = (area.right - area.left) / 20;
    let (left, right) = (area.left + margin, area.right - margin);
    let title_font = font_face(96, big, FW_LIGHT, "Segoe UI");
    let body_font = font_face(96, small, FW_NORMAL, "Segoe UI");
    // Lage des Texts, beim ersten Band berechnet (der Hintergrund wird in
    // Bändern gezeichnet, der Text in jedem Band darüber).
    let mut layout: Option<(i32, i32, i32, i32)> = None;
    let mut overlay = |dc: HDC| {
        let Some((title, body)) = &text else { return };
        let (top, th, gap, bh) = *layout.get_or_insert_with(|| {
            let measure = |s: &str, font: HFONT| -> i32 {
                if s.is_empty() {
                    return 0;
                }
                let ws = w16(s);
                let mut r = RECT { left, top: 0, right, bottom: 0 };
                let old = SelectObject(dc, font);
                DrawTextW(dc, ws.as_ptr(), -1, &mut r, DT_CENTER | DT_WORDBREAK | DT_NOPREFIX | DT_CALCRECT);
                SelectObject(dc, old);
                r.bottom - r.top
            };
            let th = measure(title, title_font);
            let bh = measure(body, body_font);
            let gap = if bh > 0 { small } else { 0 };
            (area.top + ((area.bottom - area.top) - (th + gap + bh)) / 2, th, gap, bh)
        });
        let flags = DT_CENTER | DT_WORDBREAK;
        crate::util::text(dc, title, &RECT { left, top, right, bottom: top + th }, title_font, title_color, flags);
        if bh > 0 {
            let y = top + th + gap;
            crate::util::text(dc, body, &RECT { left, top: y, right, bottom: y + bh }, body_font, body_color, flags);
        }
    };
    crate::genbg::paint(hwnd, 0, calm, &mut overlay);
    DeleteObject(title_font);
    DeleteObject(body_font);
    let text_rect = layout.map(|(top, th, gap, bh)| RECT { left, top, right, bottom: top + th + gap + bh }).unwrap_or(zeroed());
    let drawn = text.unwrap_or_default();
    STATE.with(|s| {
        if let Some(s) = s.borrow_mut().as_mut() {
            s.drawn = drawn;
            if text_rect.bottom > text_rect.top {
                s.text_rect = text_rect;
            }
        }
    });
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => {
            paint(hwnd);
            0
        }
        WM_ERASEBKGND => 1,
        WM_MOUSEACTIVATE => MA_NOACTIVATE as LRESULT,
        // Immer ganz unten bleiben, wie ein Desktop-Hintergrund.
        WM_WINDOWPOSCHANGING => {
            let pos = &mut *(lp as *mut WINDOWPOS);
            pos.hwndInsertAfter = HWND_BOTTOM;
            pos.flags &= !SWP_NOZORDER;
            0
        }
        WM_TIMER if wp == TIMER_TICK => {
            tick(hwnd);
            0
        }
        WM_DISPLAYCHANGE | WM_SETTINGCHANGE => {
            place(hwnd);
            if msg == WM_DISPLAYCHANGE {
                crate::genbg::on_display_change();
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

/// Menü der Leiste: welcome.txt im Editor öffnen (fehlt sie: Vorlage anlegen).
pub unsafe fn edit() {
    let Some(p) = path() else { return };
    if !p.exists() {
        if let Err(e) = crate::util::write_atomic(&p, template().as_bytes()) {
            log(&format!("Willkommenstext-Datei nicht angelegt: {e}"));
            return;
        }
    }
    crate::util::shell_open("notepad.exe", &format!("\"{}\"", p.display()), SW_SHOWNORMAL);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_title_body_and_seconds() {
        let w = parse("\u{feff}# comment\nseconds = 8\n\n  Hello {user}  \nline 2\n\nline 4\n\n\n").unwrap();
        assert_eq!(w, Welcome { title: "Hello {user}".into(), body: vec!["line 2".into(), "".into(), "line 4".into()], seconds: 8 });
    }

    #[test]
    fn no_text_disables() {
        assert_eq!(parse("# only comments\nseconds = 5\n\n"), None);
        assert_eq!(parse(""), None);
    }

    #[test]
    fn template_parses() {
        let w = parse(&template()).unwrap();
        assert!(w.title.contains("{user}"));
        assert_eq!(w.body.len(), 1);
        assert_eq!(w.seconds, 0);
    }

    #[test]
    fn text_with_equals_is_kept() {
        assert_eq!(parse("1 + 1 = 2").unwrap().title, "1 + 1 = 2");
    }

    #[test]
    fn placeholders() {
        assert_eq!(expand("Hi {user}, {date} {time}", "ann", "Fri", "09:00"), "Hi ann, Fri 09:00");
    }

    #[test]
    fn sizes_follow_resolution() {
        assert_eq!(font_sizes(1920, 1080), (77, 27));
        assert_eq!(font_sizes(3840, 2160), (154, 54));
        // Ultrabreit: nach der Höhe.
        assert_eq!(font_sizes(3440, 1440), (102, 36));
        // Hochkant: nach der Breite.
        assert_eq!(font_sizes(1080, 1920), (43, 15));
    }
}
