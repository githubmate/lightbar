//! Arbeitsbereich-„Rezepte“ und Fensterpositionen über den Standby.
//!
//! Rezept: `%APPDATA%\Lightbar\workspaces\<Name>.txt`, je virtuellem Desktop
//! (`vdesk`) eine Liste von Zeilen `Platz | Fenster-exe | Befehl`:
//!
//! ```text
//! [desktop 1]
//! left  | msedge.exe          | "C:\...\msedge.exe" --profile-directory="Profile 1"
//! right | WindowsTerminal.exe | wt.exe -d "D:\Projekte"
//! [desktop 2]
//! max   | code.exe            | "C:\...\Code.exe"
//! 10,10,60,80 | notepad.exe  | notepad.exe
//! ```
//!
//! Platz: left, right, top, bottom, top-left, top-right, bottom-left,
//! bottom-right, max oder x,y,b,h in Prozent des Arbeitsbereichs. Befehl: eine
//! Befehlszeile oder `app:<AUMID>` (Store-App, startet über ihren Alias).
//!
//! Further lines, anywhere in the file (older versions skip them):
//!
//! ```text
//! left@2 | ...                    place on display 2 (numbers as in the Displays menu)
//! folder | D:\Projects\Lightbar   open this folder unless it is already open
//! url    | https://example.com    open this address in the default browser
//! others | minimize               minimise the windows that do not belong here
//! ```
//!
//! A recipe is a logical workspace of Lightbar: a list of windows with their
//! places. It is not one of Windows' virtual desktops, which have no public
//! interface to create or arrange them.
//!
//! Wiederherstellen: Ein schon offenes Fenster derselben exe wird verwendet,
//! sonst wird der Befehl gestartet und auf sein Fenster gewartet (höchstens
//! 20 s). Dann Platz und Desktop setzen. Läuft auf einem eigenen Thread; die
//! Leiste bleibt bedienbar.
//!
//! Standby: Beim Einschlafen merkt sich Lightbar die Platzierung aller Fenster
//! (auch der versteckten anderer Desktops) und setzt nach dem Aufwachen die
//! zurück, die Windows verschoben hat (z. B. weil ein Bildschirm kurz fehlte).
//!
//! Gespeichert wird nur in die eigene Rezeptdatei; ins Protokoll kommen nur
//! Anzahlen, keine Befehlszeilen.

use std::ptr::null_mut;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Mutex;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::Threading::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::util::{log, w16};

// ------------------------------------------------------------ Platz

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Place {
    Max,
    /// x, y, Breite, Höhe in Prozent des Arbeitsbereichs.
    Pct(i32, i32, i32, i32),
}

const NAMED: &[(&str, (i32, i32, i32, i32))] = &[
    ("left", (0, 0, 50, 100)),
    ("right", (50, 0, 50, 100)),
    ("top", (0, 0, 100, 50)),
    ("bottom", (0, 50, 100, 50)),
    ("top-left", (0, 0, 50, 50)),
    ("top-right", (50, 0, 50, 50)),
    ("bottom-left", (0, 50, 50, 50)),
    ("bottom-right", (50, 50, 50, 50)),
];

fn parse_place(s: &str) -> Option<Place> {
    let s = s.trim().to_ascii_lowercase();
    if s == "max" {
        return Some(Place::Max);
    }
    if let Some(&(_, p)) = NAMED.iter().find(|(n, _)| *n == s) {
        return Some(Place::Pct(p.0, p.1, p.2, p.3));
    }
    let v: Vec<i32> = s.split(',').filter_map(|x| x.trim().parse().ok()).collect();
    match v[..] {
        [x, y, w, h] if w > 0 && h > 0 => Some(Place::Pct(x, y, w, h)),
        _ => None,
    }
}

fn format_place(p: Place) -> String {
    match p {
        Place::Max => "max".into(),
        Place::Pct(x, y, w, h) => {
            // Nahe an einer benannten Hälfte/Viertel (±3 %): deren Namen schreiben.
            let near = |a: i32, b: i32| (a - b).abs() <= 3;
            NAMED
                .iter()
                .find(|(_, q)| near(x, q.0) && near(y, q.1) && near(w, q.2) && near(h, q.3))
                .map(|(n, _)| n.to_string())
                .unwrap_or_else(|| format!("{x},{y},{w},{h}"))
        }
    }
}

/// Prozent → Pixel im Arbeitsbereich (rein, testbar).
fn to_rect(p: (i32, i32, i32, i32), work: RECT) -> RECT {
    let (ww, wh) = (work.right - work.left, work.bottom - work.top);
    let left = work.left + ww * p.0 / 100;
    let top = work.top + wh * p.1 / 100;
    RECT { left, top, right: left + ww * p.2 / 100, bottom: top + wh * p.3 / 100 }
}

/// Pixel → Prozent (gerundet, rein, testbar).
fn to_pct(r: RECT, work: RECT) -> (i32, i32, i32, i32) {
    let (ww, wh) = ((work.right - work.left).max(1), (work.bottom - work.top).max(1));
    let pct = |v: i32, total: i32| ((v as f32 * 100.0 / total as f32).round() as i32).clamp(-50, 150);
    (pct(r.left - work.left, ww), pct(r.top - work.top, wh), pct(r.right - r.left, ww), pct(r.bottom - r.top, wh))
}

