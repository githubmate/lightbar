//! Advanced Paste (wie bei PowerToys): Win+Shift+V zeigt an der Schreibmarke
//! ein kleines Menü, das den Inhalt der Zwischenablage umgewandelt einfügt –
//! als reiner Text, als Markdown (aus HTML), als JSON, als Datei (.txt, .html,
//! .png) oder, wenn die KI eingerichtet ist, mit eigenen KI-Anweisungen aus
//! `%APPDATA%\Lightbar\paste.txt`. Win+Strg+Alt+V fügt sofort als reinen Text ein.
//!
//! Speicher im Leerlauf: nichts. Kein Fenster, kein Thread, kein Takt, keine
//! zwischengespeicherte Zwischenablage. Das Menü ist ein gewöhnliches
//! Popup-Menü der Leiste, das nur existiert, solange es offen ist. Nach der
//! Wahl läuft ein kurzer Takt (30 ms), bis die Zusatztasten losgelassen sind,
//! schickt Strg+V an die App und endet. Die KI-Anfrage läuft auf einem
//! kurzlebigen Thread, der danach endet. Erzeugte Dateien liegen in
//! `%TEMP%\Lightbar Paste` und werden nach einem Tag weggeräumt.

use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, AtomicU64, Ordering};
use std::sync::Mutex;

use serde_json::Value;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::System::DataExchange::*;
use windows_sys::Win32::System::Diagnostics::Debug::MessageBeep;
use windows_sys::Win32::System::Memory::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::menus::Item;
use crate::util::w16;

/// wParam von `bar::WM_BAR_PASTE`.
pub const MENU: usize = 0;
pub const PLAIN: usize = 1;
/// Antwort des KI-Threads ist da (lParam = Nummer der Anfrage).
pub const AI_DONE: usize = 2;

const CF_BITMAP_: u32 = 2;
const CF_DIB_: u32 = 8;
const CF_HDROP_: u32 = 15;

const ID_PLAIN: usize = 1;
const ID_MARKDOWN: usize = 2;
const ID_JSON: usize = 3;
const ID_TXT: usize = 4;
const ID_HTML: usize = 5;
const ID_PNG: usize = 6;
const ID_AI_EDIT: usize = 99;
const ID_AI: usize = 100;

/// Fenster, in das eingefügt wird (zwischen Wahl und Strg+V).
static TARGET: AtomicIsize = AtomicIsize::new(0);
static TICKS: AtomicU32 = AtomicU32::new(0);
static FOCUSED: AtomicBool = AtomicBool::new(false);
const TIMER_ID: usize = 0x4C50; // "LP"

static AI_BUSY: AtomicBool = AtomicBool::new(false);
static AI_GEN: AtomicU64 = AtomicU64::new(0);
/// (Nummer der Anfrage, Zielfenster, Antwort oder Fehler).
type AiResult = (u64, isize, Result<String, String>);
static AI_RESULT: Mutex<Option<AiResult>> = Mutex::new(None);

/// Aus dem Fensterprozess der Leiste (`bar::WM_BAR_PASTE`).
pub unsafe fn handle(wp: usize, lp: isize) {
    match wp {
        MENU => menu(),
        PLAIN => {
            let target = GetForegroundWindow();
            match crate::util::clipboard_text(crate::bar::hwnd()) {
                Some(t) => paste_text(target, &t),
                None => {
                    MessageBeep(MB_OK);
                }
            }
        }
        AI_DONE => ai_done(lp as u64),
        _ => {}
    }
}

/// Was gerade in der Zwischenablage liegt (nur beim Öffnen des Menüs gelesen).
struct Clip {
    text: Option<String>,
    /// (ganzes Dokument, Ausschnitt) aus „HTML Format“.
    html: Option<(String, String)>,
    image: bool,
}

unsafe fn read_clip() -> Clip {
    let text = crate::util::clipboard_text(crate::bar::hwnd()).filter(|t| !t.is_empty());
    let image = IsClipboardFormatAvailable(CF_BITMAP_) != 0 || IsClipboardFormatAvailable(CF_DIB_) != 0;
    let mut html = None;
    let fmt = RegisterClipboardFormatW(w16("HTML Format").as_ptr());
    if fmt != 0 && IsClipboardFormatAvailable(fmt) != 0 && OpenClipboard(crate::bar::hwnd()) != 0 {
        let h = GetClipboardData(fmt);
        if !h.is_null() {
            let p = GlobalLock(h) as *const u8;
            if !p.is_null() {
                let raw = std::slice::from_raw_parts(p, GlobalSize(h));
                let end = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
                html = cf_html(&raw[..end]);
                GlobalUnlock(h);
            }
        }
        CloseClipboard();
    }
    Clip { text, html, image }
}

/// Stelle für das Menü: unter der Schreibmarke der App, sonst am Mauszeiger.
unsafe fn anchor(target: HWND) -> (i32, i32) {
    let mut gi: GUITHREADINFO = std::mem::zeroed();
    gi.cbSize = std::mem::size_of::<GUITHREADINFO>() as u32;
    let tid = GetWindowThreadProcessId(target, null_mut());
    if tid != 0 && GetGUIThreadInfo(tid, &mut gi) != 0 && !gi.hwndCaret.is_null() {
        let r = crate::util::rect_to_screen(gi.hwndCaret, gi.rcCaret);
        if r.bottom > r.top {
            return (r.left, r.bottom + 2);
        }
    }
    let mut pt = POINT { x: 0, y: 0 };
    GetCursorPos(&mut pt);
    (pt.x, pt.y)
}

