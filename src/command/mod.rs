//! Command Center: a keyboard-first palette over everything Lightbar can do
//! (Win+Alt+Space, `command_center` in shortcuts.txt).
//!
//! - `Provider` is the extension point: each source of commands (apps, open
//!   windows, settings pages, workspaces, system, Lightbar, files, web, AI)
//!   implements it and is listed in `providers::ALL`. A new feature adds a
//!   provider and, if needed, an `Action`; ranking, history, drawing and
//!   keyboard handling stay as they are.
//! - Providers only look at the `Data` snapshot taken when the palette opens,
//!   so typing never waits for the shell. The one slow source, the Windows
//!   search index, answers through the Start menu's existing search thread.
//! - `ui` creates its window on opening and destroys it on closing: while the
//!   palette is closed there is no window, timer, thread or cached data.
//!
//! Everything works offline. The AI provider only appears when the user has
//! set up the assistant, and then only hands the question to it.

pub mod fuzzy;
pub mod history;
mod providers;
pub use providers::timeline_controls;
mod ui;

pub use ui::{open_timeline, open_with, send_files, toggle_timeline, set, toggle, ui_focus, ui_invoke, ui_nodes, ui_query, ui_set_focus, ui_set_query, visible};

/// Section a command is listed under. The order breaks ties between sections.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Category {
    Recent,
    App,
    Window,
    OpenWith,
    Workflow,
    Workspace,
    System,
    Lightbar,
    Setting,
    File,
    Web,
    Ai,
}

impl Category {
    fn label(self) -> &'static str {
        match self {
            Category::Recent => t!("Zuletzt verwendet", "Recent"),
            Category::App => t!("Apps", "Apps"),
            Category::Window => t!("Offene Fenster", "Open windows"),
            Category::OpenWith => t!("Öffnen mit", "Open with"),
            Category::Workflow => t!("Workflows", "Workflows"),
            Category::Workspace => t!("Arbeitsbereiche", "Workspaces"),
            Category::System => t!("System", "System"),
            Category::Lightbar => t!("Lightbar", "Lightbar"),
            Category::Setting => t!("Einstellungen", "Settings"),
            Category::File => t!("Dateien", "Files"),
            Category::Web => t!("Web", "Web"),
            Category::Ai => t!("KI", "AI"),
        }
    }
}

/// Things the user names (`named`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Workspace,
    Workflow,
}

impl Kind {
    pub fn store(self) -> &'static crate::named::Store {
        match self {
            Kind::Workspace => &crate::named::WORKSPACES,
            Kind::Workflow => &crate::named::WORKFLOWS,
        }
    }
}

/// What a command does (carried out by `ui::execute`).
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    /// App of the catalog, by its id.
    App(String),
    Path(String),
    Uri(String),
    /// Window handle and the Lightbar desktop it is on.
    Window(isize, usize),
    Workspace(String),
    /// Save the current windows. Without a name it gets the date. `replace`:
    /// a workspace of that name exists.
    SaveWorkspace { name: Option<String>, replace: bool },
    Delete(Kind, String),
    Rename(Kind, String, String),
    Edit(Kind, String),
    /// Workflow and what the user has to confirm before it runs.
    Workflow(String, Vec<String>, crate::send::Paths),
    CancelWorkflow,
    NewWorkflow(String),
    ExampleWorkflows,
    /// Add the window that was active before the palette.
    AddToWorkspace(String),
    /// Put this text into the search box (for commands that need a value).
    Complete(String),
    Volume(u8),
    Brightness(u8),
    Mute(bool),
    MicMute(bool),
    NightLight(bool),
    PowerMode(crate::qsys::PowerMode),
    /// Entry of the "Keep awake" menu.
    Awake(usize),
    /// Same message the keyboard shortcut sends to the bar.
    Bar(u32, usize),
    Start,
    Power(usize),
    Autohide(bool),
    Presentation(bool),
    EditShortcuts,
    ClearHistory,
    /// Files for an app ("Send to" page).
    OpenWith(crate::send::Target, crate::send::Paths),
    ChooseApp(String),
    ShowInFolder(String),
    Terminal(String),
    CopyPaths(crate::send::Paths),
    /// "Send to" page with the files copied in File Explorer.
    SendCopied,
    /// Open the activity timeline with this search.
    Timeline(String),
    /// Entry of the timeline: its window, or its program.
    Reopen { app: String, title: String },
    /// Timeline by program or by time.
    TimelineByApp(bool),
    ActivityOn(bool),
    ActivityPause(bool),
    ActivityExclusions,
    ClearActivity,
    Ask(String),
}