// ------------------------------------------------------------ Rezept

#[derive(Debug, PartialEq)]
struct Line {
    place: Place,
    /// Number of the display (1 = main display); 0 = where the bar is.
    display: usize,
    /// Dateiname der exe hinter dem Fenster (kleingeschrieben).
    exe: String,
    command: String,
}

#[derive(Debug, Default, PartialEq)]
struct Recipe {
    desks: Vec<Vec<Line>>,
    folders: Vec<String>,
    urls: Vec<String>,
    minimize_others: bool,
    errors: Vec<String>,
}

/// "left@2" → place and display.
fn parse_target(s: &str) -> Option<(Place, usize)> {
    match s.split_once('@') {
        Some((place, n)) => Some((parse_place(place)?, n.trim().parse().ok().filter(|n| (1..=16).contains(n))?)),
        None => Some((parse_place(s)?, 0)),
    }
}

fn format_target(place: Place, display: usize) -> String {
    match display {
        0 => format_place(place),
        n => format!("{}@{n}", format_place(place)),
    }
}

/// Lines without a window: `folder | …`, `url | …`, `others | minimize`.
fn extra(line: &str) -> Option<(&str, &str)> {
    let (key, value) = line.split_once('|')?;
    let (key, value) = (key.trim(), value.trim());
    ["folder", "url", "others"].iter().find(|k| k.eq_ignore_ascii_case(key)).map(|k| (*k, value))
}

/// Rezept lesen (rein, testbar): Desktops mit ihren Zeilen, dazu Fehler.
fn parse(text: &str) -> Recipe {
    let mut r = Recipe::default();
    for (i, raw) in text.lines().enumerate() {
        let l = raw.trim();
        if l.is_empty() || l.starts_with('#') {
            continue;
        }
        if l.starts_with('[') {
            r.desks.push(Vec::new());
            continue;
        }
        if let Some((key, value)) = extra(l) {
            match key {
                "folder" if !value.is_empty() => r.folders.push(value.trim_matches('"').to_string()),
                "url" => match crate::ai_tools::check_url(value) {
                    Ok(u) => r.urls.push(u),
                    Err(e) => r.errors.push(format!("Zeile {}: {e}", i + 1)),
                },
                "others" if value.eq_ignore_ascii_case("minimize") => r.minimize_others = true,
                _ => r.errors.push(format!("Zeile {}: unbekannter Wert", i + 1)),
            }
            continue;
        }
        let parts: Vec<&str> = l.splitn(3, '|').map(str::trim).collect();
        let [place, exe, command] = parts[..] else {
            r.errors.push(format!("Zeile {}: erwartet „Platz | exe | Befehl“", i + 1));
            continue;
        };
        let Some((place, display)) = parse_target(place) else {
            r.errors.push(format!("Zeile {}: unbekannter Platz", i + 1));
            continue;
        };
        if r.desks.is_empty() {
            r.desks.push(Vec::new());
        }
        if let Some(d) = r.desks.last_mut() {
            d.push(Line { place, display, exe: exe.to_ascii_lowercase(), command: command.to_string() });
        }
    }
    r.desks.truncate(crate::vdesk::MAX);
    r
}

fn dir() -> Option<std::path::PathBuf> {
    crate::util::data_dir().map(|d| d.join("workspaces"))
}

/// The first 20 saved workspaces, for the bar menu.
pub fn list() -> Vec<String> {
    let mut v = all();
    v.truncate(20);
    v
}

/// Namen der gespeicherten Rezepte (ohne .txt), sortiert.
pub fn all() -> Vec<String> {
    let Some(d) = dir() else { return vec![] };
    let mut v: Vec<String> = std::fs::read_dir(d)
        .map(|r| {
            r.flatten()
                .filter_map(|e| {
                    let p = e.path();
                    (p.extension().is_some_and(|x| x.eq_ignore_ascii_case("txt"))).then(|| p.file_stem().map(|s| s.to_string_lossy().into_owned())).flatten()
                })
                .collect()
        })
        .unwrap_or_default();
    v.sort_by_key(|n| n.to_lowercase());
    v
}

/// A name that can be a file name (pure). Returns it trimmed.
pub fn valid_name(name: &str) -> Result<String, String> {
    let n = name.trim();
    let stem = n.split('.').next().unwrap_or("").trim().to_ascii_uppercase();
    let device = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL") || (stem.len() == 4 && (stem.starts_with("COM") || stem.starts_with("LPT")) && stem.ends_with(|c: char| c.is_ascii_digit()));
    if n.is_empty() || n.chars().count() > 60 || n.ends_with('.') || device || n.chars().any(|c| c.is_control() || "<>:\"/\\|?*".contains(c)) {
        return Err(t!("Dieser Name geht nicht als Dateiname", "This name cannot be used as a file name").into());
    }
    Ok(n.to_string())
}

fn file_of(name: &str) -> Option<std::path::PathBuf> {
    Some(dir()?.join(format!("{}.txt", valid_name(name).ok()?)))
}

