//! Activity timeline: which window was in front, and when. Off until the user
//! switches it on.
//!
//! - **What is recorded**: start, duration, program and window title of the
//!   window in front, and restored workspaces. Nothing else: no keystrokes,
//!   screenshots, clipboard or addresses.
//! - **Where**: `%APPDATA%\Lightbar\activity\2026-12-25.txt`, one line per
//!   entry. It never leaves the PC; nothing in Lightbar sends it anywhere, the
//!   AI assistant does not get it either.
//! - **What is left out**: private browser windows, password managers and
//!   sign-in windows always; more in `activity-exclude.txt`.
//! - **How**: with the foreground events the bar gets anyway. No timer, no
//!   thread, no polling. Entries are written in small batches. While it is
//!   off, an event costs one look at the settings.
//!
//! The time runs until another window comes to the front, the PC is locked or
//! goes to sleep. Lightbar does not check whether someone is at the PC.

use std::cell::RefCell;
use std::time::{Instant, SystemTime};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::calendar::{civil_from_days, days_from_civil};
use crate::command::{Action, Category, Command};
use crate::util::log;

/// Shorter visits are not recorded (passing by with Alt+Tab).
const MIN_SECS: u32 = 3;
/// A new title in the same window counts after this time.
const TITLE_SECS: u32 = 5;
/// Entries kept in memory before they are written.
const BATCH: usize = 20;
/// Rows shown at once; searching reaches the others.
const MAX_ROWS: usize = 400;
const MAX_TITLE: usize = 200;
/// App of the entry for a restored workspace.
const WORKSPACE: &str = "workspace:";

pub const KEEP_DAYS: [u32; 4] = [7, 14, 30, 90];

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    /// Days since 1970 and seconds of the day, local time.
    pub day: i64,
    pub start: u32,
    pub secs: u32,
    /// Path of the program (lower case), "app:<AppID>" or "workspace:<name>".
    pub app: String,
    pub title: String,
}

// ---------------------------------------------------------------- File

fn format_line(e: &Entry) -> String {
    let s = e.start;
    format!("{:02}:{:02}:{:02}\t{}\t{}\t{}\n", s / 3600, s / 60 % 60, s % 60, e.secs, e.app, e.title)
}

fn parse_line(day: i64, line: &str) -> Option<Entry> {
    let mut f = line.splitn(4, '\t');
    let mut time = f.next()?.split(':').map(|n| n.parse::<u32>().ok());
    let (h, m, s) = (time.next()??, time.next()??, time.next()??);
    if h > 23 || m > 59 || s > 59 {
        return None;
    }
    let secs = f.next()?.parse().ok()?;
    let app = f.next().filter(|a| !a.is_empty())?.to_string();
    Some(Entry { day, start: h * 3600 + m * 60 + s, secs, app, title: f.next().unwrap_or("").to_string() })
}

fn file_name(day: i64) -> String {
    let (y, m, d) = civil_from_days(day);
    format!("{y:04}-{m:02}-{d:02}.txt")
}

/// Day of a file of ours; `None` for anything else in the folder.
fn day_of(name: &str) -> Option<i64> {
    let mut p = name.strip_suffix(".txt")?.splitn(3, '-').map(|n| n.parse::<i32>().ok());
    let day = days_from_civil(p.next()??, p.next()??, p.next()??);
    (file_name(day) == name).then_some(day)
}

fn dir() -> Option<std::path::PathBuf> {
    crate::util::data_dir().map(|d| d.join("activity"))
}

fn files() -> Vec<(i64, std::path::PathBuf)> {
    let entries = dir().and_then(|d| std::fs::read_dir(d).ok()).into_iter().flatten().flatten();
    let mut v: Vec<_> = entries.filter_map(|e| Some((day_of(e.file_name().to_str()?)?, e.path()))).collect();
    v.sort_by_key(|(d, _)| *d);
    v
}

fn append(entries: &[Entry]) -> std::io::Result<()> {
    use std::io::Write;
    let Some(d) = dir() else { return Ok(()) };
    std::fs::create_dir_all(&d)?;
    for day in entries.chunk_by(|a, b| a.day == b.day) {
        let text: String = day.iter().map(format_line).collect();
        std::fs::OpenOptions::new().create(true).append(true).open(d.join(file_name(day[0].day)))?.write_all(text.as_bytes())?;
    }
    Ok(())
}

