//! Nutzer-Einstellungen in `%APPDATA%\Lightbar\settings.txt` (key=value).
//! Ersetzt die frühere Marker-Datei `mono-tray`, die beim ersten Laden
//! übernommen und entfernt wird.
//!
//! Geschrieben wird atomar (`util::write_atomic`). Unbekannte Zeilen (von
//! einer neueren oder älteren Version) bleiben beim Speichern erhalten, damit
//! ein Wechsel der Version keine Einstellungen verliert.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

/// Womit ein Snip (Win+Shift+S im Shell-Modus) nach dem Speichern zum
/// Bearbeiten geöffnet wird (Markieren, Zeichnen, Zuschneiden).
///
/// Kein Snipping Tool: Über seinen Ausführungsalias (der einzige Weg ohne
/// Explorer) öffnet es nur ein leeres Fenster, die Datei auf der
/// Befehlszeile übergeht es (Test auf dem ARM64-Gerät). Paint nimmt sie an.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SnipEditor {
    Paint,
    None,
}

impl SnipEditor {
    pub const ALL: [SnipEditor; 2] = [SnipEditor::Paint, SnipEditor::None];
    pub fn key(self) -> &'static str {
        match self {
            SnipEditor::Paint => "paint",
            SnipEditor::None => "none",
        }
    }
    fn parse(s: &str) -> Option<Self> {
        // Frühere Wahl „snipping_tool“ öffnete ein leeres Fenster: jetzt Paint.
        if s == "snipping_tool" {
            return Some(SnipEditor::Paint);
        }
        Self::ALL.into_iter().find(|e| e.key() == s)
    }
}

/// Startsymbol. Standard ist der eigene Orb: Das Windows-Logo ist eine Marke
/// von Microsoft und soll nicht ungefragt erscheinen.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum StartLogo {
    Orb,
    Windows,
    Tux,
}

impl StartLogo {
    fn key(self) -> &'static str {
        match self {
            StartLogo::Orb => "orb",
            StartLogo::Windows => "windows",
            StartLogo::Tux => "tux",
        }
    }
    fn parse(s: &str) -> Option<Self> {
        [StartLogo::Orb, StartLogo::Windows, StartLogo::Tux].into_iter().find(|l| l.key() == s)
    }
}

/// Größe der Leiste. `Auto` folgt Windows ("Kleinere Taskleistenschaltflächen"
/// → klein, sonst normal); eine eigene Wahl übersteuert die Windows-Einstellung.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BarSize {
    Auto,
    Small,
    Normal,
    Large,
    XLarge,
}

impl BarSize {
    /// Alle festen Größen (ohne `Auto`), von klein nach groß.
    pub const ALL: [BarSize; 4] = [BarSize::Small, BarSize::Normal, BarSize::Large, BarSize::XLarge];

    pub fn key(self) -> &'static str {
        match self {
            BarSize::Auto => "auto",
            BarSize::Small => "small",
            BarSize::Normal => "normal",
            BarSize::Large => "large",
            BarSize::XLarge => "xlarge",
        }
    }
    fn parse(s: &str) -> Option<Self> {
        [BarSize::Auto, BarSize::Small, BarSize::Normal, BarSize::Large, BarSize::XLarge].into_iter().find(|b| b.key() == s)
    }
    /// Tatsächliche Größe: `Auto` wird je nach Windows-Einstellung klein oder normal.
    pub fn resolve(self, windows_small: bool) -> BarSize {
        match self {
            BarSize::Auto if windows_small => BarSize::Small,
            BarSize::Auto => BarSize::Normal,
            s => s,
        }
    }
}

/// Was die Uhr zeigt (ohne eigenes Format, siehe `clock_format`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ClockDisplay {
    /// Uhrzeit und kurzes Datum, wie Windows.
    DateTime,
    TimeOnly,
    /// Uhrzeit, darunter Wochentag und Datum ("Do. 22.10.2026").
    WeekdayDate,
    /// Uhrzeit und Datum ohne Jahr ("22.10.").
    ShortDate,
}

impl ClockDisplay {
    fn key(self) -> &'static str {
        match self {
            ClockDisplay::DateTime => "datetime",
            ClockDisplay::TimeOnly => "time",
            ClockDisplay::WeekdayDate => "weekday",
            ClockDisplay::ShortDate => "short",
        }
    }
    fn parse(s: &str) -> Option<Self> {
        [ClockDisplay::DateTime, ClockDisplay::TimeOnly, ClockDisplay::WeekdayDate, ClockDisplay::ShortDate].into_iter().find(|c| c.key() == s)
    }
}

/// Schrift für die Texte der Leiste (Uhr, Eingabesprache, Suche).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BarFont {
    SegoeVariable,
    Segoe,
    Bahnschrift,
    CascadiaMono,
    Consolas,
}

impl BarFont {
    pub const ALL: [BarFont; 5] = [BarFont::SegoeVariable, BarFont::Segoe, BarFont::Bahnschrift, BarFont::CascadiaMono, BarFont::Consolas];

