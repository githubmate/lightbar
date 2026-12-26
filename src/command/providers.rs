//! The built-in sources of the Command Center. To add one, implement
//! `Provider` and list it in `ALL`.

use super::fuzzy;
use super::{Action, Category, Command, Data, Hit, Kind, Provider, Query, Scope};
use crate::bar;

pub static ALL: &[&dyn Provider] = &[&Apps, &Windows, &Manage, &Workflows, &Workspaces, &Activity, &System, &Fixed, &Settings, &Files, &Web, &Ai];

fn local(de: &'static str, en: &'static str) -> &'static str {
    if crate::i18n::en() {
        en
    } else {
        de
    }
}

// ---------------------------------------------------------------- Apps

struct Apps;

impl Apps {
    fn command(a: &super::AppInfo) -> Command {
        Command {
            id: Some(format!("app:{}", a.id)),
            title: a.name.clone(),
            detail: String::new(),
            category: Category::App,
            glyph: "\u{E71D}",
            icon: Some(format!("shell:AppsFolder\\{}", a.id)),
            action: Action::App(a.id.clone()),
        }
    }
}

impl Provider for Apps {
    fn find(&self, data: &Data, query: &Query, out: &mut Vec<Hit>) {
        for a in &data.apps {
            let rate = |q: &str| {
                let name = fuzzy::score(&a.lower, q);
                // "notepad" finds "Editor", "calc" the calculator: a little
                // below the same match in the name, and only as beginning.
                let n = q.chars().count();
                let exe = a.exe.as_deref().filter(|e| n >= 2 && e.starts_with(q)).and_then(|e| fuzzy::score(e, q));
                let key = (n >= 3 && a.key.contains(q)).then(|| fuzzy::score(&a.key, q)).flatten();
                name.max(exe.map(|s| s - 50)).max(key.map(|s| s - 100))
            };
            let Some(mut score) = query.rate(&[Scope::Open], rate) else { continue };
            // Often started apps first; uninstallers last.
            score += a.launches.min(20);
            if a.lower.contains("uninstall") || a.lower.contains("deinstall") {
                score = score.saturating_sub(400);
            }
            out.push(Hit { score, command: Apps::command(a) });
        }
    }

    fn resolve(&self, data: &Data, id: &str) -> Option<Command> {
        let id = id.strip_prefix("app:")?;
        data.apps.iter().find(|a| a.id == id).map(Apps::command)
    }
}

// ------------------------------------------------------------- Windows

struct Windows;

impl Windows {
    fn command(w: &super::WindowInfo) -> Command {
        Command {
            id: None,
            title: w.title.clone(),
            detail: w.app.clone(),
            category: Category::Window,
            glyph: "\u{E737}",
            icon: w.icon.clone(),
            action: Action::Window(w.hwnd, w.desk),
        }
    }
}

impl Provider for Windows {
    fn find(&self, data: &Data, query: &Query, out: &mut Vec<Hit>) {
        for w in &data.windows {
            let (title, app) = (w.title.to_lowercase(), w.app.to_lowercase());
            let rate = |q: &str| fuzzy::best([title.as_str(), app.as_str()], q);
            if let Some(score) = query.rate(&[Scope::Window], rate) {
                out.push(Hit { score, command: Windows::command(w) });
            }
        }
    }

    fn suggest(&self, data: &Data, out: &mut Vec<Command>) {
        // The first one is where the user came from.
        out.extend(data.windows.iter().skip(1).take(4).map(Windows::command));
    }
}

// ---------------------------------------------------------- Workspaces

struct Workspaces;

impl Workspaces {
    fn command(name: &str) -> Command {
        Command {
            id: Some(format!("workspace:{name}")),
            title: name.to_string(),
            detail: t!("Arbeitsbereich öffnen", "Open workspace").into(),
            category: Category::Workspace,
            glyph: "\u{E8A9}",
            icon: None,
            action: Action::Workspace(name.to_string()),
        }
    }
}

/// What can be done with a workspace or workflow besides starting it.
#[derive(Clone, Copy, PartialEq)]
enum Verb {
    /// Save the current windows, or start a new workflow.
    New,
    Rename,
    Delete,
    Edit,
    Add,
}

struct Phrase {
    verb: Verb,
    kind: Kind,
    /// The palette completes to these two.
    de: &'static str,
    en: &'static str,
    more: &'static [&'static str],
}

const fn phrase(verb: Verb, kind: Kind, de: &'static str, en: &'static str, more: &'static [&'static str]) -> Phrase {
    Phrase { verb, kind, de, en, more }
}

