//! Fensterzonen wie PowerToys FancyZones: Fenster mit gedrückter Shift-Taste
//! ziehen, über einer Zone loslassen – es füllt die Zone aus. Mit Strg dazu
//! über mehrere Zonen spannen. Win+Alt+←/→ schiebt das aktive Fenster in die
//! vorige/nächste Zone (anpassbar in shortcuts.txt).
//!
//! Speicher: Im Ruhezustand nur ein WinEvent-Hook (Ereignisse Ziehen
//! Anfang/Ende) und eine registrierte Fensterklasse. Die Einstellungen stehen
//! in `%APPDATA%\Lightbar\zones.txt` und werden nur gelesen, wenn sie gebraucht
//! werden (Ziehen mit Shift, Kürzel, Menü) – nichts bleibt zwischengespeichert.
//! Das halbtransparente Zonenbild existiert nur während des Ziehens.

use std::mem::zeroed;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_EXTENDED_FRAME_BOUNDS};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Accessibility::{SetWinEventHook, HWINEVENTHOOK};
use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_CONTROL, VK_SHIFT};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::menus::Item;
use crate::util::w16;

/// Höchstens so viele Zonen je Layout (Auswahl als Bitmaske).
const MAX_ZONES: usize = 64;
/// Abfragetakt während des Ziehens (nur dann läuft er).
const TICK_MS: u32 = 15;
/// Farbschlüssel: so gemalte Flächen des Zonenbilds sind durchsichtig.
const KEY: COLORREF = 0x00FF00FF;

// ---------------------------------------------------------------------------
// Einstellungen (zones.txt)

#[derive(Clone, Debug, PartialEq)]
pub enum Layout {
    Off,
    Columns(u8),
    Rows(u8),
    Grid(u8, u8),
    /// Drei Spalten 25/50/25 % (wie FancyZones' „Priority Grid“).
    Priority,
    /// Eigene Zonen aus `zone = …`-Zeilen.
    Custom,
}

#[derive(Clone, Debug, PartialEq)]
struct Config {
    layout: Layout,
    /// Abstand um und zwischen den Zonen, Pixel bei 100 % Skalierung.
    gap: i32,
    /// Eigene Zonen in Prozent des Arbeitsbereichs: links, oben, Breite, Höhe.
    custom: Vec<[f32; 4]>,
}

impl Default for Config {
    fn default() -> Self {
        Config { layout: Layout::Priority, gap: 8, custom: Vec::new() }
    }
}

fn parse_layout(v: &str) -> Option<Layout> {
    let v = v.trim().to_ascii_lowercase();
    let mut it = v.split_whitespace();
    let kind = it.next()?;
    let arg = it.next();
    let n = |s: Option<&str>| s.and_then(|s| s.parse::<u8>().ok()).filter(|n| (1..=8).contains(n));
    Some(match kind {
        "off" | "none" => Layout::Off,
        "priority" => Layout::Priority,
        "custom" => Layout::Custom,
        "columns" => Layout::Columns(n(arg)?),
        "rows" => Layout::Rows(n(arg)?),
        "grid" => {
            let (c, r) = arg?.split_once('x')?;
            Layout::Grid(n(Some(c))?, n(Some(r))?)
        }
        _ => return None,
    })
}

fn layout_text(l: &Layout) -> String {
    match l {
        Layout::Off => "off".into(),
        Layout::Columns(n) => format!("columns {n}"),
        Layout::Rows(n) => format!("rows {n}"),
        Layout::Grid(c, r) => format!("grid {c}x{r}"),
        Layout::Priority => "priority".into(),
        Layout::Custom => "custom".into(),
    }
}

/// Datei lesen (rein, testbar). Unbekannte oder fehlerhafte Zeilen werden
/// übergangen; fehlende behalten ihre Vorgabe.
fn parse(text: &str) -> Config {
    let mut c = Config::default();
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('#') {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else { continue };
        match k.trim().to_ascii_lowercase().as_str() {
            "layout" => {
                if let Some(l) = parse_layout(v) {
                    c.layout = l;
                }
            }
            "gap" => {
                if let Ok(g) = v.trim().parse::<i32>() {
                    c.gap = g.clamp(0, 64);
                }
            }
            "zone" => {
                let p: Vec<f32> = v.split(',').filter_map(|s| s.trim().parse().ok()).collect();
                if let [x, y, w, h] = p[..] {
                    if w > 0.0 && h > 0.0 && c.custom.len() < MAX_ZONES {
                        c.custom.push([x.clamp(0.0, 100.0), y.clamp(0.0, 100.0), w.min(100.0), h.min(100.0)]);
                    }
                }
            }
            _ => {}
        }
    }
    c
}

