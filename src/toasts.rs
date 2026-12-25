//! Eigene Toasts im Shell-Modus (ohne Explorer).
//!
//! Windows nimmt Toasts auch ohne Explorer an und legt sie in der
//! Benachrichtigungs-Datenbank des Benutzers ab
//! (`%LOCALAPPDATA%\Microsoft\Windows\Notifications\wpndatabase.db`), zeichnet
//! sie aber nicht: Das tut ShellExperienceHost, und den startet nur Explorer.
//! Hier wird die Datenbank nur gelesen (über Windows' eigenes
//! `winsqlite3.dll`, zur Laufzeit geladen – keine zusätzliche Abhängigkeit),
//! sobald sich der Ordner ändert (Änderungsbenachrichtigung, kein Takt).
//!
//! Anzeige: ein kleines Popup unten rechts (6 s, Klick öffnet, X oder
//! Rechtsklick schließt) und mit Win+N eine Liste der letzten Toasts. Bilder, Knöpfe und
//! Eingabefelder der Toasts werden nicht gezeigt.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicPtr, Ordering};
use std::sync::Mutex;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::Storage::FileSystem::*;
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows_sys::Win32::System::Threading::*;
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::util::*;

/// Neue Toasts liegen in `INBOX` (vom Beobachter-Thread an das Fenster).
const WM_TOAST_NEW: u32 = WM_APP + 1;
const WM_MOUSELEAVE: u32 = 0x02A3;
const TIMER_HIDE: usize = 1;
const SHOW_MS: u32 = 6000;
/// Wichtige eigene Hinweise (Akku) stehen länger.
const URGENT_MS: u32 = 20_000;
/// Nachsehen, ob die Datenbank sich geändert hat (siehe Beobachter).
const POLL_MS: u32 = 2000;
/// Höchstens so viele Toasts in der Liste (Win+N) und in der Warteschlange.
const HISTORY: usize = 20;
const QUEUE: usize = 5;
const LIST_ROWS: usize = 8;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Toast {
    pub aumid: String,
    /// Anzeigename der App (auf dem Beobachter-Thread bestimmt, nie auf dem UI-Thread).
    pub app: String,
    pub title: String,
    pub body: String,
    /// Protokoll-Aktivierung (`activationType="protocol"`): URI zum Öffnen.
    pub uri: Option<String>,
    /// `launch`-Argumente für die Aktivierung der App beim Klick.
    pub launch: String,
    /// Eingang (FILETIME, UTC), 0 = unbekannt.
    pub arrived: i64,
    /// Sprechblase eines Tray-Icons: Klick und Ablauf bekommt dessen App gemeldet.
    pub balloon: Option<crate::tray::Source>,
    /// Nur in die Liste, kein Popup (Windows zeigt den Toast selbst).
    pub list_only: bool,
    /// Auch über Vollbild-Apps und länger zeigen.
    pub urgent: bool,
}

static HWND_POP: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static INBOX: Mutex<Vec<Toast>> = Mutex::new(Vec::new());
/// Verlauf beim Start (vom Beobachter-Thread, mit App-Namen).
static HISTORY_INIT: Mutex<Vec<Toast>> = Mutex::new(Vec::new());
/// Beendet den Beobachter (manuelles Ereignis, beim Ende von Lightbar gesetzt).
static STOP: AtomicPtr<c_void> = AtomicPtr::new(null_mut());

// ------------------------------------------------------------ Datenbank

type Open = unsafe extern "system" fn(*const u8, *mut *mut c_void, i32, *const u8) -> i32;
type Prepare = unsafe extern "system" fn(*mut c_void, *const u8, i32, *mut *mut c_void, *mut *const u8) -> i32;
type Stmt = unsafe extern "system" fn(*mut c_void) -> i32;
type BindInt64 = unsafe extern "system" fn(*mut c_void, i32, i64) -> i32;
type ColInt64 = unsafe extern "system" fn(*mut c_void, i32) -> i64;
type ColPtr = unsafe extern "system" fn(*mut c_void, i32) -> *const c_void;
type ColInt = unsafe extern "system" fn(*mut c_void, i32) -> i32;
type BusyTimeout = unsafe extern "system" fn(*mut c_void, i32) -> i32;

struct Sqlite {
    open: Open,
    prepare: Prepare,
    bind_int64: BindInt64,
    step: Stmt,
    col_int64: ColInt64,
    col_blob: ColPtr,
    col_bytes: ColInt,
    finalize: Stmt,
    close: Stmt,
    busy_timeout: BusyTimeout,
}

const SQLITE_OPEN_READONLY: i32 = 1;
const SQLITE_ROW: i32 = 100;