/// Into the recycle bin, so that a deleted or replaced workspace can be
/// brought back.
unsafe fn recycle(path: &std::path::Path) -> bool {
    use windows_sys::Win32::UI::Shell::{SHFileOperationW, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, FO_DELETE, SHFILEOPSTRUCTW};
    // A list of paths: ends with an empty one.
    let mut from = w16(&path.to_string_lossy());
    from.push(0);
    let mut op: SHFILEOPSTRUCTW = std::mem::zeroed();
    op.wFunc = FO_DELETE;
    op.pFrom = from.as_ptr();
    op.fFlags = (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI) as u16;
    SHFileOperationW(&mut op) == 0 && op.fAnyOperationsAborted == 0
}

/// Delete a workspace (into the recycle bin). The caller has asked the user.
pub unsafe fn delete(name: &str) -> Result<(), String> {
    let path = file_of(name).filter(|p| p.is_file()).ok_or(t!("Diesen Arbeitsbereich gibt es nicht mehr", "This workspace no longer exists"))?;
    if recycle(&path) {
        log("Arbeitsbereich gelöscht (Papierkorb)");
        return Ok(());
    }
    Err(t!("Der Arbeitsbereich ließ sich nicht löschen", "The workspace could not be deleted").into())
}

/// Rename a workspace; its shortcut in shortcuts.txt follows.
pub fn rename(old: &str, new: &str) -> Result<String, String> {
    let new = valid_name(new)?;
    let from = file_of(old).filter(|p| p.is_file()).ok_or(t!("Diesen Arbeitsbereich gibt es nicht mehr", "This workspace no longer exists"))?;
    let to = file_of(&new).ok_or(t!("Kein Speicherort", "No place to save"))?;
    // Only the case changes: then the target is the same file.
    if to.exists() && old.trim().to_lowercase() != new.to_lowercase() {
        return Err(tf!("„{}“ gibt es schon", "\"{}\" already exists", new));
    }
    std::fs::rename(from, to).map_err(|e| {
        log(&format!("Arbeitsbereich nicht umbenannt: {e}"));
        t!("Der Arbeitsbereich ließ sich nicht umbenennen", "The workspace could not be renamed").to_string()
    })?;
    crate::shortcuts::rename_target("workspace", old.trim(), &new);
    Ok(new)
}

/// Open the recipe in Notepad.
pub unsafe fn edit(name: &str) {
    if let Some(p) = file_of(name).filter(|p| p.is_file()) {
        crate::util::shell_open("notepad.exe", &format!("\"{}\"", p.display()), SW_SHOWNORMAL);
    }
}

/// Befehlszeile eines fremden Prozesses (ProcessCommandLineInformation, ab
/// Windows 8.1 mit eingeschränkten Abfragerechten).
unsafe fn command_line(pid: u32) -> Option<String> {
    type Query = unsafe extern "system" fn(HANDLE, u32, *mut core::ffi::c_void, u32, *mut u32) -> i32;
    let ntdll = windows_sys::Win32::System::LibraryLoader::GetModuleHandleW(crate::util::w16("ntdll.dll").as_ptr());
    let f = windows_sys::Win32::System::LibraryLoader::GetProcAddress(ntdll, c"NtQueryInformationProcess".as_ptr() as *const u8)?;
    let query: Query = std::mem::transmute::<unsafe extern "system" fn() -> isize, Query>(f);
    let proc = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
    if proc.is_null() {
        return None;
    }
    // UNICODE_STRING (Länge, Kapazität, Zeiger) gefolgt vom Text.
    let mut buf = vec![0u64; 4096];
    let mut len = 0u32;
    let st = query(proc, 60, buf.as_mut_ptr() as _, (buf.len() * 8) as u32, &mut len);
    CloseHandle(proc);
    if st < 0 {
        return None;
    }
    let base = buf.as_ptr() as *const u8;
    let bytes = *(base as *const u16) as usize;
    let ptr = *(base.add(8) as *const *const u16);
    if ptr.is_null() || bytes == 0 {
        return None;
    }
    Some(String::from_utf16_lossy(std::slice::from_raw_parts(ptr, bytes / 2)))
}

unsafe fn pid_of(h: HWND) -> u32 {
    let mut p = 0u32;
    GetWindowThreadProcessId(h, &mut p);
    p
}

fn file_name(path: &str) -> String {
    path.rsplit('\\').next().unwrap_or(path).to_ascii_lowercase()
}

unsafe fn monitor_info(m: HMONITOR) -> MONITORINFO {
    let mut mi: MONITORINFO = std::mem::zeroed();
    mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
    GetMonitorInfoW(m, &mut mi);
    mi
}

/// The displays while saving or restoring.
struct Displays {
    /// Where the bar is; also stands in for a display that is missing.
    home: HMONITOR,
    /// Numbered like in the Displays menu.
    all: Vec<HMONITOR>,
}

impl Displays {
    unsafe fn now() -> Displays {
        Displays { home: MonitorFromWindow(crate::bar::hwnd(), MONITOR_DEFAULTTOPRIMARY), all: crate::display::list().iter().map(|m| m.handle).collect() }
    }

    unsafe fn work(&self, number: usize) -> RECT {
        let m = number.checked_sub(1).and_then(|i| self.all.get(i)).copied().unwrap_or(self.home);
        monitor_info(m).rcWork
    }

    fn number(&self, m: HMONITOR) -> usize {
        if m == self.home {
            return 0;
        }
        self.all.iter().position(|x| *x == m).map_or(0, |i| i + 1)
    }
}

