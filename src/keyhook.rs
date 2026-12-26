//! Win-Taste übernehmen: Low-Level-Tastaturhook auf eigenem Thread.
//!
//! Win allein öffnet unser Startmenü, Win+S die Suche, Win+X das Kontextmenü,
//! Win+A die Schnelleinstellungen, Win+T/Win+B den Tastaturfokus in der
//! Leiste bzw. im Infobereich, Win+1…9/0 die Taskleisten-Apps (mit Shift
//! neue Instanz, mit Strg letztes Fenster, mit Alt Sprungliste). Andere
//! Kombinationen wie Win+L oder Win+V laufen unverändert an Windows
//! durch. Damit Windows beim Loslassen nicht zusätzlich sein eigenes
//! Startmenü öffnet, schicken wir vorher eine unbelegte Maskierungstaste (0xE8) – Windows sieht dann eine Kombination.
//!
//! Der Hook läuft auf einem eigenen Thread, damit er nie hinter langsamer
//! UI-Arbeit wartet (Windows entfernt Hooks, die zu oft zu lange brauchen).

use std::mem::zeroed;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU32, Ordering};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::{bar, start};
use crate::util::send_keys;

const VK_MASK: VIRTUAL_KEY = 0xE8;
#[cfg(test)]
const VK_KEY_S: u16 = b'S' as u16;
#[cfg(test)]
const VK_KEY_T: u16 = b'T' as u16;
#[cfg(test)]
const VK_KEY_B: u16 = b'B' as u16;
#[cfg(test)]
const VK_KEY_D: u16 = b'D' as u16;

static WIN_DOWN: AtomicBool = AtomicBool::new(false);
/// Lightbars Alt+Tab-Umschalter ist offen (nur im Shell-Modus).
static ALT_TAB: AtomicBool = AtomicBool::new(false);
static COMBO: AtomicBool = AtomicBool::new(false);
/// Eine Kombi-Taste wurde von uns geschluckt – Windows hat dann nur Win
/// gesehen und würde beim Loslassen sein Startmenü öffnen.
static SWALLOWED: AtomicBool = AtomicBool::new(false);
/// Gerade gehaltene, geschluckte Kombi-Taste (0 = keine) – gegen Tastenwiederholung.
static SWALLOWED_VK: AtomicU16 = AtomicU16::new(0);

/// Tatsächlicher Zustand vor dem aktuellen Ereignis (im LL-Hook verlässlich).
unsafe fn win_physically_down() -> bool {
    (GetAsyncKeyState(VK_LWIN as i32) as u16 & 0x8000) != 0 || (GetAsyncKeyState(VK_RWIN as i32) as u16 & 0x8000) != 0
}

/// Gedrückte Zusatztasten neben Win: (Shift, Strg, Alt).
unsafe fn modifiers() -> (bool, bool, bool) {
    let down = |k: VIRTUAL_KEY| GetAsyncKeyState(k as i32) as u16 & 0x8000 != 0;
    (down(VK_SHIFT), down(VK_CONTROL), down(VK_MENU))
}

