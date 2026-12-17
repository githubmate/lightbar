//! Eigene virtuelle Desktops für den Shell-Modus. Windows' Desktops gehören
//! zu Explorer (twinui); ohne ihn verwaltet Lightbar sie selbst: Fenster der
//! anderen Desktops werden versteckt (SW_HIDE) und beim Wechsel wieder gezeigt.
//!
//! Sicherheit: Jedes versteckte Fenster steht zusätzlich in
//! `%APPDATA%\Lightbar\vdesk-hidden.txt`. Beim Beenden, beim nächsten Start
//! nach einem Absturz und wenn der Wächter aufgibt, werden alle dort
//! genannten Fenster wieder gezeigt – kein Fenster bleibt unsichtbar zurück.
//! Gespeichert werden nur Fenster-Handles und Prozess-IDs, keine Titel.

use std::sync::Mutex;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

/// Höchstzahl der Desktops (wie eine vernünftige Obergrenze; hält alles klein).
pub const MAX: usize = 9;

#[derive(Clone, Copy, Debug, PartialEq)]
struct Entry {
    hwnd: isize,
    pid: u32,
    desk: usize,
}

struct State {
    current: usize,
    count: usize,
    /// Versteckte Fenster der anderen Desktops, je Desktop oberstes zuerst.
    hidden: Vec<Entry>,
}

static STATE: Mutex<State> = Mutex::new(State { current: 0, count: 1, hidden: Vec::new() });

fn file() -> Option<std::path::PathBuf> {
    crate::util::data_dir().map(|d| d.join("vdesk-hidden.txt"))
}

fn save(hidden: &[Entry]) {
    let Some(f) = file() else { return };
    if hidden.is_empty() {
        let _ = std::fs::remove_file(&f);
        return;
    }
    let text: String = hidden.iter().map(|e| format!("{} {}\n", e.hwnd, e.pid)).collect();
    if let Err(e) = crate::util::write_atomic(&f, text.as_bytes()) {
        crate::util::log(&format!("Desktops: Liste versteckter Fenster nicht gespeichert: {e}"));
    }
}

fn parse(text: &str) -> Vec<(isize, u32)> {
    text.lines()
        .filter_map(|l| {
            let mut it = l.split_whitespace();
            Some((it.next()?.parse().ok()?, it.next()?.parse().ok()?))
        })
        .collect()
}

/// Gehört das Handle noch zum selben Prozess? (Handles werden wiederverwendet.)
unsafe fn same_window(hwnd: isize, pid: u32) -> bool {
    let h = hwnd as HWND;
    if IsWindow(h) == 0 {
        return false;
    }
    let mut p = 0u32;
    GetWindowThreadProcessId(h, &mut p);
    p == pid
}

unsafe fn pid_of(h: HWND) -> u32 {
    let mut p = 0u32;
    GetWindowThreadProcessId(h, &mut p);
    p
}

/// Alle je von uns versteckten Fenster wieder zeigen (laut Datei) und den
/// Zustand zurücksetzen. Beim Start, beim Beenden und vom Wächter.
pub fn recover() {
    if let Ok(mut s) = STATE.lock() {
        s.hidden.clear();
        s.current = 0;
        s.count = 1;
    }
    let Some(f) = file() else { return };
    let Ok(text) = std::fs::read_to_string(&f) else { return };
    let mut shown = 0;
    for (h, pid) in parse(&text) {
        unsafe {
            if same_window(h, pid) && IsWindowVisible(h as HWND) == 0 {
                ShowWindowAsync(h as HWND, SW_SHOWNA);
                shown += 1;
            }
        }
    }
    let _ = std::fs::remove_file(&f);
    crate::util::log(&format!("Desktops: {shown} versteckte Fenster wieder gezeigt"));
}

pub fn current() -> usize {
    STATE.lock().map(|s| s.current).unwrap_or(0)
}

pub fn count() -> usize {
    STATE.lock().map(|s| s.count).unwrap_or(1)
}