unsafe fn place_of(h: HWND, displays: &Displays) -> (Place, usize) {
    let mon = MonitorFromWindow(h, MONITOR_DEFAULTTOPRIMARY);
    let info = monitor_info(mon);
    let number = displays.number(mon);
    let mut wp: WINDOWPLACEMENT = std::mem::zeroed();
    wp.length = std::mem::size_of::<WINDOWPLACEMENT>() as u32;
    GetWindowPlacement(h, &mut wp);
    if IsZoomed(h) != 0 || wp.flags & WPF_RESTORETOMAXIMIZED != 0 {
        return (Place::Max, number);
    }
    // Nicht minimiert: tatsächliches Rechteck; sonst die gemerkte Normallage.
    let r = if IsIconic(h) == 0 && IsWindowVisible(h) != 0 {
        let mut r: RECT = std::mem::zeroed();
        GetWindowRect(h, &mut r);
        r
    } else {
        // Workspace coordinates: the screen without the strip that bars take
        // at the left and top of this display.
        let n = wp.rcNormalPosition;
        let (dx, dy) = (info.rcWork.left - info.rcMonitor.left, info.rcWork.top - info.rcMonitor.top);
        RECT { left: n.left + dx, top: n.top + dy, right: n.right + dx, bottom: n.bottom + dy }
    };
    let p = to_pct(r, info.rcWork);
    (Place::Pct(p.0, p.1, p.2, p.3), number)
}

/// Folders shown in File Explorer windows: window and path, one entry per tab.
unsafe fn read_folders() -> windows::core::Result<Vec<(isize, String)>> {
    use windows::core::{Interface, VARIANT};
    use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_ALL};
    use windows::Win32::UI::Shell::{IShellWindows, IWebBrowser2, ShellWindows};
    let list: IShellWindows = CoCreateInstance(&ShellWindows, None, CLSCTX_ALL)?;
    let mut out = Vec::new();
    for i in 0..list.Count()?.min(100) {
        // Entries can vanish while we read.
        let Ok(b) = list.Item(&VARIANT::from(i)).and_then(|d| d.cast::<IWebBrowser2>()) else { continue };
        let (Ok(h), Ok(url)) = (b.HWND(), b.LocationURL()) else { continue };
        if let Some(path) = path_from_url(&url.to_string()) {
            out.push((h.0 as isize, path));
        }
    }
    Ok(out)
}

/// "file:///C:/A%20b" → "C:\A b". `None` for places without a path (This PC).
fn path_from_url(url: &str) -> Option<String> {
    use windows_sys::Win32::UI::Shell::PathCreateFromUrlW;
    if !url.to_ascii_lowercase().starts_with("file:") {
        return None;
    }
    let mut buf = vec![0u16; 2084];
    let mut len = buf.len() as u32;
    let hr = unsafe { PathCreateFromUrlW(w16(url).as_ptr(), buf.as_mut_ptr(), &mut len, 0) };
    (hr >= 0).then(|| crate::display::from_wide(&buf)).filter(|p| !p.is_empty())
}

/// `read_folders` on a thread of its own: Explorer answers these calls, and if
/// it hangs the bar must not wait for it.
fn explorer_folders() -> Vec<(isize, String)> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || unsafe {
        let _com = crate::util::ComGuard::sta();
        let _ = tx.send(read_folders().unwrap_or_default());
    });
    rx.recv_timeout(std::time::Duration::from_millis(1500)).unwrap_or_default()
}

fn same_folder(a: &str, b: &str) -> bool {
    a.trim_end_matches('\\').to_lowercase() == b.trim_end_matches('\\').to_lowercase()
}

/// Command that opens a folder. The root of a drive stays without quotes:
/// a backslash before the closing quote would escape it.
fn folder_command(path: &str) -> String {
    if path.ends_with('\\') {
        format!("explorer.exe {path}")
    } else {
        format!("explorer.exe \"{path}\"")
    }
}

const HEADER: &str = "# Lightbar workspace. One section per desktop, one line per window:\n\
     #   place | window exe | command\n\
     # place: left, right, top, bottom, top-left, top-right, bottom-left, bottom-right, max, or x,y,w,h in %\n\
     #        add @2 for display 2 (left@2); a missing display falls back to the one with the bar\n\
     # command: a command line, or app:<AppID> for Store apps (see Get-StartApps).\n\
     # Examples: browser profile  \"C:\\...\\msedge.exe\" --profile-directory=\"Profile 1\"\n\
     #           terminal folder  wt.exe -d \"D:\\Projects\"   (window exe: WindowsTerminal.exe)\n\
     # More lines you can add:\n\
     #   folder | D:\\Projects          open this folder\n\
     #   url | https://example.com     open this address\n\
     #   others | minimize             minimise windows that do not belong here\n\
     # Shortcut: a line like  workspace <name> = Win+Alt+F1  in shortcuts.txt\n";

/// Command that starts the program of a window again. `None`: a File Explorer
/// window without a folder path.
unsafe fn command_of(h: HWND, exe: &str, aumid: Option<String>, folder: Option<&String>) -> Option<String> {
    if file_name(exe) == "explorer.exe" {
        return folder.map(|f| folder_command(f));
    }
    Some(match aumid {
        Some(id) => format!("app:{id}"),
        None => command_line(pid_of(h)).unwrap_or_else(|| format!("\"{exe}\"")),
    })
}