    fn key(self) -> &'static str {
        match self {
            BarFont::SegoeVariable => "segoe-variable",
            BarFont::Segoe => "segoe",
            BarFont::Bahnschrift => "bahnschrift",
            BarFont::CascadiaMono => "cascadia-mono",
            BarFont::Consolas => "consolas",
        }
    }
    fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|f| f.key() == s)
    }
    /// Name im Menü.
    pub fn label(self) -> &'static str {
        match self {
            BarFont::SegoeVariable => "Segoe UI Variable",
            BarFont::Segoe => "Segoe UI",
            BarFont::Bahnschrift => "Bahnschrift",
            BarFont::CascadiaMono => "Cascadia Mono",
            BarFont::Consolas => "Consolas",
        }
    }
    /// GDI-Familienname. Segoe UI Variable heißt dort nach ihrer optischen
    /// Größe; für Text in 12–16 px passt "Text".
    pub fn face(self) -> &'static str {
        match self {
            BarFont::SegoeVariable => "Segoe UI Variable Text",
            f => f.label(),
        }
    }
}

/// Position der Leiste. `Auto` folgt Windows (`TaskbarLocation`); im
/// Shell-Modus gibt es ohne Explorer keine Windows-Einstellung dafür.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BarEdge {
    Auto,
    Bottom,
    Top,
    Left,
    Right,
}

impl BarEdge {
    pub const ALL: [BarEdge; 5] = [BarEdge::Auto, BarEdge::Bottom, BarEdge::Top, BarEdge::Left, BarEdge::Right];

    fn key(self) -> &'static str {
        match self {
            BarEdge::Auto => "auto",
            BarEdge::Bottom => "bottom",
            BarEdge::Top => "top",
            BarEdge::Left => "left",
            BarEdge::Right => "right",
        }
    }
    fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|e| e.key() == s)
    }
}

/// Ecken fremder App-Fenster (DWMWA_WINDOW_CORNER_PREFERENCE, Windows 11).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum WindowCorners {
    Default,
    Square,
    Round,
    SmallRound,
}

impl WindowCorners {
    pub const ALL: [WindowCorners; 4] = [WindowCorners::Default, WindowCorners::Square, WindowCorners::Round, WindowCorners::SmallRound];

    fn key(self) -> &'static str {
        match self {
            WindowCorners::Default => "default",
            WindowCorners::Square => "square",
            WindowCorners::Round => "round",
            WindowCorners::SmallRound => "small",
        }
    }
    fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|c| c.key() == s)
    }
}

/// Farben der Leiste und ihrer Popups (`theme`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ColorTheme {
    /// Wie Windows' Taskleiste: hell/dunkel, Akzentfarbe, Kontrastdesign.
    Windows,
    /// Lightbars eigene Farben, unabhängig von Windows.
    Dark,
    Light,
}

impl ColorTheme {
    pub const ALL: [ColorTheme; 3] = [ColorTheme::Windows, ColorTheme::Dark, ColorTheme::Light];

    fn key(self) -> &'static str {
        match self {
            ColorTheme::Windows => "windows",
            ColorTheme::Dark => "dark",
            ColorTheme::Light => "light",
        }
    }
    fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|c| c.key() == s)
    }
}

/// Rahmen- bzw. Titelleistenfarbe fremder App-Fenster (DWM, Windows 11).
/// `None` gilt nur für den Rahmen (kein Rahmen), `Dark` nur für die Titelleiste.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FrameColor {
    Default,
    Accent,
    Dark,
    None,
}

impl FrameColor {
    pub const BORDER: [FrameColor; 3] = [FrameColor::Default, FrameColor::Accent, FrameColor::None];
    pub const TITLE: [FrameColor; 3] = [FrameColor::Default, FrameColor::Accent, FrameColor::Dark];

    fn key(self) -> &'static str {
        match self {
            FrameColor::Default => "default",
            FrameColor::Accent => "accent",
            FrameColor::Dark => "dark",
            FrameColor::None => "none",
        }
    }
    fn parse(s: &str) -> Option<Self> {
        [FrameColor::Default, FrameColor::Accent, FrameColor::Dark, FrameColor::None].into_iter().find(|c| c.key() == s)
    }
}

/// Erlaubte Stufen der Schriftgröße (Prozent der Leisten-Schrift).
pub const FONT_SCALES: [u16; 6] = [80, 90, 100, 110, 125, 150];