fn path() -> Option<std::path::PathBuf> {
    crate::util::data_dir().map(|d| d.join("zones.txt"))
}

fn load() -> Config {
    parse(&path().and_then(|p| std::fs::read_to_string(p).ok()).unwrap_or_default())
}

fn template() -> String {
    "# Lightbar window zones (like PowerToys FancyZones).\n\
     # Hold Shift while dragging a window and release it over a zone to snap it\n\
     # there. Also hold Ctrl to span several zones. Win+Alt+Left/Right moves the\n\
     # active window to the previous/next zone (change in shortcuts.txt).\n\
     #\n\
     # layout = off | columns N | rows N | grid CxR | priority | custom   (N up to 8)\n\
     layout = priority\n\
     # Space around and between zones, in pixels at 100% scaling.\n\
     gap = 8\n\
     # For layout = custom: one line per zone, in percent of the work area:\n\
     # zone = left, top, width, height\n\
     zone = 0, 0, 60, 100\n\
     zone = 60, 0, 40, 50\n\
     zone = 60, 50, 40, 50\n"
        .into()
}

/// `layout = …` in der Datei setzen, alles andere bleibt (rein, testbar).
fn with_layout(text: &str, l: &Layout) -> String {
    let line = format!("layout = {}", layout_text(l));
    let mut done = false;
    let mut out: Vec<String> = text
        .lines()
        .map(|s| {
            let is_layout = !s.trim_start().starts_with('#') && s.split_once('=').is_some_and(|(k, _)| k.trim().eq_ignore_ascii_case("layout"));
            if is_layout && !done {
                done = true;
                line.clone()
            } else {
                s.to_string()
            }
        })
        .collect();
    if !done {
        out.push(line);
    }
    let mut s = out.join("\n");
    s.push('\n');
    s
}

fn set_layout(l: &Layout) {
    let Some(p) = path() else { return };
    let text = std::fs::read_to_string(&p).unwrap_or_else(|_| template());
    if let Err(e) = crate::util::write_atomic(&p, with_layout(&text, l).as_bytes()) {
        crate::util::log(&format!("Zonen-Datei nicht geschrieben: {e}"));
    }
}

// ---------------------------------------------------------------------------
// Zonen berechnen (rein, testbar)

/// Anteile (0…1) eines Layouts: links, oben, rechts, unten.
fn fractions(c: &Config) -> Vec<[f32; 4]> {
    let grid = |cols: u8, rows: u8| {
        let (cols, rows) = (cols as usize, rows as usize);
        (0..rows * cols)
            .map(|i| {
                let (r, k) = (i / cols, i % cols);
                [k as f32 / cols as f32, r as f32 / rows as f32, (k + 1) as f32 / cols as f32, (r + 1) as f32 / rows as f32]
            })
            .collect()
    };
    match c.layout {
        Layout::Off => Vec::new(),
        Layout::Columns(n) => grid(n, 1),
        Layout::Rows(n) => grid(1, n),
        Layout::Grid(cols, rows) => grid(cols, rows),
        Layout::Priority => vec![[0.0, 0.0, 0.25, 1.0], [0.25, 0.0, 0.75, 1.0], [0.75, 0.0, 1.0, 1.0]],
        Layout::Custom => c.custom.iter().map(|&[x, y, w, h]| [x / 100.0, y / 100.0, ((x + w) / 100.0).min(1.0), ((y + h) / 100.0).min(1.0)]).collect(),
    }
}

