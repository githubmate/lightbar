//! Generativer Hintergrund für den Shell-Modus: Statt des schwarzen
//! Bildschirms ohne Explorer entsteht bei jedem Start (Anmeldung, `--shell-test`)
//! ein neues Bild – nur aus Mathematik, ohne Bilddateien.
//!
//! Aufbau:
//! - `seed`      – Seed-Generator, Zufallszahlen, Rauschen (ohne Tabellen)
//! - `palette`   – Farbpaletten
//! - `patterns`  – Musterbibliothek (82 Muster in 20 Kategorien)
//! - `motifs`    – gemeinsame Motiv-Bausteine der Kategorien ab "Katholisch"
//! - `generator` – wählt Muster/Palette (`Spec`) und setzt die Szene zusammen
//! - `scene`     – kompakte Display-Liste, lebt nur während eines Zeichnens
//! - `render`    – GDI-Backend, bandweise mit kleinem Puffer
//! - `store`     – Sitzungsspeicher (nur Seed und Auswahl)
//! - dieses Modul – Einstellungen, Fenster je Bildschirm, optionale Animation
//!
//! Speicher: Dauerhaft gehalten werden nur `Spec` (24 Byte) und die Liste der
//! Fenster. Beim Zeichnen entstehen kurz die Szene (je nach Komplexität
//! ~10–700 KB) und ein Bandpuffer (≤ 1 MB, Sparmodus 128 KB); beides ist
//! danach wieder frei. Kein Vollbild-Bitmap, kein Bild-Cache, kein Decoder.
//! Statisch (Standard) läuft danach nichts mehr: kein Timer, keine Schleife.

pub mod bench;
pub mod generator;
pub mod palette;
pub mod patterns;
pub mod render;
pub mod scene;
pub mod seed;
mod store;

use std::cell::RefCell;
use std::mem::zeroed;
use std::ptr::{null, null_mut};
use std::time::Instant;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::menus::Item;
use crate::settings::Settings;
use crate::util::{log, register_class, w16};
use generator::{Complexity, Params, Spec};
use palette::PaletteId;
use patterns::Category;

/// Abstand der Animation, wenn sie gerade ruht (Akku, gesperrt, verdeckt).
const PAUSE_MS: u32 = 5_000;
/// Schnellste Animation (1 Bild/s) – genügt für langsames Driften.
const MIN_FRAME_MS: u32 = 1_000;
const MAX_FRAME_MS: u32 = 8_000;
/// Höchstens so viel Rechenzeit (Anteil) für die Animation: Abstand = Kosten × 40.
const COST_FACTOR: u32 = 40;

struct Engine {
    spec: Spec,
    /// Fenster des Willkommenstexts (Hauptbildschirm).
    primary: HWND,
    /// Eigene Fenster für weitere Bildschirme.
    extra: Vec<HWND>,
    timer: usize,
    interval: u32,
    /// Animationsphase in Sekunden.
    phase: f32,
    /// Dauer des letzten Zeichnens in ms (für die Bildrate).
    last_cost: u32,
}

thread_local! {
    static ENGINE: RefCell<Option<Engine>> = const { RefCell::new(None) };
}

fn with<R>(f: impl FnOnce(&mut Engine) -> R) -> Option<R> {
    ENGINE.with(|e| e.borrow_mut().as_mut().map(f))
}

/// Bild für diese Sitzung: gesperrter Favorit, sonst je nach Modus das
/// letzte oder ein neues.
fn session_spec(s: &Settings, saved: &mut store::Saved) -> Spec {
    if let Some(f) = saved.favorite {
        return f;
    }
    if !s.bg_random {
        if let Some(c) = saved.current {
            return c;
        }
    }
    new_spec(s, saved)
}

fn new_spec(s: &Settings, saved: &mut store::Saved) -> Spec {
    let spec = generator::next(seed::fresh(), s.bg_category, s.bg_palette, &saved.recent, saved.current.map(|c| c.palette));
    saved.show(spec);
    spec
}

/// Eingestellte feste Palette übersteuert die des Bilds.
fn effective(spec: Spec, s: &Settings) -> Spec {
    Spec { palette: s.bg_palette.unwrap_or(spec.palette), ..spec }
}