const PHRASES: &[Phrase] = &[
    phrase(Verb::New, Kind::Workspace, "arbeitsbereich speichern", "save workspace", &["workspace save", "save workspace as", "new workspace", "neuer arbeitsbereich"]),
    phrase(Verb::Rename, Kind::Workspace, "arbeitsbereich umbenennen", "rename workspace", &["workspace rename"]),
    phrase(Verb::Delete, Kind::Workspace, "arbeitsbereich löschen", "delete workspace", &["workspace delete", "remove workspace"]),
    phrase(Verb::Edit, Kind::Workspace, "arbeitsbereich bearbeiten", "edit workspace", &["workspace edit"]),
    phrase(Verb::Add, Kind::Workspace, "fenster zu arbeitsbereich", "add to workspace", &["add window to workspace", "workspace add"]),
    phrase(Verb::New, Kind::Workflow, "neuer workflow", "new workflow", &["workflow new", "create workflow", "workflow erstellen"]),
    phrase(Verb::Rename, Kind::Workflow, "workflow umbenennen", "rename workflow", &["workflow rename"]),
    phrase(Verb::Delete, Kind::Workflow, "workflow löschen", "delete workflow", &["workflow delete", "remove workflow"]),
    phrase(Verb::Edit, Kind::Workflow, "workflow bearbeiten", "edit workflow", &["workflow edit"]),
];

/// Rest of `text` after `prefix`, ignoring case; the prefix must end at a word.
fn after<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    let mut chars = text.char_indices();
    for p in prefix.chars() {
        let (_, c) = chars.next()?;
        if !c.to_lowercase().eq(p.to_lowercase()) {
            return None;
        }
    }
    let rest = chars.as_str();
    (rest.is_empty() || rest.starts_with(char::is_whitespace)).then(|| rest.trim())
}

/// "rename workspace A to B" → (rename a workspace, "A to B"). The longest
/// phrase counts.
fn spoken(text: &str) -> Option<(&'static Phrase, &str)> {
    PHRASES
        .iter()
        .flat_map(|p| [p.de, p.en].into_iter().chain(p.more.iter().copied()).map(move |words| (p, words)))
        .filter_map(|(p, words)| after(text, words).map(|rest| (words.len(), p, rest)))
        .max_by_key(|(len, ..)| *len)
        .map(|(_, p, rest)| (p, rest))
}

fn names(data: &Data, kind: Kind) -> Vec<&String> {
    match kind {
        Kind::Workspace => data.workspaces.iter().collect(),
        Kind::Workflow => data.workflows.iter().map(|w| &w.name).collect(),
    }
}

/// Commands that name, change or delete workspaces and workflows.
struct Manage;

impl Manage {
    fn command(kind: Kind, title: String, detail: &str, glyph: &'static str, action: Action) -> Command {
        let category = match kind {
            Kind::Workspace => Category::Workspace,
            Kind::Workflow => Category::Workflow,
        };
        Command { id: None, title, detail: detail.into(), category, glyph, icon: None, action }
    }

    /// Half typed: offer to complete it.
    fn complete(data: &Data, query: &Query, out: &mut Vec<Hit>) {
        if query.lower.chars().count() < 3 {
            return;
        }
        for p in PHRASES {
            // Saving a workspace is a command of its own already.
            let useful = if p.verb == Verb::New { p.kind == Kind::Workflow } else { !names(data, p.kind).is_empty() };
            if useful && (p.de.starts_with(&query.lower) || p.en.starts_with(&query.lower)) {
                let words = local(p.de, p.en);
                let mut title: String = words.chars().take(1).flat_map(char::to_uppercase).collect();
                title.extend(words.chars().skip(1));
                out.push(Hit { score: 650, command: Manage::command(p.kind, format!("{title} …"), "", "\u{E70F}", Action::Complete(format!("{words} "))) });
            }
        }
    }

    fn new(kind: Kind, query: &Query, rest: &str, old: Option<&String>) -> Command {
        if rest.is_empty() {
            return Manage::command(kind, t!("Namen eingeben …", "Type a name…").into(), "", "\u{E710}", Action::Complete(format!("{} ", query.raw)));
        }
        match (kind, old) {
            (Kind::Workspace, Some(w)) => Manage::command(kind, tf!("Arbeitsbereich „{}“ ersetzen", "Replace workspace \"{}\"", w), t!("aktuelle Fenster", "current windows"), "\u{E74E}", Action::SaveWorkspace { name: Some(w.clone()), replace: true }),
            (Kind::Workspace, None) => Manage::command(kind, tf!("Als Arbeitsbereich „{}“ speichern", "Save as workspace \"{}\"", rest), t!("aktuelle Fenster", "current windows"), "\u{E74E}", Action::SaveWorkspace { name: Some(rest.into()), replace: false }),
            (Kind::Workflow, Some(w)) => Manage::on(Verb::Edit, kind, w),
            (Kind::Workflow, None) => Manage::command(kind, tf!("Workflow „{}“ anlegen", "Create workflow \"{}\"", rest), t!("im Editor", "in Notepad"), "\u{E710}", Action::NewWorkflow(rest.into())),
        }
    }

