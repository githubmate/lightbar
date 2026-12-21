//! Hintergrund-Generator: wählt aus Seed, Kategorie und Verlauf ein Muster
//! und eine Palette (`Spec`) und setzt daraus für eine Bildschirmgröße die
//! Szene zusammen. Plattformunabhängig (testbar ohne Windows).

use std::f32::consts::TAU;

use super::palette::{self, PaletteId};
use super::patterns::{self, Category, Ctx};
use super::scene::{Field, Glow, Scene};
use super::seed::{Noise, Rng};

/// Alles, was ein Bild festlegt – 24 Byte, das Einzige, was gespeichert wird.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spec {
    pub seed: u64,
    /// Index in `patterns::ALL`.
    pub pattern: usize,
    pub palette: PaletteId,
}

impl Spec {
    /// Textform für background.txt: `muster seed palette`.
    pub fn encode(&self) -> String {
        format!("{} {:016x} {}", patterns::ALL[self.pattern].key, self.seed, self.palette.key())
    }
    pub fn decode(s: &str) -> Option<Spec> {
        let mut it = s.split_whitespace();
        let pattern = patterns::find(it.next()?)?;
        let seed = u64::from_str_radix(it.next()?, 16).ok()?;
        let palette = PaletteId::parse(it.next()?)?;
        Some(Spec { seed, pattern, palette })
    }
    pub fn key(&self) -> &'static str {
        patterns::ALL[self.pattern].key
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Complexity {
    Low,
    Medium,
    High,
}

impl Complexity {
    pub const ALL: [Complexity; 3] = [Complexity::Low, Complexity::Medium, Complexity::High];
    pub fn key(self) -> &'static str {
        match self {
            Complexity::Low => "low",
            Complexity::Medium => "medium",
            Complexity::High => "high",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|c| c.key() == s)
    }
    fn k(self) -> f32 {
        match self {
            Complexity::Low => 0.55,
            Complexity::Medium => 1.0,
            Complexity::High => 1.6,
        }
    }
    /// Höchstzahl der Punkte in der Display-Liste (je 8 Byte).
    pub fn budget(self) -> usize {
        match self {
            Complexity::Low => 12_000,
            Complexity::Medium => 40_000,
            Complexity::High => 90_000,
        }
    }
}

/// Nächstes Bild wählen. Muster aus den letzten Sitzungen (`recent`, Schlüssel)
/// werden übersprungen, solange die Kategorie noch andere hat; die Palette
/// wechselt gegenüber `last_palette`, wenn keine feste gewählt ist.
pub fn next(seed: u64, category: Option<Category>, palette: Option<PaletteId>, recent: &[String], last_palette: Option<PaletteId>) -> Spec {
    let mut r = Rng::new(seed);
    // "Alle": ohne religiöse Motive – die kommen nur, wenn ihre Kategorie gewählt ist.
    let pool: Vec<usize> = (0..patterns::ALL.len()).filter(|&i| category.map_or(!patterns::ALL[i].cat.spiritual(), |c| patterns::ALL[i].cat == c)).collect();
    let fresh: Vec<usize> = pool.iter().copied().filter(|&i| !recent.iter().any(|k| k == patterns::ALL[i].key)).collect();
    let from = if fresh.is_empty() { &pool } else { &fresh };
    let pattern = *r.pick(from);
    let palette = palette.unwrap_or_else(|| {
        let others: Vec<PaletteId> = PaletteId::ALL.into_iter().filter(|p| Some(*p) != last_palette).collect();
        *r.pick(&others)
    });
    Spec { seed: r.next_u64(), pattern, palette }
}

pub struct Params {
    pub w: i32,
    pub h: i32,
    pub complexity: Complexity,
    /// Animationsphase in Sekunden (0 = statisch).
    pub t: f32,
    /// Ruhezone in der Mitte (Willkommenstext).
    pub calm: bool,
    /// Bildschirmnummer: eigene Komposition je Bildschirm, gleiche Palette.
    pub monitor: u32,
}