/// Add one window to a saved workspace.
pub unsafe fn add_window(name: &str, h: HWND) -> Result<(), String> {
    let path = file_of(name).filter(|p| p.is_file()).ok_or(t!("Diesen Arbeitsbereich gibt es nicht mehr", "This workspace no longer exists"))?;
    if IsWindow(h) == 0 || !crate::bar::is_task_window(h) {
        return Err(t!("Kein App-Fenster aktiv", "No app window is active").into());
    }
    let failed = || t!("Dieses Fenster lässt sich nicht speichern", "This window cannot be saved").to_string();
    let (exe, aumid) = crate::bar::process_info(h);
    let exe = exe.ok_or_else(failed)?;
    let folders = if file_name(&exe) == "explorer.exe" { explorer_folders() } else { Vec::new() };
    let folder = folders.iter().find(|(w, _)| *w == h as isize).map(|(_, p)| p);
    let command = command_of(h, &exe, aumid, folder).ok_or_else(failed)?;
    let (place, display) = place_of(h, &Displays::now());
    let mut text = std::fs::read_to_string(&path).map_err(|_| failed())?;
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str(&format!("{} | {} | {}\n", format_target(place, display), file_name(&exe), command));
    crate::util::write_atomic(&path, text.as_bytes()).map_err(|_| failed())
}

/// What `save` stored.
pub struct SaveReport {
    pub name: String,
    pub windows: usize,
    /// Windows whose program can't be read (running as administrator).
    pub skipped: usize,
}

impl SaveReport {
    pub fn text(&self) -> String {
        let mut s = match self.windows {
            1 => tf!("„{}“ gespeichert: 1 Fenster", "Saved \"{}\": 1 window", self.name),
            n => tf!("„{}“ gespeichert: {} Fenster", "Saved \"{}\": {} windows", self.name, n),
        };
        if self.skipped > 0 {
            s.push_str(&tf!(", {} mit Administratorrechten nicht", ", {} running as administrator left out", self.skipped));
        }
        s
    }
}

/// Aktuelle Anordnung (alle Desktops) als Rezept speichern. Without a name it
/// gets the date and opens in Notepad. An existing workspace of that name is
/// replaced (the old one goes to the recycle bin); its folder, address and
/// other lines without a window are kept.
pub unsafe fn save(name: Option<&str>) -> Result<SaveReport, String> {
    let failed = || t!("Der Arbeitsbereich ließ sich nicht speichern", "The workspace could not be saved").to_string();
    let d = dir().ok_or_else(failed)?;
    let new_name = match name {
        Some(n) => valid_name(n)?,
        None => {
            let mut st: windows_sys::Win32::Foundation::SYSTEMTIME = std::mem::zeroed();
            windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut st);
            format!("Workspace {:04}-{:02}-{:02} {:02}.{:02}", st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute)
        }
    };
    let path = d.join(format!("{new_name}.txt"));
    let replaces = path.is_file();
    let before = if replaces { std::fs::read_to_string(&path).map_err(|_| failed())? } else { String::new() };

    let displays = Displays::now();
    let all = crate::vdesk::all_windows();
    let count = crate::vdesk::count();
    let explorer = |h: HWND| crate::bar::process_info(h).0.is_some_and(|p| file_name(&p) == "explorer.exe");
    let folders = if all.iter().any(|&(h, _)| explorer(h)) { explorer_folders() } else { Vec::new() };
    let mut text = String::from(HEADER);
    let mut extras: Vec<String> = before.lines().filter(|l| extra(l.trim()).is_some()).map(|l| l.trim().to_string()).collect();
    let (mut windows, mut skipped) = (0, 0);
    for desk in 0..count {
        text.push_str(&format!("\n[desktop {}]\n", desk + 1));
        for &(h, _) in all.iter().filter(|(_, d)| *d == desk) {
            let (exe, aumid) = crate::bar::process_info(h);
            let Some(exe) = exe else {
                skipped += 1;
                continue;
            };
            let name = file_name(&exe);
            let mut tabs = folders.iter().filter(|(w, _)| *w == h as isize).map(|(_, p)| p);
            let Some(command) = command_of(h, &exe, aumid, tabs.next()) else {
                text.push_str("# (a File Explorer window without a folder path)\n");
                continue;
            };
            // Further tabs come back as windows of their own.
            for tab in tabs {
                let line = format!("folder | {tab}");
                if !extras.contains(&line) {
                    extras.push(line);
                }
            }
            let (place, display) = place_of(h, &displays);
            text.push_str(&format!("{} | {} | {}\n", format_target(place, display), name, command));
            windows += 1;
        }
    }
    if !extras.is_empty() {
        text.push('\n');
        text.push_str(&extras.join("\n"));
        text.push('\n');
    }
    std::fs::create_dir_all(&d).map_err(|_| failed())?;
    // The old recipe steps aside first and goes to the recycle bin only once
    // the new one is on disk.
    let aside = d.join(format!("{new_name}.previous.txt"));
    if replaces {
        std::fs::rename(&path, &aside).map_err(|_| failed())?;
    }
    if let Err(e) = crate::util::write_atomic(&path, text.as_bytes()) {
        log(&format!("Arbeitsbereich nicht gespeichert: {e}"));
        if replaces {
            let _ = std::fs::rename(&aside, &path);
        }
        return Err(failed());
    }
    if replaces && !recycle(&aside) {
        log("Arbeitsbereich: alte Fassung blieb als „.previous.txt“ liegen");
    }
    log(&format!("Arbeitsbereich gespeichert: {windows} Fenster auf {count} Desktops"));
    if name.is_none() {
        edit(&new_name);
    }
    Ok(SaveReport { name: new_name, windows, skipped })
}