/// Delete the files of days that are older than the user wants to keep.
fn prune(today: i64) {
    let keep = crate::settings::get().activity_days as i64;
    for (_, p) in files().into_iter().filter(|(d, _)| *d <= today - keep) {
        let _ = std::fs::remove_file(p);
    }
}

// ---------------------------------------------------------- Exclusions

/// Never recorded, whatever the user's list says.
const PRIVATE_APPS: &[&str] = &["1password.exe", "bitwarden.exe", "keepass.exe", "keepassxc.exe", "lastpass.exe", "dashlane.exe", "protonpass.exe", "enpass.exe", "credentialuibroker.exe", "consent.exe", "logonui.exe", "lockapp.exe"];
const PRIVATE_TITLES: &[&str] = &["inprivate", "incognito", "inkognito", "private browsing", "privater modus", "privates fenster", "private window"];

#[derive(Default)]
struct Rules {
    apps: Vec<String>,
    titles: Vec<String>,
    stamp: Option<SystemTime>,
}

impl Rules {
    fn parse(text: &str) -> Rules {
        let mut r = Rules::default();
        for l in text.lines().map(str::trim).filter(|l| !l.starts_with('#')) {
            let Some((key, value)) = l.split_once('=') else { continue };
            let value = value.trim().to_lowercase();
            if value.is_empty() {
                continue;
            }
            match key.trim().to_ascii_lowercase().as_str() {
                "app" => r.apps.push(value),
                "title" => r.titles.push(value),
                _ => {}
            }
        }
        r
    }

    fn excluded(&self, app: &str, title: &str) -> bool {
        let app = app.to_lowercase();
        let exe = app.rsplit('\\').next().unwrap_or(&app);
        let title = title.to_lowercase();
        PRIVATE_APPS.contains(&exe)
            || PRIVATE_TITLES.iter().any(|t| title.contains(t))
            // Store apps have no program file here: a part of the id is enough.
            || self.apps.iter().any(|a| a == exe || (app.starts_with("app:") && app.contains(a.trim_end_matches(".exe"))))
            || self.titles.iter().any(|t| title.contains(t))
    }
}

fn exclude_path() -> Option<std::path::PathBuf> {
    crate::util::data_dir().map(|d| d.join("activity-exclude.txt"))
}

const EXCLUDE_HELP: &str = "# Windows that the activity timeline never records, one rule per line:\n\
     #   app = program.exe     every window of this program\n\
     #   title = word          every window with this word in its title\n\
     # Private browser windows, password managers and sign-in windows are always left out.\n\
     # Changes apply at once to new entries. To remove old ones, clear the history.\n\n";

/// Open the list of exclusions in Notepad.
pub unsafe fn edit_exclusions() {
    let Some(p) = exclude_path() else { return };
    if !p.exists() && crate::util::write_atomic(&p, EXCLUDE_HELP.as_bytes()).is_err() {
        return;
    }
    crate::util::shell_open("notepad.exe", &format!("\"{}\"", p.display()), SW_SHOWNORMAL);
}

// ----------------------------------------------------------- Recording

struct Current {
    hwnd: isize,
    entry: Entry,
    since: Instant,
}

#[derive(Default)]
struct Recorder {
    current: Option<Current>,
    pending: Vec<Entry>,
    rules: Rules,
    /// Day for which old files have been deleted.
    pruned: i64,
}

thread_local! {
    static REC: RefCell<Recorder> = RefCell::new(Recorder::default());
}

fn now() -> (i64, u32) {
    let mut t: SYSTEMTIME = unsafe { std::mem::zeroed() };
    unsafe { windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut t) };
    (days_from_civil(t.wYear as i32, t.wMonth as i32, t.wDay as i32), t.wHour as u32 * 3600 + t.wMinute as u32 * 60 + t.wSecond as u32)
}

pub fn recording() -> bool {
    let s = crate::settings::get();
    s.activity && !s.activity_paused
}