unsafe fn sqlite() -> Option<&'static Sqlite> {
    use std::sync::OnceLock;
    static LIB: OnceLock<Option<Sqlite>> = OnceLock::new();
    LIB.get_or_init(|| {
        let lib = LoadLibraryW(w16("winsqlite3.dll").as_ptr());
        if lib.is_null() {
            log("Toasts: winsqlite3.dll nicht ladbar");
            return None;
        }
        macro_rules! f {
            ($name:literal, $t:ty) => {
                std::mem::transmute::<unsafe extern "system" fn() -> isize, $t>(GetProcAddress(lib, concat!($name, "\0").as_ptr())?)
            };
        }
        Some(Sqlite {
            open: f!("sqlite3_open_v2", Open),
            prepare: f!("sqlite3_prepare_v2", Prepare),
            bind_int64: f!("sqlite3_bind_int64", BindInt64),
            step: f!("sqlite3_step", Stmt),
            col_int64: f!("sqlite3_column_int64", ColInt64),
            col_blob: f!("sqlite3_column_blob", ColPtr),
            col_bytes: f!("sqlite3_column_bytes", ColInt),
            finalize: f!("sqlite3_finalize", Stmt),
            close: f!("sqlite3_close", Stmt),
            busy_timeout: f!("sqlite3_busy_timeout", BusyTimeout),
        })
    })
    .as_ref()
}

fn db_dir() -> Option<std::path::PathBuf> {
    Some(std::path::PathBuf::from(std::env::var("LOCALAPPDATA").ok()?).join("Microsoft").join("Windows").join("Notifications"))
}

