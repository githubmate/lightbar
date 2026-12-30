//! Workflows: a named list of steps, run one after the other
//! (`%APPDATA%\Lightbar\workflows\<name>.txt`).
//!
//! ```text
//! description = Everything for coding
//! app         = Visual Studio Code
//! folder      = D:\Projects\Lightbar
//! wait        = 2
//! place       = left | code.exe
//! ```
//!
//! - **Actions** are rows of `ACTIONS`: a key and a function that turns the
//!   value into a `Step`. A new action is a new row; reading, running,
//!   cancelling and reporting do not change.
//! - **Running**: one workflow at a time, on its own thread that ends with it.
//!   Whatever needs the UI thread goes there through `on_ui`. Between runs
//!   there is no thread, timer or cached file.
//! - **Safety**: a workflow only starts when the user starts it. A step with a
//!   `risk` (starting a program by its command line, closing windows) is shown
//!   and has to be confirmed before every run. The confirmed risks are compared
//!   with the file again at the start, so a change in between is not run.

use std::sync::{mpsc, Condvar, Mutex};
use std::time::{Duration, Instant};

use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::command::Action as Setting;
use crate::named::WORKFLOWS;
use crate::util::log;

/// One step, ready to run.
struct Step {
    /// What it does, for status and errors.
    label: String,
    /// Why the user has to confirm it.
    risk: Option<String>,
    run: Box<dyn Fn() -> Result<(), String> + Send>,
}

impl Step {
    fn new(label: String, run: impl Fn() -> Result<(), String> + Send + 'static) -> Step {
        Step { label, risk: None, run: Box::new(run) }
    }

    fn risky(mut self, risk: String) -> Step {
        self.risk = Some(risk);
        self
    }
}

struct ActionKind {
    key: &'static str,
    /// Value and explanation for the header of new files.
    help: &'static str,
    parse: fn(&str) -> Result<Step, String>,
}

const ACTIONS: &[ActionKind] = &[
    ActionKind { key: "app", help: "name in the Start menu          start an app", parse: app },
    ActionKind { key: "folder", help: "D:\\Projects                     open a folder", parse: folder },
    ActionKind { key: "file", help: "D:\\Notes\\todo.docx              open a file with its app", parse: file },
    ActionKind { key: "open_with", help: "Paint | {files}                 open files with an app", parse: open_with },
    ActionKind { key: "terminal", help: "{folder}                        open a terminal in a folder", parse: terminal },
    ActionKind { key: "url", help: "https://example.com             open an address in the browser", parse: url },
    ActionKind { key: "settings", help: "quiethours                      open a page of Windows Settings", parse: settings_page },
    ActionKind { key: "workspace", help: "name                            restore a saved workspace", parse: workspace },
    ActionKind { key: "place", help: "left | code.exe                 place a window (as in workspaces)", parse: place },
    ActionKind { key: "minimize", help: "all  or  notepad.exe            minimise windows", parse: minimize },
    ActionKind { key: "close", help: "notepad.exe                     close windows (asks before running)", parse: close },
    ActionKind { key: "run", help: "wt.exe -d D:\\Projects            run a command line (asks before running)", parse: run_command },
    ActionKind { key: "wait", help: "2                               wait, in seconds", parse: wait },
    ActionKind { key: "volume", help: "30                              in %", parse: |v| percent(v).map(|n| setting(Setting::Volume(n))) },
    ActionKind { key: "brightness", help: "70                              in %, built-in display", parse: |v| percent(v).map(|n| setting(Setting::Brightness(n))) },
    ActionKind { key: "mute", help: "on / off", parse: |v| on_off(v).map(|b| setting(Setting::Mute(b))) },
    ActionKind { key: "microphone", help: "on / off", parse: |v| on_off(v).map(|b| setting(Setting::MicMute(!b))) },
    ActionKind { key: "night_light", help: "on / off", parse: |v| on_off(v).map(|b| setting(Setting::NightLight(b))) },
    ActionKind { key: "power_mode", help: "efficiency / balanced / performance", parse: power_mode },
    ActionKind { key: "keep_awake", help: "on / off", parse: |v| on_off(v).map(|b| setting(Setting::Awake(if b { crate::awake::ID_FOREVER } else { crate::awake::ID_OFF }))) },
    ActionKind { key: "hide_taskbar", help: "on / off                        hide the taskbar automatically", parse: |v| on_off(v).map(|b| setting(Setting::Autohide(b))) },
    ActionKind { key: "presentation", help: "on / off                        hide personal things in Lightbar", parse: |v| on_off(v).map(|b| setting(Setting::Presentation(b))) },
    ActionKind { key: "desktop", help: "2                               switch desktop (shell mode only)", parse: desktop },
    ActionKind { key: "note", help: "text                            show a note", parse: note },
];

// ------------------------------------------------------------- Actions