/// Ordner der Rezepte als Ordnerfenster öffnen.
pub unsafe fn open_folder() {
    if let Some(d) = dir() {
        let _ = std::fs::create_dir_all(&d);
        crate::util::shell_open("explorer.exe", &format!("\"{}\"", d.display()), SW_SHOWNORMAL);
    }
}

/// Alle Aufgaben-Fenster einer exe (alle Desktops), noch nicht vergeben.
unsafe fn windows_of(exe: &str, used: &[isize]) -> Vec<HWND> {
    crate::vdesk::all_windows()
        .into_iter()
        .map(|(h, _)| h)
        .filter(|&h| !used.contains(&(h as isize)) && crate::bar::process_info(h).0.is_some_and(|p| file_name(&p) == exe))
        .collect()
}

unsafe fn launch(command: &str) -> bool {
    if let Some(id) = command.strip_prefix("app:") {
        crate::apps::launch(id.trim());
        return true;
    }
    crate::startup::run_command(command)
}

unsafe fn apply(h: HWND, place: Place, work: RECT) {
    match place {
        Place::Max => {
            // Maximises on the display the window is on: move it there first.
            let info = monitor_info(MonitorFromWindow(h, MONITOR_DEFAULTTOPRIMARY));
            if info.rcWork.left != work.left || info.rcWork.top != work.top {
                if IsZoomed(h) != 0 || IsIconic(h) != 0 {
                    ShowWindowAsync(h, SW_RESTORE);
                }
                let r = to_rect((10, 10, 80, 80), work);
                SetWindowPos(h, null_mut(), r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS);
            }
            ShowWindowAsync(h, SW_SHOWMAXIMIZED);
        }
        Place::Pct(x, y, w, hh) => {
            if IsZoomed(h) != 0 || IsIconic(h) != 0 {
                ShowWindowAsync(h, SW_RESTORE);
            }
            let r = to_rect((x, y, w, hh), work);
            SetWindowPos(h, null_mut(), r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS);
        }
    }
}

/// What a restore achieved, for the note on screen.
#[derive(Default)]
struct Outcome {
    ready: usize,
    /// Programs without a window, folders that are gone.
    missing: Vec<String>,
    /// Lines of the recipe that were not understood.
    errors: usize,
}

impl Outcome {
    /// Second line of the note.
    fn text(&self) -> String {
        let mut s = match self.ready {
            1 => t!("1 Fenster an seinem Platz", "1 window in place").to_string(),
            n => tf!("{} Fenster an ihrem Platz", "{} windows in place", n),
        };
        if !self.missing.is_empty() {
            let mut names = self.missing[..self.missing.len().min(4)].join(", ");
            if self.missing.len() > 4 {
                names.push_str(" …");
            }
            s.push_str(&tf!(" · nicht geöffnet: {}", " · not opened: {}", names));
        }
        if self.errors > 0 {
            s.push_str(&tf!(" · {} Zeilen unklar (siehe Protokoll)", " · {} lines not understood (see log)", self.errors));
        }
        s
    }
}

/// Counts restores: a newer one ends the one that is still running.
static RUN: AtomicU32 = AtomicU32::new(0);
/// Result for the UI thread: title, text and the window to bring to the front.
static REPORT: Mutex<Option<(String, String, isize)>> = Mutex::new(None);

/// `WM_BAR_WORKSPACE`: show how the restore went.
pub unsafe fn show_report() {
    let Some((title, text, front)) = REPORT.lock().ok().and_then(|mut r| r.take()) else { return };
    let h = front as HWND;
    if front != 0 && IsWindow(h) != 0 && IsWindowVisible(h) != 0 {
        crate::util::force_foreground(h);
    }
    crate::notice::show(&title, &text);
}

fn report(title: &str, text: String, front: isize) {
    if let Ok(mut r) = REPORT.lock() {
        *r = Some((title.to_string(), text, front));
    }
    unsafe { PostMessageW(crate::bar::hwnd(), crate::bar::WM_BAR_WORKSPACE, 0, 0) };
}

