//! Aufgabenansicht für den Shell-Modus (Win+Tab, Taskleisten-Knopf): alle
//! Fenster des aktuellen Desktops als Live-Miniaturen (DWM zeichnet, wir
//! kopieren nichts), darunter die Leiste der eigenen virtuellen Desktops
//! (`vdesk`). Dazu eine kurze Einblendung „Desktop 2 von 3“ beim Wechsel.
//!
//! Miniaturen gibt es nur, solange die Ansicht offen ist; beim Schließen
//! werden sie abgemeldet. Kein Timer läuft, solange nichts angezeigt wird.

use std::cell::RefCell;
use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicPtr, Ordering};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::menus::Item as MenuItem;
use crate::util::*;

const WM_MOUSELEAVE: u32 = 0x02A3;
const TIMER_REBUILD: usize = 1;
const TIMER_OSD: usize = 2;

// Logische Maße
const MARGIN: i32 = 40;
const PAD: i32 = 10;
const TITLE_H: i32 = 30;
const ICON: i32 = 24;
const BIG_ICON: i32 = 40;
const MAX_THUMB_W: i32 = 440;
const STRIP_H: i32 = 110;
const DESK_W: i32 = 150;
const DESK_H: i32 = 64;
const DESK_GAP: i32 = 14;
const OSD_W: i32 = 240;
const OSD_H: i32 = 64;

static HWND_VIEW: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static HWND_OSD: AtomicPtr<c_void> = AtomicPtr::new(null_mut());

struct Tile {
    target: HWND,
    thumb: isize,
    /// Eigene Kopie des App-Icons (null = keins); `release_tiles` gibt sie frei.
    icon: HICON,
    title: String,
    cell: RECT,
    thumb_rect: RECT,
    close_rect: RECT,
    placeholder: bool,
}

