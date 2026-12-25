//! Files on their way to an app: dropped on the bar, copied in File Explorer or
//! picked in the Command Center.
//!
//! Lightbar only hands over paths, in the ways Windows offers for it: the
//! registered "Open with" handlers, activation of Store apps for files, and
//! starting a program with the files as arguments. It never opens the files
//! itself and never moves, changes or deletes them.

use std::path::Path;
use std::sync::Arc;

use windows::core::{HSTRING, PCWSTR};
use windows::Win32::System::Com::{CoTaskMemFree, IBindCtx, IDataObject};
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::*;
use windows_sys::Win32::System::DataExchange::*;
use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

use crate::command::{Action, Category, Command};
use crate::util::log;

/// CF_HDROP: files on the clipboard.
const FILES: u32 = 15;
/// More than this is not handed over at once (length of a command line).
const MAX_FILES: usize = 200;

pub type Paths = Arc<Vec<String>>;

/// What is being sent.
#[derive(Clone, Debug, Default)]
pub struct Items {
    pub paths: Paths,
    /// ".pdf", "folder" or "" (file without extension), each once.
    pub kinds: Vec<String>,
}

/// Extension of a path in lower case, with the dot.
fn extension(path: &str) -> String {
    Path::new(path).extension().map(|e| format!(".{}", e.to_string_lossy().to_lowercase())).unwrap_or_default()
}

/// ".txt", or "folder". A network path is judged by its name: asking a server
/// that is gone would stop the bar.
pub fn kind(path: &str) -> String {
    let network = path.starts_with("\\\\") && !path.starts_with("\\\\?\\");
    let ext = extension(path);
    if if network { ext.is_empty() } else { Path::new(path).is_dir() } {
        "folder".into()
    } else {
        ext
    }
}

impl Items {
    pub fn new(mut paths: Vec<String>) -> Items {
        paths.truncate(MAX_FILES);
        let mut kinds: Vec<String> = paths.iter().map(|p| kind(p)).collect();
        kinds.sort();
        kinds.dedup();
        Items { paths: Arc::new(paths), kinds }
    }

    /// "report.pdf" or "3 items".
    pub fn label(&self) -> String {
        match self.paths.as_slice() {
            [one] => name(one),
            many => tf!("{} Elemente", "{} items", many.len()),
        }
    }

    pub fn folders_only(&self) -> bool {
        self.kinds == ["folder"]
    }
}

fn name(path: &str) -> String {
    Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.to_string())
}

/// The folder itself, or the one a file is in.
pub fn folder_of(path: &str) -> String {
    if kind(path) == "folder" {
        path.to_string()
    } else {
        Path::new(path).parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default()
    }
}

/// Paths as arguments of a program. `C:\` would swallow the closing quote.
pub fn quote(paths: &[String]) -> String {
    paths.iter().map(|p| if p.ends_with('\\') { format!("\"{p}.\"") } else { format!("\"{p}\"") }).collect::<Vec<_>>().join(" ")
}

/// Programs that run what they are given instead of showing it. Files are not
/// passed to them by dropping or searching; a workflow with `run` asks first.
pub fn runs_files(exe: &str) -> bool {
    const RUNNERS: &[&str] = &["cmd", "powershell", "pwsh", "windowsterminal", "wt", "conhost", "openconsole", "wsl", "bash", "python", "pythonw", "py", "node", "wscript", "cscript", "mshta", "rundll32", "regedit", "msiexec"];
    let name = exe.rsplit(['\\', '/']).next().unwrap_or(exe).to_lowercase();
    RUNNERS.contains(&name.strip_suffix(".exe").unwrap_or(&name))
}

// ------------------------------------------------------------ Hand over

/// Where files can be sent to.
#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    /// Registered for the file type: its name in Windows' list.
    Handler(String),
    /// App of the Start menu (id in the AppsFolder).
    App(String),
}

#[derive(Clone, Debug, Default)]
pub struct Handler {
    pub title: String,
    pub name: String,
}

unsafe fn take(p: windows::core::Result<windows::core::PWSTR>) -> Option<String> {
    let p = p.ok()?;
    let s = p.to_string().ok();
    CoTaskMemFree(Some(p.0 as _));
    s.filter(|s| !s.is_empty())
}