    /// Command for an existing one.
    fn on(verb: Verb, kind: Kind, name: &str) -> Command {
        match verb {
            Verb::Rename => {
                let text = match kind {
                    Kind::Workspace => tf!("arbeitsbereich umbenennen {} in ", "rename workspace {} to ", name),
                    Kind::Workflow => tf!("workflow umbenennen {} in ", "rename workflow {} to ", name),
                };
                Manage::command(kind, tf!("„{}“ umbenennen …", "Rename \"{}\"…", name), t!("neuen Namen eingeben", "type the new name"), "\u{E8AC}", Action::Complete(text))
            }
            Verb::Delete => Manage::command(kind, tf!("„{}“ löschen", "Delete \"{}\"", name), t!("in den Papierkorb", "to the recycle bin"), "\u{E74D}", Action::Delete(kind, name.into())),
            Verb::Add => Manage::command(kind, tf!("Aktives Fenster zu „{}“ hinzufügen", "Add the active window to \"{}\"", name), "", "\u{E710}", Action::AddToWorkspace(name.into())),
            Verb::Edit | Verb::New => Manage::command(kind, tf!("„{}“ bearbeiten", "Edit \"{}\"", name), t!("im Editor", "in Notepad"), "\u{E70F}", Action::Edit(kind, name.into())),
        }
    }
}

impl Provider for Manage {
    fn find(&self, data: &Data, query: &Query, out: &mut Vec<Hit>) {
        /// Above everything the words would find on their own.
        const TOP: u32 = 3000;
        let Some((p, rest)) = spoken(&query.raw) else { return Manage::complete(data, query, out) };
        let names = names(data, p.kind);
        if p.verb == Verb::New {
            let old = names.into_iter().find(|w| w.to_lowercase() == rest.to_lowercase());
            out.push(Hit { score: TOP, command: Manage::new(p.kind, query, rest, old) });
            return;
        }
        if p.verb == Verb::Rename {
            // The longest name that fits: names may contain "to".
            let named = names.iter().filter_map(|w| after(rest, w).map(|r| (*w, r))).max_by_key(|(w, _)| w.len());
            if let Some((old, new)) = named.and_then(|(w, r)| ["to", "in", "zu", "nach"].iter().find_map(|s| after(r, s)).map(|new| (w, new))) {
                if !new.is_empty() {
                    let title = tf!("„{}“ in „{}“ umbenennen", "Rename \"{}\" to \"{}\"", old, new);
                    out.push(Hit { score: TOP, command: Manage::command(p.kind, title, "", "\u{E8AC}", Action::Rename(p.kind, old.clone(), new.to_string())) });
                    return;
                }
            }
        }
        let wanted = rest.to_lowercase();
        for w in names {
            let score = if wanted.is_empty() || after(rest, w).is_some() { Some(900) } else { fuzzy::score(&w.to_lowercase(), &wanted) };
            if let Some(score) = score {
                out.push(Hit { score: TOP + score, command: Manage::on(p.verb, p.kind, w) });
            }
        }
    }
}

// ------------------------------------------------------------ Activity

/// The timeline itself is a page of the palette (`ui::Page`); these are the
/// ways to it and its switches.
struct Activity;

impl Activity {
    fn command(id: Option<&str>, title: &str, detail: &str, glyph: &'static str, action: Action) -> Command {
        Command { id: id.map(|i| format!("activity:{i}")), title: title.into(), detail: detail.into(), category: Category::Lightbar, glyph, icon: None, action }
    }

    fn open(text: &str) -> Command {
        let title = if text.is_empty() { t!("Aktivitätsverlauf", "Activity timeline").to_string() } else { tf!("„{}“ im Aktivitätsverlauf suchen", "Search the activity timeline for \"{}\"", text) };
        Activity::command(text.is_empty().then_some("open"), &title, "", "\u{E81C}", Action::Timeline(text.into()))
    }

    fn clear() -> Command {
        Activity::command(None, t!("Aktivitätsverlauf löschen", "Clear activity history"), t!("endgültig", "for good"), "\u{E74D}", Action::ClearActivity)
    }

    fn switch(on: bool) -> Command {
        if on {
            Activity::command(None, t!("Aktivitätsverlauf einschalten", "Turn on the activity timeline"), t!("nur auf diesem PC", "on this PC only"), "\u{E81C}", Action::ActivityOn(true))
        } else {
            Activity::command(None, t!("Aktivitätsverlauf ausschalten", "Turn off the activity timeline"), "", "\u{E711}", Action::ActivityOn(false))
        }
    }

    fn pause(pause: bool) -> Command {
        if pause {
            Activity::command(None, t!("Aufzeichnung pausieren", "Pause activity recording"), "", "\u{E769}", Action::ActivityPause(true))
        } else {
            Activity::command(None, t!("Aufzeichnung fortsetzen", "Resume activity recording"), t!("pausiert", "paused"), "\u{E768}", Action::ActivityPause(false))
        }
    }

    fn exclusions() -> Command {
        Activity::command(None, t!("Ausnahmen des Aktivitätsverlaufs …", "Activity exclusions…"), t!("im Editor", "in Notepad"), "\u{E70F}", Action::ActivityExclusions)
    }
}