fn percent(v: &str) -> Result<u8, String> {
    v.trim_end_matches('%').trim().parse().ok().filter(|n| *n <= 100).ok_or_else(|| t!("Zahl von 0 bis 100 erwartet", "expected a number from 0 to 100").into())
}

fn on_off(v: &str) -> Result<bool, String> {
    match v.to_ascii_lowercase().as_str() {
        "on" => Ok(true),
        "off" => Ok(false),
        _ => Err(t!("„on“ oder „off“ erwartet", "expected on or off").into()),
    }
}

/// A value the Command Center can set as well: same code, same messages.
fn setting(a: Setting) -> Step {
    let label = match &a {
        Setting::Volume(n) => tf!("Lautstärke {} %", "Volume {} %", n),
        Setting::Brightness(n) => tf!("Helligkeit {} %", "Brightness {} %", n),
        Setting::Mute(_) => t!("Ton", "Sound").into(),
        Setting::MicMute(_) => t!("Mikrofon", "Microphone").into(),
        Setting::NightLight(_) => t!("Nachtlicht", "Night light").into(),
        Setting::PowerMode(m) => m.label().into(),
        Setting::Awake(_) => t!("Wach halten", "Keep awake").into(),
        Setting::Autohide(_) => t!("Leiste ausblenden", "Hide the taskbar").into(),
        _ => t!("Präsentationsmodus", "Presentation mode").into(),
    };
    Step::new(label, move || {
        let a = a.clone();
        on_ui(move || unsafe { crate::command::set(&a) })?
    })
}

fn power_mode(v: &str) -> Result<Step, String> {
    use crate::qsys::PowerMode::*;
    let m = match v.to_ascii_lowercase().as_str() {
        "efficiency" => Efficiency,
        "balanced" => Balanced,
        "performance" => Performance,
        _ => return Err(t!("„efficiency“, „balanced“ oder „performance“ erwartet", "expected efficiency, balanced or performance").into()),
    };
    Ok(setting(Setting::PowerMode(m)))
}

fn app(v: &str) -> Result<Step, String> {
    let name = v.to_string();
    Ok(Step::new(name.clone(), move || {
        let wanted = name.clone();
        // The catalog lives on the UI thread.
        on_ui(move || unsafe {
            let apps = crate::start::app_snapshot();
            let id = find_app(apps.iter().map(|a| (a.id.as_str(), a.lower.as_str())), &wanted);
            if let Some(id) = &id {
                crate::start::launch_app(id);
            }
            crate::start::release_later();
            id.map(|_| ()).ok_or_else(|| t!("App nicht gefunden", "app not found").to_string())
        })?
    }))
}

/// Id of the app called `wanted`: its exact name or id, else the only app whose
/// name contains it. Never a guess between several.
fn find_app<'a>(apps: impl Iterator<Item = (&'a str, &'a str)> + Clone, wanted: &str) -> Option<String> {
    let w = wanted.to_lowercase();
    if let Some((id, _)) = apps.clone().find(|(id, name)| *name == w || id.to_lowercase() == w) {
        return Some(id.to_string());
    }
    let mut partly = apps.filter(|(_, name)| name.contains(&w) && !name.contains("uninstall") && !name.contains("deinstall"));
    let (id, _) = partly.next()?;
    partly.next().is_none().then(|| id.to_string())
}

fn open(target: &str) -> Result<(), String> {
    unsafe { crate::util::shell_exec("open", target, "") }.then_some(()).ok_or_else(|| t!("ließ sich nicht öffnen", "could not be opened").into())
}

fn folder(v: &str) -> Result<Step, String> {
    let path = v.trim_matches('"').to_string();
    Ok(Step::new(path.clone(), move || {
        // Never a file: opening a program would start it.
        if !std::path::Path::new(&path).is_dir() {
            return Err(t!("Ordner nicht gefunden", "folder not found").into());
        }
        open(&path)
    }))
}

/// `Paint | "C:\a.png" "C:\b.png"`, or one path without quotes.
fn open_with(v: &str) -> Result<Step, String> {
    let (app, files) = v.split_once('|').ok_or(t!("„App | Dateien“ erwartet", "expected app | files"))?;
    let (app, files) = (app.trim().to_string(), files.trim());
    let paths: Vec<String> = if files.contains('"') { files.split('"').map(str::trim).filter(|s| !s.is_empty()).map(String::from).collect() } else { vec![files.to_string()] };
    if app.is_empty() || files.is_empty() {
        return Err(t!("„App | Dateien“ erwartet", "expected app | files").into());
    }
    let label = tf!("Mit {} öffnen", "Open with {}", app);
    // A script opened with its interpreter would run.
    let risk = paths.iter().find(|p| crate::send::kind(p) != "folder" && runs_code(p)).map(|p| tf!("öffnet {} mit {}", "opens {} with {}", p, app));
    let step = Step::new(label, move || {
        if let Some(p) = paths.iter().find(|p| !std::path::Path::new(p).exists()) {
            return Err(tf!("{} nicht gefunden", "{} not found", p));
        }
        let (app, paths) = (app.clone(), paths.clone());
        on_ui(move || unsafe {
            let apps = crate::start::app_snapshot();
            let id = find_app(apps.iter().map(|a| (a.id.as_str(), a.lower.as_str())), &app);
            crate::start::release_later();
            let id = id.ok_or_else(|| t!("App nicht gefunden", "app not found").to_string())?;
            crate::send::open_with(&crate::send::Target::App(id), &paths).then_some(()).ok_or_else(|| t!("Die App nimmt keine Dateien an", "the app does not take files").to_string())
        })?
    });
    Ok(match risk {
        Some(r) => step.risky(r),
        None => step,
    })
}