impl Action {
    /// Ends the session, or deletes or replaces something: asks once more.
    pub fn needs_confirmation(&self) -> bool {
        match self {
            Action::Power(id) => crate::menus::ends_session(*id),
            Action::Delete(..) | Action::SaveWorkspace { replace: true, .. } | Action::ClearActivity => true,
            Action::Workflow(_, risks, _) => !risks.is_empty(),
            _ => false,
        }
    }

    /// The palette stays open and shows the outcome, so that the value can be
    /// adjusted again right away.
    fn stays_open(&self) -> bool {
        matches!(
            self,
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
                | Action::ClearHistory
                | Action::Timeline(_)
                | Action::SendCopied
                | Action::TimelineByApp(_)
                | Action::ActivityOn(_)
                | Action::ActivityPause(_)
                | Action::ClearActivity
                | Action::SaveWorkspace { name: Some(_), .. }
                | Action::Delete(..)
                | Action::Rename(..)
                | Action::CancelWorkflow
                | Action::ExampleWorkflows
                | Action::AddToWorkspace(_)
        )
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Command {
    /// Stable name for the history; `None` = never remembered.
    pub id: Option<String>,
    pub title: String,
    /// Small text on the right (folder, current value …).
    pub detail: String,
    pub category: Category,
    /// Symbol until (or instead of) the real icon.
    pub glyph: &'static str,
    /// Shell path whose icon is shown.
    pub icon: Option<String>,
    pub action: Action,
}

pub struct Hit {
    pub score: u32,
    pub command: Command,
}

/// First word that narrows the search ("open …", "settings …").
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    Open,
    Window,
    Setting,
    Workspace,
    Workflow,
    Activity,
    File,
    Web,
}

const SCOPES: &[(Scope, &[&str])] = &[
    (Scope::Open, &["open", "launch", "start", "run", "öffne", "öffnen", "starte", "starten"]),
    (Scope::Window, &["switch", "window", "go", "fenster", "wechsle", "wechseln"]),
    (Scope::Setting, &["settings", "setting", "einstellungen", "einstellung"]),
    (Scope::Workspace, &["workspace", "ws", "arbeitsbereich"]),
    (Scope::Workflow, &["workflow", "wf"]),
    (Scope::Activity, &["history", "activity", "timeline", "verlauf", "aktivität"]),
    (Scope::File, &["search", "find", "file", "files", "suche", "suchen", "finde", "datei", "dateien"]),
    (Scope::Web, &["web", "google"]),
];

/// Bonus of matches in the section the user asked for.
const SCOPED: u32 = 1000;

/// The typed text, prepared once for all providers.
pub struct Query {
    /// As typed, trimmed.
    pub raw: String,
    pub lower: String,
    /// Narrowed by the first word: section and the rest as typed.
    pub scoped: Option<(Scope, String)>,
}

impl Query {
    pub fn new(text: &str) -> Query {
        let raw = text.trim().to_string();
        let lower = raw.to_lowercase();
        let scoped = raw.split_once(char::is_whitespace).and_then(|(first, rest)| {
            let first = first.to_lowercase();
            let scope = SCOPES.iter().find(|(_, names)| names.contains(&first.as_str()))?.0;
            Some((scope, rest.trim().to_string()))
        });
        Query { raw, lower, scoped }
    }

    /// Text to look for in the index: the rest after "search …", else all.
    pub fn file_text(&self) -> &str {
        match &self.scoped {
            Some((Scope::File, rest)) => rest,
            _ => &self.raw,
        }
    }

