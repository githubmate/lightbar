//! Colors of the bar and its popups: either the ones Windows uses for its own
//! taskbar (Settings → Personalization → Colors: light or dark mode, accent
//! color, accent color on Start and taskbar, contrast themes) or one of
//! Lightbar's own looks, which ignore Windows.
//!
//! `pal()` is the current palette. It is worked out once and again when
//! Windows reports a change (WM_SETTINGCHANGE, event-driven, no polling) or
//! the choice in the menu changes.

use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use std::sync::{Mutex, OnceLock};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows_sys::Win32::System::Registry::*;
use windows_sys::Win32::UI::Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::settings::ColorTheme;
use crate::util::{mix, rgb, w16};

pub const BLACK: COLORREF = rgb(0, 0, 0);
pub const WHITE: COLORREF = rgb(255, 255, 255);
/// Close buttons under the pointer (white cross on it), as in Windows.
pub const CLOSE_RED: COLORREF = rgb(196, 43, 28);

/// Lightbar's own blue (Windows' default accent), for dark and light grounds.
const OWN_ACCENT: COLORREF = rgb(118, 185, 237);
const OWN_ACCENT_LIGHT: COLORREF = rgb(0, 90, 158);
const DEFAULT_ACCENT_BASE: COLORREF = rgb(0, 120, 212);

/// Shades in Windows' `AccentPalette`: index 3 is the chosen color, lower
/// ones are lighter, higher ones darker.
const SHADE_LIGHT: usize = 1;
const SHADE_BASE: usize = 3;
const SHADE_DARK: usize = 4;

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Palette {
    /// Dark text on a light ground.
    pub light: bool,
    pub bg: COLORREF,
    pub panel: COLORREF,
    pub field: COLORREF,
    pub border: COLORREF,
    pub hover: COLORREF,
    pub active: COLORREF,
    pub dim: COLORREF,
    pub text: COLORREF,
    pub subtext: COLORREF,
    /// Accent color, readable on `bg`.
    pub accent: COLORREF,
    /// Text and symbols on an accent colored area.
    pub on_accent: COLORREF,
}

impl Palette {
    /// The gray `v` of the dark look, carried over: as far from the ground
    /// towards the text color as `v` is in the dark look.
    pub fn gray(&self, v: u8) -> COLORREF {
        let (v, bg) = (v as f32, 32.0);
        if v < bg {
            // Darker than the ground; a light ground needs much less of it.
            mix(self.bg, BLACK, (bg - v) / bg * if self.light { 0.25 } else { 1.0 })
        } else {
            mix(self.bg, self.text, (v - bg) / (255.0 - bg))
        }
    }
    /// Accent area under the pointer.
    pub fn accent_hover(&self) -> COLORREF {
        mix(self.accent, self.on_accent, 0.15)
    }
    /// Warnings as text.
    pub fn warn(&self) -> COLORREF {
        if self.light { rgb(157, 93, 0) } else { rgb(255, 185, 0) }
    }
    /// Errors as text.
    pub fn error(&self) -> COLORREF {
        if self.light { CLOSE_RED } else { rgb(255, 153, 164) }
    }
    /// Button of an app that wants attention (`pulse` 0..1).
    pub fn attention(&self, pulse: f32) -> COLORREF {
        if self.light { mix(rgb(255, 224, 178), rgb(250, 178, 92), pulse) } else { mix(rgb(92, 58, 18), rgb(160, 96, 20), pulse) }
    }
}

/// What Windows says about its colors.
#[derive(Clone, Copy, Default, PartialEq, Debug)]
struct WindowsColors {
    light: bool,
    /// "Show accent color on Start and taskbar".
    tinted: bool,
    shades: Option<[COLORREF; 8]>,
    contrast: Option<Contrast>,
}

/// System colors of an active contrast theme.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Contrast {
    window: COLORREF,
    text: COLORREF,
    highlight: COLORREF,
    highlight_text: COLORREF,
    gray: COLORREF,
}

const DARK: Palette = Palette {
    light: false,
    bg: rgb(32, 32, 32),
    panel: rgb(36, 36, 36),
    field: rgb(28, 28, 28),
    border: rgb(50, 50, 50),
    hover: rgb(48, 48, 48),
    active: rgb(56, 56, 56),
    dim: rgb(140, 140, 140),
    text: WHITE,
    subtext: rgb(190, 190, 190),
    accent: OWN_ACCENT,
    on_accent: BLACK,
};

const LIGHT: Palette = Palette {
    light: true,
    bg: rgb(243, 243, 243),
    panel: rgb(236, 236, 236),
    field: WHITE,
    border: rgb(212, 212, 212),
    hover: rgb(229, 229, 229),
    active: rgb(218, 218, 218),
    dim: rgb(104, 104, 104),
    text: rgb(26, 26, 26),
    subtext: rgb(80, 80, 80),
    accent: OWN_ACCENT_LIGHT,
    on_accent: WHITE,
};