/// Datenbank-Verbindung, nur lesend; schließt sich selbst.
struct Db(&'static Sqlite, *mut c_void);

impl Drop for Db {
    fn drop(&mut self) {
        unsafe { (self.0.close)(self.1) };
    }
}

unsafe fn open_db() -> Option<Db> {
    let sql = sqlite()?;
    let path = db_dir()?.join("wpndatabase.db");
    let mut p = path.to_string_lossy().into_owned().into_bytes();
    p.push(0);
    let mut h = null_mut();
    let rc = (sql.open)(p.as_ptr(), &mut h, SQLITE_OPEN_READONLY, null());
    let db = Db(sql, h);
    if rc != 0 || h.is_null() {
        log(&format!("Toasts: Datenbank nicht lesbar (SQLite-Fehler {rc})"));
        return None;
    }
    (sql.busy_timeout)(h, 500);
    Some(db)
}

const SELECT: &str = "SELECT n.Id, h.PrimaryId, n.Payload, n.ArrivalTime FROM Notification n \
    JOIN NotificationHandler h ON h.RecordId = n.HandlerId WHERE n.Type = 'toast' AND n.Id > ?1";

/// Toasts mit Id > `after`: (höchste Id, Toasts in Eingangsreihenfolge).
/// `newest` > 0: nur die letzten so vielen.
unsafe fn query(db: &Db, after: i64, newest: usize) -> (i64, Vec<Toast>) {
    let sql = db.0;
    let text = if newest > 0 { format!("{SELECT} ORDER BY n.Id DESC LIMIT {newest}\0") } else { format!("{SELECT} ORDER BY n.Id LIMIT 50\0") };
    let mut stmt = null_mut();
    if (sql.prepare)(db.1, text.as_ptr(), -1, &mut stmt, null_mut()) != 0 || stmt.is_null() {
        log("Toasts: Abfrage nicht vorbereitet (Datenbank-Aufbau anders als erwartet?)");
        return (after, Vec::new());
    }
    (sql.bind_int64)(stmt, 1, after);
    let (mut max, mut out) = (after, Vec::new());
    let col = |i: i32| {
        let p = (sql.col_blob)(stmt, i) as *const u8;
        let n = (sql.col_bytes)(stmt, i).max(0) as usize;
        if p.is_null() { String::new() } else { String::from_utf8_lossy(std::slice::from_raw_parts(p, n)).into_owned() }
    };
    while (sql.step)(stmt) == SQLITE_ROW {
        max = max.max((sql.col_int64)(stmt, 0));
        let aumid = col(1);
        if let Some(mut t) = parse(&aumid, &col(2)) {
            t.arrived = (sql.col_int64)(stmt, 3);
            out.push(t);
        }
    }
    (sql.finalize)(stmt);
    if newest > 0 {
        out.reverse();
    }
    (max, out)
}

/// Ändert sich, sobald eine andere Verbindung schreibt (SQLite `data_version`).
unsafe fn data_version(db: &Db) -> i64 {
    let sql = db.0;
    let mut stmt = null_mut();
    if (sql.prepare)(db.1, c"PRAGMA data_version".as_ptr() as _, -1, &mut stmt, null_mut()) != 0 || stmt.is_null() {
        return 0;
    }
    let v = if (sql.step)(stmt) == SQLITE_ROW { (sql.col_int64)(stmt, 0) } else { 0 };
    (sql.finalize)(stmt);
    v
}

unsafe fn max_id(db: &Db) -> i64 {
    let sql = db.0;
    let mut stmt = null_mut();
    if (sql.prepare)(db.1, c"SELECT IFNULL(MAX(Id), 0) FROM Notification".as_ptr() as _, -1, &mut stmt, null_mut()) != 0 || stmt.is_null() {
        return 0;
    }
    let id = if (sql.step)(stmt) == SQLITE_ROW { (sql.col_int64)(stmt, 0) } else { 0 };
    (sql.finalize)(stmt);
    id
}

// ------------------------------------------------------------ Inhalt

fn unescape(s: &str) -> String {
    s.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&amp;", "&")
}

/// Wert eines Attributs im ersten Tag `<tag …>`.
fn attr(xml: &str, tag: &str, name: &str) -> Option<String> {
    let start = xml.find(&format!("<{tag}"))?;
    let head = &xml[start..start + xml[start..].find('>')?];
    for q in ['"', '\''] {
        if let Some(i) = head.find(&format!(" {name}={q}")) {
            let v = &head[i + name.len() + 3..];
            return Some(unescape(&v[..v.find(q)?]));
        }
    }
    None
}

/// Toast-XML → Toast (erste `<text>` = Titel, die weiteren = Text). Rein, testbar.
pub fn parse(aumid: &str, xml: &str) -> Option<Toast> {
    let mut texts = Vec::new();
    let mut rest = xml;
    while let Some(i) = rest.find("<text") {
        rest = &rest[i + 5..];
        let Some(gt) = rest.find('>') else { break };
        if rest[..gt].ends_with('/') || !(rest.starts_with('>') || rest.starts_with(' ')) {
            rest = &rest[gt + 1..];
            continue;
        }
        rest = &rest[gt + 1..];
        let Some(end) = rest.find("</text>") else { break };
        let t = unescape(rest[..end].trim());
        if !t.is_empty() {
            texts.push(t);
        }
        rest = &rest[end..];
    }
    if texts.is_empty() {
        return None;
    }
    let uri = (attr(xml, "toast", "activationType").as_deref() == Some("protocol")).then(|| attr(xml, "toast", "launch")).flatten();
    let title = texts.remove(0);
    let launch = attr(xml, "toast", "launch").unwrap_or_default();
    Some(Toast { aumid: aumid.to_string(), app: String::new(), title, body: texts.join("\n"), uri, launch, ..Default::default() })
}

// ------------------------------------------------------------ Beobachter

/// Im Shell-Modus aufrufen, wenn Explorer weg ist: Fenster anlegen und den
/// Ordner der Datenbank beobachten. Mehrfacher Aufruf schadet nicht. Das
/// Fenster gibt es auch ohne lesbare Datenbank (Sprechblasen, eigene Hinweise).
pub unsafe fn start(inst: HINSTANCE) {
    if HWND_POP.load(Ordering::Relaxed).is_null() {
        create(inst);
    }
    let hwnd = HWND_POP.load(Ordering::Relaxed);
    if hwnd.is_null() || !STOP.load(Ordering::Relaxed).is_null() {
        return;
    }
    let Some(dir) = db_dir() else { return };
    let Some(db) = open_db() else { return };
    let last = max_id(&db);
    drop(db);
    let stop = CreateEventW(null(), 1, 0, null());
    let change = FindFirstChangeNotificationW(w16(&dir.to_string_lossy()).as_ptr(), 0, FILE_NOTIFY_CHANGE_LAST_WRITE | FILE_NOTIFY_CHANGE_SIZE);
    if stop.is_null() || change == INVALID_HANDLE_VALUE {
        log("Toasts: Ordner der Datenbank nicht beobachtbar");
        if !stop.is_null() {
            CloseHandle(stop);
        }
        return;
    }
    STOP.store(stop, Ordering::Relaxed);
    log(&format!("Toasts: Lightbar zeigt Toasts selbst (letzte Id {last})"));
    let (stop, change, hwnd) = (stop as isize, change as isize, hwnd as isize);
    std::thread::spawn(move || unsafe {
        let (stop, change) = (stop as HANDLE, change as HANDLE);
        let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
        let named = |mut v: Vec<Toast>| {
            for t in &mut v {
                t.app = crate::apps::app_name(&t.aumid);
            }
            v
        };
        let deliver = |v: Vec<Toast>| {
            if let Ok(mut inbox) = INBOX.lock() {
                inbox.extend(v);
            }
            PostMessageW(hwnd as HWND, WM_TOAST_NEW, 0, 0);
        };
        // Verlauf für Win+N (ohne Popup: `last` ist schon gesetzt).
        if let Some(db) = open_db() {
            let recent = named(query(&db, 0, HISTORY).1);
            drop(db);
            if let Ok(mut h) = HISTORY_INIT.lock() {
                *h = recent;
            }
            PostMessageW(hwnd as HWND, WM_TOAST_NEW, 1, 0);
        }
        let mut last = last;
        let handles = [stop, change];
        // Der Benachrichtigungsdienst hält die Datenbank offen und schreibt ins
        // WAL: Ordnerbenachrichtigungen kommen dann oft nicht (Test auf dem
        // ARM64-Gerät). Deshalb zusätzlich alle 2 s `PRAGMA data_version` auf
        // einer offen gehaltenen Verbindung – eine Abfrage des gemeinsamen
        // Speichers, kein Lesen der Datei.
        let mut watch_db = open_db();
        let mut version = watch_db.as_ref().map_or(0, |d| data_version(d));
        loop {
            match WaitForMultipleObjects(2, handles.as_ptr(), 0, POLL_MS) {
                WAIT_OBJECT_0 => break,
                w if w == WAIT_OBJECT_0 + 1 => {
                    // Ein Toast schreibt mehrmals: kurz sammeln (endet sofort bei STOP).
                    if WaitForSingleObject(stop, 200) == WAIT_OBJECT_0 {
                        break;
                    }
                    FindNextChangeNotification(change);
                }
                WAIT_TIMEOUT => {
                    if watch_db.is_none() {
                        watch_db = open_db();
                    }
                    let v = watch_db.as_ref().map_or(0, |d| data_version(d));
                    if v == version {
                        continue;
                    }
                    version = v;
                }
                _ => break,
            }
            let Some(db) = open_db() else { continue };
            let (max, new) = query(&db, last, 0);
            drop(db);
            if max != last {
                log(&format!("Toasts: {} neu (Id {last} → {max})", new.len()));
            }
            last = max;
            if !new.is_empty() {
                let mut new = named(new);
                // Zeichnet Windows den Toast selbst (nur mit Store-App-Host
                // möglich), kommt er nur in die Liste. Sein Banner braucht einen
                // Moment, bis es zu sehen ist.
                let mut native = false;
                if crate::apphost::ready() {
                    for _ in 0..6 {
                        native = crate::apphost::windows_shows_toast();
                        if native || WaitForSingleObject(stop, 250) == WAIT_OBJECT_0 {
                            break;
                        }
                    }
                    log(&format!("Toasts: Windows zeigt selbst: {native}"));
                }
                for t in &mut new {
                    t.list_only = native;
                }
                deliver(new);
            }
        }
        FindCloseChangeNotification(change);
        CloseHandle(stop);
    });
}

/// Beim Ende von Lightbar: Beobachter beenden.
pub unsafe fn stop() {
    let h = STOP.swap(null_mut(), Ordering::Relaxed);
    if !h.is_null() {
        SetEvent(h);
    }
}

pub fn running() -> bool {
    !HWND_POP.load(Ordering::Relaxed).is_null()
}

// ------------------------------------------------------------ Anzeige

#[derive(Default)]
struct Ui {
    queue: VecDeque<Toast>,
    shown: Option<Toast>,
    history: VecDeque<Toast>,
    /// Liste (Win+N) statt eines einzelnen Toasts.
    list: bool,
    /// Maus über dem X des Popups.
    close_hot: bool,
    /// WM_MOUSELEAVE ist angefordert.
    tracking: bool,
    dpi: u32,
    fonts: [HFONT; 4],
}

thread_local! {
    static UI: RefCell<Ui> = RefCell::new(Ui::default());
}

unsafe fn create(inst: HINSTANCE) {
    let class = w16("LightbarToast");
    register_class(inst, &class, Some(wndproc), 0);
    let hwnd = CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_TOPMOST, class.as_ptr(), null(), WS_POPUP, 0, 0, 0, 0, null_mut(), null_mut(), inst, null());
    if hwnd.is_null() {
        log("Toasts: Fenster nicht anlegbar");
        return;
    }
    let (round_pref, border): (u32, u32) = (2, BORDER);
    DwmSetWindowAttribute(hwnd, 33, &round_pref as *const _ as _, 4);
    DwmSetWindowAttribute(hwnd, 34, &border as *const _ as _, 4);
    HWND_POP.store(hwnd, Ordering::Relaxed);
}

