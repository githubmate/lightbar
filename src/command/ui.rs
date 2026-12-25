//! Window of the Command Center: drawing, keyboard, mouse, carrying out.
//!
//! The window exists only while the palette is open. Icons are loaded one by
//! one after the rows are on screen, so typing never waits for them.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicPtr, Ordering};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use super::{Action, Category, Command, Data, Groups, Query, WindowInfo};
use crate::start::{Role, UiNode};
use crate::util::*;

// Logical sizes (96 DPI).
const W: i32 = 640;
const H: i32 = 480;
const FIELD_H: i32 = 56;
const FOOT_H: i32 = 32;
const HEAD_H: i32 = 28;
const ROW_H: i32 = 40;
const PAD: i32 = 8;

const TIMER_FILES: usize = 1;
/// Pause in typing before the search index is asked (as in the Start menu).
const FILES_MS: u32 = 160;
/// Read the app catalog after the window is on screen.
const WM_LOAD: u32 = WM_APP + 1;
/// Load the next missing icon.
const WM_ICON: u32 = WM_APP + 2;
/// Close after losing the focus.
const WM_DONE: u32 = WM_APP + 3;
/// Screen reader triggers a row (wParam = code).
const WM_UIA_INVOKE: u32 = WM_APP + 4;
const WM_MOUSELEAVE: u32 = 0x02A3;
const MAX_TEXT: usize = 500;

static HWND_PALETTE: AtomicPtr<c_void> = AtomicPtr::new(null_mut());

fn hwnd() -> HWND {
    HWND_PALETTE.load(Ordering::Relaxed)
}

/// Is the palette open?
pub fn visible() -> bool {
    !hwnd().is_null()
}

struct Fonts {
    input: HFONT,
    normal: HFONT,
    small: HFONT,
    head: HFONT,
    icons: HFONT,
    icons_big: HFONT,
}

impl Fonts {
    unsafe fn new(dpi: u32) -> Fonts {
        Fonts {
            input: make_font(dpi, 17, FW_NORMAL),
            normal: make_font(dpi, 13, FW_NORMAL),
            small: make_font(dpi, 12, FW_NORMAL),
            head: make_font(dpi, 12, FW_SEMIBOLD),
            icons: icon_font(dpi, 16),
            icons_big: icon_font(dpi, 20),
        }
    }
}

impl Drop for Fonts {
    fn drop(&mut self) {
        for f in [self.input, self.normal, self.small, self.head, self.icons, self.icons_big] {
            unsafe { DeleteObject(f) };
        }
    }
}

/// Icons by shell path; null = the shell has none.
#[derive(Default)]
struct Icons(HashMap<String, HBITMAP>);

impl Icons {
    fn clear(&mut self) {
        for (_, b) in self.0.drain() {
            if !b.is_null() {
                unsafe { DeleteObject(b) };
            }
        }
    }
}

impl Drop for Icons {
    fn drop(&mut self) {
        self.clear();
    }
}

/// What the palette lists.
#[derive(Clone, Copy, PartialEq)]
enum Page {
    Commands,
    /// The activity timeline, grouped by time or by program.
    Timeline { by_app: bool },
    /// What can be done with `State::items`.
    Send,
}