fn terminal(v: &str) -> Result<Step, String> {
    let path = v.trim_matches('"').to_string();
    Ok(Step::new(format!("Terminal: {path}"), move || crate::send::terminal(&path).then_some(()).ok_or_else(|| t!("Ordner nicht gefunden", "folder not found").into())))
}

/// File types that run something when they are opened.
fn runs_code(path: &str) -> bool {
    use windows_sys::Win32::UI::Shell::AssocIsDangerous;
    let Some(ext) = std::path::Path::new(path).extension().map(|e| format!(".{}", e.to_string_lossy().to_lowercase())) else { return true };
    // The usual ones by name, too, whatever Windows' list says.
    [".exe", ".com", ".bat", ".cmd", ".ps1", ".vbs", ".js", ".wsf", ".msi", ".msix", ".appx", ".scr", ".hta", ".reg", ".lnk", ".url", ".pif", ".py", ".jar"].contains(&ext.as_str())
        || unsafe { AssocIsDangerous(crate::util::w16(&ext).as_ptr()) != 0 }
}

fn file(v: &str) -> Result<Step, String> {
    let path = v.trim_matches('"').to_string();
    let target = path.clone();
    let step = Step::new(path.clone(), move || {
        if !std::path::Path::new(&target).is_file() {
            return Err(t!("Datei nicht gefunden", "file not found").into());
        }
        open(&target)
    });
    Ok(if runs_code(&path) { step.risky(tf!("startet {}", "runs {}", path)) } else { step })
}

fn url(v: &str) -> Result<Step, String> {
    let u = crate::ai_tools::check_url(v)?;
    Ok(Step::new(u.clone(), move || open(&u)))
}

fn settings_page(v: &str) -> Result<Step, String> {
    let page = v.trim_start_matches("ms-settings:").to_ascii_lowercase();
    if !page.chars().all(|c| c.is_ascii_alphanumeric() || "-_".contains(c)) {
        return Err(t!("unbekannte Einstellungsseite", "unknown settings page").into());
    }
    let uri = format!("ms-settings:{page}");
    Ok(Step::new(uri.clone(), move || open(&uri)))
}

fn workspace(v: &str) -> Result<Step, String> {
    let name = crate::named::valid_name(v)?;
    Ok(Step::new(name.clone(), move || {
        let Some((out, _)) = (unsafe { crate::workspace::restore_now(&name, &cancelled) })? else { return Ok(()) };
        let opened = name.clone();
        on_ui(move || unsafe { crate::workspace::opened(&opened) })?;
        if out.missing.is_empty() {
            Ok(())
        } else {
            Err(tf!("nicht geöffnet: {}", "not opened: {}", out.missing.join(", ")))
        }
    }))
}

fn exe_name(v: &str) -> Result<String, String> {
    let e = v.trim().to_ascii_lowercase();
    if e.len() > 4 && e.ends_with(".exe") && !e.contains(['\\', '/', ':', '*', '?', '"']) {
        Ok(e)
    } else {
        Err(t!("Programmname wie notepad.exe erwartet", "expected a program name like notepad.exe").into())
    }
}

fn place(v: &str) -> Result<Step, String> {
    let (target, exe) = v.split_once('|').ok_or(t!("„Platz | programm.exe“ erwartet", "expected place | program.exe"))?;
    let (target, exe) = (target.trim().to_string(), exe_name(exe)?);
    if !crate::workspace::valid_target(&target) {
        return Err(t!("unbekannter Platz", "unknown place").into());
    }
    Ok(Step::new(format!("{exe} {target}"), move || unsafe { crate::workspace::place_window(&target, &exe, &cancelled) }))
}

fn minimize(v: &str) -> Result<Step, String> {
    let exe = if v.eq_ignore_ascii_case("all") { None } else { Some(exe_name(v)?) };
    Ok(Step::new(tf!("{} minimieren", "Minimise {}", v), move || unsafe {
        let list = match &exe {
            Some(e) => crate::workspace::windows_of(e, &[]),
            None => crate::vdesk::visible_windows(),
        };
        for h in list {
            if IsWindowVisible(h) != 0 && IsIconic(h) == 0 {
                ShowWindowAsync(h, SW_SHOWMINNOACTIVE);
            }
        }
        Ok(())
    }))
}

