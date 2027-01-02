//! Schnelleinstellungen (Klick auf Netz/Lautstärke/Akku): WLAN, Bluetooth,
//! Flugzeugmodus, Nachtlicht, mobiler Hotspot, Barrierefreiheit,
//! Liveuntertitel, Teilen in der Nähe, Übertragen, Projizieren,
//! Studioeffekte, geteilte Audiowiedergabe, Lautstärkeregler, Mikrofon,
//! Akkustand und Energiemodus, Einstellungen (wie bei Windows 11).
//!
//! Zweite Seiten: WLAN-Netze (verbinden, mit Kennwortabfrage, trennen;
//! `wifi.rs`), Bluetooth-Geräte (verbinden/trennen), Barrierefreiheit
//! (Lupe, Sprachausgabe, Liveuntertitel, Einrastfunktion) und Akku/Energie.
//! Die Systemaufrufe dazu stehen in `qsys.rs`.
//!
//! „>“ neben Lautstärke bzw. Mikrofon schaltet auf eine zweite Seite mit den
//! Ausgabe- bzw. Eingabegeräten um (wie „Tonausgabe auswählen“ bei Windows 11);
//! ein Klick macht das Gerät zum Standard (`audio.rs`).
//!
//! Funk-Schalter laufen über die WinRT-Radio-API auf einem eigenen Thread,
//! weil deren Aufrufe asynchron sind und den UI-Thread nicht blockieren sollen.

use std::cell::RefCell;
use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicPtr, Ordering};

use windows::Devices::Radios::{Radio, RadioKind, RadioState};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::audio::{self, Device, Flow};
use crate::status::{self, Net, Status};
use crate::util::*;

const WM_RADIOS: u32 = WM_APP + 20;
/// Bluetooth-Geräteliste fertig (liegt in `BT_RESULT`).
const WM_BTLIST: u32 = WM_APP + 21;
/// WLAN-Netzliste fertig (`wifi::take`).
const WM_NETWORKS: u32 = WM_APP + 22;
/// Enter bzw. Esc im Kennwortfeld.
const WM_PW_SUBMIT: u32 = WM_APP + 23;
const WM_PW_CANCEL: u32 = WM_APP + 24;
/// WLAN-Liste: alle so viele Takte (Sekunden) neu lesen.
const NET_EVERY: u32 = 4;
/// So viele Takte auf eine Verbindung warten.
const JOIN_TICKS: u32 = 20;
/// Höhe der Kennwortzeile unter dem gewählten Netz.
const PW_H: i32 = 44;
const WM_MOUSELEAVE: u32 = 0x02A3;
const TIMER_POLL: usize = 1;

const W: i32 = 360;
const PAD: i32 = 20;
const TILE_W: i32 = 100;
const TILE_H: i32 = 48;
/// Kachelzeilen (je drei Kacheln) und Abstand zwischen ihnen.
const TILE_ROWS: i32 = 4;
const TILE_GAP: i32 = 8;
/// Höhe des Kachelblocks samt Beschriftungen.
const TILES_H: i32 = TILE_ROWS * (TILE_H + 28) + (TILE_ROWS - 1) * TILE_GAP;
/// Breite des „>“-Teils geteilter Kacheln (Bluetooth).
const SPLIT: i32 = 30;
const FOOT: i32 = 52;
/// Zeile für Lautstärke bzw. Mikrofon.
const ROW: i32 = 40;
const ROW_GAP: i32 = 8;
/// Breite des „>“-Knopfs.
const CHEV: i32 = 32;
/// Zeile in der Geräteliste.
const DEV_ROW: i32 = 44;
/// Höchstens so viele Geräte zeigen (Fenster soll auf den Bildschirm passen).
const MAX_DEVICES: usize = 10;
const H: i32 = PAD + TILES_H + 16 + ROW + ROW_GAP + ROW + 16 + FOOT;

/// Höhe (logisch) einer Listenseite mit n Zeilen; nie kleiner als die Hauptseite.
fn list_height(n: usize) -> i32 {
    let rows = n.clamp(1, MAX_DEVICES + 2) as i32;
    (PAD + ROW + ROW_GAP + rows * DEV_ROW + 16 + FOOT).max(H)
}

// Bits für den Funkstatus.
const WIFI_PRESENT: usize = 1;
const WIFI_ON: usize = 2;
const BT_PRESENT: usize = 4;
const BT_ON: usize = 8;
const AIR_KNOWN: usize = 16;
const AIR_ON: usize = 32;
const HOT_KNOWN: usize = 64;
const HOT_ON: usize = 128;

/// Zweite Seiten der Schnelleinstellungen.
#[derive(Clone, Copy, PartialEq)]
enum Page {
    Wifi,
    /// Tonausgabe bzw. -eingabe auswählen.
    Audio(Flow),
    Bluetooth,
    Access,
    Power,
}

/// Zeilen der Barrierefreiheits-Seite: (Programm, deutsch, englisch).
/// `None` = Einrastfunktion (Systemeinstellung, kein Programm).
const ACCESS: [(Option<&str>, &str, &str); 4] = [
    (Some("Magnify.exe"), "Bildschirmlupe", "Magnifier"),
    (Some("Narrator.exe"), "Sprachausgabe", "Narrator"),
    (Some("LiveCaptions.exe"), "Liveuntertitel", "Live captions"),
    (None, "Einrastfunktion", "Sticky keys"),
];

/// Ergebnis des Bluetooth-Arbeitsthreads (Übergabe an den UI-Thread).
static BT_RESULT: std::sync::Mutex<Option<Vec<crate::qsys::BtDevice>>> = std::sync::Mutex::new(None);

static HWND_QUICK: AtomicPtr<c_void> = AtomicPtr::new(null_mut());

fn hwnd() -> HWND {
    HWND_QUICK.load(Ordering::Relaxed)
}

/// Schnelleinstellungen offen?
pub fn visible() -> bool {
    let h = hwnd();
    unsafe { !h.is_null() && IsWindowVisible(h) != 0 }
}

#[derive(Clone, Copy, PartialEq)]
enum Act {
    Wifi,
    Bluetooth,
    /// „>“ der Bluetooth-Kachel: Geräteliste.
    BtPage,
    /// „>“ der WLAN-Kachel: Netzliste.
    WifiList,
    /// Netz i verbinden (bzw. Kennwort abfragen).
    Network(usize),
    /// Verbundenes Netz i trennen.
    Disconnect(usize),
    /// „Verbinden“ neben dem Kennwortfeld.
    PwSubmit,
    Airplane,
    NightLight,
    Hotspot,
    /// Barrierefreiheits-Seite öffnen.
    Access,
    Captions,
    Nearby,
    Cast,
    Studio,
    SharedAudio,
    /// Zeile i der Barrierefreiheits-Seite umschalten.
    AccessRow(usize),
    /// Bluetooth-Gerät i verbinden/trennen.
    BtDevice(usize),
    /// Energiemodus i (`qsys::PowerMode::ALL`).
    PowerMode(usize),
    Project,
    Mute,
    Slider,
    Settings,
    Battery,
    /// „>“ neben Lautstärke bzw. Mikrofon: Geräteliste öffnen.
    List(Flow),
    MicMute,
    /// Zurück von der Geräteliste.
    Back,
    /// Gerät Nr. i der offenen Liste zum Standard machen.
    Device(usize),
    /// „Weitere Lautstärkeeinstellungen“ unten auf der Geräteseite.
    MoreSound,
}