fn complexity(s: &Settings) -> Complexity {
    if s.bg_low_memory {
        Complexity::Low
    } else {
        s.bg_complexity
    }
}

fn budget(s: &Settings) -> usize {
    if s.bg_low_memory {
        render::BAND_BYTES_LOW
    } else {
        render::BAND_BYTES
    }
}

/// Aus `welcome::show` (Shell-Modus, nach dem Beenden von Explorer).
pub unsafe fn start(primary: HWND) {
    if ENGINE.with(|e| e.borrow().is_some()) {
        return;
    }
    let s = crate::settings::get();
    let mut saved = store::load();
    let spec = session_spec(&s, &mut saved);
    store::save(&saved);
    let mode = if saved.favorite.is_some() { "gesperrt" } else if s.bg_random { "neu je Start" } else { "beibehalten" };
    ENGINE.with(|e| *e.borrow_mut() = Some(Engine { spec, primary, extra: Vec::new(), timer: 0, interval: MIN_FRAME_MS, phase: 0.0, last_cost: 0 }));
    log(&format!("Generativer Hintergrund: {} ({mode}, an: {})", spec.encode(), s.bg_enabled));
    sync_windows();
    sync_timer();
}

/// Läuft der Hintergrund (Shell-Modus und eingeschaltet)?
pub fn active() -> bool {
    ENGINE.with(|e| e.borrow().is_some()) && crate::settings::get().bg_enabled
}

/// Textfarben (Titel, Rest) für den Willkommenstext über dem Bild.
pub fn text_colors() -> Option<(COLORREF, COLORREF)> {
    if !active() {
        return None;
    }
    let s = crate::settings::get();
    let spec = with(|e| e.spec)?;
    Some(if generator::palette_of(&effective(spec, &s)).light { (0x1e1e1e, 0x505050) } else { (0xffffff, 0xc8c8c8) })
}

/// WM_PAINT: Bild (oder Schwarz) bandweise zeichnen, `overlay` darüber.
pub unsafe fn paint(hwnd: HWND, monitor: u32, calm: bool, overlay: &mut dyn FnMut(HDC)) {
    let s = crate::settings::get();
    let state = with(|e| (e.spec, e.phase)).filter(|_| s.bg_enabled);
    let mut rc: RECT = zeroed();
    GetClientRect(hwnd, &mut rc);
    let t0 = Instant::now();
    match state {
        Some((spec, phase)) => {
            let t = if animating(&s) { phase } else { 0.0 };
            let scene = generator::compose(&effective(spec, &s), &Params { w: rc.right, h: rc.bottom, complexity: complexity(&s), t, calm, monitor });
            render::paint(hwnd, Some(&scene), budget(&s), overlay);
        }
        None => {
            render::paint(hwnd, None, budget(&s), overlay);
        }
    }
    let ms = t0.elapsed().as_millis().min(60_000) as u32;
    with(|e| e.last_cost = e.last_cost.max(ms));
}

unsafe fn invalidate_all() {
    let wins = with(|e| {
        let mut v = e.extra.clone();
        v.push(e.primary);
        v
    })
    .unwrap_or_default();
    for w in wins {
        InvalidateRect(w, null(), 0);
    }
}

// ------------------------------------------------------------ Bildschirme

unsafe extern "system" fn collect(mon: HMONITOR, _: HDC, _: *mut RECT, lp: LPARAM) -> BOOL {
    let v = &mut *(lp as *mut Vec<RECT>);
    let mut mi: MONITORINFO = zeroed();
    mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
    if GetMonitorInfoW(mon, &mut mi) != 0 && mi.dwFlags & MONITORINFOF_PRIMARY == 0 {
        v.push(mi.rcMonitor);
    }
    1
}