fn close(v: &str) -> Result<Step, String> {
    let exe = exe_name(v)?;
    let risk = tf!("schließt {}", "closes {}", exe);
    Ok(Step::new(tf!("{} schließen", "Close {}", exe), move || unsafe {
        // Like the X of the window: the program can still ask to save.
        for h in crate::workspace::windows_of(&exe, &[]) {
            PostMessageW(h, WM_CLOSE, 0, 0);
        }
        Ok(())
    })
    .risky(risk))
}

fn run_command(v: &str) -> Result<Step, String> {
    let cmd = v.to_string();
    let risk = tf!("startet {}", "runs {}", cmd);
    Ok(Step::new(cmd.clone(), move || unsafe { crate::startup::run_command(&cmd) }.then_some(()).ok_or_else(|| t!("ließ sich nicht starten", "could not be started").into())).risky(risk))
}

fn wait(v: &str) -> Result<Step, String> {
    let s: f32 = v.trim_end_matches('s').trim().parse().ok().filter(|s| (0.0..=600.0).contains(s)).ok_or(t!("Sekunden von 0 bis 600 erwartet", "expected 0 to 600 seconds"))?;
    Ok(Step::new(tf!("{} s warten", "Wait {} s", s), move || {
        pause(Duration::from_secs_f32(s));
        Ok(())
    }))
}

fn desktop(v: &str) -> Result<Step, String> {
    let n: usize = v.parse().ok().filter(|n| (1..=crate::vdesk::MAX).contains(n)).ok_or(t!("Nummer eines Desktops erwartet", "expected the number of a desktop"))?;
    Ok(Step::new(format!("Desktop {n}"), move || {
        if !crate::shellmode::active() {
            return Err(t!("eigene Desktops gibt es nur im Shell-Modus", "Lightbar's desktops exist only in shell mode").into());
        }
        on_ui(move || unsafe {
            crate::vdesk::ensure_count(n);
            crate::vdesk::switch_to(n - 1);
        })
    }))
}

fn note(v: &str) -> Result<Step, String> {
    let s = v.to_string();
    Ok(Step::new(s.clone(), move || {
        let s = s.clone();
        on_ui(move || unsafe { crate::notice::show("Lightbar", &s) })
    }))
}

// ---------------------------------------------------------------- File

#[derive(Default)]
struct Workflow {
    steps: Vec<Step>,
    /// Stop at the first step that fails (`on_error = stop`).
    stop: bool,
    errors: Vec<String>,
    info: Info,
}

impl Workflow {
    fn risks(&self) -> Vec<String> {
        self.steps.iter().filter_map(|s| s.risk.clone()).collect()
    }
}

/// Put the files a workflow was started with into a value: `{files}` all of
/// them in quotes, `{file}` the first, `{folder}` its folder. In a command line
/// every path is quoted.
fn insert(key: &str, value: &str, files: &[String]) -> String {
    let first = files.first().cloned().unwrap_or_default();
    let mut out = value.to_string();
    for (name, path) in [("{file}", first.clone()), ("{folder}", crate::send::folder_of(&first))] {
        if key == "run" {
            let quoted = crate::send::quote(&[path]);
            out = out.replace(&format!("\"{name}\""), name).replace(name, &quoted);
        } else {
            out = out.replace(name, &path);
        }
    }
    out.replace("{files}", &crate::send::quote(files))
}

fn takes_placeholders(key: &str, value: &str) -> bool {
    ["folder", "file", "open_with", "terminal", "run"].contains(&key) && ["{file}", "{files}", "{folder}"].iter().any(|p| value.contains(p))
}

fn parse(text: &str, files: &[String]) -> Workflow {
    let mut w = Workflow::default();
    for (i, line) in text.trim_start_matches('\u{feff}').lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut error = |e: String| w.errors.push(tf!("Zeile {}: {}", "line {}: {}", i + 1, e));
        let Some((key, value)) = line.split_once('=').map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim())) else {
            error(t!("„=“ fehlt", "\"=\" is missing").into());
            continue;
        };
        match key.as_str() {
            "description" => w.info.description = value.to_string(),
            "for" => w.info.apps = value.to_ascii_lowercase().split([',', ' ']).filter(|s| !s.is_empty()).map(String::from).collect(),
            "in_workspace" => w.info.workspace = value.to_string(),
            "files" => {
                w.info.needs_files = true;
                w.info.kinds = value.to_ascii_lowercase().split([',', ' ']).filter(|s| !s.is_empty() && *s != "any").map(String::from).collect();
                if w.info.kinds.iter().any(|k| k != "folder" && !k.starts_with('.')) {
                    error(t!("„any“, „folder“ oder Endungen wie .png erwartet", "expected any, folder or extensions like .png").into());
                }
            }
            "on_error" => match value.to_ascii_lowercase().as_str() {
                "stop" => w.stop = true,
                "continue" => w.stop = false,
                _ => error(t!("„stop“ oder „continue“ erwartet", "expected stop or continue").into()),
            },
            _ => match ACTIONS.iter().find(|a| a.key == key) {
                None => error(tf!("unbekannte Aktion „{}“", "unknown action \"{}\"", key)),
                Some(_) if value.is_empty() => error(t!("Wert fehlt", "value is missing").into()),
                Some(_) if takes_placeholders(&key, value) && files.is_empty() => {
                    w.info.needs_files = true;
                    w.steps.push(Step::new(value.to_string(), || Err(needs_files())));
                }
                Some(a) => match (a.parse)(&if takes_placeholders(&key, value) { w.info.needs_files = true; insert(&key, value, files) } else { value.to_string() }) {
                    Ok(s) => w.steps.push(s),
                    Err(e) => error(e),
                },
            },
        }
    }
    w
}