/// Toast von Lightbar selbst (Sprechblase, eigener Hinweis), von jedem Thread.
/// `false`: noch kein Fenster dafür (Explorer läuft noch).
pub unsafe fn show(mut t: Toast) -> bool {
    let hwnd = HWND_POP.load(Ordering::Relaxed);
    if hwnd.is_null() || !crate::shellmode::active() {
        return false;
    }
    let mut now: FILETIME = std::mem::zeroed();
    windows_sys::Win32::System::SystemInformation::GetSystemTimeAsFileTime(&mut now);
    t.arrived = (now.dwHighDateTime as i64) << 32 | now.dwLowDateTime as i64;
    if let Ok(mut inbox) = INBOX.lock() {
        inbox.push(t);
    }
    PostMessageW(hwnd, WM_TOAST_NEW, 0, 0) != 0
}

/// Eigener Hinweis; `uri` öffnet sich beim Klick.
pub unsafe fn notice(title: &str, body: &str, uri: Option<&str>, urgent: bool) -> bool {
    show(Toast { app: "Lightbar".into(), title: title.into(), body: body.into(), uri: uri.map(str::to_string), urgent, ..Default::default() })
}

/// Die App hat ihre Sprechblase zurückgezogen (UI-Thread): Popup schließen und
/// Wartendes verwerfen; in der Liste bleibt sie.
pub unsafe fn withdraw(source: crate::tray::Source) {
    if let Ok(mut inbox) = INBOX.lock() {
        inbox.retain(|t| t.balloon != Some(source));
    }
    let shown = UI.with(|u| {
        let mut u = u.borrow_mut();
        u.queue.retain(|t| t.balloon != Some(source));
        u.shown.take_if(|t| t.balloon == Some(source)).is_some()
    });
    if shown {
        crate::tray::balloon_event(source, crate::tray::NIN_BALLOONHIDE);
        next(HWND_POP.load(Ordering::Relaxed));
    }
}

