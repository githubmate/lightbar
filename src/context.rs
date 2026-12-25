//! Contextual buttons: a few extra buttons at the end of the bar that fit the
//! app in front and the open workspace.
//!
//! - **Fixed rules**, no guessing: which app gets which buttons stands in
//!   `RULES`, `context.txt` and the workflows' `for` and `in_workspace` lines.
//!   The same app in the same workspace always gets the same buttons.
//! - They only appear in space that is free anyway. No other button moves, and
//!   if they do not all fit, none is shown.
//! - Nothing happens without a click or key press.
//! - They change with the foreground events the bar gets anyway: no timer, no
//!   polling. Files are read again only when they have changed.

use std::cell::{Cell, RefCell};
use std::time::SystemTime;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::settings::Settings;
use crate::util::px;

/// More would be clutter.
const MAX: usize = 5;

#[derive(Clone, Debug, PartialEq)]
enum Act {
    /// Terminal in this folder, or where it starts by itself.
    Terminal(Option<String>),
    Folder(String),
    Key(VIRTUAL_KEY),
    Microphone,
    Workflow(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Button {
    /// Symbol, or initials of a workflow.
    pub face: String,
    pub symbol: bool,
    pub name: String,
    act: Act,
}

/// Apps by kind; the user can change them in `context.txt`.
const RULES: &[(&str, &str)] = &[
    ("developer", "code.exe, code - insiders.exe, cursor.exe, windsurf.exe, zed.exe, devenv.exe, rider64.exe, idea64.exe, pycharm64.exe, webstorm64.exe, clion64.exe, rustrover64.exe, goland64.exe, phpstorm64.exe, studio64.exe, eclipse.exe, sublime_text.exe, notepad++.exe"),
    ("media", "spotify.exe, vlc.exe, wmplayer.exe, microsoft.zunemusic, foobar2000.exe, itunes.exe, applemusic.exe, musicbee.exe, aimp.exe, tidal.exe, mpv.exe, mpc-hc64.exe"),
    ("calls", "ms-teams.exe, teams.exe, zoom.exe, webex.exe, slack.exe, discord.exe, skype.exe"),
];

#[derive(Clone, Default, Debug)]
struct Lists {
    developer: Vec<String>,
    media: Vec<String>,
    calls: Vec<String>,
}

fn list(value: &str) -> Vec<String> {
    value.split(',').map(|s| s.trim().to_lowercase()).filter(|s| !s.is_empty()).collect()
}

/// The built-in lists, replaced by the lines of the file.
fn parse(text: &str) -> Lists {
    let mut l = Lists::default();
    let lines = text.lines().map(str::trim).filter(|l| !l.starts_with('#')).filter_map(|l| l.split_once('='));
    for (key, value) in RULES.iter().copied().chain(lines) {
        match key.trim().to_ascii_lowercase().as_str() {
            "developer" => l.developer = list(value),
            "media" => l.media = list(value),
            "calls" => l.calls = list(value),
            _ => {}
        }
    }
    l
}

/// Open workspace: restored with Lightbar and not replaced by another since.
#[derive(Clone, Default, Debug)]
struct Space {
    name: String,
    /// Its first `folder` line.
    folder: Option<String>,
}

fn last_part(path: &str) -> &str {
    path.trim_end_matches('\\').rsplit('\\').next().unwrap_or(path)
}

fn initials(name: &str) -> String {
    name.split_whitespace().filter_map(|w| w.chars().next()).take(2).flat_map(char::to_uppercase).collect()
}

/// The rules. `app`: file name of the program, or the id of a Store app.
fn buttons(app: &str, s: &Settings, lists: &Lists, workflows: &[crate::workflow::Info], space: Option<&Space>) -> Vec<Button> {
    let app = app.to_lowercase();
    let is = |l: &[String]| !app.is_empty() && l.iter().any(|e| *e == app || (!e.ends_with(".exe") && app.contains(e.as_str())));
    let symbol = |face: &str, name: String, act| Button { face: face.into(), symbol: true, name, act };
    let mut v = Vec::new();
    let folder = space.and_then(|w| w.folder.as_deref());
    if s.context_media && is(&lists.media) {
        v.push(symbol("\u{E892}", t!("Vorheriger Titel", "Previous track").into(), Act::Key(VK_MEDIA_PREV_TRACK)));
        v.push(symbol("\u{E768}", t!("Wiedergabe oder Pause", "Play or pause").into(), Act::Key(VK_MEDIA_PLAY_PAUSE)));
        v.push(symbol("\u{E893}", t!("Nächster Titel", "Next track").into(), Act::Key(VK_MEDIA_NEXT_TRACK)));
    }
    if s.context_calls && is(&lists.calls) {
        v.push(symbol("\u{E720}", t!("Mikrofon stumm oder an", "Mute or unmute microphone").into(), Act::Microphone));
    }
    if s.context_dev && is(&lists.developer) {
        let name = folder.map_or_else(|| "Terminal".to_string(), |f| format!("Terminal: {}", last_part(f)));
        v.push(symbol("\u{E756}", name, Act::Terminal(folder.map(String::from))));
    }
    if let (true, Some(f)) = (s.context_workflows, folder) {
        v.push(symbol("\u{E838}", tf!("Projektordner: {}", "Project folder: {}", last_part(f)), Act::Folder(f.to_string())));
    }
    if s.context_workflows {
        let fits = |w: &&crate::workflow::Info| !w.needs_files && (w.is_for(&app) || space.is_some_and(|sp| w.workspace.eq_ignore_ascii_case(&sp.name)));
        v.extend(workflows.iter().filter(fits).map(|w| Button { face: initials(&w.name), symbol: false, name: format!("Workflow: {}", w.name), act: Act::Workflow(w.name.clone()) }));
    }
    v.truncate(MAX);
    v
}

// --------------------------------------------------------------- State

type Stamp = Vec<(std::ffi::OsString, Option<SystemTime>)>;

#[derive(Default)]
struct State {
    app: String,
    space: Option<Space>,
    lists: Lists,
    lists_stamp: Option<Option<SystemTime>>,
    workflows: Vec<crate::workflow::Info>,
    workflows_stamp: Option<Stamp>,
    buttons: Vec<Button>,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::default());
    /// Button under the mouse when it was pressed.
    static PRESSED: Cell<Option<Option<usize>>> = const { Cell::new(None) };
}

fn path() -> Option<std::path::PathBuf> {
    crate::util::data_dir().map(|d| d.join("context.txt"))
}

/// Names and times of the workflow files, from one look at the folder.
fn workflow_stamp() -> Stamp {
    let dir = crate::named::WORKFLOWS.dir().and_then(|d| std::fs::read_dir(d).ok());
    dir.into_iter().flatten().flatten().map(|e| (e.file_name(), e.metadata().ok().and_then(|m| m.modified().ok()))).collect()
}

/// Name of the program in front; the id for Store apps in a shared frame.
unsafe fn app_in_front(h: HWND) -> String {
    let exe = crate::bar::exe_of(h).unwrap_or_default();
    let name = last_part(&exe).to_string();
    if name == "applicationframehost.exe" {
        return crate::apps::window_app_id(h as _).unwrap_or_default();
    }
    name
}

/// Work out the buttons again. Returns whether they changed.
pub unsafe fn update() -> bool {
    let s = crate::settings::get();
    if !s.context_bar {
        return STATE.with(|st| st.try_borrow_mut().map(|mut st| !std::mem::take(&mut *st).buttons.is_empty()).unwrap_or(false));
    }
    let h = GetForegroundWindow();
    let mut pid = 0;
    GetWindowThreadProcessId(h, &mut pid);
    // Lightbar's own windows keep the context they were opened in.
    let app = if pid == windows_sys::Win32::System::Threading::GetCurrentProcessId() {
        None
    } else if h.is_null() || !crate::bar::is_task_window(h) {
        Some(String::new())
    } else {
        Some(app_in_front(h))
    };
    let lists_stamp = path().and_then(|p| std::fs::metadata(p).ok()).and_then(|m| m.modified().ok());
    let stamp = if s.context_workflows { workflow_stamp() } else { Stamp::new() };
    STATE.with(|st| {
        let Ok(mut st) = st.try_borrow_mut() else { return false };
        if let Some(app) = app {
            st.app = app;
        }
        if st.lists_stamp != Some(lists_stamp) {
            st.lists = parse(&path().and_then(|p| std::fs::read_to_string(p).ok()).unwrap_or_default());
            st.lists_stamp = Some(lists_stamp);
        }
        if st.workflows_stamp.as_ref() != Some(&stamp) {
            st.workflows = if stamp.is_empty() { Vec::new() } else { crate::workflow::infos(&[]) };
            st.workflows.retain(|w| !w.apps.is_empty() || !w.workspace.is_empty());
            st.workflows_stamp = Some(stamp);
        }
        let new = buttons(&st.app, &s, &st.lists, &st.workflows, st.space.as_ref());
        let changed = new != st.buttons;
        st.buttons = new;
        changed
    })
}

/// A workspace has been restored.
pub unsafe fn set_workspace(name: &str) {
    let space = Space { name: name.to_string(), folder: crate::workspace::first_folder(name) };
    STATE.with(|st| {
        if let Ok(mut st) = st.try_borrow_mut() {
            st.space = Some(space);
        }
    });
    crate::bar::context_changed();
}

pub fn current() -> Vec<Button> {
    STATE.with(|st| st.try_borrow().map(|st| st.buttons.clone()).unwrap_or_default())
}

pub fn count() -> usize {
    STATE.with(|st| st.try_borrow().map(|st| st.buttons.len()).unwrap_or(0))
}

pub fn name(i: usize) -> String {
    current().get(i).map(|b| b.name.clone()).unwrap_or_default()
}

/// The mouse button went down over `button` (or elsewhere on the bar).
pub fn pressed(button: Option<usize>) {
    PRESSED.set(Some(button));
}

/// Click or key press on a button. If the buttons changed between pressing and
/// releasing the mouse, nothing happens: another action is under it now.
pub unsafe fn run(i: usize) {
    if PRESSED.take().is_some_and(|p| p != Some(i)) {
        return;
    }
    let Some(b) = current().get(i).cloned() else { return };
    match b.act {
        Act::Terminal(folder) => {
            let home = || std::env::var("USERPROFILE").unwrap_or_default();
            if !crate::send::terminal(&folder.unwrap_or_else(home)) {
                crate::notice::show("Terminal", t!("Der Ordner ließ sich nicht öffnen", "The folder could not be opened"));
            }
        }
        // Never a file: opening a program would start it.
        Act::Folder(f) if std::path::Path::new(&f).is_dir() => crate::util::shell_open(&f, "", SW_SHOWNORMAL),
        Act::Folder(f) => crate::notice::show(&f, t!("Ordner nicht gefunden", "Folder not found")),
        Act::Key(vk) => crate::util::send_keys(&[(vk, false), (vk, true)]),
        Act::Microphone => match crate::status::mic_muted() {
            Some(muted) => {
                crate::status::set_mic_mute(!muted);
                crate::notice::show(t!("Mikrofon", "Microphone"), if muted { t!("Eingeschaltet", "On") } else { t!("Stumm", "Muted") });
            }
            None => crate::notice::show(t!("Mikrofon", "Microphone"), t!("Kein Mikrofon gefunden", "No microphone found")),
        },
        Act::Workflow(name) => crate::workflow::start_or_ask(&name),
    }
}

/// The set of buttons is about to change while the mouse is down.
pub fn forget_press() {
    if PRESSED.get().is_some() {
        PRESSED.set(Some(None));
    }
}

// -------------------------------------------------------------- Layout

/// Places for `n` buttons in the free space from `from` to `to` (along the
/// bar), at its end. Empty if they do not all fit with some space left.
pub fn places(n: usize, from: i32, to: i32, across: (i32, i32), vertical: bool, dpi: u32) -> Vec<RECT> {
    let (size, gap) = (px(dpi, 34), px(dpi, 10));
    let start = to - gap - size * n as i32;
    // Some free bar has to remain for its own menu and for dropping files.
    if n == 0 || start < from + px(dpi, 48) {
        return Vec::new();
    }
    (0..n as i32)
        .map(|i| {
            let a = start + i * size;
            if vertical {
                RECT { left: across.0, right: across.1, top: a, bottom: a + size }
            } else {
                RECT { left: a, right: a + size, top: across.0, bottom: across.1 }
            }
        })
        .collect()
}

// ---------------------------------------------------------------- Menu

const ID: usize = 1250;

fn switch(s: &mut Settings, i: usize) -> Option<&mut bool> {
    Some(match i {
        0 => &mut s.context_bar,
        1 => &mut s.context_dev,
        2 => &mut s.context_media,
        3 => &mut s.context_calls,
        4 => &mut s.context_workflows,
        5 => &mut s.context_drag,
        _ => return None,
    })
}

pub fn items(s: &Settings) -> Vec<crate::menus::Item<'static>> {
    use crate::menus::Item;
    let mut v = vec![Item::Check(ID, t!("Anzeigen", "Show"), s.context_bar)];
    if s.context_bar {
        v.push(Item::Check(ID + 1, t!("Terminal bei Entwickler-Apps", "Terminal for developer apps"), s.context_dev));
        v.push(Item::Check(ID + 2, t!("Mediensteuerung", "Media controls"), s.context_media));
        v.push(Item::Check(ID + 3, t!("Mikrofon bei Anrufen", "Microphone for call apps"), s.context_calls));
        v.push(Item::Check(ID + 4, t!("Workflows und Projektordner", "Workflows and project folder"), s.context_workflows));
    }
    v.push(Item::Sep);
    v.push(Item::Check(ID + 5, t!("Passende Apps beim Ziehen von Dateien hervorheben", "Highlight matching apps while dragging files"), s.context_drag));
    v.push(Item::Cmd(ID + 6, t!("Apps festlegen …", "Choose apps…")));
    v
}