fn needs_files() -> String {
    t!("Dieser Workflow braucht Dateien: auf eine freie Stelle der Leiste ziehen, oder kopieren und „Kopierte Dateien senden“ wählen", "This workflow needs files: drop them on a free part of the bar, or copy them and choose \"Send copied files\"").into()
}

fn load(name: &str, files: &[String]) -> Result<Workflow, String> {
    let text = WORKFLOWS.file(name).and_then(|p| std::fs::read_to_string(p).ok()).ok_or_else(|| crate::named::gone(name))?;
    Ok(parse(&text, files))
}

/// What the Command Center shows.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Info {
    pub name: String,
    pub description: String,
    /// What has to be confirmed before it runs.
    pub risks: Vec<String>,
    /// Programs it belongs to (`for = code.exe`).
    pub apps: Vec<String>,
    /// Works on files; `kinds` empty = any (`files = .png .jpg`, `folder`).
    pub needs_files: bool,
    pub kinds: Vec<String>,
    /// Shown on the bar while this workspace is open (`in_workspace = name`).
    pub workspace: String,
}

impl Info {
    /// Can it be started with files of these kinds?
    pub fn takes(&self, kinds: &[String]) -> bool {
        self.needs_files && !kinds.is_empty() && (self.kinds.is_empty() || kinds.iter().all(|k| self.kinds.contains(k)))
    }

    /// Does it belong to this program (path or file name)?
    pub fn is_for(&self, exe: &str) -> bool {
        let exe = exe.rsplit('\\').next().unwrap_or(exe).to_ascii_lowercase();
        !exe.is_empty() && self.apps.contains(&exe)
    }
}

/// All workflows, with what has to be confirmed for these files.
pub fn infos(files: &[String]) -> Vec<Info> {
    WORKFLOWS
        .all()
        .into_iter()
        .filter_map(|name| {
            let w = load(&name, files).ok()?;
            Some(Info { risks: w.risks(), name, ..w.info })
        })
        .collect()
}

// ------------------------------------------------------------- Running

struct Running {
    name: String,
    step: usize,
    total: usize,
    label: String,
}

static RUNNING: Mutex<Option<Running>> = Mutex::new(None);
/// Set to stop; the condition wakes a waiting step at once.
static CANCEL: (Mutex<bool>, Condvar) = (Mutex::new(false), Condvar::new());

fn cancelled() -> bool {
    CANCEL.0.lock().map(|c| *c).unwrap_or(true)
}

/// Wait, unless the workflow is cancelled.
fn pause(d: Duration) {
    let end = Instant::now() + d;
    let Ok(mut c) = CANCEL.0.lock() else { return };
    while !*c {
        let Some(left) = end.checked_duration_since(Instant::now()).filter(|l| !l.is_zero()) else { return };
        match CANCEL.1.wait_timeout(c, left) {
            Ok((guard, _)) => c = guard,
            Err(_) => return,
        }
    }
}

/// "Coding: step 2 of 5 (Visual Studio Code)" while a workflow runs.
pub fn status() -> Option<String> {
    RUNNING.lock().ok()?.as_ref().map(|r| tf!("{}: Schritt {} von {} ({})", "{}: step {} of {} ({})", r.name, r.step, r.total, r.label))
}

/// Stop the running workflow after the current step.
pub fn cancel() {
    if let Ok(mut c) = CANCEL.0.lock() {
        *c = true;
    }
    CANCEL.1.notify_all();
}

type Call = Box<dyn FnOnce() + Send>;
static CALLS: Mutex<Vec<Call>> = Mutex::new(Vec::new());

/// `WM_BAR_CALL`: carry out what a workflow handed to the UI thread.
pub fn run_calls() {
    let calls = CALLS.lock().map(|mut c| std::mem::take(&mut *c)).unwrap_or_default();
    for c in calls {
        c();
    }
}