/// Switches listed below the timeline.
pub fn timeline_controls(data: &Data, by_app: bool) -> Vec<Command> {
    if !data.activity {
        return vec![Activity::switch(true), Activity::clear()];
    }
    let view = if by_app { t!("Nach Zeit ordnen", "Group by time") } else { t!("Nach Apps ordnen", "Group by app") };
    vec![Activity::command(None, view, t!("Strg+G", "Ctrl+G"), "\u{E8FD}", Action::TimelineByApp(!by_app)), Activity::pause(!data.activity_paused), Activity::exclusions(), Activity::clear(), Activity::switch(false)]
}

impl Provider for Activity {
    fn find(&self, data: &Data, query: &Query, out: &mut Vec<Hit>) {
        if let Some((Scope::Activity, rest)) = &query.scoped {
            // "activity timeline" is the command, not a search for "timeline".
            let named = ["activity timeline", "activity exclusions", "history timeline"].iter().any(|n| n.starts_with(query.lower.trim()));
            if data.activity && !named {
                out.push(Hit { score: 2000, command: Activity::open(rest) });
            }
        }
        let mut add = |names: &[&str], command: Command| {
            if let Some(score) = fuzzy::best(names.iter().copied(), &query.lower) {
                out.push(Hit { score, command });
            }
        };
        add(&["activity timeline", "timeline", "history", "aktivitätsverlauf", "verlauf"], Activity::open(""));
        add(&["clear activity history", "delete activity history", "aktivitätsverlauf löschen"], Activity::clear());
        add(&["turn on activity timeline", "turn off activity timeline", "aktivitätsverlauf einschalten", "aktivitätsverlauf ausschalten"], Activity::switch(!data.activity));
        if data.activity {
            add(&["pause activity recording", "resume activity recording", "aufzeichnung pausieren", "aufzeichnung fortsetzen"], Activity::pause(!data.activity_paused));
            add(&["activity exclusions", "ausnahmen aktivitätsverlauf"], Activity::exclusions());
        }
    }

    fn resolve(&self, data: &Data, id: &str) -> Option<Command> {
        (data.activity && id == "activity:open").then(|| Activity::open(""))
    }
}

// ----------------------------------------------------------- Workflows

struct Workflows;

impl Workflows {
    fn command(w: &crate::workflow::Info) -> Command {
        Command {
            id: Some(format!("workflow:{}", w.name)),
            title: w.name.clone(),
            detail: if w.description.is_empty() { t!("Workflow starten", "Run workflow").into() } else { w.description.clone() },
            category: Category::Workflow,
            glyph: "\u{E768}",
            icon: None,
            action: Action::Workflow(w.name.clone(), w.risks.clone(), Default::default()),
        }
    }

    fn cancel(status: &str) -> Command {
        Command { id: None, title: t!("Workflow anhalten", "Stop workflow").into(), detail: status.into(), category: Category::Workflow, glyph: "\u{E71A}", icon: None, action: Action::CancelWorkflow }
    }
}

impl Provider for Workflows {
    fn find(&self, data: &Data, query: &Query, out: &mut Vec<Hit>) {
        if let Some(s) = &data.running {
            if let Some(score) = fuzzy::best(["stop workflow", "cancel workflow", "workflow anhalten", "workflow abbrechen", "workflow"], &query.lower) {
                out.push(Hit { score: score + SCOPED_TOP, command: Workflows::cancel(s) });
            }
        }
        for w in &data.workflows {
            let lower = w.name.to_lowercase();
            // "workflow" alone lists them all.
            let rate = |q: &str| fuzzy::score(&lower, q).or_else(|| (q.len() >= 4 && "workflow".starts_with(q)).then_some(950));
            if let Some(score) = query.rate(&[Scope::Workflow, Scope::Open], rate) {
                out.push(Hit { score, command: Workflows::command(w) });
            }
        }
    }

    fn resolve(&self, data: &Data, id: &str) -> Option<Command> {
        let name = id.strip_prefix("workflow:")?;
        data.workflows.iter().find(|w| w.name == name).map(Workflows::command)
    }

    fn suggest(&self, data: &Data, out: &mut Vec<Command>) {
        out.extend(data.running.as_deref().map(Workflows::cancel));
        out.extend(data.workflows.iter().take(4).map(Workflows::command));
    }
}

/// A running workflow can always be stopped from the first row.
const SCOPED_TOP: u32 = 1500;

impl Provider for Workspaces {
    fn find(&self, data: &Data, query: &Query, out: &mut Vec<Hit>) {
        for name in &data.workspaces {
            let lower = name.to_lowercase();
            // "workspace" alone lists them all.
            let rate = |q: &str| fuzzy::score(&lower, q).or_else(|| ["workspace", "arbeitsbereich"].iter().any(|w| q.len() >= 4 && w.starts_with(q)).then_some(950));
            if let Some(score) = query.rate(&[Scope::Workspace, Scope::Open], rate) {
                out.push(Hit { score, command: Workspaces::command(name) });
            }
        }
    }

    fn resolve(&self, data: &Data, id: &str) -> Option<Command> {
        let name = id.strip_prefix("workspace:")?;
        data.workspaces.iter().find(|w| *w == name).map(|w| Workspaces::command(w))
    }

