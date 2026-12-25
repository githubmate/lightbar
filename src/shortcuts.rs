//! Anpassbare Win-Tastenkürzel: `%APPDATA%\Lightbar\shortcuts.txt`, eine
//! Zeile je Aktion (`task_view = Win+Tab`, `snip = none`). Fehlende Zeilen
//! behalten ihre Vorgabe. Die Datei wird beim nächsten Druck der Win-Taste nach
//! dem Speichern neu gelesen (nur ihr Änderungsdatum wird geprüft, kein Takt).
//!
//! Nur Kombinationen mit Win: Lightbars Tastaturhook sieht nur diese. Win+1…0
//! (Apps der Leiste) sind fest wie bei Windows.
//!
//! A workspace or workflow can have a shortcut of its own:
//! `workspace Coding = Win+Alt+F1`.
//! These lines have no default and go after the built-in actions, which win if
//! both use the same keys.
//!
//! Eine ältere Datei (von vor neueren Funktionen) bekommt beim Öffnen über das
//! Leistenmenü die fehlenden Aktionen mit ihrer Vorgabe angehängt, damit dort
//! immer alle Kürzel stehen. Das Verhalten ändert sich dadurch nicht: fehlende
//! Zeilen galten ohnehin mit ihrer Vorgabe.

use std::sync::RwLock;
use std::time::SystemTime;

use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;

pub const SHIFT: u8 = 1;
pub const CTRL: u8 = 2;
pub const ALT: u8 = 4;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Named {
    Search,
    WinX,
    Quick,
    Notifications,
    FocusTasks,
    FocusTray,
    Desktop,
    SnapLeft,
    SnapRight,
    SnapUp,
    SnapDown,
    Snip,
    TextExtract,
    AdvancedPaste,
    PastePlain,
    TaskView,
    DesktopNew,
    DesktopPrev,
    DesktopNext,
    DesktopClose,
    MovePrev,
    MoveNext,
    CropLock,
    ZonePrev,
    ZoneNext,
    Fullscreen,
    Files,
    Run,
    Project,
    Cast,
    Settings,
    Screenshot,
    CommandCenter,
    Timeline,
    /// Line with a target the user named (`target`), by its position.
    Custom(usize),
}

/// Name in der Datei, Aktion, Vorgabe, Beschreibung (nur in der Datei).
const TABLE: &[(&str, Named, &str, &str)] = &[
    ("search", Named::Search, "Win+S", "Start/search"),
    ("winx", Named::WinX, "Win+X", "Quick link menu"),
    ("quick_settings", Named::Quick, "Win+A", "Quick settings"),
    ("notifications", Named::Notifications, "Win+N", "Notification list (shell mode)"),
    ("focus_taskbar", Named::FocusTasks, "Win+T", "Focus taskbar buttons"),
    ("focus_tray", Named::FocusTray, "Win+B", "Focus tray icons"),
    ("show_desktop", Named::Desktop, "Win+D", "Show desktop (shell mode)"),
    ("snap_left", Named::SnapLeft, "Win+Left", "Snap window left (shell mode)"),
    ("snap_right", Named::SnapRight, "Win+Right", "Snap window right (shell mode)"),
    ("maximize", Named::SnapUp, "Win+Up", "Maximize window (shell mode)"),
    ("restore_minimize", Named::SnapDown, "Win+Down", "Restore or minimize window (shell mode)"),
    ("snip", Named::Snip, "Win+Shift+S", "Screen snip to clipboard and Pictures\\Screenshots (shell mode)"),
    ("text_extractor", Named::TextExtract, "Win+Shift+T", "Text Extractor: copy text from a screen region (OCR)"),
    ("advanced_paste", Named::AdvancedPaste, "Win+Shift+V", "Advanced Paste menu: plain text, Markdown, JSON, file, AI actions"),
    ("paste_plain", Named::PastePlain, "Win+Ctrl+Alt+V", "Paste clipboard as plain text"),
    ("task_view", Named::TaskView, "Win+Tab", "Task View (shell mode)"),
    ("desktop_new", Named::DesktopNew, "Win+Ctrl+D", "New virtual desktop (shell mode)"),
    ("desktop_prev", Named::DesktopPrev, "Win+Ctrl+Left", "Previous desktop (shell mode)"),
    ("desktop_next", Named::DesktopNext, "Win+Ctrl+Right", "Next desktop (shell mode)"),
    ("desktop_close", Named::DesktopClose, "Win+Ctrl+F4", "Close desktop (shell mode)"),
    ("move_window_prev", Named::MovePrev, "Win+Ctrl+Shift+Left", "Move window to previous desktop (shell mode)"),
    ("move_window_next", Named::MoveNext, "Win+Ctrl+Shift+Right", "Move window to next desktop (shell mode)"),
    ("crop_and_lock", Named::CropLock, "Win+Ctrl+Shift+T", "Crop and Lock: keep a region of the active window as its own live window"),
    ("zone_prev", Named::ZonePrev, "Win+Alt+Left", "Move window to previous zone (window zones)"),
    ("zone_next", Named::ZoneNext, "Win+Alt+Right", "Move window to next zone (window zones)"),
    ("fullscreen", Named::Fullscreen, "Win+Shift+F", "Active window full screen without title bar, and back"),
    ("file_explorer", Named::Files, "Win+E", "File Explorer (shell mode)"),
    ("run", Named::Run, "Win+R", "Run dialog (shell mode)"),
    ("project", Named::Project, "Win+P", "Project to a second screen (shell mode)"),
    ("cast", Named::Cast, "Win+K", "Connect to a wireless display (shell mode)"),
    ("settings", Named::Settings, "Win+I", "Settings (shell mode)"),
    ("screenshot", Named::Screenshot, "Win+PrintScreen", "Save the whole screen to Pictures\\Screenshots (shell mode)"),
    ("command_center", Named::CommandCenter, "Win+Alt+Space", "Command Center: search and run apps, windows, settings, workspaces and commands"),
    ("timeline", Named::Timeline, "Win+Alt+Y", "Activity timeline (while it is switched on)"),
];