#[derive(Clone)]
pub struct Settings {
    pub mono_tray: bool,
    pub clock_seconds: bool,
    pub show_usage: bool,
    /// Je Dienst abschaltbar (z. B. Claude dauerhaft gedrosselt, Codex weiter zeigen).
    pub usage_claude: bool,
    pub usage_codex: bool,
    pub start_logo: StartLogo,
    /// Präsentationsmodus (Streamen, Bildschirm teilen): keine persönlichen
    /// Daten – Name, zuletzt verwendete Dateien, Dateitreffer.
    pub presentation: bool,
    /// Kontobild statt Anfangsbuchstabe im Startmenü.
    pub start_avatar: bool,
    /// Sprache der Oberfläche (auto = Windows-Anzeigesprache).
    pub language: crate::i18n::LangSetting,
    /// Eingabesprache ("DEU"/"ENG") anzeigen, wenn mehrere Layouts installiert sind.
    pub input_lang: bool,
    /// Suchfeld in der Leiste. Standard aus – auch wenn Windows es zeigt
    /// (stört meist nur, Win-Taste + Tippen sucht ja schon).
    pub taskbar_search: bool,
    /// Kalenderwochen im Kalender. Standard aus, wie bei Windows.
    pub week_numbers: bool,
    /// Größe der Leiste (Dicke, Symbole, Buttons, Schrift).
    pub bar_size: BarSize,
    pub clock_display: ClockDisplay,
    /// Eigenes Uhrformat (leer = Regionalformat), nur in settings.txt
    /// einstellbar: Bildmuster von GetTimeFormatEx/GetDateFormatEx, zwei
    /// Zeilen durch `|` getrennt, z. B. `HH:mm|ddd dd.MM.`. Ohne `|` gilt das
    /// Muster für die Uhrzeit, das Datum folgt `clock_display`; nichts nach
    /// dem `|` = keine Datumszeile.
    pub clock_format: String,
    pub bar_font: BarFont,
    /// Uhrzeit fett.
    pub clock_bold: bool,
    /// Akkustand in Prozent neben dem Akkusymbol (waagerechte Leiste).
    pub battery_percent: bool,
    /// Durchsichtigkeit der Leiste in Prozent (0 = deckend, höchstens
    /// `MAX_TRANSPARENCY`, damit sie lesbar bleibt).
    pub bar_transparency: u8,
    /// Generativer Hintergrund im Shell-Modus (statt Schwarz).
    pub bg_enabled: bool,
    /// Bei jedem Start ein neues Bild; aus = Bild bleibt bis "Neu erzeugen".
    pub bg_random: bool,
    /// Musterkategorie (`None` = alle).
    pub bg_category: Option<crate::genbg::patterns::Category>,
    /// Feste Palette (`None` = je Bild zufällig).
    pub bg_palette: Option<crate::genbg::palette::PaletteId>,
    pub bg_complexity: crate::genbg::generator::Complexity,
    /// Langsame Animation (Standard aus: statisches Bild kostet nichts).
    pub bg_animate: bool,
    /// Sparmodus: kleiner Zeichenpuffer, niedrige Komplexität, keine Animation.
    pub bg_low_memory: bool,
    /// Weniger Bewegung (zusätzlich zur Windows-Einstellung).
    pub bg_reduced_motion: bool,
    /// Kante der Leiste (Auto = wie Windows).
    pub bar_edge: BarEdge,
    /// Textgröße der Leiste in Prozent (eine der `FONT_SCALES`).
    pub font_scale: u16,
    /// Vollbildmodus: App-Fenster ohne Titelleiste und Rahmen, füllen den
    /// Arbeitsbereich ihres Bildschirms.
    pub fullscreen_all: bool,
    pub window_corners: WindowCorners,
    pub window_border: FrameColor,
    pub title_bar: FrameColor,
    pub color_theme: ColorTheme,
    /// Nachtlicht der Schnelleinstellungen (warme Farben über die Gamma-Rampe).
    pub night_light: bool,
    /// Ordner für Snips (Win+Shift+S im Shell-Modus); leer = Windows'
    /// Ordner „Bildschirmfotos“ (bekannter Ordner, folgt OneDrive).
    pub snip_folder: String,
    pub snip_editor: SnipEditor,
    /// Shell mode: run Windows' host for Store apps and Settings (`apphost`).
    pub store_apps: bool,
    /// Command Center (Win+Alt+Space, `command`).
    pub command_center: bool,
    /// Remember which commands were used there (ids only, commands.txt).
    pub command_history: bool,
    /// Record the activity timeline (only if the user switched it on).
    pub activity: bool,
    /// Paused by the user; stays so after a restart.
    pub activity_paused: bool,
    pub activity_titles: bool,
    /// Days the timeline is kept.
    pub activity_days: u32,
    /// Contextual buttons on the bar, and which kinds (`context.rs`).
    pub context_bar: bool,
    pub context_dev: bool,
    pub context_media: bool,
    pub context_calls: bool,
    pub context_workflows: bool,
    /// Highlight apps that open the dragged files.
    pub context_drag: bool,
}

/// Obergrenze für `bar_transparency`.
pub const MAX_TRANSPARENCY: u8 = 70;