/// Fenster für weitere Bildschirme anlegen oder entfernen (nach Start,
/// Ein/Aus, Bildschirmänderung). Der Hauptbildschirm hat das Fenster des
/// Willkommenstexts.
unsafe fn sync_windows() {
    let old = with(|e| std::mem::take(&mut e.extra)).unwrap_or_default();
    for w in old {
        DestroyWindow(w);
    }
    if !crate::settings::get().bg_enabled || ENGINE.with(|e| e.borrow().is_none()) {
        return;
    }
    let mut rects: Vec<RECT> = Vec::new();
    EnumDisplayMonitors(null_mut(), null(), Some(collect), &mut rects as *mut _ as LPARAM);
    let inst = windows_sys::Win32::System::LibraryLoader::GetModuleHandleW(null());
    let class = w16("LightbarBackdrop");
    register_class(inst, &class, Some(wndproc), 0);
    let mut made = Vec::new();
    for (i, r) in rects.iter().enumerate() {
        let hwnd = CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, class.as_ptr(), null(), WS_POPUP, r.left, r.top, r.right - r.left, r.bottom - r.top, null_mut(), null_mut(), inst, null());
        if hwnd.is_null() {
            continue;
        }
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, i as isize + 1);
        SetWindowPos(hwnd, HWND_BOTTOM, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOACTIVATE);
        ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        made.push(hwnd);
    }
    with(|e| e.extra = made);
}