/// Das gezeigte Popup ist weg, ohne dass es angeklickt wurde.
unsafe fn dismissed() {
    if let Some(s) = UI.with(|u| u.borrow_mut().shown.take()).and_then(|t| t.balloon) {
        crate::tray::balloon_event(s, crate::tray::NIN_BALLOONTIMEOUT);
    }
}

/// Schriften (App-Name, Titel, Text, Symbole) für diese DPI.
unsafe fn fonts(dpi: u32) -> [HFONT; 4] {
    UI.with(|u| {
        let mut u = u.borrow_mut();
        if u.dpi != dpi || u.fonts[0].is_null() {
            for f in u.fonts {
                if !f.is_null() {
                    DeleteObject(f);
                }
            }
            u.fonts = [make_font(dpi, 11, FW_NORMAL), make_font(dpi, 13, FW_SEMIBOLD), make_font(dpi, 12, FW_NORMAL), icon_font(dpi, 10)];
            u.dpi = dpi;
        }
        u.fonts
    })
}

const ROW_H: i32 = 76;
const WIDTH: i32 = 364;

/// X-Knopf oben rechts im einzelnen Popup (`w` = Fensterbreite in Pixeln).
fn close_rect(dpi: u32, w: i32) -> RECT {
    RECT { left: w - px(dpi, 36), top: px(dpi, 4), right: w - px(dpi, 4), bottom: px(dpi, 32) }
}

/// Läuft im Vordergrund eine Vollbild-App? Dann kein Popup (Toast bleibt in
/// der Liste). Dieselbe Erkennung wie die Leiste (maximierte Fenster zählen nicht).
unsafe fn fullscreen() -> bool {
    crate::bar::is_fullscreen()
}

/// Fenster unten rechts im Arbeitsbereich für `rows` Zeilen platzieren und zeigen.
unsafe fn place(hwnd: HWND, rows: usize, activate: bool) {
    let dpi = GetDpiForWindow(crate::bar::hwnd()).max(96);
    let mut work: RECT = std::mem::zeroed();
    SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut work as *mut RECT as *mut c_void, 0);
    let (w, h) = (px(dpi, WIDTH), px(dpi, ROW_H) * rows.max(1) as i32 + px(dpi, 8));
    let (x, y) = (work.right - w - px(dpi, 12), work.bottom - h - px(dpi, 12));
    let flags = if activate { SWP_SHOWWINDOW } else { SWP_SHOWWINDOW | SWP_NOACTIVATE };
    SetWindowPos(hwnd, HWND_TOPMOST, x, y, w, h, flags);
    if activate {
        SetForegroundWindow(hwnd);
    }
    InvalidateRect(hwnd, null(), 0);
}

/// Nächsten Toast aus der Warteschlange zeigen oder das Popup schließen.
unsafe fn next(hwnd: HWND) {
    let t = UI.with(|u| {
        let mut u = u.borrow_mut();
        if u.list {
            return None;
        }
        u.shown = u.queue.pop_front();
        u.shown.clone()
    });
    if let Some(t) = &t {
        log(&format!("Toasts: Popup für {}", t.app));
        place(hwnd, 1, false);
        SetTimer(hwnd, TIMER_HIDE, if t.urgent { URGENT_MS } else { SHOW_MS }, None);
        if let Some(s) = t.balloon {
            crate::tray::balloon_event(s, crate::tray::NIN_BALLOONSHOW);
        }
    } else if UI.with(|u| !u.borrow().list) {
        KillTimer(hwnd, TIMER_HIDE);
        ShowWindow(hwnd, SW_HIDE);
    }
}

/// Win+N: Liste der letzten Toasts zeigen oder schließen.
pub unsafe fn toggle_list() {
    let hwnd = HWND_POP.load(Ordering::Relaxed);
    if hwnd.is_null() {
        return;
    }
    dismissed();
    let open = UI.with(|u| {
        let mut u = u.borrow_mut();
        u.list = !u.list;
        u.list
    });
    KillTimer(hwnd, TIMER_HIDE);
    if open {
        let rows = UI.with(|u| u.borrow().history.len()).clamp(1, LIST_ROWS);
        place(hwnd, rows, true);
    } else {
        ShowWindow(hwnd, SW_HIDE);
    }
}

