//! Farbpaletten. Jede Palette: zwei Grundtöne (Verlauf), drei Leuchtfarben
//! (weiche Lichtflecken), vier Zeichenfarben. Gemischt wird beim Erzeugen der
//! Szene gegen den Grund an der jeweiligen Stelle – GDI zeichnet dann deckend,
//! ohne Alphakanal und ohne Zwischenbild.

use super::seed::Rng;

/// Farbe in sRGB, Kanäle 0..1.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rgb(pub f32, pub f32, pub f32);

impl Rgb {
    pub const fn hex(v: u32) -> Rgb {
        Rgb(((v >> 16) & 0xff) as f32 / 255.0, ((v >> 8) & 0xff) as f32 / 255.0, (v & 0xff) as f32 / 255.0)
    }
    pub fn mix(self, o: Rgb, t: f32) -> Rgb {
        let t = t.clamp(0.0, 1.0);
        Rgb(self.0 + (o.0 - self.0) * t, self.1 + (o.1 - self.1) * t, self.2 + (o.2 - self.2) * t)
    }
    pub fn scale(self, k: f32) -> Rgb {
        Rgb(self.0 * k, self.1 * k, self.2 * k)
    }
    /// Relative Helligkeit (grob).
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn luma(self) -> f32 {
        0.2126 * self.0 + 0.7152 * self.1 + 0.0722 * self.2
    }
    /// Windows-COLORREF (0x00BBGGRR).
    pub fn colorref(self) -> u32 {
        let c = |v: f32| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u32;
        c(self.0) | (c(self.1) << 8) | (c(self.2) << 16)
    }
}

/// HSL → RGB (h in Umdrehungen 0..1).
pub fn hsl(h: f32, s: f32, l: f32) -> Rgb {
    let h = h.rem_euclid(1.0) * 6.0;
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - (h % 2.0 - 1.0).abs());
    let (r, g, b) = match h as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let m = l - c / 2.0;
    Rgb(r + m, g + m, b + m)
}

#[derive(Clone, Copy, Debug)]
pub struct Palette {
    pub bg: [Rgb; 2],
    pub glow: [Rgb; 3],
    pub ink: [Rgb; 4],
    /// Heller Grund: dunkle Schrift für den Willkommenstext.
    pub light: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PaletteId {
    Dark,
    Midnight,
    Graphite,
    Warm,
    Mono,
    Pastel,
    Purple,
    Emerald,
    Aurora,
    /// Aus dem Seed erzeugte Farbharmonie.
    Artistic,
}

impl PaletteId {
    pub const ALL: [PaletteId; 10] = [
        PaletteId::Dark,
        PaletteId::Midnight,
        PaletteId::Graphite,
        PaletteId::Warm,
        PaletteId::Mono,
        PaletteId::Pastel,
        PaletteId::Purple,
        PaletteId::Emerald,
        PaletteId::Aurora,
        PaletteId::Artistic,
    ];
    pub fn key(self) -> &'static str {
        match self {
            PaletteId::Dark => "dark",
            PaletteId::Midnight => "midnight",
            PaletteId::Graphite => "graphite",
            PaletteId::Warm => "warm",
            PaletteId::Mono => "mono",
            PaletteId::Pastel => "pastel",
            PaletteId::Purple => "purple",
            PaletteId::Emerald => "emerald",
            PaletteId::Aurora => "aurora",
            PaletteId::Artistic => "artistic",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.key() == s)
    }
}

const fn pal(bg: [u32; 2], glow: [u32; 3], ink: [u32; 4], light: bool) -> Palette {
    Palette {
        bg: [Rgb::hex(bg[0]), Rgb::hex(bg[1])],
        glow: [Rgb::hex(glow[0]), Rgb::hex(glow[1]), Rgb::hex(glow[2])],
        ink: [Rgb::hex(ink[0]), Rgb::hex(ink[1]), Rgb::hex(ink[2]), Rgb::hex(ink[3])],
        light,
    }
}

