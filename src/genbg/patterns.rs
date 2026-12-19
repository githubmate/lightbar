//! Musterbibliothek: jedes Muster ist eine Funktion, die aus Seed (über
//! `Ctx::r`), Rauschen und Palette Zeichenbefehle in die Szene schreibt.
//! Keine Bilder, keine Tabellen – nur Mathematik. Dieselben Eingaben ergeben
//! immer dieselbe Szene; `Ctx::t` verschiebt nur Rauschen und Phasen (für die
//! optionale, langsame Animation).
//!
//! Maßstab: `u` = kleinere Bildschirmkante / 1080, damit Abstände und
//! Strichstärken auf jeder Auflösung und jedem Seitenverhältnis gleich wirken.

use std::f32::consts::{PI, TAU};

use super::palette::{Palette, Rgb};
use super::scene::{Glow, Scene};
use super::seed::{Noise, Rng};

// Motivmuster der Kategorien ab "Katholisch" (gemeinsame Bausteine).
#[path = "motifs.rs"]
mod motifs;
use motifs::*;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Category {
    Geometry,
    Organic,
    Digital,
    Minimal,
    Experimental,
    // Ab hier: Motivkategorien (gemeinsame Bausteine in `motifs`).
    Catholic,
    Christian,
    Islamic,
    Buddhist,
    Indonesian,
    Japanese,
    Chinese,
    Botanical,
    Oceanic,
    Topographic,
    Celestial,
    ArtDeco,
    Bauhaus,
    Architectural,
    Tessellation,
}

impl Category {
    pub const ALL: [Category; 20] = [
        Category::Geometry,
        Category::Organic,
        Category::Digital,
        Category::Minimal,
        Category::Experimental,
        Category::Catholic,
        Category::Christian,
        Category::Islamic,
        Category::Buddhist,
        Category::Indonesian,
        Category::Japanese,
        Category::Chinese,
        Category::Botanical,
        Category::Oceanic,
        Category::Topographic,
        Category::Celestial,
        Category::ArtDeco,
        Category::Bauhaus,
        Category::Architectural,
        Category::Tessellation,
    ];
    pub fn key(self) -> &'static str {
        match self {
            Category::Geometry => "geometry",
            Category::Organic => "organic",
            Category::Digital => "digital",
            Category::Minimal => "minimal",
            Category::Experimental => "experimental",
            Category::Catholic => "catholic",
            Category::Christian => "christian",
            Category::Islamic => "islamic",
            Category::Buddhist => "buddhist",
            Category::Indonesian => "indonesian",
            Category::Japanese => "japanese",
            Category::Chinese => "chinese",
            Category::Botanical => "botanical",
            Category::Oceanic => "oceanic",
            Category::Topographic => "topographic",
            Category::Celestial => "celestial",
            Category::ArtDeco => "art-deco",
            Category::Bauhaus => "bauhaus",
            Category::Architectural => "architectural",
            Category::Tessellation => "tessellation",
        }
    }
    /// Religiöse Motive kommen nur, wenn ihre Kategorie gewählt ist, nicht bei "Alle".
    pub fn spiritual(self) -> bool {
        matches!(self, Category::Catholic | Category::Christian | Category::Islamic | Category::Buddhist)
    }
    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|c| c.key() == s)
    }
}

pub struct Ctx<'a> {
    pub s: &'a mut Scene,
    pub r: Rng,
    pub p: Palette,
    pub n: Noise,
    pub w: f32,
    pub h: f32,
    /// Maßeinheit (kleinere Kante / 1080).
    pub u: f32,
    /// Komplexität: 0.55 (niedrig), 1 (mittel), 1.6 (hoch).
    pub k: f32,
    /// Animationsphase in Sekunden (0 = statisch).
    pub t: f32,
    /// Grundstrichstärke in Pixeln.
    pub lw: u16,
}

impl Ctx<'_> {
    fn ink(&mut self) -> Rgb {
        *self.r.pick(&self.p.ink)
    }
    fn diag(&self) -> f32 {
        (self.w * self.w + self.h * self.h).sqrt()
    }
    /// Anzahl, mit Komplexität skaliert, mindestens 1.
    fn count(&self, base: f32) -> usize {
        (base * self.k).round().max(1.0) as usize
    }
    /// Zusätzlicher Lichtfleck (ersetzt den schwächsten).
    fn glow(&mut self, x: f32, y: f32, r: f32, c: Rgb, k: f32) {
        let g = Glow { x, y, r, c, k };
        let slot = self.s.field.glows.iter().position(|g| g.is_none()).unwrap_or_else(|| {
            let mut best = 0;
            for (i, g) in self.s.field.glows.iter().enumerate() {
                if let (Some(a), Some(b)) = (g, self.s.field.glows[best]) {
                    if a.k < b.k {
                        best = i;
                    }
                }
            }
            best
        });
        self.s.field.glows[slot] = Some(g);
    }
}

pub struct Pattern {
    pub key: &'static str,
    pub cat: Category,
    pub draw: fn(&mut Ctx),
}

macro_rules! patterns {
    ($($key:literal => $cat:ident, $f:ident;)*) => {
        pub const ALL: &[Pattern] = &[$(Pattern { key: $key, cat: Category::$cat, draw: $f },)*];
    };
}

patterns! {
    "flow" => Geometry, flow;
    "triangulation" => Geometry, triangulation;
    "isometric" => Geometry, isometric;
    "tessellation" => Geometry, tessellation;
    "voronoi" => Geometry, voronoi;
    "subdivision" => Geometry, subdivision;
    "constellation" => Geometry, constellation;
    "fractal" => Geometry, fractal;
    "topography" => Organic, topography;
    "interference" => Organic, interference;
    "liquid" => Organic, liquid;
    "cells" => Organic, cells;
    "branches" => Organic, branches;
    "marble" => Organic, marble;
    "ribbons" => Organic, ribbons;
    "cybergrid" => Digital, cybergrid;
    "neural" => Digital, neural;
    "holographic" => Digital, holographic;
    "circuit" => Digital, circuit;
    "digital-noise" => Digital, digital_noise;
    "light-trails" => Digital, light_trails;
    "architecture" => Digital, architecture;
    "ambient" => Minimal, ambient;
    "fine-lines" => Minimal, fine_lines;
    "dot-matrix" => Minimal, dot_matrix;
    "mono-geometry" => Minimal, mono_geometry;
    "editorial" => Minimal, editorial;
    "reaction-diffusion" => Experimental, turing;
    "automata" => Experimental, automata;
    "lsystem" => Experimental, lsystem;
    "noise-field" => Experimental, noise_field;
    "waveforms" => Experimental, waveforms;
    "parametric" => Experimental, parametric;
    "phyllotaxis" => Experimental, phyllotaxis;
    "circle-packing" => Experimental, circle_packing;
    "latin-cross" => Catholic, latin_cross;
    "chi-rho" => Catholic, chi_rho;
    "rosary" => Catholic, rosary;
    "sacred-motifs" => Catholic, sacred_motifs;
    "ichthys" => Christian, ichthys;
    "dove-olive" => Christian, dove_olive;
    "cross-ornament" => Christian, cross_ornament;
    "girih" => Islamic, girih;
    "hex-star" => Islamic, hex_star;
    "arabesque" => Islamic, arabesque;
    "lotus" => Buddhist, lotus;
    "mandala" => Buddhist, mandala;
    "zen-garden" => Buddhist, zen_garden;
    "enso" => Buddhist, enso;
    "kawung" => Indonesian, kawung;
    "parang" => Indonesian, parang;
    "ceplok" => Indonesian, ceplok;
    "seigaiha" => Japanese, seigaiha;
    "asanoha" => Japanese, asanoha;
    "shippo" => Japanese, shippo;
    "xiangyun" => Chinese, xiangyun;
    "huiwen" => Chinese, huiwen;
    "coin-lattice" => Chinese, coin_lattice;
    "leaves" => Botanical, leaves;
    "vines" => Botanical, vines;
    "blossoms" => Botanical, blossoms;
    "ocean-waves" => Oceanic, ocean_waves;
    "shells" => Oceanic, shells;
    "ripples" => Oceanic, ripples;
    "contour-map" => Topographic, topo_contours;
    "ridgelines" => Topographic, ridgelines;
    "terrain-tiles" => Topographic, terrain_tiles;
    "night-sky" => Celestial, night_sky;
    "orbits" => Celestial, orbits;
    "star-chart" => Celestial, star_chart;
    "deco-fans" => ArtDeco, deco_fans;
    "deco-arches" => ArtDeco, deco_arches;
    "sunburst" => ArtDeco, sunburst;
    "bauhaus-grid" => Bauhaus, bauhaus_grid;
    "bauhaus-composition" => Bauhaus, bauhaus_composition;
    "bauhaus-shapes" => Bauhaus, bauhaus_shapes;
    "arcade" => Architectural, arcade;
    "facade" => Architectural, facade;
    "truss" => Architectural, truss;
    "honeycomb" => Tessellation, honeycomb;
    "cairo" => Tessellation, cairo;
    "truchet" => Tessellation, truchet;
}

pub fn find(key: &str) -> Option<usize> {
    ALL.iter().position(|p| p.key == key)
}

// ---------------------------------------------------------------- Hilfen

type Seg = (f32, f32, f32, f32);

/// Höhenlinien einer Funktion (Marching Squares). Es werden nur zwei Zeilen
/// Abtastwerte gehalten, nicht das ganze Raster. Ein grober Vorlauf schätzt
/// die Zahl der Strecken; reicht der Speicherdeckel nicht, wird das Raster
/// gröber, statt das Bild unten abzuschneiden.
fn contours(c: &mut Ctx, step: f32, f: &dyn Fn(f32, f32) -> f32, levels: &[(f32, Rgb, f32)]) {
    let lv: Vec<f32> = levels.iter().map(|l| l.0).collect();
    let mut est = 0usize;
    march(c.w, c.h, step * 2.0, f, &lv, &mut |_, _| est += 1);
    // Halbe Schrittweite: gleiche Länge, doppelt so viele Strecken, je 2 Punkte.
    let need = est * 4;
    let room = (c.s.budget.saturating_sub(c.s.pts.len()) as f32 * 0.85) as usize;
    let step = if need > room && room > 0 { step * need as f32 / room as f32 } else { step };
    let mut out: Vec<Vec<Seg>> = vec![Vec::new(); levels.len()];
    march(c.w, c.h, step, f, &lv, &mut |li, seg| out[li].push(seg));
    for (li, segs) in out.iter().enumerate() {
        c.s.segments(segs, levels[li].1, levels[li].2);
    }
}