unsafe fn menu() {
    let target = GetForegroundWindow();
    if target.is_null() || crate::menus::menu_open() {
        return;
    }
    let clip = read_clip();
    let has_text = clip.text.is_some();
    let ai = has_text && crate::ai::enabled();
    let actions = if ai { ai_actions() } else { Vec::new() };
    let item = |ok: bool, id: usize, label: &'static str| if ok { Item::Cmd(id, label) } else { Item::Label(label) };
    let mut items = vec![
        Item::Label(t!("Erweitertes Einfügen", "Advanced Paste")),
        Item::Sep,
        item(has_text, ID_PLAIN, t!("&1  Als reinen Text einfügen", "&1  Paste as plain text")),
        item(clip.html.is_some() || has_text, ID_MARKDOWN, t!("&2  Als Markdown einfügen", "&2  Paste as Markdown")),
        item(has_text, ID_JSON, t!("&3  Als JSON einfügen", "&3  Paste as JSON")),
        Item::Sep,
        item(has_text, ID_TXT, t!("&4  Als .txt-Datei einfügen", "&4  Paste as .txt file")),
        item(clip.html.is_some(), ID_HTML, t!("&5  Als .html-Datei einfügen", "&5  Paste as .html file")),
        item(clip.image, ID_PNG, t!("&6  Als .png-Datei einfügen", "&6  Paste as .png file")),
    ];
    let labels: Vec<String> = actions
        .iter()
        .enumerate()
        .map(|(i, (name, _))| if i < 9 { format!("&{}  {name}", ai_key(i)) } else { name.clone() })
        .collect();
    if ai {
        items.push(Item::Sep);
        for (i, l) in labels.iter().enumerate() {
            items.push(Item::Cmd(ID_AI + i, l));
        }
        items.push(Item::Cmd(ID_AI_EDIT, t!("KI-Aktionen bearbeiten …", "Edit AI actions...")));
    }
    let (x, y) = anchor(target);
    let id = crate::menus::popup_at(crate::bar::hwnd(), &items, x, y);
    let text = clip.text.unwrap_or_default();
    match id {
        0 => {}
        ID_PLAIN => paste_text(target, &text),
        ID_MARKDOWN => match &clip.html {
            Some((_, fragment)) => paste_text(target, &html_to_markdown(fragment)),
            None => paste_text(target, &text),
        },
        ID_JSON => paste_text(target, &to_json(&text)),
        ID_TXT => paste_file(target, "txt", |p| std::fs::write(p, text.as_bytes()).is_ok()),
        ID_HTML => {
            let doc = clip.html.map(|h| h.0).unwrap_or_default();
            paste_file(target, "html", |p| std::fs::write(p, doc.as_bytes()).is_ok())
        }
        ID_PNG => paste_file(target, "png", |p| save_png(p)),
        ID_AI_EDIT => edit_actions(),
        n if n >= ID_AI && n - ID_AI < actions.len() => ai_start(target, actions[n - ID_AI].1.clone(), text),
        _ => {}
    }
}

/// Tastenkürzel der KI-Aktionen im Menü: 7, 8, 9, dann A, B, …
fn ai_key(i: usize) -> char {
    if i < 3 {
        (b'7' + i as u8) as char
    } else {
        (b'A' + (i - 3) as u8) as char
    }
}

/// Text als einziges Format (ohne Formatierung) in die Zwischenablage legen
/// und einfügen.
unsafe fn paste_text(target: HWND, text: &str) {
    crate::util::set_clipboard_text(crate::bar::hwnd(), text);
    paste_into(target);
}

/// Datei im Temp-Ordner anlegen, als Datei in die Zwischenablage legen
/// (wie „Kopieren“ im Dateimanager) und einfügen.
unsafe fn paste_file(target: HWND, ext: &str, write: impl FnOnce(&std::path::Path) -> bool) {
    let dir = std::env::temp_dir().join("Lightbar Paste");
    let _ = std::fs::create_dir_all(&dir);
    clean_old(&dir);
    let mut t: windows_sys::Win32::Foundation::SYSTEMTIME = std::mem::zeroed();
    windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut t);
    let name = format!("Clipboard {:04}-{:02}-{:02} {:02}{:02}{:02}.{ext}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond);
    let path = dir.join(name);
    if !write(&path) {
        crate::util::log(&format!("Advanced Paste: .{ext}-Datei nicht geschrieben"));
        MessageBeep(MB_ICONWARNING);
        return;
    }
    if set_clipboard_file(&path) {
        paste_into(target);
    }
}