// Usage-Anzeige standardmäßig aus: Sie liest lokale Logins und nutzt nicht
// offiziell dokumentierte Schnittstellen – das soll man bewusst einschalten.
const DEFAULTS: Settings = Settings { mono_tray: false, clock_seconds: false, show_usage: false, usage_claude: true, usage_codex: true, start_logo: StartLogo::Orb, presentation: false, start_avatar: true, language: crate::i18n::LangSetting::Auto, input_lang: true, taskbar_search: false, week_numbers: false, bar_size: BarSize::Auto, clock_display: ClockDisplay::DateTime, clock_format: String::new(), bar_font: BarFont::SegoeVariable, clock_bold: false, battery_percent: true, bar_transparency: 0, bg_enabled: true, bg_random: true, bg_category: None, bg_palette: None, bg_complexity: crate::genbg::generator::Complexity::Medium, bg_animate: false, bg_low_memory: false, bg_reduced_motion: false, bar_edge: BarEdge::Auto, font_scale: 100, fullscreen_all: false, window_corners: WindowCorners::Default, window_border: FrameColor::Default, title_bar: FrameColor::Default, color_theme: ColorTheme::Windows, night_light: false, snip_folder: String::new(), snip_editor: SnipEditor::Paint, store_apps: true, command_center: true, command_history: true, activity: false, activity_paused: false, activity_titles: true, activity_days: 14, context_bar: true, context_dev: true, context_media: true, context_calls: true, context_workflows: true, context_drag: true };

static CURRENT: Mutex<Option<Settings>> = Mutex::new(None);
/// Zeilen aus settings.txt, die diese Version nicht kennt. Beim Speichern
/// werden sie unverändert wieder angehängt.
static EXTRA: Mutex<Vec<String>> = Mutex::new(Vec::new());
/// Das Laden ist gescheitert (Datei da, aber nicht lesbar): dann nicht
/// überschreiben, sonst wären die gespeicherten Einstellungen still weg.
static LOAD_FAILED: AtomicBool = AtomicBool::new(false);

/// Schlüssel, die diese Version kennt (auch frühere, die beim Speichern entfallen:
/// `windows_logo` bis 0.2.2; `glow` des entfernten Leuchtrands).
const KNOWN: &[&str] = &[
    "glow",
    "mono_tray",
    "clock_seconds",
    "show_usage",
    "usage_claude",
    "usage_codex",
    "start_logo",
    "windows_logo",
    "presentation",
    "start_avatar",
    "language",
    "input_lang",
    "taskbar_search",
    "week_numbers",
    "bar_size",
    "clock_display",
    "clock_format",
    "bar_font",
    "clock_bold",
    "battery_percent",
    "bar_transparency",
    "bg_enabled",
    "bg_random",
    "bg_category",
    "bg_palette",
    "bg_complexity",
    "bg_animate",
    "bg_low_memory",
    "bg_reduced_motion",
    "bar_edge",
    "font_scale",
    "fullscreen_all",
    "window_corners",
    "window_border",
    "title_bar",
    "color_theme",
    "night_light",
    "snip_folder",
    "snip_editor",
    "store_apps",
    "command_center",
    "command_history",
    "activity",
    "activity_paused",
    "activity_titles",
    "activity_days",
    "context_bar",
    "context_dev",
    "context_media",
    "context_calls",
    "context_workflows",
    "context_drag",
];

/// Nächste erlaubte Stufe der Schriftgröße (von Hand eingetragene Werte).
pub fn nearest_scale(p: u16) -> u16 {
    FONT_SCALES.into_iter().min_by_key(|&s| s.abs_diff(p)).unwrap_or(100)
}

fn dir() -> Option<PathBuf> {
    crate::util::data_dir()
}