struct State {
    page: Page,
    /// Recorded activities while the timeline is shown.
    activity: Vec<crate::activity::Entry>,
    /// Files to send, and the apps registered for them.
    items: crate::send::Items,
    handlers: Vec<crate::send::Handler>,
    /// Headings of the timeline; commands use the name of their section.
    headings: Vec<String>,
    dpi: u32,
    fonts: Fonts,
    icons: Icons,
    data: Data,
    /// The app catalog has been read.
    loaded: bool,
    text: String,
    /// Ctrl+A: typing replaces everything.
    select_all: bool,
    groups: Groups,
    sel: usize,
    /// The user moved the selection (then the screen reader focus is there).
    moved: bool,
    /// Enter was pressed once on a command that needs confirmation.
    confirm: bool,
    /// Outcome of the last command (text, is an error).
    status: Option<(String, bool)>,
    scroll: i32,
    hover: Option<usize>,
    tracking: bool,
    /// First half of a character outside the BMP.
    pending: Option<u16>,
    files_gen: u64,
    /// Window that was active before.
    previous: isize,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

/// Borrow the state briefly and never nested; if it is taken, nothing happens.
fn with<R>(f: impl FnOnce(&mut State) -> R) -> Option<R> {
    STATE.with(|s| s.try_borrow_mut().ok()?.as_mut().map(f))
}

// -------------------------------------------------------------- Layout

/// One row in list coordinates (without scrolling).
#[derive(Clone, Copy, PartialEq, Debug)]
enum Row {
    Head(usize),
    /// Section, position in it, running number.
    Item(usize, usize, usize),
}

/// All rows with top and height in pixels.
fn rows(groups: &Groups, dpi: u32) -> Vec<(Row, i32, i32)> {
    let (mut y, mut n, mut out) = (0, 0, Vec::new());
    for (g, (_, items)) in groups.iter().enumerate() {
        out.push((Row::Head(g), y, px(dpi, HEAD_H)));
        y += px(dpi, HEAD_H);
        for i in 0..items.len() {
            out.push((Row::Item(g, i, n), y, px(dpi, ROW_H)));
            y += px(dpi, ROW_H);
            n += 1;
        }
    }
    out
}

fn count(groups: &Groups) -> usize {
    groups.iter().map(|(_, v)| v.len()).sum()
}

fn nth(groups: &Groups, n: usize) -> Option<&Command> {
    groups.iter().flat_map(|(_, v)| v).nth(n)
}

fn position(groups: &Groups, action: &Action) -> Option<usize> {
    groups.iter().flat_map(|(_, v)| v).position(|c| c.action == *action)
}

/// Number of the first row of the next (or previous) section.
fn section_step(groups: &Groups, sel: usize, forward: bool) -> usize {
    let mut starts = Vec::new();
    let mut n = 0;
    for (_, v) in groups {
        starts.push(n);
        n += v.len();
    }
    if starts.is_empty() {
        return 0;
    }
    let at = starts.iter().rposition(|&s| s <= sel).unwrap_or(0);
    let k = starts.len();
    starts[if forward { (at + 1) % k } else { (at + k - 1) % k }]
}

/// Scroll position that shows row `sel` completely, its section title too if
/// it is the first one.
fn scroll_to(rows: &[(Row, i32, i32)], sel: usize, scroll: i32, list_h: i32) -> i32 {
    let Some(i) = rows.iter().position(|(r, ..)| matches!(r, Row::Item(_, _, n) if *n == sel)) else { return 0 };
    let (_, top, h) = rows[i];
    let from = if i > 0 && matches!(rows[i - 1].0, Row::Head(_)) { rows[i - 1].1 } else { top };
    if from < scroll {
        from
    } else if top + h > scroll + list_h {
        top + h - list_h
    } else {
        scroll
    }
}

unsafe fn client(h: HWND) -> RECT {
    let mut r: RECT = zeroed();
    GetClientRect(h, &mut r);
    r
}

/// Area of the list inside the window.
fn list_area(dpi: u32, c: &RECT) -> RECT {
    RECT { left: 0, top: px(dpi, FIELD_H) + 1, right: c.right, bottom: (c.bottom - px(dpi, FOOT_H)).max(px(dpi, FIELD_H) + 1) }
}

/// Rows on screen: (running number, visible rectangle in client coordinates).
fn visible_rows(st: &State, area: &RECT) -> Vec<(usize, RECT)> {
    rows(&st.groups, st.dpi)
        .into_iter()
        .filter_map(|(r, y, h)| {
            let Row::Item(_, _, n) = r else { return None };
            let top = area.top + y - st.scroll;
            let r = RECT { left: px(st.dpi, PAD), top: top.max(area.top), right: area.right - px(st.dpi, PAD), bottom: (top + h).min(area.bottom) };
            (r.bottom > r.top).then_some((n, r))
        })
        .collect()
}

fn keep_visible(st: &mut State, area: &RECT) {
    let r = rows(&st.groups, st.dpi);
    st.scroll = scroll_to(&r, st.sel, st.scroll, area.bottom - area.top);
}

// ------------------------------------------------------------- Content

/// Search again for the current text. The selected command stays selected if
/// the user chose it or if only more results arrived (`keep`).
fn refresh(st: &mut State, keep: bool) {
    let chosen = keep.then(|| nth(&st.groups, st.sel).map(|c| c.action.clone())).flatten();
    match st.page {
        Page::Commands => {
            st.headings.clear();
            st.groups = super::results(&st.data, &st.text);
        }
        Page::Send => {
            st.headings.clear();
            st.groups = super::file_results(&st.data, &st.items, &st.handlers, &st.text);
        }
        Page::Timeline { by_app } => {
            // Presentation mode: nothing personal on screen.
            let mut list = if st.data.private { Vec::new() } else { crate::activity::sections(&st.activity, &st.text, by_app, crate::activity::today()) };
            if st.text.trim().is_empty() {
                list.push((t!("Aktivitätsverlauf", "Activity timeline").into(), super::timeline_controls(&st.data, by_app)));
            }
            (st.headings, st.groups) = list.into_iter().map(|(h, v)| (h, (Category::Lightbar, v))).unzip();
        }
    }
    let found = chosen.and_then(|a| position(&st.groups, &a));
    st.sel = found.unwrap_or(0);
    if found.is_none() {
        st.scroll = 0;
        st.moved = false;
        st.confirm = false;
    }
}

/// Values that commands of this palette can change.
unsafe fn read_values(d: &mut Data) {
    let s = crate::settings::get();
    d.private = s.presentation;
    d.night_light = s.night_light;
    d.autohide = crate::bar::autohide_on();
    let now = crate::status::poll();
    d.muted = now.muted;
    d.volume = (now.volume * 100.0).round().clamp(0.0, 100.0) as u8;
    d.mic_muted = crate::status::mic_muted();
    d.power_mode = crate::qsys::power_mode();
}

unsafe fn windows() -> Vec<WindowInfo> {
    let mut out: Vec<WindowInfo> = Vec::new();
    for (h, desk) in crate::vdesk::all_windows() {
        let mut buf = [0u16; 256];
        let n = GetWindowTextW(h, buf.as_mut_ptr(), buf.len() as i32);
        if n <= 0 {
            continue;
        }
        let (exe, aumid) = crate::bar::process_info(h);
        out.push(WindowInfo {
            hwnd: h as isize,
            desk,
            title: String::from_utf16_lossy(&buf[..n as usize]),
            app: exe.as_deref().map(crate::bar::app_name).unwrap_or_default(),
            icon: aumid.map(|id| format!("shell:AppsFolder\\{id}")).or(exe),
        });
    }
    out
}

/// Everything except the app catalog; quick enough before the window shows.
unsafe fn quick_data() -> Data {
    let mut d = Data {
        shell: crate::shellmode::active(),
        ai: crate::ai::enabled(),
        workspaces: crate::named::WORKSPACES.all(),
        workflows: crate::workflow::infos(&[]),
        copied: crate::send::copied(),
        running: crate::workflow::status(),
        activity: crate::settings::get().activity,
        activity_paused: crate::settings::get().activity_paused,
        history: if crate::settings::get().command_history { super::history::load() } else { Vec::new() },
        ..Data::default()
    };
    read_values(&mut d);
    // Workflows of the app in front come first.
    if let Some(exe) = crate::bar::exe_of(GetForegroundWindow()) {
        d.workflows.sort_by_key(|w| !w.is_for(&exe));
    }
    d
}

unsafe fn load(h: HWND) {
    let (apps, windows) = (crate::start::app_snapshot(), windows());
    let private = crate::settings::get().presentation;
    let recent = if private { Vec::new() } else { crate::start::recent_documents() };
    with(|st| {
        st.data.apps = apps;
        st.data.windows = windows;
        st.data.recent = recent;
        st.loaded = true;
        refresh(st, false);
    });
    InvalidateRect(h, null(), 0);
}

// ------------------------------------------------------- Open and close

/// Open the palette with a text already typed (bar menu).
pub unsafe fn open_with(text: &str) {
    if !visible() {
        open();
    }
    with(|st| {
        st.page = Page::Commands;
        st.text = text.to_string();
        st.select_all = false;
        refresh(st, false);
    });
    InvalidateRect(hwnd(), null(), 0);
}

/// Open the activity timeline with a search (bar menu, commands).
pub unsafe fn open_timeline(text: &str) {
    if !visible() {
        open();
    }
    show_page(Page::Timeline { by_app: false }, text);
}

/// Win+Alt+Y: open the timeline, or close it.
pub unsafe fn toggle_timeline() {
    if visible() && with(|st| matches!(st.page, Page::Timeline { .. })) == Some(true) {
        close(true);
    } else {
        open_timeline("");
    }
}

/// Show what can be done with these files (dropped on the bar, copied).
pub unsafe fn send_files(items: crate::send::Items) {
    if items.paths.is_empty() {
        return;
    }
    if !visible() {
        open();
    }
    let handlers = match items.kinds.as_slice() {
        [kind] => crate::send::handlers(kind),
        // Different types have no app in common that Windows would name.
        _ => Vec::new(),
    };
    let workflows = crate::workflow::infos(&items.paths);
    with(|st| {
        st.items = items;
        st.handlers = handlers;
        st.data.workflows = workflows;
    });
    show_page(Page::Send, "");
}

unsafe fn show_page(page: Page, text: &str) {
    let entries = if matches!(page, Page::Timeline { .. }) { crate::activity::load() } else { Vec::new() };
    with(|st| {
        st.page = page;
        st.activity = entries;
        st.text = text.to_string();
        st.select_all = false;
        st.status = None;
        refresh(st, false);
    });
    KillTimer(hwnd(), TIMER_FILES);
    InvalidateRect(hwnd(), null(), 0);
    raise_focus();
}

/// Open the palette, or close it if it is open.
pub unsafe fn toggle() {
    if visible() {
        close(true);
    } else {
        open();
    }
}

unsafe fn open() {
    let previous = GetForegroundWindow();
    let inst = GetModuleHandleW(null());
    let class = w16("LightbarCommand");
    // Registering again fails harmlessly: the class stays from the first time.
    register_class(inst, &class, Some(wndproc), 0);
    // On the display the user is working on.
    let mut at = POINT { x: 0, y: 0 };
    GetCursorPos(&mut at);
    let mut r: RECT = zeroed();
    if !previous.is_null() && !crate::bar::is_bar(previous) && IsIconic(previous) == 0 && GetWindowRect(previous, &mut r) != 0 && r.right > r.left {
        at = POINT { x: (r.left + r.right) / 2, y: (r.top + r.bottom) / 2 };
    }
    let area = work_area_at(at.x, at.y);
    let h = CreateWindowExW(
        WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_LAYERED,
        class.as_ptr(),
        w16(t!("Befehlszentrale", "Command Center")).as_ptr(),
        WS_POPUP,
        area.left,
        area.top,
        0,
        0,
        null_mut(),
        null_mut(),
        inst,
        null(),
    );
    if h.is_null() {
        log(&format!("Command Center: window not created (error {})", GetLastError()));
        return;
    }
    let dpi = GetDpiForWindow(h);
    let round_pref: u32 = 2;
    DwmSetWindowAttribute(h, 33, &round_pref as *const _ as _, 4);
    DwmSetWindowAttribute(h, 34, &BORDER as *const _ as _, 4);
    let mut st = State {
        page: Page::Commands,
        activity: Vec::new(),
        items: Default::default(),
        handlers: Vec::new(),
        headings: Vec::new(),
        dpi,
        fonts: Fonts::new(dpi),
        icons: Icons::default(),
        data: quick_data(),
        loaded: false,
        text: String::new(),
        select_all: false,
        groups: Vec::new(),
        sel: 0,
        moved: false,
        confirm: false,
        status: None,
        scroll: 0,
        hover: None,
        tracking: false,
        pending: None,
        files_gen: 0,
        previous: previous as isize,
    };
    refresh(&mut st, false);
    STATE.with(|s| *s.borrow_mut() = Some(st));
    HWND_PALETTE.store(h, Ordering::Relaxed);

    let (x, y, w, hh) = place(&area, dpi);
    let ready = crate::start::catalog_loaded();
    if ready {
        load(h);
    }
    // No fade-in: the palette is there at once and needs no timer.
    crate::anim::make_opaque(h);
    SetWindowPos(h, HWND_TOPMOST, x, y, w, hh, SWP_SHOWWINDOW | SWP_NOACTIVATE);
    UpdateWindow(h);
    if !ready {
        // Reading the catalog takes a moment: the window is shown first.
        PostMessageW(h, WM_LOAD, 0, 0);
    }
    force_foreground(h);
}

/// Position: centred, in the upper half; smaller on small displays.
fn place(area: &RECT, dpi: u32) -> (i32, i32, i32, i32) {
    let margin = px(dpi, 16);
    let (aw, ah) = (area.right - area.left, area.bottom - area.top);
    let w = px(dpi, W).min(aw - 2 * margin).max(1);
    let h = px(dpi, H).min(ah - 2 * margin).max(1);
    (area.left + (aw - w) / 2, area.top + (ah - h) / 3, w, h)
}

/// Close and free everything. `back` returns to the window used before.
unsafe fn close(back: bool) {
    let h = HWND_PALETTE.swap(null_mut(), Ordering::Relaxed);
    if h.is_null() {
        return;
    }
    let previous = with(|st| st.previous).unwrap_or(0) as HWND;
    // While we are still in front, Windows lets us choose who is next.
    if back && IsWindow(previous) != 0 && IsIconic(previous) == 0 && IsWindowVisible(previous) != 0 {
        SetForegroundWindow(previous);
    }
    ShowWindow(h, SW_HIDE);
    DestroyWindow(h);
    let state = STATE.with(|s| s.try_borrow_mut().ok().and_then(|mut s| s.take()));
    drop(state);
    // The catalog is released again after a while, as after closing Start.
    crate::start::release_later();
}

// ------------------------------------------------------------ Carry out

/// Carry out the selected command. `admin`: start the app as administrator.
unsafe fn run_selected(h: HWND, admin: bool) {
    let Some((c, confirmed)) = with(|st| (nth(&st.groups, st.sel).cloned(), st.confirm)) else { return };
    let Some(c) = c else { return };
    if c.action.needs_confirmation() && !confirmed {
        with(|st| {
            st.confirm = true;
            st.moved = true;
            let what = match &c.action {
                Action::Workflow(name, risks, _) => format!("{name} – {}", risks.join(", ")),
                _ => c.title.clone(),
            };
            st.status = Some((tf!("Zum Bestätigen noch einmal Enter: {}", "Press Enter again to confirm: {}", what), true));
        });
        InvalidateRect(h, null(), 0);
        raise_focus();
        return;
    }
    if !matches!(c.action, Action::ClearHistory) {
        if let Some(id) = &c.id {
            super::history::remember(id);
        }
    }
    if let Action::Timeline(text) = &c.action {
        show_page(Page::Timeline { by_app: false }, text);
        return;
    }
    if c.action == Action::SendCopied {
        send_files(crate::send::Items::new(crate::send::copied_files()));
        return;
    }
    if c.action.stays_open() {
        let status = adjust(&c.action);
        // Read outside the borrow: these calls may dispatch messages.
        let mut data = with(|st| std::mem::take(&mut st.data)).unwrap_or_default();
        read_values(&mut data);
        // These add, name or remove something: start over with the new list.
        let manages = matches!(c.action, Action::SaveWorkspace { .. } | Action::Delete(..) | Action::Rename(..) | Action::AddToWorkspace(_) | Action::CancelWorkflow | Action::ExampleWorkflows | Action::TimelineByApp(_) | Action::ActivityOn(_) | Action::ActivityPause(_) | Action::ClearActivity);
        if manages {
            data.workspaces = crate::named::WORKSPACES.all();
            data.workflows = crate::workflow::infos(&[]);
            data.running = crate::workflow::status();
            let s = crate::settings::get();
            (data.activity, data.activity_paused) = (s.activity, s.activity_paused);
            let timeline = with(|st| matches!(st.page, Page::Timeline { .. })).unwrap_or(false);
            let entries = if timeline { crate::activity::load() } else { Vec::new() };
            with(|st| st.activity = entries);
        }
        with(|st| {
            st.data = data;
            if let Action::Complete(text) = c.action {
                st.text = text;
                refresh(st, false);
            } else if manages {
                if status.as_ref().is_some_and(|s| !s.1) {
                    st.text.clear();
                }
                st.status = status;
                refresh(st, false);
            } else {
                st.status = status;
                if matches!(c.action, Action::ClearHistory) {
                    st.data.history.clear();
                }
                // Titles show the new state ("Mute" → "Unmute").
                let sel = st.sel;
                refresh(st, true);
                st.sel = sel.min(count(&st.groups).saturating_sub(1));
                st.select_all = !st.text.is_empty();
            }
        });
        InvalidateRect(h, null(), 0);
        return;
    }
    // Bring the window to the front while the palette is still there: only the
    // program in front may choose who is next.
    if matches!(c.action, Action::Window(..) | Action::Reopen { .. }) {
        execute(c.action, admin);
        close(false);
        return;
    }
    // Tools for the active window need that window in front again.
    close(matches!(c.action, Action::Bar(..) | Action::SaveWorkspace { .. }));
    execute(c.action, admin);
}

/// Change a value as the palette does (workflows).
pub unsafe fn set(a: &Action) -> Result<(), String> {
    match adjust(a) {
        Some((e, true)) => Err(e),
        _ => Ok(()),
    }
}

/// Commands that keep the palette open; returns the line for the footer.
unsafe fn adjust(a: &Action) -> Option<(String, bool)> {
    let ok = |s: String| Some((s, false));
    let failed = |s: &str| Some((s.to_string(), true));
    match *a {
        Action::Volume(v) => {
            crate::status::set_volume(v as f32 / 100.0);
            ok(tf!("Lautstärke {} %", "Volume {} %", v))
        }
        Action::Brightness(v) => match crate::hidkeys::set_brightness(v) {
            Ok(()) => ok(tf!("Helligkeit {} %", "Brightness {} %", v)),
            Err(e) => {
                log(&format!("Command Center: brightness not set (error {e})"));
                failed(t!("Kein eingebauter Bildschirm mit einstellbarer Helligkeit", "No built-in display with adjustable brightness"))
            }
        },
        Action::Mute(on) => {
            crate::status::set_mute(on);
            ok(if on { t!("Ton aus", "Muted") } else { t!("Ton an", "Sound on") }.into())
        }
        Action::MicMute(on) => {
            crate::status::set_mic_mute(on);
            ok(if on { t!("Mikrofon aus", "Microphone muted") } else { t!("Mikrofon an", "Microphone on") }.into())
        }
        Action::NightLight(on) => {
            if crate::qsys::set_night_light(on) || !on {
                crate::settings::update(|s| s.night_light = on);
                ok(if on { t!("Nachtlicht an", "Night light on") } else { t!("Nachtlicht aus", "Night light off") }.into())
            } else {
                failed(t!("Dieser Bildschirm unterstützt das Nachtlicht nicht", "This display does not support night light"))
            }
        }
        Action::PowerMode(m) => {
            crate::qsys::set_power_mode(m);
            if crate::qsys::power_mode() == Some(m) {
                ok(tf!("Energiemodus: {}", "Power mode: {}", m.label()))
            } else {
                failed(t!("Windows hat den Energiemodus nicht geändert", "Windows did not change the power mode"))
            }
        }
        Action::Awake(id) => {
            crate::awake::command(id);
            ok(if id == crate::awake::ID_OFF { t!("PC darf wieder in den Standby", "The PC may sleep again") } else { t!("PC bleibt wach", "The PC stays awake") }.into())
        }
        Action::Autohide(on) => {
            crate::bar::set_autohide(on);
            ok(if on { t!("Leiste wird ausgeblendet", "The taskbar hides automatically") } else { t!("Leiste bleibt sichtbar", "The taskbar stays visible") }.into())
        }
        Action::Presentation(on) => {
            crate::settings::update(|s| s.presentation = on);
            for b in crate::bar::all_bars() {
                InvalidateRect(b, null(), 0);
            }
            ok(if on { t!("Präsentationsmodus an", "Presentation mode on") } else { t!("Präsentationsmodus aus", "Presentation mode off") }.into())
        }
        Action::ClearHistory => {
            super::history::clear();
            ok(t!("Befehlsverlauf gelöscht", "Command history cleared").into())
        }
        Action::SaveWorkspace { ref name, .. } => match crate::workspace::save(name.as_deref()) {
            Ok(saved) => ok(saved.text()),
            Err(e) => failed(&e),
        },
        Action::Delete(kind, ref name) => match kind.store().delete(name) {
            Ok(()) => ok(tf!("„{}“ liegt im Papierkorb", "\"{}\" is in the recycle bin", name)),
            Err(e) => failed(&e),
        },
        Action::Rename(kind, ref old, ref new) => match kind.store().rename(old, new) {
            Ok(new) => ok(tf!("Heißt jetzt „{}“", "Now called \"{}\"", new)),
            Err(e) => failed(&e),
        },
        Action::TimelineByApp(by_app) => {
            with(|st| st.page = Page::Timeline { by_app });
            None
        }
        Action::ActivityOn(on) => {
            crate::activity::set_enabled(on);
            ok(if on { t!("Wird ab jetzt aufgezeichnet, nur auf diesem PC", "Recording from now on, on this PC only") } else { t!("Wird nicht mehr aufgezeichnet", "No longer recording") }.into())
        }
        Action::ActivityPause(on) => {
            crate::activity::set_paused(on);
            ok(if on { t!("Aufzeichnung pausiert", "Recording paused") } else { t!("Aufzeichnung läuft wieder", "Recording again") }.into())
        }
        Action::ClearActivity => {
            if crate::activity::clear() {
                ok(t!("Aktivitätsverlauf gelöscht", "Activity history cleared").into())
            } else {
                failed(t!("Nicht alles ließ sich löschen", "Not everything could be deleted"))
            }
        }
        Action::CancelWorkflow => {
            crate::workflow::cancel();
            ok(t!("Hält nach dem laufenden Schritt an", "Stops after the current step").into())
        }
        Action::ExampleWorkflows => match crate::workflow::add_examples() {
            0 => ok(t!("Die Beispiele gibt es schon", "The examples exist already").into()),
            n => ok(tf!("{} Beispiele hinzugefügt", "{} examples added", n)),
        },
        Action::AddToWorkspace(ref name) => {
            let h = with(|st| st.previous).unwrap_or(0) as HWND;
            match crate::workspace::add_window(name, h) {
                Ok(()) => ok(tf!("Zu „{}“ hinzugefügt", "Added to \"{}\"", name)),
                Err(e) => failed(&e),
            }
        }
        _ => None,
    }
}

/// Commands carried out after the palette has closed.
unsafe fn execute(a: Action, admin: bool) {
    match a {
        Action::App(id) if admin => crate::apps::launch_admin(&id),
        Action::App(id) => crate::start::launch_app(&id),
        Action::Path(p) => shell_open(&p, "", SW_SHOWNORMAL),
        Action::Uri(u) => shell_open(&u, "", SW_SHOWNORMAL),
        Action::Window(h, desk) => {
            let h = h as HWND;
            // It may have been closed in the meantime.
            if IsWindow(h) == 0 {
                return;
            }
            if desk != crate::vdesk::current() {
                crate::vdesk::switch_to(desk);
            }
            if IsIconic(h) != 0 {
                restore_window(h);
            }
            force_foreground(h);
        }
        Action::Workspace(name) => crate::workspace::restore(name),
        Action::SaveWorkspace { name, .. } => {
            if let Err(e) = crate::workspace::save(name.as_deref()) {
                crate::notice::show(t!("Arbeitsbereiche", "Workspaces"), &e);
            }
        }
        Action::Edit(kind, name) => kind.store().edit(&name),
        Action::OpenWith(target, files) => {
            if !crate::send::open_with(&target, &files) {
                crate::notice::show(t!("Öffnen mit", "Open with"), t!("Die App hat die Dateien nicht angenommen", "The app did not take the files"));
            }
        }
        Action::ChooseApp(p) => crate::send::choose_app(p),
        Action::ShowInFolder(p) => crate::send::show_in_folder(&p),
        Action::Terminal(p) => {
            if !crate::send::terminal(&p) {
                crate::notice::show("Terminal", t!("Der Ordner ließ sich nicht öffnen", "The folder could not be opened"));
            }
        }
        Action::CopyPaths(files) => set_clipboard_text(crate::bar::hwnd(), &files.join("\r\n")),
        Action::Workflow(name, risks, files) => {
            if let Err(e) = crate::workflow::start(&name, &risks, &files) {
                crate::notice::show(&name, &e);
            }
        }
        Action::NewWorkflow(name) => {
            if let Err(e) = crate::workflow::create(&name) {
                crate::notice::show(&name, &e);
            }
        }
        Action::Bar(msg, wp) => {
            PostMessageW(crate::bar::hwnd(), msg, wp, 0);
        }
        Action::Start => crate::start::toggle(false),
        Action::Power(id) => {
            crate::menus::power_action(id);
        }
        Action::EditShortcuts => crate::shortcuts::edit(),
        Action::Ask(q) => crate::start::ask_ai(q),
        Action::Reopen { app, title } => crate::activity::reopen(&app, &title),
        Action::ActivityExclusions => crate::activity::edit_exclusions(),
        // Handled by `adjust` while the palette stays open.
        Action::Complete(_)
        | Action::Volume(_)
        | Action::Brightness(_)
        | Action::Mute(_)
        | Action::MicMute(_)
        | Action::NightLight(_)
        | Action::PowerMode(_)
        | Action::Awake(_)
        | Action::Autohide(_)
        | Action::Presentation(_)
        | Action::Delete(..)
        | Action::Rename(..)
        | Action::CancelWorkflow
        | Action::ExampleWorkflows
        | Action::AddToWorkspace(_)
        | Action::Timeline(_)
        | Action::SendCopied
        | Action::TimelineByApp(_)
        | Action::ActivityOn(_)
        | Action::ActivityPause(_)
        | Action::ClearActivity
        | Action::ClearHistory => {}
    }
}

// --------------------------------------------------------------- Input

/// Change the text and search again. `f` gets the text and whether it is
/// completely selected.
unsafe fn edit(h: HWND, f: impl FnOnce(&mut String, bool)) {
    with(|st| {
        let all = std::mem::take(&mut st.select_all);
        f(&mut st.text, all);
        if let Some((i, _)) = st.text.char_indices().nth(MAX_TEXT) {
            st.text.truncate(i);
        }
        st.status = None;
        st.confirm = false;
        // An answer still on its way belongs to the old text.
        st.files_gen = 0;
        refresh(st, false);
    });
    SetTimer(h, TIMER_FILES, FILES_MS, None);
    InvalidateRect(h, null(), 0);
}

unsafe fn search_files(h: HWND) {
    KillTimer(h, TIMER_FILES);
    with(|st| {
        let query = Query::new(&st.text);
        let text = query.file_text();
        if st.page == Page::Commands && !st.data.private && text.chars().count() >= 2 {
            st.files_gen = crate::start::search_files(text, h);
        }
    });
}

unsafe fn files_arrived(h: HWND, gen: u64) {
    let Some((text, files)) = crate::start::take_files(gen) else { return };
    let changed = with(|st| {
        if gen != st.files_gen {
            return false;
        }
        st.data.files = files;
        st.data.files_for = text;
        // A selection the user made stays; otherwise the best hit is selected,
        // not the web search that stood alone until now.
        refresh(st, st.moved);
        true
    });
    if changed == Some(true) {
        InvalidateRect(h, null(), 0);
    }
}

/// Select row `to` and make it visible.
unsafe fn select(h: HWND, to: impl FnOnce(&State, usize) -> usize) {
    let c = client(h);
    with(|st| {
        let n = count(&st.groups);
        if n == 0 {
            return;
        }
        st.sel = to(st, n).min(n - 1);
        st.moved = true;
        st.confirm = false;
        st.status = None;
        let area = list_area(st.dpi, &c);
        keep_visible(st, &area);
    });
    InvalidateRect(h, null(), 0);
    raise_focus();
}

unsafe fn on_key(h: HWND, vk: u16) -> bool {
    let down = |k: VIRTUAL_KEY| GetKeyState(k as i32) as u16 & 0x8000 != 0;
    let ctrl = down(VK_CONTROL);
    if ctrl {
        const A: u16 = b'A' as u16;
        const C: u16 = b'C' as u16;
        const G: u16 = b'G' as u16;
        const O: u16 = b'O' as u16;
        const V: u16 = b'V' as u16;
        const X: u16 = b'X' as u16;
        match vk {
            A => {
                with(|st| st.select_all = !st.text.is_empty());
                InvalidateRect(h, null(), 0);
            }
            C | X => {
                let text = with(|st| st.text.clone()).unwrap_or_default();
                if !text.is_empty() {
                    set_clipboard_text(h, &text);
                    if vk == X {
                        edit(h, |t, _| t.clear());
                    }
                }
            }
            V => {
                let Some(clip) = clipboard_text(h) else { return true };
                let line: String = clip.lines().next().unwrap_or("").chars().filter(|c| !c.is_control()).take(MAX_TEXT).collect();
                edit(h, |t, all| {
                    if all {
                        t.clear();
                    }
                    t.push_str(line.trim());
                });
            }
            VK_BACK => edit(h, |t, all| if all { t.clear() } else { crate::start::delete_word(t) }),
            // Send the selected file to an app.
            O => {
                let path = with(|st| match nth(&st.groups, st.sel).map(|c| &c.action) {
                    Some(Action::Path(p)) if !p.to_lowercase().ends_with(".lnk") => Some(p.clone()),
                    _ => None,
                });
                if let Some(p) = path.flatten() {
                    send_files(crate::send::Items::new(vec![p]));
                }
            }
            VK_RETURN => run_selected(h, true),
            G => {
                with(|st| {
                    if let Page::Timeline { by_app } = &mut st.page {
                        *by_app = !*by_app;
                    }
                    refresh(st, false);
                });
                InvalidateRect(h, null(), 0);
                raise_focus();
            }
            _ => return false,
        }
        return true;
    }
    match vk {
        VK_ESCAPE => {
            // First take back the question, then the text, then close.
            let (asked, text) = with(|st| (st.confirm, !st.text.is_empty())).unwrap_or((false, false));
            if asked {
                with(|st| {
                    st.confirm = false;
                    st.status = None;
                });
                InvalidateRect(h, null(), 0);
            } else if text {
                edit(h, |t, _| t.clear());
            } else {
                close(true);
            }
        }
        VK_RETURN => run_selected(h, false),
        VK_BACK => edit(h, |t, all| {
            if all {
                t.clear();
            } else {
                t.pop();
            }
        }),
        VK_DOWN => select(h, |st, n| (st.sel + 1) % n),
        VK_UP => select(h, |st, n| (st.sel + n - 1) % n),
        VK_NEXT => select(h, |st, _| st.sel + 6),
        VK_PRIOR => select(h, |st, _| st.sel.saturating_sub(6)),
        VK_HOME => select(h, |_, _| 0),
        VK_END => select(h, |_, n| n - 1),
        VK_TAB => {
            let forward = !down(VK_SHIFT);
            select(h, |st, _| section_step(&st.groups, st.sel, forward));
        }
        _ => return false,
    }
    true
}

fn row_at(st: &State, area: &RECT, x: i32, y: i32) -> Option<usize> {
    visible_rows(st, area).into_iter().find(|(_, r)| inside(r, x, y)).map(|(n, _)| n)
}

// ------------------------------------------------------------- Drawing

const LINE: u32 = DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX;

unsafe fn draw(st: &State, dc: HDC, w: i32, h: i32) {
    let (d, f) = (st.dpi, &st.fonts);
    fill(dc, &RECT { left: 0, top: 0, right: w, bottom: h }, BG);

    // Search box over the whole width.
    let field = RECT { left: 0, top: 0, right: w, bottom: px(d, FIELD_H) };
    text(dc, "\u{E721}", &RECT { left: px(d, 20), ..field }, f.icons_big, SUBTEXT, LINE);
    let tr = RECT { left: px(d, 56), right: w - px(d, 20), ..field };
    let tw = text_width(dc, &st.text, f.input);
    if st.text.is_empty() {
        let hint = match st.page {
            Page::Commands => t!("App, Datei, Einstellung oder Befehl suchen", "Search apps, files, settings and commands").to_string(),
            Page::Timeline { .. } => t!("Aktivitätsverlauf durchsuchen", "Search the activity timeline").to_string(),
            Page::Send => tf!("{} senden an …", "Send {} to…", st.items.label()),
        };
        text(dc, &hint, &tr, f.input, DIM, LINE);
    } else {
        if st.select_all {
            let sel = RECT { left: tr.left - px(d, 1), top: field.top + px(d, 16), right: tr.left + tw.min(tr.right - tr.left) + px(d, 1), bottom: field.bottom - px(d, 16) };
            fill(dc, &sel, mix(BG, accent(), 0.55));
        }
        // Long text: the end stays visible, that is where typing happens.
        let flags = if tw > tr.right - tr.left { DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX } else { LINE };
        text(dc, &st.text, &tr, f.input, TEXT, flags);
    }
    let cx = (tr.left + tw).min(tr.right);
    fill(dc, &RECT { left: cx, top: field.top + px(d, 17), right: cx + px(d, 1).max(1), bottom: field.bottom - px(d, 17) }, TEXT);
    fill(dc, &RECT { left: 0, top: field.bottom, right: w, bottom: field.bottom + 1 }, BORDER);

    let area = list_area(d, &RECT { left: 0, top: 0, right: w, bottom: h });
    draw_rows(st, dc, &area);

    // Footer: outcome of the last command, else the keys.
    let foot = RECT { left: 0, top: area.bottom, right: w, bottom: h };
    fill(dc, &foot, PANEL);
    fill(dc, &RECT { bottom: foot.top + 1, ..foot }, BORDER);
    let fr = RECT { left: px(d, 20), right: w - px(d, 20), ..foot };
    match &st.status {
        Some((s, warn)) => text(dc, s, &fr, f.small, if *warn { rgb(255, 185, 0) } else { accent() }, LINE),
        None => {
            let app = nth(&st.groups, st.sel).is_some_and(|c| matches!(c.action, Action::App(_)));
            let file = nth(&st.groups, st.sel).is_some_and(|c| matches!(&c.action, Action::Path(p) if !p.to_lowercase().ends_with(".lnk")));
            let keys = if app {
                t!("Enter öffnen   Strg+Enter als Administrator   Esc zurück", "Enter open   Ctrl+Enter run as administrator   Esc back")
            } else if file {
                t!("Enter öffnen   Strg+O senden an   Esc zurück", "Enter open   Ctrl+O send to   Esc back")
            } else {
                t!("Enter ausführen   Tab nächster Bereich   Esc zurück", "Enter run   Tab next section   Esc back")
            };
            text(dc, keys, &fr, f.small, SUBTEXT, LINE);
        }
    }
}

unsafe fn draw_rows(st: &State, dc: HDC, area: &RECT) {
    let (d, f) = (st.dpi, &st.fonts);
    let saved = SaveDC(dc);
    IntersectClipRect(dc, area.left, area.top, area.right, area.bottom);
    if st.groups.is_empty() {
        let label = if st.loaded { t!("Keine Treffer", "No results") } else { t!("Apps werden gelesen …", "Reading apps …") };
        text(dc, label, &RECT { bottom: area.top + px(d, 80), ..*area }, f.normal, DIM, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
    }
    for (row, y, h) in rows(&st.groups, d) {
        let top = area.top + y - st.scroll;
        if top + h <= area.top || top >= area.bottom {
            continue;
        }
        let (g, i, n) = match row {
            Row::Head(g) => {
                let r = RECT { left: px(d, 20), top, right: area.right - px(d, 20), bottom: top + h };
                let heading = st.headings.get(g).map_or(st.groups[g].0.label(), String::as_str);
                text(dc, heading, &r, f.head, SUBTEXT, LINE);
                continue;
            }
            Row::Item(g, i, n) => (g, i, n),
        };
        let c = &st.groups[g].1[i];
        let r = RECT { left: px(d, PAD), top, right: area.right - px(d, PAD), bottom: top + h };
        if n == st.sel {
            round(dc, &r, ACTIVE, px(d, 6));
            // Accent mark of the selected row, as in Windows 11 lists.
            let mark = RECT { left: r.left, top: r.top + px(d, 12), right: r.left + px(d, 3), bottom: r.bottom - px(d, 12) };
            round(dc, &mark, accent(), px(d, 3));
        } else if st.hover == Some(n) {
            round(dc, &r, HOVER, px(d, 6));
        }
        let size = px(d, 24);
        let (ix, iy) = (r.left + px(d, 12), r.top + (h - size) / 2);
        match c.icon.as_ref().and_then(|p| st.icons.0.get(p)).filter(|b| !b.is_null()) {
            Some(&b) => draw_alpha(dc, b, ix, iy, size),
            None => text(dc, c.glyph, &RECT { left: ix, top: iy, right: ix + size, bottom: iy + size }, f.icons, accent(), DT_CENTER | DT_VCENTER | DT_SINGLELINE),
        }
        let left = r.left + px(d, 48);
        let right = r.right - px(d, 12);
        // The title gets the room it needs, the detail at most the rest.
        let tw = text_width(dc, &c.title, f.normal).min(right - left);
        let room = right - left - tw - px(d, 16);
        let dw = if c.detail.is_empty() || room < px(d, 40) { 0 } else { text_width(dc, &c.detail, f.small).min(room) };
        text(dc, &c.title, &RECT { left, right: left + tw + px(d, 2), ..r }, f.normal, TEXT, LINE);
        if dw > 0 {
            text(dc, &c.detail, &RECT { left: right - dw, right, ..r }, f.small, SUBTEXT, LINE);
        }
    }
    RestoreDC(dc, saved);
}

/// First icon of a row on screen that has not been loaded yet.
fn missing_icon(st: &State, area: &RECT) -> Option<String> {
    visible_rows(st, area).into_iter().find_map(|(n, _)| nth(&st.groups, n)?.icon.as_ref().filter(|p| !st.icons.0.contains_key(*p)).cloned())
}

/// Load one icon; painting asks for the next one.
unsafe fn load_icon(h: HWND) {
    let c = client(h);
    let Some((path, size)) = with(|st| missing_icon(st, &list_area(st.dpi, &c)).map(|p| (p, px(st.dpi, 24)))).flatten() else { return };
    // Not while the state is borrowed: the shell may dispatch messages.
    let bmp = crate::apps::path_icon(&path, size);
    let kept = with(|st| {
        // Bounded, however long the user keeps typing.
        if st.icons.0.len() >= 128 {
            st.icons.clear();
        }
        if let Some(old) = st.icons.0.insert(path, bmp) {
            if !old.is_null() {
                DeleteObject(old);
            }
        }
    });
    if kept.is_none() && !bmp.is_null() {
        DeleteObject(bmp);
    }
    InvalidateRect(h, null(), 0);
}

// ------------------------------------------------------- UI Automation

const ROW_CODE: usize = 1 << 24;

pub fn ui_nodes() -> Vec<UiNode> {
    let h = hwnd();
    if h.is_null() {
        return Vec::new();
    }
    let (c, mut o) = (unsafe { client(h) }, POINT { x: 0, y: 0 });
    unsafe { ClientToScreen(h, &mut o) };
    let screen = |r: RECT| RECT { left: r.left + o.x, top: r.top + o.y, right: r.right + o.x, bottom: r.bottom + o.y };
    with(|st| {
        let field = RECT { left: 0, top: 0, right: c.right, bottom: px(st.dpi, FIELD_H) };
        let mut v = vec![UiNode { code: 0, name: t!("Befehl suchen", "Search for a command").into(), role: Role::Edit, rect: screen(field) }];
        for (n, r) in visible_rows(st, &list_area(st.dpi, &c)) {
            let Some(c) = nth(&st.groups, n) else { continue };
            let mut name = c.title.clone();
            if !c.detail.is_empty() {
                name = format!("{name}, {}", c.detail);
            }
            if !matches!(st.page, Page::Timeline { .. }) {
                name = format!("{name}, {}", c.category.label());
            }
            if st.confirm && n == st.sel {
                name = tf!("Zum Bestätigen noch einmal Enter: {}", "Press Enter again to confirm: {}", c.title);
            }
            v.push(UiNode { code: ROW_CODE | n, name, role: Role::ListItem, rect: screen(r) });
        }
        v
    })
    .unwrap_or_default()
}

pub fn ui_focus() -> Option<usize> {
    with(|st| if st.moved { ROW_CODE | st.sel } else { 0 })
}

pub fn ui_set_focus(code: usize) {
    let h = hwnd();
    if h.is_null() {
        return;
    }
    if code & ROW_CODE != 0 {
        unsafe { select(h, |_, _| code & 0xFF_FFFF) };
    } else {
        with(|st| st.moved = false);
        raise_focus();
    }
}

pub fn ui_invoke(code: usize) {
    unsafe { PostMessageW(hwnd(), WM_UIA_INVOKE, code, 0) };
}

pub fn ui_query() -> String {
    with(|st| st.text.clone()).unwrap_or_default()
}

pub fn ui_set_query(text: &str) {
    let h = hwnd();
    if !h.is_null() {
        let line: String = text.chars().filter(|c| !c.is_control()).collect();
        unsafe { edit(h, |t, _| *t = line) };
    }
}

fn raise_focus() {
    if let Some(code) = ui_focus() {
        crate::uia::focus_changed(&crate::uia::COMMAND, hwnd() as isize, code);
    }
}

// ------------------------------------------------------------- WndProc

unsafe extern "system" fn wndproc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => {
            paint_buffered(h, |dc, w, hh| {
                with(|st| draw(st, dc, w, hh));
            });
            let c = client(h);
            if with(|st| missing_icon(st, &list_area(st.dpi, &c)).is_some()).unwrap_or(false) {
                PostMessageW(h, WM_ICON, 0, 0);
            }
            0
        }
        WM_ERASEBKGND => 1,
        WM_ACTIVATE => {
            if (wp & 0xffff) as u32 == WA_INACTIVE {
                // Not from inside the activation change.
                PostMessageW(h, WM_DONE, 0, 0);
            }
            0
        }
        WM_DONE | WM_CLOSE => {
            // Only if this window is still the open palette and not in front again.
            if h == hwnd() && (msg == WM_CLOSE || GetForegroundWindow() != h) {
                close(false);
            }
            0
        }
        WM_LOAD => {
            load(h);
            0
        }
        WM_ICON => {
            load_icon(h);
            0
        }
        WM_TIMER if wp == TIMER_FILES => {
            search_files(h);
            0
        }
        crate::start::WM_FILES => {
            files_arrived(h, wp as u64);
            0
        }
        WM_DPICHANGED => {
            let dpi = (wp & 0xffff) as u32;
            with(|st| {
                st.dpi = dpi;
                st.fonts = Fonts::new(dpi);
                st.icons.clear();
            });
            let r = &*(lp as *const RECT);
            SetWindowPos(h, null_mut(), r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
            InvalidateRect(h, null(), 0);
            0
        }
        WM_GETOBJECT if lp as i32 == windows::Win32::UI::Accessibility::UiaRootObjectId => {
            use windows::Win32::Foundation as wf;
            let root = crate::uia::surface_root(&crate::uia::COMMAND, h as isize);
            windows::Win32::UI::Accessibility::UiaReturnRawElementProvider(wf::HWND(h as _), wf::WPARAM(wp), wf::LPARAM(lp), &root).0
        }
        WM_UIA_INVOKE => {
            if wp & ROW_CODE != 0 {
                let n = wp & 0xFF_FFFF;
                with(|st| {
                    st.confirm &= st.sel == n;
                    st.sel = n.min(count(&st.groups).saturating_sub(1));
                });
                run_selected(h, false);
            }
            0
        }
        WM_MOUSEMOVE => {
            let (x, y) = xy(lp);
            let c = client(h);
            // Only redraw when the pointer reaches another row.
            let (changed, start) = with(|st| {
                let now = row_at(st, &list_area(st.dpi, &c), x, y);
                (std::mem::replace(&mut st.hover, now) != now, !std::mem::replace(&mut st.tracking, true))
            })
            .unwrap_or((false, false));
            if start {
                let mut t = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: h, dwHoverTime: 0 };
                TrackMouseEvent(&mut t);
            }
            if changed {
                InvalidateRect(h, null(), 0);
            }
            0
        }
        WM_MOUSELEAVE => {
            with(|st| {
                st.hover = None;
                st.tracking = false;
            });
            InvalidateRect(h, null(), 0);
            0
        }
        WM_MOUSEWHEEL => {
            let delta = ((wp >> 16) & 0xffff) as i16 as i32;
            let c = client(h);
            with(|st| {
                let area = list_area(st.dpi, &c);
                let total = rows(&st.groups, st.dpi).last().map_or(0, |(_, y, h)| y + h);
                st.scroll = (st.scroll - delta * px(st.dpi, ROW_H * 3) / 120).clamp(0, (total - (area.bottom - area.top)).max(0));
                st.hover = None;
            });
            InvalidateRect(h, null(), 0);
            0
        }
        WM_LBUTTONUP => {
            let (x, y) = xy(lp);
            let c = client(h);
            let hit = with(|st| {
                let n = row_at(st, &list_area(st.dpi, &c), x, y)?;
                st.confirm &= st.sel == n;
                st.sel = n;
                Some(())
            })
            .flatten();
            if hit.is_some() {
                run_selected(h, false);
            }
            0
        }
        WM_KEYDOWN => {
            if on_key(h, wp as u16) {
                0
            } else {
                DefWindowProcW(h, msg, wp, lp)
            }
        }
        WM_CHAR => {
            let c = with(|st| crate::start::utf16_char(&mut st.pending, wp as u16)).flatten();
            if let Some(c) = c.filter(|c| !c.is_control()) {
                edit(h, |t, all| {
                    if all {
                        t.clear();
                    }
                    t.push(c);
                });
            }
            0
        }
        _ => DefWindowProcW(h, msg, wp, lp),
    }
}