/// Toast "öffnen" wie Windows: Protokoll-URI, sonst der Toast-Aktivator der
/// App (COM, `INotificationActivationCallback`, mit den `launch`-Argumenten),
/// sonst die App selbst. Auf eigenem Thread: Der Aktivator kann erst starten.
unsafe fn open(t: &Toast) {
    if let Some(s) = t.balloon {
        crate::tray::balloon_event(s, crate::tray::NIN_BALLOONUSERCLICK);
        return;
    }
    if let Some(u) = t.uri.as_deref().filter(|u| !u.is_empty()) {
        shell_open(u, "", SW_SHOWNORMAL);
        return;
    }
    if t.aumid.is_empty() {
        return;
    }
    // Store-Apps lassen sich ohne Explorer nicht aktivieren: Läuft die App,
    // wenigstens ihr Fenster nach vorn holen (hier, auf dem UI-Thread, der
    // nach dem Klick ins Popup in den Vordergrund darf).
    if t.aumid.contains('!') && crate::shellmode::active() {
        let w = window_of(&t.aumid);
        log(&format!("Toasts: Klick auf Toast einer Store-App – Fenster gefunden: {}", !w.is_null()));
        if !w.is_null() {
            if IsIconic(w) != 0 {
                crate::util::restore_window(w);
            }
            SetForegroundWindow(w);
            return;
        }
    }
    let (aumid, launch) = (t.aumid.clone(), t.launch.clone());
    std::thread::spawn(move || unsafe {
        use windows::core::HSTRING;
        use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_LOCAL_SERVER, COINIT_APARTMENTTHREADED};
        use windows::Win32::UI::Notifications::INotificationActivationCallback;
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let activated = crate::apps::toast_activator(&aumid).is_some_and(|clsid| {
            let r = CoCreateInstance::<_, INotificationActivationCallback>(&clsid, None, CLSCTX_LOCAL_SERVER)
                .and_then(|cb| cb.Activate(&HSTRING::from(aumid.as_str()), &HSTRING::from(launch.as_str()), &[]));
            if let Err(e) = &r {
                log(&format!("Toasts: Aktivator der App fehlgeschlagen (0x{:08X})", e.code().0));
            }
            r.is_ok()
        });
        if !activated {
            crate::apps::launch(&aumid);
        }
    });
}

/// Sichtbares Hauptfenster der App mit dieser AUMID (Fenster-Eigenschaft oder,
/// bei Store-Apps, die AUMID des Prozesses). Null, wenn keins da ist.
unsafe fn window_of(aumid: &str) -> HWND {
    struct Find<'a>(&'a str, HWND);
    unsafe extern "system" fn each(h: HWND, lp: LPARAM) -> BOOL {
        let f = &mut *(lp as *mut Find);
        if IsWindowVisible(h) == 0 || !GetWindow(h, GW_OWNER).is_null() {
            return 1;
        }
        let matches = crate::apps::window_app_id(h).is_some_and(|id| id.eq_ignore_ascii_case(f.0)) || process_aumid(h).is_some_and(|id| id.eq_ignore_ascii_case(f.0));
        if matches {
            f.1 = h;
            return 0;
        }
        1
    }
    let mut f = Find(aumid, null_mut());
    EnumWindows(Some(each), &mut f as *mut Find as LPARAM);
    f.1
}

/// AUMID des Prozesses hinter einem Fenster (nur Store-Apps haben eine).
unsafe fn process_aumid(h: HWND) -> Option<String> {
    use windows_sys::Win32::Storage::Packaging::Appx::GetApplicationUserModelId;
    let mut pid = 0u32;
    GetWindowThreadProcessId(h, &mut pid);
    let proc = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
    if proc.is_null() {
        return None;
    }
    let mut buf = [0u16; 256];
    let mut len = buf.len() as u32;
    let rc = GetApplicationUserModelId(proc, &mut len, buf.as_mut_ptr());
    CloseHandle(proc);
    (rc == 0 && len > 1).then(|| String::from_utf16_lossy(&buf[..len as usize - 1]))
}