/// The title without what only counts: "(3) Inbox" and "Copying 45 %". Other
/// numbers stay, "Report 2025" and "Report 2026" are two documents.
fn without_counter(title: &str) -> String {
    let mut t = title.trim();
    if let Some((n, rest)) = t.strip_prefix('(').and_then(|r| r.split_once(')')) {
        if !n.is_empty() && n.chars().all(|c| c.is_ascii_digit() || c == '+') {
            t = rest.trim_start();
        }
    }
    let mut out = String::with_capacity(t.len());
    for (i, part) in t.split('%').enumerate() {
        if i > 0 {
            let keep = out.trim_end().trim_end_matches(|c: char| c.is_ascii_digit() || c == '.' || c == ',').len();
            out.truncate(keep);
            out.push('%');
        }
        out.push_str(part);
    }
    out
}

fn same_title(a: &str, b: &str) -> bool {
    a == b || without_counter(a) == without_counter(b)
}

/// One line without control characters, not longer than needed.
fn clean(title: &str) -> String {
    title.chars().map(|c| if c.is_control() { ' ' } else { c }).take(MAX_TITLE).collect::<String>().trim().to_string()
}

impl Recorder {
    /// The current window is no longer in front.
    fn end(&mut self) {
        let Some(mut c) = self.current.take() else { return };
        c.entry.secs = c.since.elapsed().as_secs().min(u32::MAX as u64) as u32;
        if c.entry.secs >= MIN_SECS {
            self.pending.push(c.entry);
        }
        if self.pending.len() >= BATCH {
            self.flush();
        }
    }

    fn flush(&mut self) {
        if self.pending.is_empty() {
            return;
        }
        if let Err(e) = append(&self.pending) {
            log(&format!("Aktivitätsverlauf nicht geschrieben: {e}"));
            // Try again with the next batch, but do not grow without limit.
            if self.pending.len() < BATCH * 10 {
                return;
            }
        }
        self.pending.clear();
        let today = now().0;
        if self.pruned != today {
            self.pruned = today;
            prune(today);
        }
    }

    fn begin(&mut self, hwnd: isize, app: String, title: &str) {
        self.end();
        let stamp = exclude_path().and_then(|p| std::fs::metadata(p).ok()).and_then(|m| m.modified().ok());
        if stamp != self.rules.stamp {
            let text = exclude_path().and_then(|p| std::fs::read_to_string(p).ok()).unwrap_or_default();
            self.rules = Rules { stamp, ..Rules::parse(&text) };
        }
        if self.rules.excluded(&app, title) {
            return;
        }
        let title = if crate::settings::get().activity_titles { clean(title) } else { String::new() };
        let (day, start) = now();
        self.current = Some(Current { hwnd, entry: Entry { day, start, secs: 0, app, title }, since: Instant::now() });
    }
}

/// Runs `f` unless the recorder is in use already (nested message).
fn rec<R>(f: impl FnOnce(&mut Recorder) -> R) -> Option<R> {
    REC.with(|r| r.try_borrow_mut().ok().map(|mut r| f(&mut r)))
}

