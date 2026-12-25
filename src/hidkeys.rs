//! Helligkeit und Lautstärke aus HID-Tasten ("Consumer Control"), nur im
//! Shell-Modus – sonst Explorers Aufgabe.
//!
//! Die Smart Gestures von ASUS (Wischen am Touchpad-Rand) erkennt der Treiber
//! AsusPTPFilter; er schickt sie als HID-Tasten, je Schritt gedrückt und gleich
//! wieder losgelassen:
//!
//! | Rand | Usage (Seite 0x0C) | ohne Explorer |
//! |---|---|---|
//! | rechts | 0x6F / 0x70 Helligkeit | niemand – hier per Raw Input bedient |
//! | links | 0xE9 / 0xEA Lautstärke | hidserv macht VK_VOLUME_* daraus (`keyhook`) |
//! | oben | Tastatur: Pfeil rechts / links | geht direkt an die aktive App |
//!
//! Raw Input kommt ereignisgesteuert an die Leiste (WM_INPUT): kein Takt, kein
//! Thread, kein Speicher im Leerlauf. Bleibt bei der Lautstärke der Tastencode
//! aus, wird nach kurzer Frist die HID-Taste selbst genommen.

use std::cell::Cell;
use std::mem::size_of;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::Instant;

use windows_sys::Win32::Devices::Display::*;
use windows_sys::Win32::Devices::HumanInterfaceDevice::*;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Storage::FileSystem::*;
use windows_sys::Win32::System::SystemInformation::GetTickCount64;
use windows_sys::Win32::System::IO::DeviceIoControl;
use windows_sys::Win32::UI::Input::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::util::{log, w16};

const PAGE_CONSUMER: u16 = 0x0C;
const USAGE_CONSUMER_CONTROL: u16 = 0x01;

/// DISPLAYPOLICY_BOTH (fehlt in windows-sys).
const POLICY_BOTH: u8 = 3;
/// Helligkeitsschritt in Prozentpunkten.
const STEP: i32 = 5;
/// So lange darf der Tastencode zu einer Lautstärke-Taste auf sich warten lassen.
const VOLUME_WAIT_MS: u32 = 150;
/// Timer-Kennung an der Leiste (deren eigene liegen darunter).
const TIMER_VOLUME: usize = 60;
const TIMER_SETTLE: usize = 61;
const TIMER_WHO: usize = 62;
const TIMER_SHOW: usize = 63;
/// So spät nach der letzten Taste steht Windows' eigener Schritt sicher fest.
const SHOW_MS: u32 = 250;
/// So lange hat Windows (Store-App-Host) Zeit, die Helligkeit selbst zu ändern.
const WHO_MS: u32 = 300;
/// So lange nach dem letzten Helligkeitsschritt wird das Ergebnis geprüft.
const SETTLE_MS: u32 = 300;
/// Folgt ein Schritt so schnell, zählt unser letzter Zielwert statt des
/// gelesenen (Windows blendet womöglich noch über).
const FADE_MS: u128 = 1000;

/// Zuletzt gesehener Lautstärke-Tastencode (GetTickCount64, 0 = noch nie).
static VOLUME_SEEN: AtomicU64 = AtomicU64::new(0);
/// Nur die ersten paar Tasten je Sitzung ins Log.
static LOGGED: AtomicU32 = AtomicU32::new(0);

thread_local! {
    /// Letzter gesetzter Helligkeitswert und wann.
    static LAST: Cell<Option<(i32, Instant)>> = const { Cell::new(None) };
    /// Mit Store-App-Host (`apphost`): Ändert Windows die Helligkeit selbst?
    /// `None` = noch nicht beobachtet.
    static WINDOWS_STEPS: Cell<Option<bool>> = const { Cell::new(None) };
    /// Beobachtung läuft: Wert vor der ersten Taste und Summe der Schritte.
    static WATCHED: Cell<Option<(i32, i32)>> = const { Cell::new(None) };
    /// Lautstärke-Schritte, die noch auf ihren Tastencode warten (letzter Befehl, Anzahl).
    static PENDING: Cell<(usize, u32)> = const { Cell::new((0, 0)) };
}