/// Rezept wiederherstellen (eigener Thread).
pub fn restore(name: String) {
    let run = RUN.fetch_add(1, Ordering::Relaxed) + 1;
    std::thread::spawn(move || unsafe {
        let _com = crate::util::ComGuard::sta();
        let Some(text) = file_of(&name).and_then(|p| std::fs::read_to_string(p).ok()) else {
            log("Arbeitsbereich: Rezept nicht lesbar");
            report(&name, t!("Diesen Arbeitsbereich gibt es nicht mehr", "This workspace no longer exists").into(), 0);
            return;
        };
        let recipe = parse(&text);
        for e in recipe.errors.iter().take(10) {
            log(&format!("Arbeitsbereich: {e}"));
        }
        let current = || RUN.load(Ordering::Relaxed) == run;
        // Eigene Desktops gibt es nur im Shell-Modus; sonst alles auf den aktuellen.
        let own_desktops = crate::shellmode::active();
        if own_desktops {
            crate::vdesk::ensure_count(recipe.desks.len());
        }
        let displays = Displays::now();
        let wants_folders = !recipe.folders.is_empty() || recipe.desks.iter().flatten().any(|l| l.exe == "explorer.exe");
        let folders = if wants_folders { explorer_folders() } else { Vec::new() };
        let mut out = Outcome { errors: recipe.errors.len(), ..Default::default() };
        let mut used: Vec<isize> = Vec::new();
        let mut started: Vec<(HWND, &Line)> = Vec::new();
        for (desk, lines) in recipe.desks.iter().enumerate() {
            for line in lines {
                if !current() {
                    return;
                }
                let open = windows_of(&line.exe, &used);
                // A File Explorer window only counts if it shows this folder.
                let reuse = if line.exe == "explorer.exe" {
                    open.iter().find(|&&h| folders.iter().any(|(w, p)| *w == h as isize && same_folder(&folder_command(p), &line.command))).copied()
                } else {
                    open.first().copied()
                };
                let h = if reuse.is_some() {
                    reuse
                } else if launch(&line.command) {
                    // Auf das neue Fenster warten (höchstens 20 s, nur während
                    // des Wiederherstellens).
                    let t = std::time::Instant::now();
                    let mut found = None;
                    while found.is_none() && t.elapsed().as_secs() < 20 && current() {
                        std::thread::sleep(std::time::Duration::from_millis(300));
                        found = windows_of(&line.exe, &used).into_iter().find(|h| !open.contains(h));
                    }
                    if let Some(h) = found {
                        started.push((h, line));
                    }
                    found
                } else {
                    None
                };
                let Some(h) = h else {
                    if !out.missing.contains(&line.exe) {
                        out.missing.push(line.exe.clone());
                    }
                    continue;
                };
                used.push(h as isize);
                out.ready += 1;
                apply(h, line.place, displays.work(line.display));
                if own_desktops {
                    crate::vdesk::assign(h, desk);
                }
            }
        }
        // Some programs move their window again right after showing it.
        if !started.is_empty() {
            std::thread::sleep(std::time::Duration::from_millis(500));
            for (h, line) in &started {
                apply(*h, line.place, displays.work(line.display));
            }
        }
        if !current() {
            return;
        }
        if recipe.minimize_others {
            for h in crate::vdesk::visible_windows() {
                if !used.contains(&(h as isize)) && IsIconic(h) == 0 {
                    ShowWindowAsync(h, SW_SHOWMINNOACTIVE);
                }
            }
        }
        // In front of the other windows, the first of the recipe on top.
        for &h in used.iter().rev() {
            SetWindowPos(h as HWND, HWND_TOP, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS);
        }
        for f in recipe.folders.iter().filter(|f| !folders.iter().any(|(_, p)| same_folder(p, f))) {
            // Never a file: opening a program would start it.
            if !std::path::Path::new(f).is_dir() || !crate::util::shell_exec("open", f, "") {
                out.missing.push(f.clone());
            }
        }
        for u in &recipe.urls {
            if !crate::util::shell_exec("open", u, "") {
                out.missing.push(u.clone());
            }
        }
        log(&format!("Arbeitsbereich wiederhergestellt: {} Fenster, davon {} gestartet, {} nicht geöffnet", out.ready, started.len(), out.missing.len()));
        report(&name, out.text(), used.first().copied().unwrap_or(0));
    });
}

// ------------------------------------------------------------ Standby

struct Saved {
    hwnd: isize,
    pid: u32,
    wp: WINDOWPLACEMENT,
}

static BEFORE_SLEEP: Mutex<Vec<Saved>> = Mutex::new(Vec::new());

/// PBT_APMSUSPEND: Platzierung aller Fenster merken.
pub unsafe fn on_suspend() {
    let mut v = Vec::new();
    for (h, _) in crate::vdesk::all_windows() {
        let mut wp: WINDOWPLACEMENT = std::mem::zeroed();
        wp.length = std::mem::size_of::<WINDOWPLACEMENT>() as u32;
        if GetWindowPlacement(h, &mut wp) != 0 {
            v.push(Saved { hwnd: h as isize, pid: pid_of(h), wp });
        }
    }
    if let Ok(mut b) = BEFORE_SLEEP.lock() {
        *b = v;
    }
}

fn same_rect(a: RECT, b: RECT) -> bool {
    a.left == b.left && a.top == b.top && a.right == b.right && a.bottom == b.bottom
}