    fn suggest(&self, data: &Data, out: &mut Vec<Command>) {
        out.extend(data.workspaces.iter().take(4).map(|w| Workspaces::command(w)));
    }
}

// -------------------------------------------------------------- System

/// Commands with a value or an on/off state.
struct System;

const VOLUME: &[&str] = &["volume", "lautstärke", "vol"];
const BRIGHTNESS: &[&str] = &["brightness", "helligkeit"];

/// "volume 50", "helligkeit 70 %" → value; only whole percentages 0–100.
fn percent(names: &[&str], text: &str) -> Option<u8> {
    let (name, value) = text.split_once(char::is_whitespace)?;
    if !names.contains(&name) {
        return None;
    }
    let v: u8 = value.trim().trim_end_matches('%').trim_end().parse().ok()?;
    (v <= 100).then_some(v)
}

fn system(title: String, detail: String, glyph: &'static str, action: Action) -> Command {
    Command { id: None, title, detail, category: Category::System, glyph, icon: None, action }
}

impl Provider for System {
    fn find(&self, data: &Data, query: &Query, out: &mut Vec<Hit>) {
        let q = query.lower.as_str();
        let mut value = |names: &[&str], make: &dyn Fn(u8) -> Command, hint: Command| {
            if let Some(v) = percent(names, q) {
                out.push(Hit { score: 2 * fuzzy::EXACT, command: make(v) });
            } else if let Some(score) = fuzzy::best(names.iter().copied(), q) {
                out.push(Hit { score, command: hint });
            }
        };
        value(
            VOLUME,
            &|v| system(tf!("Lautstärke auf {} %", "Set volume to {} %", v), String::new(), "\u{E767}", Action::Volume(v)),
            system(t!("Lautstärke …", "Volume …").into(), tf!("jetzt {} %", "now {} %", data.volume), "\u{E767}", Action::Complete(t!("lautstärke ", "volume ").into())),
        );
        value(
            BRIGHTNESS,
            &|v| system(tf!("Helligkeit auf {} %", "Set brightness to {} %", v), t!("eingebauter Bildschirm", "built-in display").into(), "\u{E706}", Action::Brightness(v)),
            system(t!("Helligkeit …", "Brightness …").into(), t!("Wert eingeben, z. B. 70", "type a value, e.g. 70").into(), "\u{E706}", Action::Complete(t!("helligkeit ", "brightness ").into())),
        );

        let mut toggle = |words: &[&str], command: Command| {
            let title = command.title.to_lowercase();
            if let Some(score) = fuzzy::best(words.iter().copied().chain([title.as_str()]), q) {
                out.push(Hit { score, command });
            }
        };
        let title = if data.muted { t!("Ton einschalten", "Unmute sound") } else { t!("Ton stummschalten", "Mute sound") };
        toggle(&["mute", "unmute", "stumm", "sound"], system(title.into(), String::new(), "\u{E74F}", Action::Mute(!data.muted)));
        if let Some(muted) = data.mic_muted {
            let title = if muted { t!("Mikrofon einschalten", "Unmute microphone") } else { t!("Mikrofon stummschalten", "Mute microphone") };
            toggle(&["microphone", "mikrofon", "mic mute"], system(title.into(), String::new(), "\u{E720}", Action::MicMute(!muted)));
        }
        let title = if data.night_light { t!("Nachtlicht ausschalten", "Turn off night light") } else { t!("Nachtlicht einschalten", "Turn on night light") };
        toggle(&["night light", "nachtlicht"], system(title.into(), String::new(), "\u{E708}", Action::NightLight(!data.night_light)));
        if let Some(now) = data.power_mode {
            for m in crate::qsys::PowerMode::ALL.into_iter().filter(|m| *m != now) {
                toggle(&["power mode", "energiemodus"], system(m.label().into(), t!("Energiemodus", "Power mode").into(), "\u{E945}", Action::PowerMode(m)));
            }
        }
        let title = if data.autohide { t!("Leiste immer anzeigen", "Always show the taskbar") } else { t!("Leiste automatisch ausblenden", "Auto-hide the taskbar") };
        toggle(&["auto-hide", "autohide", "ausblenden"], Command { category: Category::Lightbar, ..system(title.into(), String::new(), "\u{E90E}", Action::Autohide(!data.autohide)) });
        let title = if data.private { t!("Präsentationsmodus beenden", "Turn off presentation mode") } else { t!("Präsentationsmodus einschalten", "Turn on presentation mode") };
        toggle(&["presentation mode", "präsentationsmodus"], Command { category: Category::Lightbar, ..system(title.into(), String::new(), "\u{E7B5}", Action::Presentation(!data.private)) });
    }
}

// ------------------------------------------------------ Fixed commands

/// Commands that always do the same: Lightbar's tools and power actions.
struct Fixed;

struct Entry {
    id: &'static str,
    de: &'static str,
    en: &'static str,
    /// More words to find it by, both languages, lower case, "|" between.
    words: &'static str,
    category: Category,
    glyph: &'static str,
    action: Action,
    /// Only without Explorer (otherwise Explorer provides it).
    shell: bool,
}