/// Aus dem Fenster des Willkommenstexts bei WM_DISPLAYCHANGE (Auflösung,
/// Bildschirm angesteckt/abgezogen).
pub unsafe fn on_display_change() {
    if ENGINE.with(|e| e.borrow().is_some()) {
        sync_windows();
        invalidate_all();
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => {
            let monitor = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as u32;
            paint(hwnd, monitor, false, &mut |_| {});
            0
        }
        WM_ERASEBKGND => 1,
        WM_MOUSEACTIVATE => MA_NOACTIVATE as LRESULT,
        WM_WINDOWPOSCHANGING => {
            let pos = &mut *(lp as *mut WINDOWPOS);
            pos.hwndInsertAfter = HWND_BOTTOM;
            pos.flags &= !SWP_NOZORDER;
            0
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

// ------------------------------------------------------------ Animation

/// Windows-Einstellung "Animationen anzeigen" aus?
fn system_reduced_motion() -> bool {
    let mut on: BOOL = 1;
    unsafe { SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, &mut on as *mut BOOL as _, 0) };
    on == 0
}

/// Soll animiert werden (Einstellungen)?
fn animating(s: &Settings) -> bool {
    s.bg_enabled && s.bg_animate && !s.bg_low_memory && !s.bg_reduced_motion && !system_reduced_motion()
}

/// Gerade nicht animieren: Akku/Energiesparen, gesperrt, Bildschirmschoner.
unsafe fn paused() -> bool {
    use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
    use windows_sys::Win32::System::StationsAndDesktops::{CloseDesktop, OpenInputDesktop, DESKTOP_SWITCHDESKTOP};
    let mut ps: SYSTEM_POWER_STATUS = zeroed();
    if GetSystemPowerStatus(&mut ps) != 0 && (ps.ACLineStatus == 0 || ps.SystemStatusFlag == 1) {
        return true;
    }
    // Gesperrt: Eingabe-Desktop ist der von Winlogon – nicht zu öffnen.
    let d = OpenInputDesktop(0, 0, DESKTOP_SWITCHDESKTOP);
    if d.is_null() {
        return true;
    }
    CloseDesktop(d);
    let mut saver: BOOL = 0;
    SystemParametersInfoW(SPI_GETSCREENSAVERRUNNING, 0, &mut saver as *mut BOOL as _, 0);
    saver != 0
}

/// Verdeckt ein maximiertes oder Vollbild-Fenster den Bildschirm des Fensters?
unsafe fn covered(hwnd: HWND) -> bool {
    let fg = GetForegroundWindow();
    if fg.is_null() || fg == hwnd || IsIconic(fg) != 0 {
        return false;
    }
    let mon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
    if MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST) != mon {
        return false;
    }
    if IsZoomed(fg) != 0 {
        return true;
    }
    let mut mi: MONITORINFO = zeroed();
    mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
    let mut r: RECT = zeroed();
    GetMonitorInfoW(mon, &mut mi) != 0 && GetWindowRect(fg, &mut r) != 0 && r.left <= mi.rcMonitor.left && r.top <= mi.rcMonitor.top && r.right >= mi.rcMonitor.right && r.bottom >= mi.rcMonitor.bottom
}

/// Timer an/aus je nach Einstellungen (ein Thread-Timer, kein Fenster).
unsafe fn sync_timer() {
    let want = animating(&crate::settings::get()) && ENGINE.with(|e| e.borrow().is_some());
    let (timer, interval) = with(|e| (e.timer, e.interval)).unwrap_or((0, MIN_FRAME_MS));
    if want && timer == 0 {
        let id = SetTimer(null_mut(), 0, interval, Some(anim_proc));
        with(|e| e.timer = id);
    } else if !want && timer != 0 {
        KillTimer(null_mut(), timer);
        with(|e| {
            e.timer = 0;
            e.phase = 0.0;
        });
        invalidate_all();
    }
}

unsafe extern "system" fn anim_proc(_: HWND, _: u32, _: usize, _: u32) {
    if !animating(&crate::settings::get()) {
        sync_timer();
        return;
    }
    let Some((timer, interval)) = with(|e| (e.timer, e.interval)) else { return };
    let next = if paused() {
        PAUSE_MS
    } else {
        let wins = with(|e| {
            e.phase += interval as f32 / 1000.0;
            let mut v = e.extra.clone();
            v.push(e.primary);
            v
        })
        .unwrap_or_default();
        for w in wins {
            if IsWindowVisible(w) != 0 && !covered(w) {
                InvalidateRect(w, null(), 0);
            }
        }
        // Bildrate an die Kosten anpassen: teure Bilder seltener.
        let cost = with(|e| std::mem::take(&mut e.last_cost)).unwrap_or(0);
        (cost * COST_FACTOR).clamp(MIN_FRAME_MS, MAX_FRAME_MS)
    };
    if next != interval {
        SetTimer(null_mut(), timer, next, Some(anim_proc));
        with(|e| e.interval = next);
    }
}

// ------------------------------------------------------------ Menü

// Weit über den übrigen Nummern des Leistenmenüs (Arbeitsbereiche ab 200).
const ID: usize = 900;
const ID_CATEGORY: usize = 910; // 910 = alle, 911–915: die ersten fünf Kategorien
const ID_PALETTE: usize = 920; // 920 = zufällig, 921–930
const ID_COMPLEXITY: usize = 940; // 940–942
const ID_CATEGORY_MORE: usize = 943; // 943–957: Kategorien 6–20 (950er gehören bis 959 uns)

/// Menünummer der Kategorie `i` (Index in `Category::ALL`).
fn category_id(i: usize) -> usize {
    if i < 5 {
        ID_CATEGORY + 1 + i
    } else {
        ID_CATEGORY_MORE + i - 5
    }
}

/// Kategorie zu einer Menünummer (`Some(None)` = alle).
fn category_of(id: usize) -> Option<Option<Category>> {
    match id {
        ID_CATEGORY => Some(None),
        n if (ID_CATEGORY + 1..ID_CATEGORY + 6).contains(&n) => Some(Some(Category::ALL[n - ID_CATEGORY - 1])),
        n if (ID_CATEGORY_MORE..ID_CATEGORY_MORE + Category::ALL.len() - 5).contains(&n) => Some(Some(Category::ALL[n - ID_CATEGORY_MORE + 5])),
        _ => None,
    }
}

/// Gruppen der Motivkategorien im Menü (Untermenüs, damit die Liste kurz bleibt).
fn category_groups() -> [(&'static str, &'static str, &'static [Category]); 5] {
    use Category::*;
    // Zweiter Text: mit Punkt, wenn die gewählte Kategorie in der Gruppe liegt.
    [
        (t!("Spirituell & religiös", "Spiritual & religious"), t!("Spirituell & religiös  •", "Spiritual & religious  •"), &[Catholic, Christian, Islamic, Buddhist]),
        (t!("Kultur & Erbe", "Cultural & heritage"), t!("Kultur & Erbe  •", "Cultural & heritage  •"), &[Indonesian, Japanese, Chinese]),
        (t!("Natur & Umwelt", "Nature & environment"), t!("Natur & Umwelt  •", "Nature & environment  •"), &[Botanical, Oceanic, Topographic, Celestial]),
        (t!("Kunst & Design", "Art & design movements"), t!("Kunst & Design  •", "Art & design movements  •"), &[ArtDeco, Bauhaus]),
        (t!("Architektur & Struktur", "Architectural & structural"), t!("Architektur & Struktur  •", "Architectural & structural  •"), &[Architectural, Tessellation]),
    ]
}

fn category_label(c: Category) -> &'static str {
    match c {
        Category::Geometry => t!("Abstrakte Geometrie", "Abstract geometry"),
        Category::Organic => t!("Organisch & natürlich", "Organic & natural"),
        Category::Digital => t!("Moderne Digitalkunst", "Modern digital art"),
        Category::Minimal => t!("Minimalistisch & elegant", "Minimalist & elegant"),
        Category::Experimental => t!("Experimentell", "Experimental"),
        Category::Catholic => t!("Katholisch", "Catholic"),
        Category::Christian => t!("Christlich", "Christian"),
        Category::Islamic => t!("Islamisch", "Islamic"),
        Category::Buddhist => t!("Buddhistisch & Zen", "Buddhist & Zen"),
        Category::Indonesian => t!("Indonesisches Erbe", "Indonesian heritage"),
        Category::Japanese => t!("Japanisch", "Japanese"),
        Category::Chinese => t!("Chinesisch", "Chinese"),
        Category::Botanical => t!("Botanisch", "Botanical"),
        Category::Oceanic => t!("Ozean", "Oceanic"),
        Category::Topographic => t!("Topografisch", "Topographic"),
        Category::Celestial => t!("Himmel & Sterne", "Celestial"),
        Category::ArtDeco => t!("Art déco", "Art Deco"),
        Category::Bauhaus => t!("Bauhaus", "Bauhaus"),
        Category::Architectural => t!("Architektonisch", "Architectural"),
        Category::Tessellation => t!("Parkettierung", "Tessellation"),
    }
}

fn palette_label(p: PaletteId) -> &'static str {
    match p {
        PaletteId::Dark => t!("Dunkel elegant", "Dark elegant"),
        PaletteId::Midnight => t!("Mitternachtsblau", "Midnight blue"),
        PaletteId::Graphite => t!("Graphit", "Graphite"),
        PaletteId::Warm => t!("Warm minimal", "Warm minimal"),
        PaletteId::Mono => t!("Monochrom", "Monochrome"),
        PaletteId::Pastel => t!("Pastell", "Pastel ambient"),
        PaletteId::Purple => t!("Tiefviolett", "Deep purple"),
        PaletteId::Emerald => t!("Smaragd", "Emerald"),
        PaletteId::Aurora => t!("Polarlicht", "Aurora"),
        PaletteId::Artistic => t!("Künstlerisch (aus dem Seed)", "Random artistic"),
    }
}