#[derive(Debug, PartialEq, Clone, Copy)]
enum Action {
    /// Helligkeit um so viele Punkte.
    Brightness(i32),
    /// wParam von `bar::WM_BAR_VOLUME` (0 stumm, 1 leiser, 2 lauter).
    Volume(usize),
}

fn action(usage: u16) -> Option<Action> {
    Some(match usage {
        0x6F => Action::Brightness(STEP),
        0x70 => Action::Brightness(-STEP),
        0xE2 => Action::Volume(0),
        0xEA => Action::Volume(1),
        0xE9 => Action::Volume(2),
        _ => return None,
    })
}

/// APPCOMMAND_VOLUME_* → wParam von `bar::WM_BAR_VOLUME`.
fn volume_command(lp: LPARAM) -> Option<usize> {
    match (lp >> 16) as u16 & 0x0FFF {
        8 => Some(0),
        9 => Some(1),
        10 => Some(2),
        _ => None,
    }
}

/// Aktueller Wert (Stromquelle laut `ucDisplayPolicy`: 1 Netz, 2 Akku).
fn level(b: &DISPLAY_BRIGHTNESS) -> i32 {
    (if b.ucDisplayPolicy == 1 { b.ucACBrightness } else { b.ucDCBrightness }) as i32
}

/// Beide Stromquellen gleich setzen: Am Testgerät (S5507QA, Netzbetrieb) meldet
/// Windows immer „Akku“ und nimmt einen reinen Netzwert zwar ohne Fehler an,
/// ändert aber nichts.
fn both(value: i32) -> DISPLAY_BRIGHTNESS {
    let v = value.clamp(0, 100) as u8;
    DISPLAY_BRIGHTNESS { ucDisplayPolicy: POLICY_BOTH, ucACBrightness: v, ucDCBrightness: v }
}

fn stepped(now: i32, base: Option<i32>, delta: i32) -> i32 {
    (base.unwrap_or(now) + delta).clamp(0, 100)
}

fn log_some(text: impl FnOnce() -> String) {
    if LOGGED.fetch_add(1, Ordering::Relaxed) < 12 {
        log(&text());
    }
}

unsafe fn register(flags: RAWINPUTDEVICE_FLAGS, target: HWND) -> bool {
    let d = RAWINPUTDEVICE { usUsagePage: PAGE_CONSUMER, usUsage: USAGE_CONSUMER_CONTROL, dwFlags: flags, hwndTarget: target };
    RegisterRawInputDevices(&d, 1, size_of::<RAWINPUTDEVICE>() as u32) != 0
}

/// Explorer ist weg: HID-Tasten an die Leiste melden lassen (mehrfach harmlos).
pub unsafe fn start(bar: HWND) {
    if !register(RIDEV_INPUTSINK, bar) {
        log(&format!("HID-Tasten (Helligkeit) nicht verfügbar (Fehler {})", GetLastError()));
    }
}

/// Aus dem Tastaturhook bzw. vom Shell-Hook: Windows hat die Lautstärketaste
/// selbst geliefert, die HID-Taste wird nicht zusätzlich gezählt.
pub fn volume_seen() {
    VOLUME_SEEN.store(unsafe { GetTickCount64() }, Ordering::Relaxed);
}

/// Shell-Hook HSHELL_APPCOMMAND: Lautstärkebefehl, den keine App wollte.
/// (Die Tasten selbst schluckt `keyhook`, sie kommen hier nicht noch einmal an.)
pub unsafe fn on_appcommand(bar: HWND, lp: LPARAM) {
    if !crate::shellmode::active() {
        return;
    }
    if let Some(cmd) = volume_command(lp) {
        volume_seen();
        PostMessageW(bar, crate::bar::WM_BAR_VOLUME, cmd, 0);
    }
}