/// Something the user named: kind ("workspace") and name.
#[derive(Clone, Debug, PartialEq)]
pub struct Target {
    pub kind: &'static str,
    pub name: String,
}

const KINDS: &[&str] = &["workspace", "workflow"];

/// "workspace Coding" → target. `None` if the first word is not a kind.
fn parse_target(s: &str) -> Option<Target> {
    let (kind, name) = s.trim().split_once(char::is_whitespace)?;
    let kind = KINDS.iter().find(|k| k.eq_ignore_ascii_case(kind))?;
    Some(Target { kind, name: name.trim().to_string() })
}

/// (Taste, Zusatztasten) → Aktion.
type Bindings = Vec<(u16, u8, Named)>;

struct Loaded {
    bindings: Bindings,
    targets: Vec<Target>,
    stamp: Option<SystemTime>,
}

static LOADED: RwLock<Option<Loaded>> = RwLock::new(None);

const KEYS: &[(&str, u16)] = &[
    ("left", VK_LEFT),
    ("right", VK_RIGHT),
    ("up", VK_UP),
    ("down", VK_DOWN),
    ("tab", VK_TAB),
    ("space", VK_SPACE),
    ("enter", VK_RETURN),
    ("esc", VK_ESCAPE),
    ("home", VK_HOME),
    ("end", VK_END),
    ("pageup", VK_PRIOR),
    ("pagedown", VK_NEXT),
    ("insert", VK_INSERT),
    ("delete", VK_DELETE),
    ("plus", VK_OEM_PLUS),
    ("minus", VK_OEM_MINUS),
    ("comma", VK_OEM_COMMA),
    ("period", VK_OEM_PERIOD),
    ("printscreen", VK_SNAPSHOT),
];

fn key_code(name: &str) -> Option<u16> {
    let n = name.to_ascii_lowercase();
    if n.len() == 1 {
        let c = n.as_bytes()[0];
        // Ziffern gehören den Apps der Leiste (Win+1…0).
        return c.is_ascii_lowercase().then(|| c.to_ascii_uppercase() as u16);
    }
    if let Some(f) = n.strip_prefix('f').and_then(|d| d.parse::<u16>().ok()) {
        return (1..=24).contains(&f).then(|| VK_F1 + f - 1);
    }
    KEYS.iter().find(|(k, _)| *k == n).map(|&(_, v)| v)
}

/// „Win+Ctrl+Shift+Left“ → (Taste, Zusatztasten). `Ok(None)` = „none“ (aus).
fn parse_combo(s: &str) -> Result<Option<(u16, u8)>, String> {
    let s = s.trim();
    if s.eq_ignore_ascii_case("none") || s.is_empty() {
        return Ok(None);
    }
    let parts: Vec<&str> = s.split('+').map(str::trim).collect();
    let (key, mods) = parts.split_last().ok_or("leer")?;
    let (mut win, mut m) = (false, 0u8);
    for p in mods {
        match p.to_ascii_lowercase().as_str() {
            "win" => win = true,
            "shift" => m |= SHIFT,
            "ctrl" | "control" | "strg" => m |= CTRL,
            "alt" => m |= ALT,
            other => return Err(format!("unbekannte Zusatztaste „{other}“")),
        }
    }
    if !win {
        return Err("Win fehlt (nur Win-Kombinationen möglich)".into());
    }
    let vk = key_code(key).ok_or_else(|| format!("unbekannte Taste „{key}“"))?;
    Ok(Some((vk, m)))
}