/// Win+Taste → (Zielfenster, Nachricht, wParam), `None` = an Windows durchlassen.
unsafe fn shortcut(vk: u16, mods: (bool, bool, bool)) -> Option<(HWND, u32, usize)> {
    let a = action(vk, mods)?;
    // Diese Kürzel bedient sonst Explorer; ohne ihn übernimmt Lightbar sie.
    let shell_only = matches!(a, Action::Notifications | Action::Desktop | Action::Snap(_) | Action::Snip | Action::TaskView | Action::VDesk(_) | Action::Shell(_));
    if shell_only && !crate::shellmode::active() {
        return None;
    }
    // Switched off in the bar menu: the keys go to Windows again.
    if a == Action::Command && !crate::settings::get().command_center {
        return None;
    }
    if a == Action::Timeline && !crate::settings::get().activity {
        return None;
    }
    Some(match a {
        Action::Search => (start::hwnd(), start::WM_TOGGLE, 1),
        Action::WinX => (bar::hwnd(), bar::WM_BAR_WINX, 0),
        Action::Quick => (bar::hwnd(), bar::WM_BAR_QUICK, 0),
        Action::Notifications => (bar::hwnd(), bar::WM_BAR_NOTIFICATIONS, 0),
        Action::Desktop => (bar::hwnd(), bar::WM_BAR_DESKTOP, 0),
        Action::Snap(d) => (bar::hwnd(), bar::WM_BAR_SNAP, d as usize),
        Action::Snip => (bar::hwnd(), bar::WM_BAR_SNIP, 0),
        Action::TextExtract => (bar::hwnd(), bar::WM_BAR_TEXTEXT, 0),
        Action::Paste(wp) => (bar::hwnd(), bar::WM_BAR_PASTE, wp),
        Action::TaskView => (bar::hwnd(), bar::WM_BAR_TASKVIEW, 0),
        Action::VDesk(op) => (bar::hwnd(), bar::WM_BAR_VDESK, op),
        Action::Fullscreen => (bar::hwnd(), bar::WM_BAR_FULLSCREEN, 0),
        Action::FocusTasks => (bar::hwnd(), bar::WM_BAR_FOCUS, 0),
        Action::FocusTray => (bar::hwnd(), bar::WM_BAR_TRAYFOCUS, 0),
        Action::App(n) => (bar::hwnd(), bar::WM_BAR_NUM, n),
        Action::NewInstance(n) => (bar::hwnd(), bar::WM_BAR_NUM_NEW, n),
        Action::LastWindow(n) => (bar::hwnd(), bar::WM_BAR_NUM_LAST, n),
        Action::JumpList(n) => (bar::hwnd(), bar::WM_BAR_NUM_JUMP, n),
        Action::Crop => (bar::hwnd(), crate::crop::WM_BAR_CROP, 0),
        Action::Zone(next) => (bar::hwnd(), bar::WM_BAR_ZONE, next as usize),
        Action::Command => (bar::hwnd(), bar::WM_BAR_COMMAND, 0),
        Action::Timeline => (bar::hwnd(), bar::WM_BAR_COMMAND, 1),
        Action::Custom(i) => (bar::hwnd(), bar::WM_BAR_TARGET, i),
        Action::Shell(k) => (bar::hwnd(), bar::WM_BAR_SHELLKEY, k as usize),
    })
}

#[derive(Debug, PartialEq)]
enum Action {
    Search,
    WinX,
    Quick,
    /// Win+N: nur im Shell-Test (sonst bedient Explorer das Kürzel).
    Notifications,
    /// Win+D, Win+Pfeil, Win+Shift+S: ebenfalls nur im Shell-Test.
    Desktop,
    Snap(crate::winops::Snap),
    Snip,
    /// Win+Shift+T: Text Extractor (OCR eines Bildschirmausschnitts).
    TextExtract,
    /// Advanced Paste: Win+Shift+V (Menü) bzw. Win+Strg+Alt+V (reiner Text).
    Paste(usize),
    /// Win+Tab und Win+Strg+D/←/→/F4 (eigene Desktops), nur im Shell-Test.
    /// VDesk: 0 neu, 1 zurück, 2 weiter, 3 schließen, 4/5 Fenster zurück/weiter.
    TaskView,
    VDesk(usize),
    /// Aktives Fenster ins Vollbild ohne Titelleiste und zurück.
    Fullscreen,
    FocusTasks,
    FocusTray,
    App(usize),
    NewInstance(usize),
    LastWindow(usize),
    JumpList(usize),
    /// Win+Strg+Shift+T: Crop and Lock (`crop`), auch ohne Shell-Modus.
    Crop,
    /// Win+Alt+←/→: aktives Fenster in die vorige/nächste Fensterzone (`zones`).
    Zone(bool),
    /// Win+E, Win+R, Win+P … (`shellkeys`), nur im Shell-Modus.
    Shell(crate::shellkeys::Key),
    /// Win+Alt+Space: Command Center (`command`).
    Command,
    /// Win+Alt+Y: activity timeline.
    Timeline,
    /// Shortcut of something the user named (`shortcuts::target`).
    Custom(usize),
}