#[cfg(test)]
mod tests {
    use super::super::Category;
    use super::*;

    fn groups(sizes: &[usize]) -> Groups {
        let mut n = 0;
        sizes
            .iter()
            .map(|&k| {
                let v = (0..k)
                    .map(|_| {
                        n += 1;
                        Command { id: None, title: format!("{n}"), detail: String::new(), category: Category::App, glyph: "", icon: None, action: Action::App(format!("{n}")) }
                    })
                    .collect();
                (Category::App, v)
            })
            .collect()
    }

    #[test]
    fn rows_and_scrolling() {
        let g = groups(&[2, 3]);
        let r = rows(&g, 96);
        assert_eq!(r.len(), 7);
        assert_eq!(r[1], (Row::Item(0, 0, 0), HEAD_H, ROW_H));
        assert_eq!(r[4], (Row::Item(1, 0, 2), 2 * HEAD_H + 2 * ROW_H, ROW_H));
        // Down: the row ends at the lower edge; up to the first: title visible.
        let s = scroll_to(&r, 4, 0, 100);
        assert_eq!(s, 2 * HEAD_H + 5 * ROW_H - 100);
        assert_eq!(scroll_to(&r, 0, s, 100), 0);
        assert_eq!(scroll_to(&r, 1, 0, 400), 0);
        assert_eq!(scroll_to(&[], 0, 50, 100), 0);
    }