/// Inhalt von settings.txt auswerten. Zurück kommen die Einstellungen und die
/// unbekannten `key=value`-Zeilen (unverändert, je Schlüssel die erste).
fn parse(text: &str) -> (Settings, Vec<String>) {
    let mut s = DEFAULTS;
    let mut extra: Vec<String> = Vec::new();
    for line in text.lines() {
        let Some((k, v)) = line.split_once('=') else { continue };
        let (k, v) = (k.trim(), v.trim());
        let on = v == "1" || v == "true";
        match k {
            "mono_tray" => s.mono_tray = on,
            "clock_seconds" => s.clock_seconds = on,
            "show_usage" => s.show_usage = on,
            "usage_claude" => s.usage_claude = on,
            "usage_codex" => s.usage_codex = on,
            "start_logo" => s.start_logo = StartLogo::parse(v).unwrap_or(s.start_logo),
            // Frühere Ja/Nein-Einstellung (bis 0.2.2).
            "windows_logo" if on => s.start_logo = StartLogo::Windows,
            "presentation" => s.presentation = on,
            "start_avatar" => s.start_avatar = on,
            "language" => s.language = crate::i18n::LangSetting::parse(v).unwrap_or(s.language),
            "input_lang" => s.input_lang = on,
            "battery_percent" => s.battery_percent = on,
            "bar_transparency" => {
                if let Ok(p) = v.trim_end_matches('%').trim().parse::<u8>() {
                    s.bar_transparency = p.min(MAX_TRANSPARENCY);
                }
            }
            "bg_enabled" => s.bg_enabled = on,
            "bg_random" => s.bg_random = on,
            "bg_category" => s.bg_category = crate::genbg::patterns::Category::parse(v),
            "bg_palette" => s.bg_palette = crate::genbg::palette::PaletteId::parse(v),
            "bg_complexity" => s.bg_complexity = crate::genbg::generator::Complexity::parse(v).unwrap_or(s.bg_complexity),
            "bg_animate" => s.bg_animate = on,
            "bg_low_memory" => s.bg_low_memory = on,
            "bg_reduced_motion" => s.bg_reduced_motion = on,
            "bar_edge" => s.bar_edge = BarEdge::parse(v).unwrap_or(s.bar_edge),
            "font_scale" => {
                if let Ok(p) = v.trim_end_matches('%').trim().parse::<u16>() {
                    s.font_scale = nearest_scale(p);
                }
            }
            "fullscreen_all" => s.fullscreen_all = on,
            "window_corners" => s.window_corners = WindowCorners::parse(v).unwrap_or(s.window_corners),
            "window_border" => s.window_border = FrameColor::parse(v).filter(|c| FrameColor::BORDER.contains(c)).unwrap_or(s.window_border),
            "title_bar" => s.title_bar = FrameColor::parse(v).filter(|c| FrameColor::TITLE.contains(c)).unwrap_or(s.title_bar),
            "color_theme" => s.color_theme = ColorTheme::parse(v).unwrap_or(s.color_theme),
            "taskbar_search" => s.taskbar_search = on,
            "week_numbers" => s.week_numbers = on,
            "bar_size" => s.bar_size = BarSize::parse(v).unwrap_or(s.bar_size),
            "clock_display" => s.clock_display = ClockDisplay::parse(v).unwrap_or(s.clock_display),
            "clock_format" => s.clock_format = v.to_string(),
            "bar_font" => s.bar_font = BarFont::parse(v).unwrap_or(s.bar_font),
            "clock_bold" => s.clock_bold = on,
            "night_light" => s.night_light = on,
            "snip_folder" => s.snip_folder = v.trim().to_string(),
            "snip_editor" => s.snip_editor = SnipEditor::parse(v.trim()).unwrap_or(s.snip_editor),
            "store_apps" => s.store_apps = on,
            "command_center" => s.command_center = on,
            "command_history" => s.command_history = on,
            "activity" => s.activity = on,
            "activity_paused" => s.activity_paused = on,
            "activity_titles" => s.activity_titles = on,
            "context_bar" => s.context_bar = on,
            "context_dev" => s.context_dev = on,
            "context_media" => s.context_media = on,
            "context_calls" => s.context_calls = on,
            "context_workflows" => s.context_workflows = on,
            "context_drag" => s.context_drag = on,
            "activity_days" => s.activity_days = v.parse().ok().filter(|d| (1..=365).contains(d)).unwrap_or(DEFAULTS.activity_days),
            _ => {
                let seen = extra.iter().any(|l| l.split_once('=').is_some_and(|(e, _)| e.trim() == k));
                if !k.is_empty() && !KNOWN.contains(&k) && !seen {
                    extra.push(line.trim_end().to_string());
                }
            }
        }
    }
    (s, extra)
}

#[cfg(test)]
pub fn parse_text(text: &str) -> Settings {
    parse(text).0
}

/// Text für settings.txt: bekannte Einstellungen, danach die unbekannten Zeilen.
fn serialize(s: &Settings, extra: &[String]) -> String {
    let b = |v: bool| if v { "1" } else { "0" };
    let mut text = format!(
        "mono_tray={}\nclock_seconds={}\nshow_usage={}\nusage_claude={}\nusage_codex={}\nstart_logo={}\npresentation={}\nstart_avatar={}\nlanguage={}\ninput_lang={}\ntaskbar_search={}\nweek_numbers={}\nbar_size={}\nclock_display={}\nclock_format={}\nbar_font={}\nclock_bold={}\nbattery_percent={}\nbar_transparency={}\nbg_enabled={}\nbg_random={}\nbg_category={}\nbg_palette={}\nbg_complexity={}\nbg_animate={}\nbg_low_memory={}\nbg_reduced_motion={}\nbar_edge={}\nfont_scale={}\nfullscreen_all={}\nwindow_corners={}\nwindow_border={}\ntitle_bar={}\ncolor_theme={}\nnight_light={}\nsnip_folder={}\nsnip_editor={}\nstore_apps={}\ncommand_center={}\ncommand_history={}\nactivity={}\nactivity_paused={}\nactivity_titles={}\nactivity_days={}\ncontext_bar={}\ncontext_dev={}\ncontext_media={}\ncontext_calls={}\ncontext_workflows={}\ncontext_drag={}\n",
        b(s.mono_tray),
        b(s.clock_seconds),
        b(s.show_usage),
        b(s.usage_claude),
        b(s.usage_codex),
        s.start_logo.key(),
        b(s.presentation),
        b(s.start_avatar),
        s.language.key(),
        b(s.input_lang),
        b(s.taskbar_search),
        b(s.week_numbers),
        s.bar_size.key(),
        s.clock_display.key(),
        // Ein Zeilenumbruch würde die Datei zerlegen.
        s.clock_format.replace(['\r', '\n'], ""),
        s.bar_font.key(),
        b(s.clock_bold),
        b(s.battery_percent),
        s.bar_transparency.min(MAX_TRANSPARENCY),
        b(s.bg_enabled),
        b(s.bg_random),
        s.bg_category.map_or("all", |c| c.key()),
        s.bg_palette.map_or("random", |p| p.key()),
        s.bg_complexity.key(),
        b(s.bg_animate),
        b(s.bg_low_memory),
        b(s.bg_reduced_motion),
        s.bar_edge.key(),
        nearest_scale(s.font_scale),
        b(s.fullscreen_all),
        s.window_corners.key(),
        s.window_border.key(),
        s.title_bar.key(),
        s.color_theme.key(),
        b(s.night_light),
        s.snip_folder.replace(['\r', '\n'], ""),
        s.snip_editor.key(),
        b(s.store_apps),
        b(s.command_center),
        b(s.command_history),
        b(s.activity),
        b(s.activity_paused),
        b(s.activity_titles),
        s.activity_days,
        b(s.context_bar),
        b(s.context_dev),
        b(s.context_media),
        b(s.context_calls),
        b(s.context_workflows),
        b(s.context_drag)
    );
    for line in extra {
        text.push_str(line);
        text.push('\n');
    }
    text
}