const fn entry(id: &'static str, de: &'static str, en: &'static str, words: &'static str, category: Category, glyph: &'static str, action: Action, shell: bool) -> Entry {
    Entry { id, de, en, words, category, glyph, action, shell }
}

static FIXED: &[Entry] = {
    use crate::menus::{P_LOCK, P_LOGOFF, P_RESTART, P_SHUTDOWN, P_SLEEP};
    use Category::{Lightbar, System, Workflow, Workspace};
    &[
        entry("lock", "Sperren", "Lock", "lock screen|bildschirm sperren", System, "\u{E72E}", Action::Power(P_LOCK), false),
        entry("sleep", "Energie sparen", "Sleep", "standby|suspend|schlafen", System, "\u{E708}", Action::Power(P_SLEEP), false),
        entry("signout", "Abmelden", "Sign out", "log off|logout", System, "\u{F3B1}", Action::Power(P_LOGOFF), false),
        entry("restart", "Neu starten", "Restart", "reboot|neustart", System, "\u{E777}", Action::Power(P_RESTART), false),
        entry("shutdown", "Herunterfahren", "Shut down", "shutdown|power off|ausschalten", System, "\u{E7E8}", Action::Power(P_SHUTDOWN), false),
        entry("awake", "Wach halten", "Keep awake", "stay awake|caffeine|no sleep", System, "\u{EC32}", Action::Awake(crate::awake::ID_FOREVER), false),
        entry("awake-off", "Wach halten beenden", "Stop keeping awake", "keep awake off|allow sleep", System, "\u{EC32}", Action::Awake(crate::awake::ID_OFF), false),
        entry("quick", "Schnelleinstellungen", "Quick settings", "wifi|wlan|bluetooth|volume", Lightbar, "\u{E9E9}", Action::Bar(bar::WM_BAR_QUICK, 0), false),
        entry("start", "Startmenü", "Start menu", "all apps|alle apps", Lightbar, "\u{E71D}", Action::Start, false),
        entry("winx", "Systemmenü (Win+X)", "System menu (Win+X)", "power user menu", Lightbar, "\u{E700}", Action::Bar(bar::WM_BAR_WINX, 0), false),
        entry("focus-taskbar", "Tastatur in die Leiste", "Focus the taskbar", "taskbar buttons|taskleiste", Lightbar, "\u{E90E}", Action::Bar(bar::WM_BAR_FOCUS, 0), false),
        entry("focus-tray", "Tastatur in den Infobereich", "Focus the tray icons", "notification area|tray", Lightbar, "\u{E90E}", Action::Bar(bar::WM_BAR_TRAYFOCUS, 0), false),
        entry("text", "Text aus Bildschirm kopieren", "Copy text from screen", "text extractor|ocr", Lightbar, "\u{E8D2}", Action::Bar(bar::WM_BAR_TEXTEXT, 0), false),
        entry("paste", "Erweitertes Einfügen", "Advanced Paste", "clipboard|zwischenablage|markdown|json", Lightbar, "\u{E77F}", Action::Bar(bar::WM_BAR_PASTE, crate::paste::MENU), false),
        entry("crop", "Fensterausschnitt anheften", "Crop and Lock", "live region|ausschnitt", Lightbar, "\u{E7A8}", Action::Bar(crate::crop::WM_BAR_CROP, 0), false),
        entry("fullscreen", "Aktives Fenster als Vollbild", "Full screen for the active window", "fullscreen|vollbild", Lightbar, "\u{E740}", Action::Bar(bar::WM_BAR_FULLSCREEN, 0), false),
        entry("shortcuts", "Tastenkürzel anpassen", "Customize shortcuts", "keyboard|hotkeys|tastatur", Lightbar, "\u{E765}", Action::EditShortcuts, false),
        entry("clear-history", "Befehlsverlauf löschen", "Clear command history", "forget recent commands", Lightbar, "\u{E74D}", Action::ClearHistory, false),
        entry("save-workspace", "Aktuelle Anordnung als Arbeitsbereich speichern", "Save current layout as workspace", "save workspace|new workspace|arbeitsbereich speichern", Workspace, "\u{E74E}", Action::SaveWorkspace { name: None, replace: false }, false),
        entry("workflow-examples", "Beispiel-Workflows hinzufügen", "Add example workflows", "workflow examples|coding mode|focus mode|meeting mode", Workflow, "\u{E710}", Action::ExampleWorkflows, false),
        entry("desktop", "Desktop anzeigen", "Show desktop", "minimize all|alle minimieren", Lightbar, "\u{E8FC}", Action::Bar(bar::WM_BAR_DESKTOP, 0), true),
        entry("task-view", "Aufgabenansicht", "Task View", "windows overview|virtual desktops", Lightbar, "\u{E7C4}", Action::Bar(bar::WM_BAR_TASKVIEW, 0), true),
        entry("desktop-new", "Neuer Desktop", "New desktop", "virtual desktop|virtueller desktop", Lightbar, "\u{E710}", Action::Bar(bar::WM_BAR_VDESK, 0), true),
        entry("notifications", "Benachrichtigungen", "Notifications", "notification center|mitteilungen", Lightbar, "\u{EA8F}", Action::Bar(bar::WM_BAR_NOTIFICATIONS, 0), true),
        entry("snip", "Bildschirmausschnitt", "Screen snip", "screenshot|bildschirmfoto", Lightbar, "\u{E8C6}", Action::Bar(bar::WM_BAR_SNIP, 0), true),
    ]
};