fn defaults() -> Bindings {
    TABLE.iter().filter_map(|&(_, a, d, _)| parse_combo(d).ok().flatten().map(|(vk, m)| (vk, m, a))).collect()
}

/// Datei lesen (rein, testbar): Vorgaben, überschrieben von den Zeilen der
/// Datei. Fehler kommen als Text zurück (nur Zeilennummer und Grund).
fn parse_file(text: &str) -> (Bindings, Vec<Target>, Vec<String>) {
    let mut chosen: Vec<(Named, Option<(u16, u8)>)> = TABLE.iter().map(|&(_, a, d, _)| (a, parse_combo(d).ok().flatten())).collect();
    let mut targets: Vec<Target> = Vec::new();
    let mut errors = Vec::new();
    for (i, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((name, value)) = line.split_once('=') else {
            errors.push(format!("Zeile {}: „=“ fehlt", i + 1));
            continue;
        };
        if let Some(t) = parse_target(name) {
            match parse_combo(value) {
                Ok(c) => {
                    chosen.push((Named::Custom(targets.len()), c));
                    targets.push(t);
                }
                Err(e) => errors.push(format!("Zeile {}: {e}", i + 1)),
            }
            continue;
        }
        let Some(&(_, a, _, _)) = TABLE.iter().find(|(n, ..)| n.eq_ignore_ascii_case(name.trim())) else {
            errors.push(format!("Zeile {}: unbekannte Aktion", i + 1));
            continue;
        };
        match parse_combo(value) {
            Ok(c) => {
                if let Some(slot) = chosen.iter_mut().find(|(x, _)| *x == a) {
                    slot.1 = c;
                }
            }
            Err(e) => errors.push(format!("Zeile {}: {e}", i + 1)),
        }
    }
    let mut out: Bindings = Vec::new();
    for (a, c) in chosen {
        let Some((vk, m)) = c else { continue };
        if out.iter().any(|&(v, mm, _)| v == vk && mm == m) {
            errors.push(format!("{} doppelt belegt – zählt nur einmal", name_of(a)));
            continue;
        }
        out.push((vk, m, a));
    }
    (out, targets, errors)
}

fn name_of(a: Named) -> &'static str {
    if let Named::Custom(_) = a {
        return "Eigenes Kürzel";
    }
    TABLE.iter().find(|t| t.1 == a).map(|t| t.0).unwrap_or("?")
}

fn path() -> Option<std::path::PathBuf> {
    crate::util::data_dir().map(|d| d.join("shortcuts.txt"))
}

fn stamp() -> Option<SystemTime> {
    std::fs::metadata(path()?).and_then(|m| m.modified()).ok()
}

/// Bei jedem neuen Druck der Win-Taste (Hook-Thread): Datei geändert? Dann neu lesen.
pub fn refresh() {
    let now = stamp();
    if LOADED.read().ok().is_some_and(|l| l.as_ref().is_some_and(|l| l.stamp == now)) {
        return;
    }
    let text = path().and_then(|p| std::fs::read_to_string(p).ok()).unwrap_or_default();
    let (bindings, targets, errors) = parse_file(&text);
    if now.is_some() {
        crate::util::log(&format!("Tastenkürzel gelesen: {} belegt, {} Fehler", bindings.len(), errors.len()));
        for e in errors.iter().take(10) {
            crate::util::log(&format!("Tastenkürzel: {e}"));
        }
    }
    if let Ok(mut l) = LOADED.write() {
        *l = Some(Loaded { bindings, targets, stamp: now });
    }
}

/// Welche Aktion liegt auf Win + (Zusatztasten) + Taste?
pub fn lookup(vk: u16, (shift, ctrl, alt): (bool, bool, bool)) -> Option<Named> {
    let m = (shift as u8 * SHIFT) | (ctrl as u8 * CTRL) | (alt as u8 * ALT);
    let find = |b: &Bindings| b.iter().find(|&&(v, mm, _)| v == vk && mm == m).map(|&(_, _, a)| a);
    match LOADED.read().ok().as_ref().and_then(|l| l.as_ref().map(|l| find(&l.bindings))) {
        Some(found) => found,
        None => find(&defaults()),
    }
}