unsafe fn title_of(h: HWND) -> String {
    let mut buf = [0u16; 512];
    let n = GetWindowTextW(h, buf.as_mut_ptr(), buf.len() as i32);
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

unsafe fn pid_of(h: HWND) -> u32 {
    let mut p = 0;
    GetWindowThreadProcessId(h, &mut p);
    p
}

unsafe fn app_of(h: HWND) -> Option<String> {
    let (exe, aumid) = crate::bar::process_info(h);
    aumid.map(|id| format!("app:{id}")).or(exe)
}

/// Another window came to the front (event of the bar).
pub unsafe fn on_foreground() {
    if !recording() {
        return;
    }
    let h = GetForegroundWindow();
    let last = rec(|r| r.current.as_ref().map(|c| c.hwnd)).flatten();
    if last == Some(h as isize) {
        return;
    }
    if !h.is_null() {
        // Lightbar's own popups and dialogs of the same program do not count.
        let pid = pid_of(h);
        if pid == windows_sys::Win32::System::Threading::GetCurrentProcessId() {
            return;
        }
        if !crate::bar::is_task_window(h) && last.is_some_and(|l| pid_of(l as HWND) == pid) {
            return;
        }
    }
    // Ask Windows before the recorder is borrowed.
    let next = if h.is_null() || !crate::bar::is_task_window(h) { None } else { app_of(h).map(|a| (a, title_of(h))).filter(|(_, t)| !t.trim().is_empty()) };
    rec(|r| match next {
        Some((app, title)) => r.begin(h as isize, app, &title),
        None => r.end(),
    });
}

/// A window changed its title. Comes often, so it does nothing for others
/// than the current one.
pub unsafe fn on_title(h: HWND) {
    let Some((app, old, secs)) = rec(|r| r.current.as_ref().filter(|c| c.hwnd == h as isize).map(|c| (c.entry.app.clone(), c.entry.title.clone(), c.since.elapsed().as_secs()))).flatten() else {
        // Was left out until now (no title yet, or an excluded one).
        if recording() && h == GetForegroundWindow() && rec(|r| r.current.is_none()) == Some(true) {
            on_foreground();
        }
        return;
    };
    if !recording() || !crate::settings::get().activity_titles {
        return;
    }
    let title = title_of(h);
    if title.is_empty() || same_title(&clean(&title), &old) {
        return;
    }
    rec(|r| {
        // Just opened: the first title was only "Loading …".
        if secs < TITLE_SECS as u64 {
            let (start, since) = r.current.as_ref().map(|c| (c.entry.start, c.since)).unwrap_or((0, Instant::now()));
            r.current = None;
            r.begin(h as isize, app, &title);
            if let Some(c) = &mut r.current {
                (c.entry.start, c.since) = (start, since);
            }
        } else {
            r.begin(h as isize, app, &title);
        }
    });
}

/// Locked, going to sleep, switched off or closing: end the current entry and
/// write everything.
pub fn stop() {
    rec(|r| {
        r.end();
        r.flush();
    });
}

/// A workspace has been restored.
pub fn note_workspace(name: &str) {
    if recording() {
        let (day, start) = now();
        rec(|r| r.pending.push(Entry { day, start, secs: 0, app: format!("{WORKSPACE}{name}"), title: String::new() }));
    }
}

/// Switch recording on or off.
pub unsafe fn set_enabled(on: bool) {
    crate::settings::update(|s| {
        s.activity = on;
        s.activity_paused = false;
    });
    changed();
}

pub unsafe fn set_paused(paused: bool) {
    crate::settings::update(|s| s.activity_paused = paused);
    changed();
}

unsafe fn changed() {
    if recording() {
        on_foreground();
    } else {
        stop();
    }
}

/// Delete everything recorded so far, for good. Returns whether it worked.
pub fn clear() -> bool {
    rec(|r| {
        r.pending.clear();
        r.current = None;
    });
    let mut ok = true;
    for (_, p) in files() {
        ok &= std::fs::remove_file(p).is_ok();
    }
    log(if ok { "Aktivitätsverlauf gelöscht" } else { "Aktivitätsverlauf nicht vollständig gelöscht" });
    ok
}

// ------------------------------------------------------------- Showing

/// Everything recorded, oldest first, with the entry that is still running.
pub fn load() -> Vec<Entry> {
    let live = rec(|r| {
        r.flush();
        let mut v = r.pending.clone();
        if let Some(c) = &r.current {
            v.push(Entry { secs: c.since.elapsed().as_secs() as u32, ..c.entry.clone() });
        }
        v
    })
    .unwrap_or_default();
    let mut v = Vec::new();
    for (day, p) in files() {
        let Ok(text) = std::fs::read(p) else { continue };
        v.extend(String::from_utf8_lossy(&text).lines().filter_map(|l| parse_line(day, l)));
    }
    v.extend(live);
    v
}

/// The same window again after a short look elsewhere, or a title that came
/// back: one entry.
fn merge(entries: &[Entry]) -> Vec<Entry> {
    const GAP: u32 = 60;
    let mut out: Vec<Entry> = Vec::new();
    for e in entries {
        if let Some(l) = out.last_mut() {
            if l.day == e.day && l.app == e.app && same_title(&l.title, &e.title) && e.start <= l.start + l.secs + GAP {
                l.secs = (e.start + e.secs).saturating_sub(l.start).max(l.secs);
                continue;
            }
        }
        out.push(e.clone());
    }
    out
}

fn duration(secs: u32) -> String {
    match secs {
        0..=59 => tf!("{} s", "{} s", secs),
        60..=3599 => tf!("{} min", "{} min", secs / 60),
        _ => tf!("{} h {} min", "{} h {} min", secs / 3600, secs / 60 % 60),
    }
}

fn clock(secs: u32) -> String {
    format!("{:02}:{:02}", secs / 3600 % 24, secs / 60 % 60)
}

fn day_name(day: i64, today: i64) -> String {
    match today - day {
        0 => t!("Heute", "Today").into(),
        1 => t!("Gestern", "Yesterday").into(),
        _ => {
            let (y, m, d) = civil_from_days(day);
            format!("{y:04}-{m:02}-{d:02}")
        }
    }
}

/// Name of the program for the list.
fn app_label(app: &str) -> String {
    if let Some(id) = app.strip_prefix("app:") {
        // "Microsoft.WindowsNotepad_8wekyb3d8bbwe!App" → "WindowsNotepad"
        let name = id.split(['_', '!']).next().unwrap_or(id);
        return name.rsplit('.').next().unwrap_or(name).to_string();
    }
    crate::bar::app_name(app)
}

fn command(e: &Entry, today: i64, with_day: bool) -> Command {
    let mut time = clock(e.start);
    if with_day {
        time = format!("{} {time}", day_name(e.day, today));
    }
    if let Some(name) = e.app.strip_prefix(WORKSPACE) {
        return Command {
            id: None,
            title: tf!("Arbeitsbereich „{}“ geöffnet", "Workspace \"{}\" opened", name),
            detail: time,
            category: Category::Workspace,
            glyph: "\u{E8A9}",
            icon: None,
            action: Action::Workspace(name.to_string()),
        };
    }
    let app = app_label(&e.app);
    let (title, name) = if e.title.is_empty() { (app, String::new()) } else { (e.title.clone(), format!("{app} · ")) };
    Command {
        id: None,
        title,
        detail: format!("{name}{time} · {}", duration(e.secs)),
        category: Category::Window,
        glyph: "\u{E737}",
        icon: Some(match e.app.strip_prefix("app:") {
            Some(id) => format!("shell:AppsFolder\\{id}"),
            None => e.app.clone(),
        }),
        action: Action::Reopen { app: e.app.clone(), title: e.title.clone() },
    }
}

/// Sections with their headings: newest hour first, or the most used program
/// first. All words of `text` must occur in title, program or day.
pub fn sections(entries: &[Entry], text: &str, by_app: bool, today: i64) -> Vec<(String, Vec<Command>)> {
    let words: Vec<String> = text.split_whitespace().map(str::to_lowercase).collect();
    let hit = |e: &Entry| {
        words.is_empty() || {
            let all = format!("{}\n{}\n{}", e.title, if e.app.starts_with(WORKSPACE) { e.app.clone() } else { app_label(&e.app) }, day_name(e.day, today)).to_lowercase();
            words.iter().all(|w| all.contains(w.as_str()))
        }
    };
    let found: Vec<Entry> = merge(entries).into_iter().filter(hit).collect();
    if !by_app {
        let mut out: Vec<((i64, u32), String, Vec<Command>)> = Vec::new();
        for e in found.iter().rev().take(MAX_ROWS) {
            let key = (e.day, e.start / 3600);
            if out.last().map(|s| s.0) != Some(key) {
                out.push((key, format!("{}, {:02}:00", day_name(e.day, today), key.1), Vec::new()));
            }
            if let Some(s) = out.last_mut() {
                s.2.push(command(e, today, false));
            }
        }
        return out.into_iter().map(|(_, h, v)| (h, v)).collect();
    }
    // By program: one row per title with its whole time, latest first.
    let mut apps: Vec<(String, u32, Vec<Entry>)> = Vec::new();
    for e in found.iter().rev().filter(|e| !e.app.starts_with(WORKSPACE)) {
        let i = apps.iter().position(|a| a.0 == e.app).unwrap_or_else(|| {
            apps.push((e.app.clone(), 0, Vec::new()));
            apps.len() - 1
        });
        let a = &mut apps[i];
        a.1 += e.secs;
        match a.2.iter_mut().find(|x| same_title(&x.title, &e.title)) {
            Some(x) => x.secs += e.secs,
            None => a.2.push(e.clone()),
        }
    }
    apps.sort_by_key(|a| std::cmp::Reverse(a.1));
    let mut left = MAX_ROWS;
    apps.into_iter()
        .map(|(app, secs, mut v)| {
            v.truncate(left.min(20));
            left -= v.len();
            (format!("{} · {}", app_label(&app), duration(secs)), v.iter().map(|e| command(e, today, true)).collect::<Vec<_>>())
        })
        .filter(|(_, v)| !v.is_empty())
        .collect()
}

pub fn today() -> i64 {
    now().0
}

/// Go back to an entry: the window with this title, another window of the
/// program, or start the program.
pub unsafe fn reopen(app: &str, title: &str) {
    let windows: Vec<(HWND, usize)> = crate::vdesk::all_windows().into_iter().filter(|&(h, _)| app_of(h).as_deref() == Some(app)).collect();
    if let Some(&(h, desk)) = windows.iter().find(|&&(h, _)| same_title(&clean(&title_of(h)), title)).or(windows.first()) {
        if desk != crate::vdesk::current() {
            crate::vdesk::switch_to(desk);
        }
        if IsIconic(h) != 0 {
            crate::util::restore_window(h);
        }
        crate::util::force_foreground(h);
        return;
    }
    let started = match app.strip_prefix("app:") {
        Some(id) => {
            crate::apps::launch(id);
            true
        }
        None => crate::util::shell_exec("open", app, ""),
    };
    if !started {
        crate::notice::show(&app_label(app), t!("Das Programm gibt es nicht mehr", "The program no longer exists"));
    }
}

// ------------------------------------------------------------ Bar menu

const ID_OPEN: usize = 1200;
const ID_ENABLED: usize = 1201;
const ID_PAUSED: usize = 1202;
const ID_TITLES: usize = 1203;
const ID_EXCLUDE: usize = 1204;
const ID_CLEAR: usize = 1205;
const ID_KEEP: usize = 1210;

/// Submenu of the bar's context menu.
pub fn menu<'a>(s: &crate::settings::Settings, keep: &'a [String]) -> crate::menus::Item<'a> {
    use crate::menus::Item;
    let mut v = vec![Item::Cmd(ID_OPEN, t!("Öffnen", "Open")), Item::Sep, Item::Check(ID_ENABLED, t!("Aufzeichnen (nur auf diesem PC)", "Record (on this PC only)"), s.activity)];
    if s.activity {
        v.push(Item::Check(ID_PAUSED, t!("Pause", "Pause"), s.activity_paused));
        v.push(Item::Check(ID_TITLES, t!("Fenstertitel aufzeichnen", "Record window titles"), s.activity_titles));
    }
    v.push(Item::Sub(t!("Aufbewahren", "Keep"), KEEP_DAYS.iter().zip(keep).enumerate().map(|(i, (d, label))| Item::Check(ID_KEEP + i, label, *d == s.activity_days)).collect()));
    v.push(Item::Cmd(ID_EXCLUDE, t!("Ausnahmen …", "Exclusions…")));
    v.push(Item::Cmd(ID_CLEAR, t!("Verlauf löschen …", "Clear history…")));
    Item::Sub(t!("Aktivitätsverlauf", "Activity timeline"), v)
}