/// Untermenü "Generativer Hintergrund" für das Menü der Leiste.
pub fn menu(s: &Settings) -> Item<'static> {
    let locked = store::load().favorite.is_some();
    let mut v = vec![Item::Check(ID, t!("Generativer Hintergrund", "Generative background"), s.bg_enabled), Item::Sep];
    v.push(Item::Check(ID + 1, t!("Bei jedem Start neu", "Random every startup"), s.bg_random));
    v.push(Item::Check(ID + 2, t!("Beibehalten bis zur Neuerzeugung", "Persistent background"), !s.bg_random));
    v.push(if locked { Item::Label(t!("Neuen Hintergrund erzeugen (gesperrt)", "Generate new background (locked)")) } else { Item::Cmd(ID + 3, t!("Neuen Hintergrund erzeugen", "Generate new background")) });
    v.push(Item::Check(ID + 4, t!("Aktuellen Hintergrund sperren", "Lock current background"), locked));
    v.push(Item::Sep);
    let mut cats = vec![Item::Check(ID_CATEGORY, t!("Alle", "All"), s.bg_category.is_none()), Item::Sep];
    let check = |c: Category| {
        let i = Category::ALL.iter().position(|&x| x == c).unwrap_or(0);
        Item::Check(category_id(i), category_label(c), s.bg_category == Some(c))
    };
    cats.extend(Category::ALL[..5].iter().map(|&c| check(c)));
    cats.push(Item::Sep);
    for (label, marked, group) in category_groups() {
        let label = if group.iter().any(|&c| s.bg_category == Some(c)) { marked } else { label };
        cats.push(Item::Sub(label, group.iter().map(|&c| check(c)).collect()));
    }
    v.push(Item::Sub(t!("Musterkategorie", "Pattern category"), cats));
    let mut pals = vec![Item::Check(ID_PALETTE, t!("Je Bild zufällig", "Random per background"), s.bg_palette.is_none()), Item::Sep];
    pals.extend(PaletteId::ALL.iter().enumerate().map(|(i, &p)| Item::Check(ID_PALETTE + 1 + i, palette_label(p), s.bg_palette == Some(p))));
    v.push(Item::Sub(t!("Farbpalette", "Color palette"), pals));
    let labels = [t!("Niedrig", "Low"), t!("Mittel", "Medium"), t!("Hoch", "High")];
    v.push(Item::Sub(t!("Detailgrad", "Visual complexity"), Complexity::ALL.iter().enumerate().map(|(i, &c)| Item::Check(ID_COMPLEXITY + i, labels[i], s.bg_complexity == c)).collect()));
    v.push(Item::Sep);
    v.push(Item::Check(ID + 5, t!("Animation (langsam, pausiert auf Akku)", "Animation (slow, pauses on battery)"), s.bg_animate));
    v.push(Item::Check(ID + 6, t!("Sparmodus (wenig Speicher)", "Low memory mode"), s.bg_low_memory));
    v.push(Item::Check(ID + 7, t!("Weniger Bewegung", "Reduced motion"), s.bg_reduced_motion));
    Item::Sub(t!("Generativer Hintergrund", "Generative background"), v)
}