/// Welche Win-Kombination wir selbst bedienen (testbar). Zahlen 1…9 und
/// 0 (= zehnte App) wie bei Windows, mit genau einer Zusatztaste:
/// Shift = neue Instanz, Strg = letztes aktives Fenster, Alt = Sprungliste.
fn action(vk: u16, (shift, ctrl, alt): (bool, bool, bool)) -> Option<Action> {
    use crate::shortcuts::Named as N;
    use crate::shellkeys::Key;
    use crate::winops::Snap;
    // Anpassbare Kürzel (shortcuts.txt, sonst die Vorgaben).
    if let Some(n) = crate::shortcuts::lookup(vk, (shift, ctrl, alt)) {
        return Some(match n {
            N::Search => Action::Search,
            N::WinX => Action::WinX,
            N::Quick => Action::Quick,
            N::Notifications => Action::Notifications,
            N::FocusTasks => Action::FocusTasks,
            N::FocusTray => Action::FocusTray,
            N::Desktop => Action::Desktop,
            N::SnapLeft => Action::Snap(Snap::Left),
            N::SnapRight => Action::Snap(Snap::Right),
            N::SnapUp => Action::Snap(Snap::Up),
            N::SnapDown => Action::Snap(Snap::Down),
            N::Snip => Action::Snip,
            N::TextExtract => Action::TextExtract,
            N::AdvancedPaste => Action::Paste(crate::paste::MENU),
            N::PastePlain => Action::Paste(crate::paste::PLAIN),
            N::TaskView => Action::TaskView,
            N::DesktopNew => Action::VDesk(0),
            N::DesktopPrev => Action::VDesk(1),
            N::DesktopNext => Action::VDesk(2),
            N::DesktopClose => Action::VDesk(3),
            N::MovePrev => Action::VDesk(4),
            N::MoveNext => Action::VDesk(5),
            N::CropLock => Action::Crop,
            N::ZonePrev => Action::Zone(false),
            N::ZoneNext => Action::Zone(true),
            N::Fullscreen => Action::Fullscreen,
            N::Files => Action::Shell(Key::Files),
            N::Run => Action::Shell(Key::Run),
            N::Project => Action::Shell(Key::Project),
            N::Cast => Action::Shell(Key::Cast),
            N::Settings => Action::Shell(Key::Settings),
            N::Screenshot => Action::Shell(Key::Screenshot),
            N::CommandCenter => Action::Command,
            N::Timeline => Action::Timeline,
            N::Custom(i) => Action::Custom(i),
        });
    }
    let nth = match vk {
        0x31..=0x39 => Some((vk - 0x31) as usize),
        0x30 => Some(9),
        _ => None,
    }?;
    match (shift, ctrl, alt) {
        (false, false, false) => Some(Action::App(nth)),
        (true, false, false) => Some(Action::NewInstance(nth)),
        (false, true, false) => Some(Action::LastWindow(nth)),
        (false, false, true) => Some(Action::JumpList(nth)),
        _ => None,
    }
}

/// Kann das Loslassen dieser Taste das Tastaturlayout umgeschaltet haben?
/// Win+Leertaste, Alt+Umschalt, Strg+Umschalt (Windows-Standardkürzel).
fn layout_hotkey(vk: u16, win: bool, shift: bool, ctrl: bool, alt: bool) -> bool {
    let is_shift = matches!(vk, VK_SHIFT | VK_LSHIFT | VK_RSHIFT);
    let is_alt = matches!(vk, VK_MENU | VK_LMENU | VK_RMENU);
    let is_ctrl = matches!(vk, VK_CONTROL | VK_LCONTROL | VK_RCONTROL);
    (vk == VK_SPACE && win) || (is_shift && (alt || ctrl)) || ((is_alt || is_ctrl) && shift)
}

/// Bediente Kürzel aus simulierten Tasten (Gesten) – nur die ersten paar je
/// Sitzung ins Log, und nur der Tastencode der Kombi, nichts Getipptes.
static FOREIGN_LOGGED: AtomicU16 = AtomicU16::new(0);

fn log_foreign(vk: u16) {
    if FOREIGN_LOGGED.fetch_add(1, Ordering::Relaxed) < 5 {
        crate::util::log(&format!("Kürzel aus simulierter Eingabe (Geste) bedient: vk=0x{vk:02X}"));
    }
}