/// Zonen in Bildschirmkoordinaten: `gap` am Rand und zwischen den Zonen.
fn compute(c: &Config, work: RECT, gap: i32) -> Vec<RECT> {
    let half = gap / 2;
    let inner = RECT { left: work.left + half, top: work.top + half, right: work.right - (gap - half), bottom: work.bottom - (gap - half) };
    let (w, h) = ((inner.right - inner.left) as f32, (inner.bottom - inner.top) as f32);
    fractions(c)
        .into_iter()
        .take(MAX_ZONES)
        .map(|[l, t, r, b]| RECT {
            left: inner.left + (l * w).round() as i32 + half,
            top: inner.top + (t * h).round() as i32 + half,
            right: inner.left + (r * w).round() as i32 - (gap - half),
            bottom: inner.top + (b * h).round() as i32 - (gap - half),
        })
        .filter(|r| r.right > r.left && r.bottom > r.top)
        .collect()
}

/// Zone unter dem Punkt, sonst die nächstgelegene (Zeiger im Zwischenraum).
fn nearest(zones: &[RECT], x: i32, y: i32) -> Option<usize> {
    let dist = |r: &RECT| {
        let dx = (r.left - x).max(0).max(x - r.right);
        let dy = (r.top - y).max(0).max(y - r.bottom);
        dx as i64 * dx as i64 + dy as i64 * dy as i64
    };
    (0..zones.len()).min_by_key(|&i| dist(&zones[i]))
}

fn union(a: RECT, b: RECT) -> RECT {
    RECT { left: a.left.min(b.left), top: a.top.min(b.top), right: a.right.max(b.right), bottom: a.bottom.max(b.bottom) }
}

fn intersects(a: &RECT, b: &RECT) -> bool {
    a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom
}

/// Auswahl als Bitmaske: eine Zone, oder (mit Strg) alle Zonen, die das
/// Rechteck um Anker und aktuelle Zone berühren – wie bei FancyZones.
fn selection(zones: &[RECT], anchor: Option<usize>, cur: usize) -> u64 {
    let Some(a) = anchor else { return 1 << cur };
    let span = union(zones[a], zones[cur]);
    zones.iter().enumerate().filter(|(_, z)| intersects(z, &span)).fold(0, |m, (i, _)| m | 1 << i)
}

fn selected_rect(zones: &[RECT], mask: u64) -> Option<RECT> {
    zones.iter().enumerate().filter(|(i, _)| mask >> i & 1 != 0).map(|(_, z)| *z).reduce(union)
}

/// In welcher Zone liegt das Fenster? Die mit der größten Überdeckung, wenn
/// sie den größten Teil von Zone und Fenster ausmacht.
fn current_zone(zones: &[RECT], win: RECT) -> Option<usize> {
    let area = |r: &RECT| ((r.right - r.left).max(0) as i64) * ((r.bottom - r.top).max(0) as i64);
    let overlap = |z: &RECT| {
        let r = RECT { left: z.left.max(win.left), top: z.top.max(win.top), right: z.right.min(win.right), bottom: z.bottom.min(win.bottom) };
        area(&r)
    };
    let (i, o) = zones.iter().enumerate().map(|(i, z)| (i, overlap(z))).max_by_key(|&(_, o)| o)?;
    (o * 10 >= area(&zones[i]) * 8 && o * 10 >= area(&win) * 8).then_some(i)
}

/// Nächste Zone für Win+Alt+←/→ (rundum).
fn step(cur: Option<usize>, n: usize, forward: bool) -> usize {
    match (cur, forward) {
        (Some(i), true) => (i + 1) % n,
        (Some(i), false) => (i + n - 1) % n,
        (None, true) => 0,
        (None, false) => n - 1,
    }
}

// ---------------------------------------------------------------------------
// Fenster und Bildschirm

unsafe fn movable(h: HWND) -> bool {
    if h.is_null() || IsWindowVisible(h) == 0 || !GetWindow(h, GW_OWNER).is_null() {
        return false;
    }
    let style = GetWindowLongW(h, GWL_STYLE) as u32;
    let ex = GetWindowLongW(h, GWL_EXSTYLE) as u32;
    style & WS_THICKFRAME != 0 && style & WS_CHILD == 0 && ex & WS_EX_TOOLWINDOW == 0
}

/// Arbeitsbereich und Zonen eines Bildschirms.
unsafe fn monitor_zones(c: &Config, mon: HMONITOR) -> Vec<RECT> {
    let mut mi: MONITORINFO = zeroed();
    mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
    if GetMonitorInfoW(mon, &mut mi) == 0 {
        return Vec::new();
    }
    let (mut dx, mut dy) = (96u32, 96u32);
    GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
    compute(c, mi.rcWork, c.gap * dx.max(96) as i32 / 96)
}

