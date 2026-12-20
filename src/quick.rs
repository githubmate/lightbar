//! Schnelleinstellungen (Klick auf Netz/Lautstärke/Akku): WLAN, Bluetooth,
//! Projizieren, Lautstärkeregler, Mikrofon, Akkustand, Einstellungen.
//!
//! „>“ neben Lautstärke bzw. Mikrofon schaltet auf eine zweite Seite mit den
//! Ausgabe- bzw. Eingabegeräten um (wie „Tonausgabe auswählen“ bei Windows 11);
//! ein Klick macht das Gerät zum Standard (`audio.rs`).
//!
//! „>“ auf der WLAN-Kachel zeigt die verfügbaren Netze; ein Klick verbindet
//! (`wifi.rs`).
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
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::audio::{self, Device, Flow};
use crate::status::{self, Net, Status};
use crate::util::*;

const WM_RADIOS: u32 = WM_APP + 20;
const WM_NETWORKS: u32 = WM_APP + 21;
const WM_MOUSELEAVE: u32 = 0x02A3;
const TIMER_POLL: usize = 1;

const W: i32 = 360;
const PAD: i32 = 20;
const TILE_W: i32 = 100;
const TILE_H: i32 = 48;
const FOOT: i32 = 52;
/// Zeile für Lautstärke bzw. Mikrofon.
const ROW: i32 = 40;
const ROW_GAP: i32 = 8;
/// Breite des „>“-Knopfs.
const CHEV: i32 = 32;
/// Zeile in der Geräteliste.
const DEV_ROW: i32 = 44;
/// Breite des „>“-Teils der WLAN-Kachel.
const TILE_CHEV: i32 = 30;
/// WLAN-Liste: alle so viele Sekunden (Takt) neu lesen.
const NET_EVERY: u32 = 4;
/// Höchstens so viele Geräte zeigen (Fenster soll auf den Bildschirm passen).
const MAX_DEVICES: usize = 10;
const H: i32 = PAD + TILE_H + 28 + 16 + ROW + ROW_GAP + ROW + 16 + FOOT;

/// Höhe (logisch) der Geräteseite mit n Geräten; nie kleiner als die Hauptseite.
fn list_height(n: usize) -> i32 {
    let rows = n.clamp(1, MAX_DEVICES) as i32;
    (PAD + ROW + ROW_GAP + rows * DEV_ROW + 16 + FOOT).max(H)
}

// Bits für den Funkstatus.
const WIFI_PRESENT: usize = 1;
const WIFI_ON: usize = 2;
const BT_PRESENT: usize = 4;
const BT_ON: usize = 8;

static HWND_QUICK: AtomicPtr<c_void> = AtomicPtr::new(null_mut());

fn hwnd() -> HWND {
    HWND_QUICK.load(Ordering::Relaxed)
}

/// Schnelleinstellungen offen?
pub fn visible() -> bool {
    let h = hwnd();
    unsafe { !h.is_null() && IsWindowVisible(h) != 0 }
}

/// Zweite Seite der Schnelleinstellungen.
#[derive(Clone, Copy, PartialEq)]
enum Page {
    Audio(Flow),
    Wifi,
}

#[derive(Clone, Copy, PartialEq)]
enum Act {
    Wifi,
    Bluetooth,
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
    /// „>“ auf der WLAN-Kachel: Netzliste öffnen.
    WifiList,
    /// Netz Nr. i der Liste verbinden.
    Network(usize),
    /// Verbundenes Netz Nr. i trennen.
    Disconnect(usize),
    /// „Weitere WLAN-Einstellungen“ unten auf der Netzseite.
    MoreWifi,
}