/// WM_INPUT an der Leiste. Der Aufrufer reicht die Nachricht danach an
/// DefWindowProc weiter (Aufräumen).
pub unsafe fn on_input(bar: HWND, lp: LPARAM) {
    // Explorer hat wieder übernommen: abmelden.
    if !crate::shellmode::active() {
        register(RIDEV_REMOVE, null_mut());
        return;
    }
    // u64: RAWINPUT muss auf 8 Byte ausgerichtet sein. Consumer-Berichte sind
    // wenige Byte lang; größere werden ausgelassen.
    let mut buf = [0u64; 64];
    let mut size = size_of_val(&buf) as u32;
    let head = size_of::<RAWINPUTHEADER>() as u32;
    let got = GetRawInputData(lp as HRAWINPUT, RID_INPUT, buf.as_mut_ptr().cast(), &mut size, head);
    let data_at = size_of::<RAWINPUTHEADER>() + std::mem::offset_of!(RAWHID, bRawData);
    if got == u32::MAX || (got as usize) < data_at {
        return;
    }
    let header = &*(buf.as_ptr() as *const RAWINPUTHEADER);
    if header.dwType != RIM_TYPEHID {
        return;
    }
    let bytes = std::slice::from_raw_parts_mut(buf.as_mut_ptr().cast::<u8>(), got as usize);
    let word = |at: usize| u32::from_ne_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]) as usize;
    let (len, count) = (word(size_of::<RAWINPUTHEADER>()), word(size_of::<RAWINPUTHEADER>() + 4));
    if len == 0 {
        return;
    }
    // Beschreibung des Geräts, um den Bericht zu lesen (Aufbau je Gerät anders).
    let mut need = 0u32;
    if GetRawInputDeviceInfoW(header.hDevice, RIDI_PREPARSEDDATA, null_mut(), &mut need) != 0 || need == 0 {
        return;
    }
    let mut desc = vec![0u64; (need as usize).div_ceil(8)];
    let r = GetRawInputDeviceInfoW(header.hDevice, RIDI_PREPARSEDDATA, desc.as_mut_ptr().cast(), &mut need);
    if r == u32::MAX || r == 0 {
        return;
    }
    for report in bytes[data_at..].chunks_exact_mut(len).take(count) {
        let mut usages = [0u16; 16];
        let mut n = usages.len() as u32;
        let s = HidP_GetUsages(HidP_Input, PAGE_CONSUMER, 0, usages.as_mut_ptr(), &mut n, desc.as_ptr() as PHIDP_PREPARSED_DATA, report.as_mut_ptr(), len as u32);
        if s != HIDP_STATUS_SUCCESS {
            continue;
        }
        // Loslassen meldet keine Usage: gezählt wird nur das Drücken.
        for &u in &usages[..(n as usize).min(usages.len())] {
            match action(u) {
                Some(Action::Brightness(d)) => brightness(bar, u, d),
                Some(Action::Volume(cmd)) => volume(bar, u, cmd),
                None => {}
            }
        }
    }
}

unsafe fn volume(bar: HWND, usage: u16, cmd: usize) {
    log_some(|| format!("HID-Taste 0x{usage:02X} (Lautstärke)"));
    let (last, n) = PENDING.get();
    PENDING.set((cmd, if last == cmd { n + 1 } else { 1 }));
    // Bei jedem Schritt neu: entschieden wird, wenn die Geste kurz ruht.
    SetTimer(bar, TIMER_VOLUME, VOLUME_WAIT_MS, Some(volume_due));
}

/// Kam zu den HID-Tasten kein Tastencode, die Schritte selbst ausführen.
unsafe extern "system" fn volume_due(bar: HWND, _: u32, id: usize, _: u32) {
    KillTimer(bar, id);
    let (cmd, n) = PENDING.replace((0, 0));
    let seen = VOLUME_SEEN.load(Ordering::Relaxed);
    if seen != 0 && GetTickCount64().saturating_sub(seen) < 2000 {
        return;
    }
    log_some(|| format!("Lautstärke: kein Tastencode von Windows, {n} Schritt(e) direkt"));
    // Stummschalten kippt: höchstens einmal.
    for _ in 0..if cmd == 0 { n.min(1) } else { n.min(50) } {
        PostMessageW(bar, crate::bar::WM_BAR_VOLUME, cmd, 0);
    }
}