fn load() -> Settings {
    let Some(dir) = dir() else { return DEFAULTS };
    let file = dir.join("settings.txt");
    // Kurz gesperrt (Virenscanner, Synchronisierung)? Ein paarmal versuchen.
    // Kaputte Zeichen nach einer Handbearbeitung kosten nur diese Zeile.
    let mut read = std::fs::read(&file);
    for _ in 0..5 {
        match &read {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                std::thread::sleep(std::time::Duration::from_millis(200));
                read = std::fs::read(&file);
            }
            _ => break,
        }
    }
    match read {
        Ok(bytes) => {
            let (s, extra) = parse(&String::from_utf8_lossy(&bytes));
            if let Ok(mut e) = EXTRA.lock() {
                *e = extra;
            }
            LOAD_FAILED.store(false, Ordering::Relaxed);
            remember_stamp();
            s
        }
        // Nicht lesbar: mit Standardwerten laufen, die Datei aber nicht
        // überschreiben (sonst wäre z. B. der Präsentationsmodus still weg).
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            crate::util::log(&format!("settings.txt nicht lesbar ({e}) – Standardwerte für diese Sitzung"));
            LOAD_FAILED.store(true, Ordering::Relaxed);
            DEFAULTS
        }
        Err(_) => {
            LOAD_FAILED.store(false, Ordering::Relaxed);
            // Erster Start: Übernahme der alten Marker-Datei.
            let mut s = DEFAULTS;
            let mono = dir.join("mono-tray");
            s.mono_tray = mono.exists();
            save(&s);
            let _ = std::fs::remove_file(mono);
            s
        }
    }
}

fn save(s: &Settings) {
    let Some(dir) = dir() else { return };
    let extra = EXTRA.lock().map(|e| e.clone()).unwrap_or_default();
    let written = crate::util::write_atomic(&dir.join("settings.txt"), serialize(s, &extra).as_bytes());
    remember_stamp();
    if let Err(e) = written {
        crate::util::log(&format!("settings.txt nicht speicherbar ({e})"));
    }
}

/// Änderungszeit von settings.txt beim letzten Lesen oder Schreiben.
static STAMP: Mutex<Option<std::time::SystemTime>> = Mutex::new(None);

fn file_stamp() -> Option<std::time::SystemTime> {
    std::fs::metadata(dir()?.join("settings.txt")).ok()?.modified().ok()
}

fn remember_stamp() {
    let now = file_stamp();
    if let Ok(mut s) = STAMP.lock() {
        *s = now;
    }
}

/// settings.txt von Hand geändert (z. B. `clock_format`, das nur dort
/// einstellbar ist)? Dann neu lesen. `true`, wenn neu gelesen wurde.
pub fn reload_if_changed() -> bool {
    let now = file_stamp();
    let known = STAMP.lock().ok().and_then(|s| *s);
    if now.is_none() || now == known {
        return false;
    }
    let s = load();
    if LOAD_FAILED.load(Ordering::Relaxed) {
        return false;
    }
    if let Ok(mut g) = CURRENT.lock() {
        *g = Some(s);
    }
    true
}

pub fn get() -> Settings {
    let mut g = match CURRENT.lock() {
        Ok(g) => g,
        Err(_) => return DEFAULTS,
    };
    g.get_or_insert_with(load).clone()
}