/// Eingangszeit für die Anzeige: heute "HH:MM", sonst "TT.MM. HH:MM".
unsafe fn time_label(arrived: i64) -> String {
    use windows_sys::Win32::System::SystemInformation::GetLocalTime;
    use windows_sys::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
    if arrived <= 0 {
        return String::new();
    }
    let ft = FILETIME { dwLowDateTime: arrived as u32, dwHighDateTime: (arrived >> 32) as u32 };
    let (mut utc, mut local, mut now): (SYSTEMTIME, SYSTEMTIME, SYSTEMTIME) = (std::mem::zeroed(), std::mem::zeroed(), std::mem::zeroed());
    if FileTimeToSystemTime(&ft, &mut utc) == 0 || SystemTimeToTzSpecificLocalTime(null(), &utc, &mut local) == 0 {
        return String::new();
    }
    GetLocalTime(&mut now);
    if (local.wYear, local.wMonth, local.wDay) == (now.wYear, now.wMonth, now.wDay) {
        format!("{:02}:{:02}", local.wHour, local.wMinute)
    } else {
        format!("{:02}.{:02}. {:02}:{:02}", local.wDay, local.wMonth, local.wHour, local.wMinute)
    }
}

/// Die Toasts, die gerade gezeichnet werden (Liste: neueste zuerst).
fn visible(u: &Ui) -> Vec<Toast> {
    if u.list {
        u.history.iter().rev().take(LIST_ROWS).cloned().collect()
    } else {
        u.shown.iter().cloned().collect()
    }
}