fn luminance(c: COLORREF) -> f32 {
    let ch = |s: u32| {
        let v = ((c >> s) & 0xff) as f32 / 255.0;
        if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
    };
    0.2126 * ch(0) + 0.7152 * ch(8) + 0.0722 * ch(16)
}

/// Contrast ratio after WCAG (1..21).
fn contrast(a: COLORREF, b: COLORREF) -> f32 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// `c`, moved towards `to` until it stands out from `ground` by `ratio`.
fn readable(c: COLORREF, ground: COLORREF, to: COLORREF, ratio: f32) -> COLORREF {
    (0..=10).map(|i| mix(c, to, i as f32 / 10.0)).find(|&m| contrast(m, ground) >= ratio).unwrap_or(to)
}

fn with_accent(p: Palette, accent: COLORREF) -> Palette {
    let accent = readable(accent, p.bg, p.text, 3.0);
    let on_accent = if contrast(BLACK, accent) >= contrast(WHITE, accent) { BLACK } else { WHITE };
    Palette { accent, on_accent, ..p }
}

/// Palette for a choice and Windows' colors (pure, testable).
fn resolve(theme: ColorTheme, win: &WindowsColors) -> Palette {
    match theme {
        ColorTheme::Dark => return DARK,
        ColorTheme::Light => return LIGHT,
        ColorTheme::Windows => {}
    }
    if let Some(c) = win.contrast {
        // The user's contrast colors, unmixed wherever something is read.
        return Palette {
            light: luminance(c.window) > luminance(c.text),
            bg: c.window,
            panel: c.window,
            field: c.window,
            border: c.text,
            hover: mix(c.window, c.text, 0.2),
            active: mix(c.window, c.text, 0.3),
            dim: c.gray,
            text: c.text,
            subtext: c.text,
            accent: c.highlight,
            on_accent: c.highlight_text,
        };
    }
    let shade = |i: usize| win.shades.map(|s| s[i]);
    if win.light {
        // Windows offers the accent colored taskbar in dark mode only.
        return with_accent(LIGHT, shade(SHADE_DARK).unwrap_or(OWN_ACCENT_LIGHT));
    }
    let accent = shade(SHADE_LIGHT).unwrap_or(OWN_ACCENT);
    match shade(SHADE_DARK).filter(|_| win.tinted) {
        Some(ground) => {
            let bg = readable(ground, WHITE, BLACK, 4.5);
            let up = |t: f32| mix(bg, WHITE, t);
            let p = Palette {
                light: false,
                bg,
                panel: mix(bg, BLACK, 0.1),
                field: mix(bg, BLACK, 0.25),
                border: up(0.14),
                hover: up(0.1),
                active: up(0.18),
                dim: readable(up(0.6), bg, WHITE, 3.0),
                text: WHITE,
                subtext: readable(up(0.78), bg, WHITE, 4.0),
                accent,
                on_accent: BLACK,
            };
            with_accent(p, accent)
        }
        None => with_accent(DARK, accent),
    }
}

// ------------------------------------------------------------ Windows