struct State {
    dpi: u32,
    fonts: Option<(HFONT, HFONT, HFONT)>, // normal, small, icons
    radios: Option<usize>,
    status: Option<Status>,
    /// Offene zweite Seite (None = Hauptseite).
    page: Option<Page>,
    night: bool,
    /// Teilen in der Nähe: 0 aus, 1 eigene Geräte, 2 alle.
    nearby: u32,
    captions: bool,
    access: [bool; 4],
    /// Gekoppelte Bluetooth-Geräte (None = wird gelesen).
    bt: Option<Vec<crate::qsys::BtDevice>>,
    /// Gerät, das gerade verbunden/getrennt wird.
    bt_busy: Option<usize>,
    /// Sichtbare WLAN-Netze (None = wird gelesen).
    networks: Option<Vec<crate::wifi::Network>>,
    /// Netz, mit dem gerade verbunden wird, Takte seitdem, mit neuem Profil?
    joining: Option<(crate::wifi::Network, u32, bool)>,
    /// Verbindung zu diesem Netz kam nicht zustande (Hinweis in der Liste).
    join_failed: Option<String>,
    /// Kennwortabfrage offen für Netz i; Kennwort zu kurz/lang?
    pw_for: Option<usize>,
    pw_error: bool,
    /// Takte seit Öffnen der Netzseite.
    ticks: u32,
    power: Option<crate::qsys::PowerMode>,
    battery: Option<(u8, bool, Option<u32>, bool)>,
    devices: Vec<Device>,
    /// Mikrofon stumm? None = kein Aufnahmegerät.
    mic: Option<bool>,
    mic_name: Option<String>,
    /// Aktuelle Fensterhöhe (logisch).
    height: i32,
    mouse: (i32, i32),
    tracking: bool,
    dragging: bool,
    track: RECT,
    hits: Vec<(RECT, Act)>,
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

// ------------------------------------------------------------- Funk

fn query_radios() {
    worker(|| {});
}

/// `f` auf einem kurzlebigen Arbeitsthread (COM/WinRT blockieren), danach
/// alle Funk-Zustände neu lesen und an das Fenster melden.
fn worker(f: impl FnOnce() + Send + 'static) {
    let target = hwnd() as isize;
    std::thread::spawn(move || unsafe {
        let _com = crate::util::ComGuard::mta();
        f();
        PostMessageW(target as HWND, WM_RADIOS, all_bits(), 0);
    });
}

/// WLAN/Bluetooth, Flugzeugmodus und Hotspot als Bits (Arbeitsthread).
fn all_bits() -> usize {
    let mut bits = radio_bits().unwrap_or(0);
    if let Some(on) = crate::qsys::airplane() {
        bits |= AIR_KNOWN | if on { AIR_ON } else { 0 };
    }
    if let Some(on) = crate::qsys::hotspot() {
        bits |= HOT_KNOWN | if on { HOT_ON } else { 0 };
    }
    bits
}

/// Bluetooth-Geräte lesen (Arbeitsthread), nach `delay` (Verbindungsaufbau).
fn query_bt(delay: u64) {
    let target = hwnd() as isize;
    std::thread::spawn(move || unsafe {
        let _com = crate::util::ComGuard::mta();
        if delay > 0 {
            std::thread::sleep(std::time::Duration::from_millis(delay));
        }
        let list = crate::qsys::bt_devices();
        if let Ok(mut r) = BT_RESULT.lock() {
            *r = Some(list);
        }
        PostMessageW(target as HWND, WM_BTLIST, 0, 0);
    });
}

/// Schnell lesbare Zustände (Registry, Prozessliste, Einstellungen).
unsafe fn read_local() {
    let night = crate::settings::get().night_light;
    let nearby = crate::qsys::nearby();
    let mut access = [false; 4];
    for (i, (exe, _, _)) in ACCESS.iter().enumerate() {
        access[i] = match exe {
            Some(e) => crate::qsys::running(e),
            None => crate::qsys::sticky_keys(),
        };
    }
    with(|st| {
        st.night = night;
        st.nearby = nearby;
        st.captions = access[2];
        st.access = access;
    });
}

fn radio_bits() -> windows::core::Result<usize> {
    let radios = Radio::GetRadiosAsync()?.get()?;
    let mut bits = 0;
    for i in 0..radios.Size()? {
        let r = radios.GetAt(i)?;
        let on = r.State()? == RadioState::On;
        match r.Kind()? {
            RadioKind::WiFi => bits |= WIFI_PRESENT | if on { WIFI_ON } else { 0 },
            RadioKind::Bluetooth => bits |= BT_PRESENT | if on { BT_ON } else { 0 },
            _ => {}
        }
    }
    Ok(bits)
}

fn toggle_radio(kind: RadioKind) {
    worker(move || {
        let _ = (|| -> windows::core::Result<()> {
            Radio::RequestAccessAsync()?.get()?;
            let radios = Radio::GetRadiosAsync()?.get()?;
            for i in 0..radios.Size()? {
                let r = radios.GetAt(i)?;
                if r.Kind()? == kind {
                    let next = if r.State()? == RadioState::On { RadioState::Off } else { RadioState::On };
                    r.SetStateAsync(next)?.get()?;
                }
            }
            Ok(())
        })();
    });
}

// ----------------------------------------------------------- Zeichnen

const LINE: u32 = DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS;
const CENTER: u32 = DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS;

unsafe fn tile(st: &mut State, dc: HDC, fonts: (HFONT, HFONT, HFONT), x: i32, y: i32, glyph: &str, label: &str, on: bool, enabled: bool, act: Act) {
    let d = st.dpi;
    let r = RECT { left: x, top: y, right: x + px(d, TILE_W), bottom: y + px(d, TILE_H) };
    let hov = enabled && inside(&r, st.mouse.0, st.mouse.1);
    let bg = match (on, hov) {
        (true, false) => accent(),
        (true, true) => pal().accent_hover(),
        (false, false) => pal().hover,
        (false, true) => pal().active,
    };
    round(dc, &r, bg, px(d, 8));
    let fg = if !enabled { pal().dim } else if on { pal().on_accent } else { pal().text };
    text(dc, glyph, &r, fonts.2, fg, CENTER);
    let lr = RECT { left: r.left - px(d, 4), top: r.bottom + px(d, 4), right: r.right + px(d, 4), bottom: r.bottom + px(d, 24) };
    text(dc, label, &lr, fonts.1, if enabled { pal().text } else { pal().dim }, CENTER);
    if enabled {
        st.hits.push((r, act));
    }
}

/// Kachel mit „>“-Teil rechts (wie Bluetooth bei Windows 11): links schaltet
/// `act`, rechts öffnet `page`.
#[allow(clippy::too_many_arguments)]
unsafe fn split_tile(st: &mut State, dc: HDC, fonts: (HFONT, HFONT, HFONT), x: i32, y: i32, glyph: &str, label: &str, on: bool, enabled: bool, act: Act, page: Act) {
    let d = st.dpi;
    tile(st, dc, fonts, x, y, glyph, label, on, enabled, act);
    let r = RECT { left: x + px(d, TILE_W - SPLIT), top: y, right: x + px(d, TILE_W), bottom: y + px(d, TILE_H) };
    let fg = if on { pal().on_accent } else { pal().text };
    fill(dc, &RECT { left: r.left, top: r.top + px(d, 10), right: r.left + 1, bottom: r.bottom - px(d, 10) }, if on { pal().on_accent } else { pal().dim });
    text(dc, "\u{E76C}", &r, fonts.1, fg, CENTER);
    // Nach der Kachel eingetragen: gewinnt beim Treffertest (`rev()`).
    st.hits.push((r, page));
}

/// Kippschalter wie in Windows 11 (an: Akzentfläche, Knopf rechts).
unsafe fn switch(dc: HDC, d: u32, right: i32, cy: i32, on: bool) {
    let (w, h) = (px(d, 40), px(d, 20));
    let r = RECT { left: right - w, top: cy - h / 2, right, bottom: cy + h / 2 };
    let k = px(d, 6);
    if on {
        round(dc, &r, accent(), h);
        let kx = r.right - h / 2;
        round(dc, &RECT { left: kx - k, top: cy - k, right: kx + k, bottom: cy + k }, pal().on_accent, 2 * k);
    } else {
        outline(dc, &r, pal().text, h);
        let kx = r.left + h / 2;
        round(dc, &RECT { left: kx - k + 1, top: cy - k + 1, right: kx + k - 1, bottom: cy + k - 1 }, pal().text, 2 * k);
    }
}

/// Runder Knopf mit Symbol (Hover-Hintergrund), als Trefferfläche eingetragen.
unsafe fn icon_button(st: &mut State, dc: HDC, font: HFONT, r: RECT, glyph: &str, color: COLORREF, act: Act) {
    if inside(&r, st.mouse.0, st.mouse.1) {
        round(dc, &r, pal().hover, px(st.dpi, 6));
    }
    text(dc, glyph, &r, font, color, CENTER);
    st.hits.push((r, act));
}

unsafe fn draw(st: &mut State, dc: HDC, w: i32, h: i32) {
    let Some(fonts) = st.fonts else { return };
    st.hits.clear();
    fill(dc, &RECT { left: 0, top: 0, right: w, bottom: h }, pal().bg);
    match st.page {
        Some(Page::Audio(flow)) => draw_list(st, dc, fonts, w, flow),
        Some(Page::Bluetooth) => draw_bt(st, dc, fonts, w),
        Some(Page::Access) => draw_access(st, dc, fonts, w),
        Some(Page::Power) => draw_power(st, dc, fonts, w),
        Some(Page::Wifi) => draw_networks(st, dc, fonts, w),
        None => draw_main(st, dc, fonts, w),
    }
    draw_footer(st, dc, fonts, w, h);
}

/// Kopf einer zweiten Seite: Zurück und Überschrift. Gibt die erste Zeile (y) zurück.
unsafe fn page_header(st: &mut State, dc: HDC, fonts: (HFONT, HFONT, HFONT), w: i32, title: &str) -> i32 {
    let d = st.dpi;
    let x0 = px(d, PAD);
    let y = px(d, PAD);
    let back = RECT { left: x0 - px(d, 6), top: y, right: x0 - px(d, 6) + px(d, CHEV), bottom: y + px(d, ROW) };
    icon_button(st, dc, fonts.2, back, "\u{E72B}", pal().text, Act::Back);
    text(dc, title, &RECT { left: back.right + px(d, 8), top: y, right: w - x0, bottom: y + px(d, ROW) }, fonts.0, pal().text, LINE);
    y + px(d, ROW + ROW_GAP)
}

/// Zeile einer Listenseite (mit Hover), als Trefferfläche eingetragen.
unsafe fn list_row(st: &mut State, dc: HDC, w: i32, ry: i32, act: Act) -> RECT {
    let d = st.dpi;
    let x0 = px(d, PAD);
    let r = RECT { left: x0 - px(d, 6), top: ry, right: w - x0 + px(d, 6), bottom: ry + px(d, DEV_ROW - 4) };
    if inside(&r, st.mouse.0, st.mouse.1) {
        round(dc, &r, pal().active, px(d, 6));
    }
    st.hits.push((r, act));
    r
}

/// Bluetooth-Seite: Schalter oben, gekoppelte Geräte mit Verbindungsstatus.
unsafe fn draw_bt(st: &mut State, dc: HDC, fonts: (HFONT, HFONT, HFONT), w: i32) {
    let d = st.dpi;
    let x0 = px(d, PAD);
    let y = px(d, PAD);
    let bits = st.radios.unwrap_or(0);
    let on = bits & BT_ON != 0;
    let mut ry = page_header(st, dc, fonts, w, "Bluetooth");
    // Funk-Schalter rechts in der Kopfzeile.
    let sw = RECT { left: w - x0 - px(d, 48), top: y, right: w - x0, bottom: y + px(d, ROW) };
    switch(dc, d, sw.right, (sw.top + sw.bottom) / 2, on);
    st.hits.push((sw, Act::Bluetooth));
    let msg = if bits & BT_PRESENT == 0 && st.radios.is_some() {
        Some(t!("Kein Bluetooth-Adapter", "No Bluetooth adapter"))
    } else if !on {
        Some(t!("Bluetooth ist aus", "Bluetooth is off"))
    } else {
        match &st.bt {
            None => Some(t!("Geräte werden gesucht …", "Looking for devices…")),
            Some(v) if v.is_empty() => Some(t!("Keine gekoppelten Geräte", "No paired devices")),
            Some(_) => None,
        }
    };
    if let Some(m) = msg {
        text(dc, m, &RECT { left: x0, top: ry, right: w - x0, bottom: ry + px(d, DEV_ROW) }, fonts.0, pal().dim, LINE);
        return;
    }
    let rows: Vec<(String, bool, bool)> = st.bt.iter().flatten().take(MAX_DEVICES).map(|b| (b.name.clone(), b.connected, b.audio)).collect();
    let busy = st.bt_busy;
    for (i, (name, connected, audio)) in rows.into_iter().enumerate() {
        let r = list_row(st, dc, w, ry, Act::BtDevice(i));
        let ir = RECT { left: r.left + px(d, 8), right: r.left + px(d, 40), ..r };
        text(dc, if audio { "\u{E7F6}" } else { "\u{E702}" }, &ir, fonts.2, if connected { accent() } else { pal().text }, CENTER);
        let mid = (r.top + r.bottom) / 2;
        let nr = RECT { left: ir.right + px(d, 8), top: r.top + px(d, 2), right: r.right - px(d, 8), bottom: mid + px(d, 2) };
        text(dc, &name, &nr, fonts.0, pal().text, LINE);
        let status = if busy == Some(i) {
            if connected { t!("Wird getrennt …", "Disconnecting…") } else { t!("Wird verbunden …", "Connecting…") }
        } else if connected {
            t!("Verbunden", "Connected")
        } else {
            t!("Gekoppelt", "Paired")
        };
        text(dc, status, &RECT { top: mid, bottom: r.bottom - px(d, 2), ..nr }, fonts.1, pal().dim, LINE);
        ry += px(d, DEV_ROW);
    }
}

/// Oberkante der Netzzeile i (unter einer offenen Kennwortzeile verschoben).
fn net_row_top(d: u32, i: usize, pw_for: Option<usize>) -> i32 {
    let shift = pw_for.is_some_and(|p| i > p) as i32 * PW_H;
    px(d, PAD + ROW + ROW_GAP + i as i32 * DEV_ROW + shift)
}

/// Netzseite: Netze mit Signal, Schloss und Zustand; Kennwortzeile unter dem
/// gewählten Netz (das Eingabefeld ist ein echtes EDIT-Fenster darüber).
unsafe fn draw_networks(st: &mut State, dc: HDC, fonts: (HFONT, HFONT, HFONT), w: i32) {
    let d = st.dpi;
    let x0 = px(d, PAD);
    let ry = page_header(st, dc, fonts, w, t!("WLAN", "Wi-Fi"));
    let empty = RECT { left: x0, top: ry, right: w - x0, bottom: ry + px(d, DEV_ROW) };
    if st.radios.is_some_and(|b| b & WIFI_ON == 0) {
        text(dc, t!("WLAN ist ausgeschaltet", "Wi-Fi is turned off"), &empty, fonts.0, pal().dim, LINE);
        return;
    }
    let rows: Vec<(String, u32, bool, bool)> = match &st.networks {
        None => {
            text(dc, t!("Suche Netzwerke …", "Looking for networks…"), &empty, fonts.0, pal().dim, LINE);
            return;
        }
        Some(v) if v.is_empty() => {
            text(dc, t!("Keine Netzwerke gefunden", "No networks found"), &empty, fonts.0, pal().dim, LINE);
            return;
        }
        Some(v) => v.iter().take(MAX_DEVICES).map(|n| (n.ssid.clone(), n.signal, n.secured, n.connected)).collect(),
    };
    let joining = st.joining.as_ref().map(|(n, _, _)| n.ssid.clone());
    let (pw_for, pw_error) = (st.pw_for, st.pw_error);
    for (i, (ssid, signal, secured, connected)) in rows.into_iter().enumerate() {
        let top = net_row_top(d, i, pw_for);
        let r = RECT { left: x0 - px(d, 6), top, right: w - x0 + px(d, 6), bottom: top + px(d, DEV_ROW - 4) };
        let hov = inside(&r, st.mouse.0, st.mouse.1);
        if hov || connected || pw_for == Some(i) {
            round(dc, &RECT { bottom: if pw_for == Some(i) { r.bottom + px(d, PW_H) } else { r.bottom }, ..r }, if hov && !connected { pal().active } else { pal().hover }, px(d, 6));
        }
        if connected {
            let m = (r.top + r.bottom) / 2;
            round(dc, &RECT { left: r.left + px(d, 2), top: m - px(d, 8), right: r.left + px(d, 5), bottom: m + px(d, 8) }, accent(), px(d, 3));
        }
        let ir = RECT { left: r.left + px(d, 8), right: r.left + px(d, 40), ..r };
        text(dc, crate::wifi::glyph(signal), &ir, fonts.2, pal().text, CENTER);
        if secured {
            // Kleines Schloss unten rechts am Signalsymbol.
            let lr = RECT { left: ir.right - px(d, 14), top: r.top + px(d, 18), right: ir.right + px(d, 2), bottom: r.bottom - px(d, 2) };
            text(dc, "\u{E72E}", &lr, fonts.1, pal().subtext, CENTER);
        }
        let mut right = r.right - px(d, 8);
        if connected {
            // „Trennen“ als eigener Knopf, damit ein Klick auf die Zeile nicht trennt.
            let label = t!("Trennen", "Disconnect");
            let tw = text_width(dc, label, fonts.1) + px(d, 20);
            let b = RECT { left: r.right - px(d, 6) - tw, top: r.top + px(d, 6), right: r.right - px(d, 6), bottom: r.bottom - px(d, 6) };
            round(dc, &b, if inside(&b, st.mouse.0, st.mouse.1) { pal().active } else { pal().border }, px(d, 4));
            text(dc, label, &b, fonts.1, pal().text, CENTER);
            st.hits.push((b, Act::Disconnect(i)));
            right = b.left - px(d, 6);
        }
        let status = if connected {
            Some(t!("Verbunden", "Connected"))
        } else if joining.as_deref() == Some(ssid.as_str()) {
            Some(t!("Verbinde …", "Connecting…"))
        } else if st.join_failed.as_deref() == Some(ssid.as_str()) {
            Some(t!("Keine Verbindung – Kennwort prüfen", "Couldn't connect – check the password"))
        } else if pw_for == Some(i) {
            Some(if pw_error { t!("Kennwort: 8 bis 63 Zeichen", "Password: 8 to 63 characters") } else { t!("Netzwerkkennwort eingeben", "Enter the network security key") })
        } else {
            None
        };
        let tr = RECT { left: ir.right + px(d, 8), right, ..r };
        match status {
            Some(sub) => {
                let mid = (r.top + r.bottom) / 2;
                text(dc, &ssid, &RECT { bottom: mid + px(d, 2), ..tr }, fonts.0, pal().text, DT_LEFT | DT_BOTTOM | DT_SINGLELINE | DT_END_ELLIPSIS);
                let c = if pw_error && pw_for == Some(i) { pal().error() } else { pal().subtext };
                text(dc, sub, &RECT { top: mid + px(d, 2), ..tr }, fonts.1, c, DT_LEFT | DT_TOP | DT_SINGLELINE | DT_END_ELLIPSIS);
            }
            None => text(dc, &ssid, &tr, fonts.0, pal().text, LINE),
        }
        if !connected {
            st.hits.push((r, Act::Network(i)));
        }
        if pw_for == Some(i) {
            // Feldhintergrund (das EDIT liegt darin) und „Verbinden“.
            let (f, b) = pw_rects(d, w, top);
            round(dc, &RECT { left: f.left - px(d, 6), top: f.top - px(d, 4), right: f.right + px(d, 6), bottom: f.bottom + px(d, 4) }, pal().active, px(d, 4));
            round(dc, &b, if inside(&b, st.mouse.0, st.mouse.1) { pal().accent_hover() } else { accent() }, px(d, 4));
            text(dc, t!("Verbinden", "Connect"), &b, fonts.1, pal().on_accent, CENTER);
            st.hits.push((b, Act::PwSubmit));
        }
    }
}

/// Eingabefeld und „Verbinden“-Knopf der Kennwortzeile unter der Netzzeile `top`.
fn pw_rects(d: u32, w: i32, top: i32) -> (RECT, RECT) {
    let x0 = px(d, PAD);
    let y = top + px(d, DEV_ROW - 4) + px(d, 8);
    let h = px(d, 24);
    let b = RECT { left: w - x0 - px(d, 90), top: y - px(d, 2), right: w - x0, bottom: y + h + px(d, 2) };
    let f = RECT { left: x0 + px(d, 40), top: y, right: b.left - px(d, 14), bottom: y + h };
    (f, b)
}

/// Barrierefreiheit: Lupe, Sprachausgabe, Liveuntertitel, Einrastfunktion.
unsafe fn draw_access(st: &mut State, dc: HDC, fonts: (HFONT, HFONT, HFONT), w: i32) {
    let d = st.dpi;
    let mut ry = page_header(st, dc, fonts, w, t!("Barrierefreiheit", "Accessibility"));
    let glyphs = ["\u{E71E}", "\u{E7F4}", "\u{ED1E}", "\u{E765}"];
    for (i, (_, de, en)) in ACCESS.iter().enumerate() {
        let r = list_row(st, dc, w, ry, Act::AccessRow(i));
        let ir = RECT { left: r.left + px(d, 8), right: r.left + px(d, 40), ..r };
        text(dc, glyphs[i], &ir, fonts.2, pal().text, CENTER);
        text(dc, if crate::i18n::en() { en } else { de }, &RECT { left: ir.right + px(d, 8), right: r.right - px(d, 56), ..r }, fonts.0, pal().text, LINE);
        switch(dc, d, r.right - px(d, 8), (r.top + r.bottom) / 2, st.access[i]);
        ry += px(d, DEV_ROW);
    }
}

/// Akku und Energiemodus.
unsafe fn draw_power(st: &mut State, dc: HDC, fonts: (HFONT, HFONT, HFONT), w: i32) {
    let d = st.dpi;
    let x0 = px(d, PAD);
    let mut ry = page_header(st, dc, fonts, w, t!("Akku und Energie", "Power & battery"));
    if let Some((p, charging, left, saver)) = st.battery {
        let r = RECT { left: x0, top: ry, right: w - x0, bottom: ry + px(d, DEV_ROW) };
        text(dc, &status::battery_glyph(p, charging), &RECT { right: x0 + px(d, 32), ..r }, fonts.2, pal().text, LINE);
        let mut line = format!("{p} %");
        if charging {
            line.push_str(&tf!(" · lädt", " · charging"));
        } else if let Some(m) = left {
            line.push_str(&tf!(" · noch {} h {} min", " · {} h {} min left", m / 60, m % 60));
        }
        if saver {
            line.push_str(&tf!(" · Energiesparen an", " · energy saver on"));
        }
        text(dc, &line, &RECT { left: x0 + px(d, 36), ..r }, fonts.0, pal().text, LINE);
        ry += px(d, DEV_ROW);
    }
    text(dc, t!("Energiemodus", "Power mode"), &RECT { left: x0, top: ry, right: w - x0, bottom: ry + px(d, ROW) }, fonts.1, pal().dim, LINE);
    ry += px(d, ROW);
    for (i, m) in crate::qsys::PowerMode::ALL.into_iter().enumerate() {
        let r = list_row(st, dc, w, ry, Act::PowerMode(i));
        let cur = st.power == Some(m);
        if cur {
            let mid = (r.top + r.bottom) / 2;
            round(dc, &RECT { left: r.left + px(d, 2), top: mid - px(d, 8), right: r.left + px(d, 5), bottom: mid + px(d, 8) }, accent(), px(d, 3));
            text(dc, "\u{E73E}", &RECT { left: r.right - px(d, 36), right: r.right - px(d, 4), ..r }, fonts.2, pal().text, CENTER);
        }
        text(dc, m.label(), &RECT { left: r.left + px(d, 16), right: r.right - px(d, 40), ..r }, fonts.0, pal().text, LINE);
        ry += px(d, DEV_ROW);
    }
    if st.power.is_none() {
        text(dc, t!("Energiemodus hier nicht verfügbar", "Power mode not available here"), &RECT { left: x0, top: ry, right: w - x0, bottom: ry + px(d, ROW) }, fonts.1, pal().dim, LINE);
    }
}

/// Geräteseite: Zurück, Überschrift, Geräte mit Symbol und Haken am Standard.
unsafe fn draw_list(st: &mut State, dc: HDC, fonts: (HFONT, HFONT, HFONT), w: i32, flow: Flow) {
    let d = st.dpi;
    let x0 = px(d, PAD);
    let title = match flow {
        Flow::Output => t!("Tonausgabe auswählen", "Select a sound output"),
        Flow::Input => t!("Toneingabe auswählen", "Select a sound input"),
    };
    let mut ry = page_header(st, dc, fonts, w, title);
    if st.devices.is_empty() {
        let r = RECT { left: x0, top: ry, right: w - x0, bottom: ry + px(d, DEV_ROW) };
        text(dc, t!("Keine Geräte gefunden", "No devices found"), &r, fonts.0, pal().dim, LINE);
        return;
    }
    let rows: Vec<(String, &'static str, bool)> = st.devices.iter().take(MAX_DEVICES).map(|dv| (dv.name.clone(), audio::glyph(dv.kind), dv.default)).collect();
    for (i, (name, glyph, default)) in rows.into_iter().enumerate() {
        let r = RECT { left: x0 - px(d, 6), top: ry, right: w - x0 + px(d, 6), bottom: ry + px(d, DEV_ROW - 4) };
        let hov = inside(&r, st.mouse.0, st.mouse.1);
        if hov || default {
            round(dc, &r, if hov { pal().active } else { pal().hover }, px(d, 6));
        }
        if default {
            // Akzentstrich links wie bei Windows.
            let m = (r.top + r.bottom) / 2;
            round(dc, &RECT { left: r.left + px(d, 2), top: m - px(d, 8), right: r.left + px(d, 5), bottom: m + px(d, 8) }, accent(), px(d, 3));
        }
        let ir = RECT { left: r.left + px(d, 8), right: r.left + px(d, 40), ..r };
        text(dc, glyph, &ir, fonts.2, pal().text, CENTER);
        let check = RECT { left: r.right - px(d, 36), right: r.right - px(d, 4), ..r };
        if default {
            text(dc, "\u{E73E}", &check, fonts.2, pal().text, CENTER);
        }
        text(dc, &name, &RECT { left: ir.right + px(d, 8), right: check.left - px(d, 4), ..r }, fonts.0, pal().text, LINE);
        st.hits.push((r, Act::Device(i)));
        ry += px(d, DEV_ROW);
    }
}

unsafe fn draw_main(st: &mut State, dc: HDC, fonts: (HFONT, HFONT, HFONT), w: i32) {
    let d = st.dpi;
    let s = st.status.clone().unwrap_or(Status { net: Net::Offline, volume: 0.0, muted: true, battery: None });
    let bits = st.radios.unwrap_or(0);

    // Kacheln
    let gap = (w - 2 * px(d, PAD) - 3 * px(d, TILE_W)) / 2;
    let y = px(d, PAD);
    let x0 = px(d, PAD);
    let wifi_label = match &s.net {
        Net::Wifi(_, ssid) if !ssid.is_empty() => ssid.clone(),
        _ => t!("WLAN", "Wi-Fi").to_string(),
    };
    let known = st.radios.is_some();
    let col = |i: i32| x0 + i * (px(d, TILE_W) + gap);
    let row = |i: i32| y + i * px(d, TILE_H + 28 + TILE_GAP);
    split_tile(st, dc, fonts, col(0), row(0), "\u{E701}", &wifi_label, bits & WIFI_ON != 0, !known || bits & WIFI_PRESENT != 0, Act::Wifi, Act::WifiList);
    split_tile(st, dc, fonts, col(1), row(0), "\u{E702}", "Bluetooth", bits & BT_ON != 0, !known || bits & BT_PRESENT != 0, Act::Bluetooth, Act::BtPage);
    tile(st, dc, fonts, col(2), row(0), "\u{E709}", t!("Flugzeugmodus", "Airplane mode"), bits & AIR_ON != 0, !known || bits & AIR_KNOWN != 0, Act::Airplane);
    tile(st, dc, fonts, col(0), row(1), "\u{E708}", t!("Nachtlicht", "Night light"), st.night, true, Act::NightLight);
    tile(st, dc, fonts, col(1), row(1), "\u{E704}", t!("Mobiler Hotspot", "Mobile hotspot"), bits & HOT_ON != 0, !known || bits & HOT_KNOWN != 0, Act::Hotspot);
    tile(st, dc, fonts, col(2), row(1), "\u{E776}", t!("Barrierefreiheit", "Accessibility"), st.access.iter().any(|a| *a), true, Act::Access);
    tile(st, dc, fonts, col(0), row(2), "\u{ED1E}", t!("Liveuntertitel", "Live captions"), st.captions, true, Act::Captions);
    tile(st, dc, fonts, col(1), row(2), "\u{E72D}", t!("Teilen in der Nähe", "Nearby sharing"), st.nearby > 0, true, Act::Nearby);
    tile(st, dc, fonts, col(2), row(2), "\u{EC15}", t!("Übertragen", "Cast"), false, true, Act::Cast);
    tile(st, dc, fonts, col(0), row(3), "\u{EBC6}", t!("Projizieren", "Project"), false, true, Act::Project);
    tile(st, dc, fonts, col(1), row(3), "\u{E714}", t!("Studioeffekte", "Studio effects"), false, true, Act::Studio);
    tile(st, dc, fonts, col(2), row(3), "\u{E7F5}", t!("Geteilte Audiowiedergabe", "Shared audio"), false, true, Act::SharedAudio);

    // Lautstärke
    let vy = y + px(d, TILES_H + 16);
    let mute = RECT { left: x0, top: vy, right: x0 + px(d, ROW), bottom: vy + px(d, ROW) };
    icon_button(st, dc, fonts.2, mute, status::volume_glyph(s.volume, s.muted), pal().text, Act::Mute);
    let chev = RECT { left: w - px(d, PAD + CHEV), top: vy, right: w - px(d, PAD), bottom: vy + px(d, ROW) };
    icon_button(st, dc, fonts.2, chev, "\u{E76C}", pal().text, Act::List(Flow::Output));
    let pct = RECT { left: chev.left - px(d, 40), top: vy, right: chev.left - px(d, 4), bottom: vy + px(d, ROW) };
    text(dc, &format!("{}", (s.volume * 100.0).round() as i32), &pct, fonts.0, pal().text, DT_RIGHT | DT_VCENTER | DT_SINGLELINE);
    let track = RECT { left: mute.right + px(d, 12), top: vy, right: pct.left - px(d, 12), bottom: vy + px(d, ROW) };
    st.track = track;
    let cy = (track.top + track.bottom) / 2;
    let th = px(d, 4).max(2);
    round(dc, &RECT { left: track.left, top: cy - th / 2, right: track.right, bottom: cy + th / 2 }, pal().dim, th);
    let v = if s.muted { 0.0 } else { s.volume };
    let kx = track.left + ((track.right - track.left) as f32 * v) as i32;
    round(dc, &RECT { left: track.left, top: cy - th / 2, right: kx, bottom: cy + th / 2 }, accent(), th);
    let k = px(d, 10);
    round(dc, &RECT { left: kx - k, top: cy - k, right: kx + k, bottom: cy + k }, pal().gray(69), 2 * k);
    let ki = px(d, if st.dragging { 7 } else { 5 });
    round(dc, &RECT { left: kx - ki, top: cy - ki, right: kx + ki, bottom: cy + ki }, accent(), 2 * ki);
    st.hits.push((track, Act::Slider));

    // Mikrofon: Stummschalter, Name des Standardgeräts, „>“ zur Liste.
    let my = vy + px(d, ROW + ROW_GAP);
    let mic = RECT { left: x0, top: my, right: x0 + px(d, ROW), bottom: my + px(d, ROW) };
    match st.mic {
        Some(muted) => {
            if muted {
                round(dc, &mic, pal().active, px(d, 6));
            }
            icon_button(st, dc, fonts.2, mic, if muted { "\u{EC54}" } else { "\u{E720}" }, pal().text, Act::MicMute);
        }
        None => text(dc, "\u{E720}", &mic, fonts.2, pal().dim, CENTER),
    }
    let mchev = RECT { left: w - px(d, PAD + CHEV), top: my, right: w - px(d, PAD), bottom: my + px(d, ROW) };
    let label = RECT { left: mic.right + px(d, 12), top: my, right: mchev.left - px(d, 4), bottom: my + px(d, ROW) };
    let name = match (&st.mic_name, st.mic) {
        (_, None) => t!("Kein Mikrofon", "No microphone").to_string(),
        (Some(n), Some(true)) => tf!("{n} (stumm)", "{n} (muted)"),
        (Some(n), Some(false)) => n.clone(),
        (None, Some(_)) => t!("Mikrofon", "Microphone").to_string(),
    };
    text(dc, &name, &label, fonts.1, if st.mic.is_some() { pal().text } else { pal().dim }, LINE);
    // Name und „>“ öffnen beide die Liste.
    st.hits.push((label, Act::List(Flow::Input)));
    icon_button(st, dc, fonts.2, mchev, "\u{E76C}", pal().text, Act::List(Flow::Input));
}

unsafe fn draw_footer(st: &mut State, dc: HDC, fonts: (HFONT, HFONT, HFONT), w: i32, h: i32) {
    let d = st.dpi;
    let s = st.status.clone().unwrap_or(Status { net: Net::Offline, volume: 0.0, muted: true, battery: None });
    let foot = RECT { left: 0, top: h - px(d, FOOT), right: w, bottom: h };
    fill(dc, &foot, pal().panel);
    fill(dc, &RECT { bottom: foot.top + 1, ..foot }, pal().border);
    if let Some(page) = st.page {
        let r = RECT { left: px(d, PAD - 6), top: foot.top + px(d, 8), right: w - px(d, PAD + 44), bottom: h - px(d, 8) };
        if inside(&r, st.mouse.0, st.mouse.1) {
            round(dc, &r, pal().hover, px(d, 6));
        }
        let label = match page {
            Page::Audio(_) => t!("Weitere Lautstärkeeinstellungen", "More volume settings"),
            Page::Bluetooth => t!("Weitere Bluetooth-Einstellungen", "More Bluetooth settings"),
            Page::Wifi => t!("Weitere WLAN-Einstellungen", "More Wi-Fi settings"),
            Page::Access => t!("Weitere Einstellungen für Barrierefreiheit", "More accessibility settings"),
            Page::Power => t!("Einstellungen für Akku und Energie", "Power & battery settings"),
        };
        text(dc, label, &RECT { left: r.left + px(d, 8), ..r }, fonts.0, pal().text, LINE);
        st.hits.push((r, Act::MoreSound));
    } else if let Some((p, charging)) = s.battery {
        let br = RECT { left: px(d, PAD - 6), top: foot.top + px(d, 8), right: px(d, PAD + 110), bottom: h - px(d, 8) };
        if inside(&br, st.mouse.0, st.mouse.1) {
            round(dc, &br, pal().hover, px(d, 6));
        }
        text(dc, &status::battery_glyph(p, charging), &RECT { left: br.left + px(d, 8), ..br }, fonts.2, pal().text, LINE);
        let label = if charging { tf!("{p} % · lädt", "{p}% · charging") } else { format!("{p} %") };
        text(dc, &label, &RECT { left: br.left + px(d, 34), ..br }, fonts.0, pal().text, LINE);
        st.hits.push((br, Act::Battery));
    } else {
        // Ohne Akku: Energiemodus trotzdem erreichbar.
        let br = RECT { left: px(d, PAD - 6), top: foot.top + px(d, 8), right: px(d, PAD + 110), bottom: h - px(d, 8) };
        if inside(&br, st.mouse.0, st.mouse.1) {
            round(dc, &br, pal().hover, px(d, 6));
        }
        text(dc, "\u{E945}", &RECT { left: br.left + px(d, 8), ..br }, fonts.2, pal().text, LINE);
        text(dc, t!("Energie", "Power"), &RECT { left: br.left + px(d, 34), ..br }, fonts.0, pal().text, LINE);
        st.hits.push((br, Act::Battery));
    }
    let gear = RECT { left: w - px(d, PAD + 36), top: foot.top + px(d, 8), right: w - px(d, PAD - 4), bottom: h - px(d, 8) };
    if inside(&gear, st.mouse.0, st.mouse.1) {
        round(dc, &gear, pal().hover, px(d, 6));
    }
    text(dc, "\u{E713}", &gear, fonts.2, pal().text, CENTER);
    st.hits.push((gear, Act::Settings));
}

// ------------------------------------------------------------ Steuerung

pub unsafe fn toggle() {
    // Automatisch ausgeblendete Leiste: nach dem Öffnen/Schließen nachsehen.
    crate::bar::autohide_wake_later();
    let h = hwnd();
    if h.is_null() {
        return;
    }
    if IsWindowVisible(h) != 0 {
        hide(h);
        return;
    }
    let bar = crate::bar::anchor();
    let dpi = GetDpiForWindow(bar);
    let status = status::poll();
    with(|st| {
        if st.dpi != dpi || st.fonts.is_none() {
            if let Some((a, b, c)) = st.fonts.take() {
                DeleteObject(a);
                DeleteObject(b);
                DeleteObject(c);
            }
            st.fonts = Some((make_font(dpi, 13, FW_NORMAL), make_font(dpi, 12, FW_NORMAL), icon_font(dpi, 16)));
            st.dpi = dpi;
        }
        st.status = Some(status);
        st.page = None;
        st.devices.clear();
        st.bt = None;
        st.bt_busy = None;
        st.height = H;
    });
    read_mic();
    read_local();
    query_radios();
    let (x, y, w, hh) = placement(dpi, H);
    crate::anim::pop_in(h, x, y, w, hh, crate::display::pop_offset(px(dpi, 18)));
    force_foreground(h);
    SetTimer(h, TIMER_POLL, 1000, None);
    InvalidateRect(h, null(), 0);
}

/// Lage des Fensters bei logischer Höhe `height`: am Ende der Leiste (rechts
/// bzw. bei einer seitlichen Leiste unten), an der angedockten Lage – beim
/// automatischen Ausblenden kann die Leiste gerade weggeschoben sein.
unsafe fn placement(dpi: u32, height: i32) -> (i32, i32, i32, i32) {
    let br = crate::bar::docked_rect(crate::bar::anchor());
    let (w, hh) = (px(dpi, W), px(dpi, height));
    let (x, y) = crate::display::place_near(br, w, hh, px(dpi, 12), crate::display::Along::End);
    (x, y, w, hh)
}

/// Mikrofon-Zustand und -Name neu lesen.
unsafe fn read_mic() {
    let mic = status::mic_muted();
    let name = if mic.is_some() { audio::default_device(Flow::Input).map(|d| d.name) } else { None };
    with(|st| {
        st.mic = mic;
        st.mic_name = name;
    });
}

/// Seite wechseln (None = Hauptseite) bzw. Liste neu lesen; passt die Höhe an.
unsafe fn show_page(hwnd: HWND, page: Option<Page>) {
    let devices = match page {
        Some(Page::Audio(flow)) => audio::list(flow),
        _ => Vec::new(),
    };
    let (power, battery) = match page {
        Some(Page::Power) => (crate::qsys::power_mode(), crate::qsys::battery()),
        _ => (None, None),
    };
    if page != Some(Page::Wifi) {
        close_pw(hwnd);
    }
    let opening_wifi = page == Some(Page::Wifi) && with(|st| st.page != page).unwrap_or(false);
    if opening_wifi {
        with(|st| {
            st.networks = None;
            st.ticks = 0;
            st.join_failed = None;
        });
        // Bekannte Liste sofort, Windows sucht dabei neu.
        crate::wifi::refresh(hwnd, WM_NETWORKS, true);
    }
    let wifi_rows = with(|st| st.networks.as_ref().map_or(1, |v| v.len().min(MAX_DEVICES)) + st.pw_for.is_some() as usize).unwrap_or(1);
    let entering_bt = page == Some(Page::Bluetooth) && with(|st| st.page != page).unwrap_or(false);
    if entering_bt {
        with(|st| {
            st.bt = None;
            st.bt_busy = None;
        });
        query_bt(0);
    }
    if page == Some(Page::Access) {
        read_local();
    }
    let height = match page {
        Some(Page::Audio(_)) => list_height(devices.len()),
        Some(Page::Bluetooth) => list_height(MAX_DEVICES),
        Some(Page::Wifi) => list_height(wifi_rows),
        Some(Page::Access | Page::Power) => list_height(5),
        None => H,
    };
    let Some((old, dpi)) = with(|st| {
        st.page = page;
        st.devices = devices;
        if page == Some(Page::Power) {
            st.power = power;
            st.battery = battery;
        }
        (std::mem::replace(&mut st.height, height), st.dpi)
    }) else {
        return;
    };
    if old != height {
        let (x, y, w, hh) = placement(dpi, height);
        SetWindowPos(hwnd, null_mut(), x, y, w, hh, SWP_NOZORDER | SWP_NOACTIVATE);
    }
    InvalidateRect(hwnd, null(), 0);
}

/// Audiogeräte haben sich geändert (Rückmeldung über die Leiste): offene
/// Liste und Mikrofonzeile auffrischen.
pub unsafe fn devices_changed() {
    if !visible() {
        return;
    }
    let h = hwnd();
    read_mic();
    let s = status::poll();
    let page = with(|st| {
        st.status = Some(s);
        st.page
    })
    .flatten();
    if matches!(page, Some(Page::Audio(_)) | None) {
        show_page(h, page);
    }
}

/// Schließen – auf jedem Weg hierüber, damit der Abfrage-Takt mit endet.
unsafe fn hide(hwnd: HWND) {
    close_pw(hwnd);
    ShowWindow(hwnd, SW_HIDE);
    KillTimer(hwnd, TIMER_POLL);
    // Mitten im Ziehen geschlossen (Win, Alt+Tab): sonst springt die
    // Lautstärke beim nächsten Öffnen zur Mausposition.
    if with(|st| std::mem::replace(&mut st.dragging, false)) == Some(true) {
        ReleaseCapture();
    }
}

// ------------------------------------------------------------ Kennwortfeld

static HWND_PW: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static PW_PROC: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

/// Enter/Esc im Kennwortfeld an die Schnelleinstellungen melden.
unsafe extern "system" fn pw_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let key = wp as u16;
    match msg {
        WM_KEYDOWN if key == VK_RETURN => {
            PostMessageW(GetParent(h), WM_PW_SUBMIT, 0, 0);
            return 0;
        }
        WM_KEYDOWN if key == VK_ESCAPE => {
            PostMessageW(GetParent(h), WM_PW_CANCEL, 0, 0);
            return 0;
        }
        // Kein Signalton für Enter/Esc.
        WM_CHAR if wp == 13 || wp == 27 => return 0,
        _ => {}
    }
    let old: WNDPROC = std::mem::transmute(PW_PROC.load(Ordering::Relaxed));
    CallWindowProcW(old, h, msg, wp, lp)
}

/// Kennwortfeld anlegen (einmal, unsichtbar) – Kind der Schnelleinstellungen.
unsafe fn create_pw(parent: HWND, inst: HINSTANCE) {
    let style = WS_CHILD | ES_PASSWORD as u32 | ES_AUTOHSCROLL as u32;
    let h = CreateWindowExW(0, w16("EDIT").as_ptr(), null(), style, 0, 0, 0, 0, parent, null_mut(), inst, null());
    if h.is_null() {
        return;
    }
    // EM_LIMITTEXT: höchstens 64 Zeichen (WPA-Schlüssel).
    SendMessageW(h, 0x00C5, 64, 0);
    let old = SetWindowLongPtrW(h, GWLP_WNDPROC, pw_proc as *const () as isize);
    PW_PROC.store(old, Ordering::Relaxed);
    HWND_PW.store(h, Ordering::Relaxed);
}

/// Kennwortzeile für Netz i öffnen: Feld an seinen Platz, Fokus hinein.
unsafe fn open_pw(hwnd: HWND, i: usize) {
    let edit = HWND_PW.load(Ordering::Relaxed);
    let Some((d, font)) = with(|st| {
        st.pw_for = Some(i);
        st.pw_error = false;
        st.join_failed = None;
        (st.dpi, st.fonts.map(|f| f.0))
    }) else {
        return;
    };
    // Erst die Höhe (eine Zeile mehr), dann das Feld an die Stelle.
    show_page(hwnd, Some(Page::Wifi));
    if edit.is_null() {
        return;
    }
    let mut rc: RECT = zeroed();
    GetClientRect(hwnd, &mut rc);
    let (f, _) = pw_rects(d, rc.right, net_row_top(d, i, Some(i)));
    if let Some(font) = font {
        SendMessageW(edit, WM_SETFONT, font as usize, 0);
    }
    SetWindowTextW(edit, w16("").as_ptr());
    SetWindowPos(edit, null_mut(), f.left, f.top, f.right - f.left, f.bottom - f.top, SWP_NOZORDER | SWP_SHOWWINDOW);
    SetFocus(edit);
}

/// Kennwortzeile schließen und das Feld leeren.
unsafe fn close_pw(hwnd: HWND) {
    let open = with(|st| st.pw_for.take().is_some()).unwrap_or(false);
    let edit = HWND_PW.load(Ordering::Relaxed);
    if !edit.is_null() && IsWindowVisible(edit) != 0 {
        SetWindowTextW(edit, w16("").as_ptr());
        ShowWindow(edit, SW_HIDE);
        SetFocus(hwnd);
    }
    if open && with(|st| st.page == Some(Page::Wifi)) == Some(true) && IsWindowVisible(hwnd) != 0 {
        show_page(hwnd, Some(Page::Wifi));
    }
}

/// „Verbinden“ bzw. Enter: Kennwort prüfen, Profil anlegen, verbinden.
unsafe fn submit_pw(hwnd: HWND) {
    let edit = HWND_PW.load(Ordering::Relaxed);
    let Some(i) = with(|st| st.pw_for).flatten() else { return };
    if edit.is_null() {
        return;
    }
    let mut buf = [0u16; 80];
    let n = GetWindowTextW(edit, buf.as_mut_ptr(), buf.len() as i32).max(0) as usize;
    let mut pw = String::from_utf16_lossy(&buf[..n]);
    buf.fill(0);
    if !crate::wifi::password_ok(&pw) {
        with(|st| st.pw_error = true);
        InvalidateRect(hwnd, null(), 0);
        SetFocus(edit);
        return;
    }
    let net = with(|st| st.networks.as_ref().and_then(|v| v.get(i).cloned())).flatten();
    if let Some(net) = net {
        crate::wifi::connect_with_password(&net, &pw);
        with(|st| st.joining = Some((net, 0, true)));
    }
    // Kennwort nicht länger als nötig im Speicher halten.
    pw.clear();
    pw.shrink_to_fit();
    close_pw(hwnd);
    InvalidateRect(hwnd, null(), 0);
}

unsafe fn set_from_x(x: i32) {
    let Some(track) = with(|st| st.track) else { return };
    let v = (x - track.left) as f32 / (track.right - track.left).max(1) as f32;
    status::set_volume(v);
    let s = status::poll();
    with(|st| st.status = Some(s));
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => {
            paint_buffered(hwnd, |dc, w, h| {
                with(|st| draw(st, dc, w, h));
            });
            0
        }
        WM_ERASEBKGND => 1,
        // Maus-Capture verloren (anderes Fenster, Esc): Ziehen ist vorbei.
        WM_CAPTURECHANGED => {
            with(|st| st.dragging = false);
            0
        }
        WM_ACTIVATE => {
            if (wp & 0xffff) as u32 == WA_INACTIVE {
                hide(hwnd);
            }
            0
        }
        WM_TIMER => {
            // Unsichtbar (auf welchem Weg auch immer geschlossen): Takt aus.
            if IsWindowVisible(hwnd) == 0 {
                KillTimer(hwnd, TIMER_POLL);
                return 0;
            }
            if with(|st| st.dragging) != Some(true) {
                let s = status::poll();
                let mic = status::mic_muted();
                // Nur bei Änderung neu zeichnen.
                let changed = with(|st| {
                    let a = std::mem::replace(&mut st.status, Some(s.clone())) != Some(s);
                    let b = std::mem::replace(&mut st.mic, mic) != mic;
                    a || b
                });
                if changed == Some(true) {
                    InvalidateRect(hwnd, null(), 0);
                }
                // Netzseite: Liste alle paar Sekunden auffrischen (nicht beim
                // Kennwort-Tippen, sonst verrutschen die Zeilen), Verbindungs-
                // versuch nach einer Weile als gescheitert werten.
                let (due, failed) = with(|st| {
                    if st.page != Some(Page::Wifi) {
                        return (false, None);
                    }
                    st.ticks += 1;
                    let mut failed = None;
                    if let Some((_, t, _)) = st.joining.as_mut() {
                        *t += 1;
                        if *t > JOIN_TICKS {
                            failed = st.joining.take();
                        }
                    }
                    (st.pw_for.is_none() && st.ticks % NET_EVERY == 0, failed)
                })
                .unwrap_or((false, None));
                if let Some((net, _, new_profile)) = failed {
                    if new_profile {
                        crate::wifi::forget(&net);
                    }
                    with(|st| st.join_failed = Some(net.ssid.clone()));
                    InvalidateRect(hwnd, null(), 0);
                }
                if due {
                    crate::wifi::refresh(hwnd, WM_NETWORKS, false);
                }
                // Lupe & Co. starten bzw. enden verzögert: Zustand nachziehen.
                if with(|st| st.page == Some(Page::Access)) == Some(true) {
                    let before = with(|st| st.access);
                    read_local();
                    if with(|st| st.access) != before {
                        InvalidateRect(hwnd, null(), 0);
                    }
                }
            }
            0
        }
        WM_NETWORKS => {
            if let Some(list) = crate::wifi::take() {
                let on_page = with(|st| {
                    // Beim Kennwort-Tippen die Zeilen nicht umsortieren.
                    if st.pw_for.is_some() {
                        return false;
                    }
                    if let Some((n, _, _)) = &st.joining {
                        if list.iter().any(|x| x.connected && x.ssid == n.ssid) {
                            st.joining = None;
                        }
                    }
                    st.networks = Some(list);
                    st.page == Some(Page::Wifi)
                });
                if on_page == Some(true) {
                    // Höhe an die Zahl der Netze anpassen.
                    show_page(hwnd, Some(Page::Wifi));
                }
            }
            0
        }
        WM_PW_SUBMIT => {
            submit_pw(hwnd);
            0
        }
        WM_PW_CANCEL => {
            close_pw(hwnd);
            0
        }
        WM_CTLCOLOREDIT => {
            thread_local! {
                /// (Farbe, Pinsel): einmal angelegt, neu nur bei anderer Farbe.
                static BRUSH: std::cell::Cell<(COLORREF, HBRUSH)> = const { std::cell::Cell::new((0, null_mut())) };
            }
            let (color, mut b) = BRUSH.get();
            if b.is_null() || color != pal().active {
                if !b.is_null() {
                    DeleteObject(b);
                }
                b = CreateSolidBrush(pal().active);
                BRUSH.set((pal().active, b));
            }
            SetTextColor(wp as HDC, pal().text);
            SetBkColor(wp as HDC, pal().active);
            b as LRESULT
        }
        WM_BTLIST => {
            let list = BT_RESULT.lock().ok().and_then(|mut r| r.take());
            if let Some(list) = list {
                with(|st| {
                    st.bt = Some(list);
                    st.bt_busy = None;
                });
                InvalidateRect(hwnd, null(), 0);
            }
            0
        }
        WM_RADIOS => {
            let was_on = with(|st| st.radios.replace(wp)).flatten().map(|b| b & BT_ON != 0);
            // Bluetooth gerade eingeschaltet: Geräteliste der offenen Seite lesen.
            if wp & BT_ON != 0 && was_on == Some(false) && with(|st| st.page == Some(Page::Bluetooth)) == Some(true) {
                query_bt(1500);
            }
            if wp & WIFI_ON != 0 && with(|st| st.page == Some(Page::Wifi) && st.networks.as_ref().is_some_and(|v| v.is_empty())) == Some(true) {
                crate::wifi::refresh(hwnd, WM_NETWORKS, true);
            }
            crate::sysicons::radios_changed(wp & BT_ON != 0);
            InvalidateRect(hwnd, null(), 0);
            0
        }
        WM_MOUSEMOVE => {
            let p = xy(lp);
            let (start, drag) = with(|st| {
                st.mouse = p;
                (!std::mem::replace(&mut st.tracking, true), st.dragging)
            })
            .unwrap_or((false, false));
            if start {
                let mut tme = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
                TrackMouseEvent(&mut tme);
            }
            if drag {
                set_from_x(p.0);
            }
            InvalidateRect(hwnd, null(), 0);
            0
        }
        WM_MOUSELEAVE => {
            with(|st| {
                st.mouse = (-1, -1);
                st.tracking = false;
            });
            InvalidateRect(hwnd, null(), 0);
            0
        }
        WM_LBUTTONDOWN => {
            let (x, y) = xy(lp);
            let on_slider = with(|st| st.hits.iter().any(|(r, a)| *a == Act::Slider && inside(r, x, y))).unwrap_or(false);
            if on_slider {
                with(|st| st.dragging = true);
                SetCapture(hwnd);
                set_from_x(x);
                InvalidateRect(hwnd, null(), 0);
            }
            0
        }
        WM_LBUTTONUP => {
            let (x, y) = xy(lp);
            if with(|st| std::mem::replace(&mut st.dragging, false)) == Some(true) {
                ReleaseCapture();
                InvalidateRect(hwnd, null(), 0);
                return 0;
            }
            let act = with(|st| st.hits.iter().rev().find(|(r, _)| inside(r, x, y)).map(|(_, a)| *a)).flatten();
            match act {
                Some(Act::Wifi) => toggle_radio(RadioKind::WiFi),
                Some(Act::Bluetooth) => toggle_radio(RadioKind::Bluetooth),
                Some(Act::BtPage) => show_page(hwnd, Some(Page::Bluetooth)),
                Some(Act::WifiList) => {
                    // Ausgeschaltet: erst einschalten, die Liste folgt.
                    if with(|st| st.radios.is_some_and(|b| b & WIFI_PRESENT != 0 && b & WIFI_ON == 0)) == Some(true) {
                        toggle_radio(RadioKind::WiFi);
                    }
                    show_page(hwnd, Some(Page::Wifi));
                }
                Some(Act::Network(i)) => {
                    let pick = with(|st| st.networks.as_ref().and_then(|v| v.get(i).cloned())).flatten();
                    let open_for = with(|st| st.pw_for).flatten();
                    if let Some(n) = pick {
                        match crate::wifi::connect(&n) {
                            crate::wifi::Join::Started => {
                                close_pw(hwnd);
                                with(|st| {
                                    st.joining = Some((n, 0, false));
                                    st.join_failed = None;
                                });
                            }
                            // Nochmal auf dieselbe Zeile: Kennwortzeile zu.
                            crate::wifi::Join::NeedsPassword if open_for == Some(i) => close_pw(hwnd),
                            crate::wifi::Join::NeedsPassword => {
                                close_pw(hwnd);
                                open_pw(hwnd, i);
                            }
                            crate::wifi::Join::Unsupported => {
                                hide(hwnd);
                                shell_open("ms-settings:network-wifi", "", SW_SHOWNORMAL);
                            }
                        }
                    }
                }
                Some(Act::Disconnect(i)) => {
                    if let Some(n) = with(|st| st.networks.as_ref().and_then(|v| v.get(i).cloned())).flatten() {
                        crate::wifi::disconnect(&n);
                        with(|st| st.joining = None);
                    }
                }
                Some(Act::PwSubmit) => submit_pw(hwnd),
                Some(Act::Airplane) => {
                    let on = with(|st| st.radios.unwrap_or(0) & AIR_ON != 0).unwrap_or(false);
                    worker(move || {
                        if let Err(e) = crate::qsys::set_airplane(!on) {
                            log(&format!("Flugzeugmodus: {e}"));
                        }
                    });
                }
                Some(Act::Hotspot) => {
                    let on = with(|st| st.radios.unwrap_or(0) & HOT_ON != 0).unwrap_or(false);
                    worker(move || {
                        if let Err(e) = crate::qsys::set_hotspot(!on) {
                            log(&format!("Mobiler Hotspot: {e}"));
                        }
                    });
                }
                Some(Act::NightLight) => {
                    let on = !crate::settings::get().night_light;
                    if crate::qsys::set_night_light(on) || !on {
                        crate::settings::update(|s| s.night_light = on);
                    } else {
                        log("Nachtlicht: Gamma-Rampe abgelehnt");
                    }
                    read_local();
                }
                Some(Act::Access) => show_page(hwnd, Some(Page::Access)),
                Some(Act::Captions) => {
                    crate::qsys::toggle_app("LiveCaptions.exe");
                }
                Some(Act::AccessRow(i)) => {
                    match ACCESS.get(i) {
                        Some((Some(exe), _, _)) => crate::qsys::toggle_app(exe),
                        Some((None, _, _)) => crate::qsys::set_sticky_keys(!crate::qsys::sticky_keys()),
                        None => {}
                    }
                    read_local();
                }
                Some(Act::Nearby) => {
                    let v = with(|st| st.nearby).unwrap_or(0);
                    crate::qsys::set_nearby(if v == 0 { 1 } else { 0 });
                    read_local();
                }
                Some(Act::Cast) => {
                    hide(hwnd);
                    // Mit Explorer dessen Übertragen-Fenster (Win+K), ohne
                    // Explorer der Windows-Dialog „Gerät hinzufügen“ (Miracast).
                    if !crate::tray::explorer_tray(crate::bar::hwnd()).is_null() {
                        send_keys(&[(VK_LWIN, false), (b'K' as u16, false), (b'K' as u16, true), (VK_LWIN, true)]);
                    } else {
                        crate::shellkeys::cast();
                    }
                }
                Some(Act::Studio) => {
                    hide(hwnd);
                    shell_open("ms-settings:camera", "", SW_SHOWNORMAL);
                }
                Some(Act::SharedAudio) => {
                    hide(hwnd);
                    shell_open("ms-settings:bluetooth", "", SW_SHOWNORMAL);
                }
                Some(Act::BtDevice(i)) => {
                    let pick = with(|st| (st.bt_busy.is_none()).then(|| st.bt.as_ref().and_then(|v| v.get(i).cloned())).flatten()).flatten();
                    if let Some(dev) = pick {
                        if dev.audio {
                            with(|st| st.bt_busy = Some(i));
                            let target = hwnd as isize;
                            std::thread::spawn(move || unsafe {
                                let _com = crate::util::ComGuard::mta();
                                crate::qsys::bt_connect(&dev, !dev.connected);
                                // Verbindungsaufbau dauert: dann neu lesen.
                                std::thread::sleep(std::time::Duration::from_millis(2500));
                                let list = crate::qsys::bt_devices();
                                if let Ok(mut r) = BT_RESULT.lock() {
                                    *r = Some(list);
                                }
                                PostMessageW(target as HWND, WM_BTLIST, 0, 0);
                            });
                        } else {
                            // Mäuse, Tastaturen …: verbindet Windows selbst.
                            hide(hwnd);
                            shell_open("ms-settings:bluetooth", "", SW_SHOWNORMAL);
                        }
                    }
                }
                Some(Act::PowerMode(i)) => {
                    if let Some(m) = crate::qsys::PowerMode::ALL.get(i) {
                        crate::qsys::set_power_mode(*m);
                        let cur = crate::qsys::power_mode();
                        with(|st| st.power = cur);
                    }
                }
                Some(Act::Project) => {
                    hide(hwnd);
                    if crate::shellmode::active() {
                        crate::shellkeys::project_menu();
                    } else {
                        send_keys(&[(VK_LWIN, false), (b'P' as u16, false), (b'P' as u16, true), (VK_LWIN, true)]);
                    }
                }
                Some(Act::Mute) => {
                    status::toggle_mute();
                    let s = status::poll();
                    with(|st| st.status = Some(s));
                }
                Some(Act::Settings) => {
                    hide(hwnd);
                    shell_open("ms-settings:", "", SW_SHOWNORMAL);
                }
                Some(Act::Battery) => show_page(hwnd, Some(Page::Power)),
                Some(Act::List(flow)) => show_page(hwnd, Some(Page::Audio(flow))),
                Some(Act::Back) => show_page(hwnd, None),
                Some(Act::MicMute) => {
                    if let Some(m) = status::mic_muted() {
                        status::set_mic_mute(!m);
                    }
                    read_mic();
                }
                Some(Act::Device(i)) => {
                    let pick = with(|st| st.devices.get(i).filter(|d| !d.default).map(|d| d.id.clone())).flatten();
                    if let Some(id) = pick {
                        if let Err(e) = audio::set_default(&id) {
                            log(&format!("Audiogerät umschalten fehlgeschlagen: {e}"));
                        }
                        // Haken, Regler und Mikrofon folgen dem neuen Gerät.
                        let s = status::poll();
                        with(|st| st.status = Some(s));
                        read_mic();
                        let page = with(|st| st.page).flatten();
                        show_page(hwnd, page);
                    }
                }
                Some(Act::MoreSound) => {
                    let uri = match with(|st| st.page).flatten() {
                        Some(Page::Bluetooth) => "ms-settings:bluetooth",
                        Some(Page::Wifi) => "ms-settings:network-wifi",
                        Some(Page::Access) => "ms-settings:easeofaccess",
                        Some(Page::Power) => "ms-settings:batterysaver",
                        _ => "ms-settings:sound",
                    };
                    hide(hwnd);
                    shell_open(uri, "", SW_SHOWNORMAL);
                }
                Some(Act::Slider) | None => {}
            }
            InvalidateRect(hwnd, null(), 0);
            0
        }
        WM_RBUTTONUP => {
            // Rechtsklick auf eine Kachel öffnet die passende Einstellungsseite.
            let (x, y) = xy(lp);
            let act = with(|st| st.hits.iter().rev().find(|(r, _)| inside(r, x, y)).map(|(_, a)| *a)).flatten();
            let uri = match act {
                Some(Act::Wifi | Act::WifiList | Act::Network(_) | Act::Disconnect(_) | Act::PwSubmit) => "ms-settings:network-wifi",
                Some(Act::Bluetooth | Act::BtPage | Act::BtDevice(_) | Act::SharedAudio) => "ms-settings:bluetooth",
                Some(Act::Airplane) => "ms-settings:network-airplanemode",
                Some(Act::NightLight) => "ms-settings:nightlight",
                Some(Act::Hotspot) => "ms-settings:network-mobilehotspot",
                Some(Act::Access | Act::AccessRow(_) | Act::Captions) => "ms-settings:easeofaccess",
                Some(Act::Nearby) => "ms-settings:crossdevice",
                Some(Act::Cast | Act::Project) => "ms-settings:display",
                Some(Act::Studio) => "ms-settings:camera",
                Some(Act::PowerMode(_)) => "ms-settings:powersleep",
                Some(Act::Mute | Act::Slider | Act::List(_) | Act::MicMute | Act::Device(_)) => "ms-settings:sound",
                Some(Act::Battery) => "ms-settings:powersleep",
                _ => return 0,
            };
            hide(hwnd);
            shell_open(uri, "", SW_SHOWNORMAL);
            0
        }
        WM_MOUSEWHEEL => {
            let delta = ((wp >> 16) & 0xffff) as i16 as f32 / 120.0;
            if let Some(v) = with(|st| st.status.as_ref().map(|s| s.volume)).flatten() {
                status::set_volume(v + delta * 0.02);
                let s = status::poll();
                with(|st| st.status = Some(s));
                InvalidateRect(hwnd, null(), 0);
            }
            0
        }
        WM_KEYDOWN if wp as u16 == VK_ESCAPE => {
            // Auf der Geräteseite erst zurück, dann schließen.
            if with(|st| st.page.is_some()) == Some(true) {
                show_page(hwnd, None);
            } else {
                hide(hwnd);
            }
            0
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

pub unsafe fn create(inst: HINSTANCE) {
    let class = w16("LightbarQuick");
    register_class(inst, &class, Some(wndproc), 0);
    let hwnd = CreateWindowExW(
        WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_LAYERED,
        class.as_ptr(),
        w16(t!("Schnelleinstellungen", "Quick settings")).as_ptr(),
        // CLIPCHILDREN: das Neuzeichnen übermalt das Kennwortfeld nicht.
        WS_POPUP | WS_CLIPCHILDREN,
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
    popup_frame(hwnd);
    STATE.with(|s| {
        *s.borrow_mut() = Some(State {
            dpi: 0,
            fonts: None,
            radios: None,
            status: None,
            page: None,
            night: false,
            nearby: 0,
            captions: false,
            access: [false; 4],
            bt: None,
            bt_busy: None,
            networks: None,
            joining: None,
            join_failed: None,
            pw_for: None,
            pw_error: false,
            ticks: 0,
            power: None,
            battery: None,
            devices: Vec::new(),
            mic: None,
            mic_name: None,
            height: H,
            mouse: (-1, -1),
            tracking: false,
            dragging: false,
            track: unsafe { zeroed() },
            hits: Vec::new(),
        })
    });
    create_pw(hwnd, inst);
    HWND_QUICK.store(hwnd, Ordering::Relaxed);
}

/// Schnelleinstellungen direkt auf der Bluetooth-Seite öffnen (Bluetooth-Symbol
/// im Infobereich → „Bluetooth-Geräte anzeigen“).
pub unsafe fn open_bluetooth() {
    if !visible() {
        toggle();
    }
    let h = hwnd();
    if !h.is_null() && visible() {
        show_page(h, Some(Page::Bluetooth));
    }
}