/// Menübefehl ausführen; `false`, wenn die Nummer nicht zu diesem Menü gehört.
pub unsafe fn command(id: usize) -> bool {
    use crate::settings::update;
    match id {
        ID => update(|s| s.bg_enabled = !s.bg_enabled),
        n if n == ID + 1 => update(|s| s.bg_random = true),
        n if n == ID + 2 => update(|s| s.bg_random = false),
        n if n == ID + 3 => regenerate(),
        n if n == ID + 4 => toggle_lock(),
        n if n == ID + 5 => update(|s| s.bg_animate = !s.bg_animate),
        n if n == ID + 6 => update(|s| s.bg_low_memory = !s.bg_low_memory),
        n if n == ID + 7 => update(|s| s.bg_reduced_motion = !s.bg_reduced_motion),
        n if category_of(n).is_some() => {
            let c = category_of(n).flatten();
            update(|s| s.bg_category = c);
            // Andere Kategorie: gleich ein Bild daraus zeigen (außer gesperrt).
            regenerate();
        }
        n if (ID_PALETTE..=ID_PALETTE + PaletteId::ALL.len()).contains(&n) => {
            let p = if n == ID_PALETTE { None } else { Some(PaletteId::ALL[n - ID_PALETTE - 1]) };
            update(|s| s.bg_palette = p);
        }
        n if (ID_COMPLEXITY..ID_COMPLEXITY + Complexity::ALL.len()).contains(&n) => update(|s| s.bg_complexity = Complexity::ALL[n - ID_COMPLEXITY]),
        _ => return false,
    }
    refresh();
    true
}

/// Nach einer Änderung der Einstellungen: Fenster, Timer, neu zeichnen.
unsafe fn refresh() {
    if ENGINE.with(|e| e.borrow().is_none()) {
        return;
    }
    sync_windows();
    sync_timer();
    invalidate_all();
    crate::welcome::refresh();
}

/// "Neuen Hintergrund erzeugen" (nicht bei gesperrtem Favoriten).
unsafe fn regenerate() {
    let mut saved = store::load();
    if saved.favorite.is_some() || ENGINE.with(|e| e.borrow().is_none()) {
        return;
    }
    let spec = new_spec(&crate::settings::get(), &mut saved);
    store::save(&saved);
    with(|e| {
        e.spec = spec;
        e.phase = 0.0;
    });
    log(&format!("Generativer Hintergrund neu: {}", spec.encode()));
}

/// Aktuelles Bild als Favorit sperren oder die Sperre lösen.
unsafe fn toggle_lock() {
    let mut saved = store::load();
    saved.favorite = match saved.favorite {
        Some(_) => None,
        None => with(|e| e.spec).or(saved.current),
    };
    store::save(&saved);
}