/// Target of `Named::Custom`.
pub fn target(i: usize) -> Option<Target> {
    LOADED.read().ok()?.as_ref()?.targets.get(i).cloned()
}

/// The user renamed something: keep its shortcut.
pub fn rename_target(kind: &str, old: &str, new: &str) {
    let Some(p) = path() else { return };
    let Ok(text) = std::fs::read_to_string(&p) else { return };
    let Some(changed) = renamed(&text, kind, old, new) else { return };
    if let Err(e) = crate::util::write_atomic(&p, changed.as_bytes()) {
        crate::util::log(&format!("Tastenkürzel-Datei nicht angepasst: {e}"));
    }
}

/// `text` with the target renamed; `None` if it has no line for it (pure).
fn renamed(text: &str, kind: &str, old: &str, new: &str) -> Option<String> {
    let mut found = false;
    let out: String = text
        .split_inclusive('\n')
        .map(|l| match l.split_once('=') {
            Some((name, value)) if parse_target(name).is_some_and(|t| t.kind == kind && t.name.to_lowercase() == old.to_lowercase()) => {
                found = true;
                format!("{kind} {new} ={value}")
            }
            _ => l.to_string(),
        })
        .collect();
    found.then_some(out)
}

fn template() -> String {
    let mut s = String::from(
        "# Lightbar shortcuts. One line per action: name = Win+[Ctrl+][Shift+][Alt+]Key\n\
         # Keys: A-Z, F1-F24, Left, Right, Up, Down, Tab, Space, Enter, Esc, Home, End,\n\
         # PageUp, PageDown, Insert, Delete, Plus, Minus, Comma, Period,\n\
         # PrintScreen.\n\
         # \"none\" switches a shortcut off (Windows then handles the keys).\n\
         # Win+1...0 (taskbar apps) are fixed. Changes apply the next time you press Win.\n\
         # Errors are written to lightbar.log.\n\
         # A workspace or workflow can have its own shortcut:\n\
         # workspace Coding = Win+Alt+F1\n\
         # workflow Focus Mode = Win+Alt+F2\n\n",
    );
    for (name, _, default, what) in TABLE {
        s.push_str(&format!("# {what}\n{name} = {default}\n"));
    }
    s.push_str(FIXED);
    s
}

/// Feste Kürzel, nur zur Übersicht in der Datei (nicht änderbar).
const FIXED: &str = "\n# Fixed shortcuts (listed for reference, cannot be changed here):\n\
     # Win: open or close Start\n\
     # Win+1...0: open or switch to the taskbar app at that position\n\
     # Win+Shift+1...0: new instance of that app\n\
     # Win+Ctrl+1...0: last active window of that app\n\
     # Win+Alt+1...0: jump list of that app\n\
     # Alt+Tab, Alt+Shift+Tab: switch windows (shell mode)\n";

/// Für eine vorhandene Datei: Zeilen der Aktionen, die darin noch fehlen
/// (z. B. weil die Datei vor einer neueren Funktion angelegt wurde), mit ihrer
/// Vorgabe. `None` = nichts fehlt. Rein, testbar.
fn missing_block(text: &str) -> Option<String> {
    let present = |name: &str| {
        text.lines().any(|l| {
            let l = l.trim();
            !l.starts_with('#') && l.split_once('=').is_some_and(|(n, _)| n.trim().eq_ignore_ascii_case(name))
        })
    };
    let mut block = String::new();
    for (name, _, default, what) in TABLE.iter().filter(|t| !present(t.0)) {
        block.push_str(&format!("# {what}\n{name} = {default}\n"));
    }
    if block.is_empty() {
        return None;
    }
    let mut out = String::new();
    if !text.is_empty() && !text.ends_with('\n') {
        out.push('\n');
    }
    out.push_str("\n# Added by Lightbar: shortcuts of newer features (with their defaults)\n");
    out.push_str(&block);
    if !text.contains("# Fixed shortcuts") {
        out.push_str(FIXED);
    }
    Some(out)
}

