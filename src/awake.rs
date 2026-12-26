//! Wach halten (wie PowerToys Awake): Standby – auf Wunsch auch das Abschalten
//! des Bildschirms – verhindern, für immer oder für eine feste Zeit.
//!
//! Kein eigener Thread, kein Fenster, kein Prozess: `SetThreadExecutionState`
//! auf dem UI-Thread der Leiste (der lebt so lange wie Lightbar) und höchstens
//! ein Timer der Hauptleiste für das Ende. Der Zustand sind drei Atomics; das
//! Ende des Prozesses hebt die Anforderung von selbst auf. Gemerkt wird er in
//! `awake.txt`, damit er einen Neustart (Watchdog, Update) übersteht.

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};

use windows_sys::Win32::System::Power::{SetThreadExecutionState, ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED};
use windows_sys::Win32::UI::WindowsAndMessaging::{KillTimer, SetTimer};

use crate::menus::Item;

/// Timer-ID auf der Hauptleiste (siehe `bar::TIMER_*`).
pub const TIMER: usize = 40;

/// Menü-IDs 960–969 (frei neben den anderen Bereichen).
pub const ID_OFF: usize = 960;
pub const ID_FOREVER: usize = 961;
const ID_TIMED: usize = 962; // 962–966: Einträge aus `DURATIONS`
const ID_SCREEN: usize = 969;

/// Feste Zeiten in Minuten.
const DURATIONS: [u64; 5] = [30, 60, 120, 240, 480];

const OFF: u8 = 0;
const FOREVER: u8 = 1;
const TIMED: u8 = 2;

static MODE: AtomicU8 = AtomicU8::new(OFF);
/// Ende als Unix-Zeit in Sekunden (nur bei `TIMED`). Wanduhr statt
/// Tick-Zähler, damit das Ende auch nach Standby und Neustart stimmt.
static UNTIL: AtomicU64 = AtomicU64::new(0);
static SCREEN: AtomicBool = AtomicBool::new(false);

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn path() -> Option<std::path::PathBuf> {
    crate::util::data_dir().map(|d| d.join("awake.txt"))
}

/// `awake.txt` auswerten: (Modus, Ende, Bildschirm an).
fn parse(text: &str) -> (u8, u64, bool) {
    let (mut mode, mut until, mut screen) = (OFF, 0, false);
    for line in text.lines() {
        let Some((k, v)) = line.split_once('=') else { continue };
        match (k.trim(), v.trim()) {
            ("mode", "forever") => mode = FOREVER,
            ("mode", "timed") => mode = TIMED,
            ("until", v) => until = v.parse().unwrap_or(0),
            ("screen", v) => screen = v == "1",
            _ => {}
        }
    }
    (mode, until, screen)
}

fn serialize(mode: u8, until: u64, screen: bool) -> String {
    let m = match mode {
        FOREVER => "forever",
        TIMED => "timed",
        _ => "off",
    };
    format!("mode={m}\nuntil={until}\nscreen={}\n", if screen { 1 } else { 0 })
}

fn save() {
    if let Some(p) = path() {
        let text = serialize(MODE.load(Ordering::Relaxed), UNTIL.load(Ordering::Relaxed), SCREEN.load(Ordering::Relaxed));
        let _ = crate::util::write_atomic(&p, text.as_bytes());
    }
}

/// Anforderung an Windows melden und den Timer für das Ende stellen.
/// Nur auf dem UI-Thread der Leiste aufrufen: die Anforderung gilt je Thread.
unsafe fn apply() {
    let bar = crate::bar::hwnd();
    let mode = MODE.load(Ordering::Relaxed);
    if mode == TIMED {
        let left = UNTIL.load(Ordering::Relaxed).saturating_sub(now());
        if left == 0 {
            MODE.store(OFF, Ordering::Relaxed);
            save();
            return apply();
        }
        // SetTimer nimmt höchstens ~24 Tage; bei Bedarf einfach erneut stellen.
        SetTimer(bar, TIMER, (left * 1000).min(0x7FFF_FFFF) as u32, None);
    } else {
        KillTimer(bar, TIMER);
    }
    let flags = match mode {
        OFF => ES_CONTINUOUS,
        _ if SCREEN.load(Ordering::Relaxed) => ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED,
        _ => ES_CONTINUOUS | ES_SYSTEM_REQUIRED,
    };
    if SetThreadExecutionState(flags) == 0 {
        crate::util::log("Wach halten: SetThreadExecutionState fehlgeschlagen");
    }
}