    #[test]
    fn tab_moves_between_sections() {
        let g = groups(&[2, 3, 1]);
        assert_eq!(section_step(&g, 1, true), 2);
        assert_eq!(section_step(&g, 3, true), 5);
        assert_eq!(section_step(&g, 5, true), 0);
        assert_eq!(section_step(&g, 0, false), 5);
        assert_eq!(section_step(&groups(&[]), 0, true), 0);
    }

    /// The real window: open, type, move, confirm, close. Opening it again and
    /// again must not leave GDI or USER objects behind.
    #[test]
    fn window_opens_types_confirms_and_frees_everything() {
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetGuiResources, GR_GDIOBJECTS, GR_USEROBJECTS};
        unsafe fn pump() {
            let mut m: MSG = zeroed();
            while PeekMessageW(&mut m, null_mut(), 0, 0, PM_REMOVE) != 0 {
                // Without a user at the desk another window may take the focus;
                // that would close the palette (as it should) in mid-test.
                if m.message != WM_DONE {
                    TranslateMessage(&m);
                    DispatchMessageW(&m);
                }
            }
        }
        unsafe fn round_trip() {
            open();
            let h = hwnd();
            assert!(visible() && IsWindow(h) != 0);
            pump();
            with(|st| assert!(st.loaded && count(&st.groups) > 0)).unwrap();
            for c in "shut down".encode_utf16() {
                SendMessageW(h, WM_CHAR, c as usize, 0);
            }
            pump();
            let at = with(|st| position(&st.groups, &Action::Power(crate::menus::P_SHUTDOWN))).flatten().expect("shut down is listed");
            select(h, |_, _| at);
            assert_eq!(ui_focus(), Some(ROW_CODE | at));
            assert!(ui_nodes().iter().any(|n| n.code == ROW_CODE | at));
            // The first Enter only asks, Escape takes it back.
            SendMessageW(h, WM_KEYDOWN, VK_RETURN as usize, 0);
            assert_eq!(with(|st| st.confirm), Some(true));
            SendMessageW(h, WM_KEYDOWN, VK_ESCAPE as usize, 0);
            assert_eq!(with(|st| (st.confirm, st.text.clone())), Some((false, "shut down".into())));
            // Then the text goes, then the window.
            SendMessageW(h, WM_KEYDOWN, VK_ESCAPE as usize, 0);
            assert_eq!(ui_query(), "");
            pump();
            SendMessageW(h, WM_KEYDOWN, VK_ESCAPE as usize, 0);
            assert!(!visible() && IsWindow(h) == 0 && with(|_| ()).is_none());
            pump();
        }
        unsafe {
            for _ in 0..5 {
                round_trip();
            }
            let p = GetCurrentProcess();
            let before = (GetGuiResources(p, GR_GDIOBJECTS), GetGuiResources(p, GR_USEROBJECTS));
            for _ in 0..40 {
                round_trip();
            }
            let after = (GetGuiResources(p, GR_GDIOBJECTS), GetGuiResources(p, GR_USEROBJECTS));
            // Other tests run at the same time: allow some, but not one per round.
            assert!(after.0 < before.0 + 30 && after.1 < before.1 + 30, "{before:?} -> {after:?}");
        }
    }

    /// Draws the palette into a file: LIGHTBAR_SHOT=file.bmp, optionally
    /// LIGHTBAR_QUERY=text and LIGHTBAR_DPI=144.
    #[test]
    #[ignore]
    fn render_palette() {
        let Ok(path) = std::env::var("LIGHTBAR_SHOT") else { return };
        let dpi = std::env::var("LIGHTBAR_DPI").ok().and_then(|d| d.parse().ok()).unwrap_or(96);
        let app = |name: &str, launches| super::super::AppInfo { id: format!("{name}.exe"), name: name.into(), lower: name.to_lowercase(), exe: Some(name.to_lowercase()), key: name.to_lowercase(), launches };
        let window = |title: &str, app: &str| WindowInfo { hwnd: 1, desk: 0, title: title.into(), app: app.into(), icon: None };
        let text = std::env::var("LIGHTBAR_QUERY").unwrap_or_default();
        let data = Data {
            apps: vec![app("Visual Studio Code", 9), app("Windows Terminal", 4), app("Paint", 0), app("Excel", 2)],
            windows: vec![window("Quarterly report and a very long title that has to be cut off somewhere.xlsx", "Excel"), window("main.rs - lightbar", "Visual Studio Code")],
            workspaces: vec!["Coding".into(), "Reading".into()],
            recent: vec![("Report 2026.docx".into(), "C:\\Recent\\Report 2026.docx.lnk".into())],
            volume: 40,
            mic_muted: Some(false),
            ai: true,
            ..Default::default()
        };
        unsafe {
            let (w, h) = (px(dpi, W), px(dpi, H));
            let mut st = State {
                page: Page::Commands,
                activity: Vec::new(),
        items: Default::default(),
        handlers: Vec::new(),
                headings: Vec::new(),
                dpi,
                fonts: Fonts::new(dpi),
                icons: Icons(HashMap::new()),
                data,
                loaded: true,
                text,
                select_all: false,
                groups: Vec::new(),
                sel: 0,
                moved: false,
                confirm: false,
                status: None,
                scroll: 0,
                hover: None,
                tracking: false,
                pending: None,
                files_gen: 0,
                previous: 0,
            };
            refresh(&mut st, false);
            let screen = GetDC(null_mut());
            let dc = CreateCompatibleDC(screen);
            let bmp = CreateCompatibleBitmap(screen, w, h);
            let old = SelectObject(dc, bmp);
            draw(&st, dc, w, h);
            SelectObject(dc, old);
            save_bmp(dc, bmp, w, h, &path);
            DeleteObject(bmp);
            DeleteDC(dc);
            ReleaseDC(null_mut(), screen);
        }
    }

    #[test]
    fn placed_inside_any_display() {
        for (w, h, dpi) in [(1920, 1080, 96), (800, 600, 192), (320, 240, 96), (3840, 2160, 288), (1080, 1920, 144)] {
            let a = RECT { left: -w, top: 10, right: 0, bottom: 10 + h };
            let (x, y, pw, ph) = place(&a, dpi);
            assert!(pw > 0 && ph > 0 && x >= a.left && y >= a.top && x + pw <= a.right && y + ph <= a.bottom, "{w}x{h}@{dpi}");
        }
    }
}