fn march(w: f32, h: f32, step: f32, f: &dyn Fn(f32, f32) -> f32, levels: &[f32], emit: &mut dyn FnMut(usize, Seg)) {
    let cols = (w / step).ceil() as usize + 2;
    let rows = (h / step).ceil() as usize + 2;
    let mut prev: Vec<f32> = (0..cols).map(|i| f(i as f32 * step, 0.0)).collect();
    let mut cur = vec![0.0f32; cols];
    for j in 1..rows {
        let y1 = j as f32 * step;
        let y0 = y1 - step;
        for (i, v) in cur.iter_mut().enumerate() {
            *v = f(i as f32 * step, y1);
        }
        for i in 0..cols - 1 {
            let (x0, x1) = (i as f32 * step, (i + 1) as f32 * step);
            let (a, b, cc, d) = (prev[i], prev[i + 1], cur[i + 1], cur[i]);
            for (li, &lv) in levels.iter().enumerate() {
                let case = ((a > lv) as u8) << 3 | ((b > lv) as u8) << 2 | ((cc > lv) as u8) << 1 | (d > lv) as u8;
                if case == 0 || case == 15 {
                    continue;
                }
                let lerp = |p: f32, q: f32| if (q - p).abs() < 1e-9 { 0.5 } else { ((lv - p) / (q - p)).clamp(0.0, 1.0) };
                let top = (x0 + (x1 - x0) * lerp(a, b), y0);
                let right = (x1, y0 + step * lerp(b, cc));
                let bottom = (x0 + (x1 - x0) * lerp(d, cc), y1);
                let left = (x0, y0 + step * lerp(a, d));
                let mut seg = |p: (f32, f32), q: (f32, f32)| emit(li, (p.0, p.1, q.0, q.1));
                match case {
                    1 | 14 => seg(left, bottom),
                    2 | 13 => seg(bottom, right),
                    3 | 12 => seg(left, right),
                    4 | 11 => seg(top, right),
                    6 | 9 => seg(top, bottom),
                    7 | 8 => seg(left, top),
                    5 => {
                        seg(left, top);
                        seg(bottom, right);
                    }
                    _ => {
                        seg(top, right);
                        seg(left, bottom);
                    }
                }
            }
        }
        std::mem::swap(&mut prev, &mut cur);
    }
}

/// Chaikin-Glättung eines geschlossenen Vielecks.
fn chaikin(pts: &[(f32, f32)], iters: usize) -> Vec<(f32, f32)> {
    let mut v = pts.to_vec();
    for _ in 0..iters {
        let n = v.len();
        let mut o = Vec::with_capacity(n * 2);
        for i in 0..n {
            let (p, q) = (v[i], v[(i + 1) % n]);
            o.push((p.0 * 0.75 + q.0 * 0.25, p.1 * 0.75 + q.1 * 0.25));
            o.push((p.0 * 0.25 + q.0 * 0.75, p.1 * 0.25 + q.1 * 0.75));
        }
        v = o;
    }
    v
}

/// Konvexes Vieleck an der Halbebene {p | (p - m)·n <= 0} abschneiden.
fn clip(poly: &[(f32, f32)], m: (f32, f32), n: (f32, f32)) -> Vec<(f32, f32)> {
    let side = |p: (f32, f32)| (p.0 - m.0) * n.0 + (p.1 - m.1) * n.1;
    let mut out = Vec::with_capacity(poly.len() + 1);
    for i in 0..poly.len() {
        let (p, q) = (poly[i], poly[(i + 1) % poly.len()]);
        let (sp, sq) = (side(p), side(q));
        if sp <= 0.0 {
            out.push(p);
        }
        if (sp <= 0.0) != (sq <= 0.0) {
            let t = sp / (sp - sq);
            out.push((p.0 + (q.0 - p.0) * t, p.1 + (q.1 - p.1) * t));
        }
    }
    out
}

/// Voronoi-Zellen (exakt, durch Halbebenen), auf das Bild plus Rand beschränkt.
fn voronoi_cells(sites: &[(f32, f32)], w: f32, h: f32) -> Vec<Vec<(f32, f32)>> {
    let m = 4.0;
    let frame = vec![(-m, -m), (w + m, -m), (w + m, h + m), (-m, h + m)];
    sites
        .iter()
        .enumerate()
        .map(|(i, &s)| {
            let mut poly = frame.clone();
            for (j, &o) in sites.iter().enumerate() {
                if i == j || poly.is_empty() {
                    continue;
                }
                let mid = ((s.0 + o.0) * 0.5, (s.1 + o.1) * 0.5);
                poly = clip(&poly, mid, (o.0 - s.0, o.1 - s.1));
            }
            poly
        })
        .collect()
}

/// Gestreute Punkte (geschüttelte Gitter): gleichmäßig ohne Klumpen.
fn scatter(r: &mut Rng, w: f32, h: f32, n: usize, jitter: f32) -> Vec<(f32, f32)> {
    let aspect = w / h;
    let rows = ((n as f32 / aspect).sqrt().ceil() as usize).max(1);
    let cols = (n as f32 / rows as f32).ceil() as usize;
    let (cw, ch) = (w / cols as f32, h / rows as f32);
    let mut v = Vec::with_capacity(cols * rows);
    for j in 0..rows {
        for i in 0..cols {
            v.push(((i as f32 + 0.5 + r.range(-jitter, jitter)) * cw, (j as f32 + 0.5 + r.range(-jitter, jitter)) * ch));
        }
    }
    v
}

fn centroid(p: &[(f32, f32)]) -> (f32, f32) {
    let n = p.len().max(1) as f32;
    let s = p.iter().fold((0.0, 0.0), |a, q| (a.0 + q.0, a.1 + q.1));
    (s.0 / n, s.1 / n)
}

fn rot(p: (f32, f32), a: f32) -> (f32, f32) {
    let (s, c) = a.sin_cos();
    (p.0 * c - p.1 * s, p.0 * s + p.1 * c)
}

// ---------------------------------------------------- A. Abstrakte Geometrie

/// Fließende Linien entlang eines Rauschfelds; wahlweise auf Winkelstufen
/// gerastert (geometrisch statt organisch).
fn flow(c: &mut Ctx) {
    let geometric = c.r.chance(0.45);
    let f = c.r.range(1.3, 3.2) / c.w.max(c.h);
    let quant = TAU / *c.r.pick(&[6.0, 8.0, 12.0]);
    let curl = c.r.range(0.8, 2.2);
    let step = 4.0 * c.u;
    let lines = c.count(150.0);
    let mut pts = Vec::new();
    for i in 0..lines {
        let (mut x, mut y) = (c.r.range(-0.05, 1.05) * c.w, c.r.range(-0.05, 1.05) * c.h);
        let len = c.r.range(40.0, 200.0) as usize;
        let ink = c.p.ink[i % 3];
        let a = c.r.range(0.1, 0.42);
        pts.clear();
        for _ in 0..len {
            pts.push((x, y));
            let mut ang = c.n.fbm(x * f + c.t * 0.01, y * f, 3) * TAU * curl;
            if geometric {
                ang = (ang / quant).round() * quant;
            }
            x += ang.cos() * step;
            y += ang.sin() * step;
            if x < -50.0 || y < -50.0 || x > c.w + 50.0 || y > c.h + 50.0 {
                break;
            }
        }
        c.s.line(&pts, ink, a, c.lw);
    }
}

/// Dreiecksnetz über einer Höhenfunktion, Facetten nach Lichteinfall schattiert.
fn triangulation(c: &mut Ctx) {
    let cell = c.r.range(70.0, 140.0) * c.u / c.k.sqrt();
    let (cols, rows) = ((c.w / cell).ceil() as usize + 2, (c.h / cell).ceil() as usize + 2);
    let f = c.r.range(1.5, 3.5) / c.w.max(c.h);
    let light = rot((1.0, 0.0), c.r.range(0.0, TAU));
    let edges = c.r.chance(0.5);
    let gouraud = c.r.chance(0.35);
    let amp = c.r.range(0.12, 0.3);
    let mut grid = Vec::with_capacity(cols * rows);
    for j in 0..rows {
        for i in 0..cols {
            let x = (i as f32 - 0.5 + c.r.range(-0.38, 0.38)) * cell;
            let y = (j as f32 - 0.5 + c.r.range(-0.38, 0.38)) * cell;
            grid.push((x, y, c.n.fbm(x * f + c.t * 0.01, y * f, 3)));
        }
    }
    let (ink, hi) = (c.p.ink[0], c.p.ink[1]);
    let mut segs = Vec::new();
    for j in 0..rows - 1 {
        for i in 0..cols - 1 {
            let q = [grid[j * cols + i], grid[j * cols + i + 1], grid[(j + 1) * cols + i + 1], grid[(j + 1) * cols + i]];
            let tris = if c.r.chance(0.5) { [[q[0], q[1], q[2]], [q[0], q[2], q[3]]] } else { [[q[0], q[1], q[3]], [q[1], q[2], q[3]]] };
            for t in tris {
                // Normale aus den Höhen (z skaliert), Licht von der Seite.
                let (ux, uy, uz) = (t[1].0 - t[0].0, t[1].1 - t[0].1, (t[1].2 - t[0].2) * cell * 3.0);
                let (vx, vy, vz) = (t[2].0 - t[0].0, t[2].1 - t[0].1, (t[2].2 - t[0].2) * cell * 3.0);
                let (nx, ny, nz) = (uy * vz - uz * vy, uz * vx - ux * vz, ux * vy - uy * vx);
                let len = (nx * nx + ny * ny + nz * nz).sqrt().max(1e-3);
                let shade = ((nx * light.0 + ny * light.1) / len * 0.5 + 0.5).clamp(0.0, 1.0);
                let pts = [(t[0].0, t[0].1), (t[1].0, t[1].1), (t[2].0, t[2].1)];
                if gouraud {
                    let col = |p: (f32, f32, f32)| {
                        let base = c.s.field.at(p.0, p.1);
                        base.mix(ink, (p.2 * 0.5 + 0.5) * amp * c.s.calm_at(p.0, p.1))
                    };
                    c.s.tri(pts, [col(t[0]), col(t[1]), col(t[2])]);
                } else {
                    let m = if shade > 0.5 { hi } else { c.p.bg[0] };
                    let a = (shade - 0.5).abs() * 2.0 * amp + 0.02;
                    c.s.poly(&pts, Some((m, a)), None);
                }
                if edges {
                    segs.push((pts[0].0, pts[0].1, pts[1].0, pts[1].1));
                    segs.push((pts[1].0, pts[1].1, pts[2].0, pts[2].1));
                }
            }
        }
    }
    c.s.segments(&segs, hi, 0.07);
}