/// Beim Start der Hauptleiste: gemerkten Zustand übernehmen.
pub unsafe fn restore() {
    let Some(text) = path().and_then(|p| std::fs::read_to_string(p).ok()) else { return };
    let (mode, until, screen) = parse(&text);
    MODE.store(mode, Ordering::Relaxed);
    UNTIL.store(until, Ordering::Relaxed);
    SCREEN.store(screen, Ordering::Relaxed);
    if mode != OFF {
        apply();
    }
}

/// Timer der Hauptleiste abgelaufen – oder nach dem Standby nachsehen.
pub unsafe fn check() {
    if MODE.load(Ordering::Relaxed) == TIMED {
        apply();
    }
}

fn set(mode: u8, minutes: u64) {
    MODE.store(mode, Ordering::Relaxed);
    UNTIL.store(if mode == TIMED { now() + minutes * 60 } else { 0 }, Ordering::Relaxed);
}

/// Text für die Endzeit ("Endet um 14:30"), leer wenn nicht befristet.
pub unsafe fn end_label() -> String {
    if MODE.load(Ordering::Relaxed) != TIMED {
        return String::new();
    }
    let left_min = UNTIL.load(Ordering::Relaxed).saturating_sub(now()).div_ceil(60);
    let mut t: windows_sys::Win32::Foundation::SYSTEMTIME = std::mem::zeroed();
    windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut t);
    let end = (t.wHour as u64 * 60 + t.wMinute as u64 + left_min) % (24 * 60);
    tf!("Endet um {:02}:{:02} (noch {} min)", "Ends at {:02}:{:02} ({} min left)", end / 60, end % 60, left_min)
}

/// Untermenü für das Kontextmenü der Leiste. `end` kommt von `end_label`.
pub fn menu(end: &str) -> Item<'_> {
    let mode = MODE.load(Ordering::Relaxed);
    let until = UNTIL.load(Ordering::Relaxed);
    let left = until.saturating_sub(now());
    let labels = [t!("30 Minuten", "30 minutes"), t!("1 Stunde", "1 hour"), t!("2 Stunden", "2 hours"), t!("4 Stunden", "4 hours"), t!("8 Stunden", "8 hours")];
    let mut v = vec![Item::Check(ID_OFF, t!("Aus", "Off"), mode == OFF), Item::Check(ID_FOREVER, t!("Dauerhaft", "Indefinitely"), mode == FOREVER)];
    // Häkchen an der zuletzt gewählten Dauer: die kleinste, die das Ende noch abdeckt.
    let picked = (mode == TIMED).then(|| DURATIONS.iter().position(|&m| left <= m * 60).unwrap_or(DURATIONS.len() - 1));
    v.extend(labels.into_iter().enumerate().map(|(i, l)| Item::Check(ID_TIMED + i, l, picked == Some(i))));
    if !end.is_empty() {
        v.push(Item::Label(end));
    }
    v.push(Item::Sep);
    v.push(Item::Check(ID_SCREEN, t!("Bildschirm eingeschaltet lassen", "Keep screen on"), SCREEN.load(Ordering::Relaxed)));
    let title = if mode == OFF { t!("Wach halten", "Keep awake") } else { t!("Wach halten (an)", "Keep awake (on)") };
    Item::Sub(title, v)
}

/// Menübefehl ausführen; `false`, wenn die ID nicht hierher gehört.
pub unsafe fn command(id: usize) -> bool {
    match id {
        ID_OFF => set(OFF, 0),
        ID_FOREVER => set(FOREVER, 0),
        n if (ID_TIMED..ID_TIMED + DURATIONS.len()).contains(&n) => set(TIMED, DURATIONS[n - ID_TIMED]),
        ID_SCREEN => {
            SCREEN.fetch_xor(true, Ordering::Relaxed);
        }
        _ => return false,
    }
    apply();
    save();
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        assert_eq!(parse(""), (OFF, 0, false));
        for (m, u, s) in [(OFF, 0, true), (FOREVER, 0, false), (TIMED, 1_800_000_000, true)] {
            assert_eq!(parse(&serialize(m, u, s)), (m, u, s));
        }
        assert_eq!(parse("mode=bogus\nscreen=x\n"), (OFF, 0, false));
    }
}