/// Dateien von früher (älter als ein Tag) entfernen.
fn clean_old(dir: &std::path::Path) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let day = std::time::Duration::from_secs(24 * 3600);
    for e in rd.flatten() {
        let old = e.metadata().and_then(|m| m.modified()).ok().and_then(|m| m.elapsed().ok()).is_some_and(|age| age > day);
        if old {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

unsafe fn global(bytes: &[u8]) -> HANDLE {
    let mem = GlobalAlloc(GMEM_MOVEABLE, bytes.len());
    if mem.is_null() {
        return null_mut();
    }
    let p = GlobalLock(mem) as *mut u8;
    if p.is_null() {
        GlobalFree(mem);
        return null_mut();
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
    GlobalUnlock(mem);
    mem as HANDLE
}

/// CF_HDROP mit einer Datei plus „Preferred DropEffect“ = Kopieren.
unsafe fn set_clipboard_file(path: &std::path::Path) -> bool {
    let mut bytes: Vec<u8> = Vec::new();
    // DROPFILES: pFiles, pt.x, pt.y, fNC, fWide (je 4 Bytes).
    for v in [20u32, 0, 0, 0, 1] {
        bytes.extend_from_slice(&v.to_le_bytes());
    }
    let mut w: Vec<u16> = path.as_os_str().to_string_lossy().encode_utf16().collect();
    w.extend_from_slice(&[0, 0]);
    for c in w {
        bytes.extend_from_slice(&c.to_le_bytes());
    }
    let drop = global(&bytes);
    let effect = global(&1u32.to_le_bytes());
    if drop.is_null() || effect.is_null() || OpenClipboard(crate::bar::hwnd()) == 0 {
        for h in [drop, effect] {
            if !h.is_null() {
                GlobalFree(h as _);
            }
        }
        return false;
    }
    EmptyClipboard();
    let ok = !SetClipboardData(CF_HDROP_, drop).is_null();
    if !ok {
        GlobalFree(drop as _);
    }
    let fmt = RegisterClipboardFormatW(w16("Preferred DropEffect").as_ptr());
    if fmt == 0 || SetClipboardData(fmt, effect).is_null() {
        GlobalFree(effect as _);
    }
    CloseClipboard();
    ok
}

/// Bild der Zwischenablage als PNG speichern (Windows Imaging Component).
unsafe fn save_png(path: &std::path::Path) -> bool {
    use windows::core::PCWSTR;
    use windows::Win32::Graphics::Gdi::{HBITMAP, HPALETTE};
    use windows::Win32::Graphics::Imaging::*;
    use windows::Win32::System::Com::*;
    let _com = crate::util::ComGuard::sta();
    if OpenClipboard(crate::bar::hwnd()) == 0 {
        return false;
    }
    // Windows wandelt CF_DIB bei Bedarf selbst in CF_BITMAP; das Handle
    // gehört der Zwischenablage und gilt nur, solange sie offen ist.
    let h = GetClipboardData(CF_BITMAP_);
    let result = (|| -> windows::core::Result<()> {
        if h.is_null() {
            return Err(windows::core::Error::from_win32());
        }
        let f: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let bmp = f.CreateBitmapFromHBITMAP(HBITMAP(h as _), HPALETTE::default(), WICBitmapIgnoreAlpha)?;
        let stream = f.CreateStream()?;
        let wp = w16(&path.to_string_lossy());
        stream.InitializeFromFilename(PCWSTR(wp.as_ptr()), windows::Win32::Foundation::GENERIC_WRITE.0)?;
        let enc = f.CreateEncoder(&GUID_ContainerFormatPng, std::ptr::null())?;
        enc.Initialize(&stream, WICBitmapEncoderNoCache)?;
        let mut frame = None;
        enc.CreateNewFrame(&mut frame, std::ptr::null_mut())?;
        let frame = frame.ok_or_else(windows::core::Error::empty)?;
        frame.Initialize(None)?;
        frame.WriteSource(&bmp, std::ptr::null())?;
        frame.Commit()?;
        enc.Commit()?;
        Ok(())
    })();
    CloseClipboard();
    if let Err(e) = &result {
        crate::util::log(&format!("Advanced Paste: PNG nicht gespeichert (0x{:08X})", e.code().0));
    }
    result.is_ok()
}

/// Strg+V an `target`, sobald Win/Strg/Alt/Shift losgelassen sind (höchstens
/// ~3 s warten). Ein kurzer Takt der Leiste, der danach endet.
unsafe fn paste_into(target: HWND) {
    TARGET.store(target as isize, Ordering::Relaxed);
    TICKS.store(0, Ordering::Relaxed);
    FOCUSED.store(false, Ordering::Relaxed);
    SetTimer(crate::bar::hwnd(), TIMER_ID, 30, Some(tick));
}

unsafe extern "system" fn tick(hwnd: HWND, _: u32, id: usize, _: u32) {
    let n = TICKS.fetch_add(1, Ordering::Relaxed);
    let down = |k: VIRTUAL_KEY| GetAsyncKeyState(k as i32) as u16 & 0x8000 != 0;
    let held = [VK_LWIN, VK_RWIN, VK_CONTROL, VK_MENU, VK_SHIFT].into_iter().any(down);
    if held && n < 100 {
        return;
    }
    let target = TARGET.load(Ordering::Relaxed) as HWND;
    if IsWindow(target) == 0 {
        KillTimer(hwnd, id);
        return;
    }
    // Erst die App wieder nach vorne holen (das Menü hatte die Leiste vorn),
    // im nächsten Takt einfügen.
    if !FOCUSED.swap(true, Ordering::Relaxed) {
        if GetForegroundWindow() != target {
            crate::util::force_foreground(target);
        }
        return;
    }
    KillTimer(hwnd, id);
    crate::util::send_keys(&[(VK_CONTROL, false), (b'V' as u16, false), (b'V' as u16, true), (VK_CONTROL, true)]);
}

// ---------------------------------------------------------------- KI

fn actions_path() -> Option<std::path::PathBuf> {
    crate::util::data_dir().map(|d| d.join("paste.txt"))
}

const TEMPLATE: &str = "# Lightbar Advanced Paste: AI actions (needs ai.txt, see README).\n\
# One line per action: Name = instruction for the AI. The clipboard text is sent with it.\n\
# Lines starting with # are ignored. Changes apply the next time you open the menu.\n\n\
Fix spelling and grammar = Fix spelling and grammar. Keep the language, meaning and formatting.\n\
Translate to English = Translate the text to English.\n\
Summarize = Summarize the text in a few short sentences, in the language of the text.\n";

/// „Name = Anweisung“-Zeilen.
fn parse_actions(text: &str) -> Vec<(String, String)> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .filter_map(|l| l.split_once('='))
        .map(|(n, i)| (n.trim().replace('&', "&&"), i.trim().to_string()))
        .filter(|(n, i)| !n.is_empty() && !i.is_empty())
        .take(20)
        .collect()
}

fn ai_actions() -> Vec<(String, String)> {
    let text = actions_path().and_then(|p| std::fs::read_to_string(p).ok()).unwrap_or_else(|| TEMPLATE.to_string());
    parse_actions(&text)
}

unsafe fn edit_actions() {
    let Some(p) = actions_path() else { return };
    if !p.exists() {
        if let Some(d) = p.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        if crate::util::write_atomic(&p, TEMPLATE.as_bytes()).is_err() {
            return;
        }
    }
    crate::util::shell_open("notepad.exe", &format!("\"{}\"", p.display()), SW_SHOWNORMAL);
}

unsafe fn ai_start(target: HWND, instruction: String, text: String) {
    if AI_BUSY.swap(true, Ordering::Relaxed) {
        MessageBeep(MB_ICONWARNING);
        return;
    }
    let gen = AI_GEN.fetch_add(1, Ordering::Relaxed) + 1;
    let target = target as isize;
    let bar = crate::bar::hwnd() as isize;
    // Wartezeiger als einziges Zeichen, dass gearbeitet wird.
    SetCursor(LoadCursorW(null_mut(), IDC_APPSTARTING));
    std::thread::spawn(move || {
        let r = crate::ai::complete(&instruction, &text);
        if let Ok(mut slot) = AI_RESULT.lock() {
            *slot = Some((gen, target, r));
        }
        unsafe { PostMessageW(bar as HWND, crate::bar::WM_BAR_PASTE, AI_DONE, gen as isize) };
    });
}

unsafe fn ai_done(gen: u64) {
    AI_BUSY.store(false, Ordering::Relaxed);
    let Some((g, target, r)) = AI_RESULT.lock().ok().and_then(|mut s| s.take()) else { return };
    if g != gen {
        return;
    }
    match r {
        Ok(text) => paste_text(target as HWND, &text),
        Err(e) => {
            crate::util::log(&format!("Advanced Paste: KI-Anfrage fehlgeschlagen: {e}"));
            MessageBeep(MB_ICONWARNING);
        }
    }
}

// ---------------------------------------------------------------- Umwandlungen (rein, testbar)

/// „HTML Format“ der Zwischenablage → (ganzes Dokument, Ausschnitt). Die
/// Kopfzeilen nennen Byte-Abstände (UTF-8) von StartHTML/EndHTML und
/// StartFragment/EndFragment.
fn cf_html(raw: &[u8]) -> Option<(String, String)> {
    let head = String::from_utf8_lossy(&raw[..raw.len().min(512)]);
    let num = |key: &str| -> Option<usize> {
        let i = head.find(key)? + key.len();
        head[i..].chars().take_while(|c| c.is_ascii_digit()).collect::<String>().parse().ok()
    };
    let slice = |a: Option<usize>, b: Option<usize>| -> Option<String> {
        let (a, b) = (a?, b?.min(raw.len()));
        (a < b).then(|| String::from_utf8_lossy(&raw[a..b]).into_owned())
    };
    let fragment = slice(num("StartFragment:"), num("EndFragment:"))?;
    let doc = slice(num("StartHTML:"), num("EndHTML:")).unwrap_or_else(|| fragment.clone());
    Some((doc, fragment))
}

fn decode_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let end = rest[..rest.len().min(12)].find(';');
        let decoded = end.and_then(|e| {
            let name = &rest[1..e];
            let c = match name {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                "nbsp" => Some(' '),
                _ => match name.strip_prefix('#') {
                    Some(n) => match n.strip_prefix(['x', 'X']) {
                        Some(h) => u32::from_str_radix(h, 16).ok(),
                        None => n.parse().ok(),
                    }
                    .and_then(char::from_u32),
                    None => None,
                },
            }?;
            Some((c, e + 1))
        });
        match decoded {
            Some((c, len)) => {
                out.push(c);
                rest = &rest[len..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

fn attr(tag: &str, name: &str) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    let mut from = 0;
    while let Some(i) = lower[from..].find(name) {
        let at = from + i;
        from = at + name.len();
        let before_ok = at == 0 || lower.as_bytes()[at - 1].is_ascii_whitespace();
        let after = lower[from..].trim_start();
        if !before_ok || !after.starts_with('=') {
            continue;
        }
        let v = tag[tag.len() - after.len() + 1..].trim_start();
        let val = match v.chars().next() {
            Some(q @ ('"' | '\'')) => v[1..].split(q).next().unwrap_or(""),
            _ => v.split(|c: char| c.is_whitespace() || c == '>').next().unwrap_or(""),
        };
        return Some(decode_entities(val));
    }
    None
}

#[derive(Default)]
struct Md {
    out: String,
    /// Je offenes Zitat: Stelle in `out`, an der es beginnt.
    quote: Vec<usize>,
    /// Je Liste: None = Aufzählung, Some(n) = nummeriert (nächste Nummer).
    lists: Vec<Option<u32>>,
    pre: usize,
    links: Vec<Option<String>>,
    /// Tabelle: Zellen der aktuellen Zeile, Zeilen bisher, aktuelle Zelle.
    row: Vec<String>,
    rows: usize,
    cell: Option<String>,
    skip: usize,
}

impl Md {
    fn buf(&mut self) -> &mut String {
        match &mut self.cell {
            Some(c) => c,
            None => &mut self.out,
        }
    }

    fn prefix(&self) -> String {
        "> ".repeat(self.quote.len()) + &"   ".repeat(self.lists.len().saturating_sub(1))
    }

    /// Zeilenende(n) sicherstellen: 1 = neue Zeile, 2 = Leerzeile davor.
    fn breaks(&mut self, n: usize) {
        if self.cell.is_some() {
            if !self.buf().ends_with(' ') && !self.buf().is_empty() {
                self.buf().push(' ');
            }
            return;
        }
        // Gerade erst „- “ oder „1. “ geschrieben (<li><p>…): kein Umbruch.
        let last = self.out.rsplit('\n').next().unwrap_or("").trim_start_matches(['>', ' ']);
        if last == "- " || (last.ends_with(". ") && last.len() > 2 && last[..last.len() - 2].bytes().all(|b| b.is_ascii_digit())) {
            return;
        }
        // Leere Zeilenreste (auch nur ">" eines Zitats) weg, dann neu setzen.
        let tail = &self.out[self.out.trim_end_matches([' ', '\n', '>']).len()..];
        let n = n.max(tail.matches('\n').count().min(2));
        loop {
            let l = self.out.trim_end_matches([' ', '\n']).len();
            self.out.truncate(l);
            if self.out.ends_with("\n>") || self.out == ">" {
                self.out.pop();
                continue;
            }
            break;
        }
        if self.out.is_empty() {
            return;
        }
        // Leerzeilen gehören nur zu Zitaten, deren Inhalt schon begonnen hat.
        let quote = "> ".repeat(self.quote.iter().filter(|&&p| p < self.out.len()).count());
        for i in 0..n {
            if i > 0 {
                self.out.push_str(quote.trim_end());
            }
            self.out.push('\n');
        }
    }

    fn at_line_start(&self) -> bool {
        let p = self.prefix();
        self.out.is_empty() || self.out.ends_with('\n') || (!p.is_empty() && self.out.ends_with(&p))
    }

    fn start_line(&mut self) {
        if self.cell.is_none() && (self.out.is_empty() || self.out.ends_with('\n')) {
            let p = self.prefix();
            self.out.push_str(&p);
        }
    }

    fn text(&mut self, raw: &str) {
        if self.skip > 0 {
            return;
        }
        let s = decode_entities(raw);
        if self.pre > 0 {
            for (i, line) in s.split('\n').enumerate() {
                if i > 0 {
                    self.out.push('\n');
                }
                self.start_line();
                self.out.push_str(line.trim_end_matches('\r'));
            }
            return;
        }
        let mut collapsed = String::with_capacity(s.len());
        for c in s.chars() {
            if c.is_whitespace() {
                if !collapsed.ends_with(' ') {
                    collapsed.push(' ');
                }
            } else {
                collapsed.push(c);
            }
        }
        if collapsed.trim().is_empty() && (self.at_line_start() || self.buf().ends_with(' ') || self.buf().is_empty()) {
            return;
        }
        let mut t = collapsed.as_str();
        if self.at_line_start() || self.buf().ends_with(' ') || self.buf().is_empty() {
            t = t.trim_start();
        }
        self.start_line();
        self.buf().push_str(t);
    }

    fn inline(&mut self, s: &str) {
        if self.skip == 0 {
            self.start_line();
            self.buf().push_str(s);
        }
    }

    fn tag(&mut self, inner: &str) {
        let close = inner.starts_with('/');
        let body = inner.trim_start_matches('/');
        let name: String = body.chars().take_while(|c| c.is_ascii_alphanumeric()).collect::<String>().to_ascii_lowercase();
        match name.as_str() {
            "script" | "style" | "head" | "title" => {
                if close {
                    self.skip = self.skip.saturating_sub(1);
                } else if !body.trim_end().ends_with('/') {
                    self.skip += 1;
                }
            }
            _ if self.skip > 0 => {}
            "p" | "div" | "section" | "article" | "header" | "footer" | "main" | "figure" | "dl" | "dt" | "dd" => self.breaks(if self.lists.is_empty() { 2 } else { 1 }),
            "br" => {
                if self.cell.is_some() {
                    self.buf().push(' ');
                } else {
                    self.out.push_str("  \n");
                }
            }
            "hr" if !close => {
                self.breaks(2);
                self.inline("---");
                self.breaks(2);
            }
            h if h.len() == 2 && h.starts_with('h') && h.as_bytes()[1].is_ascii_digit() => {
                self.breaks(2);
                if !close {
                    let n = (h.as_bytes()[1] - b'0').clamp(1, 6) as usize;
                    self.inline(&("#".repeat(n) + " "));
                }
            }
            "ul" | "ol" => {
                if close {
                    self.lists.pop();
                    self.breaks(if self.lists.is_empty() { 2 } else { 1 });
                } else {
                    self.breaks(if self.lists.is_empty() { 2 } else { 1 });
                    let start = attr(body, "start").and_then(|s| s.parse().ok()).unwrap_or(1);
                    self.lists.push((name == "ol").then_some(start));
                }
            }
            "li" if !close => {
                self.breaks(1);
                let marker = match self.lists.last_mut() {
                    Some(Some(n)) => {
                        *n += 1;
                        format!("{}. ", *n - 1)
                    }
                    _ => "- ".to_string(),
                };
                self.inline(&marker);
            }
            "blockquote" => {
                if close {
                    self.quote.pop();
                    self.breaks(2);
                } else {
                    self.breaks(2);
                    self.quote.push(self.out.len());
                }
            }
            "pre" => {
                if close {
                    self.pre = self.pre.saturating_sub(1);
                    if !self.out.ends_with('\n') {
                        self.out.push('\n');
                    }
                    self.inline("```");
                    self.breaks(2);
                } else {
                    self.breaks(2);
                    self.inline("```");
                    self.out.push('\n');
                    self.pre += 1;
                }
            }
            "code" if self.pre == 0 => self.inline("`"),
            "b" | "strong" => self.inline("**"),
            "i" | "em" => self.inline("*"),
            "s" | "del" | "strike" => self.inline("~~"),
            "a" => {
                if close {
                    if let Some(href) = self.links.pop().flatten() {
                        self.inline(&format!("]({href})"));
                    }
                } else {
                    let href = attr(body, "href").filter(|h| !h.is_empty() && !h.starts_with('#') && !h.to_ascii_lowercase().starts_with("javascript:"));
                    if href.is_some() {
                        self.inline("[");
                    }
                    self.links.push(href);
                }
            }
            "img" if !close => {
                if let Some(src) = attr(body, "src").filter(|s| !s.starts_with("data:")) {
                    let alt = attr(body, "alt").unwrap_or_default();
                    self.inline(&format!("![{alt}]({src})"));
                }
            }
            "table" => {
                self.breaks(2);
                self.rows = 0;
            }
            "tr" => {
                if close {
                    self.end_row();
                } else {
                    self.row.clear();
                }
            }
            "td" | "th" => {
                if close {
                    self.end_cell();
                } else {
                    self.end_cell();
                    self.cell = Some(String::new());
                }
            }
            _ => {}
        }
    }

    fn end_cell(&mut self) {
        if let Some(c) = self.cell.take() {
            self.row.push(c.trim().replace('|', "\\|"));
        }
    }

    fn end_row(&mut self) {
        self.end_cell();
        if self.row.is_empty() {
            return;
        }
        self.breaks(1);
        self.start_line();
        let line = format!("| {} |\n", self.row.join(" | "));
        self.out.push_str(&line);
        if self.rows == 0 {
            let sep = format!("|{}\n", " --- |".repeat(self.row.len()));
            self.start_line();
            self.out.push_str(&sep);
        }
        self.rows += 1;
        self.row.clear();
    }
}

/// HTML (Ausschnitt aus der Zwischenablage) → Markdown.
pub fn html_to_markdown(html: &str) -> String {
    let mut md = Md::default();
    let mut rest = html;
    while !rest.is_empty() {
        if let Some(r) = rest.strip_prefix("<!--") {
            rest = r.split_once("-->").map_or("", |(_, after)| after);
            continue;
        }
        match rest.find('<') {
            Some(0) => {
                let end = rest.find('>').unwrap_or(rest.len());
                let inner = &rest[1..end];
                if inner.starts_with(|c: char| c.is_ascii_alphabetic() || c == '/') {
                    md.tag(inner);
                } else if !inner.starts_with('!') && !inner.starts_with('?') {
                    md.text(&rest[..(end + 1).min(rest.len())]);
                }
                rest = &rest[(end + 1).min(rest.len())..];
            }
            Some(i) => {
                md.text(&rest[..i]);
                rest = &rest[i..];
            }
            None => {
                md.text(rest);
                rest = "";
            }
        }
    }
    md.end_row();
    let mut out: Vec<&str> = md.out.lines().map(|l| if l.trim().is_empty() { "" } else { l }).collect();
    while out.last().is_some_and(|l| l.is_empty()) {
        out.pop();
    }
    out.join("\n").trim_start_matches('\n').to_string()
}

/// Eine CSV/TSV-Zeile in Felder (Anführungszeichen wie in Excel).
fn split_row(line: &str, delim: char) -> Vec<String> {
    let mut fields = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => {
                cur.push('"');
                chars.next();
            }
            '"' if quoted => quoted = false,
            '"' if cur.trim().is_empty() => {
                cur.clear();
                quoted = true;
            }
            c if c == delim && !quoted => fields.push(std::mem::take(&mut cur).trim().to_string()),
            c => cur.push(c),
        }
    }
    fields.push(cur.trim().to_string());
    fields
}

/// JSON-Wert mit fester Reihenfolge der Schlüssel (serde_json sortiert sie).
enum J {
    Str(String),
    Arr(Vec<J>),
    Obj(Vec<(String, J)>),
}

fn quote(s: &str) -> String {
    Value::String(s.to_string()).to_string()
}

fn write_j(j: &J, depth: usize, out: &mut String) {
    let pad = |d: usize| "  ".repeat(d);
    match j {
        J::Str(s) => out.push_str(&quote(s)),
        J::Arr(v) if v.is_empty() => out.push_str("[]"),
        J::Obj(v) if v.is_empty() => out.push_str("{}"),
        J::Arr(v) => {
            out.push_str("[\n");
            for (i, x) in v.iter().enumerate() {
                out.push_str(&pad(depth + 1));
                write_j(x, depth + 1, out);
                out.push_str(if i + 1 < v.len() { ",\n" } else { "\n" });
            }
            out.push_str(&pad(depth));
            out.push(']');
        }
        J::Obj(v) => {
            out.push_str("{\n");
            for (i, (k, x)) in v.iter().enumerate() {
                out.push_str(&pad(depth + 1));
                out.push_str(&quote(k));
                out.push_str(": ");
                write_j(x, depth + 1, out);
                out.push_str(if i + 1 < v.len() { ",\n" } else { "\n" });
            }
            out.push_str(&pad(depth));
            out.push('}');
        }
    }
}

fn pretty(j: &J) -> String {
    let mut s = String::new();
    write_j(j, 0, &mut s);
    s
}

/// Gültiges JSON neu einrücken (2 Leerzeichen), Reihenfolge und Zahlen
/// bleiben genau wie im Text.
fn reindent(json: &str) -> String {
    let mut out = String::with_capacity(json.len() * 2);
    let mut depth = 0usize;
    let mut chars = json.chars().peekable();
    let (mut in_str, mut esc) = (false, false);
    let newline = |out: &mut String, d: usize| {
        out.push('\n');
        out.push_str(&"  ".repeat(d));
    };
    while let Some(c) = chars.next() {
        if in_str {
            out.push(c);
            match (esc, c) {
                (true, _) => esc = false,
                (false, '\\') => esc = true,
                (false, '"') => in_str = false,
                _ => {}
            }
            continue;
        }
        match c {
            '"' => {
                in_str = true;
                out.push(c);
            }
            c if c.is_whitespace() => {}
            '{' | '[' => {
                while chars.peek().is_some_and(|c| c.is_whitespace()) {
                    chars.next();
                }
                let close = if c == '{' { '}' } else { ']' };
                if chars.peek() == Some(&close) {
                    chars.next();
                    out.push(c);
                    out.push(close);
                } else {
                    out.push(c);
                    depth += 1;
                    newline(&mut out, depth);
                }
            }
            '}' | ']' => {
                depth = depth.saturating_sub(1);
                newline(&mut out, depth);
                out.push(c);
            }
            ',' => {
                out.push(',');
                newline(&mut out, depth);
            }
            ':' => out.push_str(": "),
            c => out.push(c),
        }
    }
    out
}

/// Tabelle (Tab, Semikolon oder Komma; erste Zeile = Spaltennamen) → Liste
/// von Objekten. Nur, wenn alle Zeilen gleich viele Felder (≥ 2) haben.
fn table_json(lines: &[&str]) -> Option<J> {
    if lines.len() < 2 {
        return None;
    }
    for delim in ['\t', ';', ','] {
        let rows: Vec<Vec<String>> = lines.iter().map(|l| split_row(l, delim)).collect();
        let n = rows[0].len();
        if n < 2 || rows.iter().any(|r| r.len() != n) {
            continue;
        }
        let header = &rows[0];
        let list = rows[1..].iter().map(|r| J::Obj(header.iter().cloned().zip(r.iter().map(|v| J::Str(v.clone()))).collect())).collect();
        return Some(J::Arr(list));
    }
    None
}

/// Text → JSON: gültiges JSON wird schön eingerückt, Tabellen werden zu
/// Objektlisten, „Schlüssel: Wert“-Zeilen zu einem Objekt, sonst eine Liste
/// der Zeilen (eine einzelne Zeile als Zeichenkette).
pub fn to_json(text: &str) -> String {
    let t = text.trim();
    if serde_json::from_str::<Value>(t).is_ok() {
        return reindent(t);
    }
    let lines: Vec<&str> = t.lines().map(str::trim_end).filter(|l| !l.trim().is_empty()).collect();
    if let Some(v) = table_json(&lines) {
        return pretty(&v);
    }
    let pairs: Option<Vec<(String, J)>> = (lines.len() >= 2)
        .then(|| {
            lines
                .iter()
                .map(|l| {
                    let (k, v) = l.split_once(": ").or_else(|| l.split_once('=')).or_else(|| l.split_once(':'))?;
                    let k = k.trim();
                    (!k.is_empty() && k.len() <= 40).then(|| (k.to_string(), J::Str(v.trim().to_string())))
                })
                .collect()
        })
        .flatten();
    if let Some(m) = pairs {
        return pretty(&J::Obj(m));
    }
    match lines.as_slice() {
        [one] => quote(one.trim()),
        _ => pretty(&J::Arr(lines.iter().map(|l| J::Str(l.trim().to_string())).collect())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cf_html_offsets() {
        let frag = "<b>Hi</b>";
        let pre = "<html><body><!--StartFragment-->";
        let post = "<!--EndFragment--></body></html>";
        let header_len = "Version:0.9\r\nStartHTML:0000000000\r\nEndHTML:0000000000\r\nStartFragment:0000000000\r\nEndFragment:0000000000\r\n".len();
        let sf = header_len + pre.len();
        let ef = sf + frag.len();
        let eh = ef + post.len();
        let raw = format!("Version:0.9\r\nStartHTML:{header_len:010}\r\nEndHTML:{eh:010}\r\nStartFragment:{sf:010}\r\nEndFragment:{ef:010}\r\n{pre}{frag}{post}");
        let (doc, f) = cf_html(raw.as_bytes()).unwrap();
        assert_eq!(f, frag);
        assert!(doc.starts_with("<html>") && doc.ends_with("</html>"));
        assert_eq!(cf_html(b"no header"), None);
    }

    #[test]
    fn markdown_basics() {
        let md = html_to_markdown("<h1>Title</h1><p>Some <b>bold</b> and <i>it</i> &amp; <a href=\"https://x.y/\">link</a>.</p><p>Next<br>line</p>");
        assert_eq!(md, "# Title\n\nSome **bold** and *it* & [link](https://x.y/).\n\nNext  \nline");
    }

    #[test]
    fn markdown_lists_and_code() {
        let md =
            html_to_markdown("<ul><li>One</li><li>Two<ul><li>Sub</li></ul></li></ul><ol start=\"3\"><li>C</li><li>D</li></ol><pre><code>let x = 1;\n  y</code></pre><p>use <code>cargo</code></p>");
        assert_eq!(md, "- One\n- Two\n   - Sub\n\n3. C\n4. D\n\n```\nlet x = 1;\n  y\n```\n\nuse `cargo`");
    }

    #[test]
    fn markdown_table_quote_and_noise() {
        assert_eq!(html_to_markdown("<blockquote><p>a</p><p>b</p></blockquote>"), "> a\n>\n> b");
        assert_eq!(
            html_to_markdown("<ol><li><p>A <a href=\"u\">b</a></p></li>\n<li><p>C</p></li></ol><p>After</p>"),
            "1. A [b](u)\n2. C\n\nAfter"
        );
        let md = html_to_markdown(
            "<style>p{}</style><!--StartFragment--><table><tr><th>A</th><th>B</th></tr><tr><td>1</td><td>x|y</td></tr></table><blockquote><p>Quoted</p></blockquote><img src=\"a.png\" alt=\"pic\">",
        );
        assert_eq!(md, "| A | B |\n| --- | --- |\n| 1 | x\\|y |\n\n> Quoted\n\n![pic](a.png)");
    }

    #[test]
    fn entities() {
        assert_eq!(decode_entities("a &lt;b&gt; &#65;&#x42; &unknown; & c"), "a <b> AB &unknown; & c");
    }

    #[test]
    fn json_conversions() {
        assert_eq!(to_json("{\"a\":1}"), "{\n  \"a\": 1\n}");
        assert_eq!(
            to_json("{\"z\":[1, 2.50,{}], \"a\":\"x,{y}\\\"\"}"),
            "{\n  \"z\": [\n    1,\n    2.50,\n    {}\n  ],\n  \"a\": \"x,{y}\\\"\"\n}"
        );
        assert_eq!(
            to_json("name,age\nAna,31\n\"Lee, B\",40"),
            "[\n  {\n    \"name\": \"Ana\",\n    \"age\": \"31\"\n  },\n  {\n    \"name\": \"Lee, B\",\n    \"age\": \"40\"\n  }\n]"
        );
        assert_eq!(to_json("a\tb\n1\t2"), "[\n  {\n    \"a\": \"1\",\n    \"b\": \"2\"\n  }\n]");
        assert_eq!(to_json("host: example.org\nport: 8080"), "{\n  \"host\": \"example.org\",\n  \"port\": \"8080\"\n}");
        assert_eq!(to_json("apples\npears"), "[\n  \"apples\",\n  \"pears\"\n]");
        assert_eq!(to_json("hello \"world\""), "\"hello \\\"world\\\"\"");
    }

    #[test]
    fn ai_action_file() {
        let a = parse_actions("# c\nFix = Fix it\nbad line\nR&D = x = y\n = empty\n");
        assert_eq!(a, vec![("Fix".into(), "Fix it".into()), ("R&&D".into(), "x = y".into())]);
        assert_eq!(parse_actions(TEMPLATE).len(), 3);
        assert_eq!((ai_key(0), ai_key(2), ai_key(3)), ('7', '9', 'A'));
    }
}