/// Isometrische Würfel und Gitterreste, Dichte aus Rauschen.
fn isometric(c: &mut Ctx) {
    let s = c.r.range(30.0, 58.0) * c.u / c.k.sqrt();
    let a = s * 0.866;
    let f = c.r.range(1.2, 3.0) / c.w.max(c.h);
    let thr = c.r.range(-0.12, 0.08);
    let (top, side) = (c.p.ink[1], c.p.ink[0]);
    let mut wire = Vec::new();
    let rows = (c.h / (1.5 * s)) as i32 + 2;
    let cols = (c.w / (2.0 * a)) as i32 + 2;
    for j in -1..rows {
        for i in -1..cols {
            let x = i as f32 * 2.0 * a + if j % 2 != 0 { a } else { 0.0 };
            let y = j as f32 * 1.5 * s;
            let d = c.n.fbm(x * f + c.t * 0.01, y * f, 3);
            let hex = [(x, y - s), (x + a, y - s * 0.5), (x + a, y + s * 0.5), (x, y + s), (x - a, y + s * 0.5), (x - a, y - s * 0.5)];
            if d > thr {
                let p = (x, y);
                let t = [p, hex[5], hex[0], hex[1]];
                let l = [p, hex[3], hex[4], hex[5]];
                let r = [p, hex[1], hex[2], hex[3]];
                let k = ((d - thr) * 3.0).min(1.0);
                c.s.poly(&t, Some((top, 0.05 + 0.14 * k)), Some((top, 0.22)));
                c.s.poly(&l, Some((side, 0.04 + 0.08 * k)), Some((top, 0.14)));
                c.s.poly(&r, Some((c.p.bg[0], 0.3 * k)), Some((top, 0.1)));
            } else if d > thr - 0.3 {
                for e in 0..6 {
                    if (i + j + e as i32) % 2 == 0 {
                        let (p, q) = (hex[e], hex[(e + 1) % 6]);
                        wire.push((p.0, p.1, q.0, q.1));
                    }
                }
            }
        }
    }
    c.s.segments(&wire, top, 0.09);
}

/// Mathematische Parkettierungen (Sechsecke, Dreiecke, Rauten) mit
/// gestuften Tönen und verschachtelten Innenformen.
fn tessellation(c: &mut Ctx) {
    let kind = c.r.int(3);
    let s = c.r.range(34.0, 70.0) * c.u / c.k.sqrt();
    let f = c.r.range(1.0, 2.6) / c.w.max(c.h);
    let levels = [0.0, 0.06, 0.12, 0.2];
    let ink = c.ink();
    let line = c.p.ink[1];
    let mut cells: Vec<Vec<(f32, f32)>> = Vec::new();
    match kind {
        0 => {
            let a = s * 0.866;
            for j in -1..(c.h / (1.5 * s)) as i32 + 2 {
                for i in -1..(c.w / (2.0 * a)) as i32 + 2 {
                    let x = i as f32 * 2.0 * a + if j % 2 != 0 { a } else { 0.0 };
                    let y = j as f32 * 1.5 * s;
                    cells.push((0..6).map(|e| rot((0.0, -s), e as f32 * PI / 3.0)).map(|p| (x + p.0, y + p.1)).collect());
                }
            }
        }
        1 => {
            let hh = s * 0.866;
            for j in -1..(c.h / hh) as i32 + 2 {
                for i in -2..(c.w / (s * 0.5)) as i32 + 2 {
                    let x = i as f32 * s * 0.5;
                    let y = j as f32 * hh;
                    if (i + j) % 2 == 0 {
                        cells.push(vec![(x, y + hh), (x + s * 0.5, y), (x + s, y + hh)]);
                    } else {
                        cells.push(vec![(x, y), (x + s, y), (x + s * 0.5, y + hh)]);
                    }
                }
            }
        }
        _ => {
            for j in -1..(c.h / (s * 0.5)) as i32 + 2 {
                for i in -1..(c.w / s) as i32 + 2 {
                    let x = i as f32 * s + if j % 2 != 0 { s * 0.5 } else { 0.0 };
                    let y = j as f32 * s * 0.5;
                    cells.push(vec![(x, y - s * 0.5), (x + s * 0.5, y), (x, y + s * 0.5), (x - s * 0.5, y)]);
                }
            }
        }
    }
    let nested = c.r.chance(0.6);
    for cell in cells {
        let (cx, cy) = centroid(&cell);
        let v = c.n.fbm(cx * f + c.t * 0.01, cy * f, 3) * 0.5 + 0.5;
        let lv = levels[((v * levels.len() as f32) as usize).min(levels.len() - 1)];
        c.s.poly(&cell, if lv > 0.0 { Some((ink, lv)) } else { None }, Some((line, 0.1)));
        if nested && v > 0.72 {
            for k in 1..3 {
                let sc = 1.0 - k as f32 * 0.3;
                let inner: Vec<(f32, f32)> = cell.iter().map(|p| (cx + (p.0 - cx) * sc, cy + (p.1 - cy) * sc)).collect();
                c.s.poly(&inner, None, Some((line, 0.12)));
            }
        }
    }
}

/// Voronoi-Zellen: getönt, nur Kanten oder facettiert wie geschliffen.
fn voronoi(c: &mut Ctx) {
    let base = c.r.range(30.0, 80.0);
    let n = c.count(base);
    let sites = scatter(&mut c.r, c.w, c.h, n, 0.45);
    let cells = voronoi_cells(&sites, c.w, c.h);
    let variant = c.r.int(3);
    let f = c.r.range(1.0, 2.5) / c.w.max(c.h);
    let line = c.p.ink[1];
    let ink = c.ink();
    for (cell, &s) in cells.iter().zip(&sites) {
        if cell.len() < 3 {
            continue;
        }
        let v = c.n.fbm(s.0 * f + c.t * 0.01, s.1 * f, 2) * 0.5 + 0.5;
        match variant {
            0 => c.s.poly(cell, Some((ink, v * 0.18)), Some((line, 0.22))),
            1 => {
                c.s.poly(cell, None, Some((line, 0.12 + 0.16 * v)));
                c.s.circle(s.0, s.1, 2.0 * c.u, line, 0.4, false);
            }
            _ => {
                // Fächer aus Dreiecken: Mitte hell, Rand dunkel – wie ein Kristall.
                let center = c.s.field.at(s.0, s.1).mix(ink, (0.08 + 0.2 * v) * c.s.calm_at(s.0, s.1));
                for i in 0..cell.len() {
                    let (p, q) = (cell[i], cell[(i + 1) % cell.len()]);
                    let (cp, cq) = (c.s.field.at(p.0, p.1), c.s.field.at(q.0, q.1));
                    c.s.tri([s, p, q], [center, cp, cq]);
                }
                c.s.poly(cell, None, Some((line, 0.1)));
            }
        }
    }
}

/// Rekursive Teilung eines Rechtecks; Blätter mit feinen Details.
fn subdivision(c: &mut Ctx) {
    let golden = c.r.chance(0.5);
    let gap = c.r.range(4.0, 14.0) * c.u;
    let depth = (c.r.range(4.0, 6.0) + c.k * 1.5) as u32;
    let mut stack = vec![(c.w * 0.04, c.h * 0.05, c.w * 0.96, c.h * 0.95, 0u32)];
    let line = c.p.ink[1];
    let mut outline: Vec<Seg> = Vec::new();
    while let Some((x0, y0, x1, y1, d)) = stack.pop() {
        let (w, h) = (x1 - x0, y1 - y0);
        if d >= depth || w < 50.0 * c.u || h < 50.0 * c.u || (d > 2 && c.r.chance(0.18)) {
            let (a, b, e, g) = (x0 + gap * 0.5, y0 + gap * 0.5, x1 - gap * 0.5, y1 - gap * 0.5);
            outline.extend_from_slice(&[(a, b, e, b), (e, b, e, g), (e, g, a, g), (a, g, a, b)]);
            let ink = c.ink();
            match c.r.int(7) {
                0 => c.s.poly(&[(a, b), (e, b), (e, g), (a, g)], Some((ink, c.r.range(0.05, 0.14))), None),
                1 => c.s.circle((a + e) * 0.5, (b + g) * 0.5, (e - a).min(g - b) * 0.38, ink, 0.3, true),
                2 => {
                    let n = ((e - a) / (7.0 * c.u)) as usize;
                    let hatch: Vec<Seg> = (1..n).map(|i| {
                        let x = a + i as f32 * 7.0 * c.u;
                        (x, b, x, g)
                    }).collect();
                    c.s.segments(&hatch, ink, 0.1);
                }
                3 => c.s.line(&[(a, g), (e, b)], ink, 0.22, c.lw),
                4 => {
                    let st = 12.0 * c.u;
                    let mut pts = Vec::new();
                    let mut y = b + st;
                    while y < g {
                        let mut x = a + st;
                        while x < e {
                            pts.push((x, y));
                            x += st;
                        }
                        y += st;
                    }
                    c.s.dots(&pts, 1.0 * c.u, ink, 0.35, false);
                }
                _ => {}
            }
            continue;
        }
        let t = if golden { *c.r.pick(&[0.382, 0.618]) } else { c.r.range(0.3, 0.7) };
        if w > h * c.r.range(0.8, 1.25) {
            let m = x0 + w * t;
            stack.push((x0, y0, m, y1, d + 1));
            stack.push((m, y0, x1, y1, d + 1));
        } else {
            let m = y0 + h * t;
            stack.push((x0, y0, x1, m, d + 1));
            stack.push((x0, m, x1, y1, d + 1));
        }
    }
    c.s.segments(&outline, line, 0.2);
}

/// Vernetzte Punkte: Nachbarn verbunden, einige Dreiecke gefüllt.
fn constellation(c: &mut Ctx) {
    let base = c.r.range(60.0, 120.0);
    let n = c.count(base);
    let pts = scatter(&mut c.r, c.w, c.h, n, 0.5);
    let reach = (c.w * c.h / n as f32).sqrt() * c.r.range(1.3, 1.8);
    let line = c.p.ink[1];
    let fill = c.ink();
    let mut near: Vec<Seg> = Vec::new();
    let mut far: Vec<Seg> = Vec::new();
    for (i, &p) in pts.iter().enumerate() {
        let mut nb: Vec<(f32, usize)> = pts.iter().enumerate().filter(|&(j, _)| j != i).map(|(j, q)| (((q.0 - p.0).powi(2) + (q.1 - p.1).powi(2)).sqrt(), j)).filter(|&(d, _)| d < reach).collect();
        nb.sort_by(|a, b| a.0.total_cmp(&b.0));
        for &(d, j) in nb.iter().take(3) {
            if j > i {
                let q = pts[j];
                if d < reach * 0.6 { &mut near } else { &mut far }.push((p.0, p.1, q.0, q.1));
            }
        }
        if nb.len() >= 2 && c.r.chance(0.12) {
            let (a, b) = (pts[nb[0].1], pts[nb[1].1]);
            c.s.poly(&[p, a, b], Some((fill, c.r.range(0.04, 0.12))), None);
        }
    }
    c.s.segments(&far, line, 0.08);
    c.s.segments(&near, line, 0.18);
    c.s.dots(&pts, 1.6 * c.u, line, 0.5, false);
}