impl Fixed {
    fn command(e: &Entry) -> Command {
        Command {
            id: Some(format!("do:{}", e.id)),
            title: local(e.de, e.en).into(),
            detail: String::new(),
            category: e.category,
            glyph: e.glyph,
            icon: None,
            action: e.action.clone(),
        }
    }
}

impl Provider for Fixed {
    fn find(&self, data: &Data, query: &Query, out: &mut Vec<Hit>) {
        for e in FIXED.iter().filter(|e| data.shell || !e.shell) {
            let (de, en) = (e.de.to_lowercase(), e.en.to_lowercase());
            let rate = |q: &str| {
                let name = fuzzy::best([de.as_str(), en.as_str()], q);
                name.max(fuzzy::best(e.words.split('|'), q).map(|s| s - 50))
            };
            if let Some(score) = query.rate(&[Scope::Open], rate) {
                out.push(Hit { score, command: Fixed::command(e) });
            }
        }
    }

    fn resolve(&self, data: &Data, id: &str) -> Option<Command> {
        let id = id.strip_prefix("do:")?;
        FIXED.iter().find(|e| e.id == id && (data.shell || !e.shell)).map(Fixed::command)
    }

    fn suggest(&self, _: &Data, out: &mut Vec<Command>) {
        for id in ["quick", "text", "lock", "save-workspace"] {
            out.extend(FIXED.iter().find(|e| e.id == id).map(Fixed::command));
        }
    }
}

// ------------------------------------------------------------ Settings

/// Pages of Windows Settings, from the Start menu's table.
struct Settings;

impl Settings {
    fn command(&(de, en, uri, _): &(&'static str, &'static str, &'static str, &'static str)) -> Command {
        Command {
            id: Some(format!("page:{uri}")),
            title: local(de, en).into(),
            detail: String::new(),
            category: Category::Setting,
            glyph: "\u{E713}",
            icon: None,
            action: Action::Uri(uri.into()),
        }
    }
}

impl Provider for Settings {
    fn find(&self, _: &Data, query: &Query, out: &mut Vec<Hit>) {
        for page in crate::start::SETTINGS {
            let (de, en) = (page.0.to_lowercase(), page.1.to_lowercase());
            let rate = |q: &str| {
                let name = fuzzy::best([de.as_str(), en.as_str()], q);
                // Keywords are looser than names: rank them below.
                name.max(fuzzy::best(page.3.split(' '), q).map(|s| s - 100))
            };
            if let Some(score) = query.rate(&[Scope::Setting, Scope::Open], rate) {
                out.push(Hit { score, command: Settings::command(page) });
            }
        }
    }

    fn resolve(&self, _: &Data, id: &str) -> Option<Command> {
        let uri = id.strip_prefix("page:")?;
        crate::start::SETTINGS.iter().find(|p| p.2 == uri).map(Settings::command)
    }
}

// --------------------------------------------------------------- Files

/// Recently used documents and the Windows search index.
struct Files;

impl Files {
    fn command(name: &str, path: &str, detail: String) -> Command {
        Command {
            id: None,
            title: name.to_string(),
            detail,
            category: Category::File,
            glyph: "\u{E8A5}",
            icon: Some(path.to_string()),
            action: Action::Path(path.to_string()),
        }
    }
}

impl Files {
    fn send_copied() -> Command {
        Command { id: None, title: t!("Kopierte Dateien senden …", "Send copied files…").into(), detail: t!("App oder Workflow wählen", "choose an app or workflow").into(), category: Category::File, glyph: "\u{E724}", icon: None, action: Action::SendCopied }
    }
}

impl Provider for Files {
    fn suggest(&self, data: &Data, out: &mut Vec<Command>) {
        out.extend(data.copied.then(Files::send_copied));
    }