/// Sichtbarer Rahmen (ohne unsichtbaren Größenrand von Windows 10/11).
unsafe fn visible_rect(h: HWND) -> RECT {
    let mut r: RECT = zeroed();
    if DwmGetWindowAttribute(h, DWMWA_EXTENDED_FRAME_BOUNDS as u32, &mut r as *mut RECT as *mut _, std::mem::size_of::<RECT>() as u32) != 0 {
        GetWindowRect(h, &mut r);
    }
    r
}

/// Fenster so setzen, dass sein sichtbarer Rahmen genau `r` füllt.
unsafe fn place(h: HWND, r: RECT) {
    if IsZoomed(h) != 0 || IsIconic(h) != 0 {
        ShowWindow(h, SW_RESTORE);
    }
    let mut wr: RECT = zeroed();
    GetWindowRect(h, &mut wr);
    let vr = visible_rect(h);
    let (l, t) = (vr.left - wr.left, vr.top - wr.top);
    let (rr, b) = (wr.right - vr.right, wr.bottom - vr.bottom);
    SetWindowPos(h, null_mut(), r.left - l, r.top - t, r.right - r.left + l + rr, r.bottom - r.top + t + b, SWP_NOZORDER | SWP_NOACTIVATE);
}

/// Win+Alt+←/→ (aus `bar`): aktives Fenster in die vorige/nächste Zone.
pub unsafe fn step_foreground(forward: bool) {
    let h = GetForegroundWindow();
    if !movable(h) {
        return;
    }
    let c = load();
    let zones = monitor_zones(&c, MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST));
    if zones.is_empty() {
        return;
    }
    let cur = if IsZoomed(h) != 0 { None } else { current_zone(&zones, visible_rect(h)) };
    place(h, zones[step(cur, zones.len(), forward)]);
}

// ---------------------------------------------------------------------------
// Ziehen mit Shift

struct Drag {
    win: isize,
    timer: usize,
    /// Größe beim ersten Takt; ändert sie sich danach, wird skaliert, nicht verschoben.
    size: Option<(i32, i32)>,
    resizing: bool,
    /// Erst beim ersten Takt mit Shift gelesen.
    cfg: Option<Config>,
    monitor: isize,
    zones: Vec<RECT>,
    anchor: Option<usize>,
    mask: u64,
    overlay: isize,
    /// Ursprung des Zonenbilds (Bildschirmkoordinaten).
    origin: (i32, i32),
}

static DRAG: Mutex<Option<Drag>> = Mutex::new(None);
static CLASS: AtomicBool = AtomicBool::new(false);

/// Beim Start der Leiste: Hook für Ziehen Anfang/Ende (Ereignisse kommen auf
/// diesem Thread an, kein eigener Thread nötig).
pub unsafe fn init() {
    let flags = windows_sys::Win32::UI::WindowsAndMessaging::WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS;
    if SetWinEventHook(EVENT_SYSTEM_MOVESIZESTART, EVENT_SYSTEM_MOVESIZEEND, null_mut(), Some(on_event), 0, 0, flags).is_null() {
        crate::util::log("Fensterzonen: WinEvent-Hook nicht gesetzt");
    }
}

unsafe extern "system" fn on_event(_: HWINEVENTHOOK, event: u32, h: HWND, obj: i32, child: i32, _: u32, _: u32) {
    if obj != OBJID_WINDOW || child != 0 {
        return;
    }
    if event == EVENT_SYSTEM_MOVESIZESTART {
        finish(false);
        if !movable(h) {
            return;
        }
        let timer = SetTimer(null_mut(), 0, TICK_MS, Some(tick));
        if let Ok(mut d) = DRAG.lock() {
            *d = Some(Drag { win: h as isize, timer, size: None, resizing: false, cfg: None, monitor: 0, zones: Vec::new(), anchor: None, mask: 0, overlay: 0, origin: (0, 0) });
        }
    } else if event == EVENT_SYSTEM_MOVESIZEEND {
        finish(true);
    }
}

fn down(vk: u16) -> bool {
    unsafe { GetAsyncKeyState(vk as i32) as u16 & 0x8000 != 0 }
}