/// Fraktal: Pythagoras-Baum, Sierpinski-Dreieck oder Quadratwirbel.
fn fractal(c: &mut Ctx) {
    let ink = c.p.ink[1];
    match c.r.int(3) {
        0 => {
            let ang = c.r.range(0.45, 1.1);
            let size = c.h * c.r.range(0.12, 0.17);
            let base = (c.w * c.r.range(0.3, 0.7), c.h * 1.02);
            let depth = (8.0 + c.k * 2.0) as u32;
            let mut stack = vec![(base.0 - size * 0.5, base.1, base.0 + size * 0.5, base.1, 0u32)];
            while let Some((ax, ay, bx, by, d)) = stack.pop() {
                let (dx, dy) = (bx - ax, by - ay);
                let (cx, cy) = (bx + dy, by - dx);
                let (ex, ey) = (ax + dy, ay - dx);
                c.s.poly(&[(ax, ay), (bx, by), (cx, cy), (ex, ey)], Some((c.p.ink[d as usize % 3], 0.03 + 0.012 * d as f32)), Some((ink, 0.16)));
                if d < depth && !c.s.full() {
                    let co = ang.cos();
                    let len = (dx * dx + dy * dy).sqrt() * co;
                    let dir = (cx - ex, cy - ey);
                    let dl = (dir.0 * dir.0 + dir.1 * dir.1).sqrt();
                    let up = rot((dir.0 / dl, dir.1 / dl), -ang);
                    let px = ex + up.0 * len;
                    let py = ey + up.1 * len;
                    stack.push((ex, ey, px, py, d + 1));
                    stack.push((px, py, cx, cy, d + 1));
                }
            }
        }
        1 => {
            let size = c.h * c.r.range(0.9, 1.5);
            let (cx, cy) = (c.w * c.r.range(0.25, 0.75), c.h * c.r.range(0.45, 0.75));
            let a0 = c.r.range(-0.3, 0.3);
            let tri: Vec<(f32, f32)> = (0..3).map(|i| rot((0.0, -size * 0.577), a0 + i as f32 * TAU / 3.0)).map(|p| (cx + p.0, cy + p.1)).collect();
            let depth = (4.0 + c.k * 1.5) as u32;
            let mut stack = vec![([tri[0], tri[1], tri[2]], 0u32)];
            while let Some((t, d)) = stack.pop() {
                c.s.poly(&t, None, Some((ink, 0.08 + 0.03 * d as f32)));
                if d < depth {
                    let m = |a: (f32, f32), b: (f32, f32)| ((a.0 + b.0) * 0.5, (a.1 + b.1) * 0.5);
                    let (ab, bc, ca) = (m(t[0], t[1]), m(t[1], t[2]), m(t[2], t[0]));
                    stack.push(([t[0], ab, ca], d + 1));
                    stack.push(([ab, t[1], bc], d + 1));
                    stack.push(([ca, bc, t[2]], d + 1));
                }
            }
        }
        _ => {
            let (cx, cy) = (c.w * c.r.range(0.3, 0.7), c.h * c.r.range(0.3, 0.7));
            let twist = c.r.range(0.03, 0.09) * if c.r.chance(0.5) { 1.0 } else { -1.0 };
            let shrink = twist.abs().cos() / (twist.abs().sin() + twist.abs().cos());
            let mut r = c.diag() * 0.75;
            let mut a = c.r.range(0.0, PI);
            let mut i = 0;
            while r > 6.0 * c.u && i < 400 {
                let sq: Vec<(f32, f32)> = (0..4).map(|e| rot((r, 0.0), a + e as f32 * PI / 2.0)).map(|p| (cx + p.0, cy + p.1)).collect();
                c.s.poly(&sq, None, Some((c.p.ink[i % 4], 0.12)));
                r *= shrink.max(0.9);
                a += twist;
                i += 1;
            }
        }
    }
}

// ---------------------------------------------------- B. Organisch & natürlich

/// Höhenlinien wie auf einer topografischen Karte.
fn topography(c: &mut Ctx) {
    let f = c.r.range(1.2, 3.0) / c.w.max(c.h);
    let n = c.n;
    let t = c.t * 0.01;
    let count = (c.r.range(14.0, 26.0) * c.k.sqrt()) as usize;
    let (ink, major) = (c.p.ink[0], c.p.ink[1]);
    let levels: Vec<(f32, Rgb, f32)> = (0..count).map(|i| {
        let lv = -0.45 + 0.9 * i as f32 / count as f32;
        if i % 5 == 0 { (lv, major, 0.3) } else { (lv, ink, 0.14) }
    }).collect();
    contours(c, 7.0 * c.u.max(0.6), &|x, y| n.fbm(x * f + t, y * f, 4), &levels);
}

/// Wellenüberlagerung mehrerer Punktquellen (Interferenzstreifen).
fn interference(c: &mut Ctx) {
    let k = c.r.int(3) + 2;
    let lam = c.r.range(30.0, 60.0) * c.u;
    let src: Vec<(f32, f32, f32)> = (0..k).map(|_| (c.r.range(-0.2, 1.2) * c.w, c.r.range(-0.2, 1.2) * c.h, c.r.range(0.0, TAU))).collect();
    let t = c.t * 0.3;
    let f = move |x: f32, y: f32| src.iter().map(|s| (((x - s.0).powi(2) + (y - s.1).powi(2)).sqrt() / lam * TAU + s.2 - t).cos()).sum::<f32>() / k as f32;
    let levels = [(0.0, c.p.ink[0], 0.26), (0.62, c.p.ink[1], 0.3)];
    contours(c, (lam / 5.0).max(3.0), &f, &levels);
}

/// Flüssige Schichten: gestapelte Wellenbänder mit leuchtender Oberkante.
fn liquid(c: &mut Ctx) {
    let layers = (c.r.range(7.0, 13.0) * c.k.sqrt()) as usize;
    let step = 10.0 * c.u;
    let xs: Vec<f32> = (0..=(c.w / step) as usize + 1).map(|i| i as f32 * step).collect();
    let waves: Vec<(f32, f32, f32)> = (0..3).map(|i| (c.r.range(0.02, 0.09) * c.h / (i + 1) as f32, c.r.range(0.6, 2.5) * (i + 1) as f32 * TAU / c.w, c.r.range(0.0, TAU))).collect();
    let tilt = c.r.range(-0.25, 0.25);
    let curve = |i: usize, c: &Ctx| -> Vec<f32> {
        let base = c.h * (0.12 + 0.88 * i as f32 / layers as f32);
        xs.iter().map(|&x| {
            let mut y = base + tilt * (x - c.w * 0.5);
            for (k, w) in waves.iter().enumerate() {
                y += w.0 * (x * w.1 + w.2 + i as f32 * 0.55 * (k + 1) as f32 + c.t * 0.05).sin();
            }
            y + c.n.get(x * 3.0 / c.w, i as f32 * 0.7) * c.h * 0.02
        }).collect()
    };
    let bottom: Vec<f32> = xs.iter().map(|_| c.h + 40.0).collect();
    for i in 0..layers {
        let up = curve(i, c);
        let lo = if i + 1 < layers { curve(i + 1, c) } else { bottom.clone() };
        let ink = c.p.ink[i % 3];
        let a = 0.03 + 0.15 * (i as f32 / layers as f32);
        c.s.band(&xs, &up, &lo, ink, a);
        let edge: Vec<(f32, f32)> = xs.iter().zip(&up).map(|(&x, &y)| (x, y)).collect();
        c.s.line(&edge, c.p.ink[1], 0.22, c.lw);
    }
}

/// Organische Zellen: geschrumpfte, geglättete Voronoi-Zellen mit Kernen.
fn cells(c: &mut Ctx) {
    let base = c.r.range(40.0, 90.0);
    let n = c.count(base);
    let sites = scatter(&mut c.r, c.w, c.h, n, 0.48);
    let cells = voronoi_cells(&sites, c.w, c.h);
    let gap = c.r.range(0.08, 0.2);
    let (fill, line, nucleus) = (c.p.ink[0], c.p.ink[1], c.p.ink[2]);
    for cell in cells {
        if cell.len() < 3 {
            continue;
        }
        let (cx, cy) = centroid(&cell);
        let shrunk: Vec<(f32, f32)> = cell.iter().map(|p| (p.0 + (cx - p.0) * gap, p.1 + (cy - p.1) * gap)).collect();
        let blob = chaikin(&shrunk, 3);
        let a = c.r.range(0.04, 0.14);
        c.s.poly(&blob, Some((fill, a)), Some((line, 0.2)));
        if c.r.chance(0.5) {
            let r = ((cell[0].0 - cx).powi(2) + (cell[0].1 - cy).powi(2)).sqrt() * c.r.range(0.08, 0.16);
            c.s.circle(cx + c.r.gauss() * r, cy + c.r.gauss() * r, r, nucleus, 0.25, c.r.chance(0.5));
        }
    }
}

/// Natürliche Verzweigungen (rekursiv, mit Wind aus Rauschen).
fn branches(c: &mut Ctx) {
    let trees = c.r.int(3) + 2;
    let spread = c.r.range(0.3, 0.55);
    let decay = c.r.range(0.7, 0.8);
    let depth = (8.0 + c.k * 1.5) as u32;
    let mut by_depth: Vec<Vec<Seg>> = vec![Vec::new(); depth as usize + 1];
    let mut tips = Vec::new();
    for t in 0..trees {
        let x = c.w * (t as f32 + 0.5 + c.r.range(-0.3, 0.3)) / trees as f32;
        let len = c.h * c.r.range(0.14, 0.22);
        let mut stack = vec![(x, c.h + 4.0, -PI / 2.0 + c.r.range(-0.2, 0.2), len, 0u32)];
        while let Some((x, y, a, l, d)) = stack.pop() {
            let wind = c.n.get(x * 2.0 / c.w + c.t * 0.02, y * 2.0 / c.h) * 0.25;
            let (nx, ny) = (x + (a + wind).cos() * l, y + (a + wind).sin() * l);
            by_depth[d as usize].push((x, y, nx, ny));
            if d >= depth || l < 4.0 * c.u {
                tips.push((nx, ny));
                continue;
            }
            for side in [-1.0, 1.0] {
                if d < 2 || c.r.chance(0.86) {
                    stack.push((nx, ny, a + side * spread * c.r.range(0.6, 1.3), l * decay * c.r.range(0.85, 1.1), d + 1));
                }
            }
            if d > 1 && c.r.chance(0.2) {
                stack.push((nx, ny, a + c.r.range(-0.2, 0.2), l * decay, d + 1));
            }
            if by_depth.iter().map(|v| v.len()).sum::<usize>() > (6000.0 * c.k) as usize {
                break;
            }
        }
    }
    let line = c.p.ink[1];
    for (d, segs) in by_depth.iter().enumerate() {
        c.s.segments(segs, line, 0.32 - 0.02 * d as f32);
    }
    c.s.dots(&tips, 1.6 * c.u, c.p.ink[2], 0.35, false);
}