/// Run `f` on the UI thread soon.
pub fn later(f: impl FnOnce() + 'static) {
    thread_local! {
        static SOON: std::cell::RefCell<Vec<Box<dyn FnOnce()>>> = const { std::cell::RefCell::new(Vec::new()) };
    }
    // Only for callers that are on the UI thread already: `f` need not be `Send`.
    SOON.with(|s| s.borrow_mut().push(Box::new(f)));
    if let Ok(mut c) = CALLS.lock() {
        c.push(Box::new(|| {
            for f in SOON.with(|s| std::mem::take(&mut *s.borrow_mut())) {
                f();
            }
        }));
    }
    unsafe { PostMessageW(crate::bar::hwnd(), crate::bar::WM_BAR_CALL, 0, 0) };
}

/// Run `f` on the UI thread without waiting for it.
pub fn post_ui(f: impl FnOnce() + Send + 'static) {
    if let Ok(mut c) = CALLS.lock() {
        c.push(Box::new(f));
    }
    unsafe { PostMessageW(crate::bar::hwnd(), crate::bar::WM_BAR_CALL, 0, 0) };
}

/// Run `f` on the UI thread and wait for it. The UI thread never waits for a
/// workflow, so this cannot deadlock.
fn on_ui<R: Send + 'static>(f: impl FnOnce() -> R + Send + 'static) -> Result<R, String> {
    let (tx, rx) = mpsc::channel();
    if let Ok(mut c) = CALLS.lock() {
        c.push(Box::new(move || {
            let _ = tx.send(f());
        }));
    }
    unsafe { PostMessageW(crate::bar::hwnd(), crate::bar::WM_BAR_CALL, 0, 0) };
    rx.recv_timeout(Duration::from_secs(10)).map_err(|_| t!("Lightbar antwortet nicht", "Lightbar does not respond").into())
}

/// Start from the bar menu or a shortcut. If something has to be confirmed,
/// the Command Center opens with the workflow and asks.
pub unsafe fn start_or_ask(name: &str) {
    let result = load(name, &[]).and_then(|w| {
        if w.risks().is_empty() || w.info.needs_files {
            return start(name, &[], &[]);
        }
        crate::command::open_with(&format!("workflow {name}"));
        Ok(())
    });
    if let Err(e) = result {
        crate::notice::show(name, &e);
    }
}

/// Start a workflow, with files if it works on some. `confirmed`: the risks
/// the user has agreed to.
pub fn start(name: &str, confirmed: &[String], files: &[String]) -> Result<(), String> {
    let w = load(name, files)?;
    if w.info.needs_files && files.is_empty() {
        return Err(needs_files());
    }
    if w.risks() != confirmed {
        return Err(t!("Der Workflow wurde geändert, bitte noch einmal starten", "The workflow has changed, please start it again").into());
    }
    if w.stop && !w.errors.is_empty() {
        return Err(tf!("Nicht gestartet, {}", "Not started, {}", w.errors.join(" · ")));
    }
    if w.steps.is_empty() {
        return Err(t!("Dieser Workflow hat noch keine Schritte", "This workflow has no steps yet").into());
    }
    {
        let mut r = RUNNING.lock().map_err(|e| e.to_string())?;
        if let Some(r) = r.as_ref() {
            return Err(tf!("„{}“ läuft noch", "\"{}\" is still running", r.name));
        }
        *r = Some(Running { name: name.to_string(), step: 1, total: w.steps.len(), label: w.steps[0].label.clone() });
    }
    if let Ok(mut c) = CANCEL.0.lock() {
        *c = false;
    }
    let name = name.to_string();
    std::thread::spawn(move || {
        let _com = crate::util::ComGuard::sta();
        let text = run(&w, |i, label| {
            if let Some(r) = RUNNING.lock().ok().as_mut().and_then(|r| r.as_mut()) {
                r.step = i + 1;
                r.label = label.to_string();
            }
        });
        if let Ok(mut r) = RUNNING.lock() {
            *r = None;
        }
        let _ = on_ui(move || unsafe { crate::notice::show(&name, &text) });
    });
    Ok(())
}

/// Run the steps in order; returns the summary.
fn run(w: &Workflow, progress: impl Fn(usize, &str)) -> String {
    let mut problems = w.errors.clone();
    let (mut done, mut stopped) = (0, false);
    for (i, s) in w.steps.iter().enumerate() {
        if cancelled() {
            stopped = true;
            break;
        }
        progress(i, &s.label);
        match (s.run)() {
            // A step that was cut short does not count.
            Ok(()) if cancelled() => {
                stopped = true;
                break;
            }
            Ok(()) => done += 1,
            Err(e) => {
                problems.push(format!("{}: {e}", s.label));
                if w.stop {
                    stopped = true;
                    break;
                }
            }
        }
    }
    log(&format!("Workflow: {done} von {} Schritten, {} Probleme", w.steps.len(), problems.len()));
    let mut text = if stopped {
        tf!("Angehalten nach {} von {} Schritten", "Stopped after {} of {} steps", done, w.steps.len())
    } else {
        tf!("{} von {} Schritten erledigt", "{} of {} steps done", done, w.steps.len())
    };
    if !problems.is_empty() {
        text.push_str(" · ");
        text.push_str(&problems[..problems.len().min(3)].join(" · "));
    }
    text
}