/// Szene für einen Bildschirm zusammensetzen.
pub fn compose(spec: &Spec, p: &Params) -> Scene {
    let base = Rng::new(spec.seed);
    let pal = palette::build(spec.palette, &mut base.fork(1));
    let mut r = base.fork(100 + p.monitor as u64);
    let (w, h) = (p.w.max(1) as f32, p.h.max(1) as f32);
    let diag = (w * w + h * h).sqrt();
    let ang = r.range(0.0, TAU);
    let mut glows = [None; 4];
    // Lichtflecken auf Drittelpunkten (ausgewogene Komposition).
    let thirds = [0.2, 0.33, 0.5, 0.67, 0.8];
    let count = 2 + r.int(2) as usize;
    for (i, g) in glows.iter_mut().take(count).enumerate() {
        let drift = (p.t * 0.015 + i as f32 * 2.1).sin() * 0.04;
        *g = Some(Glow {
            x: w * (*r.pick(&thirds) + r.gauss() * 0.04 + drift),
            y: h * (*r.pick(&thirds) + r.gauss() * 0.04 - drift * 0.5),
            r: diag * r.range(0.22, 0.5),
            c: pal.glow[i % 3],
            k: if pal.light { r.range(0.45, 0.85) } else { r.range(0.3, 0.7) },
        });
    }
    let field = Field { a: pal.bg[0], b: pal.bg[1], dir: (ang.cos(), ang.sin()), glows, vignette: if pal.light { 0.22 } else { 0.5 }, w, h };
    let mut scene = Scene::new(p.w, p.h, field, p.complexity.budget());
    scene.calm = p.calm;
    scene.gain = if pal.light { 1.35 } else { 1.0 };
    let u = w.min(h) / 1080.0;
    let mut ctx = Ctx { n: Noise::new(r.next_u64()), r, s: &mut scene, p: pal, w, h, u, k: p.complexity.k(), t: p.t, lw: u.round().max(1.0) as u16 };
    (patterns::ALL[spec.pattern].draw)(&mut ctx);
    scene
}

/// Palette einer Spezifikation (für die Textfarbe des Willkommenstexts).
pub fn palette_of(spec: &Spec) -> palette::Palette {
    palette::build(spec.palette, &mut Rng::new(spec.seed).fork(1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spec_round_trip() {
        let s = Spec { seed: 0xdead_beef_0123_4567, pattern: 3, palette: PaletteId::Aurora };
        assert_eq!(Spec::decode(&s.encode()), Some(s));
        assert_eq!(Spec::decode("nope 12 dark"), None);
        assert_eq!(Spec::decode("flow zz dark"), None);
    }

    #[test]
    fn avoids_recent_patterns() {
        let recent: Vec<String> = patterns::ALL.iter().filter(|p| p.cat == Category::Minimal).skip(1).map(|p| p.key.to_string()).collect();
        for seed in 0..50 {
            let s = next(seed, Some(Category::Minimal), None, &recent, Some(PaletteId::Dark));
            assert_eq!(patterns::ALL[s.pattern].cat, Category::Minimal);
            assert!(!recent.iter().any(|k| k == s.key()));
            assert_ne!(s.palette, PaletteId::Dark);
        }
    }

    #[test]
    fn all_recent_falls_back_to_category() {
        let recent: Vec<String> = patterns::ALL.iter().map(|p| p.key.to_string()).collect();
        let s = next(9, Some(Category::Organic), Some(PaletteId::Emerald), &recent, None);
        assert_eq!(patterns::ALL[s.pattern].cat, Category::Organic);
        assert_eq!(s.palette, PaletteId::Emerald);
    }

    #[test]
    fn all_skips_spiritual_but_each_category_works() {
        for seed in 0..300 {
            let s = next(seed, None, None, &[], None);
            assert!(!patterns::ALL[s.pattern].cat.spiritual(), "{}", s.key());
        }
        for cat in Category::ALL {
            let s = next(7, Some(cat), None, &[], None);
            assert_eq!(patterns::ALL[s.pattern].cat, cat);
        }
    }

    /// Jedes Muster mit jeder Komplexität auf typischen Auflösungen: endet,
    /// bleibt im Speicherdeckel und ist deterministisch.
    #[test]
    fn every_pattern_composes_within_budget() {
        let sizes = [(1920, 1080), (3440, 1440), (1080, 1920), (800, 600)];
        for (i, _) in patterns::ALL.iter().enumerate() {
            for (n, &(w, h)) in sizes.iter().enumerate() {
                let c = Complexity::ALL[n % 3];
                let spec = Spec { seed: 1000 + i as u64 * 7 + n as u64, pattern: i, palette: PaletteId::ALL[(i + n) % 10] };
                let p = Params { w, h, complexity: c, t: 0.0, calm: n == 0, monitor: 0 };
                let a = compose(&spec, &p);
                assert!(a.pts.len() <= c.budget() + 4096, "{} {}", patterns::ALL[i].key, a.pts.len());
                assert!(!a.prims.is_empty() || patterns::ALL[i].key == "ambient", "{} leer", patterns::ALL[i].key);
                let b = compose(&spec, &p);
                assert_eq!(a.pts, b.pts, "{} nicht deterministisch", patterns::ALL[i].key);
            }
        }
    }
}