/// Marmoradern durch verzerrtes Rauschen (Domain Warping).
fn marble(c: &mut Ctx) {
    let f = c.r.range(1.0, 2.2) / c.w.max(c.h);
    let warp = c.r.range(2.5, 4.5);
    let n = c.n;
    let t = c.t * 0.005;
    let field = move |x: f32, y: f32| {
        let (px, py) = (x * f + t, y * f);
        let qx = n.fbm(px, py, 3);
        let qy = n.fbm(px + 5.2, py + 1.3, 3);
        n.fbm(px + warp * qx, py + warp * qy, 3)
    };
    let count = (c.r.range(18.0, 32.0) * c.k.sqrt()) as usize;
    let mut levels: Vec<(f32, Rgb, f32)> = (0..count).map(|i| (-0.6 + 1.2 * i as f32 / count as f32, c.p.ink[i % 2], 0.09)).collect();
    let vein = c.r.range(-0.2, 0.2);
    levels.push((vein, c.p.ink[1], 0.42));
    levels.push((vein + 0.012, c.p.ink[3], 0.2));
    contours(c, 6.0 * c.u.max(0.6), &field, &levels);
}

/// Fließende Bänder aus vielen parallelen, sich verdrehenden Fäden.
fn ribbons(c: &mut Ctx) {
    let count = c.r.int(3) + 1;
    for _ in 0..count {
        let strands = (c.r.range(18.0, 36.0) * c.k.sqrt()) as usize;
        let width = c.h * c.r.range(0.08, 0.2);
        let twists = c.r.range(0.5, 2.0);
        let phase = c.r.range(0.0, TAU) + c.t * 0.04;
        let y0 = c.h * c.r.range(0.1, 0.9);
        let y1 = c.h * c.r.range(0.1, 0.9);
        let amp = c.h * c.r.range(0.1, 0.3);
        let fq = c.r.range(0.6, 1.6);
        let ph = c.r.range(0.0, TAU);
        let samples: usize = 140;
        let path: Vec<(f32, f32)> = (0..=samples).map(|i| {
            let s = i as f32 / samples as f32;
            (-0.05 * c.w + s * 1.1 * c.w, y0 + (y1 - y0) * s + amp * (s * fq * TAU + ph).sin())
        }).collect();
        let ink = c.ink();
        for j in 0..strands {
            let o = j as f32 / (strands - 1).max(1) as f32 - 0.5;
            let pts: Vec<(f32, f32)> = (0..=samples).map(|i| {
                let (p, q) = (path[i.saturating_sub(1)], path[(i + 1).min(samples)]);
                let (dx, dy) = (q.0 - p.0, q.1 - p.1);
                let l = (dx * dx + dy * dy).sqrt().max(1e-3);
                let s = i as f32 / samples as f32;
                let off = o * width * (s * PI * twists + phase).sin();
                (path[i].0 - dy / l * off, path[i].1 + dx / l * off)
            }).collect();
            let a = 0.08 + 0.22 * (1.0 - (o * 2.0).abs());
            c.s.line(&pts, ink, a, c.lw);
        }
    }
}

// ---------------------------------------------------- C. Moderne Digitalkunst

/// Kybernetisches Gitter: perspektivischer Boden mit Horizontleuchten.
fn cybergrid(c: &mut Ctx) {
    let hz = c.h * c.r.range(0.48, 0.62);
    let vx = c.w * c.r.range(0.35, 0.65);
    let line = c.p.ink[0];
    let glow = c.p.glow[0];
    c.glow(vx, hz, c.w * 0.5, glow, 0.7);
    let rows = (c.r.range(14.0, 22.0) * c.k.sqrt()) as usize;
    let scroll = (c.t * 0.05).fract();
    for i in 0..rows {
        let z = i as f32 + 1.0 - scroll;
        let y = hz + (c.h - hz) * 1.6 / (z * 0.55 + 0.6);
        if y > c.h + 2.0 || y <= hz {
            continue;
        }
        let a = 0.05 + 0.35 * ((y - hz) / (c.h - hz)).min(1.0);
        c.s.line(&[(-5.0, y), (c.w + 5.0, y)], line, a, c.lw);
    }
    let spacing = c.w * c.r.range(0.04, 0.08);
    let n = (c.w * 2.0 / spacing) as i32;
    let mut far = Vec::new();
    for j in -n..=n {
        let xb = vx + j as f32 * spacing * 3.0;
        far.push((vx + (xb - vx) * 0.02, hz + 1.0, xb, c.h + 2.0));
    }
    c.s.segments(&far, line, 0.18);
    c.s.line(&[(-5.0, hz), (c.w + 5.0, hz)], c.p.ink[1], 0.5, c.lw);
    // Datensterne über dem Horizont.
    let stars: Vec<(f32, f32)> = (0..c.count(160.0)).map(|_| (c.r.range(0.0, c.w), hz * c.r.f().powf(1.6))).collect();
    c.s.dots(&stars, 0.0, c.p.ink[1], 0.45, false);
}

/// Neuronales Netz: Schichten von Knoten mit gewichteten Verbindungen.
fn neural(c: &mut Ctx) {
    let layers = c.r.int(4) as usize + 4;
    let mx = c.w * 0.08;
    let cols: Vec<Vec<(f32, f32)>> = (0..layers).map(|l| {
        let x = mx + (c.w - 2.0 * mx) * l as f32 / (layers - 1) as f32;
        let n = c.r.int(8) as usize + 4;
        let gap = c.h * 0.8 / n as f32;
        let y0 = c.h * 0.5 - gap * (n - 1) as f32 * 0.5 + c.r.range(-0.08, 0.08) * c.h;
        (0..n).map(|i| (x, y0 + i as f32 * gap)).collect()
    }).collect();
    let (line, hot) = (c.p.ink[1], c.p.ink[2]);
    for l in 0..layers - 1 {
        for &p in &cols[l] {
            for &q in &cols[l + 1] {
                if !c.r.chance(0.65) {
                    continue;
                }
                let dx = (q.0 - p.0) * 0.5;
                let wgt = c.r.f();
                let pts = [p, (p.0 + dx, p.1), (q.0 - dx, q.1), q];
                if wgt > 0.94 {
                    c.s.bezier(&pts, hot, 0.5, c.lw);
                } else {
                    c.s.bezier(&pts, line, 0.03 + 0.16 * wgt * wgt, c.lw);
                }
            }
        }
    }
    for col in &cols {
        for &p in col {
            c.s.circle(p.0, p.1, 6.0 * c.u, line, 0.45, true);
            c.s.circle(p.0, p.1, 2.2 * c.u, hot, 0.6, false);
        }
    }
}

/// Holografischer Verlauf: schillernde Farbbänder und feine Rasterzeilen.
fn holographic(c: &mut Ctx) {
    for i in 0..3 {
        let (x, y) = (c.r.range(0.1, 0.9) * c.w + (c.t * 0.03 + i as f32).sin() * c.w * 0.05, c.r.range(0.1, 0.9) * c.h);
        let r = c.diag() * c.r.range(0.25, 0.4);
        c.glow(x, y, r, c.p.ink[i], if c.p.light { 0.35 } else { 0.22 });
    }
    let f = c.r.range(0.8, 1.6) / c.w.max(c.h);
    let n = c.n;
    let t = c.t * 0.01;
    let count = 24;
    let inks = c.p.ink;
    let levels: Vec<(f32, Rgb, f32)> = (0..count).map(|i| {
        let s = i as f32 / count as f32 * 4.0;
        let (a, b) = (inks[s as usize % 4], inks[(s as usize + 1) % 4]);
        (-0.42 + 0.84 * i as f32 / count as f32, a.mix(b, s.fract()), 0.22)
    }).collect();
    contours(c, 8.0 * c.u.max(0.6), &|x, y| n.fbm(x * f + t, y * f, 2), &levels);
    let gap = 4.0 * c.u.max(1.0);
    let mut y = 0.0;
    let mut scan = Vec::new();
    while y < c.h {
        scan.push((0.0, y, c.w, y));
        y += gap;
    }
    c.s.segments(&scan, c.p.ink[1], 0.025);
}

/// Leiterbahnen: Wege im 45°-Raster mit Durchkontaktierungen und Chips.
fn circuit(c: &mut Ctx) {
    let g = c.r.range(16.0, 26.0) * c.u;
    let (cols, rows) = ((c.w / g) as i32 + 1, (c.h / g) as i32 + 1);
    let mut used = vec![0u64; ((cols * rows) as usize).div_ceil(64)];
    let idx = |x: i32, y: i32| (y * cols + x) as usize;
    let taken = |u: &Vec<u64>, i: usize| u[i / 64] >> (i % 64) & 1 == 1;
    let line = c.p.ink[0];
    let pad = c.p.ink[1];
    let mut vias = Vec::new();
    // Chips zuerst (belegen ihre Fläche).
    for _ in 0..c.r.int(3) + 1 {
        let (cw, ch) = (c.r.int(4) as i32 + 3, c.r.int(3) as i32 + 2);
        let (x0, y0) = (c.r.int((cols - cw).max(1) as u32) as i32, c.r.int((rows - ch).max(1) as u32) as i32);
        for y in y0..y0 + ch {
            for x in x0..x0 + cw {
                let i = idx(x, y);
                used[i / 64] |= 1 << (i % 64);
            }
        }
        let (a, b, e, f) = (x0 as f32 * g, y0 as f32 * g, (x0 + cw - 1) as f32 * g, (y0 + ch - 1) as f32 * g);
        c.s.poly(&[(a, b), (e, b), (e, f), (a, f)], Some((line, 0.08)), Some((pad, 0.35)));
    }
    let dirs = [(1, 0), (1, 1), (0, 1), (-1, 1), (-1, 0), (-1, -1), (0, -1), (1, -1)];
    for _ in 0..c.count(70.0) {
        let (mut x, mut y) = (c.r.int(cols as u32) as i32, c.r.int(rows as u32) as i32);
        if taken(&used, idx(x, y)) {
            continue;
        }
        let mut d = (c.r.int(4) * 2) as usize;
        let mut pts = vec![(x as f32 * g, y as f32 * g)];
        let len = c.r.int(30) + 6;
        for _ in 0..len {
            let i = idx(x, y);
            used[i / 64] |= 1 << (i % 64);
            if c.r.chance(0.15) {
                d = (d + if c.r.chance(0.5) { 1 } else { 7 }) % 8;
            }
            let (nx, ny) = (x + dirs[d].0, y + dirs[d].1);
            if nx < 0 || ny < 0 || nx >= cols || ny >= rows || taken(&used, idx(nx, ny)) {
                break;
            }
            x = nx;
            y = ny;
            let p = (x as f32 * g, y as f32 * g);
            // Gerade Strecken zusammenfassen.
            if pts.len() >= 2 {
                let (a, b) = (pts[pts.len() - 2], pts[pts.len() - 1]);
                if ((b.0 - a.0) * (p.1 - b.1) - (b.1 - a.1) * (p.0 - b.0)).abs() < 1e-3 {
                    let last = pts.len() - 1;
                    pts[last] = p;
                    continue;
                }
            }
            pts.push(p);
        }
        if pts.len() >= 2 {
            c.s.line(&pts, line, c.r.range(0.18, 0.42), c.lw);
            vias.push(pts[0]);
            vias.push(pts[pts.len() - 1]);
        }
    }
    c.s.dots(&vias, g * 0.18, pad, 0.4, true);
    c.s.dots(&vias, g * 0.06, pad, 0.5, false);
}