unsafe extern "system" fn tick(_: HWND, _: u32, _: usize, _: u32) {
    let mut show: Option<(isize, RECT)> = None;
    let mut hide = 0isize;
    let mut repaint = 0isize;
    {
        let Ok(mut g) = DRAG.lock() else { return };
        let Some(d) = g.as_mut() else { return };
        let h = d.win as HWND;
        let mut wr: RECT = zeroed();
        GetWindowRect(h, &mut wr);
        let size = (wr.right - wr.left, wr.bottom - wr.top);
        match d.size {
            None => d.size = Some(size),
            Some(s) if s != size => d.resizing = true,
            _ => {}
        }
        let shift = down(VK_SHIFT) && !d.resizing;
        if shift && d.cfg.is_none() {
            d.cfg = Some(load());
        }
        let active = shift && d.cfg.as_ref().is_some_and(|c| c.layout != Layout::Off);
        if !active {
            if d.overlay != 0 && IsWindowVisible(d.overlay as HWND) != 0 {
                hide = d.overlay;
            }
            d.anchor = None;
            d.mask = 0;
        } else {
            let mut pt: POINT = zeroed();
            GetCursorPos(&mut pt);
            let mon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
            let moved = mon as isize != d.monitor;
            if moved {
                d.monitor = mon as isize;
                d.zones = monitor_zones(d.cfg.as_ref().unwrap(), mon);
                d.anchor = None;
            }
            if let Some(cur) = nearest(&d.zones, pt.x, pt.y) {
                if down(VK_CONTROL) {
                    d.anchor.get_or_insert(cur);
                } else {
                    d.anchor = None;
                }
                let mask = selection(&d.zones, d.anchor, cur);
                let fresh = d.overlay == 0 || moved || IsWindowVisible(d.overlay as HWND) == 0;
                if fresh {
                    let mut mi: MONITORINFO = zeroed();
                    mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
                    GetMonitorInfoW(mon, &mut mi);
                    d.origin = (mi.rcWork.left, mi.rcWork.top);
                    if d.overlay == 0 {
                        d.overlay = create_overlay() as isize;
                    }
                    show = Some((d.overlay, mi.rcWork));
                } else if mask != d.mask {
                    repaint = d.overlay;
                }
                d.mask = mask;
            }
        }
    }
    // Außerhalb der Sperre: Fensteraufrufe können WM_PAINT & Co. auslösen.
    if hide != 0 {
        ShowWindow(hide as HWND, SW_HIDE);
    }
    if let Some((o, r)) = show {
        if o != 0 {
            SetWindowPos(o as HWND, HWND_TOPMOST, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOACTIVATE | SWP_SHOWWINDOW);
            InvalidateRect(o as HWND, null(), 0);
        }
    }
    if repaint != 0 {
        InvalidateRect(repaint as HWND, null(), 0);
    }
}

/// Ziehen vorbei: Takt aus, Zonenbild weg, bei Auswahl Fenster einrasten.
unsafe fn finish(snap: bool) {
    let Some(d) = DRAG.lock().ok().and_then(|mut g| g.take()) else { return };
    KillTimer(null_mut(), d.timer);
    let shown = d.overlay != 0 && IsWindowVisible(d.overlay as HWND) != 0;
    if d.overlay != 0 {
        DestroyWindow(d.overlay as HWND);
    }
    if snap && shown && !d.resizing {
        if let Some(r) = selected_rect(&d.zones, d.mask) {
            place(d.win as HWND, r);
        }
    }
}

unsafe fn create_overlay() -> HWND {
    let inst = GetModuleHandleW(null());
    let class = w16("LightbarZones");
    if !CLASS.swap(true, Ordering::Relaxed) {
        let mut wc: WNDCLASSW = zeroed();
        wc.lpfnWndProc = Some(overlay_proc);
        wc.hInstance = inst;
        wc.lpszClassName = class.as_ptr();
        wc.hCursor = LoadCursorW(null_mut(), IDC_ARROW);
        RegisterClassW(&wc);
    }
    let ex = WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE;
    let h = CreateWindowExW(ex, class.as_ptr(), null(), WS_POPUP, 0, 0, 0, 0, null_mut(), null_mut(), inst, null());
    if !h.is_null() {
        SetLayeredWindowAttributes(h, KEY, 190, LWA_COLORKEY | LWA_ALPHA);
    }
    h
}

