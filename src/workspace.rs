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
use std::sync::Mutex;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::Threading::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::util::log;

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
    /// Dateiname der exe hinter dem Fenster (kleingeschrieben).
    exe: String,
    command: String,
}

/// Rezept lesen (rein, testbar): Desktops mit ihren Zeilen, dazu Fehler.
fn parse(text: &str) -> (Vec<Vec<Line>>, Vec<String>) {
    let mut desks: Vec<Vec<Line>> = Vec::new();
    let mut errors = Vec::new();
    for (i, raw) in text.lines().enumerate() {
        let l = raw.trim();
        if l.is_empty() || l.starts_with('#') {
            continue;
        }
        if l.starts_with('[') {
            desks.push(Vec::new());
            continue;
        }
        let parts: Vec<&str> = l.splitn(3, '|').map(str::trim).collect();
        let [place, exe, command] = parts[..] else {
            errors.push(format!("Zeile {}: erwartet „Platz | exe | Befehl“", i + 1));
            continue;
        };
        let Some(place) = parse_place(place) else {
            errors.push(format!("Zeile {}: unbekannter Platz", i + 1));
            continue;
        };
        if desks.is_empty() {
            desks.push(Vec::new());
        }
        if let Some(d) = desks.last_mut() {
            d.push(Line { place, exe: exe.to_ascii_lowercase(), command: command.to_string() });
        }
    }
    desks.truncate(crate::vdesk::MAX);
    (desks, errors)
}

fn dir() -> Option<std::path::PathBuf> {
    crate::util::data_dir().map(|d| d.join("workspaces"))
}