/// Helligkeitstaste. Mit laufendem Store-App-Host kann Windows sie selbst
/// bedienen (Log vom Testgerät: 70 statt der gesetzten 60) – beide zusammen
/// verstellten sie doppelt. Deshalb beim ersten Mal nur zusehen: Ändert sich
/// der Wert von allein, bleibt es Windows' Aufgabe, sonst ist es unsere.
unsafe fn brightness(bar: HWND, usage: u16, delta: i32) {
    if !crate::apphost::ready() {
        return step(bar, usage, delta);
    }
    match WINDOWS_STEPS.get() {
        // Windows stellt, zeigt ohne Explorer aber keine Anzeige: die kommt von
        // hier, sofort und noch einmal mit dem endgültigen Wert.
        Some(true) => {
            show_level();
            SetTimer(bar, TIMER_SHOW, SHOW_MS, Some(show_due));
        }
        Some(false) => step(bar, usage, delta),
        None => {
            let before = match WATCHED.get() {
                Some((level, sum)) => Some((level, sum + delta)),
                None => Lcd::open().and_then(|lcd| lcd.get()).ok().map(|level| (level, delta)),
            };
            WATCHED.set(before);
            SetTimer(bar, TIMER_WHO, WHO_MS, Some(who_steps));
        }
    }
}

/// Set the built-in display to `percent` (Command Center). The error is a
/// Windows error code, e.g. when there is no such display.
pub unsafe fn set_brightness(percent: u8) -> Result<(), u32> {
    // A key press right after continues from here.
    LAST.set(Some((percent.min(100) as i32, Instant::now())));
    Lcd::open()?.set(percent as i32)
}

/// Aktuelle Helligkeit kurz anzeigen, ohne sie zu ändern.
unsafe fn show_level() {
    if let Ok(v) = Lcd::open().and_then(|lcd| lcd.get()) {
        crate::taskview::osd_text(tf!("Helligkeit {} %", "Brightness {} %", v));
    }
}

unsafe extern "system" fn show_due(bar: HWND, _: u32, id: usize, _: u32) {
    KillTimer(bar, id);
    show_level();
}

unsafe extern "system" fn who_steps(bar: HWND, _: u32, id: usize, _: u32) {
    KillTimer(bar, id);
    let Some((before, sum)) = WATCHED.take() else { return };
    let Ok(now) = Lcd::open().and_then(|lcd| lcd.get()) else { return };
    // Am Anschlag ändert sich nichts, egal wer zuständig ist: nichts daraus schließen.
    if now == before && stepped(before, None, sum) == before {
        return;
    }
    WINDOWS_STEPS.set(Some(now != before));
    log(&format!("Helligkeit mit Store-App-Host: {before} → {now}, Windows stellt selbst: {}", now != before));
    if now != before {
        show_level();
        SetTimer(bar, TIMER_SHOW, SHOW_MS, Some(show_due));
    } else {
        step(bar, if sum > 0 { 0x6F } else { 0x70 }, sum);
    }
}

unsafe fn step(bar: HWND, usage: u16, delta: i32) {
    let t = Instant::now();
    let base = LAST.get().filter(|(_, at)| at.elapsed().as_millis() < FADE_MS).map(|(v, _)| v);
    let result = Lcd::open().and_then(|lcd| {
        let new = stepped(lcd.get()?, base, delta);
        lcd.set(new)?;
        Ok(new)
    });
    log_some(|| format!("HID-Taste 0x{usage:02X} (Helligkeit): {result:?} nach {} ms", t.elapsed().as_millis()));
    if let Ok(v) = result {
        LAST.set(Some((v, Instant::now())));
        crate::taskview::osd_text(tf!("Helligkeit {} %", "Brightness {} %", v));
        // Bei schnellen Folgen bleibt Windows manchmal knapp daneben stehen:
        // einmal nachsehen, wenn die Geste ruht.
        SetTimer(bar, TIMER_SETTLE, SETTLE_MS, Some(settle));
    }
}