unsafe fn each_handler(ext: &str, filter: ASSOC_FILTER, mut f: impl FnMut(&IAssocHandler, String) -> bool) {
    let Ok(list) = SHAssocEnumHandlers(&HSTRING::from(ext), filter) else { return };
    loop {
        let mut one = [None];
        let mut n = 0;
        if list.Next(&mut one, Some(&mut n)).is_err() || n == 0 {
            return;
        }
        let Some(h) = one[0].take() else { return };
        if let Some(name) = take(h.GetName()) {
            if f(&h, name) {
                return;
            }
        }
    }
}

/// Apps Windows recommends for this file type.
pub unsafe fn handlers(kind: &str) -> Vec<Handler> {
    let mut out = Vec::new();
    if kind.starts_with('.') {
        each_handler(kind, ASSOC_FILTER_RECOMMENDED, |h, name| {
            if let Some(title) = take(h.GetUIName()) {
                out.push(Handler { title, name });
            }
            out.len() >= 12
        });
    }
    out
}

/// File names (or ids of Store apps) of the programs registered for all of
/// these kinds, in lower case.
pub unsafe fn programs(kinds: &[String]) -> Vec<String> {
    let mut common: Option<Vec<String>> = None;
    // Asking Windows takes a moment per type; a wild mix has no answer anyway.
    if kinds.len() > 4 {
        return Vec::new();
    }
    for k in kinds {
        let mut v = Vec::new();
        if k == "folder" {
            v.push("explorer.exe".to_string());
            v.push("code.exe".to_string());
        } else if !k.is_empty() {
            each_handler(k, ASSOC_FILTER_NONE, |_, name| {
                v.push(name.rsplit('\\').next().unwrap_or(&name).to_lowercase());
                false
            });
        }
        common = Some(match common {
            None => v,
            Some(c) => c.into_iter().filter(|x| v.contains(x)).collect(),
        });
    }
    common.unwrap_or_default()
}

unsafe fn data_object(paths: &[String]) -> windows::core::Result<IDataObject> {
    let pidls: Vec<*mut ITEMIDLIST> = paths.iter().map(|f| ILCreateFromPathW(&HSTRING::from(f.as_str()))).filter(|p| !p.is_null()).collect();
    let consts: Vec<*const ITEMIDLIST> = pidls.iter().map(|p| *p as *const _).collect();
    let result = SHCreateShellItemArrayFromIDLists(&consts).and_then(|a| a.BindToHandler::<_, IDataObject>(None::<&IBindCtx>, &BHID_DataObject));
    for p in pidls {
        ILFree(Some(p));
    }
    result
}

/// Open the files with this app.
pub unsafe fn open_with(target: &Target, paths: &[String]) -> bool {
    match target {
        Target::Handler(wanted) => {
            let Some(first) = paths.first() else { return false };
            let mut ok = false;
            each_handler(&extension(first), ASSOC_FILTER_RECOMMENDED, |h, name| {
                if name != *wanted {
                    return false;
                }
                match data_object(paths).and_then(|d| h.Invoke(&d)) {
                    Ok(()) => ok = true,
                    Err(e) => log(&format!("Open with: 0x{:08X}", e.code().0)),
                }
                true
            });
            ok
        }
        Target::App(id) => match crate::apps::desktop_target(id) {
            // Store apps have no program to start.
            None => id.contains('!') && crate::bar::activate_for_files(id, paths),
            Some((exe, _)) if runs_files(&exe) => false,
            Some((exe, args)) => {
                let mut files = quote(paths);
                if args.contains("--processStart") {
                    // Squirrel's Update.exe passes them on to the app.
                    files = format!("--process-start-args \"{}\"", files.replace('"', "\\\""));
                }
                crate::util::shell_exec("open", &exe, format!("{args} {files}").trim())
            }
        },
    }
}

