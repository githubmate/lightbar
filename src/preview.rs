//! Fenster-Vorschau beim Überfahren eines Taskleisten-Buttons: je Fenster der
//! App eine Live-Miniatur über die DWM-Thumbnail-API (die Grafikkarte
//! zeichnet, wir kopieren nichts), dazu Icon, Titel und Schließen-Knopf.
//!
//! Klick auf eine Miniatur aktiviert das Fenster, Mittelklick oder X schließt es.
//! Die Vorschau bleibt dabei offen: Sobald ein Fenster wirklich weg ist, meldet
//! die Leiste das (`sync`) und die übrigen Kacheln rücken nach.
//!
//! Das Fenster unter der Maus wird auch auf dem Bildschirm hervorgehoben
//! (`spotlight.rs`).

use std::cell::RefCell;
use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicPtr, Ordering};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::util::*;

const TIMER_HIDE: usize = 1;
const TIMER_SPOT: usize = 2;
/// Verweildauer bis zum ersten Hervorheben, damit beim Durchqueren nichts blitzt.
const SPOT_MS: u32 = 120;
const WM_MOUSELEAVE: u32 = 0x02A3;

// Logische Maße
const MAX_W: i32 = 240;
const MAX_H: i32 = 150;
const MIN_W: i32 = 160;
const PAD: i32 = 8;
const TITLE_H: i32 = 28;

static HWND_PREVIEW: AtomicPtr<c_void> = AtomicPtr::new(null_mut());

struct Item {
    target: HWND,
    thumb: isize,
    title: String,
    /// Gesamte Kachel, Miniatur und X-Knopf (Client-Koordinaten).
    cell: RECT,
    thumb_rect: RECT,
    close_rect: RECT,
    /// Keine Live-Miniatur (minimiert/leer): großes Icon zeichnen.
    placeholder: bool,
}