/// Nach dem Aufwachen (verzögert, wenn die Bildschirme wieder da sind):
/// verschobene Fenster zurücksetzen. Auf eigenem Thread – SetWindowPlacement
/// wartet auf die App, und eine hängende App soll die Leiste nicht aufhalten.
pub fn after_resume() {
    let saved: Vec<Saved> = BEFORE_SLEEP.lock().map(|b| b.iter().map(|s| Saved { hwnd: s.hwnd, pid: s.pid, wp: s.wp }).collect()).unwrap_or_default();
    if saved.is_empty() {
        return;
    }
    std::thread::spawn(move || unsafe {
        let mut moved = 0;
        for s in &saved {
            let h = s.hwnd as HWND;
            if IsWindow(h) == 0 || pid_of(h) != s.pid {
                continue;
            }
            let mut now: WINDOWPLACEMENT = std::mem::zeroed();
            now.length = std::mem::size_of::<WINDOWPLACEMENT>() as u32;
            if GetWindowPlacement(h, &mut now) == 0 {
                continue;
            }
            if same_rect(now.rcNormalPosition, s.wp.rcNormalPosition) && now.showCmd == s.wp.showCmd {
                continue;
            }
            let mut wp = s.wp;
            // Versteckte Fenster anderer Desktops bleiben versteckt.
            if IsWindowVisible(h) == 0 {
                wp.showCmd = SW_HIDE as u32;
            }
            if SetWindowPlacement(h, &wp) != 0 {
                moved += 1;
            }
        }
        log(&format!("Nach dem Standby: {moved} von {} Fenstern zurückgesetzt", saved.len()));
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places_round_trip() {
        assert_eq!(parse_place("left"), Some(Place::Pct(0, 0, 50, 100)));
        assert_eq!(parse_place(" MAX "), Some(Place::Max));
        assert_eq!(parse_place("10, 20, 30, 40"), Some(Place::Pct(10, 20, 30, 40)));
        assert_eq!(parse_place("10,20,0,40"), None);
        assert_eq!(format_place(Place::Pct(1, 0, 49, 100)), "left");
        assert_eq!(format_place(Place::Pct(10, 20, 30, 40)), "10,20,30,40");
    }

    #[test]
    fn percent_and_pixels() {
        let work = RECT { left: 0, top: 0, right: 2000, bottom: 1000 };
        let r = to_rect((50, 0, 50, 100), work);
        assert_eq!((r.left, r.top, r.right, r.bottom), (1000, 0, 2000, 1000));
        assert_eq!(to_pct(r, work), (50, 0, 50, 100));
    }

    #[test]
    fn recipe_parses_desktops_and_reports_errors() {
        let text = "# c\n[desktop 1]\nleft | msedge.exe | \"C:\\e\\msedge.exe\" --profile-directory=\"Profile 1\"\nright | WindowsTerminal.exe | wt.exe -d \"D:\\P\"\n[desktop 2]\nmax | code.exe | code\nbad line\nnowhere | x.exe | x\n";
        let Recipe { desks, errors, .. } = parse(text);
        assert_eq!(desks.len(), 2);
        assert_eq!(desks[0].len(), 2);
        assert_eq!(desks[0][1].exe, "windowsterminal.exe");
        assert_eq!(desks[0][0].command, "\"C:\\e\\msedge.exe\" --profile-directory=\"Profile 1\"");
        assert_eq!(desks[1][0].place, Place::Max);
        assert_eq!(errors.len(), 2);
    }

    #[test]
    fn displays_folders_and_addresses() {
        let r = parse("left@2 | a.exe | a.exe\nmax@0 | b.exe | b\nfolder | \"D:\\My Work\"\nURL | https://example.com/x?a=1|2\nurl | file:///C:/x.exe\nothers | minimize\nothers | close\n");
        assert_eq!((r.desks[0][0].place, r.desks[0][0].display), (Place::Pct(0, 0, 50, 100), 2));
        assert_eq!(r.desks[0].len(), 1);
        assert_eq!(r.folders, ["D:\\My Work"]);
        assert_eq!(r.urls, ["https://example.com/x?a=1|2"]);
        assert!(r.minimize_others);
        assert_eq!(r.errors.len(), 3, "{:?}", r.errors);
        assert_eq!(format_target(Place::Max, 0), "max");
        assert_eq!(parse_target(&format_target(Place::Pct(10, 20, 30, 40), 3)), Some((Place::Pct(10, 20, 30, 40), 3)));
    }

    #[test]
    fn header_is_only_comments() {
        assert_eq!(parse(HEADER), Recipe::default());
    }

    #[test]
    fn names_must_be_file_names() {
        assert_eq!(valid_name("  Mein Projekt 2 ").as_deref(), Ok("Mein Projekt 2"));
        for bad in ["", "  ", "..", "a/b", "..\\x", "a:b", "nul", "COM1", "con.x", "x.", "a\nb", &"x".repeat(61)] {
            assert!(valid_name(bad).is_err(), "{bad:?}");
        }
        assert!(valid_name("Common").is_ok() && valid_name("Console").is_ok());
    }

    #[test]
    fn explorer_addresses_and_commands() {
        assert_eq!(path_from_url("file:///C:/My%20Work").as_deref(), Some("C:\\My Work"));
        assert_eq!(path_from_url(""), None);
        assert_eq!(path_from_url("https://example.com"), None);
        assert_eq!(folder_command("C:\\"), "explorer.exe C:\\");
        assert_eq!(folder_command("C:\\My Work"), "explorer.exe \"C:\\My Work\"");
        assert!(same_folder("C:\\Work\\", "c:\\work"));
    }

    #[test]
    fn report_names_what_is_missing() {
        let o = Outcome { ready: 3, missing: vec!["a.exe".into(), "b.exe".into()], errors: 1 };
        let t = o.text();
        assert!(t.contains('3') && t.contains("a.exe, b.exe"));
        assert!(!Outcome { ready: 3, ..Default::default() }.text().contains('·'));
    }
}