    fn find(&self, data: &Data, query: &Query, out: &mut Vec<Hit>) {
        if data.copied {
            if let Some(score) = fuzzy::best(["send copied files", "open copied files with", "kopierte dateien senden", "kopierte dateien öffnen mit"], &query.lower) {
                out.push(Hit { score, command: Files::send_copied() });
            }
        }
        if data.private {
            return;
        }
        // Without "search …" files stay below everything else: they arrive a
        // moment later and must not push other results away.
        let rank = |s: Option<u32>| s.map(|s| if s >= super::SCOPED { s } else { s / 3 });
        for (name, path) in &data.recent {
            let lower = name.to_lowercase();
            if let Some(score) = rank(query.rate(&[Scope::File, Scope::Open], |q| fuzzy::score(&lower, q))) {
                out.push(Hit { score, command: Files::command(name, path, t!("Zuletzt verwendet", "Recent").into()) });
            }
        }
        if data.files_for != query.file_text() {
            return;
        }
        for (name, path) in &data.files {
            // The same document may be in both lists.
            if data.recent.iter().any(|(n, _)| n.eq_ignore_ascii_case(name)) {
                continue;
            }
            let lower = name.to_lowercase();
            // Windows found it: it counts even if our matching disagrees.
            let score = rank(query.rate(&[Scope::File], |q| fuzzy::score(&lower, q).or(Some(150)))).unwrap_or(50);
            let folder = std::path::Path::new(path).parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
            out.push(Hit { score, command: Files::command(name, path, folder) });
        }
    }
}

// ----------------------------------------------------------------- Web

struct Web;

/// An address typed as such: with http(s)://, or a bare host like
/// "github.com/rust". File names ("notes.txt") are not addresses.
fn address(text: &str) -> Option<String> {
    let lower = text.to_ascii_lowercase();
    if lower.starts_with("https://") || lower.starts_with("http://") {
        return crate::ai_tools::check_url(text).ok();
    }
    let host = lower.split(['/', '?', '#']).next()?;
    let (name, tld) = host.rsplit_once('.')?;
    let file = ["exe", "txt", "md", "pdf", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "zip", "png", "jpg", "rs", "py", "js", "ts", "json", "html", "lnk", "bat", "cmd", "ps1", "msi", "dll", "ini", "log", "csv"].contains(&tld);
    let ok = !file && !name.is_empty() && tld.len() >= 2 && tld.bytes().all(|b| b.is_ascii_alphabetic()) && host.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-');
    ok.then(|| crate::ai_tools::check_url(&format!("https://{text}")).ok()).flatten()
}

impl Provider for Web {
    fn find(&self, _: &Data, query: &Query, out: &mut Vec<Hit>) {
        let make = |title: String, uri: String| Command { id: None, title, detail: String::new(), category: Category::Web, glyph: "\u{E774}", icon: None, action: Action::Uri(uri) };
        let (text, scoped) = match &query.scoped {
            Some((Scope::Web, rest)) => (rest.as_str(), true),
            Some((Scope::Open, rest)) if address(rest).is_some() => (rest.as_str(), true),
            _ => (query.raw.as_str(), false),
        };
        if let Some(uri) = address(text) {
            out.push(Hit { score: 950, command: make(tf!("{} öffnen", "Open {}", text), uri) });
        }
        let score = if scoped { 940 } else { 10 };
        out.push(Hit { score, command: make(tf!("„{}“ im Web suchen", "Search the web for \"{}\"", text), format!("https://duckduckgo.com/?q={}", crate::util::url_encode(text))) });
    }
}

// ------------------------------------------------------------------ AI

/// Optional: hands the text to the assistant, if the user has set one up.
struct Ai;

impl Provider for Ai {
    fn find(&self, data: &Data, query: &Query, out: &mut Vec<Hit>) {
        let question = query.raw.trim_start_matches('?').trim();
        if !data.ai || question.is_empty() {
            return;
        }
        let score = if query.raw.starts_with('?') { 3 * fuzzy::EXACT } else { 5 };
        let command = Command {
            id: None,
            title: tf!("„{}“ fragen", "Ask \"{}\"", question),
            detail: String::new(),
            category: Category::Ai,
            glyph: "\u{E8BD}",
            icon: None,
            action: Action::Ask(question.to_string()),
        };
        out.push(Hit { score, command });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses() {
        assert_eq!(address("github.com/rust").as_deref(), Some("https://github.com/rust"));
        assert_eq!(address("http://example.com").as_deref(), Some("http://example.com"));
        for no in ["notes.txt", "hello", "a b.com", "file:///c:/x", "1.5", "user:pw@evil.com", ".com", "\\\\server\\x"] {
            assert_eq!(address(no), None, "{no}");
        }
    }

    #[test]
    fn fixed_commands_have_unique_ids() {
        for (i, e) in FIXED.iter().enumerate() {
            assert!(!e.de.is_empty() && !e.en.is_empty());
            assert!(!FIXED[..i].iter().any(|o| o.id == e.id), "{}", e.id);
            assert_eq!(e.words, e.words.to_lowercase());
        }
    }

    #[test]
    fn shell_only_commands_need_shell_mode() {
        let mut d = Data::default();
        assert!(Fixed.resolve(&d, "do:task-view").is_none());
        d.shell = true;
        assert!(Fixed.resolve(&d, "do:task-view").is_some());
    }

    #[test]
    fn percentages() {
        assert_eq!(percent(VOLUME, "vol 7"), Some(7));
        assert_eq!(percent(VOLUME, "volume 50 %"), Some(50));
        assert_eq!(percent(VOLUME, "brightness 50"), None);
        assert_eq!(percent(VOLUME, "volume"), None);
        assert_eq!(percent(BRIGHTNESS, "helligkeit 256"), None);
    }
}