struct State {
    items: Vec<Item>,
    icon: HICON,
    dpi: u32,
    font: HFONT,
    icons: HFONT,
    mouse: (i32, i32),
    tracking: bool,
    /// Fenster der Kachel, auf der eine Maustaste gedrückt wurde. Kacheln können
    /// bis zum Loslassen nachrücken – dann darf es nicht das nächste treffen.
    pressed: HWND,
    /// Fenster der Kachel unter der Maus (hervorgehoben oder gleich so weit).
    spot: HWND,
    /// Leiste, zu der die Vorschau gehört.
    bar: HWND,
    /// Raster und Platz der offenen Vorschau, zum Nachrücken in `sync`.
    cols: i32,
    cell: (i32, i32),
    pos: (i32, i32),
    anchor: RECT,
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

fn hwnd() -> HWND {
    HWND_PREVIEW.load(Ordering::Relaxed)
}

pub fn visible() -> bool {
    let h = hwnd();
    unsafe { !h.is_null() && IsWindowVisible(h) != 0 }
}

/// Vorschau für die Fenster `targets` neben `anchor` (Button der Leiste `bar`, Bildschirmkoordinaten).
pub unsafe fn show(targets: &[HWND], icon: HICON, anchor: RECT, bar: HWND, dpi: u32) {
    let h = hwnd();
    let targets: Vec<HWND> = targets.iter().copied().filter(|&t| IsWindow(t) != 0).collect();
    if h.is_null() || targets.is_empty() {
        return;
    }
    KillTimer(h, TIMER_HIDE);
    let same = with(|s| s.items.iter().map(|i| i.target).eq(targets.iter().copied())).unwrap_or(false);
    if visible() && same {
        return;
    }
    spot_off();
    release_thumbs();

    // Viele Fenster: erst kleinere Miniaturen, dann mehrere Reihen – und notfalls
    // noch kleiner, damit nichts über den Bildschirmrand ragt.
    let pad = px(dpi, PAD);
    let title_h = px(dpi, TITLE_H);
    // Platz neben der Leiste auf ihrem Bildschirm (auch Zweitleisten, jede Kante).
    let (room_w, room_h) = crate::display::room_near(anchor, px(dpi, 8));
    let n = targets.len() as i32;
    let min_w = px(dpi, 80);
    let cols = n.min(((room_w - px(dpi, 16)) / (min_w + 2 * pad)).max(1));
    let rows = (n + cols - 1) / cols;
    let fit = ((room_w - px(dpi, 16)) / cols - 2 * pad).max(min_w);
    let mut max_w = px(dpi, MAX_W).min(fit);
    let mut max_h = px(dpi, MAX_H) * max_w / px(dpi, MAX_W);
    let chrome = pad + title_h + pad / 2 + pad;
    let fit_h = ((room_h - px(dpi, 16)) / rows - chrome).max(px(dpi, 24));
    if max_h > fit_h {
        max_w = (max_w * fit_h / max_h).max(px(dpi, 32));
        max_h = fit_h;
    }
    let cell_w = max_w.max(px(dpi, MIN_W).min(fit)) + 2 * pad;
    let close = px(dpi, 28);

    let mut items = Vec::with_capacity(targets.len());
    let mut thumb_h_max = 0;
    for (k, &target) in targets.iter().enumerate() {
        let mut thumb: isize = 0;
        let registered = DwmRegisterThumbnail(h, target, &mut thumb) == 0;
        let mut src: SIZE = zeroed();
        if registered {
            DwmQueryThumbnailSourceSize(thumb, &mut src);
        }
        // Minimierte Fenster: DWM hält ein verkleinertes Standbild bereit (z. B.
        // 200 × 93 bei einem 1872 × 872-Fenster, gleiches Seitenverhältnis) – das
        // zeigt auch Windows. Nur wenn gar kein Bild da ist (Größe 0, verborgene
        // Fenster) oder nur eine flache Titelleiste, kommt das App-Symbol.
        let stub = IsIconic(target) != 0 && src.cy < 40;
        let placeholder = !registered || src.cx <= 0 || src.cy <= 0 || stub;
        let (tw, th) = if placeholder {
            (max_w, max_h * 2 / 3)
        } else {
            let scale = (max_w as f32 / src.cx as f32).min(max_h as f32 / src.cy as f32);
            ((src.cx as f32 * scale) as i32, (src.cy as f32 * scale) as i32)
        };
        thumb_h_max = thumb_h_max.max(th);
        let x0 = (k as i32 % cols) * cell_w;
        let top = pad + title_h + pad / 2;
        items.push(Item {
            target,
            thumb: if registered { thumb } else { 0 },
            title: window_title(target),
            cell: RECT { left: x0, top: 0, right: x0 + cell_w, bottom: 0 },
            thumb_rect: RECT { left: x0 + (cell_w - tw) / 2, top, right: x0 + (cell_w - tw) / 2 + tw, bottom: top + th },
            close_rect: RECT { left: x0 + cell_w - pad - close, top: pad, right: x0 + cell_w - pad, bottom: pad + title_h },
            placeholder,
        });
    }
    // Reihen gleich hoch; Miniaturen in ihrer Reihe unten bündig.
    let row_h = pad + title_h + pad / 2 + thumb_h_max + pad;
    for (k, item) in items.iter_mut().enumerate() {
        let y0 = (k as i32 / cols) * row_h;
        item.cell.top = y0;
        item.cell.bottom = y0 + row_h;
        let off = y0 + thumb_h_max - (item.thumb_rect.bottom - item.thumb_rect.top);
        item.thumb_rect.top += off;
        item.thumb_rect.bottom += off;
        item.close_rect.top += y0;
        item.close_rect.bottom += y0;
    }
    let w = cell_w * cols;
    let hgt = row_h * rows;
    let (x, y) = crate::display::place_near(anchor, w, hgt, px(dpi, 8), crate::display::Along::Center);

    with(|s| {
        if s.dpi != dpi {
            DeleteObject(s.font);
            DeleteObject(s.icons);
            s.font = make_font(dpi, 12, FW_NORMAL);
            s.icons = icon_font(dpi, 10);
            s.dpi = dpi;
        }
        // Eigene Kopie: Das Gruppen-Icon der Leiste kann beim nächsten Einlesen
        // (refresh) zerstört werden, während die Vorschau noch offen ist.
        let copy = if icon.is_null() { null_mut() } else { CopyIcon(icon) };
        let old = std::mem::replace(&mut s.icon, copy);
        if !old.is_null() {
            DestroyIcon(old);
        }
        s.items = items;
        s.pressed = null_mut();
        s.bar = bar;
        s.cols = cols;
        s.cell = (cell_w, row_h);
        s.pos = (x, y);
        s.anchor = anchor;
    });

    // Beim Wechsel zwischen Buttons nur verschieben, sonst einblenden.
    if visible() {
        SetWindowPos(h, HWND_TOPMOST, x, y, w, hgt, SWP_NOACTIVATE | SWP_SHOWWINDOW);
    } else {
        crate::anim::pop_in(h, x, y, w, hgt, crate::display::pop_offset(px(dpi, 12)));
    }

    place_thumbs();
    InvalidateRect(h, null(), 0);
}

/// Live-Miniaturen an ihre Plätze (`thumb_rect`) setzen.
unsafe fn place_thumbs() {
    with(|s| {
        for item in &s.items {
            if item.thumb == 0 {
                continue;
            }
            let props = DWM_THUMBNAIL_PROPERTIES {
                dwFlags: DWM_TNP_RECTDESTINATION | DWM_TNP_VISIBLE | DWM_TNP_OPACITY | DWM_TNP_SOURCECLIENTAREAONLY,
                rcDestination: item.thumb_rect,
                rcSource: zeroed(),
                opacity: 255,
                fVisible: (!item.placeholder) as BOOL,
                fSourceClientAreaOnly: 0,
            };
            DwmUpdateThumbnailProperties(item.thumb, &props);
        }
    });
}

/// Spalten und Zeilen für `n` Kacheln bei höchstens `cols` Spalten.
fn grid(n: i32, cols: i32) -> (i32, i32) {
    let cols = n.min(cols).max(1);
    (cols, (n + cols - 1) / cols)
}

/// Um wie viele Kacheln (Spalten, Zeilen) die Vorschau nach dem Schrumpfen auf
/// `new` rücken muss, damit unter der Maus (Client-Koordinaten) weiter eine
/// Kachel liegt: 0, solange ihr Platz im neuen Raster noch da ist.
fn shift(mouse: (i32, i32), cell: (i32, i32), new: (i32, i32)) -> (i32, i32) {
    let (c, r) = (mouse.0 / cell.0.max(1), mouse.1 / cell.1.max(1));
    ((c - new.0 + 1).max(0), (r - new.1 + 1).max(0))
}

/// Die Fensterliste der Leiste hat sich geändert: Kacheln geschlossener Fenster
/// entfernen, die übrigen nachrücken lassen; nach dem letzten Fenster schließen.
/// Kachelgröße und Platz unter der Maus bleiben, so lassen sich mehrere Fenster
/// nacheinander schließen, ohne die Maus zu bewegen.
pub unsafe fn sync(open: &[HWND]) {
    if !visible() {
        return;
    }
    let h = hwnd();
    let mut cursor: POINT = zeroed();
    GetCursorPos(&mut cursor);
    let Some((gone, moved)) = with(|s| {
        let before = s.items.len() as i32;
        let mut gone = Vec::new();
        let mut slot = 0;
        let (old_cols, (cw, ch)) = (s.cols, s.cell);
        let left = s.items.iter().filter(|i| open.contains(&i.target)).count() as i32;
        if left == before {
            return (gone, None);
        }
        let (cols, rows) = grid(left, old_cols);
        let mut old_slot = 0;
        s.items.retain_mut(|item| {
            let from = old_slot;
            old_slot += 1;
            if !open.contains(&item.target) {
                gone.push(item.thumb);
                return false;
            }
            let (dx, dy) = ((slot % cols - from % old_cols) * cw, (slot / cols - from / old_cols) * ch);
            slot += 1;
            for r in [&mut item.cell, &mut item.thumb_rect, &mut item.close_rect] {
                r.left += dx;
                r.right += dx;
                r.top += dy;
                r.bottom += dy;
            }
            true
        });
        if left == 0 {
            return (gone, None);
        }
        let (w, hgt) = (cols * cw, rows * ch);
        let (_, old_rows) = grid(before, old_cols);
        let m = (cursor.x - s.pos.0, cursor.y - s.pos.1);
        let old = RECT { left: 0, top: 0, right: old_cols * cw, bottom: old_rows * ch };
        if inside(&old, m.0, m.1) {
            let (dc, dr) = shift(m, s.cell, (cols, rows));
            s.pos = (s.pos.0 + dc * cw, s.pos.1 + dr * ch);
            s.mouse = (cursor.x - s.pos.0, cursor.y - s.pos.1);
        } else {
            s.pos = crate::display::place_near(s.anchor, w, hgt, px(s.dpi, 8), crate::display::Along::Center);
        }
        s.cols = cols;
        (gone, Some((s.pos, w, hgt)))
    }) else {
        return;
    };
    if gone.is_empty() {
        return;
    }
    for t in gone {
        if t != 0 {
            DwmUnregisterThumbnail(t);
        }
    }
    let Some(((x, y), w, hgt)) = moved else {
        hide();
        return;
    };
    // Eine noch laufende Einblendung würde das Fenster zurückschieben.
    crate::anim::finish(h);
    SetWindowPos(h, HWND_TOPMOST, x, y, w, hgt, SWP_NOACTIVATE);
    place_thumbs();
    InvalidateRect(h, null(), 0);
    track_spot(h);
}

/// Hervorhebung der Kachel unter der Maus folgen lassen: das erste Mal nach
/// kurzer Verweildauer, danach von Kachel zu Kachel sofort.
unsafe fn track_spot(hwnd: HWND) {
    let changed = with(|s| {
        let now = s.items.iter().find(|i| inside(&i.cell, s.mouse.0, s.mouse.1)).map_or(null_mut(), |i| i.target);
        (std::mem::replace(&mut s.spot, now) != now).then_some(now)
    })
    .flatten();
    let Some(target) = changed else { return };
    if target.is_null() {
        spot_off();
    } else if crate::spotlight::visible() {
        spot_show();
    } else {
        SetTimer(hwnd, TIMER_SPOT, SPOT_MS, None);
    }
}

unsafe fn spot_show() {
    if let Some((target, bar, dpi)) = with(|s| (s.spot, s.bar, s.dpi)).filter(|s| !s.0.is_null()) {
        crate::spotlight::show(target, bar, dpi);
    }
}

unsafe fn spot_off() {
    with(|s| s.spot = null_mut());
    KillTimer(hwnd(), TIMER_SPOT);
    crate::spotlight::hide();
}

/// Fenster soll sich schließen: Hervorhebung weg, bis die Maus auf einer anderen
/// Kachel steht. Sonst verdeckte das Bild eine Rückfrage der App (Speichern?).
unsafe fn close_target(target: HWND) {
    KillTimer(hwnd(), TIMER_SPOT);
    crate::spotlight::hide();
    PostMessageW(target, WM_CLOSE, 0, 0);
}

unsafe fn window_title(h: HWND) -> String {
    let mut buf = [0u16; 256];
    let n = GetWindowTextW(h, buf.as_mut_ptr(), buf.len() as i32);
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

unsafe fn release_thumbs() {
    let thumbs: Vec<isize> = with(|s| s.items.drain(..).map(|i| i.thumb).collect()).unwrap_or_default();
    for t in thumbs {
        if t != 0 {
            DwmUnregisterThumbnail(t);
        }
    }
}

pub unsafe fn hide() {
    let h = hwnd();
    if h.is_null() {
        return;
    }
    KillTimer(h, TIMER_HIDE);
    spot_off();
    release_thumbs();
    if IsWindowVisible(h) != 0 {
        ShowWindow(h, SW_HIDE);
    }
}

/// Mit kurzer Verzögerung schließen – genug Zeit, um mit der Maus vom
/// Button in die Vorschau zu wechseln.
pub unsafe fn schedule_hide() {
    let h = hwnd();
    if !h.is_null() && IsWindowVisible(h) != 0 {
        SetTimer(h, TIMER_HIDE, 250, None);
    }
}

unsafe fn paint(hwnd: HWND) {
    paint_buffered(hwnd, |dc, w, h| {
        with(|s| {
            let d = s.dpi;
            fill(dc, &RECT { left: 0, top: 0, right: w, bottom: h }, rgb(44, 44, 44));
            let pad = px(d, PAD);
            for item in &s.items {
                let hovering = inside(&item.cell, s.mouse.0, s.mouse.1);
                if hovering && s.items.len() > 1 {
                    let c = RECT { left: item.cell.left + 2, top: item.cell.top + 2, right: item.cell.right - 2, bottom: item.cell.bottom - 2 };
                    round(dc, &c, rgb(58, 58, 58), px(d, 6));
                }
                let row = RECT { left: item.cell.left + pad, top: item.cell.top + pad, right: item.cell.right - pad, bottom: item.cell.top + pad + px(d, TITLE_H) };
                let is = px(d, 16);
                DrawIconEx(dc, row.left + px(d, 4), row.top + (row.bottom - row.top - is) / 2, s.icon, is, is, 0, null_mut(), DI_NORMAL);
                let text_right = if hovering { item.close_rect.left - px(d, 4) } else { row.right };
                let tr = RECT { left: row.left + px(d, 28), right: text_right, ..row };
                text(dc, &item.title, &tr, s.font, TEXT, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);
                if hovering {
                    if inside(&item.close_rect, s.mouse.0, s.mouse.1) {
                        round(dc, &item.close_rect, rgb(196, 43, 28), px(d, 4));
                    }
                    text(dc, "\u{E8BB}", &item.close_rect, s.icons, TEXT, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
                }
                if item.placeholder {
                    // Minimiert oder ohne Inhalt: großes App-Icon statt Live-Bild.
                    round(dc, &item.thumb_rect, rgb(36, 36, 36), px(d, 4));
                    let big = px(d, 48);
                    let r = item.thumb_rect;
                    DrawIconEx(dc, (r.left + r.right - big) / 2, (r.top + r.bottom - big) / 2, s.icon, big, big, 0, null_mut(), DI_NORMAL);
                }
            }
        });
    });
}

/// Element unter dem Punkt: (Fenster, auf dem X-Knopf).
fn item_at(x: i32, y: i32) -> Option<(HWND, bool)> {
    with(|s| s.items.iter().find(|i| inside(&i.cell, x, y)).map(|i| (i.target, inside(&i.close_rect, x, y)))).flatten()
}

/// Wie `item_at`, aber nur, wenn die Taste auch auf dieser Kachel gedrückt wurde.
fn released_on(x: i32, y: i32) -> Option<(HWND, bool)> {
    let pressed = with(|s| std::mem::replace(&mut s.pressed, null_mut()))?;
    item_at(x, y).filter(|i| i.0 == pressed)
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => {
            paint(hwnd);
            0
        }
        WM_ERASEBKGND => 1,
        WM_MOUSEACTIVATE => MA_NOACTIVATE as LRESULT,
        WM_TIMER => {
            if wp == TIMER_HIDE {
                hide();
            } else if wp == TIMER_SPOT {
                KillTimer(hwnd, TIMER_SPOT);
                spot_show();
            }
            0
        }
        WM_MOUSEMOVE => {
            KillTimer(hwnd, TIMER_HIDE);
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
            track_spot(hwnd);
            InvalidateRect(hwnd, null(), 0);
            0
        }
        WM_MOUSELEAVE => {
            with(|s| {
                s.mouse = (-1, -1);
                s.tracking = false;
            });
            track_spot(hwnd);
            InvalidateRect(hwnd, null(), 0);
            schedule_hide();
            0
        }
        WM_LBUTTONDOWN | WM_MBUTTONDOWN => {
            let (x, y) = xy(lp);
            let target = item_at(x, y).map_or(null_mut(), |i| i.0);
            with(|s| s.pressed = target);
            0
        }
        WM_LBUTTONUP => {
            let (x, y) = xy(lp);
            let Some((target, on_close)) = released_on(x, y) else { return 0 };
            if on_close {
                // Die Kachel bleibt, bis das Fenster wirklich weg ist (`sync`) –
                // die App kann noch nach dem Speichern fragen.
                close_target(target);
            } else {
                hide();
                if IsIconic(target) != 0 {
                    crate::util::restore_window(target);
                }
                force_foreground(target);
            }
            0
        }
        WM_MBUTTONUP => {
            let (x, y) = xy(lp);
            if let Some((target, _)) = released_on(x, y) {
                close_target(target);
            }
            0
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

pub unsafe fn create(inst: HINSTANCE) {
    let class = w16("LightbarPreview");
    register_class(inst, &class, Some(wndproc), 0);
    let hwnd = CreateWindowExW(
        WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_LAYERED,
        class.as_ptr(),
        null(),
        WS_POPUP,
        0,
        0,
        0,
        0,
        null_mut(),
        null_mut(),
        inst,
        null(),
    );
    if hwnd.is_null() {
        return;
    }
    crate::anim::make_opaque(hwnd);
    let round_pref: u32 = 2;
    let border = BORDER;
    DwmSetWindowAttribute(hwnd, 33, &round_pref as *const _ as _, 4);
    DwmSetWindowAttribute(hwnd, 34, &border as *const _ as _, 4);
    STATE.with(|s| {
        *s.borrow_mut() = Some(State {
            items: Vec::new(),
            icon: null_mut(),
            dpi: 0,
            font: null_mut(),
            icons: null_mut(),
            mouse: (-1, -1),
            tracking: false,
            pressed: null_mut(),
            spot: null_mut(),
            bar: null_mut(),
            cols: 1,
            cell: (0, 0),
            pos: (0, 0),
            anchor: zeroed(),
        })
    });
    HWND_PREVIEW.store(hwnd, Ordering::Relaxed);
}

#[cfg(test)]
mod tests {
    use super::{grid, shift};

    const CELL: (i32, i32) = (256, 200);

    #[test]
    fn grid_shrinks_with_the_tiles() {
        assert_eq!(grid(3, 5), (3, 1));
        assert_eq!(grid(6, 5), (5, 2));
        assert_eq!(grid(5, 5), (5, 1));
        assert_eq!(grid(1, 5), (1, 1));
    }

    #[test]
    fn next_tile_moves_under_the_mouse() {
        // Erste von drei Kacheln geschlossen: Platz bleibt, die nächste rückt nach.
        assert_eq!(shift((240, 20), CELL, (2, 1)), (0, 0));
        // Letzte von drei geschlossen: eine Kachel nach rechts, die vorige liegt darunter.
        assert_eq!(shift((2 * 256 + 240, 20), CELL, (2, 1)), (1, 0));
        // Einzige Kachel der zweiten Zeile geschlossen: eine Zeile nach unten.
        assert_eq!(shift((240, 220), CELL, (5, 1)), (0, 1));
    }
}