/// Namen der gespeicherten Rezepte (ohne .txt), sortiert.
pub fn list() -> Vec<String> {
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
    v.sort();
    v.truncate(20);
    v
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

unsafe fn work_area() -> RECT {
    let mut mi: MONITORINFO = std::mem::zeroed();
    mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
    GetMonitorInfoW(MonitorFromWindow(crate::bar::hwnd(), MONITOR_DEFAULTTOPRIMARY), &mut mi);
    mi.rcWork
}

unsafe fn place_of(h: HWND, work: RECT) -> Place {
    let mut wp: WINDOWPLACEMENT = std::mem::zeroed();
    wp.length = std::mem::size_of::<WINDOWPLACEMENT>() as u32;
    GetWindowPlacement(h, &mut wp);
    if IsZoomed(h) != 0 || wp.flags & WPF_RESTORETOMAXIMIZED != 0 {
        return Place::Max;
    }
    // Nicht minimiert: tatsächliches Rechteck; sonst die gemerkte Normallage
    // (Arbeitsbereichs-Koordinaten).
    let r = if IsIconic(h) == 0 && IsWindowVisible(h) != 0 {
        let mut r: RECT = std::mem::zeroed();
        GetWindowRect(h, &mut r);
        r
    } else {
        let n = wp.rcNormalPosition;
        RECT { left: n.left + work.left, top: n.top + work.top, right: n.right + work.left, bottom: n.bottom + work.top }
    };
    let p = to_pct(r, work);
    Place::Pct(p.0, p.1, p.2, p.3)
}

/// Aktuelle Anordnung (alle Desktops) als neues Rezept speichern und im
/// Editor öffnen. Gibt den Namen zurück.
pub unsafe fn save_current() -> Option<String> {
    let work = work_area();
    let all = crate::vdesk::all_windows();
    let count = crate::vdesk::count();
    let mut text = String::from(
        "# Lightbar workspace. One section per desktop, one line per window:\n\
         #   place | window exe | command\n\
         # place: left, right, top, bottom, top-left, top-right, bottom-left, bottom-right, max, or x,y,w,h in %\n\
         # command: a command line, or app:<AppID> for Store apps (see Get-StartApps).\n\
         # Examples: browser profile  \"C:\\...\\msedge.exe\" --profile-directory=\"Profile 1\"\n\
         #           terminal folder  wt.exe -d \"D:\\Projects\"   (window exe: WindowsTerminal.exe)\n\
         # Rename this file to name the workspace. Restore it from the bar menu.\n",
    );
    let mut saved = 0;
    for desk in 0..count {
        text.push_str(&format!("\n[desktop {}]\n", desk + 1));
        for &(h, _) in all.iter().filter(|(_, d)| *d == desk) {
            let (exe, aumid) = crate::bar::process_info(h);
            let Some(exe) = exe else { continue };
            let name = file_name(&exe);
            let command = match aumid {
                Some(id) => format!("app:{id}"),
                None if name == "explorer.exe" => {
                    text.push_str("# (a File Explorer window: its folder can't be saved)\n");
                    continue;
                }
                None => command_line(pid_of(h)).unwrap_or_else(|| format!("\"{exe}\"")),
            };
            text.push_str(&format!("{} | {} | {}\n", format_place(place_of(h, work)), name, command));
            saved += 1;
        }
    }
    let d = dir()?;
    let _ = std::fs::create_dir_all(&d);
    let mut st: windows_sys::Win32::Foundation::SYSTEMTIME = std::mem::zeroed();
    windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut st);
    let name = format!("Workspace {:04}-{:02}-{:02} {:02}.{:02}", st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute);
    let path = d.join(format!("{name}.txt"));
    if let Err(e) = crate::util::write_atomic(&path, text.as_bytes()) {
        log(&format!("Arbeitsbereich nicht gespeichert: {e}"));
        return None;
    }
    log(&format!("Arbeitsbereich gespeichert: {saved} Fenster auf {count} Desktops"));
    crate::util::shell_open("notepad.exe", &format!("\"{}\"", path.display()), SW_SHOWNORMAL);
    Some(name)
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

/// Rezept wiederherstellen (eigener Thread).
pub fn restore(name: String) {
    std::thread::spawn(move || unsafe {
        let _com = crate::util::ComGuard::sta();
        let Some(path) = dir().map(|d| d.join(format!("{name}.txt"))) else { return };
        let Ok(text) = std::fs::read_to_string(&path) else {
            log("Arbeitsbereich: Rezept nicht lesbar");
            return;
        };
        let (desks, errors) = parse(&text);
        for e in errors.iter().take(10) {
            log(&format!("Arbeitsbereich: {e}"));
        }
        // Eigene Desktops gibt es nur im Shell-Modus; sonst alles auf den aktuellen.
        let own_desktops = crate::shellmode::active();
        if own_desktops {
            crate::vdesk::ensure_count(desks.len());
        }
        let work = work_area();
        let mut used: Vec<isize> = Vec::new();
        let (mut reused, mut launched, mut missing) = (0, 0, 0);
        for (desk, lines) in desks.iter().enumerate() {
            for line in lines {
                let h = if let Some(&h) = windows_of(&line.exe, &used).first() {
                    reused += 1;
                    Some(h)
                } else if launch(&line.command) {
                    // Auf das neue Fenster warten (höchstens 20 s, nur während
                    // des Wiederherstellens).
                    let t = std::time::Instant::now();
                    let mut found = None;
                    while found.is_none() && t.elapsed().as_secs() < 20 {
                        std::thread::sleep(std::time::Duration::from_millis(300));
                        found = windows_of(&line.exe, &used).first().copied();
                    }
                    if found.is_some() {
                        launched += 1;
                    } else {
                        missing += 1;
                    }
                    found
                } else {
                    missing += 1;
                    None
                };
                let Some(h) = h else { continue };
                used.push(h as isize);
                apply(h, line.place, work);
                if own_desktops {
                    crate::vdesk::assign(h, desk);
                }
            }
        }
        log(&format!("Arbeitsbereich wiederhergestellt: {reused} vorhandene, {launched} gestartete, {missing} ohne Fenster"));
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
        let (desks, errors) = parse(text);
        assert_eq!(desks.len(), 2);
        assert_eq!(desks[0].len(), 2);
        assert_eq!(desks[0][1].exe, "windowsterminal.exe");
        assert_eq!(desks[0][0].command, "\"C:\\e\\msedge.exe\" --profile-directory=\"Profile 1\"");
        assert_eq!(desks[1][0].place, Place::Max);
        assert_eq!(errors.len(), 2);
    }
}