/// Windows' own dialog to choose an app. It waits for the user, so it gets a
/// thread of its own.
pub fn choose_app(path: String) {
    std::thread::spawn(move || {
        let _com = crate::util::ComGuard::sta();
        let file = HSTRING::from(path);
        let info = OPENASINFO { pcszFile: PCWSTR(file.as_ptr()), pcszClass: PCWSTR::null(), oaifInFlags: OAIF_EXEC | OAIF_HIDE_REGISTRATION };
        let _ = unsafe { SHOpenWithDialog(None, &info) };
    });
}

/// Terminal in this folder. The folder is the working directory, never part of
/// a command line, so its name cannot be read as a command.
pub fn terminal(folder: &str) -> bool {
    use std::os::windows::process::CommandExt;
    const NEW_CONSOLE: u32 = 0x10;
    if !Path::new(folder).is_dir() {
        return false;
    }
    std::process::Command::new("wt.exe").args(["-d", "."]).current_dir(folder).spawn().is_ok()
        || std::process::Command::new("powershell.exe").current_dir(folder).creation_flags(NEW_CONSOLE).spawn().is_ok()
}

pub unsafe fn show_in_folder(path: &str) {
    crate::util::shell_open("explorer.exe", &format!("/select,\"{path}\""), SW_SHOWNORMAL);
}

// ------------------------------------------------------------ Clipboard

/// Are there copied files? Does not read them.
pub fn copied() -> bool {
    unsafe { IsClipboardFormatAvailable(FILES) != 0 }
}

/// The files copied in File Explorer.
pub unsafe fn copied_files() -> Vec<String> {
    if !copied() || OpenClipboard(crate::bar::hwnd()) == 0 {
        return Vec::new();
    }
    let h = GetClipboardData(FILES);
    let v = if h.is_null() { Vec::new() } else { paths_of(HDROP(h as _)) };
    CloseClipboard();
    v
}

/// Paths of a drop or of copied files.
pub unsafe fn paths_of(drop: HDROP) -> Vec<String> {
    let n = DragQueryFileW(drop, u32::MAX, None);
    let mut out = Vec::with_capacity(n as usize);
    for i in 0..n {
        let len = DragQueryFileW(drop, i, None) as usize;
        let mut buf = vec![0u16; len + 1];
        let got = DragQueryFileW(drop, i, Some(&mut buf)) as usize;
        if got > 0 {
            out.push(String::from_utf16_lossy(&buf[..got]));
        }
    }
    out
}

// ---------------------------------------------------- Page of the palette