/// Einstellung ändern und sofort speichern. War die Datei beim Laden nicht
/// lesbar, wird sie vorher noch einmal gelesen (gelingt das, gilt die Änderung
/// auf den gespeicherten Werten). Bleibt sie unlesbar, gilt die Änderung nur
/// für diese Sitzung, und die Datei bleibt unangetastet.
pub fn update(f: impl FnOnce(&mut Settings)) {
    // Von Hand geändert (Editor offen)? Erst übernehmen, sonst überschriebe
    // das Speichern die Änderung.
    reload_if_changed();
    let mut s = get();
    if LOAD_FAILED.load(Ordering::Relaxed) {
        let fresh = load();
        if !LOAD_FAILED.load(Ordering::Relaxed) {
            s = fresh;
        }
    }
    f(&mut s);
    if LOAD_FAILED.load(Ordering::Relaxed) {
        crate::util::log("settings.txt weiterhin nicht lesbar – Änderung nur für diese Sitzung");
    } else {
        save(&s);
    }
    if let Ok(mut g) = CURRENT.lock() {
        *g = Some(s);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn store_apps_defaults_on_and_round_trips() {
        assert!(parse("").0.store_apps);
        let (s, extra) = parse("store_apps=0\n");
        assert!(!s.store_apps && extra.is_empty());
        assert!(!parse(&serialize(&s, &[])).0.store_apps);
    }

    #[test]
    fn context_switches_are_kept() {
        let (s, extra) = parse("context_media=0\ncontext_drag=0\n");
        assert!(extra.is_empty() && s.context_bar && !s.context_media);
        let (s, _) = parse(&serialize(&s, &extra));
        assert!(s.context_bar && s.context_dev && s.context_calls && s.context_workflows && !s.context_media && !s.context_drag);
    }

    #[test]
    fn activity_is_off_until_switched_on() {
        let (s, _) = parse("mono_tray=1\n");
        assert!(!s.activity && !s.activity_paused && s.activity_titles && s.activity_days == 14);
        let (s, extra) = parse("activity=1\nactivity_paused=1\nactivity_titles=0\nactivity_days=30\n");
        assert!(extra.is_empty());
        let (s, _) = parse(&serialize(&s, &extra));
        assert!(s.activity && s.activity_paused && !s.activity_titles && s.activity_days == 30);
        assert_eq!(parse("activity_days=0\n").0.activity_days, 14);
    }

    #[test]
    fn command_center_defaults_on_and_round_trips() {
        // Files from before the Command Center have neither key.
        let (s, _) = parse("mono_tray=1\n");
        assert!(s.command_center && s.command_history);
        let (s, extra) = parse("command_center=0\ncommand_history=0\n");
        assert!(!s.command_center && !s.command_history && extra.is_empty());
        let (s, _) = parse(&serialize(&s, &[]));
        assert!(!s.command_center && !s.command_history);
    }

    #[test]
    fn snip_folder_round_trips_and_defaults_empty() {
        let (s, _) = parse("snip_folder= D:\\Snips \n");
        assert_eq!(s.snip_folder, "D:\\Snips");
        let (s2, _) = parse(&serialize(&s, &[]));
        assert_eq!(s2.snip_folder, "D:\\Snips");
        assert!(parse("").0.snip_folder.is_empty());
        assert_eq!(parse("").0.snip_editor, SnipEditor::Paint);
        assert_eq!(parse("snip_editor=snipping_tool").0.snip_editor, SnipEditor::Paint);
        for e in SnipEditor::ALL {
            let mut s = parse("").0;
            s.snip_editor = e;
            assert_eq!(parse(&serialize(&s, &[])).0.snip_editor, e);
        }
        assert_eq!(parse("snip_editor=bogus").0.snip_editor, SnipEditor::Paint);
    }

    use super::*;

    #[test]
    fn transparency_is_clamped() {
        assert_eq!(parse("bar_transparency=30\n").0.bar_transparency, 30);
        assert_eq!(parse("bar_transparency=95\n").0.bar_transparency, MAX_TRANSPARENCY);
        assert_eq!(parse("bar_transparency=abc\n").0.bar_transparency, 0);
        let (s, extra) = parse(&serialize(&parse("bar_transparency=40\n").0, &[]));
        assert_eq!(s.bar_transparency, 40);
        assert!(extra.is_empty());
    }

    #[test]
    fn round_trip_keeps_unknown_keys() {
        let text = "glow=neon\nmono_tray=1\nfuture_option=42\n# Kommentar\nclock_seconds=0\nanother = a=b\npresentation=1\n";
        let (s, extra) = parse(text);
        assert!(s.mono_tray && s.presentation && !s.clock_seconds);
        assert_eq!(extra, vec!["future_option=42".to_string(), "another = a=b".to_string()]);
        let out = serialize(&s, &extra);
        assert!(out.contains("future_option=42\n"));
        assert!(out.contains("another = a=b\n"));
        // Schlüssel entfernter Funktionen (Leuchtrand) entfallen beim Speichern.
        assert!(!out.contains("glow="));
        let (s2, extra2) = parse(&out);
        assert_eq!(extra2, extra);
        assert_eq!(serialize(&s2, &extra2), out);
    }

    #[test]
    fn legacy_key_is_not_kept() {
        let (s, extra) = parse("windows_logo=1\n");
        assert!(s.start_logo == StartLogo::Windows);
        assert!(extra.is_empty());
        assert!(!serialize(&s, &extra).contains("windows_logo"));
    }

    #[test]
    fn layout_and_window_options_round_trip() {
        let (s, extra) = parse("bar_edge=left\nfont_scale=125\nfullscreen_all=1\nwindow_corners=square\nwindow_border=none\ntitle_bar=dark\n");
        assert!(extra.is_empty());
        assert_eq!((s.bar_edge, s.font_scale, s.fullscreen_all), (BarEdge::Left, 125, true));
        assert_eq!((s.window_corners, s.window_border, s.title_bar), (WindowCorners::Square, FrameColor::None, FrameColor::Dark));
        let (s2, _) = parse(&serialize(&s, &extra));
        assert_eq!((s2.bar_edge, s2.font_scale, s2.fullscreen_all, s2.window_corners, s2.window_border, s2.title_bar), (s.bar_edge, s.font_scale, s.fullscreen_all, s.window_corners, s.window_border, s.title_bar));
        // Unpassende Werte: nächste Stufe bzw. Standard ("dark" gibt es nur für
        // die Titelleiste, "none" nur für den Rahmen).
        let (d, _) = parse("font_scale=300\nwindow_border=dark\ntitle_bar=none\nbar_edge=middle\n");
        assert_eq!((d.font_scale, d.window_border, d.title_bar, d.bar_edge), (150, FrameColor::Default, FrameColor::Default, BarEdge::Auto));
        assert_eq!(parse("font_scale=104%\n").0.font_scale, 100);
        assert_eq!(parse("").0.font_scale, 100);
    }

    #[test]
    fn color_theme_follows_windows_unless_chosen() {
        assert_eq!(parse("").0.color_theme, ColorTheme::Windows);
        assert_eq!(parse("color_theme=pink\n").0.color_theme, ColorTheme::Windows);
        for c in ColorTheme::ALL {
            let (s, extra) = parse(&format!("color_theme={}\n", c.key()));
            assert!(s.color_theme == c && extra.is_empty());
            assert_eq!(parse(&serialize(&s, &[])).0.color_theme, c);
        }
    }

    #[test]
    fn duplicate_unknown_key_kept_once() {
        let (_, extra) = parse("x=1\nx=2\n");
        assert_eq!(extra, vec!["x=1".to_string()]);
    }

    #[test]
    fn size_font_and_clock_round_trip() {
        let (s, extra) = parse("bar_size=xlarge\nclock_display=weekday\nclock_format=HH:mm|ddd dd.MM.\nbar_font=bahnschrift\nclock_bold=1\n");
        assert!(extra.is_empty());
        assert_eq!(s.bar_size, BarSize::XLarge);
        assert_eq!(s.clock_display, ClockDisplay::WeekdayDate);
        assert_eq!(s.clock_format, "HH:mm|ddd dd.MM.");
        assert_eq!(s.bar_font, BarFont::Bahnschrift);
        assert!(s.clock_bold);
        let (s2, _) = parse(&serialize(&s, &extra));
        assert_eq!((s2.bar_size, s2.clock_display, s2.clock_format.as_str(), s2.bar_font, s2.clock_bold), (s.bar_size, s.clock_display, s.clock_format.as_str(), s.bar_font, s.clock_bold));
        // Standard und Unbekanntes: Auto, Datum und Uhrzeit, Regionalformat.
        let (d, _) = parse("bar_size=riesig\nclock_display=?\n");
        assert_eq!((d.bar_size, d.clock_display, d.bar_font), (BarSize::Auto, ClockDisplay::DateTime, BarFont::SegoeVariable));
        assert!(d.clock_format.is_empty() && !d.clock_bold);
    }

    #[test]
    fn background_settings_round_trip() {
        let d = parse("").0;
        assert!(d.bg_enabled && d.bg_random && !d.bg_animate && d.bg_category.is_none() && d.bg_palette.is_none());
        let (s, extra) = parse("bg_enabled=0\nbg_random=0\nbg_category=organic\nbg_palette=aurora\nbg_complexity=high\nbg_animate=1\nbg_low_memory=1\nbg_reduced_motion=1\n");
        assert!(extra.is_empty());
        assert!(!s.bg_enabled && !s.bg_random && s.bg_animate && s.bg_low_memory && s.bg_reduced_motion);
        assert_eq!(s.bg_category, Some(crate::genbg::patterns::Category::Organic));
        assert_eq!(s.bg_palette, Some(crate::genbg::palette::PaletteId::Aurora));
        assert_eq!(s.bg_complexity, crate::genbg::generator::Complexity::High);
        let (s2, _) = parse(&serialize(&s, &[]));
        assert_eq!((s2.bg_category, s2.bg_palette, s2.bg_complexity, s2.bg_animate), (s.bg_category, s.bg_palette, s.bg_complexity, s.bg_animate));
        // "all" / "random" = keine feste Wahl.
        let (a, _) = parse("bg_category=all\nbg_palette=random\n");
        assert!(a.bg_category.is_none() && a.bg_palette.is_none());
    }

    #[test]
    fn auto_size_follows_windows() {
        assert_eq!(BarSize::Auto.resolve(true), BarSize::Small);
        assert_eq!(BarSize::Auto.resolve(false), BarSize::Normal);
        // Eigene Wahl übersteuert Windows.
        assert_eq!(BarSize::Large.resolve(true), BarSize::Large);
        assert_eq!(BarSize::Normal.resolve(true), BarSize::Normal);
        assert_eq!(BarSize::Small.resolve(false), BarSize::Small);
    }
}