/// Palette für eine Wahl; `Artistic` zieht Farbton und Harmonie aus `rng`.
pub fn build(id: PaletteId, rng: &mut Rng) -> Palette {
    match id {
        PaletteId::Dark => pal([0x0b0a0d, 0x17141a], [0x2a2130, 0x35291f, 0x1d1a25], [0xc9a96e, 0xe8e2d6, 0x8c7a99, 0xb08d57], false),
        PaletteId::Midnight => pal([0x040815, 0x0b1631], [0x1a3772, 0x0f2657, 0x281d5a], [0x7fb3ff, 0xcfe3ff, 0x4f7fd9, 0x9ad0ff], false),
        PaletteId::Graphite => pal([0x0f1011, 0x1c1f22], [0x2c3035, 0x232629, 0x34383d], [0x9aa0a6, 0xd5d8dc, 0x6b7177, 0xb8bcc0], false),
        PaletteId::Warm => pal([0xf1eae1, 0xe4d9cb], [0xf6d8bb, 0xefe5d9, 0xe7cbb2], [0xb5653d, 0x6f4e37, 0xc98b5e, 0x3d3229], true),
        PaletteId::Mono => pal([0x090909, 0x151515], [0x262626, 0x1d1d1d, 0x2f2f2f], [0xffffff, 0xbdbdbd, 0x8a8a8a, 0xe0e0e0], false),
        PaletteId::Pastel => pal([0xeceff8, 0xf5edf2], [0xcadcff, 0xffd6e2, 0xd2f3e6], [0x7d8fd6, 0xd68fb0, 0x6fb8a0, 0x9a8fc9], true),
        PaletteId::Purple => pal([0x0b0516, 0x1b0a31], [0x471a75, 0x2c1255, 0x641d66], [0xc08cff, 0xf0d9ff, 0xff7ad9, 0x8a5cf6], false),
        PaletteId::Emerald => pal([0x03100c, 0x07221a], [0x0f4b38, 0x0a382a, 0x195a43], [0x4fe0a8, 0xc9f5e3, 0x2fb38a, 0x9fe8c8], false),
        PaletteId::Aurora => pal([0x030711, 0x07101d], [0x0e6656, 0x382878, 0x0c4c6a], [0x5cf2c2, 0x9b8cff, 0x6fd3ff, 0xe0fff4], false),
        PaletteId::Artistic => artistic(rng),
    }
}

/// Zufällige, aber stimmige Palette: ein Grundton und eine Harmonie
/// (analog, komplementär, Dreiklang, geteilt-komplementär).
fn artistic(rng: &mut Rng) -> Palette {
    let h = rng.f();
    let offs: [f32; 3] = *rng.pick(&[[0.06, -0.06, 0.12], [0.5, 0.04, 0.46], [0.333, 0.667, 0.0], [0.42, 0.58, 0.08]]);
    let light = rng.chance(0.15);
    let s = rng.range(0.25, 0.55);
    let (bg0, bg1) = if light { (hsl(h, s * 0.5, 0.93), hsl(h + offs[0] * 0.3, s * 0.5, 0.88)) } else { (hsl(h, s * 0.6, 0.045), hsl(h + offs[0] * 0.3, s * 0.6, 0.095)) };
    let gl = if light { 0.82 } else { 0.2 };
    let il = if light { 0.42 } else { 0.68 };
    Palette {
        bg: [bg0, bg1],
        glow: [hsl(h, s + 0.2, gl), hsl(h + offs[0], s + 0.15, gl * 0.85), hsl(h + offs[1], s + 0.1, gl)],
        ink: [hsl(h + offs[0], 0.7, il), hsl(h, 0.35, if light { 0.25 } else { 0.88 }), hsl(h + offs[1], 0.65, il), hsl(h + offs[2], 0.6, il + 0.05)],
        light,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_round_trip() {
        for p in PaletteId::ALL {
            assert_eq!(PaletteId::parse(p.key()), Some(p));
        }
        assert_eq!(PaletteId::parse("neon"), None);
    }

    #[test]
    fn light_flag_matches_brightness() {
        let mut r = Rng::new(1);
        for p in PaletteId::ALL {
            for _ in 0..20 {
                let pal = build(p, &mut r);
                let l = pal.bg[0].luma();
                assert_eq!(pal.light, l > 0.5, "{p:?} {l}");
            }
        }
    }

    #[test]
    fn colorref_order() {
        assert_eq!(Rgb::hex(0x102030).colorref(), 0x302010);
        assert_eq!(hsl(0.0, 1.0, 0.5).colorref(), 0x0000ff);
    }
}