unsafe extern "system" fn hook(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let k = &*(lp as *const KBDLLHOOKSTRUCT);
        let injected = k.flags & LLKHF_INJECTED != 0;
        // Im Shell-Modus auch simulierte Tasten anderer Programme bedienen:
        // Touchpad-Gesten (MyAsus, Synaptics, Elan) senden Win+Tab, Win+D,
        // Win+Strg+Pfeil oder Alt+Tab – ohne Explorer nimmt die sonst niemand an.
        // Unsere eigenen (INJECT_TAG) bleiben außen vor, sonst Schleifen.
        let foreign = injected && k.dwExtraInfo != crate::util::INJECT_TAG;
        let handle = !injected || (foreign && crate::shellmode::active());
        let down = wp as u32 == WM_KEYDOWN || wp as u32 == WM_SYSKEYDOWN;
        let vk = k.vkCode as u16;
        // Layout womöglich umgeschaltet: Die Leiste sieht gleich nach (statt
        // ständig nachzufragen). Nur bei den wenigen betroffenen Tasten wird
        // der Zustand der anderen abgefragt.
        if !injected && !down && matches!(vk, VK_SPACE | VK_SHIFT | VK_LSHIFT | VK_RSHIFT | VK_MENU | VK_LMENU | VK_RMENU | VK_CONTROL | VK_LCONTROL | VK_RCONTROL) {
            let (shift, ctrl, alt) = modifiers();
            if layout_hotkey(vk, win_physically_down(), shift, ctrl, alt) {
                PostMessageW(bar::hwnd(), bar::WM_BAR_KBD, 0, 0);
            }
        }
        // Shell-Modus: Alt+Tab selbst bedienen (Windows' Ersatz ohne Explorer
        // zeigt nur Symbole in schwer nachvollziehbarer Reihenfolge).
        // Shell-Modus: Lautstärketasten (auch Fn+F2/F3 der Hersteller) bediente
        // sonst Explorer. Geschluckt, damit nichts doppelt verstellt.
        if handle && crate::shellmode::active() && matches!(vk, VK_VOLUME_MUTE | VK_VOLUME_DOWN | VK_VOLUME_UP) {
            crate::hidkeys::volume_seen();
            if down {
                let cmd = match vk {
                    VK_VOLUME_MUTE => 0,
                    VK_VOLUME_DOWN => 1,
                    _ => 2,
                };
                PostMessageW(bar::hwnd(), bar::WM_BAR_VOLUME, cmd, 0);
            }
            return 1;
        }
        if handle && crate::shellmode::active() {
            let alt_held = k.flags & LLKHF_ALTDOWN != 0;
            let ctrl = GetAsyncKeyState(VK_CONTROL as i32) as u16 & 0x8000 != 0;
            if vk == VK_TAB && alt_held && !ctrl && !win_physically_down() {
                if down {
                    if foreign {
                        log_foreign(vk);
                    }
                    ALT_TAB.store(true, Ordering::Relaxed);
                    let shift = GetAsyncKeyState(VK_SHIFT as i32) as u16 & 0x8000 != 0;
                    PostMessageW(bar::hwnd(), bar::WM_BAR_ALTTAB, shift as usize, 0);
                }
                return 1;
            }
            if ALT_TAB.load(Ordering::Relaxed) {
                if down && vk == VK_ESCAPE {
                    ALT_TAB.store(false, Ordering::Relaxed);
                    PostMessageW(bar::hwnd(), bar::WM_BAR_ALTTAB, 3, 0);
                    return 1;
                }
                if !down && matches!(vk, VK_MENU | VK_LMENU | VK_RMENU) {
                    ALT_TAB.store(false, Ordering::Relaxed);
                    // Sonst öffnete das Loslassen von Alt die Menüleiste der App.
                    send_keys(&[(VK_MASK, false), (VK_MASK, true)]);
                    PostMessageW(bar::hwnd(), bar::WM_BAR_ALTTAB, 2, 0);
                }
            }
        }
        if handle {
            // Losgelassene Kombi-Taste (egal in welchem Zweig, auch nach der
            // Win-Taste): der nächste Druck zählt wieder als neuer.
            if !down {
                let _ = SWALLOWED_VK.compare_exchange(vk, 0, Ordering::Relaxed, Ordering::Relaxed);
            }
            if vk == VK_LWIN || vk == VK_RWIN {
                if down {
                    // Neuer Druck – auch wenn wir das letzte Loslassen verpasst haben
                    // (Win+L: das kommt auf dem Sperrbildschirm an): Vor diesem Ereignis
                    // war dann keine Win-Taste wirklich unten. Tastenwiederholung beim
                    // Festhalten zählt nicht als neuer Druck.
                    if !WIN_DOWN.swap(true, Ordering::Relaxed) || !win_physically_down() {
                        // Geänderte shortcuts.txt übernehmen (nur Änderungsdatum prüfen).
                        crate::shortcuts::refresh();
                        COMBO.store(false, Ordering::Relaxed);
                        SWALLOWED.store(false, Ordering::Relaxed);
                        SWALLOWED_VK.store(0, Ordering::Relaxed);
                    }
                } else {
                    WIN_DOWN.store(false, Ordering::Relaxed);
                    // Nur maskieren, wenn Windows sonst sein Startmenü öffnen
                    // würde. Bei durchgelassenen Kombis (Win+V, Win+.) würde der
                    // zusätzliche Tastendruck deren Fenster gleich wieder schließen.
                    if !COMBO.load(Ordering::Relaxed) || SWALLOWED.load(Ordering::Relaxed) {
                        send_keys(&[(VK_MASK, false), (VK_MASK, true)]);
                    }
                    if !COMBO.load(Ordering::Relaxed) {
                        PostMessageW(start::hwnd(), start::WM_TOGGLE, 0, 0);
                    }
                }
            } else if WIN_DOWN.load(Ordering::Relaxed) && !win_physically_down() {
                // Loslassen verpasst (z. B. Win+L: das Up kommt auf dem Sperrbildschirm an).
                WIN_DOWN.store(false, Ordering::Relaxed);
            } else if WIN_DOWN.load(Ordering::Relaxed) {
                COMBO.store(true, Ordering::Relaxed);
                // Kürzel, die wir selbst bedienen; die Taste wird geschluckt.
                // Alles andere – auch mit Shift/Strg/Alt (Win+Shift+S =
                // Bildschirmausschnitt, Strg+Win+Pfeil = Desktops) – gehört Windows.
                let Some((target, msg, wp)) = shortcut(vk, modifiers()) else {
                    return CallNextHookEx(null_mut(), code, wp, lp);
                };
                // Alt allein gedrückt und wieder losgelassen öffnet in vielen Apps
                // die Menüleiste – die geschluckte Zahl dazwischen sieht die App
                // nicht. Eine unbelegte Taste dazwischen verhindert das.
                if down && (msg == bar::WM_BAR_NUM_JUMP || msg == bar::WM_BAR_ZONE || (matches!(msg, bar::WM_BAR_PASTE | bar::WM_BAR_COMMAND | bar::WM_BAR_TARGET) && modifiers().2)) {
                    send_keys(&[(VK_MASK, false), (VK_MASK, true)]);
                }
                // Nur beim ersten Druck auslösen: Tastenwiederholung beim
                // Festhalten (Win+S gedrückt) würde sonst wiederholt umschalten.
                // Geschluckt wird trotzdem jedes Ereignis.
                if down && SWALLOWED_VK.swap(vk, Ordering::Relaxed) != vk {
                    if foreign {
                        log_foreign(vk);
                    }
                    PostMessageW(target, msg, wp, 0);
                }
                SWALLOWED.store(true, Ordering::Relaxed);
                return 1;
            }
        }
    }
    CallNextHookEx(null_mut(), code, wp, lp)
}