    /// Rates one candidate of a provider answering to `scopes`: `rate` gets the
    /// lower-case text to match. Takes the better of the narrowed and the
    /// plain reading ("start menu" is also just a text).
    pub fn rate(&self, scopes: &[Scope], rate: impl Fn(&str) -> Option<u32>) -> Option<u32> {
        let narrowed = match &self.scoped {
            Some((s, rest)) if scopes.contains(s) => rate(&rest.to_lowercase()).map(|r| r + SCOPED),
            _ => None,
        };
        narrowed.or_else(|| rate(&self.lower))
    }
}

pub struct AppInfo {
    pub id: String,
    pub name: String,
    pub lower: String,
    /// File name of its exe without ".exe" (lower case).
    pub exe: Option<String>,
    /// Searchable part of its id (`apps::id_key`).
    pub key: String,
    /// Starts counted by Lightbar.
    pub launches: u32,
}

pub struct WindowInfo {
    pub hwnd: isize,
    pub desk: usize,
    pub title: String,
    /// App name for the detail column.
    pub app: String,
    pub icon: Option<String>,
}

/// Everything providers may look at, read once when the palette opens.
#[derive(Default)]
pub struct Data {
    pub apps: Vec<AppInfo>,
    pub windows: Vec<WindowInfo>,
    pub workspaces: Vec<String>,
    pub workflows: Vec<crate::workflow::Info>,
    /// There are copied files on the clipboard.
    pub copied: bool,
    /// The activity timeline is switched on; paused.
    pub activity: bool,
    pub activity_paused: bool,
    /// Status of the running workflow.
    pub running: Option<String>,
    /// Recently used documents (title, path of the shortcut).
    pub recent: Vec<(String, String)>,
    /// Index results and the text they belong to.
    pub files: Vec<(String, String)>,
    pub files_for: String,
    /// Ids of recently used commands, newest first.
    pub history: Vec<String>,
    /// Lightbar runs without Explorer.
    pub shell: bool,
    pub ai: bool,
    /// Presentation mode: nothing personal on screen.
    pub private: bool,
    pub muted: bool,
    pub volume: u8,
    /// `None` = no microphone.
    pub mic_muted: Option<bool>,
    pub night_light: bool,
    pub autohide: bool,
    /// `None` = this device has no power modes.
    pub power_mode: Option<crate::qsys::PowerMode>,
}

/// A source of commands.
pub trait Provider: Sync {
    /// Commands matching the query (which is never empty).
    fn find(&self, data: &Data, query: &Query, out: &mut Vec<Hit>);
    /// Command for an id from the history, if it still exists.
    fn resolve(&self, _data: &Data, _id: &str) -> Option<Command> {
        None
    }
    /// Listed while nothing has been typed yet.
    fn suggest(&self, _data: &Data, _out: &mut Vec<Command>) {}
}

/// Rows of the palette: sections with their commands.
pub type Groups = Vec<(Category, Vec<Command>)>;

const PER_GROUP: usize = 6;
const RECENT_ROWS: usize = 6;

/// All results for the typed text, best section first.
pub fn results(data: &Data, text: &str) -> Groups {
    let query = Query::new(text);
    if query.raw.is_empty() {
        return overview(data);
    }
    let mut hits = Vec::new();
    for p in providers::ALL {
        p.find(data, &query, &mut hits);
    }
    // Recently used commands win ties, but never beat a better kind of match.
    for h in &mut hits {
        if let Some(i) = h.command.id.as_ref().and_then(|id| data.history.iter().position(|x| x == id)) {
            h.score += 30 - i.min(29) as u32;
        }
    }
    group(hits)
}

fn overview(data: &Data) -> Groups {
    let mut groups: Groups = Vec::new();
    if !data.private {
        let recent: Vec<Command> = data.history.iter().filter_map(|id| providers::ALL.iter().find_map(|p| p.resolve(data, id))).take(RECENT_ROWS).collect();
        if !recent.is_empty() {
            groups.push((Category::Recent, recent));
        }
    }
    let mut rest = Vec::new();
    for p in providers::ALL {
        p.suggest(data, &mut rest);
    }
    for c in rest {
        if groups.iter().any(|(_, v)| v.iter().any(|x| x.action == c.action)) {
            continue;
        }
        match groups.iter_mut().find(|(g, _)| *g == c.category) {
            Some((_, v)) if v.len() < PER_GROUP => v.push(c),
            Some(_) => {}
            None => groups.push((c.category, vec![c])),
        }
    }
    groups
}

/// Sort into sections: sections by their best hit, commands by score, then the
/// shorter title. The same action is listed once.
/// "Send to" page: what can be done with these files.
pub fn file_results(data: &Data, items: &crate::send::Items, handlers: &[crate::send::Handler], text: &str) -> Groups {
    group(crate::send::commands(data, items, handlers, text).into_iter().map(|(score, command)| Hit { score, command }).collect())
}

fn group(mut hits: Vec<Hit>) -> Groups {
    hits.sort_by(|a, b| b.score.cmp(&a.score).then(a.command.category.cmp(&b.command.category)).then(a.command.title.len().cmp(&b.command.title.len())));
    let mut groups: Groups = Vec::new();
    for Hit { command: c, .. } in hits {
        if groups.iter().any(|(_, v)| v.iter().any(|x| x.action == c.action)) {
            continue;
        }
        match groups.iter_mut().find(|(g, _)| *g == c.category) {
            Some((_, v)) if v.len() < PER_GROUP => v.push(c),
            Some(_) => {}
            None => groups.push((c.category, vec![c])),
        }
    }
    groups
}

// ------------------------------------------------------------ Bar menu

const ID_OPEN: usize = 1000;
const ID_ENABLED: usize = 1001;
const ID_HISTORY: usize = 1002;
const ID_CLEAR: usize = 1003;

/// Submenu of the bar's context menu.
pub fn menu(s: &crate::settings::Settings) -> crate::menus::Item<'static> {
    use crate::menus::Item;
    let mut items = Vec::new();
    if s.command_center {
        items.push(Item::Cmd(ID_OPEN, t!("Öffnen", "Open")));
        items.push(Item::Sep);
    }
    items.push(Item::Check(ID_ENABLED, t!("Eingeschaltet", "Enabled"), s.command_center));
    items.push(Item::Check(ID_HISTORY, t!("Zuletzt verwendete Befehle merken", "Remember recent commands"), s.command_history));
    items.push(Item::Cmd(ID_CLEAR, t!("Verlauf löschen", "Clear history")));
    Item::Sub(t!("Befehlszentrale", "Command Center"), items)
}