/// Fenster des aktuellen Desktops (wie die Taskleiste sie zeigt), oberstes zuerst.
pub unsafe fn visible_windows() -> Vec<HWND> {
    unsafe extern "system" fn each(h: HWND, lp: LPARAM) -> BOOL {
        if crate::bar::is_task_window(h) && pid_of(h) != windows_sys::Win32::System::Threading::GetCurrentProcessId() {
            (*(lp as *mut Vec<HWND>)).push(h);
        }
        1
    }
    let mut v = Vec::new();
    EnumWindows(Some(each), &mut v as *mut Vec<HWND> as LPARAM);
    v
}

/// Zu Desktop `to` wechseln.
pub unsafe fn switch_to(to: usize) {
    let Ok(mut s) = STATE.lock() else { return };
    if to >= s.count || to == s.current {
        return;
    }
    // Inzwischen geschlossene oder von der App selbst wieder gezeigte Fenster
    // vergessen (gezeigte gehören jetzt zum aktuellen Desktop).
    s.hidden.retain(|e| same_window(e.hwnd, e.pid) && IsWindowVisible(e.hwnd as HWND) == 0);
    let from = s.current;
    let leaving = visible_windows();
    for &h in &leaving {
        ShowWindowAsync(h, SW_HIDE);
        s.hidden.push(Entry { hwnd: h as isize, pid: pid_of(h), desk: from });
    }
    let arriving: Vec<Entry> = s.hidden.iter().copied().filter(|e| e.desk == to).collect();
    s.hidden.retain(|e| e.desk != to);
    s.current = to;
    save(&s.hidden);
    let n = s.count;
    drop(s);
    show_entries(&arriving);
    crate::util::log(&format!("Desktops: {} → {} von {n} ({} Fenster versteckt, {} gezeigt)", from + 1, to + 1, leaving.len(), arriving.len()));
    crate::taskview::osd(to, n);
}

/// Fenster zeigen (hinterstes zuerst, damit die Reihenfolge bleibt) und das
/// oberste nicht minimierte aktivieren.
unsafe fn show_entries(entries: &[Entry]) {
    for e in entries.iter().rev() {
        ShowWindowAsync(e.hwnd as HWND, SW_SHOWNA);
    }
    // Bei offener Aufgabenansicht bleibt diese vorne (sonst schlösse sie sich).
    if crate::taskview::visible() {
        return;
    }
    if let Some(e) = entries.iter().find(|e| IsIconic(e.hwnd as HWND) == 0) {
        crate::util::force_foreground(e.hwnd as HWND);
    }
}

/// Einen Desktop weiter (+1) oder zurück (-1).
pub unsafe fn step(delta: isize) {
    let (cur, n) = (current() as isize, count() as isize);
    let to = cur + delta;
    if (0..n).contains(&to) {
        switch_to(to as usize);
    }
}

/// Win+Strg+D: neuen Desktop anlegen und hinwechseln.
pub unsafe fn create() {
    let to = {
        let Ok(mut s) = STATE.lock() else { return };
        if s.count >= MAX {
            return;
        }
        s.count += 1;
        s.count - 1
    };
    switch_to(to);
}

/// Neue Desktop-Nummern nach dem Schließen von `closed` (rein, testbar): Dessen
/// Fenster kommen zum linken Nachbarn (beim ersten zum rechten).
fn renumber(desk: usize, closed: usize) -> usize {
    if desk > closed {
        desk - 1
    } else {
        desk
    }
}

/// Win+Strg+F4: aktuellen Desktop schließen. Seine Fenster bleiben sichtbar
/// und gehören dann zum Nachbarn, dessen Fenster dazukommen.
pub unsafe fn close_current() {
    let Ok(mut s) = STATE.lock() else { return };
    if s.count <= 1 {
        return;
    }
    let closed = s.current;
    let neighbour = if closed > 0 { closed - 1 } else { 1 };
    let arriving: Vec<Entry> = s.hidden.iter().copied().filter(|e| e.desk == neighbour).collect();
    s.hidden.retain(|e| e.desk != neighbour);
    for e in &mut s.hidden {
        e.desk = renumber(e.desk, closed);
    }
    s.count -= 1;
    s.current = renumber(neighbour, closed);
    save(&s.hidden);
    let (cur, n) = (s.current, s.count);
    drop(s);
    show_entries(&arriving);
    crate::util::log(&format!("Desktops: {} geschlossen, jetzt {} von {n}", closed + 1, cur + 1));
    crate::taskview::osd(cur, n);
}