/// Thread-Nachricht an den Hook-Thread: Hook neu setzen.
const WM_HOOK_REINSTALL: u32 = WM_APP + 1;
/// Thread-ID des Hook-Threads (0 = läuft noch nicht).
static HOOK_THREAD: AtomicU32 = AtomicU32::new(0);

unsafe fn install() -> HHOOK {
    let h = SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook), GetModuleHandleW(null()), 0);
    if h.is_null() {
        crate::util::log(&format!("Tastaturhook konnte nicht gesetzt werden (Fehler {})", GetLastError()));
    }
    h
}

pub fn spawn() {
    std::thread::spawn(|| unsafe {
        let mut msg: MSG = zeroed();
        // Nachrichtenschlange anlegen, bevor andere Threads hierher posten.
        PeekMessageW(&mut msg, null_mut(), 0, 0, PM_NOREMOVE);
        HOOK_THREAD.store(GetCurrentThreadId(), Ordering::Release);
        let mut h = install();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            if msg.hwnd.is_null() && msg.message == WM_HOOK_REINSTALL {
                // Windows entfernt LL-Hooks still (Zeitüberschreitung, Sperre,
                // Standby). Neu setzen ist harmlos, wenn er noch da war.
                if !h.is_null() {
                    UnhookWindowsHookEx(h);
                }
                h = install();
                // Zustand zurücksetzen: Loslassen kann verpasst worden sein.
                WIN_DOWN.store(false, Ordering::Relaxed);
                SWALLOWED_VK.store(0, Ordering::Relaxed);
            }
        }
        if !h.is_null() {
            UnhookWindowsHookEx(h);
        }
    });
}