/// "Send to" page: what can be done with these files, with a score for the
/// search. Apps that are not registered for the type appear when typing.
pub fn commands(data: &crate::command::Data, items: &Items, handlers: &[Handler], text: &str) -> Vec<(u32, Command)> {
    use crate::command::fuzzy;
    let q = text.trim().to_lowercase();
    let mut out = Vec::new();
    let Some(first) = items.paths.first() else { return out };
    let rate = |title: &str, base: u32| if q.is_empty() { Some(base) } else { fuzzy::score(&title.to_lowercase(), &q) };
    let make = |title: &str, detail: String, category, glyph, icon, action| Command { id: None, title: title.into(), detail, category, glyph, icon, action };

    for (i, h) in handlers.iter().enumerate() {
        if let Some(s) = rate(&h.title, 1000 - i as u32) {
            let icon = if h.name.contains(":\\") { h.name.clone() } else { format!("shell:AppsFolder\\{}", h.name) };
            out.push((s + 50, make(&h.title, String::new(), Category::OpenWith, "\u{E7AC}", Some(icon), Action::OpenWith(Target::Handler(h.name.clone()), items.paths.clone()))));
        }
    }
    if !q.is_empty() {
        for a in &data.apps {
            let known = handlers.iter().any(|h| h.title.eq_ignore_ascii_case(&a.name));
            let skip = known || a.exe.as_deref().is_some_and(runs_files) || a.lower.contains("uninstall") || a.lower.contains("deinstall");
            if let Some(s) = fuzzy::score(&a.lower, &q).filter(|_| !skip) {
                out.push((s, make(&a.name, String::new(), Category::OpenWith, "\u{E7AC}", Some(format!("shell:AppsFolder\\{}", a.id)), Action::OpenWith(Target::App(a.id.clone()), items.paths.clone()))));
            }
        }
    }
    for w in data.workflows.iter().filter(|w| w.takes(&items.kinds)) {
        if let Some(s) = rate(&w.name, 800) {
            let detail = if w.description.is_empty() { t!("Workflow starten", "Run workflow").into() } else { w.description.clone() };
            out.push((s, make(&w.name, detail, Category::Workflow, "\u{E768}", None, Action::Workflow(w.name.clone(), w.risks.clone(), items.paths.clone()))));
        }
    }
    let mut add = |title: &str, detail: String, glyph, base, action| {
        if let Some(s) = rate(title, base) {
            out.push((s, make(title, detail, Category::File, glyph, None, action)));
        }
    };
    let folder = folder_of(first);
    if items.paths.len() == 1 && !items.folders_only() {
        add(t!("Andere App auswählen …", "Choose another app…"), String::new(), "\u{E7AC}", 700, Action::ChooseApp(first.clone()));
    }
    add(t!("Im Ordner anzeigen", "Show in folder"), String::new(), "\u{E838}", 600, Action::ShowInFolder(first.clone()));
    add(t!("Terminal hier öffnen", "Open terminal here"), folder.clone(), "\u{E756}", 500, Action::Terminal(folder));
    add(if items.paths.len() == 1 { t!("Pfad kopieren", "Copy path") } else { t!("Pfade kopieren", "Copy paths") }, String::new(), "\u{E8C8}", 400, Action::CopyPaths(items.paths.clone()));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::{AppInfo, Data};

    #[test]
    fn paths_become_safe_arguments() {
        let p = |v: &[&str]| quote(&v.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert_eq!(p(&["C:\\a b.txt", "C:\\c.txt"]), "\"C:\\a b.txt\" \"C:\\c.txt\"");
        assert_eq!(p(&["C:\\"]), "\"C:\\.\"");
        assert_eq!(extension("C:\\a\\X.PDF"), ".pdf");
        assert_eq!(kind("\\\\server\\share\\dir"), "folder");
        assert_eq!(kind("\\\\server\\share\\a.TXT"), ".txt");
        assert_eq!(folder_of("\\\\server\\share\\a.txt"), "\\\\server\\share\\");
    }

    #[test]
    fn programs_that_run_files_are_known() {
        assert!(runs_files("C:\\Windows\\System32\\cmd.exe") && runs_files("PowerShell") && runs_files("python.exe"));
        assert!(!runs_files("C:\\x\\Code.exe") && !runs_files("notepad.exe"));
    }

    #[test]
    fn page_offers_only_what_fits() {
        let app = |id: &str, name: &str, exe: &str| AppInfo { id: id.into(), name: name.into(), lower: name.to_lowercase(), exe: Some(exe.into()), key: String::new(), launches: 0 };
        let wf = |name: &str, kinds: &[&str], needs| crate::workflow::Info { name: name.into(), kinds: kinds.iter().map(|s| s.to_string()).collect(), needs_files: needs, ..Default::default() };
        let d = Data { apps: vec![app("p", "Paint", "mspaint"), app("s", "PowerShell", "powershell")], workflows: vec![wf("Resize", &[".png"], true), wf("Project", &["folder"], true), wf("Coding", &[], false), wf("Archive", &[], true)], ..Data::default() };
        let items = Items::new(vec!["\\\\s\\d\\a.png".into(), "\\\\s\\d\\b.png".into()]);
        let handlers = [Handler { title: "Photos".into(), name: "x!App".into() }];
        let names = |q: &str| commands(&d, &items, &handlers, q).into_iter().map(|(_, c)| c.title).collect::<Vec<_>>();
        let all = names("");
        assert!(["Photos", "Resize", "Archive"].iter().all(|n| all.iter().any(|x| x == n)), "{all:?}");
        assert!(!["Project", "Coding", "Paint"].iter().any(|n| all.iter().any(|x| x == n)), "{all:?}");
        assert!(names("paint").contains(&"Paint".to_string()));
        assert!(!names("powershell").contains(&"PowerShell".to_string()));
        assert!(commands(&d, &Items::default(), &[], "").is_empty());
    }
}