// ----------------------------------------------------------- New files

fn header() -> String {
    let mut s = String::from("# Lightbar workflow. One step per line, run from top to bottom: action = value\n# Run it from the Command Center (workflow <name>) or the bar menu.\n# Shortcut: a line like  workflow <name> = Win+Alt+F2  in shortcuts.txt\n#\n");
    for a in ACTIONS {
        s.push_str(&format!("#   {:<12} = {}\n", a.key, a.help));
    }
    s.push_str("#\n# To work on files dropped on the bar or copied in File Explorer, write {files}, {file} (the first)\n# or {folder} (its folder) in open_with, terminal, folder, file or run.\n#\n#   files        = any, folder or .png .jpg: offered only for these\n#   for          = code.exe: in the right-click menu of this app, and on the bar while it is in front\n#   in_workspace = name: on the bar while this workspace is open\n#   description  = shown in the Command Center\n#   on_error     = stop / continue (default: continue)\n\n");
    s
}

/// Create an empty workflow and open it in Notepad.
pub unsafe fn create(name: &str) -> Result<String, String> {
    let name = crate::named::valid_name(name)?;
    write_new(&name, "description = \n")?;
    WORKFLOWS.edit(&name);
    Ok(name)
}

/// Never replaces an existing file.
fn write_new(name: &str, body: &str) -> Result<(), String> {
    let failed = || t!("Der Workflow ließ sich nicht speichern", "The workflow could not be saved").to_string();
    let path = WORKFLOWS.file(name).ok_or_else(failed)?;
    if path.exists() {
        return Err(tf!("„{}“ gibt es schon", "\"{}\" already exists", name));
    }
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d).map_err(|_| failed())?;
    }
    crate::util::write_atomic(&path, (header() + body).as_bytes()).map_err(|_| failed())
}

/// Starting points, meant to be edited. Windows has no public interface to
/// switch Do Not Disturb, so they open its page in Settings.
const EXAMPLES: &[(&str, &str)] = &[
    (
        "Coding Mode",
        "description = Editor and terminal side by side\n\
         app = Visual Studio Code\n\
         app = Terminal\n\
         # folder = D:\\Projects\\MyProject\n\
         # url = https://github.com\n\
         place = left | code.exe\n\
         place = right | windowsterminal.exe\n",
    ),
    (
        "Open Project",
        "description = Folder with editor and terminal\n\
         files = folder\n\
         for = code.exe\n\
         folder = {folder}\n\
         open_with = Visual Studio Code | {folder}\n\
         terminal = {folder}\n",
    ),
    (
        "Meeting Mode",
        "description = Teams, calendar and Do Not Disturb\n\
         app = Microsoft Teams\n\
         url = https://outlook.office.com/calendar\n\
         volume = 50\n\
         # Windows lets only you switch Do Not Disturb: this opens its page.\n\
         settings = quiethours\n",
    ),
    (
        "Focus Mode",
        "description = Clear the screen and hide the taskbar\n\
         minimize = all\n\
         hide_taskbar = on\n\
         mute = on\n\
         # app = Word\n",
    ),
    (
        "Focus Mode off",
        "description = Show the taskbar again\n\
         hide_taskbar = off\n\
         mute = off\n",
    ),
];