/// Submenu of the bar's context menu.
pub fn menu(s: &Settings) -> crate::menus::Item<'static> {
    crate::menus::Item::Sub(t!("Kontext-Schaltflächen", "Contextual buttons"), items(s))
}

pub unsafe fn on_menu(id: usize) -> bool {
    let Some(i) = id.checked_sub(ID).filter(|i| *i <= 6) else { return false };
    if i == 6 {
        edit();
    } else {
        crate::settings::update(|s| {
            if let Some(b) = switch(s, i) {
                *b = !*b;
            }
        });
        crate::bar::context_changed();
    }
    true
}

unsafe fn edit() {
    let Some(p) = path() else { return };
    if !p.exists() {
        let mut s = String::from("# Apps with contextual buttons on the bar, separated by commas (file name of the program,\n# or part of the id of a Store app). A line that is removed goes back to the built-in list.\n# Workflows: write  for = program.exe  or  in_workspace = name  into the workflow.\n\n");
        for (key, value) in RULES {
            s.push_str(&format!("{key} = {value}\n"));
        }
        if crate::util::write_atomic(&p, s.as_bytes()).is_err() {
            return;
        }
    }
    crate::util::shell_open("notepad.exe", &format!("\"{}\"", p.display()), SW_SHOWNORMAL);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn acts(app: &str, s: &Settings, w: &[crate::workflow::Info], space: Option<&Space>) -> Vec<Act> {
        buttons(app, s, &parse(""), w, space).into_iter().map(|b| b.act).collect()
    }

    #[test]
    fn same_context_same_buttons() {
        let s = crate::settings::parse_text("");
        assert!(acts("notepad.exe", &s, &[], None).is_empty());
        assert!(acts("", &s, &[], None).is_empty());
        assert_eq!(acts("Code.exe", &s, &[], None), [Act::Terminal(None)]);
        assert_eq!(acts("spotify.exe", &s, &[], None).len(), 3);
        assert_eq!(acts("Microsoft.ZuneMusic_8wekyb3d8bbwe!Microsoft.ZuneMusic", &s, &[], None).len(), 3);
        assert_eq!(acts("ms-teams.exe", &s, &[], None), [Act::Microphone]);
        // Every kind can be switched off.
        let off = crate::settings::parse_text("context_dev=0\ncontext_media=0\ncontext_calls=0\ncontext_workflows=0\n");
        for a in ["code.exe", "spotify.exe", "zoom.exe"] {
            assert!(acts(a, &off, &[], None).is_empty());
        }
    }

    #[test]
    fn workspace_and_workflows_add_buttons() {
        let s = crate::settings::parse_text("");
        let w = |name: &str, app: &str, workspace: &str| crate::workflow::Info { name: name.into(), apps: vec![app.into()], workspace: workspace.into(), ..Default::default() };
        let flows = [w("Build", "code.exe", ""), w("Stand up", "x.exe", "Lightbar"), w("Other", "x.exe", "")];
        let space = Space { name: "Lightbar".into(), folder: Some("D:\\Projects\\Lightbar".into()) };
        let got = buttons("code.exe", &s, &parse(""), &flows, Some(&space));
        assert_eq!(got[0].act, Act::Terminal(Some("D:\\Projects\\Lightbar".into())));
        assert!(got[0].name.ends_with("Lightbar"));
        assert_eq!(got.iter().map(|b| b.face.as_str()).skip(2).collect::<Vec<_>>(), ["B", "SU"]);
        assert_eq!(acts("code.exe", &s, &flows, None).len(), 2);
        let many: Vec<_> = (0..9).map(|i| w(&format!("W{i}"), "code.exe", "")).collect();
        assert_eq!(acts("code.exe", &s, &many, Some(&space)).len(), MAX);
        // What needs files cannot be started by a button.
        assert!(acts("a.exe", &s, &[crate::workflow::Info { needs_files: true, ..w("F", "a.exe", "") }], None).is_empty());
    }

    #[test]
    fn user_lists_replace_the_built_in_ones() {
        let l = parse("# media = x.exe\ndeveloper = Vim.exe , emacs.exe\n");
        assert_eq!(l.developer, ["vim.exe", "emacs.exe"]);
        assert!(l.media.contains(&"spotify.exe".to_string()));
    }

    #[test]
    fn buttons_take_only_free_space() {
        let p = places(3, 500, 1000, (4, 44), false, 96);
        assert_eq!(p.len(), 3);
        assert!(p[0].left >= 548 && p[2].right == 990 && p[0].right == p[1].left);
        assert!(places(3, 860, 1000, (4, 44), false, 96).is_empty());
        assert!(places(0, 0, 1000, (4, 44), false, 96).is_empty());
        let v = places(2, 100, 600, (2, 46), true, 192);
        assert!(v[0].left == 2 && v[0].right == 46 && v[1].bottom == 580);
    }
}