unsafe extern "system" fn settle(bar: HWND, _: u32, id: usize, _: u32) {
    KillTimer(bar, id);
    let Some((want, _)) = LAST.get() else { return };
    let result = Lcd::open().and_then(|lcd| {
        let now = lcd.get()?;
        if now != want {
            lcd.set(want)?;
        }
        Ok(now)
    });
    if result != Ok(want) {
        log_some(|| format!("Helligkeit: {result:?} statt {want}, nachgestellt"));
    }
}

/// Eingebauter Bildschirm (`\\.\LCD`), ohne Adminrechte bedienbar. Fehler sind
/// Windows-Fehlercodes, z. B. wenn kein eingebauter Bildschirm an ist.
struct Lcd(HANDLE);

impl Lcd {
    unsafe fn open() -> Result<Lcd, u32> {
        let h = CreateFileW(w16(r"\\.\LCD").as_ptr(), GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE, null(), OPEN_EXISTING, 0, null_mut());
        if h == INVALID_HANDLE_VALUE { Err(GetLastError()) } else { Ok(Lcd(h)) }
    }

    unsafe fn get(&self) -> Result<i32, u32> {
        let mut b = both(0);
        let (size, mut got) = (size_of::<DISPLAY_BRIGHTNESS>() as u32, 0u32);
        if DeviceIoControl(self.0, IOCTL_VIDEO_QUERY_DISPLAY_BRIGHTNESS, null(), 0, (&raw mut b).cast(), size, &mut got, null_mut()) == 0 {
            return Err(GetLastError());
        }
        if got < size { Err(ERROR_INVALID_DATA) } else { Ok(level(&b)) }
    }

    unsafe fn set(&self, value: i32) -> Result<(), u32> {
        let b = both(value);
        let mut got = 0u32;
        let ok = DeviceIoControl(self.0, IOCTL_VIDEO_SET_DISPLAY_BRIGHTNESS, (&raw const b).cast(), size_of::<DISPLAY_BRIGHTNESS>() as u32, null_mut(), 0, &mut got, null_mut());
        if ok == 0 { Err(GetLastError()) } else { Ok(()) }
    }
}

impl Drop for Lcd {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asus_gesture_usages() {
        assert_eq!(action(0x6F), Some(Action::Brightness(STEP)));
        assert_eq!(action(0x70), Some(Action::Brightness(-STEP)));
        assert_eq!(action(0xE9), Some(Action::Volume(2)));
        assert_eq!(action(0xEA), Some(Action::Volume(1)));
        // Losgelassen bzw. andere Tasten (Play/Pause): nicht unsere.
        assert_eq!(action(0), None);
        assert_eq!(action(0xCD), None);
    }

    #[test]
    fn appcommand_volume() {
        assert_eq!(volume_command(8 << 16), Some(0));
        assert_eq!(volume_command(9 << 16), Some(1));
        // Geräte-Bits (FAPPCOMMAND_OEM) zählen nicht.
        assert_eq!(volume_command((0x1000 | 10) << 16), Some(2));
        assert_eq!(volume_command(14 << 16), None);
    }

    #[test]
    fn brightness_steps() {
        let b = both(51);
        assert_eq!((b.ucDisplayPolicy, b.ucACBrightness, b.ucDCBrightness), (3, 51, 51));
        assert_eq!(level(&DISPLAY_BRIGHTNESS { ucDisplayPolicy: 2, ucACBrightness: 80, ucDCBrightness: 46 }), 46);
        assert_eq!(level(&DISPLAY_BRIGHTNESS { ucDisplayPolicy: 1, ucACBrightness: 80, ucDCBrightness: 46 }), 80);
        assert_eq!(stepped(46, None, 5), 51);
        assert_eq!(stepped(98, None, 5), 100);
        // Schnelle Folge: vom letzten Ziel aus, nicht unter 0.
        assert_eq!(stepped(50, Some(3), -5), 0);
    }
}