/// Feines digitales Rauschen: Punkte in Größenstufen, wenige Datenzeilen.
fn digital_noise(c: &mut Ctx) {
    let g = c.r.range(10.0, 18.0) * c.u / c.k.sqrt();
    let f = c.r.range(2.0, 5.0) / c.w.max(c.h);
    let thr = c.r.range(-0.05, 0.15);
    let mut buckets: [Vec<(f32, f32)>; 3] = Default::default();
    let mut y = g * 0.5;
    while y < c.h {
        let mut x = g * 0.5;
        while x < c.w {
            let v = c.n.fbm(x * f + c.t * 0.02, y * f, 3);
            if v > thr {
                let b = (((v - thr) / (1.0 - thr)) * 3.0 * 2.2) as usize;
                buckets[b.min(2)].push((x, y));
            }
            x += g;
        }
        y += g;
    }
    for (i, b) in buckets.iter().enumerate() {
        c.s.dots(b, (i as f32 + 0.8) * c.u, c.p.ink[i % 2], 0.35 + 0.15 * i as f32, false);
    }
    let mut glitch = Vec::new();
    for _ in 0..c.r.int(4) + 2 {
        let yy = c.r.range(0.0, c.h);
        let x0 = c.r.range(0.0, c.w * 0.7);
        let mut x = x0;
        while x < x0 + c.w * c.r.range(0.1, 0.3) {
            let wdt = c.r.range(2.0, 18.0) * c.u;
            if c.r.chance(0.6) {
                glitch.push((x, yy, x + wdt, yy + 2.0 * c.u));
            }
            x += wdt + c.r.range(1.0, 6.0) * c.u;
        }
    }
    c.s.rects(&glitch, c.p.ink[2], 0.35);
}

/// Lichtspuren wie bei Langzeitbelichtung: weicher Schein, heller Kern.
fn light_trails(c: &mut Ctx) {
    let trails = c.r.int(6) + 4;
    for _ in 0..trails {
        let y0 = c.r.range(0.1, 0.9) * c.h;
        let waves: [(f32, f32, f32); 2] = [(c.r.range(0.05, 0.25) * c.h, c.r.range(0.5, 2.0), c.r.range(0.0, TAU)), (c.r.range(0.01, 0.06) * c.h, c.r.range(2.0, 6.0), c.r.range(0.0, TAU))];
        let n = 160;
        let tilt = c.r.range(-0.3, 0.3);
        let pts: Vec<(f32, f32)> = (0..=n).map(|i| {
            let s = i as f32 / n as f32;
            let x = -0.05 * c.w + s * 1.1 * c.w;
            let y = y0 + tilt * (x - c.w * 0.5) + waves.iter().map(|w| w.0 * (s * w.1 * TAU + w.2 + c.t * 0.05).sin()).sum::<f32>();
            (x, y)
        }).collect();
        let (a, b) = (c.ink(), c.ink());
        let parts = 6;
        for p in 0..parts {
            let lo = p * n / parts;
            let hi = ((p + 1) * n / parts).min(n);
            let col = a.mix(b, p as f32 / parts as f32);
            let seg = &pts[lo..=hi];
            c.s.line(seg, col, 0.05, c.lw * 7);
            c.s.line(seg, col, 0.12, c.lw * 3);
            c.s.line(seg, col.mix(Rgb(1.0, 1.0, 1.0), 0.4), 0.55, c.lw);
        }
        let bokeh: Vec<(f32, f32)> = (0..c.r.int(5)).map(|_| pts[c.r.int(n as u32) as usize]).collect();
        c.s.dots(&bokeh, 5.0 * c.u, a, 0.18, false);
    }
}

/// Digitale Architektur: Tunnel aus Rahmen mit Paneelen, Fluchtpunkt im Bild.
fn architecture(c: &mut Ctx) {
    let (vx, vy) = (c.w * c.r.range(0.3, 0.7), c.h * c.r.range(0.35, 0.65));
    let frames = (c.r.range(10.0, 18.0) * c.k.sqrt()) as usize;
    let line = c.p.ink[1];
    let rect = |s: f32| {
        let (x0, y0, x1, y1) = (-0.05 * c.w, -0.05 * c.h, 1.05 * c.w, 1.05 * c.h);
        (vx + (x0 - vx) * s, vy + (y0 - vy) * s, vx + (x1 - vx) * s, vy + (y1 - vy) * s)
    };
    let scale = |i: usize| 1.0 / (1.0 + i as f32 * 0.35);
    let mut panels = Vec::new();
    for i in 0..frames {
        let (a, b, e, f) = rect(scale(i));
        let alpha = 0.06 + 0.22 * (1.0 - i as f32 / frames as f32);
        c.s.ring_line(&[(a, b), (e, b), (e, f), (a, f)], line, alpha, c.lw);
        let (a2, b2, e2, f2) = rect(scale(i + 1));
        // Paneelfugen an Boden und Decke, zufällig gesetzt.
        for k in 1..4 {
            if c.r.chance(0.5) {
                let t = k as f32 / 4.0;
                panels.push((a + (e - a) * t, f, a2 + (e2 - a2) * t, f2));
            }
            if c.r.chance(0.3) {
                let t = k as f32 / 4.0;
                panels.push((a + (e - a) * t, b, a2 + (e2 - a2) * t, b2));
            }
        }
        if c.r.chance(0.3) {
            let side = if c.r.chance(0.5) { (a, a2) } else { (e, e2) };
            let t0 = c.r.range(0.2, 0.6);
            let t1 = t0 + c.r.range(0.1, 0.3);
            let yy = |t: f32, top: f32, bot: f32| top + (bot - top) * t;
            c.s.poly(&[(side.0, yy(t0, b, f)), (side.1, yy(t0, b2, f2)), (side.1, yy(t1, b2, f2)), (side.0, yy(t1, b, f))], Some((c.p.ink[2], 0.12)), None);
        }
    }
    let (a, b, e, f) = rect(1.0);
    let (a2, b2, e2, f2) = rect(scale(frames - 1));
    c.s.segments(&[(a, b, a2, b2), (e, b, e2, b2), (e, f, e2, f2), (a, f, a2, f2)], line, 0.18);
    c.s.segments(&panels, line, 0.08);
}

// ---------------------------------------------------- D. Minimalistisch & elegant

/// Nur weiche Lichtflecken und ein Hauch einer Linie.
fn ambient(c: &mut Ctx) {
    for i in 0..3 {
        let x = c.w * c.r.range(0.1, 0.9) + (c.t * 0.02 + i as f32 * 2.0).sin() * c.w * 0.03;
        let y = c.h * c.r.range(0.1, 0.9);
        let (r, k) = (c.diag() * c.r.range(0.3, 0.55), c.r.range(0.55, 0.9));
        c.glow(x, y, r, c.p.glow[i], k);
    }
    if c.r.chance(0.6) {
        let r = c.diag() * c.r.range(0.9, 1.6);
        let (cx, cy) = (c.w * c.r.range(-0.3, 1.3), c.h + r * c.r.range(0.6, 0.9));
        let n = 600;
        let arc: Vec<(f32, f32)> = (0..n).map(|i| {
            let t = -PI / 2.0 + (i as f32 / n as f32 - 0.5) * 1.6;
            (cx + r * t.cos(), cy + r * t.sin())
        }).filter(|p| p.0 > -20.0 && p.0 < c.w + 20.0 && p.1 > -20.0 && p.1 < c.h + 20.0).collect();
        c.s.line(&arc, c.p.ink[1], 0.12, c.lw);
    }
}

/// Feine Parallellinien, von einer unsichtbaren Linse sanft verbogen.
fn fine_lines(c: &mut Ctx) {
    let gap = c.r.range(9.0, 16.0) * c.u;
    let ang = if c.r.chance(0.7) { 0.0 } else { c.r.range(-0.6, 0.6) };
    let lenses: Vec<(f32, f32, f32, f32)> = (0..c.r.int(2) + 1).map(|_| (c.w * c.r.range(0.2, 0.8), c.h * c.r.range(0.2, 0.8), c.h * c.r.range(0.15, 0.35), c.h * c.r.range(0.03, 0.08) * if c.r.chance(0.5) { 1.0 } else { -1.0 })).collect();
    let d = c.diag();
    let (cx, cy) = (c.w * 0.5, c.h * 0.5);
    let n = (d / gap) as i32;
    let step = 8.0 * c.u;
    let line = c.p.ink[1];
    for i in -n / 2..=n / 2 {
        let off = i as f32 * gap;
        let mut pts = Vec::new();
        let mut s = -d * 0.5;
        while s < d * 0.5 {
            let p = rot((s, off), ang);
            let (mut x, mut y) = (cx + p.0, cy + p.1);
            for l in &lenses {
                let g = (-((x - l.0).powi(2) + (y - l.1).powi(2)) / (l.2 * l.2)).exp();
                y += l.3 * g * (1.0 + 0.3 * (c.t * 0.1 + off * 0.01).sin());
                x += l.3 * 0.2 * g;
            }
            if x > -20.0 && x < c.w + 20.0 && y > -20.0 && y < c.h + 20.0 {
                pts.push((x, y));
            } else if !pts.is_empty() {
                break;
            }
            s += step;
        }
        c.s.line(&pts, line, if i % 8 == 0 { 0.22 } else { 0.1 }, c.lw);
    }
}