unsafe extern "system" fn overlay_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = zeroed();
            let dc = BeginPaint(h, &mut ps);
            paint(h, dc);
            EndPaint(h, &ps);
            0
        }
        _ => DefWindowProcW(h, msg, wp, lp),
    }
}

unsafe fn paint(h: HWND, dc: HDC) {
    let mut client: RECT = zeroed();
    GetClientRect(h, &mut client);
    let key = CreateSolidBrush(KEY);
    FillRect(dc, &client, key);
    DeleteObject(key as _);
    // Nur lesen, nie warten: der Takt hält die Sperre nie über Fensteraufrufe.
    let Ok(g) = DRAG.try_lock() else { return };
    let Some(d) = g.as_ref() else { return };
    let pal = crate::theme::pal();
    let fill = CreateSolidBrush(pal.bg);
    let on = CreateSolidBrush(pal.accent);
    let pen_off = CreatePen(PS_SOLID, 2, pal.gray(0x70));
    let pen_on = CreatePen(PS_SOLID, 2, pal.text);
    let font_px = (client.bottom - client.top) / 10;
    let font = CreateFontW(-font_px.clamp(16, 96), 0, 0, 0, 600, 0, 0, 0, 1, 0, 0, 5, 0, w16("Segoe UI").as_ptr());
    let old_font = SelectObject(dc, font as _);
    SetBkMode(dc, TRANSPARENT as _);
    for (i, z) in d.zones.iter().enumerate() {
        let sel = d.mask >> i & 1 != 0;
        let r = RECT { left: z.left - d.origin.0, top: z.top - d.origin.1, right: z.right - d.origin.0, bottom: z.bottom - d.origin.1 };
        SelectObject(dc, (if sel { on } else { fill }) as _);
        SelectObject(dc, (if sel { pen_on } else { pen_off }) as _);
        RoundRect(dc, r.left, r.top, r.right, r.bottom, 12, 12);
        SetTextColor(dc, if sel { pal.on_accent } else { pal.gray(0xD0) });
        let mut tr = r;
        let label = w16(&(i + 1).to_string());
        DrawTextW(dc, label.as_ptr(), -1, &mut tr, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
    }
    SelectObject(dc, old_font);
    for o in [fill as _, on as _, pen_off as _, pen_on as _, font as _] {
        DeleteObject(o);
    }
}

// ---------------------------------------------------------------------------
// Menü der Leiste

const ID_BASE: usize = 980;
/// Menüeinträge in Reihenfolge: (ID-Versatz, Layout).
fn presets() -> [Layout; 8] {
    [Layout::Off, Layout::Columns(2), Layout::Columns(3), Layout::Rows(2), Layout::Grid(2, 2), Layout::Grid(3, 2), Layout::Priority, Layout::Custom]
}
const ID_EDIT: usize = ID_BASE + 9;

pub fn menu() -> Item<'static> {
    let cur = load().layout;
    let labels = [
        t!("Aus", "Off"),
        t!("2 Spalten", "2 columns"),
        t!("3 Spalten", "3 columns"),
        t!("2 Zeilen", "2 rows"),
        t!("Raster 2×2", "Grid 2×2"),
        t!("Raster 3×2", "Grid 3×2"),
        t!("Prioritätsraster (25/50/25)", "Priority grid (25/50/25)"),
        t!("Eigene (zones.txt)", "Custom (zones.txt)"),
    ];
    let mut v: Vec<Item<'static>> = presets().iter().zip(labels).enumerate().map(|(i, (l, label))| Item::Check(ID_BASE + i, label, *l == cur)).collect();
    v.insert(1, Item::Sep);
    v.push(Item::Sep);
    v.push(Item::Label(t!("Shift+Ziehen: einrasten, mit Strg: mehrere Zonen", "Shift+drag: snap, add Ctrl: span zones")));
    v.push(Item::Label(t!("Win+Alt+←/→: vorige/nächste Zone", "Win+Alt+Left/Right: previous/next zone")));
    v.push(Item::Cmd(ID_EDIT, t!("Zonen bearbeiten …", "Edit zones…")));
    let title = if cur == Layout::Off { t!("Fensterzonen", "Window zones") } else { t!("Fensterzonen (an)", "Window zones (on)") };
    Item::Sub(title, v)
}