/// Labels for `menu`.
pub fn keep_labels() -> Vec<String> {
    KEEP_DAYS.iter().map(|d| tf!("{} Tage", "{} days", d)).collect()
}

/// Carries out a menu command; `false` if the id is not one of ours.
pub unsafe fn on_menu(id: usize) -> bool {
    let s = crate::settings::get();
    match id {
        ID_OPEN => crate::command::open_timeline(""),
        ID_ENABLED => set_enabled(!s.activity),
        ID_PAUSED => set_paused(!s.activity_paused),
        ID_TITLES => {
            stop();
            crate::settings::update(|s| s.activity_titles = !s.activity_titles);
            changed();
        }
        ID_EXCLUDE => edit_exclusions(),
        // Asks first, like everything that deletes.
        ID_CLEAR => crate::command::open_with(t!("aktivitätsverlauf löschen", "clear activity history")),
        n if (ID_KEEP..ID_KEEP + KEEP_DAYS.len()).contains(&n) => {
            crate::settings::update(|s| s.activity_days = KEEP_DAYS[n - ID_KEEP]);
            prune(today());
        }
        _ => return false,
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn e(day: i64, start: u32, secs: u32, app: &str, title: &str) -> Entry {
        Entry { day, start, secs, app: app.into(), title: title.into() }
    }

    #[test]
    fn lines_round_trip_and_bad_ones_are_skipped() {
        let x = e(20000, 10 * 3600 + 5 * 60 + 7, 420, "c:\\a\\code.exe", "main.rs - lightbar");
        let line = format_line(&x);
        assert_eq!(line, "10:05:07\t420\tc:\\a\\code.exe\tmain.rs - lightbar\n");
        assert_eq!(parse_line(20000, line.trim_end()), Some(x));
        for bad in ["", "x", "25:00:00\t1\ta\tb", "10:00:00\tx\ta\tb", "10:00:00\t5\t\tb"] {
            assert_eq!(parse_line(1, bad), None, "{bad:?}");
        }
        assert_eq!(clean("a\tb\r\nc"), "a b  c");
    }

    #[test]
    fn only_own_files_are_touched() {
        assert_eq!(day_of(&file_name(20812)), Some(20812));
        for n in ["notes.txt", "2026-13-01.txt", "2026-02-30.txt", "2026-1-1.txt", "2026-12-25.txt.bak"] {
            assert_eq!(day_of(n), None, "{n}");
        }
    }

    #[test]
    fn private_windows_are_always_excluded() {
        let none = Rules::default();
        assert!(none.excluded("c:\\x\\msedge.exe", "News - [InPrivate] - Microsoft Edge"));
        assert!(none.excluded("c:\\x\\KeePassXC.exe", "Database"));
        assert!(!none.excluded("c:\\x\\msedge.exe", "News"));
        let r = Rules::parse("# app = no.exe\napp = Slack.exe\ntitle = Salary\ntitle =\nnonsense\n");
        assert!(r.excluded("c:\\x\\slack.exe", "x"));
        assert!(r.excluded("app:91750D7E.Slack_8she8kybcnzg4!Slack", "x"));
        assert!(r.excluded("c:\\x\\excel.exe", "salary 2026.xlsx"));
        assert!(!r.excluded("c:\\x\\no.exe", "x"));
        assert!(Rules::parse(EXCLUDE_HELP).apps.is_empty());
    }

    #[test]
    fn counting_titles_are_one_title() {
        assert!(same_title("Copy 45 %", "Copy 46 %"));
        assert!(same_title("(3) Inbox", "(12) Inbox") && same_title("(1) Inbox", "Inbox") && same_title("7% done", "99% done"));
        assert!(!same_title("a.rs", "b.rs") && !same_title("Report 2025.xlsx", "Report 2026.xlsx") && !same_title("(a) x", "(b) x"));
        let m = merge(&[e(1, 0, 100, "a", "Copy 1 %"), e(1, 110, 50, "a", "Copy 9 %"), e(1, 400, 5, "a", "Copy 9 %"), e(1, 406, 5, "b", "x")]);
        assert_eq!(m.iter().map(|x| (x.start, x.secs)).collect::<Vec<_>>(), [(0, 160), (400, 5), (406, 5)]);
    }

    #[test]
    fn timeline_groups_and_searches() {
        let h = 3600;
        let all = [
            e(9, 23 * h, 600, "c:\\code.exe", "old.rs"),
            e(10, 10 * h + 1800, 300, "c:\\code.exe", "main.rs"),
            e(10, 10 * h + 2100, 420, "c:\\chrome.exe", "Project documentation"),
            e(10, 11 * h, 0, "workspace:Design", ""),
            e(10, 11 * h + 60, 60, "c:\\code.exe", "main.rs"),
        ];
        let t = sections(&all, "", false, 10);
        assert_eq!(t.iter().map(|(_, v)| v.len()).collect::<Vec<_>>(), [2, 2, 1]);
        assert!(t[0].0.ends_with("11:00") && t[2].0.ends_with("23:00"));
        // Newest first; a workspace can be opened again.
        assert_eq!(t[0].1[0].action, Action::Reopen { app: "c:\\code.exe".into(), title: "main.rs".into() });
        assert_eq!(t[0].1[1].action, Action::Workspace("Design".into()));
        assert_eq!(sections(&all, "chrome docum", false, 10)[0].1.len(), 1);
        assert!(sections(&all, "nothing", false, 10).is_empty());
        // By program: the most used first, the same title once.
        let a = sections(&all, "", true, 10);
        assert_eq!(a.len(), 2);
        assert!(a[0].0.starts_with("Code"));
        assert_eq!(a[0].1.len(), 2);
    }

    #[test]
    fn labels_are_readable() {
        assert_eq!(app_label("app:Microsoft.WindowsNotepad_8wekyb3d8bbwe!App"), "WindowsNotepad");
        assert_eq!(app_label("c:\\x\\code.exe"), "Code");
        assert!(duration(3720).contains('1') && duration(3720).contains('2'));
    }
}