struct State {
    tiles: Vec<Tile>,
    /// Desktop-Kacheln (Index = Desktop), zuletzt die „Neu“-Kachel.
    desks: Vec<RECT>,
    add: RECT,
    counts: Vec<usize>,
    current: usize,
    selected: usize,
    mouse: (i32, i32),
    tracking: bool,
    dpi: u32,
    font: HFONT,
    big: HFONT,
    icons: HFONT,
    osd_text: String,
    /// Alt+Tab-Umschalter (kompakt, ohne Desktop-Leiste, nicht aktiviert).
    switcher: bool,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

fn with<R>(f: impl FnOnce(&mut State) -> R) -> Option<R> {
    STATE.with(|s| {
        let mut g = s.try_borrow_mut().ok()?;
        g.as_mut().map(f)
    })
}

fn view() -> HWND {
    HWND_VIEW.load(Ordering::Relaxed)
}

pub fn visible() -> bool {
    let h = view();
    unsafe { !h.is_null() && IsWindowVisible(h) != 0 }
}

/// Spalten für `n` Kacheln im Raster `w` × `h`, so dass die Miniaturen (16:10)
/// am größten werden (rein, testbar).
fn best_cols(n: usize, w: i32, h: i32, chrome_h: i32) -> usize {
    let n = n.max(1);
    let mut best = (1, 0.0f32);
    for cols in 1..=n {
        let rows = n.div_ceil(cols);
        let cw = (w / cols as i32) as f32;
        let ch = (h / rows as i32 - chrome_h).max(1) as f32;
        let s = (cw / 16.0).min(ch / 10.0);
        if s > best.1 {
            best = (cols, s);
        }
    }
    best.0
}

unsafe fn window_title(h: HWND) -> String {
    let mut buf = [0u16; 256];
    let n = GetWindowTextW(h, buf.as_mut_ptr(), buf.len() as i32);
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

/// Größe des Icons über der Beschriftung in einem Platzhalter der Höhe `h`:
/// das Icon schrumpft mit der Kachel, die Schrift behält ihre Zeile (rein, testbar).
fn placeholder_icon(h: i32, big: i32, label: i32) -> i32 {
    (h - label).clamp(0, big)
}

/// Kacheln leeren: Miniaturen abmelden, Icon-Kopien freigeben.
unsafe fn release_tiles() {
    let tiles: Vec<Tile> = with(|s| std::mem::take(&mut s.tiles)).unwrap_or_default();
    for t in tiles {
        if t.thumb != 0 {
            DwmUnregisterThumbnail(t.thumb);
        }
        if !t.icon.is_null() {
            DestroyIcon(t.icon);
        }
    }
}

unsafe fn monitor_work() -> (RECT, u32) {
    let bar = crate::bar::hwnd();
    let mut mi: MONITORINFO = zeroed();
    mi.cbSize = size_of::<MONITORINFO>() as u32;
    GetMonitorInfoW(MonitorFromWindow(bar, MONITOR_DEFAULTTOPRIMARY), &mut mi);
    (mi.rcWork, if bar.is_null() { 96 } else { GetDpiForWindow(bar).max(96) })
}

unsafe fn ensure_fonts(s: &mut State, dpi: u32) {
    if s.dpi == dpi && !s.font.is_null() {
        return;
    }
    for f in [s.font, s.big, s.icons] {
        if !f.is_null() {
            DeleteObject(f);
        }
    }
    s.font = make_font(dpi, 12, FW_NORMAL);
    s.big = make_font(dpi, 16, FW_SEMIBOLD);
    s.icons = icon_font(dpi, 10);
    s.dpi = dpi;
}

/// Inhalt neu aufbauen (Fenster, Desktops) und anzeigen.
unsafe fn build() {
    let h = view();
    if h.is_null() {
        return;
    }
    release_tiles();
    let (work, dpi) = monitor_work();
    let switcher = with(|s| s.switcher).unwrap_or(false);
    let (w, hgt) = (work.right - work.left, work.bottom - work.top);
    let windows: Vec<HWND> = crate::vdesk::visible_windows().into_iter().filter(|&t| t != h).collect();
    let pad = px(dpi, PAD);
    let title_h = px(dpi, TITLE_H);
    // Umschalter: kleinere Miniaturen in einem Feld in der Mitte.
    let (margin, strip_h, max_thumb) = if switcher { (px(dpi, 16), 0, px(dpi, 260)) } else { (px(dpi, MARGIN), px(dpi, STRIP_H), px(dpi, MAX_THUMB_W)) };
    let mut gw = if switcher { w * 85 / 100 } else { w } - 2 * margin;
    let mut gh = if switcher { hgt * 70 / 100 - 2 * margin } else { hgt - margin - strip_h };
    let n = windows.len();
    let chrome = title_h + 3 * pad;
    let cols = best_cols(n, gw, gh, chrome) as i32;
    let rows = n.div_ceil(cols.max(1) as usize).max(1) as i32;
    let cell_w = (gw / cols.max(1)).min(max_thumb + 2 * pad);
    let cell_h = (gh / rows).min((cell_w - 2 * pad) * 10 / 16 + chrome);
    if switcher {
        // Feld genau so groß wie das Raster.
        gw = cols.min(n.max(1) as i32) * cell_w;
        gh = rows * cell_h;
    }
    let max_tw = cell_w - 2 * pad;
    let max_th = (cell_h - chrome).max(px(dpi, 24));
    // Raster mittig, letzte Reihe ebenfalls mittig.
    let y0 = margin + (gh - rows * cell_h).max(0) / 2;
    let close = px(dpi, 26);
    let mut tiles = Vec::with_capacity(n);
    for (k, &target) in windows.iter().enumerate() {
        let (r, c) = (k as i32 / cols, k as i32 % cols);
        let in_row = if r == rows - 1 { n as i32 - r * cols } else { cols };
        let x0 = margin + (gw - in_row * cell_w) / 2 + c * cell_w;
        let top = y0 + r * cell_h;
        let mut thumb: isize = 0;
        let registered = DwmRegisterThumbnail(h, target, &mut thumb) == 0;
        let mut src: SIZE = zeroed();
        if registered {
            DwmQueryThumbnailSourceSize(thumb, &mut src);
        }
        let stub = IsIconic(target) != 0 && src.cy < 40;
        let placeholder = !registered || src.cx <= 0 || src.cy <= 0 || stub;
        let (tw, th) = if placeholder {
            (max_tw, max_th * 2 / 3)
        } else {
            let scale = (max_tw as f32 / src.cx as f32).min(max_th as f32 / src.cy as f32).min(1.0);
            ((src.cx as f32 * scale) as i32, (src.cy as f32 * scale) as i32)
        };
        let ttop = top + pad + title_h + pad;
        let tx = x0 + (cell_w - tw) / 2;
        let ty = ttop + (max_th - th) / 2;
        tiles.push(Tile {
            target,
            thumb: if registered { thumb } else { 0 },
            // Kopie: die Leiste ersetzt ihre Icons, während die Ansicht offen ist.
            icon: CopyIcon(crate::bar::app_icon(target)),
            title: window_title(target),
            cell: RECT { left: x0 + pad / 2, top, right: x0 + cell_w - pad / 2, bottom: top + cell_h - pad / 2 },
            thumb_rect: RECT { left: tx, top: ty, right: tx + tw, bottom: ty + th },
            close_rect: RECT { left: x0 + cell_w - pad - close, top: top + pad, right: x0 + cell_w - pad, bottom: top + pad + title_h },
            placeholder,
        });
        if registered && placeholder {
            DwmUnregisterThumbnail(thumb);
            if let Some(t) = tiles.last_mut() {
                t.thumb = 0;
            }
        }
    }
    // Desktop-Leiste unten, mittig (nicht im Umschalter).
    let counts = if switcher { Vec::new() } else { crate::vdesk::windows_per_desktop() };
    let current = crate::vdesk::current();
    let (dw, dh, gap) = (px(dpi, DESK_W), px(dpi, DESK_H), px(dpi, DESK_GAP));
    let can_add = !switcher && counts.len() < crate::vdesk::MAX;
    let total = counts.len() as i32 + can_add as i32;
    let sx = (w - (total * dw + (total - 1) * gap)) / 2;
    let sy = hgt - strip_h + (strip_h - dh) / 2;
    let desks: Vec<RECT> = (0..counts.len() as i32).map(|i| RECT { left: sx + i * (dw + gap), top: sy, right: sx + i * (dw + gap) + dw, bottom: sy + dh }).collect();
    let add = if can_add {
        let x = sx + counts.len() as i32 * (dw + gap);
        RECT { left: x, top: sy, right: x + dw, bottom: sy + dh }
    } else {
        zeroed()
    };
    with(|s| {
        ensure_fonts(s, dpi);
        s.selected = s.selected.min(tiles.len().saturating_sub(1));
        s.tiles = tiles;
        s.desks = desks;
        s.add = add;
        s.counts = counts;
        s.current = current;
    });
    if switcher {
        let (pw, ph) = (gw + 2 * margin, gh + 2 * margin);
        let x = work.left + (w - pw) / 2;
        let y = work.top + (hgt - ph) / 2;
        SetWindowPos(h, HWND_TOPMOST, x, y, pw, ph, SWP_SHOWWINDOW | SWP_NOACTIVATE);
    } else {
        SetWindowPos(h, HWND_TOPMOST, work.left, work.top, w, hgt, SWP_SHOWWINDOW);
    }
    with(|s| {
        for t in &s.tiles {
            if t.thumb == 0 {
                continue;
            }
            let props = DWM_THUMBNAIL_PROPERTIES {
                dwFlags: DWM_TNP_RECTDESTINATION | DWM_TNP_VISIBLE | DWM_TNP_OPACITY | DWM_TNP_SOURCECLIENTAREAONLY,
                rcDestination: t.thumb_rect,
                rcSource: zeroed(),
                opacity: 255,
                fVisible: 1,
                fSourceClientAreaOnly: 0,
            };
            DwmUpdateThumbnailProperties(t.thumb, &props);
        }
    });
    InvalidateRect(h, null(), 0);
}

/// Win+Tab bzw. Knopf: öffnen oder schließen.
pub unsafe fn toggle() {
    if visible() {
        hide();
        return;
    }
    with(|s| {
        s.selected = 0;
        s.switcher = false;
    });
    build();
    let h = view();
    if !h.is_null() {
        force_foreground(h);
        SetFocus(h);
    }
}

pub unsafe fn hide() {
    let h = view();
    if h.is_null() {
        return;
    }
    KillTimer(h, TIMER_REBUILD);
    release_tiles();
    with(|s| s.switcher = false);
    if IsWindowVisible(h) != 0 {
        ShowWindow(h, SW_HIDE);
    }
}

/// Alt+Tab (Shell-Modus, vom Tastaturhook): 0 = weiter, 1 = zurück,
/// 2 = Alt losgelassen (gewähltes Fenster aktivieren), 3 = Esc (abbrechen).
/// Reihenfolge wie bei Windows: zuletzt benutzte Fenster zuerst; beim
/// ersten Druck ist das vorige Fenster gewählt.
pub unsafe fn alt_tab(cmd: usize) {
    match cmd {
        0 | 1 if !visible() => {
            with(|s| {
                s.switcher = true;
                s.selected = 0;
            });
            build();
            let n = with(|s| s.tiles.len()).unwrap_or(0);
            if n == 0 {
                hide();
                return;
            }
            with(|s| s.selected = if cmd == 0 { 1 % n } else { n - 1 });
            InvalidateRect(view(), null(), 0);
        }
        0 | 1 => {
            with(|s| {
                let n = s.tiles.len().max(1);
                s.selected = if cmd == 0 { (s.selected + 1) % n } else { (s.selected + n - 1) % n };
            });
            InvalidateRect(view(), null(), 0);
        }
        2 => {
            if visible() && with(|s| s.switcher).unwrap_or(false) {
                let i = with(|s| s.selected).unwrap_or(0);
                activate(i);
            }
        }
        _ => {
            if with(|s| s.switcher).unwrap_or(false) {
                hide();
            }
        }
    }
}

/// Nach einem Desktop-Wechsel: offene Ansicht neu aufbauen, sonst kurz
/// „Desktop n von m“ einblenden.
pub unsafe fn osd(current: usize, count: usize) {
    if visible() {
        // Ein- und Ausblenden laufen asynchron: kurz warten, dann neu aufbauen.
        SetTimer(view(), TIMER_REBUILD, 150, None);
        return;
    }
    show_osd(tf!("Desktop {} von {}", "Desktop {} of {}", current + 1, count), false);
}

/// Kurzer Hinweis unten über der Leiste (Lautstärke), wie Windows' OSD.
pub unsafe fn osd_text(text: String) {
    show_osd(text, true);
}

unsafe fn show_osd(text: String, bottom: bool) {
    let o = HWND_OSD.load(Ordering::Relaxed);
    if o.is_null() {
        return;
    }
    let (work, dpi) = monitor_work();
    // Breite nach dem Text (längere Hinweise wie „Ausschnitt gespeichert …“
    // wurden sonst an beiden Seiten abgeschnitten), höchstens Arbeitsbereich.
    let tw = with(|s| {
        ensure_fonts(s, dpi);
        s.osd_text = text;
        let dc = GetDC(o);
        if dc.is_null() {
            return 0;
        }
        let tw = text_width(dc, &s.osd_text, s.big);
        ReleaseDC(o, dc);
        tw
    })
    .unwrap_or(0);
    let max_w = (work.right - work.left - px(dpi, 16)).max(px(dpi, OSD_W));
    let w = osd_width(px(dpi, OSD_W), tw, px(dpi, 32), max_w);
    let h = px(dpi, OSD_H);
    let x = work.left + (work.right - work.left - w) / 2;
    let y = if bottom { work.bottom - h - px(dpi, 24) } else { work.top + (work.bottom - work.top - h) / 2 };
    SetWindowPos(o, HWND_TOPMOST, x, y, w, h, SWP_NOACTIVATE | SWP_SHOWWINDOW);
    InvalidateRect(o, null(), 0);
    SetTimer(o, TIMER_OSD, if bottom { 1500 } else { 900 }, None);
}

unsafe fn paint(hwnd: HWND) {
    paint_buffered(hwnd, |dc, w, h| {
        with(|s| {
            let d = s.dpi;
            fill(dc, &RECT { left: 0, top: 0, right: w, bottom: h }, pal().gray(24));
            if s.tiles.is_empty() {
                let r = RECT { left: 0, top: 0, right: w, bottom: h - px(d, STRIP_H) };
                text(dc, t!("Keine Fenster auf diesem Desktop", "No windows on this desktop"), &r, s.big, pal().subtext, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
            }
            for (i, t) in s.tiles.iter().enumerate() {
                let hover = inside(&t.cell, s.mouse.0, s.mouse.1);
                if hover || i == s.selected {
                    round(dc, &t.cell, pal().gray(48), px(d, 8));
                }
                if i == s.selected {
                    outline(dc, &t.cell, accent(), px(d, 8));
                }
                let pad = px(d, PAD);
                let is = px(d, ICON);
                let mut left = t.cell.left + pad;
                if !t.icon.is_null() {
                    let y = (t.close_rect.top + t.close_rect.bottom - is) / 2;
                    DrawIconEx(dc, left, y, t.icon, is, is, 0, null_mut(), DI_NORMAL);
                    left += is + px(d, 8);
                }
                let row = RECT { left, top: t.close_rect.top, right: t.close_rect.left - px(d, 4), bottom: t.close_rect.bottom };
                text(dc, &t.title, &row, s.font, pal().text, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);
                if hover {
                    let hot = inside(&t.close_rect, s.mouse.0, s.mouse.1);
                    if hot {
                        round(dc, &t.close_rect, CLOSE_RED, px(d, 4));
                    }
                    text(dc, "\u{E8BB}", &t.close_rect, s.icons, if hot { WHITE } else { pal().text }, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
                }
                if t.placeholder {
                    round(dc, &t.thumb_rect, pal().gray(40), px(d, 6));
                    // Kein Live-Bild: großes App-Icon über der Beschriftung.
                    let r = t.thumb_rect;
                    let label = px(d, 22);
                    let big = if t.icon.is_null() { 0 } else { placeholder_icon(r.bottom - r.top, px(d, BIG_ICON), label) };
                    let top = r.top + (r.bottom - r.top - big - label) / 2;
                    if big > 0 {
                        DrawIconEx(dc, (r.left + r.right - big) / 2, top, t.icon, big, big, 0, null_mut(), DI_NORMAL);
                    }
                    let line = RECT { top: top + big, bottom: top + big + label, ..r };
                    text(dc, t!("Minimiert", "Minimized"), &line, s.font, pal().dim, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
                }
            }
            for (i, r) in s.desks.iter().enumerate() {
                let hover = inside(r, s.mouse.0, s.mouse.1);
                round(dc, r, if hover { pal().gray(56) } else { pal().gray(40) }, px(d, 8));
                if i == s.current {
                    outline(dc, r, accent(), px(d, 8));
                }
                let top = RECT { bottom: r.top + (r.bottom - r.top) * 3 / 5, ..*r };
                let bottom = RECT { top: top.bottom - px(d, 4), ..*r };
                text(dc, &tf!("Desktop {}", "Desktop {}", i + 1), &top, s.font, pal().text, DT_CENTER | DT_BOTTOM | DT_SINGLELINE);
                let n = s.counts.get(i).copied().unwrap_or(0);
                text(dc, &tf!("{} Fenster", "{} windows", n), &bottom, s.font, pal().dim, DT_CENTER | DT_TOP | DT_SINGLELINE);
            }
            if s.add.right > s.add.left {
                let hover = inside(&s.add, s.mouse.0, s.mouse.1);
                round(dc, &s.add, if hover { pal().gray(56) } else { pal().gray(32) }, px(d, 8));
                outline(dc, &s.add, pal().gray(70), px(d, 8));
                text(dc, &format!("+  {}", t!("Neuer Desktop", "New desktop")), &s.add, s.font, pal().text, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
            }
        });
    });
}

unsafe fn paint_osd(hwnd: HWND) {
    paint_buffered(hwnd, |dc, w, h| {
        with(|s| {
            fill(dc, &RECT { left: 0, top: 0, right: w, bottom: h }, pal().gray(44));
            text(dc, &s.osd_text, &RECT { left: 0, top: 0, right: w, bottom: h }, s.big, pal().text, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
        });
    });
}

enum Spot {
    Tile(usize, bool),
    Desk(usize),
    Add,
    None,
}

fn spot(x: i32, y: i32) -> Spot {
    with(|s| {
        if let Some(i) = s.tiles.iter().position(|t| inside(&t.cell, x, y)) {
            return Spot::Tile(i, inside(&s.tiles[i].close_rect, x, y));
        }
        if let Some(i) = s.desks.iter().position(|r| inside(r, x, y)) {
            return Spot::Desk(i);
        }
        if inside(&s.add, x, y) {
            return Spot::Add;
        }
        Spot::None
    })
    .unwrap_or(Spot::None)
}

fn target(i: usize) -> Option<HWND> {
    with(|s| s.tiles.get(i).map(|t| t.target)).flatten()
}

unsafe fn activate(i: usize) {
    let Some(t) = target(i) else { return };
    hide();
    if IsIconic(t) != 0 {
        crate::util::restore_window(t);
    }
    force_foreground(t);
}

unsafe fn close_window(hwnd: HWND, i: usize) {
    if let Some(t) = target(i) {
        PostMessageW(t, WM_CLOSE, 0, 0);
        // Das Fenster braucht einen Moment; dann neu aufbauen.
        SetTimer(hwnd, TIMER_REBUILD, 300, None);
    }
}

unsafe fn tile_menu(hwnd: HWND, i: usize) {
    let Some(t) = target(i) else { return };
    let (count, current) = (crate::vdesk::count(), crate::vdesk::current());
    let labels: Vec<String> = (0..count).map(|d| tf!("Desktop {}", "Desktop {}", d + 1)).collect();
    let subs: Vec<MenuItem> = labels.iter().enumerate().filter(|(d, _)| *d != current).map(|(d, l)| MenuItem::Cmd(100 + d, l)).collect();
    let mut items = Vec::new();
    if !subs.is_empty() {
        items.push(MenuItem::Sub(t!("Verschieben nach", "Move to"), subs));
        items.push(MenuItem::Sep);
    }
    items.push(MenuItem::Cmd(1, t!("Schließen", "Close")));
    match crate::menus::popup(hwnd, &items) {
        1 => close_window(hwnd, i),
        c if c >= 100 => {
            crate::vdesk::move_window(t, c - 100);
            SetTimer(hwnd, TIMER_REBUILD, 100, None);
        }
        _ => {}
    }
}

unsafe fn desk_menu(hwnd: HWND, d: usize) {
    if crate::vdesk::count() <= 1 {
        return;
    }
    let items = [MenuItem::Cmd(1, t!("Desktop schließen", "Close desktop"))];
    if crate::menus::popup(hwnd, &items) == 1 {
        crate::vdesk::switch_to(d);
        crate::vdesk::close_current();
    }
}

unsafe fn move_selection(hwnd: HWND, key: u16) {
    with(|s| {
        let n = s.tiles.len();
        if n == 0 {
            return;
        }
        // Spalten aus den Kachelpositionen der ersten Reihe.
        let cols = s.tiles.iter().take_while(|t| t.cell.top == s.tiles[0].cell.top).count().max(1);
        let i = s.selected;
        s.selected = match key {
            VK_LEFT => i.saturating_sub(1),
            VK_RIGHT | VK_TAB => (i + 1) % n,
            VK_UP => i.saturating_sub(cols),
            VK_DOWN => (i + cols).min(n - 1),
            _ => i,
        };
    });
    InvalidateRect(hwnd, null(), 0);
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => {
            paint(hwnd);
            0
        }
        WM_ERASEBKGND => 1,
        // Der Umschalter bleibt inaktiv (die Tasten kommen über den Hook).
        WM_MOUSEACTIVATE if with(|s| s.switcher).unwrap_or(false) => MA_NOACTIVATE as LRESULT,
        WM_ACTIVATE => {
            // Klick daneben oder anderes Fenster aktiv: schließen (nicht für
            // unsere eigenen Kontextmenüs, die die Aktivierung nicht ändern).
            if wp & 0xFFFF == WA_INACTIVE as usize && !crate::menus::menu_open() {
                hide();
            }
            0
        }
        WM_TIMER => {
            if wp == TIMER_REBUILD {
                KillTimer(hwnd, TIMER_REBUILD);
                if visible() {
                    build();
                }
            }
            0
        }
        WM_KEYDOWN => {
            let key = wp as u16;
            match key {
                VK_ESCAPE => hide(),
                VK_RETURN | VK_SPACE => {
                    let i = with(|s| s.selected).unwrap_or(0);
                    activate(i);
                }
                VK_DELETE => {
                    let i = with(|s| s.selected).unwrap_or(0);
                    close_window(hwnd, i);
                }
                _ => move_selection(hwnd, key),
            }
            0
        }
        WM_MOUSEMOVE => {
            let p = xy(lp);
            let start = with(|s| {
                s.mouse = p;
                !std::mem::replace(&mut s.tracking, true)
            })
            .unwrap_or(false);
            if start {
                let mut tme = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
                TrackMouseEvent(&mut tme);
            }
            InvalidateRect(hwnd, null(), 0);
            0
        }
        WM_MOUSELEAVE => {
            with(|s| {
                s.mouse = (-1, -1);
                s.tracking = false;
            });
            InvalidateRect(hwnd, null(), 0);
            0
        }
        WM_LBUTTONUP => {
            let (x, y) = xy(lp);
            match spot(x, y) {
                Spot::Tile(i, true) => close_window(hwnd, i),
                Spot::Tile(i, false) => activate(i),
                Spot::Desk(d) => crate::vdesk::switch_to(d),
                Spot::Add => crate::vdesk::create(),
                // Klick ins Leere schließt wie bei Windows.
                Spot::None => hide(),
            }
            // Beim Wechsel hat Windows evtl. ein Fenster des neuen Desktops
            // aktiviert – die Ansicht bleibt trotzdem vorne.
            if visible() {
                force_foreground(hwnd);
            }
            0
        }
        WM_MBUTTONUP => {
            let (x, y) = xy(lp);
            if let Spot::Tile(i, _) = spot(x, y) {
                close_window(hwnd, i);
            }
            0
        }
        WM_RBUTTONUP => {
            let (x, y) = xy(lp);
            match spot(x, y) {
                Spot::Tile(i, _) => tile_menu(hwnd, i),
                Spot::Desk(d) => desk_menu(hwnd, d),
                _ => {}
            }
            0
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

unsafe extern "system" fn osd_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => {
            paint_osd(hwnd);
            0
        }
        WM_ERASEBKGND => 1,
        WM_MOUSEACTIVATE => MA_NOACTIVATE as LRESULT,
        WM_TIMER if wp == TIMER_OSD => {
            KillTimer(hwnd, TIMER_OSD);
            ShowWindow(hwnd, SW_HIDE);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

/// Breite des Hinweises: mindestens `min`, sonst Text plus Rand, höchstens `max`.
fn osd_width(min: i32, text: i32, pad: i32, max: i32) -> i32 {
    (text + pad).clamp(min, max.max(min))
}

/// Nur im Shell-Modus angelegt (sonst bedient Explorer Win+Tab).
pub unsafe fn create(inst: HINSTANCE) {
    let class = w16("LightbarTaskView");
    register_class(inst, &class, Some(wndproc), 0);
    let h = CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_TOPMOST, class.as_ptr(), null(), WS_POPUP, 0, 0, 0, 0, null_mut(), null_mut(), inst, null());
    let osd_class = w16("LightbarDesktopOsd");
    register_class(inst, &osd_class, Some(osd_proc), 0);
    let o = CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE, osd_class.as_ptr(), null(), WS_POPUP, 0, 0, 0, 0, null_mut(), null_mut(), inst, null());
    if h.is_null() || o.is_null() {
        log("Aufgabenansicht: Fenster konnten nicht angelegt werden");
    }
    if !o.is_null() {
        let round_pref: u32 = 2;
        DwmSetWindowAttribute(o, 33, &round_pref as *const _ as _, 4);
    }
    STATE.with(|s| {
        *s.borrow_mut() = Some(State {
            tiles: Vec::new(),
            desks: Vec::new(),
            add: zeroed(),
            counts: Vec::new(),
            current: 0,
            selected: 0,
            mouse: (-1, -1),
            tracking: false,
            dpi: 0,
            font: null_mut(),
            big: null_mut(),
            icons: null_mut(),
            osd_text: String::new(),
            switcher: false,
        })
    });
    HWND_VIEW.store(h, Ordering::Relaxed);
    HWND_OSD.store(o, Ordering::Relaxed);
}

#[cfg(test)]
mod tests {
    #[test]
    fn osd_grows_with_text_within_limits() {
        assert_eq!(super::osd_width(240, 100, 32, 1000), 240);
        assert_eq!(super::osd_width(240, 400, 32, 1000), 432);
        assert_eq!(super::osd_width(240, 2000, 32, 1000), 1000);
        assert_eq!(super::osd_width(240, 2000, 32, 100), 240);
    }

    use super::*;

    #[test]
    fn placeholder_icon_leaves_room_for_the_label() {
        assert_eq!(placeholder_icon(100, 40, 22), 40);
        assert_eq!(placeholder_icon(50, 40, 22), 28);
        assert_eq!(placeholder_icon(16, 40, 22), 0);
    }

    #[test]
    fn columns_fit_the_screen() {
        assert_eq!(best_cols(1, 1800, 900, 50), 1);
        // Zwei Fenster auf breitem Schirm: nebeneinander.
        assert_eq!(best_cols(2, 1800, 900, 50), 2);
        // Sechs Fenster: drei Spalten, zwei Reihen.
        assert_eq!(best_cols(6, 1800, 900, 50), 3);
        assert_eq!(best_cols(0, 1800, 900, 50), 1);
    }
}