unsafe fn paint(hwnd: HWND) {
    let dpi = GetDpiForWindow(hwnd).max(96);
    let [small, bold, body, icons] = fonts(dpi);
    let (items, list, close_hot) = UI.with(|u| {
        let u = u.borrow();
        (visible(&u), u.list, u.close_hot)
    });
    paint_buffered(hwnd, |dc, w, h| {
        fill(dc, &RECT { left: 0, top: 0, right: w, bottom: h }, PANEL);
        if items.is_empty() {
            let r = RECT { left: px(dpi, 16), top: px(dpi, 12), right: w - px(dpi, 16), bottom: h };
            text(dc, t!("Keine Benachrichtigungen", "No notifications"), &r, body, SUBTEXT, DT_LEFT | DT_TOP | DT_SINGLELINE);
        }
        let close = close_rect(dpi, w);
        for (i, t) in items.iter().enumerate() {
            let top = px(dpi, 4) + px(dpi, ROW_H) * i as i32;
            let (l, r) = (px(dpi, 16), w - px(dpi, 16));
            let line = |y: i32, hgt: i32| RECT { left: l, top: top + px(dpi, y), right: r, bottom: top + px(dpi, y + hgt) };
            // Im Popup neben dem X enden (Kopfzeile und Titel).
            let head_r = if list { r } else { close.left - px(dpi, 4) };
            let when = time_label(t.arrived);
            let when_w = if when.is_empty() { 0 } else { text_width(dc, &when, small) + px(dpi, 8) };
            text(dc, &t.app, &RECT { right: head_r - when_w, ..line(8, 16) }, small, DIM, DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS);
            text(dc, &when, &RECT { right: head_r, ..line(8, 16) }, small, DIM, DT_RIGHT | DT_SINGLELINE);
            text(dc, &t.title, &RECT { right: head_r, ..line(25, 20) }, bold, TEXT, DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS);
            text(dc, &t.body, &line(45, 30), body, SUBTEXT, DT_LEFT | DT_WORDBREAK | DT_END_ELLIPSIS);
            if i + 1 < items.len() {
                fill(dc, &RECT { left: l, top: top + px(dpi, ROW_H) - 1, right: r, bottom: top + px(dpi, ROW_H) }, BORDER);
            }
        }
        if !list && !items.is_empty() {
            if close_hot {
                round(dc, &close, rgb(196, 43, 28), px(dpi, 4));
            }
            text(dc, "\u{E8BB}", &close, icons, if close_hot { TEXT } else { SUBTEXT }, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
        }
    });
}

/// Liegt der Punkt (Client-Koordinaten) auf dem X des Popups?
unsafe fn on_close(hwnd: HWND, x: i32, y: i32) -> bool {
    let mut c: RECT = std::mem::zeroed();
    GetClientRect(hwnd, &mut c);
    !UI.with(|u| u.borrow().list) && inside(&close_rect(GetDpiForWindow(hwnd).max(96), c.right), x, y)
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_TOAST_NEW if wp == 1 => {
            let recent = HISTORY_INIT.lock().map(|mut v| std::mem::take(&mut *v)).unwrap_or_default();
            UI.with(|u| {
                let mut u = u.borrow_mut();
                let newer: Vec<Toast> = u.history.drain(..).collect();
                u.history = recent.into_iter().chain(newer).collect();
                while u.history.len() > HISTORY {
                    u.history.pop_front();
                }
            });
            0
        }
        WM_TOAST_NEW => {
            let new = INBOX.lock().map(|mut v| std::mem::take(&mut *v)).unwrap_or_default();
            let full = fullscreen();
            if full {
                log("Toasts: Vollbild im Vordergrund – kein Popup");
            }
            let idle = UI.with(|u| {
                let mut u = u.borrow_mut();
                for t in new {
                    let quiet = t.list_only || (full && !t.urgent);
                    u.history.push_back(t.clone());
                    if u.history.len() > HISTORY {
                        u.history.pop_front();
                    }
                    if !quiet && u.queue.len() < QUEUE {
                        u.queue.push_back(t);
                    }
                }
                u.shown.is_none() && !u.list
            });
            if UI.with(|u| u.borrow().list) {
                InvalidateRect(hwnd, null(), 0);
            } else if idle {
                next(hwnd);
            }
            0
        }
        WM_TIMER if wp == TIMER_HIDE => {
            dismissed();
            next(hwnd);
            0
        }
        WM_MOUSEMOVE => {
            let (x, y) = xy(lp);
            let hot = on_close(hwnd, x, y);
            let (start, changed) = UI.with(|u| {
                let mut u = u.borrow_mut();
                (!std::mem::replace(&mut u.tracking, true), std::mem::replace(&mut u.close_hot, hot) != hot)
            });
            if start {
                let mut tme = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
                TrackMouseEvent(&mut tme);
            }
            if changed {
                InvalidateRect(hwnd, null(), 0);
            }
            0
        }
        WM_MOUSELEAVE => {
            UI.with(|u| {
                let mut u = u.borrow_mut();
                (u.tracking, u.close_hot) = (false, false);
            });
            InvalidateRect(hwnd, null(), 0);
            0
        }
        // Ausgeblendet: Das nächste Popup beginnt ohne hervorgehobenes X.
        WM_SHOWWINDOW if wp == 0 => {
            UI.with(|u| {
                let mut u = u.borrow_mut();
                (u.tracking, u.close_hot) = (false, false);
            });
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_LBUTTONUP | WM_RBUTTONUP => {
            let (x, y) = xy(lp);
            // Das X schließt wie ein Rechtsklick, ohne die App zu öffnen.
            let opens = msg == WM_LBUTTONUP && !on_close(hwnd, x, y);
            let dpi = GetDpiForWindow(hwnd).max(96);
            let row = ((y - px(dpi, 4)).max(0) / px(dpi, ROW_H)) as usize;
            let (hit, list) = UI.with(|u| {
                let u = u.borrow();
                (visible(&u).get(row).cloned(), u.list)
            });
            if list {
                toggle_list();
            } else {
                if opens {
                    UI.with(|u| u.borrow_mut().shown = None);
                } else {
                    dismissed();
                }
                next(hwnd);
            }
            if let (true, Some(t)) = (opens, hit) {
                open(&t);
            }
            0
        }
        WM_ACTIVATE if (wp & 0xFFFF) as u32 == WA_INACTIVE => {
            if UI.with(|u| u.borrow().list) {
                toggle_list();
            }
            0
        }
        WM_KEYDOWN if wp as u16 == windows_sys::Win32::UI::Input::KeyboardAndMouse::VK_ESCAPE => {
            if UI.with(|u| u.borrow().list) {
                toggle_list();
            }
            0
        }
        WM_MOUSEACTIVATE if UI.with(|u| !u.borrow().list) => MA_NOACTIVATE as LRESULT,
        WM_PAINT => {
            paint(hwnd);
            0
        }
        WM_ERASEBKGND => 1,
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn close_button_stays_inside_popup() {
        for dpi in [96, 120, 144, 192, 288] {
            let (w, h) = (px(dpi, WIDTH), px(dpi, ROW_H) + px(dpi, 8));
            let c = close_rect(dpi, w);
            assert!(c.left > w / 2 && c.right < w && c.top > 0 && c.bottom < h / 2);
            assert!(inside(&c, (c.left + c.right) / 2, (c.top + c.bottom) / 2));
            // Klick auf den Text öffnet weiterhin.
            assert!(!inside(&c, px(dpi, 16), px(dpi, 35)));
        }
    }

    #[test]
    fn parses_title_body_and_protocol() {
        let xml = r#"<toast activationType="protocol" launch="https://example.com/?a=1&amp;b=2"><visual><binding template="ToastGeneric"><text>Hi &amp; hello</text><text hint-maxLines="2">Line two</text><text/><image src="x"/></binding></visual></toast>"#;
        let t = parse("App.Id", xml).unwrap();
        assert_eq!(t.title, "Hi & hello");
        assert_eq!(t.body, "Line two");
        assert_eq!(t.uri.as_deref(), Some("https://example.com/?a=1&b=2"));
    }

    #[test]
    fn foreground_launch_is_no_uri() {
        let t = parse("A", r#"<toast launch="action=open"><visual><binding><text>T</text></binding></visual></toast>"#).unwrap();
        assert_eq!(t.uri, None);
        assert_eq!(t.body, "");
    }

    #[test]
    fn no_text_is_no_toast() {
        assert_eq!(parse("A", "<toast><visual><binding><image src='x'/></binding></visual></toast>"), None);
        // <textbox> (Eingabefeld) ist kein Text.
        assert_eq!(parse("A", "<toast><actions><input type='text'/></actions><visual><textbox>x</textbox></visual></toast>"), None);
    }
}