/// Punktmatrix wie ein Raster im Druck, Größe aus einer weichen Form.
fn dot_matrix(c: &mut Ctx) {
    let g = c.r.range(14.0, 26.0) * c.u / c.k.sqrt();
    let hex = c.r.chance(0.5);
    let shape = c.r.int(3);
    let (sx, sy, sr) = (c.w * c.r.range(0.2, 0.8), c.h * c.r.range(0.2, 0.8), c.h * c.r.range(0.3, 0.6));
    let wf = c.r.range(1.0, 3.0) * TAU / c.w;
    let ang = c.r.range(0.0, TAU);
    let f = 2.0 / c.w.max(c.h);
    let rmax = g * 0.32;
    let mut buckets: [Vec<(f32, f32)>; 5] = Default::default();
    let mut j = 0;
    let mut y = g * 0.5;
    while y < c.h + g {
        let mut x = if hex && j % 2 == 1 { g } else { g * 0.5 };
        while x < c.w + g {
            let v = match shape {
                0 => 1.0 - ((x - sx).powi(2) + (y - sy).powi(2)).sqrt() / sr,
                1 => ((x * ang.cos() + y * ang.sin()) * wf + c.t * 0.05).sin() * 0.5 + 0.5 - 0.15,
                _ => c.n.fbm(x * f + c.t * 0.01, y * f, 3) + 0.2,
            };
            let b = (v.clamp(0.0, 1.0) * 5.0) as usize;
            if b > 0 {
                buckets[b.min(4)].push((x, y));
            }
            x += g;
        }
        y += g * if hex { 0.866 } else { 1.0 };
        j += 1;
    }
    for (i, b) in buckets.iter().enumerate().skip(1) {
        c.s.dots(b, rmax * i as f32 / 4.0, c.p.ink[1], 0.18 + 0.06 * i as f32, false);
    }
}

/// Elegante monochrome Geometrie: konzentrische Kreise und Goldschnitt-Linien.
fn mono_geometry(c: &mut Ctx) {
    let ink = c.p.ink[1];
    for _ in 0..c.r.int(3) + 1 {
        let (x, y) = (c.w * *c.r.pick(&[0.382, 0.5, 0.618]) + c.r.gauss() * c.w * 0.05, c.h * *c.r.pick(&[0.382, 0.5, 0.618]) + c.r.gauss() * c.h * 0.05);
        let rings = (c.r.range(6.0, 18.0) * c.k.sqrt()) as usize;
        let gap = c.h * c.r.range(0.015, 0.04);
        let r0 = c.h * c.r.range(0.05, 0.2);
        for i in 0..rings {
            c.s.circle(x, y, r0 + i as f32 * gap, ink, 0.2 - 0.12 * i as f32 / rings as f32, true);
        }
    }
    for _ in 0..c.r.int(3) + 2 {
        let a = c.r.range(0.0, PI);
        let (px, py) = (c.w * c.r.range(0.2, 0.8), c.h * c.r.range(0.2, 0.8));
        let d = c.diag();
        let (dx, dy) = (a.cos() * d, a.sin() * d);
        c.s.line(&[(px - dx, py - dy), (px + dx, py + dy)], ink, 0.12, c.lw);
    }
}

/// Redaktionelle Komposition: viel Weißraum, Linien im Goldschnitt, ein Kreis.
fn editorial(c: &mut Ctx) {
    let phi = 0.618;
    let ink = c.p.ink[1];
    let accent = c.p.ink[0];
    let y = c.h * if c.r.chance(0.5) { phi } else { 1.0 - phi };
    let x = c.w * if c.r.chance(0.5) { phi } else { 1.0 - phi };
    c.s.line(&[(c.w * 0.06, y), (c.w * 0.94, y)], ink, 0.22, c.lw);
    c.s.line(&[(x, c.h * 0.08), (x, c.h * 0.92)], ink, 0.12, c.lw);
    let r = c.h * c.r.range(0.14, 0.26);
    let (cx, cy) = (x + if c.r.chance(0.5) { r } else { -r } * 0.9, y + if c.r.chance(0.5) { r } else { -r } * 0.6);
    c.s.circle(cx, cy, r, accent, 0.1, false);
    c.s.circle(cx, cy, r, accent, 0.3, true);
    c.s.line(&[(c.w * 0.06, y - 6.0 * c.u), (c.w * 0.06 + 60.0 * c.u, y - 6.0 * c.u)], accent, 0.6, c.lw * 3);
    let (gx, gy) = (if x > c.w * 0.5 { c.w * 0.08 } else { c.w * 0.78 }, c.h * 0.12);
    let pts: Vec<(f32, f32)> = (0..24).map(|i| (gx + (i % 6) as f32 * 14.0 * c.u, gy + (i / 6) as f32 * 14.0 * c.u)).collect();
    c.s.dots(&pts, 1.2 * c.u, ink, 0.4, false);
}

// ---------------------------------------------------- E. Experimentell

/// Reaktions-Diffusions-artige Labyrinthe (Turing-Muster) aus verzerrtem Rauschen.
fn turing(c: &mut Ctx) {
    let f = c.r.range(1.5, 3.0) / c.w.max(c.h);
    let freq = c.r.range(45.0, 90.0);
    let spots = c.r.chance(0.35);
    let n = c.n;
    let t = c.t * 0.005;
    let field = move |x: f32, y: f32| {
        let (px, py) = (x * f + t, y * f);
        let w = n.fbm(px * 2.0, py * 2.0, 2) * 0.6;
        let v = (n.fbm(px * 2.5 + w, py * 2.5 - w, 3) * freq).sin();
        if spots { v + n.get(px * 9.0, py * 9.0) * 0.6 } else { v }
    };
    let levels = [(0.0, c.p.ink[0], 0.32)];
    contours(c, 5.0 * c.u.max(0.7), &field, &levels);
}

/// Elementare Zellularautomaten (Regel 30, 90, 110 …), Läufe als Rechtecke.
fn automata(c: &mut Ctx) {
    let rule = *c.r.pick(&[18u8, 30, 45, 60, 73, 90, 105, 110, 126, 150, 182]);
    let cell = c.r.range(6.0, 12.0) * c.u / c.k.sqrt();
    let cols = (c.w / cell) as usize + 2;
    let rows = (c.h / cell) as usize + 2;
    let mut row = vec![false; cols];
    if c.r.chance(0.5) {
        row[cols / 2] = true;
    } else {
        for v in row.iter_mut() {
            *v = c.r.chance(0.5);
        }
    }
    let mut next = vec![false; cols];
    let mut runs = Vec::new();
    for j in 0..rows {
        let mut i = 0;
        while i < cols {
            if row[i] {
                let s = i;
                while i < cols && row[i] {
                    i += 1;
                }
                let y = j as f32 * cell;
                runs.push((s as f32 * cell, y, i as f32 * cell - 1.0, y + cell - 1.0));
            }
            i += 1;
        }
        if j % 6 == 5 || j == rows - 1 {
            let a = 0.2 - 0.12 * j as f32 / rows as f32;
            c.s.rects(&runs, c.p.ink[(j / 24) % 2], a);
            runs.clear();
        }
        for i in 0..cols {
            let l = row[(i + cols - 1) % cols] as u8;
            let m = row[i] as u8;
            let r = row[(i + 1) % cols] as u8;
            next[i] = rule >> (l << 2 | m << 1 | r) & 1 == 1;
        }
        std::mem::swap(&mut row, &mut next);
    }
}

/// L-Systeme: Drachenkurve, Hilbert, Gosper, Sierpinski-Pfeilspitze, Koch-Insel.
fn lsystem(c: &mut Ctx) {
    struct Sys {
        axiom: &'static str,
        rules: &'static [(char, &'static str)],
        angle: f32,
        iters: [u32; 2],
    }
    const SYSTEMS: [Sys; 6] = [
        Sys { axiom: "FX", rules: &[('X', "X+YF+"), ('Y', "-FX-Y")], angle: 90.0, iters: [10, 12] },
        Sys { axiom: "A", rules: &[('A', "+BF-AFA-FB+"), ('B', "-AF+BFB+FA-")], angle: 90.0, iters: [5, 6] },
        Sys { axiom: "A", rules: &[('A', "A-B--B+A++AA+B-"), ('B', "+A-BB--B-A++A+B")], angle: 60.0, iters: [3, 4] },
        Sys { axiom: "A", rules: &[('A', "B-A-B"), ('B', "A+B+A")], angle: 60.0, iters: [6, 7] },
        Sys { axiom: "F-F-F-F", rules: &[('F', "F-F+F+FF-F-F+F")], angle: 90.0, iters: [2, 3] },
        Sys { axiom: "F", rules: &[('F', "F+F-F")], angle: 120.0, iters: [7, 8] },
    ];
    let sys = &SYSTEMS[c.r.int(SYSTEMS.len() as u32) as usize];
    let iters = if c.k > 1.2 { sys.iters[1] } else { sys.iters[0] };
    let mut s = String::from(sys.axiom);
    for _ in 0..iters {
        let mut o = String::with_capacity(s.len() * 3);
        for ch in s.chars() {
            match sys.rules.iter().find(|r| r.0 == ch) {
                Some(r) => o.push_str(r.1),
                None => o.push(ch),
            }
            if o.len() > 400_000 {
                break;
            }
        }
        s = o;
    }
    let da = sys.angle.to_radians();
    let (mut x, mut y, mut a) = (0.0f32, 0.0f32, 0.0f32);
    let mut pts = vec![(0.0, 0.0)];
    for ch in s.chars() {
        match ch {
            'F' | 'A' | 'B' => {
                x += a.cos();
                y += a.sin();
                pts.push((x, y));
            }
            '+' => a += da,
            '-' => a -= da,
            _ => {}
        }
    }
    drop(s);
    let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
    for p in &pts {
        x0 = x0.min(p.0);
        y0 = y0.min(p.1);
        x1 = x1.max(p.0);
        y1 = y1.max(p.1);
    }
    let size = c.w.max(c.h) * c.r.range(0.7, 1.3);
    let sc = size / (x1 - x0).max(y1 - y0).max(1.0);
    let ang = (c.r.int(8) as f32) * PI / 4.0 + c.r.range(-0.1, 0.1);
    let (cx, cy) = (c.w * c.r.range(0.3, 0.7), c.h * c.r.range(0.3, 0.7));
    let (mx, my) = ((x0 + x1) * 0.5, (y0 + y1) * 0.5);
    let tr: Vec<(f32, f32)> = pts.iter().map(|p| {
        let q = rot(((p.0 - mx) * sc, (p.1 - my) * sc), ang);
        (cx + q.0, cy + q.1)
    }).collect();
    // Nur Stücke, die sichtbar sind (lange Kurven liegen teils außerhalb).
    let mut run: Vec<(f32, f32)> = Vec::new();
    let line = c.p.ink[1];
    let inside = |p: &(f32, f32)| p.0 > -10.0 && p.1 > -10.0 && p.0 < c.w + 10.0 && p.1 < c.h + 10.0;
    for p in &tr {
        if inside(p) {
            run.push(*p);
        } else if !run.is_empty() {
            run.push(*p);
            c.s.line(&run, line, 0.26, c.lw);
            run.clear();
        }
    }
    c.s.line(&run, line, 0.26, c.lw);
}