/// Hook neu setzen lassen (nach Entsperren oder Standby; aus `bar`).
pub fn reinstall() {
    let tid = HOOK_THREAD.load(Ordering::Acquire);
    if tid != 0 {
        unsafe { PostThreadMessageW(tid, WM_HOOK_REINSTALL, 0, 0) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_hotkeys() {
        // Win+Leertaste, Alt+Umschalt (beide Reihenfolgen), Strg+Umschalt.
        assert!(layout_hotkey(VK_SPACE, true, false, false, false));
        assert!(!layout_hotkey(VK_SPACE, false, false, false, false));
        assert!(layout_hotkey(VK_LSHIFT, false, false, false, true));
        assert!(layout_hotkey(VK_LMENU, false, true, false, false));
        assert!(layout_hotkey(VK_RSHIFT, false, false, true, false));
        assert!(!layout_hotkey(VK_LSHIFT, false, false, false, false));
        assert!(!layout_hotkey(VK_LMENU, false, false, false, false));
    }

    const NONE: (bool, bool, bool) = (false, false, false);
    const SHIFT: (bool, bool, bool) = (true, false, false);
    const CTRL: (bool, bool, bool) = (false, true, false);
    const ALT: (bool, bool, bool) = (false, false, true);

    #[test]
    fn digits_with_modifiers() {
        assert_eq!(action(0x31, NONE), Some(Action::App(0)));
        assert_eq!(action(0x39, NONE), Some(Action::App(8)));
        // Win+0 = zehnte App, wie bei Windows.
        assert_eq!(action(0x30, NONE), Some(Action::App(9)));
        assert_eq!(action(0x32, SHIFT), Some(Action::NewInstance(1)));
        assert_eq!(action(0x30, CTRL), Some(Action::LastWindow(9)));
        assert_eq!(action(0x33, ALT), Some(Action::JumpList(2)));
        // Mehrere Zusatztasten (Strg+Shift+Win+Zahl = als Admin): Windows.
        assert_eq!(action(0x31, (true, true, false)), None);
    }

    #[test]
    fn letters_and_passthrough() {
        assert_eq!(action(VK_KEY_S, NONE), Some(Action::Search));
        assert_eq!(action(VK_KEY_T, NONE), Some(Action::FocusTasks));
        assert_eq!(action(VK_KEY_B, NONE), Some(Action::FocusTray));
        // Win+Shift+S und Win+D bedient Lightbar (nur im Shell-Test, siehe
        // shortcut); ebenso Win+E.
        assert_eq!(action(VK_KEY_S, SHIFT), Some(Action::Snip));
        assert_eq!(action(VK_KEY_T, SHIFT), Some(Action::TextExtract));
        assert_eq!(action(b'V' as u16, SHIFT), Some(Action::Paste(crate::paste::MENU)));
        assert_eq!(action(b'V' as u16, (false, true, true)), Some(Action::Paste(crate::paste::PLAIN)));
        assert_eq!(action(b'V' as u16, NONE), None);
        assert_eq!(action(VK_KEY_D, NONE), Some(Action::Desktop));
        assert_eq!(action(VK_LEFT, NONE), Some(Action::Snap(crate::winops::Snap::Left)));
        assert_eq!(action(VK_LEFT, CTRL), Some(Action::VDesk(1)));
        assert_eq!(action(VK_KEY_D, CTRL), Some(Action::VDesk(0)));
        assert_eq!(action(VK_F4, CTRL), Some(Action::VDesk(3)));
        assert_eq!(action(VK_TAB, NONE), Some(Action::TaskView));
        assert_eq!(action(VK_TAB, SHIFT), None);
        assert_eq!(action(VK_RIGHT, (true, true, false)), Some(Action::VDesk(5)));
        assert_eq!(action(VK_LEFT, ALT), Some(Action::Zone(false)));
        assert_eq!(action(VK_RIGHT, ALT), Some(Action::Zone(true)));
        assert_eq!(action(b'E' as u16, NONE), Some(Action::Shell(crate::shellkeys::Key::Files)));
        assert_eq!(action(VK_SNAPSHOT, NONE), Some(Action::Shell(crate::shellkeys::Key::Screenshot)));
        assert_eq!(action(VK_SPACE, ALT), Some(Action::Command));
        // Win+Space (keyboard layouts) stays with Windows.
        assert_eq!(action(VK_SPACE, NONE), None);
        assert_eq!(action(VK_KEY_B, ALT), None);
        assert_eq!(action(VK_KEY_T, (true, true, false)), Some(Action::Crop));
    }
}