unsafe fn personalize(value: &str) -> bool {
    let (mut v, mut size) = (0u32, 4u32);
    let key = w16(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize");
    let ok = RegGetValueW(HKEY_CURRENT_USER, key.as_ptr(), w16(value).as_ptr(), RRF_RT_REG_DWORD, null_mut(), &mut v as *mut u32 as _, &mut size);
    ok == 0 && v != 0
}

/// `AccentPalette`: eight RGBA shades of the accent color.
unsafe fn accent_shades() -> Option<[COLORREF; 8]> {
    let mut buf = [0u8; 32];
    let mut size = buf.len() as u32;
    let key = w16(r"Software\Microsoft\Windows\CurrentVersion\Explorer\Accent");
    let ok = RegGetValueW(HKEY_CURRENT_USER, key.as_ptr(), w16("AccentPalette").as_ptr(), RRF_RT_REG_BINARY, null_mut(), buf.as_mut_ptr() as _, &mut size);
    (ok == 0 && size as usize == buf.len()).then(|| std::array::from_fn(|i| rgb(buf[i * 4], buf[i * 4 + 1], buf[i * 4 + 2])))
}

unsafe fn contrast_colors() -> Option<Contrast> {
    let mut hc: HIGHCONTRASTW = zeroed();
    hc.cbSize = size_of::<HIGHCONTRASTW>() as u32;
    if SystemParametersInfoW(SPI_GETHIGHCONTRAST, hc.cbSize, &mut hc as *mut HIGHCONTRASTW as _, 0) == 0 || hc.dwFlags & HCF_HIGHCONTRASTON == 0 {
        return None;
    }
    Some(Contrast {
        window: GetSysColor(COLOR_WINDOW),
        text: GetSysColor(COLOR_WINDOWTEXT),
        highlight: GetSysColor(COLOR_HIGHLIGHT),
        highlight_text: GetSysColor(COLOR_HIGHLIGHTTEXT),
        gray: GetSysColor(COLOR_GRAYTEXT),
    })
}

unsafe fn windows_colors() -> WindowsColors {
    WindowsColors { light: personalize("SystemUsesLightTheme"), tinted: personalize("ColorPrevalence"), shades: accent_shades(), contrast: contrast_colors() }
}

// ------------------------------------------------------------ Current state

#[derive(Clone, Copy, PartialEq)]
struct Current {
    pal: Palette,
    /// Windows' accent for the frames of app windows, whatever Lightbar's own
    /// look is: (chosen color, its lighter shade).
    frames: (COLORREF, COLORREF),
}

static CURRENT: Mutex<Option<Current>> = Mutex::new(None);

fn read() -> Current {
    let win = unsafe { windows_colors() };
    let shade = |i: usize, fallback| win.shades.map_or(fallback, |s| s[i]);
    Current { pal: resolve(crate::settings::get().color_theme, &win), frames: (shade(SHADE_BASE, DEFAULT_ACCENT_BASE), shade(SHADE_LIGHT, OWN_ACCENT)) }
}

fn current() -> Current {
    if let Some(c) = CURRENT.lock().ok().and_then(|c| *c) {
        return c;
    }
    let c = read();
    if let Ok(mut g) = CURRENT.lock() {
        *g = Some(c);
    }
    c
}

/// Colors to draw with.
pub fn pal() -> Palette {
    current().pal
}

/// Accent color of the current palette.
pub fn accent() -> COLORREF {
    pal().accent
}

/// Windows' accent for app window frames: the chosen color for thin lines
/// (the light shade looks almost white at one pixel), the light shade for
/// title bars.
pub fn frame_accents() -> (COLORREF, COLORREF) {
    current().frames
}

/// Windows' colors or the choice may have changed: read again. If so, adapt
/// menus, popups and tray icons (main thread); the caller redraws the bars.
pub unsafe fn refresh() {
    let new = read();
    let old = match CURRENT.lock() {
        Ok(mut g) => g.replace(new),
        Err(_) => return,
    };
    if old.is_some_and(|o| o.pal == new.pal) {
        return;
    }
    menu_mode();
    for h in popups() {
        set_border(h);
        InvalidateRect(h, null(), 0);
    }
    crate::sysicons::recolor();
}

// ------------------------------------------------------------ Popups and menus

/// Popups with a border in the palette's color (`popup_frame`).
static POPUPS: Mutex<Vec<isize>> = Mutex::new(Vec::new());

/// Popups that still exist.
unsafe fn popups() -> Vec<HWND> {
    let Ok(mut v) = POPUPS.lock() else { return Vec::new() };
    v.retain(|&h| IsWindow(h as HWND) != 0);
    v.iter().map(|&h| h as HWND).collect()
}

unsafe fn set_border(h: HWND) {
    const DWMWA_BORDER_COLOR: u32 = 34;
    let border = pal().border;
    DwmSetWindowAttribute(h, DWMWA_BORDER_COLOR, &border as *const _ as _, 4);
}

/// Rounded corners and a subtle border, as on Windows 11 flyouts. The border
/// follows later color changes.
pub unsafe fn popup_frame(h: HWND) {
    const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
    let round: u32 = 2;
    DwmSetWindowAttribute(h, DWMWA_WINDOW_CORNER_PREFERENCE, &round as *const _ as _, 4);
    set_border(h);
    // `popups` drops windows that are gone, so the list stays short.
    popups();
    if let Ok(mut v) = POPUPS.lock() {
        if !v.contains(&(h as isize)) {
            v.push(h as isize);
        }
    }
}

/// Context menus dark or light like the palette. uxtheme.dll exports the
/// functions by ordinal only (SetPreferredAppMode = 135, FlushMenuThemes =
/// 136); Explorer, Notepad++ and others use them too. Without them menus stay
/// light.
pub unsafe fn menu_mode() {
    const FORCE_DARK: i32 = 2;
    const FORCE_LIGHT: i32 = 3;
    // Loaded once and kept: the mode lives in the library.
    static UXTHEME: OnceLock<isize> = OnceLock::new();
    let lib = *UXTHEME.get_or_init(|| LoadLibraryW(w16("uxtheme.dll").as_ptr()) as isize) as HMODULE;
    if lib.is_null() {
        return;
    }
    if let Some(f) = GetProcAddress(lib, 135usize as *const u8) {
        let set_mode: unsafe extern "system" fn(i32) -> i32 = std::mem::transmute(f);
        set_mode(if pal().light { FORCE_LIGHT } else { FORCE_DARK });
    }
    if let Some(f) = GetProcAddress(lib, 136usize as *const u8) {
        let flush: unsafe extern "system" fn() = std::mem::transmute(f);
        flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Windows' default blue, as in the registry.
    const BLUE: [COLORREF; 8] = [rgb(166, 216, 255), rgb(118, 185, 237), rgb(66, 156, 227), rgb(0, 120, 215), rgb(0, 90, 158), rgb(0, 66, 117), rgb(0, 38, 66), rgb(247, 99, 12)];
    /// A yellow accent: even its dark shades are bright.
    const YELLOW: [COLORREF; 8] = [rgb(255, 245, 160), rgb(255, 235, 110), rgb(255, 220, 60), rgb(255, 200, 0), rgb(230, 180, 0), rgb(190, 145, 0), rgb(120, 90, 0), rgb(247, 99, 12)];

    fn win(light: bool, tinted: bool, shades: [COLORREF; 8]) -> WindowsColors {
        WindowsColors { light, tinted, shades: Some(shades), contrast: None }
    }

    #[test]
    fn dark_windows_keeps_the_dark_look_with_the_windows_accent() {
        let p = resolve(ColorTheme::Windows, &win(false, false, YELLOW));
        assert_eq!(p, Palette { accent: YELLOW[1], ..DARK });
        // Nothing readable in the registry: Lightbar's own dark look.
        assert_eq!(resolve(ColorTheme::Windows, &WindowsColors::default()), DARK);
    }

    #[test]
    fn light_windows_gives_dark_text_on_a_light_ground() {
        let p = resolve(ColorTheme::Windows, &win(true, false, BLUE));
        assert!(p.light);
        assert_eq!((p.bg, p.text, p.accent, p.on_accent), (LIGHT.bg, LIGHT.text, BLUE[4], WHITE));
        // The accent colored taskbar exists in dark mode only.
        assert_eq!(resolve(ColorTheme::Windows, &win(true, true, BLUE)), p);
    }

    #[test]
    fn accent_on_taskbar_colors_the_ground() {
        let p = resolve(ColorTheme::Windows, &win(false, true, BLUE));
        assert_eq!((p.bg, p.text, p.light), (BLUE[4], WHITE, false));
    }

    #[test]
    fn own_looks_ignore_windows() {
        for w in [win(true, false, YELLOW), win(false, true, BLUE)] {
            assert_eq!(resolve(ColorTheme::Dark, &w), DARK);
            assert_eq!(resolve(ColorTheme::Light, &w), LIGHT);
        }
    }

    #[test]
    fn everything_stays_readable() {
        for shades in [BLUE, YELLOW, [BLACK; 8], [WHITE; 8]] {
            for (light, tinted) in [(false, false), (false, true), (true, false)] {
                let p = resolve(ColorTheme::Windows, &win(light, tinted, shades));
                let ctx = format!("light {light}, tinted {tinted}: {p:x?}");
                assert!(contrast(p.text, p.bg) >= 4.4, "{ctx}");
                assert!(contrast(p.subtext, p.bg) >= 3.9, "{ctx}");
                assert!(contrast(p.dim, p.bg) >= 2.9, "{ctx}");
                assert!(contrast(p.accent, p.bg) >= 2.9, "{ctx}");
                assert!(contrast(p.on_accent, p.accent) >= 4.4, "{ctx}");
            }
        }
    }

    #[test]
    fn contrast_themes_use_the_system_colors() {
        let c = Contrast { window: BLACK, text: WHITE, highlight: rgb(26, 235, 255), highlight_text: BLACK, gray: rgb(63, 242, 63) };
        let w = WindowsColors { contrast: Some(c), ..win(true, false, BLUE) };
        let p = resolve(ColorTheme::Windows, &w);
        assert!(!p.light);
        assert_eq!((p.bg, p.text, p.accent, p.on_accent, p.dim), (BLACK, WHITE, c.highlight, BLACK, c.gray));
        assert_eq!(resolve(ColorTheme::Dark, &w), DARK);
    }

    #[test]
    fn grays_match_the_dark_look_and_turn_around_in_the_light_one() {
        for v in [24u8, 32, 40, 64, 72, 255] {
            assert_eq!(DARK.gray(v), rgb(v, v, v));
        }
        assert!(luminance(LIGHT.gray(64)) < luminance(LIGHT.bg));
        assert!(luminance(LIGHT.gray(24)) > 0.7);
    }
}