struct State {
    dpi: u32,
    fonts: Option<(HFONT, HFONT, HFONT)>, // normal, small, icons
    radios: Option<usize>,
    status: Option<Status>,
    /// Offene zweite Seite (None = Hauptseite).
    page: Option<Page>,
    devices: Vec<Device>,
    /// Sichtbare WLAN-Netze (None = wird noch gelesen).
    networks: Option<Vec<crate::wifi::Network>>,
    /// Netz, mit dem gerade verbunden wird, und Takte seit dem Klick.
    joining: Option<(String, u32)>,
    /// Takte seit Öffnen der Netzseite.
    ticks: u32,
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
    let target = hwnd() as isize;
    std::thread::spawn(move || unsafe {
        let _com = crate::util::ComGuard::mta();
        let bits = radio_bits().unwrap_or(0);
        PostMessageW(target as HWND, WM_RADIOS, bits, 0);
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
    let target = hwnd() as isize;
    std::thread::spawn(move || unsafe {
        let _com = crate::util::ComGuard::mta();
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
        let bits = radio_bits().unwrap_or(0);
        PostMessageW(target as HWND, WM_RADIOS, bits, 0);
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
        (true, true) => rgb(140, 200, 245),
        (false, false) => HOVER,
        (false, true) => ACTIVE,
    };
    round(dc, &r, bg, px(d, 8));
    let fg = if !enabled { DIM } else if on { rgb(0, 0, 0) } else { TEXT };
    text(dc, glyph, &r, fonts.2, fg, CENTER);
    let lr = RECT { left: r.left - px(d, 4), top: r.bottom + px(d, 4), right: r.right + px(d, 4), bottom: r.bottom + px(d, 24) };
    text(dc, label, &lr, fonts.1, if enabled { TEXT } else { DIM }, CENTER);
    if enabled {
        st.hits.push((r, act));
    }
}

/// Runder Knopf mit Symbol (Hover-Hintergrund), als Trefferfläche eingetragen.
unsafe fn icon_button(st: &mut State, dc: HDC, font: HFONT, r: RECT, glyph: &str, color: COLORREF, act: Act) {
    if inside(&r, st.mouse.0, st.mouse.1) {
        round(dc, &r, HOVER, px(st.dpi, 6));
    }
    text(dc, glyph, &r, font, color, CENTER);
    st.hits.push((r, act));
}

unsafe fn draw(st: &mut State, dc: HDC, w: i32, h: i32) {
    let Some(fonts) = st.fonts else { return };
    st.hits.clear();
    fill(dc, &RECT { left: 0, top: 0, right: w, bottom: h }, BG);
    match st.page {
        Some(Page::Audio(flow)) => draw_list(st, dc, fonts, w, flow),
        Some(Page::Wifi) => draw_networks(st, dc, fonts, w),
        None => draw_main(st, dc, fonts, w),
    }
    draw_footer(st, dc, fonts, w, h);
}

/// Geräteseite: Zurück, Überschrift, Geräte mit Symbol und Haken am Standard.
unsafe fn draw_list(st: &mut State, dc: HDC, fonts: (HFONT, HFONT, HFONT), w: i32, flow: Flow) {
    let d = st.dpi;
    let x0 = px(d, PAD);
    let y = px(d, PAD);
    let back = RECT { left: x0 - px(d, 6), top: y, right: x0 - px(d, 6) + px(d, CHEV), bottom: y + px(d, ROW) };
    icon_button(st, dc, fonts.2, back, "\u{E72B}", TEXT, Act::Back);
    let title = match flow {
        Flow::Output => t!("Tonausgabe auswählen", "Select a sound output"),
        Flow::Input => t!("Toneingabe auswählen", "Select a sound input"),
    };
    text(dc, title, &RECT { left: back.right + px(d, 8), top: y, right: w - x0, bottom: y + px(d, ROW) }, fonts.0, TEXT, LINE);
    let mut ry = y + px(d, ROW + ROW_GAP);
    if st.devices.is_empty() {
        let r = RECT { left: x0, top: ry, right: w - x0, bottom: ry + px(d, DEV_ROW) };
        text(dc, t!("Keine Geräte gefunden", "No devices found"), &r, fonts.0, DIM, LINE);
        return;
    }
    let rows: Vec<(String, &'static str, bool)> = st.devices.iter().take(MAX_DEVICES).map(|dv| (dv.name.clone(), audio::glyph(dv.kind), dv.default)).collect();
    for (i, (name, glyph, default)) in rows.into_iter().enumerate() {
        let r = RECT { left: x0 - px(d, 6), top: ry, right: w - x0 + px(d, 6), bottom: ry + px(d, DEV_ROW - 4) };
        let hov = inside(&r, st.mouse.0, st.mouse.1);
        if hov || default {
            round(dc, &r, if hov { ACTIVE } else { HOVER }, px(d, 6));
        }
        if default {
            // Akzentstrich links wie bei Windows.
            let m = (r.top + r.bottom) / 2;
            round(dc, &RECT { left: r.left + px(d, 2), top: m - px(d, 8), right: r.left + px(d, 5), bottom: m + px(d, 8) }, accent(), px(d, 3));
        }
        let ir = RECT { left: r.left + px(d, 8), right: r.left + px(d, 40), ..r };
        text(dc, glyph, &ir, fonts.2, TEXT, CENTER);
        let check = RECT { left: r.right - px(d, 36), right: r.right - px(d, 4), ..r };
        if default {
            text(dc, "\u{E73E}", &check, fonts.2, TEXT, CENTER);
        }
        text(dc, &name, &RECT { left: ir.right + px(d, 8), right: check.left - px(d, 4), ..r }, fonts.0, TEXT, LINE);
        st.hits.push((r, Act::Device(i)));
        ry += px(d, DEV_ROW);
    }
}

/// Netzseite: Zurück, Überschrift, Netze mit Signal, Schloss und Zustand.
unsafe fn draw_networks(st: &mut State, dc: HDC, fonts: (HFONT, HFONT, HFONT), w: i32) {
    let d = st.dpi;
    let x0 = px(d, PAD);
    let y = px(d, PAD);
    let back = RECT { left: x0 - px(d, 6), top: y, right: x0 - px(d, 6) + px(d, CHEV), bottom: y + px(d, ROW) };
    icon_button(st, dc, fonts.2, back, "\u{E72B}", TEXT, Act::Back);
    text(dc, t!("WLAN", "Wi-Fi"), &RECT { left: back.right + px(d, 8), top: y, right: w - x0, bottom: y + px(d, ROW) }, fonts.0, TEXT, LINE);
    let mut ry = y + px(d, ROW + ROW_GAP);
    let empty = RECT { left: x0, top: ry, right: w - x0, bottom: ry + px(d, DEV_ROW) };
    if st.radios.is_some_and(|b| b & WIFI_ON == 0) {
        text(dc, t!("WLAN ist ausgeschaltet", "Wi-Fi is turned off"), &empty, fonts.0, DIM, LINE);
        return;
    }
    let rows: Vec<(String, u32, bool, bool)> = match &st.networks {
        None => {
            text(dc, t!("Suche Netzwerke …", "Looking for networks …"), &empty, fonts.0, DIM, LINE);
            return;
        }
        Some(v) if v.is_empty() => {
            text(dc, t!("Keine Netzwerke gefunden", "No networks found"), &empty, fonts.0, DIM, LINE);
            return;
        }
        Some(v) => v.iter().take(MAX_DEVICES).map(|n| (n.ssid.clone(), n.signal, n.secured, n.connected)).collect(),
    };
    let joining = st.joining.as_ref().map(|(s, _)| s.clone());
    for (i, (ssid, signal, secured, connected)) in rows.into_iter().enumerate() {
        let r = RECT { left: x0 - px(d, 6), top: ry, right: w - x0 + px(d, 6), bottom: ry + px(d, DEV_ROW - 4) };
        let hov = inside(&r, st.mouse.0, st.mouse.1);
        if hov || connected {
            round(dc, &r, if hov && !connected { ACTIVE } else { HOVER }, px(d, 6));
        }
        if connected {
            let m = (r.top + r.bottom) / 2;
            round(dc, &RECT { left: r.left + px(d, 2), top: m - px(d, 8), right: r.left + px(d, 5), bottom: m + px(d, 8) }, accent(), px(d, 3));
        }
        let ir = RECT { left: r.left + px(d, 8), right: r.left + px(d, 40), ..r };
        text(dc, crate::wifi::glyph(signal), &ir, fonts.2, TEXT, CENTER);
        if secured {
            // Kleines Schloss unten rechts am Signalsymbol.
            let lr = RECT { left: ir.right - px(d, 14), top: r.top + px(d, 18), right: ir.right + px(d, 2), bottom: r.bottom - px(d, 2) };
            text(dc, "\u{E72E}", &lr, fonts.1, SUBTEXT, CENTER);
        }
        let mut right = r.right - px(d, 8);
        if connected {
            // „Trennen“ als eigener Knopf, damit ein Klick auf die Zeile nicht trennt.
            let label = t!("Trennen", "Disconnect");
            let tw = text_width(dc, label, fonts.1) + px(d, 20);
            let b = RECT { left: r.right - px(d, 6) - tw, top: r.top + px(d, 6), right: r.right - px(d, 6), bottom: r.bottom - px(d, 6) };
            round(dc, &b, if inside(&b, st.mouse.0, st.mouse.1) { ACTIVE } else { BORDER }, px(d, 4));
            text(dc, label, &b, fonts.1, TEXT, CENTER);
            st.hits.push((b, Act::Disconnect(i)));
            right = b.left - px(d, 6);
        }
        let status = if connected {
            Some(t!("Verbunden", "Connected"))
        } else if joining.as_deref() == Some(ssid.as_str()) {
            Some(t!("Verbinde …", "Connecting …"))
        } else {
            None
        };
        let tr = RECT { left: ir.right + px(d, 8), right, ..r };
        match status {
            Some(sub) => {
                let mid = (r.top + r.bottom) / 2;
                text(dc, &ssid, &RECT { bottom: mid + px(d, 2), ..tr }, fonts.0, TEXT, DT_LEFT | DT_BOTTOM | DT_SINGLELINE | DT_END_ELLIPSIS);
                text(dc, sub, &RECT { top: mid + px(d, 2), ..tr }, fonts.1, SUBTEXT, DT_LEFT | DT_TOP | DT_SINGLELINE | DT_END_ELLIPSIS);
            }
            None => text(dc, &ssid, &tr, fonts.0, TEXT, LINE),
        }
        if !connected {
            st.hits.push((r, Act::Network(i)));
        }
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
    let wifi_on = bits & WIFI_ON != 0;
    tile(st, dc, fonts, x0, y, "\u{E701}", &wifi_label, wifi_on, !known || bits & WIFI_PRESENT != 0, Act::Wifi);
    if !known || bits & WIFI_PRESENT != 0 {
        // Rechter Teil der Kachel öffnet die Netzliste (wie bei Windows 11).
        let r = RECT { left: x0 + px(d, TILE_W - TILE_CHEV), top: y, right: x0 + px(d, TILE_W), bottom: y + px(d, TILE_H) };
        let hov = inside(&r, st.mouse.0, st.mouse.1);
        let fg = if wifi_on { rgb(0, 0, 0) } else { TEXT };
        if hov {
            round(dc, &r, if wifi_on { rgb(140, 200, 245) } else { ACTIVE }, px(d, 8));
        }
        fill(dc, &RECT { left: r.left, top: r.top + px(d, 10), right: r.left + 1, bottom: r.bottom - px(d, 10) }, if wifi_on { rgb(0, 0, 0) } else { BORDER });
        text(dc, "\u{E76C}", &r, fonts.1, fg, CENTER);
        st.hits.push((r, Act::WifiList));
    }
    tile(st, dc, fonts, x0 + px(d, TILE_W) + gap, y, "\u{E702}", "Bluetooth", bits & BT_ON != 0, !known || bits & BT_PRESENT != 0, Act::Bluetooth);
    tile(st, dc, fonts, x0 + 2 * (px(d, TILE_W) + gap), y, "\u{EBC6}", t!("Projizieren", "Project"), false, true, Act::Project);

    // Lautstärke
    let vy = y + px(d, TILE_H + 28 + 16);
    let mute = RECT { left: x0, top: vy, right: x0 + px(d, ROW), bottom: vy + px(d, ROW) };
    icon_button(st, dc, fonts.2, mute, status::volume_glyph(s.volume, s.muted), TEXT, Act::Mute);
    let chev = RECT { left: w - px(d, PAD + CHEV), top: vy, right: w - px(d, PAD), bottom: vy + px(d, ROW) };
    icon_button(st, dc, fonts.2, chev, "\u{E76C}", TEXT, Act::List(Flow::Output));
    let pct = RECT { left: chev.left - px(d, 40), top: vy, right: chev.left - px(d, 4), bottom: vy + px(d, ROW) };
    text(dc, &format!("{}", (s.volume * 100.0).round() as i32), &pct, fonts.0, TEXT, DT_RIGHT | DT_VCENTER | DT_SINGLELINE);
    let track = RECT { left: mute.right + px(d, 12), top: vy, right: pct.left - px(d, 12), bottom: vy + px(d, ROW) };
    st.track = track;
    let cy = (track.top + track.bottom) / 2;
    let th = px(d, 4).max(2);
    round(dc, &RECT { left: track.left, top: cy - th / 2, right: track.right, bottom: cy + th / 2 }, DIM, th);
    let v = if s.muted { 0.0 } else { s.volume };
    let kx = track.left + ((track.right - track.left) as f32 * v) as i32;
    round(dc, &RECT { left: track.left, top: cy - th / 2, right: kx, bottom: cy + th / 2 }, accent(), th);
    let k = px(d, 10);
    round(dc, &RECT { left: kx - k, top: cy - k, right: kx + k, bottom: cy + k }, rgb(69, 69, 69), 2 * k);
    let ki = px(d, if st.dragging { 7 } else { 5 });
    round(dc, &RECT { left: kx - ki, top: cy - ki, right: kx + ki, bottom: cy + ki }, accent(), 2 * ki);
    st.hits.push((track, Act::Slider));

    // Mikrofon: Stummschalter, Name des Standardgeräts, „>“ zur Liste.
    let my = vy + px(d, ROW + ROW_GAP);
    let mic = RECT { left: x0, top: my, right: x0 + px(d, ROW), bottom: my + px(d, ROW) };
    match st.mic {
        Some(muted) => {
            if muted {
                round(dc, &mic, ACTIVE, px(d, 6));
            }
            icon_button(st, dc, fonts.2, mic, if muted { "\u{EC54}" } else { "\u{E720}" }, TEXT, Act::MicMute);
        }
        None => text(dc, "\u{E720}", &mic, fonts.2, DIM, CENTER),
    }
    let mchev = RECT { left: w - px(d, PAD + CHEV), top: my, right: w - px(d, PAD), bottom: my + px(d, ROW) };
    let label = RECT { left: mic.right + px(d, 12), top: my, right: mchev.left - px(d, 4), bottom: my + px(d, ROW) };
    let name = match (&st.mic_name, st.mic) {
        (_, None) => t!("Kein Mikrofon", "No microphone").to_string(),
        (Some(n), Some(true)) => tf!("{n} (stumm)", "{n} (muted)"),
        (Some(n), Some(false)) => n.clone(),
        (None, Some(_)) => t!("Mikrofon", "Microphone").to_string(),
    };
    text(dc, &name, &label, fonts.1, if st.mic.is_some() { TEXT } else { DIM }, LINE);
    // Name und „>“ öffnen beide die Liste.
    st.hits.push((label, Act::List(Flow::Input)));
    icon_button(st, dc, fonts.2, mchev, "\u{E76C}", TEXT, Act::List(Flow::Input));
}

unsafe fn draw_footer(st: &mut State, dc: HDC, fonts: (HFONT, HFONT, HFONT), w: i32, h: i32) {
    let d = st.dpi;
    let s = st.status.clone().unwrap_or(Status { net: Net::Offline, volume: 0.0, muted: true, battery: None });
    let foot = RECT { left: 0, top: h - px(d, FOOT), right: w, bottom: h };
    fill(dc, &foot, PANEL);
    fill(dc, &RECT { bottom: foot.top + 1, ..foot }, BORDER);
    if let Some(page) = st.page {
        let r = RECT { left: px(d, PAD - 6), top: foot.top + px(d, 8), right: w - px(d, PAD + 44), bottom: h - px(d, 8) };
        if inside(&r, st.mouse.0, st.mouse.1) {
            round(dc, &r, HOVER, px(d, 6));
        }
        let (label, act) = match page {
            Page::Audio(_) => (t!("Weitere Lautstärkeeinstellungen", "More volume settings"), Act::MoreSound),
            Page::Wifi => (t!("Weitere WLAN-Einstellungen", "More Wi-Fi settings"), Act::MoreWifi),
        };
        text(dc, label, &RECT { left: r.left + px(d, 8), ..r }, fonts.0, TEXT, LINE);
        st.hits.push((r, act));
    } else if let Some((p, charging)) = s.battery {
        let br = RECT { left: px(d, PAD - 6), top: foot.top + px(d, 8), right: px(d, PAD + 110), bottom: h - px(d, 8) };
        if inside(&br, st.mouse.0, st.mouse.1) {
            round(dc, &br, HOVER, px(d, 6));
        }
        text(dc, &status::battery_glyph(p, charging), &RECT { left: br.left + px(d, 8), ..br }, fonts.2, TEXT, LINE);
        let label = if charging { tf!("{p} % · lädt", "{p}% · charging") } else { format!("{p} %") };
        text(dc, &label, &RECT { left: br.left + px(d, 34), ..br }, fonts.0, TEXT, LINE);
        st.hits.push((br, Act::Battery));
    }
    let gear = RECT { left: w - px(d, PAD + 36), top: foot.top + px(d, 8), right: w - px(d, PAD - 4), bottom: h - px(d, 8) };
    if inside(&gear, st.mouse.0, st.mouse.1) {
        round(dc, &gear, HOVER, px(d, 6));
    }
    text(dc, "\u{E713}", &gear, fonts.2, TEXT, CENTER);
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
        st.networks = None;
        st.joining = None;
        st.height = H;
    });
    read_mic();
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
    let opening_wifi = page == Some(Page::Wifi) && with(|st| st.page != Some(Page::Wifi)) == Some(true);
    if opening_wifi {
        // Sofort die bekannte Liste lesen und Windows neu suchen lassen.
        crate::wifi::refresh(hwnd, WM_NETWORKS, true);
    }
    let Some((old, dpi, height)) = with(|st| {
        if opening_wifi {
            st.networks = None;
            st.ticks = 0;
        }
        let height = match page {
            Some(Page::Audio(_)) => list_height(devices.len()),
            Some(Page::Wifi) => list_height(st.networks.as_ref().map_or(1, |v| v.len())),
            None => H,
        };
        st.page = page;
        st.devices = devices;
        (std::mem::replace(&mut st.height, height), st.dpi, height)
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
    show_page(h, page);
}

/// Schließen – auf jedem Weg hierüber, damit der Abfrage-Takt mit endet.
unsafe fn hide(hwnd: HWND) {
    ShowWindow(hwnd, SW_HIDE);
    KillTimer(hwnd, TIMER_POLL);
    // Mitten im Ziehen geschlossen (Win, Alt+Tab): sonst springt die
    // Lautstärke beim nächsten Öffnen zur Mausposition.
    if with(|st| std::mem::replace(&mut st.dragging, false)) == Some(true) {
        ReleaseCapture();
    }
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
            let net_due = with(|st| {
                if st.page != Some(Page::Wifi) {
                    return false;
                }
                st.ticks += 1;
                if let Some((_, n)) = st.joining.as_mut() {
                    *n += 1;
                    if *n > 20 {
                        st.joining = None;
                    }
                }
                st.ticks % NET_EVERY == 0
            });
            if net_due == Some(true) {
                crate::wifi::refresh(hwnd, WM_NETWORKS, false);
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
            }
            0
        }
        WM_RADIOS => {
            let was_on = with(|st| std::mem::replace(&mut st.radios, Some(wp)).map(|b| b & WIFI_ON != 0)).flatten();
            // WLAN gerade eingeschaltet und Netzseite offen: neu suchen.
            if wp & WIFI_ON != 0 && was_on == Some(false) && with(|st| st.page == Some(Page::Wifi)) == Some(true) {
                crate::wifi::refresh(hwnd, WM_NETWORKS, true);
            }
            InvalidateRect(hwnd, null(), 0);
            0
        }
        WM_NETWORKS => {
            if let Some(list) = crate::wifi::take() {
                let on_page = with(|st| {
                    if let Some((ssid, _)) = &st.joining {
                        if list.iter().any(|n| n.connected && &n.ssid == ssid) {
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
                Some(Act::Project) => {
                    hide(hwnd);
                    send_keys(&[(VK_LWIN, false), (b'P' as u16, false), (b'P' as u16, true), (VK_LWIN, true)]);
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
                Some(Act::Battery) => {
                    hide(hwnd);
                    shell_open("ms-settings:batterysaver", "", SW_SHOWNORMAL);
                }
                Some(Act::List(flow)) => show_page(hwnd, Some(Page::Audio(flow))),
                Some(Act::WifiList) => {
                    // Ausgeschaltet: erst einschalten, die Liste folgt.
                    if with(|st| st.radios.is_some_and(|b| b & WIFI_PRESENT != 0 && b & WIFI_ON == 0)) == Some(true) {
                        toggle_radio(RadioKind::WiFi);
                    }
                    show_page(hwnd, Some(Page::Wifi));
                }
                Some(Act::Network(i)) => {
                    let pick = with(|st| st.networks.as_ref().and_then(|v| v.get(i).cloned())).flatten();
                    if let Some(n) = pick {
                        match crate::wifi::connect(&n) {
                            crate::wifi::Join::Started => {
                                with(|st| st.joining = Some((n.ssid.clone(), 0)));
                            }
                            crate::wifi::Join::NeedsPassword => {
                                // Kennwort-Eingabe übernimmt die Netzwerkauswahl von Windows.
                                hide(hwnd);
                                shell_open("ms-availablenetworks:", "", SW_SHOWNORMAL);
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
                Some(Act::MoreWifi) => {
                    hide(hwnd);
                    shell_open("ms-settings:network-wifi", "", SW_SHOWNORMAL);
                }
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
                    hide(hwnd);
                    shell_open("ms-settings:sound", "", SW_SHOWNORMAL);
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
                Some(Act::Wifi | Act::WifiList | Act::Network(_) | Act::Disconnect(_)) => "ms-settings:network-wifi",
                Some(Act::Bluetooth) => "ms-settings:bluetooth",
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
            dpi: 0,
            fonts: None,
            radios: None,
            status: None,
            page: None,
            devices: Vec::new(),
            networks: None,
            joining: None,
            ticks: 0,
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
    HWND_QUICK.store(hwnd, Ordering::Relaxed);
}