/// Rauschfeld als Schraffur: kurze Striche, nach Rauschen ausgerichtet.
fn noise_field(c: &mut Ctx) {
    let g = c.r.range(11.0, 20.0) * c.u / c.k.sqrt();
    let f = c.r.range(1.5, 3.5) / c.w.max(c.h);
    let turns = c.r.range(1.0, 2.0);
    let mut a = Vec::new();
    let mut b = Vec::new();
    let mut y = g * 0.5;
    while y < c.h {
        let mut x = g * 0.5;
        while x < c.w {
            let v = c.n.fbm(x * f + c.t * 0.01, y * f, 3);
            let ang = v * TAU * turns;
            let len = g * (0.35 + 0.6 * c.n.get(x * f * 3.0, y * f * 3.0).abs());
            let (dx, dy) = (ang.cos() * len * 0.5, ang.sin() * len * 0.5);
            if v > 0.0 { &mut a } else { &mut b }.push((x - dx, y - dy, x + dx, y + dy));
            x += g;
        }
        y += g;
    }
    c.s.segments(&a, c.p.ink[0], 0.4);
    c.s.segments(&b, c.p.ink[1], 0.22);
}

/// Mathematische Wellenformen: gestapelte Linien, vordere verdecken hintere.
fn waveforms(c: &mut Ctx) {
    let rows = (c.r.range(36.0, 64.0) * c.k.sqrt()) as usize;
    let top = c.h * 0.16;
    let gap = (c.h * 0.72) / rows as f32;
    let step = 6.0 * c.u;
    let xs: Vec<f32> = (0..=(c.w / step) as usize + 1).map(|i| i as f32 * step).collect();
    let (cx, sig) = (c.w * c.r.range(0.35, 0.65), c.w * c.r.range(0.1, 0.22));
    let amp = gap * c.r.range(4.0, 9.0);
    let f = c.r.range(4.0, 10.0) / c.w;
    let occlude = c.r.chance(0.7);
    let line = c.p.ink[1];
    for j in 0..rows {
        let y0 = top + j as f32 * gap;
        let ys: Vec<f32> = xs.iter().map(|&x| {
            let env = (-((x - cx) / sig).powi(2)).exp();
            let v = c.n.fbm(x * f + c.t * 0.02, j as f32 * 0.21, 3) * 0.5 + 0.5;
            y0 - amp * env * v * v - gap * 0.3 * (x * f * 9.0 + j as f32).sin() * env
        }).collect();
        if occlude {
            let lo: Vec<f32> = ys.iter().map(|y| y.max(y0) + gap * 1.5).collect();
            c.s.band(&xs, &ys, &lo, line, 0.0);
        }
        let pts: Vec<(f32, f32)> = xs.iter().zip(&ys).map(|(&x, &y)| (x, y)).collect();
        c.s.line(&pts, line, 0.18 + 0.2 * (j as f32 / rows as f32), c.lw);
    }
}

/// Parametrische Kurven: Harmonograph, Spirograph, Rosen, Lissajous.
fn parametric(c: &mut Ctx) {
    let (cx, cy) = (c.w * c.r.range(0.35, 0.65), c.h * c.r.range(0.4, 0.6));
    let sc = c.h * c.r.range(0.28, 0.45);
    let n = (4000.0 * c.k.sqrt()) as usize;
    let kind = c.r.int(4);
    let ph = c.t * 0.02;
    let pts: Vec<(f32, f32)> = match kind {
        0 => {
            let f: Vec<f32> = (0..4).map(|_| c.r.range(1.95, 3.05).round() + c.r.range(-0.012, 0.012)).collect();
            let p: Vec<f32> = (0..4).map(|_| c.r.range(0.0, TAU)).collect();
            let d = c.r.range(0.002, 0.006);
            (0..n).map(|i| {
                let t = i as f32 / n as f32 * 120.0;
                let e = (-d * t).exp();
                (cx + sc * 0.5 * e * ((f[0] * t + p[0] + ph).sin() + (f[1] * t + p[1]).sin()), cy + sc * 0.5 * e * ((f[2] * t + p[2]).sin() + (f[3] * t + p[3] + ph).sin()))
            }).collect()
        }
        1 => {
            let big = (c.r.int(7) + 5) as f32;
            let small = (c.r.int(big as u32 - 2) + 2) as f32;
            let d = small * c.r.range(0.5, 1.4);
            let g = gcd(big as u32, small as u32) as f32;
            let turns = small / g;
            (0..n).map(|i| {
                let t = i as f32 / n as f32 * TAU * turns;
                let k = (big - small) / small;
                let s = sc / (big - small + d);
                (cx + s * ((big - small) * t.cos() + d * (k * t + ph).cos()), cy + s * ((big - small) * t.sin() - d * (k * t + ph).sin()))
            }).collect()
        }
        2 => {
            let (p, q) = ((c.r.int(6) + 2) as f32, (c.r.int(5) + 1) as f32);
            let k = p / q;
            (0..n).map(|i| {
                let t = i as f32 / n as f32 * TAU * q;
                let r = sc * (k * t + ph).cos();
                (cx + r * t.cos(), cy + r * t.sin())
            }).collect()
        }
        _ => {
            let (a, b) = ((c.r.int(5) + 1) as f32, (c.r.int(5) + 2) as f32);
            let dl = c.r.range(0.0, PI);
            (0..n).map(|i| {
                let t = i as f32 / n as f32 * TAU;
                (cx + sc * 1.4 * (a * t + dl + ph).sin(), cy + sc * (b * t).sin())
            }).collect()
        }
    };
    let (a, b) = (c.p.ink[0], c.p.ink[2]);
    let parts = 8;
    let len = pts.len();
    for p in 0..parts {
        let lo = p * len / parts;
        let hi = ((p + 1) * len / parts).min(len - 1);
        c.s.line(&pts[lo..=hi], a.mix(b, p as f32 / parts as f32), 0.4, c.lw);
    }
}

fn gcd(a: u32, b: u32) -> u32 {
    if b == 0 { a.max(1) } else { gcd(b, a % b) }
}

/// Phyllotaxis: Punkte im goldenen Winkel wie in einer Sonnenblume.
fn phyllotaxis(c: &mut Ctx) {
    let n = c.count(900.0);
    let (cx, cy) = (c.w * c.r.range(0.25, 0.75), c.h * c.r.range(0.3, 0.7));
    let spread = c.h * c.r.range(0.012, 0.022);
    let golden = 137.507_77f32.to_radians() + c.r.range(-0.0015, 0.0015);
    let rot0 = c.t * 0.01;
    let mut buckets: Vec<Vec<(f32, f32)>> = vec![Vec::new(); 12];
    for i in 0..n {
        let r = spread * (i as f32).sqrt();
        let a = i as f32 * golden + rot0;
        let (x, y) = (cx + r * a.cos(), cy + r * a.sin());
        if x < -20.0 || y < -20.0 || x > c.w + 20.0 || y > c.h + 20.0 {
            continue;
        }
        let size = ((i as f32 / n as f32) * 4.0) as usize;
        buckets[size.min(3) * 3 + i % 3].push((x, y));
    }
    for (k, b) in buckets.iter().enumerate() {
        let size = (k / 3) as f32;
        c.s.dots(b, (1.0 + size * 1.2) * c.u, c.p.ink[k % 3], 0.3 + 0.05 * size, false);
    }
}

/// Kreispackung, große Kreise rekursiv mit inneren Ringen.
fn circle_packing(c: &mut Ctx) {
    let rmax = c.h * c.r.range(0.08, 0.16);
    let rmin = 3.0 * c.u;
    let gap = 3.0 * c.u;
    let mut circles: Vec<(f32, f32, f32)> = Vec::new();
    let tries = (3000.0 * c.k) as usize;
    for _ in 0..tries {
        let (x, y) = (c.r.range(0.0, c.w), c.r.range(0.0, c.h));
        let mut r = rmax;
        for &(ox, oy, or) in &circles {
            let d = ((x - ox).powi(2) + (y - oy).powi(2)).sqrt() - or - gap;
            r = r.min(d);
            if r < rmin {
                break;
            }
        }
        if r >= rmin {
            circles.push((x, y, r));
        }
        if circles.len() > (500.0 * c.k) as usize {
            break;
        }
    }
    let line = c.p.ink[1];
    let fill = c.ink();
    for &(x, y, r) in &circles {
        c.s.circle(x, y, r, line, 0.22, true);
        if r > 30.0 * c.u {
            let rings = (r / (9.0 * c.u)) as usize;
            for i in 1..rings.min(6) {
                c.s.circle(x, y, r * (1.0 - i as f32 / rings.min(6) as f32), line, 0.1, true);
            }
        } else if c.r.chance(0.3) {
            c.s.circle(x, y, r * 0.8, fill, 0.12, false);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_unique_and_every_category_used() {
        for (i, p) in ALL.iter().enumerate() {
            assert_eq!(find(p.key), Some(i));
        }
        for (i, cat) in Category::ALL.into_iter().enumerate() {
            // Die fünf ursprünglichen Kategorien haben je mindestens fünf
            // Muster, die Motivkategorien je mindestens drei.
            let min = if i < 5 { 5 } else { 3 };
            assert!(ALL.iter().filter(|p| p.cat == cat).count() >= min, "{cat:?}");
            assert_eq!(Category::parse(cat.key()), Some(cat));
        }
    }

    #[test]
    fn voronoi_cells_cover_sites() {
        let sites = [(10.0, 10.0), (90.0, 10.0), (50.0, 80.0)];
        let cells = voronoi_cells(&sites, 100.0, 100.0);
        assert_eq!(cells.len(), 3);
        for c in &cells {
            assert!(c.len() >= 3);
        }
    }

    #[test]
    fn gcd_works() {
        assert_eq!(gcd(12, 8), 4);
        assert_eq!(gcd(7, 3), 1);
    }
}