/// Carries out a menu command; `false` if the id is not one of ours.
pub unsafe fn command(id: usize) -> bool {
    match id {
        ID_OPEN => toggle(),
        ID_ENABLED => crate::settings::update(|s| s.command_center = !s.command_center),
        ID_HISTORY => {
            crate::settings::update(|s| s.command_history = !s.command_history);
            // Switched off: forget what was remembered, too.
            if !crate::settings::get().command_history {
                history::clear();
            }
        }
        ID_CLEAR => history::clear(),
        _ => return false,
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(name: &str, launches: u32) -> AppInfo {
        AppInfo { id: format!("id.{name}"), name: name.into(), lower: name.to_lowercase(), exe: None, key: String::new(), launches }
    }

    fn data() -> Data {
        Data {
            apps: vec![app("Google Chrome", 3), app("Visual Studio Code", 0), app("Windows Terminal", 0), app("Volume Mixer X", 0)],
            workspaces: vec!["Development".into(), "Design".into()],
            windows: vec![WindowInfo { hwnd: 7, desk: 0, title: "Inbox - Outlook".into(), app: "outlook".into(), icon: None }],
            recent: vec![("Project documentation.docx".into(), "C:\\r\\Project documentation.lnk".into())],
            volume: 40,
            ..Data::default()
        }
    }

    fn first(text: &str) -> Action {
        results(&data(), text)[0].1[0].action.clone()
    }

    /// The example commands of the feature description.
    #[test]
    fn example_commands() {
        assert_eq!(first("open chrome"), Action::App("id.Google Chrome".into()));
        assert_eq!(first("workspace development"), Action::Workspace("Development".into()));
        assert_eq!(first("volume 50"), Action::Volume(50));
        assert_eq!(first("brightness 70"), Action::Brightness(70));
        assert_eq!(first("search project documentation"), Action::Path("C:\\r\\Project documentation.lnk".into()));
        assert_eq!(first("settings bluetooth"), Action::Uri("ms-settings:bluetooth".into()));
    }

    #[test]
    fn plain_text_finds_things_without_a_first_word() {
        assert_eq!(first("vsc"), Action::App("id.Visual Studio Code".into()));
        assert_eq!(first("chorme"), Action::App("id.Google Chrome".into()));
        assert_eq!(first("design"), Action::Workspace("Design".into()));
        assert_eq!(first("switch outlook"), Action::Window(7, 0));
        assert_eq!(first("https://example.com/a"), Action::Uri("https://example.com/a".into()));
    }

    #[test]
    fn values_are_checked() {
        for bad in ["volume 101", "volume -5", "volume 5 0", "volume x"] {
            assert!(!results(&data(), bad).iter().any(|(_, v)| v.iter().any(|c| matches!(c.action, Action::Volume(_)))), "{bad}");
        }
        assert_eq!(first("volume 30%"), Action::Volume(30));
        assert_eq!(first("lautstärke 0"), Action::Volume(0));
    }

    #[test]
    fn sections_are_bounded_and_unique() {
        let mut d = data();
        d.apps = (0..100).map(|i| app(&format!("Tool {i}"), 0)).collect();
        let g = results(&d, "tool");
        assert!(g.iter().all(|(_, v)| v.len() <= PER_GROUP));
        let mut seen: Vec<&Action> = Vec::new();
        for c in g.iter().flat_map(|(_, v)| v) {
            assert!(!seen.contains(&&c.action));
            seen.push(&c.action);
        }
    }

    #[test]
    fn history_breaks_ties_and_fills_the_overview() {
        let mut d = data();
        d.apps = vec![app("Alpha One", 0), app("Alpha Two", 0)];
        d.history = vec!["app:id.Alpha Two".into(), "app:gone".into()];
        assert_eq!(results(&d, "alpha")[0].1[0].title, "Alpha Two");
        let o = results(&d, "");
        assert_eq!((o[0].0, o[0].1.len()), (Category::Recent, 1));
        d.private = true;
        assert!(results(&d, "").iter().all(|(c, _)| *c != Category::Recent));
    }

    #[test]
    fn presentation_mode_hides_files() {
        let mut d = data();
        d.files = vec![("Project plan.txt".into(), "C:\\Project plan.txt".into())];
        d.files_for = "project".into();
        let files = |d: &Data| results(d, "project").iter().any(|(c, _)| *c == Category::File);
        assert!(files(&d));
        d.private = true;
        assert!(!files(&d));
    }

    #[test]
    fn index_results_only_for_their_text() {
        let mut d = data();
        d.recent.clear();
        d.files = vec![("Budget.xlsx".into(), "C:\\Budget.xlsx".into())];
        d.files_for = "budget".into();
        assert_eq!(results(&d, "find budget")[0].1[0].action, Action::Path("C:\\Budget.xlsx".into()));
        assert!(!results(&d, "budgets").iter().any(|(c, _)| *c == Category::File));
    }

    #[test]
    fn ending_the_session_needs_confirmation() {
        let d = data();
        for (text, wanted) in [("shut down", true), ("restart", true), ("sign out", true), ("lock", false)] {
            let c = results(&d, text).into_iter().flat_map(|(_, v)| v).find(|c| matches!(c.action, Action::Power(_))).unwrap();
            assert_eq!(c.action.needs_confirmation(), wanted, "{text}");
        }
    }

    #[test]
    fn remembered_ids_resolve_to_the_same_command() {
        let d = data();
        for text in ["chrome", "design", "bluetooth", "lock", "save current layout"] {
            let c = results(&d, text)[0].1[0].clone();
            let id = c.id.clone().unwrap_or_else(|| panic!("{text} has no id"));
            assert_eq!(providers::ALL.iter().find_map(|p| p.resolve(&d, &id)).map(|r| r.action), Some(c.action));
        }
        // Personal things are never remembered.
        for text in ["switch outlook", "search project documentation", "https://example.com", "volume 50"] {
            assert_eq!(results(&d, text)[0].1[0].id, None, "{text}");
        }
    }

    #[test]
    fn ai_only_when_set_up() {
        let mut d = data();
        assert!(!results(&d, "why is the sky blue").iter().any(|(c, _)| *c == Category::Ai));
        d.ai = true;
        assert!(results(&d, "why is the sky blue").iter().any(|(c, _)| *c == Category::Ai));
        assert_eq!(results(&d, "?volume 50")[0].0, Category::Ai);
    }

    #[test]
    fn activity_is_searched_only_while_it_is_on() {
        let first = |on: bool, q: &str| results(&Data { activity: on, ..Data::default() }, q)[0].1[0].action.clone();
        assert_eq!(first(true, "history budget"), Action::Timeline("budget".into()));
        assert_eq!(first(true, "activity timeline"), Action::Timeline(String::new()));
        assert_ne!(first(false, "history budget"), Action::Timeline("budget".into()));
        assert!(Action::ClearActivity.needs_confirmation());
    }

    #[test]
    fn workspaces_can_be_managed() {
        let d = Data { workspaces: vec!["Coding".into(), "Coding to go".into(), "Design".into()], ..Default::default() };
        let first = |t: &str| results(&d, t).first().map(|(_, v)| v[0].action.clone()).unwrap();
        assert_eq!(first("save workspace My Work"), Action::SaveWorkspace { name: Some("My Work".into()), replace: false });
        // Replacing and deleting ask first, renaming does not lose anything.
        let replace = first("Save Workspace coding");
        assert_eq!(replace, Action::SaveWorkspace { name: Some("Coding".into()), replace: true });
        assert!(replace.needs_confirmation());
        assert!(first("delete workspace design").needs_confirmation());
        assert_eq!(first("arbeitsbereich löschen design"), Action::Delete(Kind::Workspace, "Design".into()));
        assert_eq!(first("rename workspace coding to Work"), Action::Rename(Kind::Workspace, "Coding".into(), "Work".into()));
        assert_eq!(first("rename workspace coding to go to Travel"), Action::Rename(Kind::Workspace, "Coding to go".into(), "Travel".into()));
        assert!(matches!(first("rename workspace design"), Action::Complete(t) if t.contains("Design")));
        assert_eq!(first("edit workspace des"), Action::Edit(Kind::Workspace, "Design".into()));
        assert_eq!(first("add to workspace design"), Action::AddToWorkspace("Design".into()));
        assert!(matches!(first("save workspace"), Action::Complete(_)));
        // Opening stays the normal reading, and a single word is never a deletion.
        assert_eq!(first("workspace design"), Action::Workspace("Design".into()));
        for t in ["delete", "design", "coding"] {
            assert!(!results(&d, t).iter().flat_map(|(_, v)| v).any(|c| matches!(c.action, Action::Delete(..))), "{t}");
        }
        // Without workspaces there is nothing to rename or delete.
        assert!(!results(&Data::default(), "delete works").iter().flat_map(|(_, v)| v).any(|c| matches!(c.action, Action::Complete(_))));
    }

    #[test]
    fn workflows_start_ask_and_stop() {
        let info = |name: &str, risks: &[&str]| crate::workflow::Info { name: name.into(), description: String::new(), risks: risks.iter().map(|r| r.to_string()).collect(), ..Default::default() };
        let mut d = Data { workflows: vec![info("Coding Mode", &[]), info("Backup", &["runs backup.cmd"])], ..Default::default() };
        let first = |d: &Data, t: &str| results(d, t).first().map(|(_, v)| v[0].action.clone()).unwrap();
        assert_eq!(first(&d, "workflow coding"), Action::Workflow("Coding Mode".into(), vec![], Default::default()));
        assert!(!first(&d, "workflow coding").needs_confirmation());
        assert!(first(&d, "backup").needs_confirmation());
        assert_eq!(first(&d, "new workflow Evening"), Action::NewWorkflow("Evening".into()));
        // An existing one is opened, never replaced.
        assert_eq!(first(&d, "new workflow backup"), Action::Edit(Kind::Workflow, "Backup".into()));
        assert_eq!(first(&d, "delete workflow backup"), Action::Delete(Kind::Workflow, "Backup".into()));
        assert_eq!(first(&d, "workflow umbenennen backup in Sicherung"), Action::Rename(Kind::Workflow, "Backup".into(), "Sicherung".into()));
        // The word alone lists the workflows before the commands around them.
        assert!(matches!(first(&d, "workflow"), Action::Workflow(..)));
        d.running = Some("Backup: step 1 of 2".into());
        assert_eq!(first(&d, "workflow"), Action::CancelWorkflow);
        assert_eq!(first(&d, "stop workflow"), Action::CancelWorkflow);
        assert_eq!(first(&d, "workflow backup"), first(&d, "backup"));
    }
}