/// Menübefehl ausführen; `false`, wenn die ID nicht hierher gehört.
pub unsafe fn command(id: usize) -> bool {
    let p = presets();
    if (ID_BASE..ID_BASE + p.len()).contains(&id) {
        set_layout(&p[id - ID_BASE]);
        return true;
    }
    if id == ID_EDIT {
        let Some(path) = path() else { return true };
        if !path.exists() {
            if let Err(e) = crate::util::write_atomic(&path, template().as_bytes()) {
                crate::util::log(&format!("Zonen-Datei nicht angelegt: {e}"));
                return true;
            }
        }
        crate::util::shell_open("notepad.exe", &format!("\"{}\"", path.display()), SW_SHOWNORMAL);
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    const WORK: RECT = RECT { left: 0, top: 0, right: 1000, bottom: 600 };

    #[test]
    fn parses_file_and_keeps_defaults() {
        assert_eq!(parse(""), Config::default());
        let c = parse("# x\nlayout = grid 3x2\ngap = 4\nzone = 0,0,50,100\nzone = bad\n");
        assert_eq!(c.layout, Layout::Grid(3, 2));
        assert_eq!(c.gap, 4);
        assert_eq!(c.custom, vec![[0.0, 0.0, 50.0, 100.0]]);
        assert_eq!(parse("layout = columns 9").layout, Layout::Priority);
        assert_eq!(parse("layout = off").layout, Layout::Off);
        assert_eq!(parse(&template()).custom.len(), 3);
    }

    #[test]
    fn layout_roundtrip_and_rewrite() {
        for l in presets() {
            assert_eq!(parse_layout(&layout_text(&l)), Some(l));
        }
        let t = with_layout(&template(), &Layout::Columns(2));
        assert_eq!(parse(&t).layout, Layout::Columns(2));
        assert_eq!(parse(&t).custom.len(), 3);
        assert!(t.contains("# layout = off"));
        assert_eq!(parse(&with_layout("gap = 2", &Layout::Off)).layout, Layout::Off);
    }

    #[test]
    fn zones_fill_work_area_with_gaps() {
        let c = Config { layout: Layout::Columns(2), gap: 10, custom: vec![] };
        let z = compute(&c, WORK, 10);
        assert_eq!(z.len(), 2);
        assert_eq!((z[0].left, z[0].top, z[0].bottom), (10, 10, 590));
        assert_eq!(z[1].left - z[0].right, 10);
        assert_eq!(z[1].right, 990);
        let none = compute(&Config { gap: 0, ..c.clone() }, WORK, 0);
        assert_eq!((none[0].right, none[1].left), (500, 500));
        assert_eq!(compute(&Config { layout: Layout::Grid(3, 2), ..c.clone() }, WORK, 0).len(), 6);
        let p = compute(&Config { layout: Layout::Priority, ..c }, WORK, 0);
        assert_eq!((p[0].right, p[1].right, p[2].right), (250, 750, 1000));
    }

    #[test]
    fn selection_and_spanning() {
        let c = Config { layout: Layout::Grid(2, 2), gap: 0, custom: vec![] };
        let z = compute(&c, WORK, 0);
        assert_eq!(nearest(&z, 900, 100), Some(1));
        assert_eq!(nearest(&z, 5000, 5000), Some(3));
        assert_eq!(selection(&z, None, 2), 0b0100);
        // Strg: von oben links nach unten links = linke Spalte.
        assert_eq!(selection(&z, Some(0), 2), 0b0101);
        assert_eq!(selected_rect(&z, 0b0101).map(|r| (r.left, r.top, r.right, r.bottom)), Some((0, 0, 500, 600)));
        assert!(selected_rect(&z, 0).is_none());
    }

    #[test]
    fn keyboard_steps() {
        let c = Config { layout: Layout::Columns(3), gap: 0, custom: vec![] };
        let z = compute(&c, WORK, 0);
        assert_eq!(current_zone(&z, RECT { left: 335, top: 2, right: 665, bottom: 598 }), Some(1));
        assert_eq!(current_zone(&z, RECT { left: 100, top: 100, right: 900, bottom: 500 }), None);
        assert_eq!(step(Some(2), 3, true), 0);
        assert_eq!(step(Some(0), 3, false), 2);
        assert_eq!(step(None, 3, true), 0);
        assert_eq!(step(None, 3, false), 2);
    }
}