/// Add the examples that do not exist yet; returns how many.
pub fn add_examples() -> usize {
    EXAMPLES.iter().filter(|(name, body)| write_new(name, body).is_ok()).count()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    /// `CANCEL` is shared by the tests that run something.
    static ONE: Mutex<()> = Mutex::new(());

    fn step(label: &str, count: &Arc<AtomicUsize>, result: Result<(), String>) -> Step {
        let count = count.clone();
        Step::new(label.into(), move || {
            count.fetch_add(1, Ordering::Relaxed);
            result.clone()
        })
    }

    #[test]
    fn file_is_read_with_errors_by_line() {
        let w = parse("\u{feff}# c\ndescription = Test it\nurl = https://example.com/?a=b\nURL = file:///c:/x.exe\nvolume = 130\nwait = 1.5\nnonsense\nfly = 3\nmute =\nmute = maybe\nplace = left | code.exe\nplace = nowhere | code.exe\non_error = stop\n", &[]);
        assert_eq!(w.info.description, "Test it");
        assert_eq!(w.steps.len(), 3);
        assert_eq!(w.steps[0].label, "https://example.com/?a=b");
        assert!(w.stop);
        assert_eq!(w.errors.len(), 7, "{:?}", w.errors);
        assert!(w.errors[0].contains('4'));
    }

    #[test]
    fn programs_and_closing_need_confirmation() {
        let risks = |t: &str| {
            let w = parse(t, &[]);
            assert!(w.errors.is_empty(), "{:?}", w.errors);
            w.risks().len()
        };
        for t in ["run = cmd /c del x", "close = notepad.exe", "file = C:\\a\\setup.exe", "file = C:\\a\\x.PS1", "file = \"C:\\a\\x.lnk\"", "file = C:\\a\\noextension"] {
            assert_eq!(risks(t), 1, "{t}");
        }
        for t in ["app = Paint", "folder = C:\\Windows", "url = https://example.com", "file = C:\\a\\notes.txt", "volume = 3", "minimize = all", "settings = quiethours"] {
            assert_eq!(risks(t), 0, "{t}");
        }
        assert!(!parse("close = *.exe", &[]).errors.is_empty());
        assert!(!parse("settings = display&calc", &[]).errors.is_empty());
    }

    #[test]
    fn examples_and_header_are_valid() {
        assert!(parse(&header(), &[]).errors.is_empty() && parse(&header(), &[]).steps.is_empty());
        for (name, body) in EXAMPLES {
            let w = parse(body, &[]);
            assert!(w.errors.is_empty(), "{name}: {:?}", w.errors);
            assert!(!w.steps.is_empty() && !w.info.description.is_empty() && w.risks().is_empty());
            assert!(crate::named::valid_name(name).is_ok());
        }
    }

    #[test]
    fn files_are_put_into_the_steps() {
        let files = ["\\\\s\\d\\a b.txt".to_string(), "\\\\s\\d\\c.txt".to_string()];
        assert_eq!(insert("run", "x.exe {file} -d \"{folder}\"", &files), "x.exe \"\\\\s\\d\\a b.txt\" -d \"\\\\s\\d\\.\"");
        assert_eq!(insert("open_with", "Paint | {files}", &files), "Paint | \"\\\\s\\d\\a b.txt\" \"\\\\s\\d\\c.txt\"");
        let text = "files = .txt\nopen_with = Paint | {files}\nrun = x.exe {file}\nfor = Code.exe\n";
        let w = parse(text, &files);
        assert!(w.errors.is_empty(), "{:?}", w.errors);
        // The command line is confirmed with the real names in it.
        assert_eq!(w.risks().len(), 1);
        assert!(w.risks()[0].contains("a b.txt"));
        assert!(w.info.takes(&[".txt".into()]) && !w.info.takes(&[".txt".into(), ".png".into()]) && !w.info.takes(&[]));
        assert!(w.info.is_for("c:\\x\\code.exe") && !w.info.is_for("x.exe") && !w.info.is_for(""));
        // A script is confirmed even if it is only opened.
        assert_eq!(parse("open_with = Paint | {file}", &["\\\\s\\d\\a.ps1".into()]).risks().len(), 1);
        // Without files it can be listed but not run.
        let w = parse(text, &[]);
        assert!(w.info.needs_files && w.errors.is_empty() && (w.steps[0].run)().is_err());
        assert!(!parse("files = png", &[]).errors.is_empty());
    }

    #[test]
    fn errors_continue_or_stop() {
        let _one = ONE.lock();
        *CANCEL.0.lock().unwrap() = false;
        let n = Arc::new(AtomicUsize::new(0));
        let steps = || vec![step("a", &n, Ok(())), step("b", &n, Err("broken".into())), step("c", &n, Ok(()))];
        let text = run(&Workflow { steps: steps(), ..Default::default() }, |_, _| {});
        assert_eq!(n.swap(0, Ordering::Relaxed), 3);
        assert!(text.contains("b: broken"), "{text}");
        run(&Workflow { steps: steps(), stop: true, ..Default::default() }, |_, _| {});
        assert_eq!(n.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn cancelling_ends_a_wait_at_once() {
        let _one = ONE.lock();
        *CANCEL.0.lock().unwrap() = false;
        let n = Arc::new(AtomicUsize::new(0));
        let w = Workflow { steps: vec![wait("60").unwrap(), step("never", &n, Ok(()))], ..Default::default() };
        let t = Instant::now();
        std::thread::scope(|s| {
            s.spawn(|| {
                std::thread::sleep(Duration::from_millis(50));
                cancel();
            });
            assert!(run(&w, |_, _| {}).contains('0'));
        });
        assert!(t.elapsed() < Duration::from_secs(10));
        assert_eq!(n.load(Ordering::Relaxed), 0);
        *CANCEL.0.lock().unwrap() = false;
    }

    #[test]
    fn apps_are_found_without_guessing() {
        let apps = [("a", "visual studio code"), ("b", "word"), ("c", "wordpad"), ("d", "excel 2024"), ("e", "uninstall excel")];
        let find = |w: &str| find_app(apps.iter().copied(), w);
        assert_eq!(find("Visual Studio Code").as_deref(), Some("a"));
        assert_eq!(find("Word").as_deref(), Some("b"));
        assert_eq!(find("excel").as_deref(), Some("d"));
        assert_eq!(find("wor"), None);
        assert_eq!(find("photoshop"), None);
    }
}