/// Fenster auf Desktop `to` verschieben (aus der Aufgabenansicht).
pub unsafe fn move_window(h: HWND, to: usize) {
    let Ok(mut s) = STATE.lock() else { return };
    if to >= s.count || to == s.current || IsWindow(h) == 0 {
        return;
    }
    ShowWindowAsync(h, SW_HIDE);
    s.hidden.insert(0, Entry { hwnd: h as isize, pid: pid_of(h), desk: to });
    save(&s.hidden);
}

/// Win+Strg+Umschalt+←/→: aktives Fenster auf den Nachbar-Desktop
/// verschieben und mitgehen. Am letzten Desktop entsteht nach rechts ein neuer.
pub unsafe fn move_active(delta: isize) {
    let h = GetForegroundWindow();
    if h.is_null() || !crate::bar::is_task_window(h) || pid_of(h) == windows_sys::Win32::System::Threading::GetCurrentProcessId() {
        return;
    }
    let (cur, n) = (current() as isize, count() as isize);
    let to = cur + delta;
    if to < 0 || to >= MAX as isize {
        return;
    }
    if to >= n {
        if let Ok(mut s) = STATE.lock() {
            s.count += 1;
        }
    }
    move_window(h, to as usize);
    switch_to(to as usize);
}

/// Alle Fenster aller Desktops mit ihrem Desktop (aktueller zuerst).
pub unsafe fn all_windows() -> Vec<(HWND, usize)> {
    let cur = current();
    let mut v: Vec<(HWND, usize)> = visible_windows().into_iter().map(|h| (h, cur)).collect();
    if let Ok(s) = STATE.lock() {
        v.extend(s.hidden.iter().filter(|e| same_window(e.hwnd, e.pid)).map(|e| (e.hwnd as HWND, e.desk)));
    }
    v
}

/// Mindestens `n` Desktops (für Arbeitsbereich-Rezepte), ohne zu wechseln.
pub fn ensure_count(n: usize) {
    if let Ok(mut s) = STATE.lock() {
        s.count = s.count.max(n.min(MAX));
    }
}

/// Fenster auf Desktop `desk` legen – egal, ob es sichtbar ist oder schon
/// auf einem anderen versteckt.
pub unsafe fn assign(h: HWND, desk: usize) {
    let Ok(mut s) = STATE.lock() else { return };
    if desk >= s.count || IsWindow(h) == 0 {
        return;
    }
    let cur = s.current;
    if let Some(i) = s.hidden.iter().position(|e| e.hwnd == h as isize) {
        if desk == cur {
            s.hidden.remove(i);
            ShowWindowAsync(h, SW_SHOWNA);
        } else {
            s.hidden[i].desk = desk;
        }
    } else if desk != cur {
        ShowWindowAsync(h, SW_HIDE);
        s.hidden.insert(0, Entry { hwnd: h as isize, pid: pid_of(h), desk });
    } else {
        return;
    }
    save(&s.hidden);
}

/// Anzahl Fenster je Desktop (für die Aufgabenansicht).
pub unsafe fn windows_per_desktop() -> Vec<usize> {
    let Ok(s) = STATE.lock() else { return vec![] };
    let mut v = vec![0; s.count];
    for e in &s.hidden {
        if let Some(c) = v.get_mut(e.desk) {
            *c += 1;
        }
    }
    drop(s);
    let cur = current();
    if let Some(c) = v.get_mut(cur) {
        *c = visible_windows().len();
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_saved_list_and_skips_garbage() {
        assert_eq!(parse("123 45\nkaputt\n-7 9\n\n"), vec![(123, 45), (-7, 9)]);
    }

    #[test]
    fn closing_shifts_later_desktops_down() {
        assert_eq!(renumber(0, 1), 0);
        assert_eq!(renumber(2, 1), 1);
        assert_eq!(renumber(3, 0), 2);
        // Erster Desktop geschlossen: der rechte Nachbar (1) wird zu 0.
        assert_eq!(renumber(1, 0), 0);
    }
}