/// Aus dem Leistenmenü: Datei (mit Vorgaben) anlegen, falls nötig, und im
/// Editor öffnen.
pub unsafe fn edit() {
    let Some(p) = path() else { return };
    if !p.exists() {
        if let Err(e) = crate::util::write_atomic(&p, template().as_bytes()) {
            crate::util::log(&format!("Tastenkürzel-Datei nicht angelegt: {e}"));
            return;
        }
    } else if let Ok(text) = std::fs::read_to_string(&p) {
        // Ältere Datei: Aktionen neuerer Funktionen ergänzen (nicht lesbare
        // Dateien, etwa in anderer Kodierung, bleiben unangetastet).
        if let Some(add) = missing_block(&text) {
            if let Err(e) = crate::util::write_atomic(&p, (text + &add).as_bytes()) {
                crate::util::log(&format!("Tastenkürzel-Datei nicht ergänzt: {e}"));
            }
        }
    }
    crate::util::shell_open("notepad.exe", &format!("\"{}\"", p.display()), windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn combos_parse() {
        assert_eq!(parse_combo("Win+Ctrl+Shift+Left"), Ok(Some((VK_LEFT, CTRL | SHIFT))));
        assert_eq!(parse_combo(" win + strg + f4 "), Ok(Some((VK_F4, CTRL))));
        assert_eq!(parse_combo("Win+Q"), Ok(Some((b'Q' as u16, 0))));
        assert_eq!(parse_combo("none"), Ok(None));
        assert!(parse_combo("Ctrl+Q").is_err());
        assert!(parse_combo("Win+1").is_err());
        assert!(parse_combo("Win+Hyper+Q").is_err());
    }

    #[test]
    fn file_overrides_defaults_and_reports_errors() {
        let (b, _, errors) = parse_file("# comment\ntask_view = Win+Q\nsnip = none\nnonsense\nfoo = Win+Z\n");
        assert!(b.contains(&(b'Q' as u16, 0, Named::TaskView)));
        assert!(!b.iter().any(|x| x.2 == Named::Snip));
        assert!(b.contains(&(b'S' as u16, 0, Named::Search)));
        assert_eq!(errors.len(), 2);
    }

    #[test]
    fn duplicate_keeps_first() {
        let (b, _, errors) = parse_file("winx = Win+S\n");
        assert_eq!(b.iter().filter(|x| x.0 == b'S' as u16 && x.1 == 0).count(), 1);
        assert_eq!(errors.len(), 1);
    }

    #[test]
    fn workspaces_have_shortcuts() {
        let text = "workspace My Work = Win+Alt+F1\r\nWorkspace B = Win+S\nworkspace C = Alt+F2\nworkspace = Win+F3\n";
        let (b, targets, errors) = parse_file(text);
        assert!(b.contains(&(VK_F1, ALT, Named::Custom(0))));
        assert_eq!(targets[0], Target { kind: "workspace", name: "My Work".into() });
        // Win+S stays the search; the other two lines are wrong.
        assert!(b.contains(&(b'S' as u16, 0, Named::Search)));
        assert_eq!(errors.len(), 3, "{errors:?}");
        let new = renamed(text, "workspace", "my work", "Play").unwrap();
        assert!(new.starts_with("workspace Play = Win+Alt+F1\r\nWorkspace B = Win+S\n"), "{new}");
        assert_eq!(renamed(text, "workspace", "other", "x"), None);
    }

    #[test]
    fn defaults_are_all_valid() {
        assert_eq!(defaults().len(), TABLE.len());
        assert!(template().contains("move_window_next = Win+Ctrl+Shift+Right"));
    }

    #[test]
    fn template_lists_every_action() {
        let t = template();
        for (name, _, default, _) in TABLE {
            assert!(t.contains(&format!("\n{name} = {default}\n")), "{name} fehlt");
        }
        assert!(t.contains("Win+Alt+1...0"));
        assert_eq!(missing_block(&t), None);
    }

    #[test]
    fn old_file_gets_missing_actions_without_changing_bindings() {
        // Datei aus der Zeit vor Text Extractor, Crop and Lock, Zonen usw.,
        // mit einer eigenen Belegung und einer abgeschalteten Aktion.
        let old = "# Lightbar shortcuts\nsearch = Win+Q\nsnip = none\n# text_extractor = Win+Shift+T\ntask_view = Win+Tab";
        let add = missing_block(old).unwrap();
        assert!(add.starts_with('\n'));
        assert!(!add.contains("\nsearch ="));
        assert!(!add.contains("\nsnip ="));
        for name in ["text_extractor", "crop_and_lock", "zone_prev", "zone_next", "advanced_paste", "paste_plain", "fullscreen"] {
            assert!(add.contains(&format!("\n{name} = ")), "{name} fehlt");
        }
        assert!(add.contains("# Fixed shortcuts"));
        let merged = format!("{old}{add}");
        assert_eq!(missing_block(&merged), None);
        // Gleiche Belegung wie vorher: fehlende Zeilen galten schon mit ihrer Vorgabe.
        let (before, ..) = parse_file(old);
        let (after, _, errors) = parse_file(&merged);
        assert_eq!(before, after);
        assert!(errors.is_empty(), "{errors:?}");
    }
}
