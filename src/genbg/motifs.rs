//! Motivmuster für die Kategorien ab "Katholisch": Sie teilen sich wenige
//! Bausteine statt eigener Zeichenwege:
//!
//! - `Ink` sammelt Strecken, Ringe, Punkte und Flächen vieler Motive und gibt
//!   sie gebündelt an dieselben Szenen-Befehle wie alle übrigen Muster
//!   (`segments`, `dots`, `poly`) – wenige Zeichenbefehle statt einer je Motiv.
//! - Ein Motiv ist eine kleine Funktion in Einheitskoordinaten (etwa -1..1,
//!   y nach unten); `At` legt Mitte, Größe, Drehung und Spiegelung fest.
//! - `stamp` setzt Motive auf ein (gedrehtes) Gitter und weitet es, falls die
//!   Punkte sonst den Speicherdeckel der Szene sprengen würden.
//! - `hankin` erzeugt Sternmuster (islamische Ornamente, Parkettierungen) auf
//!   jeder Kachelung aus `tiles`; `fans` Schuppen und Fächer (Seigaiha, Art déco).
//!
//! Keine Bilder, keine Tabellen außer ein paar konstanten Linienzügen; alles
//! entsteht beim Zeichnen und ist danach wieder frei.

use std::f32::consts::{FRAC_1_SQRT_2, PI, TAU};

use super::{contours, rot, scatter, Ctx, Rgb, Seg};

// ================================================================ Bausteine

/// Lage eines Motivs: Mitte, Halbgröße in Pixeln, Drehung, gespiegelt.
#[derive(Clone, Copy)]
pub(super) struct At {
    x: f32,
    y: f32,
    s: f32,
    a: f32,
    flip: bool,
}

/// Bildkoordinaten unverändert (für frei gezeichnete Linien).
const ID: At = At { x: 0.0, y: 0.0, s: 1.0, a: 0.0, flip: false };

impl At {
    fn p(&self, q: (f32, f32)) -> (f32, f32) {
        let q = rot((if self.flip { -q.0 } else { q.0 } * self.s, q.1 * self.s), self.a);
        (self.x + q.0, self.y + q.1)
    }
}

/// Gesammelte Zeichenbefehle vieler Motive einer Farbe.
#[derive(Default)]
pub(super) struct Ink {
    segs: Vec<Seg>,
    rings: Vec<(f32, f32, f32)>,
    dots: Vec<(f32, f32, f32)>,
    fill: Vec<(f32, f32)>,
    /// Ende jeder Fläche in `fill`.
    ends: Vec<u32>,
}

type Motif = fn(&mut Ink, &At);

impl Ink {
    /// Punkte, die das in der Szene belegt.
    fn cost(&self) -> usize {
        self.segs.len() * 2 + self.rings.len() + self.dots.len() + self.fill.len()
    }
    fn seg(&mut self, p: (f32, f32), q: (f32, f32)) {
        self.segs.push((p.0, p.1, q.0, q.1));
    }
    /// Linienzug in Bildkoordinaten.
    fn path(&mut self, pts: &[(f32, f32)], closed: bool) {
        for w in pts.windows(2) {
            self.seg(w[0], w[1]);
        }
        if closed && pts.len() > 2 {
            self.seg(pts[pts.len() - 1], pts[0]);
        }
    }
    /// Offener Linienzug.
    fn pl(&mut self, at: &At, pts: &[(f32, f32)]) {
        let mut prev: Option<(f32, f32)> = None;
        for &q in pts {
            let p = at.p(q);
            if let Some(o) = prev {
                self.seg(o, p);
            }
            prev = Some(p);
        }
    }
    /// Geschlossener Linienzug.
    fn pg(&mut self, at: &At, pts: &[(f32, f32)]) {
        self.pl(at, pts);
        if pts.len() > 2 {
            let (a, b) = (at.p(pts[pts.len() - 1]), at.p(pts[0]));
            self.seg(a, b);
        }
    }
    /// Fläche (getönt, ohne Rand).
    fn area(&mut self, at: &At, pts: &[(f32, f32)]) {
        if pts.len() < 3 {
            return;
        }
        self.fill.extend(pts.iter().map(|&q| at.p(q)));
        self.ends.push(self.fill.len() as u32);
    }
    fn steps(at: &At, len: f32) -> usize {
        ((len * at.s / 5.0) as usize).clamp(3, 48)
    }
    /// Kreisbogen von a0 nach a1 (Radiant, im Uhrzeigersinn bei y nach unten).
    fn arc(&mut self, at: &At, cx: f32, cy: f32, r: f32, a0: f32, a1: f32) {
        let n = Self::steps(at, r * (a1 - a0).abs());
        let mut prev = at.p((cx + r * a0.cos(), cy + r * a0.sin()));
        for i in 1..=n {
            let t = a0 + (a1 - a0) * i as f32 / n as f32;
            let p = at.p((cx + r * t.cos(), cy + r * t.sin()));
            self.seg(prev, p);
            prev = p;
        }
    }
    /// Quadratische Bézierkurve p0 → p1 mit Kontrollpunkt k.
    fn quad(&mut self, at: &At, p0: (f32, f32), k: (f32, f32), p1: (f32, f32)) {
        let len = dist(p0, k) + dist(k, p1);
        let n = Self::steps(at, len).min(16);
        let mut prev = at.p(p0);
        for i in 1..=n {
            let p = at.p(qpt(p0, k, p1, i as f32 / n as f32));
            self.seg(prev, p);
            prev = p;
        }
    }
    fn ring(&mut self, at: &At, cx: f32, cy: f32, r: f32) {
        let p = at.p((cx, cy));
        self.rings.push((p.0, p.1, r * at.s));
    }
    fn dot(&mut self, at: &At, cx: f32, cy: f32, r: f32) {
        let p = at.p((cx, cy));
        self.dots.push((p.0, p.1, (r * at.s).max(1.0)));
    }
    /// `n` Strahlen zwischen den Radien r0 und r1, gleichmäßig über a0..a1.
    #[allow(clippy::too_many_arguments)]
    fn rays(&mut self, at: &At, cx: f32, cy: f32, r0: f32, r1: f32, n: usize, a0: f32, a1: f32) {
        for i in 0..n {
            let t = a0 + (a1 - a0) * (i as f32 + 0.5) / n as f32;
            let (c, s) = (t.cos(), t.sin());
            self.seg(at.p((cx + r0 * c, cy + r0 * s)), at.p((cx + r1 * c, cy + r1 * s)));
        }
    }
    /// Stern mit `n` Zacken (Außen-, Innenradius), eine Zacke nach oben.
    fn star(&mut self, at: &At, cx: f32, cy: f32, ro: f32, ri: f32, n: usize) {
        let pts = star_pts(cx, cy, ro, ri, n);
        self.pg(at, &pts);
    }
    /// Herz (Mitte, Halbgröße).
    fn heart(&mut self, at: &At, cx: f32, cy: f32, r: f32) {
        let pts: Vec<(f32, f32)> = (0..28).map(|i| {
            let t = i as f32 / 28.0 * TAU;
            let x = 16.0 * t.sin().powi(3);
            let y = 13.0 * t.cos() - 5.0 * (2.0 * t).cos() - 2.0 * (3.0 * t).cos() - (4.0 * t).cos();
            (cx + x / 17.0 * r, cy - y / 17.0 * r)
        }).collect();
        self.pg(at, &pts);
    }
    /// Spitzoval (Blatt, Blütenblatt, Kawung-Frucht) von p nach q; `b` = Bauch
    /// im Verhältnis zur Länge. Mit `fill` zusätzlich als getönte Fläche.
    fn lens(&mut self, at: &At, p: (f32, f32), q: (f32, f32), b: f32, fill: bool) {
        let (mx, my) = ((p.0 + q.0) * 0.5, (p.1 + q.1) * 0.5);
        let (dx, dy) = (q.0 - p.0, q.1 - p.1);
        let (k1, k2) = ((mx - dy * b, my + dx * b), (mx + dy * b, my - dx * b));
        self.quad(at, p, k1, q);
        self.quad(at, p, k2, q);
        if fill {
            let n = 8;
            let mut v: Vec<(f32, f32)> = (0..=n).map(|i| qpt(p, k1, q, i as f32 / n as f32)).collect();
            v.extend((1..n).rev().map(|i| qpt(p, k2, q, i as f32 / n as f32)));
            self.area(at, &v);
        }
    }
    /// Archimedische Spirale um (cx, cy) von Radius r nach innen, `turns`
    /// Umdrehungen, Start bei Winkel a0; `dir` = ±1 (Drehsinn).
    #[allow(clippy::too_many_arguments)]
    fn spiral(&mut self, at: &At, cx: f32, cy: f32, r: f32, turns: f32, a0: f32, dir: f32) {
        let n = Self::steps(at, r * turns * PI).clamp(8, 40);
        let mut prev = at.p((cx + r * a0.cos(), cy + r * a0.sin()));
        for i in 1..=n {
            let s = i as f32 / n as f32;
            let (t, rr) = (a0 + dir * s * turns * TAU, r * (1.0 - s * 0.85));
            let p = at.p((cx + rr * t.cos(), cy + rr * t.sin()));
            self.seg(prev, p);
            prev = p;
        }
    }

    /// An die Szene geben: Flächen zuerst (in `fill`), Linien, Ringe und Punkte darüber.
    fn flush(self, c: &mut Ctx, line: Rgb, a: f32, fill: (Rgb, f32)) {
        let mut s = 0;
        for &e in &self.ends {
            c.s.poly(&self.fill[s..e as usize], Some(fill), None);
            s = e as usize;
        }
        c.s.segments(&self.segs, line, a);
        for (mut v, ring) in [(self.rings, true), (self.dots, false)] {
            v.sort_unstable_by(|p, q| p.2.total_cmp(&q.2));
            let mut i = 0;
            let mut pts = Vec::new();
            while i < v.len() {
                let r = v[i].2.round();
                pts.clear();
                while i < v.len() && v[i].2.round() == r {
                    pts.push((v[i].0, v[i].1));
                    i += 1;
                }
                if r >= 1.0 {
                    c.s.dots(&pts, r, line, if ring { a } else { (a * 1.4).min(0.9) }, ring);
                }
            }
        }
    }
}

fn dist(p: (f32, f32), q: (f32, f32)) -> f32 {
    ((q.0 - p.0).powi(2) + (q.1 - p.1).powi(2)).sqrt()
}

fn qpt(p0: (f32, f32), k: (f32, f32), p1: (f32, f32), t: f32) -> (f32, f32) {
    let u = 1.0 - t;
    (u * u * p0.0 + 2.0 * u * t * k.0 + t * t * p1.0, u * u * p0.1 + 2.0 * u * t * k.1 + t * t * p1.1)
}

fn star_pts(cx: f32, cy: f32, ro: f32, ri: f32, n: usize) -> Vec<(f32, f32)> {
    (0..n * 2).map(|i| {
        let t = -PI / 2.0 + i as f32 * PI / n as f32;
        let r = if i % 2 == 0 { ro } else { ri };
        (cx + r * t.cos(), cy + r * t.sin())
    }).collect()
}

/// Mittelpunkte eines um die Bildmitte gedrehten Gitters (mit Spalte, Zeile):
/// Abstand dx, Zeilenabstand dy, jede zweite Zeile um `shift`·dx versetzt.
fn lattice(w: f32, h: f32, dx: f32, dy: f32, shift: f32, ang: f32, margin: f32) -> Vec<(f32, f32, i32, i32)> {
    let rad = (w * w + h * h).sqrt() * 0.5 + margin;
    let (ni, nj) = ((rad / dx).ceil() as i32 + 1, (rad / dy).ceil() as i32 + 1);
    let mut v = Vec::new();
    for j in -nj..=nj {
        for i in -ni..=ni {
            let lx = i as f32 * dx + if j % 2 != 0 { shift * dx } else { 0.0 };
            let p = rot((lx, j as f32 * dy), ang);
            let (x, y) = (w * 0.5 + p.0, h * 0.5 + p.1);
            if x > -margin && y > -margin && x < w + margin && y < h + margin {
                v.push((x, y, i, j));
            }
        }
    }
    v
}

/// Welches Motiv in welcher Zelle.
#[derive(Clone, Copy, PartialEq)]
enum Pick {
    /// Der Reihe nach (versetzt je Zeile).
    Cycle,
    /// Schachbrett aus dem ersten und zweiten Motiv.
    Checker,
    Random,
}

/// Motive auf einem Gitter. `size` = Halbgröße eines Motivs in Pixeln.
struct Stamp {
    dx: f32,
    dy: f32,
    shift: f32,
    ang: f32,
    size: f32,
    /// Zufällige Drehung je Motiv (± Radiant).
    spin: f32,
    /// Zufällige Größe je Motiv (± Anteil).
    vary: f32,
    /// Jede zweite Zeile gespiegelt.
    flip: bool,
    /// Anteil leerer Zellen.
    skip: f32,
    pick: Pick,
}

impl Stamp {
    fn grid(dx: f32, dy: f32, shift: f32, size: f32, pick: Pick) -> Stamp {
        Stamp { dx, dy, shift, ang: 0.0, size, spin: 0.0, vary: 0.0, flip: false, skip: 0.0, pick }
    }
}

fn stamp(c: &mut Ctx, st: &Stamp, motifs: &[Motif], ink: &mut Ink) {
    if motifs.is_empty() {
        return;
    }
    // Kosten eines Motivs messen; reicht der Speicherdeckel nicht, wird das
    // Gitter weiter (statt das Bild unten abzuschneiden).
    // Bögen bekommen mit der Größe mehr Stützpunkte: ein paar Runden schätzen.
    let room = c.s.budget.saturating_sub(c.s.pts.len() + ink.cost()) as f32 * 0.55;
    let mut grow = 1.0f32;
    for _ in 0..4 {
        let mut probe = Ink::default();
        for m in motifs {
            m(&mut probe, &At { x: 0.0, y: 0.0, s: st.size * grow * (1.0 + st.vary), a: 0.0, flip: false });
        }
        let per = probe.cost() as f32 / motifs.len() as f32;
        let margin = st.size * grow * 1.6;
        let cells = (c.w + 2.0 * margin) * (c.h + 2.0 * margin) / (st.dx * st.dy * grow * grow) * (1.0 - st.skip);
        let need = cells * per / room.max(1.0);
        if need <= 1.0 {
            break;
        }
        grow *= need.sqrt() * 1.05;
    }
    let (dx, dy, size) = (st.dx * grow, st.dy * grow, st.size * grow);
    let n = motifs.len();
    for (x, y, i, j) in lattice(c.w, c.h, dx, dy, st.shift, st.ang, size * 1.6) {
        if st.skip > 0.0 && c.r.chance(st.skip) {
            continue;
        }
        let k = match st.pick {
            Pick::Cycle => (i + j * 2).rem_euclid(n as i32) as usize,
            Pick::Checker => ((i + j).rem_euclid(2) as usize).min(n - 1),
            Pick::Random => c.r.int(n as u32) as usize,
        };
        let a = st.ang + if st.spin > 0.0 { c.r.range(-st.spin, st.spin) } else { 0.0 };
        let s = size * if st.vary > 0.0 { 1.0 + c.r.range(-st.vary, st.vary) } else { 1.0 };
        motifs[k](ink, &At { x, y, s, a, flip: st.flip && j % 2 != 0 });
    }
}

/// Freier Platz in der Szene (Punkte), mit Reserve.
fn room(c: &Ctx) -> f32 {
    c.s.budget.saturating_sub(c.s.pts.len()) as f32 * 0.55
}

/// Grundabstand: Seed-Bereich in Pixeln bei 1080p, mit dem Detailgrad dichter.
fn gap(c: &mut Ctx, lo: f32, hi: f32) -> f32 {
    c.r.range(lo, hi) * c.u.max(0.5) / c.k.sqrt()
}

/// Leichte Schräglage des ganzen Gitters (oft gerade).
fn tilt(c: &mut Ctx, p: f32) -> f32 {
    if c.r.chance(p) {
        *c.r.pick(&[PI / 4.0, -PI / 12.0, PI / 12.0, PI / 6.0])
    } else {
        0.0
    }
}

/// Kachelung (Vielecke um die Bildmitte, gedreht): 0 Quadrate, 1 Sechsecke,
/// 2 Dreiecke, 3 Achtecke und Quadrate (4.8.8). `s` = Kantenlänge.
fn tiles(kind: u32, s: f32, w: f32, h: f32, ang: f32) -> Vec<Vec<(f32, f32)>> {
    let poly = |x: f32, y: f32, n: usize, r: f32, a0: f32| -> Vec<(f32, f32)> {
        (0..n).map(|e| {
            let t = a0 + e as f32 * TAU / n as f32;
            let q = rot((r * t.cos(), r * t.sin()), ang);
            (x + q.0, y + q.1)
        }).collect()
    };
    let mut v = Vec::new();
    match kind {
        0 => {
            for (x, y, _, _) in lattice(w, h, s, s, 0.0, ang, s) {
                v.push(poly(x, y, 4, s * FRAC_1_SQRT_2, PI / 4.0));
            }
        }
        1 => {
            let r = s;
            for (x, y, _, _) in lattice(w, h, 3f32.sqrt() * r, 1.5 * r, 0.5, ang, r * 2.0) {
                v.push(poly(x, y, 6, r, PI / 6.0));
            }
        }
        2 => {
            let th = s * 0.866;
            let off = rot((s * 0.5, -th / 3.0), ang);
            let r = s / 3f32.sqrt();
            for (x, y, _, _) in lattice(w, h, s, th, 0.5, ang, s) {
                v.push(poly(x, y, 3, r, -PI / 2.0));
                v.push(poly(x + off.0, y + off.1, 3, r, PI / 2.0));
            }
        }
        _ => {
            let a = s * (1.0 + 2f32.sqrt());
            let ro = s / (2.0 * (PI / 8.0).sin());
            let off = rot((a * 0.5, a * 0.5), ang);
            for (x, y, _, _) in lattice(w, h, a, a, 0.0, ang, a) {
                v.push(poly(x, y, 8, ro, PI / 8.0));
                v.push(poly(x + off.0, y + off.1, 4, s * FRAC_1_SQRT_2, 0.0));
            }
        }
    }
    v
}

/// Sternmuster nach Hankin: aus jeder Kantenmitte zwei Strahlen im Winkel
/// `theta` zur Kante, bis sie die Strahlen der Nachbarkanten treffen. Gibt
/// die Strecken in `ink` aus und liefert die Rosette (Stern) des Vielecks.
fn hankin(poly: &[(f32, f32)], theta: f32, ink: &mut Ink) -> Vec<(f32, f32)> {
    let n = poly.len();
    let (cx, cy) = super::centroid(poly);
    let mid = |i: usize| ((poly[i].0 + poly[(i + 1) % n].0) * 0.5, (poly[i].1 + poly[(i + 1) % n].1) * 0.5);
    let dir = |i: usize| {
        let (p, q) = (poly[i], poly[(i + 1) % n]);
        let l = dist(p, q).max(1e-6);
        ((q.0 - p.0) / l, (q.1 - p.1) / l)
    };
    // Normale zur Mitte des Vielecks.
    let inward = |i: usize| {
        let (e, m) = (dir(i), mid(i));
        let nrm = (-e.1, e.0);
        if (cx - m.0) * nrm.0 + (cy - m.1) * nrm.1 >= 0.0 { nrm } else { (e.1, -e.0) }
    };
    let (ct, st) = (theta.cos(), theta.sin());
    let mut star = Vec::with_capacity(n * 2);
    for i in 0..n {
        let j = (i + 1) % n;
        let (m0, m1) = (mid(i), mid(j));
        let (e0, e1, n0, n1) = (dir(i), dir(j), inward(i), inward(j));
        let d0 = (ct * e0.0 + st * n0.0, ct * e0.1 + st * n0.1);
        let d1 = (-ct * e1.0 + st * n1.0, -ct * e1.1 + st * n1.1);
        // m0 + t·d0 = m1 + u·d1
        let den = d0.0 * d1.1 - d0.1 * d1.0;
        star.push(m0);
        if den.abs() < 1e-6 {
            continue;
        }
        let t = ((m1.0 - m0.0) * d1.1 - (m1.1 - m0.1) * d1.0) / den;
        if !(0.0..=dist(m0, m1) * 4.0).contains(&t) {
            continue;
        }
        let p = (m0.0 + t * d0.0, m0.1 + t * d0.1);
        ink.seg(m0, p);
        ink.seg(m1, p);
        star.push(p);
    }
    star
}

/// Kachelweite so wählen, dass die Strecken in den Speicherdeckel passen.
fn fit_tiles(c: &Ctx, kind: u32, s: f32, per_tile: f32) -> f32 {
    let area = match kind {
        0 => s * s,
        1 => 2.598 * s * s,
        2 => 0.433 * s * s,
        _ => 2.0 * s * s * (1.0 + 2f32.sqrt()).powi(2) / 2.0,
    };
    let need = (c.w + 4.0 * s) * (c.h + 4.0 * s) / area * per_tile;
    let room = c.s.budget.saturating_sub(c.s.pts.len()) as f32 * 0.55;
    s * (need / room.max(1.0)).max(1.0).sqrt()
}

/// Schuppen/Fächer in versetzten Reihen (Seigaiha, Art déco). Jede Reihe
/// verdeckt die obere: zuerst eine Scheibe in der Grundfarbe, dann Ringe
/// und/oder Strahlen.
fn fans(c: &mut Ctx, r: f32, rings: usize, rays: usize, tint: f32) {
    let per = (rings + 1 + rays * 2) as f32;
    let r = r * ((c.w + 4.0 * r) * (c.h + 4.0 * r) / (r * r) * per / room(c)).max(1.0).sqrt();
    let (line, acc) = (c.p.ink[1], c.p.ink[0]);
    let a = c.r.range(0.22, 0.34);
    let (dx, dy) = (2.0 * r, r * 0.5);
    let rows = (c.h / dy).ceil() as i32 + 3;
    let cols = (c.w / dx).ceil() as i32 + 2;
    for j in -1..rows {
        let y = j as f32 * dy;
        let mut ink = Ink::default();
        for i in -1..cols {
            let x = i as f32 * dx + if j % 2 != 0 { r } else { 0.0 };
            c.s.circle(x, y, r, acc, tint, false);
            let at = At { x, y, s: r, a: 0.0, flip: false };
            for k in 0..rings {
                ink.ring(&at, 0.0, 0.0, 1.0 - k as f32 / rings as f32 * 0.85);
            }
            if rays > 0 {
                ink.rays(&at, 0.0, 0.0, 0.25, 0.92, rays, PI, TAU);
            }
        }
        ink.flush(c, line, a, (acc, 0.0));
    }
}

// ================================================================ Motive

const CROSS_OUTLINE: [(f32, f32); 12] = [(-0.08, -1.0), (0.08, -1.0), (0.08, -0.48), (0.5, -0.48), (0.5, -0.32), (0.08, -0.32), (0.08, 1.0), (-0.08, 1.0), (-0.08, -0.32), (-0.5, -0.32), (-0.5, -0.48), (-0.08, -0.48)];

/// Lateinisches Kreuz (Linien).
fn m_cross(k: &mut Ink, a: &At) {
    k.pl(a, &[(0.0, -1.0), (0.0, 1.0)]);
    k.pl(a, &[(-0.55, -0.4), (0.55, -0.4)]);
}

fn m_cross_outline(k: &mut Ink, a: &At) {
    k.pg(a, &CROSS_OUTLINE);
}

fn m_point(k: &mut Ink, a: &At) {
    k.dot(a, 0.0, 0.0, 0.08);
}

fn m_greek(k: &mut Ink, a: &At) {
    k.pl(a, &[(0.0, -0.35), (0.0, 0.35)]);
    k.pl(a, &[(-0.35, 0.0), (0.35, 0.0)]);
}

/// Christusmonogramm (Chi-Rho).
fn m_chi_rho(k: &mut Ink, a: &At) {
    k.pl(a, &[(0.0, -1.0), (0.0, 1.0)]);
    k.arc(a, 0.0, -0.69, 0.31, -PI / 2.0, PI / 2.0);
    k.pl(a, &[(-0.6, -0.45), (0.6, 0.75)]);
    k.pl(a, &[(0.6, -0.45), (-0.6, 0.75)]);
}

fn m_chi_rho_ring(k: &mut Ink, a: &At) {
    m_chi_rho(k, a);
    k.ring(a, 0.0, 0.0, 1.3);
}

/// Heiligstes Herz: Herz mit Kreuz darüber und feinem Strahlenkranz.
fn m_sacred_heart(k: &mut Ink, a: &At) {
    k.heart(a, 0.0, 0.2, 0.72);
    k.pl(a, &[(0.0, -0.45), (0.0, -1.05)]);
    k.pl(a, &[(-0.2, -0.84), (0.2, -0.84)]);
    k.rays(a, 0.0, 0.15, 1.0, 1.2, 9, -PI * 0.95, -PI * 0.05);
}

/// Marianisches Monogramm: M mit Kreuz, Kranz aus zwölf Sternen.
fn m_marian(k: &mut Ink, a: &At) {
    k.pl(a, &[(-0.5, 0.45), (-0.5, -0.35), (0.0, 0.2), (0.5, -0.35), (0.5, 0.45)]);
    k.pl(a, &[(0.0, 0.2), (0.0, -0.75)]);
    k.pl(a, &[(-0.22, -0.55), (0.22, -0.55)]);
    let big = a.s * 0.09 > 3.0;
    for i in 0..12 {
        let t = i as f32 / 12.0 * TAU - PI / 2.0;
        let (x, y) = (1.05 * t.cos(), 1.05 * t.sin());
        if big {
            k.star(a, x, y, 0.09, 0.04, 5);
        } else {
            k.dot(a, x, y, 0.045);
        }
    }
}

/// Eucharistie: Hostie mit Kreuz, Strahlenkranz (wie eine Monstranz).
fn m_host(k: &mut Ink, a: &At) {
    k.ring(a, 0.0, 0.0, 0.5);
    k.ring(a, 0.0, 0.0, 0.42);
    k.pl(a, &[(0.0, -0.28), (0.0, 0.28)]);
    k.pl(a, &[(-0.2, -0.08), (0.2, -0.08)]);
    k.rays(a, 0.0, 0.0, 0.62, 1.0, 12, 0.0, TAU);
    k.rays(a, 0.0, 0.0, 0.62, 0.8, 12, PI / 12.0, TAU + PI / 12.0);
}

/// Ichthys (Christusfisch): zwei Bögen, die sich am Schwanz kreuzen.
fn m_fish(k: &mut Ink, a: &At) {
    k.quad(a, (-1.0, 0.0), (0.0, -0.9), (0.95, 0.42));
    k.quad(a, (-1.0, 0.0), (0.0, 0.9), (0.95, -0.42));
}

/// Fliegende Taube mit Ölzweig im Schnabel.
fn m_dove(k: &mut Ink, a: &At) {
    const DOVE: [(f32, f32); 16] = [(-1.0, -0.05), (-0.82, -0.22), (-0.6, -0.2), (-0.35, -0.05), (-0.12, -0.72), (0.22, -1.0), (0.14, -0.52), (0.32, -0.14), (0.72, -0.12), (1.0, -0.32), (0.9, 0.04), (1.0, 0.26), (0.62, 0.16), (0.2, 0.3), (-0.4, 0.16), (-0.76, 0.02)];
    k.pg(a, &DOVE);
    k.dot(a, -0.74, -0.12, 0.03);
    k.quad(a, (-1.0, -0.02), (-1.12, 0.12), (-1.08, 0.32));
    k.lens(a, (-1.06, 0.12), (-1.3, 0.2), 0.3, false);
    k.lens(a, (-1.08, 0.25), (-0.9, 0.42), 0.3, false);
}

/// Ölzweig: geschwungener Stiel, wechselständige Blätter, zwei Oliven.
fn m_olive(k: &mut Ink, a: &At) {
    let (p0, kk, p1) = ((-0.9, 0.6), (0.0, 0.15), (0.9, -0.6));
    k.quad(a, p0, kk, p1);
    for (i, t) in [0.18f32, 0.34, 0.5, 0.66, 0.82].iter().enumerate() {
        let p = qpt(p0, kk, p1, *t);
        let q = qpt(p0, kk, p1, t + 0.02);
        let ang = (q.1 - p.1).atan2(q.0 - p.0) + if i % 2 == 0 { -0.9 } else { 0.9 };
        k.lens(a, p, (p.0 + 0.42 * ang.cos(), p.1 + 0.42 * ang.sin()), 0.22, false);
    }
    k.lens(a, p1, (1.2, -0.82), 0.22, false);
    k.ring(a, -0.2, 0.52, 0.09);
    k.ring(a, 0.3, 0.2, 0.09);
}

/// Kreuz mit Knospen (Kleeblattkreuz).
fn m_budded(k: &mut Ink, a: &At) {
    k.pl(a, &[(0.0, -0.78), (0.0, 0.78)]);
    k.pl(a, &[(-0.78, 0.0), (0.78, 0.0)]);
    for (x, y) in [(0.0, -1.0), (0.0, 1.0), (-1.0, 0.0), (1.0, 0.0)] {
        k.ring(a, x * 0.92, y * 0.92, 0.14);
    }
}

/// Keltisches Kreuz: lateinisches Kreuz mit Ring.
fn m_celtic(k: &mut Ink, a: &At) {
    m_cross_outline(k, a);
    k.ring(a, 0.0, -0.4, 0.42);
}

/// Krückenkreuz (T-Enden), dazu vier kleine Kreuze.
fn m_potent(k: &mut Ink, a: &At) {
    k.pl(a, &[(0.0, -0.7), (0.0, 0.7)]);
    k.pl(a, &[(-0.7, 0.0), (0.7, 0.0)]);
    for (x, y) in [(0.0, -0.7), (0.0, 0.7)] {
        k.pl(a, &[(x - 0.25, y), (x + 0.25, y)]);
    }
    for (x, y) in [(-0.7, 0.0), (0.7, 0.0)] {
        k.pl(a, &[(x, y - 0.25), (x, y + 0.25)]);
    }
    for (x, y) in [(-0.45, -0.45), (0.45, -0.45), (-0.45, 0.45), (0.45, 0.45)] {
        k.pl(a, &[(x - 0.1, y), (x + 0.1, y)]);
        k.pl(a, &[(x, y - 0.1), (x, y + 0.1)]);
    }
}

/// Lotosblüte: Blätter in zwei Lagen über einer Wasserlinie.
fn m_lotus(k: &mut Ink, a: &At) {
    let base = (0.0, 0.55);
    for i in 0..7 {
        let t = -PI / 2.0 + (i as f32 - 3.0) * 0.36;
        let l = 1.25 - (i as f32 - 3.0).abs() * 0.12;
        k.lens(a, base, (base.0 + l * t.cos(), base.1 + l * t.sin()), 0.2, false);
    }
    for i in 0..3 {
        let t = -PI / 2.0 + (i as f32 - 1.0) * 0.4;
        k.lens(a, base, (base.0 + 0.7 * t.cos(), base.1 + 0.7 * t.sin()), 0.24, false);
    }
    k.arc(a, 0.0, -0.7, 1.4, PI * 0.35, PI * 0.65);
}

fn m_dot_small(k: &mut Ink, a: &At) {
    k.dot(a, 0.0, 0.0, 0.05);
}

/// Kawung: vier Früchte zur Mitte, mit Kernen.
fn m_kawung(k: &mut Ink, a: &At) {
    for i in 0..4 {
        let t = PI / 4.0 + i as f32 * PI / 2.0;
        let (c, s) = (t.cos(), t.sin());
        k.lens(a, (0.1 * c, 0.1 * s), (1.32 * c, 1.32 * s), 0.34, true);
        k.dot(a, 0.86 * c, 0.86 * s, 0.07);
    }
    k.ring(a, 0.0, 0.0, 0.12);
}

/// Parang: Band mit zwei S-Klingen und Rautenpunkt (Mlinjon) zwischen den Bändern.
fn m_parang(k: &mut Ink, a: &At) {
    k.pl(a, &[(-1.2, -1.0), (1.2, -1.0)]);
    k.pl(a, &[(-1.2, 1.0), (1.2, 1.0)]);
    k.quad(a, (-1.2, -1.0), (0.0, -1.0), (0.0, 0.0));
    k.quad(a, (0.0, 0.0), (0.0, 1.0), (1.2, 1.0));
    k.quad(a, (-0.75, -1.0), (0.3, -0.9), (0.3, -0.1));
    k.quad(a, (-0.3, 0.1), (-0.3, 0.9), (0.75, 1.0));
    k.pg(a, &[(0.0, 1.22), (0.14, 1.36), (0.0, 1.5), (-0.14, 1.36)]);
}

/// Ceplok: achtblättrige Sternblüte, Viertelkreise in den Ecken.
fn m_ceplok(k: &mut Ink, a: &At) {
    for i in 0..8 {
        let t = i as f32 * PI / 4.0;
        let l = if i % 2 == 0 { 0.8 } else { 0.55 };
        k.lens(a, (0.18 * t.cos(), 0.18 * t.sin()), (l * t.cos(), l * t.sin()), 0.28, i % 2 == 0);
    }
    k.ring(a, 0.0, 0.0, 0.16);
    k.dot(a, 0.0, 0.0, 0.05);
    for (i, (x, y)) in [(1.0f32, 1.0f32), (-1.0, 1.0), (-1.0, -1.0), (1.0, -1.0)].iter().enumerate() {
        let a0 = PI + i as f32 * PI / 2.0;
        k.arc(a, *x, *y, 0.38, a0, a0 + PI / 2.0);
    }
}

/// Chinesische Glückswolke (Xiangyun): zwei Spiralen und ein Schweif.
fn m_cloud(k: &mut Ink, a: &At) {
    k.spiral(a, -0.35, -0.1, 0.42, 1.2, PI / 2.0, 1.0);
    k.spiral(a, 0.32, -0.25, 0.3, 1.1, PI / 2.0, -1.0);
    k.quad(a, (-0.35, 0.32), (0.0, 0.42), (0.32, 0.05));
    k.quad(a, (-0.35, 0.32), (0.3, 0.6), (1.1, 0.35));
    k.quad(a, (-0.35, 0.32), (-0.9, 0.36), (-1.1, 0.1));
}

/// Huiwen (回): eckige Spirale.
fn m_fret(k: &mut Ink, a: &At) {
    k.pl(a, &[(-1.0, 1.0), (-1.0, -1.0), (1.0, -1.0), (1.0, 0.6), (-0.6, 0.6), (-0.6, -0.6), (0.6, -0.6), (0.6, 0.2), (-0.2, 0.2), (-0.2, -0.2), (0.2, -0.2)]);
}

/// Chinesische Münze: Kreis mit quadratischem Loch.
fn m_coin(k: &mut Ink, a: &At) {
    k.ring(a, 0.0, 0.0, 1.0);
    k.ring(a, 0.0, 0.0, 0.86);
    k.pg(a, &[(-0.25, -0.25), (0.25, -0.25), (0.25, 0.25), (-0.25, 0.25)]);
}

fn leaf(k: &mut Ink, a: &At, b: f32, veins: usize) {
    k.lens(a, (0.0, 1.0), (0.0, -1.0), b, false);
    k.pl(a, &[(0.0, 1.25), (0.0, -0.8)]);
    for i in 1..=veins {
        let y = 0.75 - i as f32 * 1.5 / (veins + 1) as f32;
        let w = b * 1.6 * (1.0 - y * y).sqrt();
        k.pl(a, &[(0.0, y), (-w, y - 0.3)]);
        k.pl(a, &[(0.0, y), (w, y - 0.3)]);
    }
}

fn m_leaf(k: &mut Ink, a: &At) {
    leaf(k, a, 0.3, 3);
}

fn m_leaf_round(k: &mut Ink, a: &At) {
    leaf(k, a, 0.48, 2);
}

fn m_leaf_long(k: &mut Ink, a: &At) {
    leaf(k, a, 0.16, 0);
}

/// Ginkgo: Fächerblatt.
fn m_ginkgo(k: &mut Ink, a: &At) {
    k.pl(a, &[(0.0, 1.0), (0.0, 0.2)]);
    k.quad(a, (0.0, 0.2), (-0.9, -0.1), (-0.8, -0.8));
    k.quad(a, (0.0, 0.2), (0.9, -0.1), (0.8, -0.8));
    k.quad(a, (-0.8, -0.8), (-0.3, -1.05), (0.0, -0.75));
    k.quad(a, (0.0, -0.75), (0.3, -1.05), (0.8, -0.8));
    k.rays(a, 0.0, 0.2, 0.15, 0.85, 5, -PI * 0.8, -PI * 0.2);
}

/// Blüte mit fünf Blättern.
fn m_flower5(k: &mut Ink, a: &At) {
    for i in 0..5 {
        let t = -PI / 2.0 + i as f32 * TAU / 5.0;
        k.lens(a, (0.12 * t.cos(), 0.12 * t.sin()), (t.cos(), t.sin()), 0.38, false);
    }
    k.ring(a, 0.0, 0.0, 0.14);
}

/// Margerite: acht schmale Blätter.
fn m_daisy(k: &mut Ink, a: &At) {
    for i in 0..8 {
        let t = i as f32 * TAU / 8.0;
        k.lens(a, (0.2 * t.cos(), 0.2 * t.sin()), (0.95 * t.cos(), 0.95 * t.sin()), 0.2, false);
    }
    k.dot(a, 0.0, 0.0, 0.14);
}

/// Knospe am Stiel.
fn m_bud(k: &mut Ink, a: &At) {
    k.quad(a, (0.0, 1.0), (0.2, 0.3), (0.0, -0.2));
    k.lens(a, (0.0, -0.2), (0.0, -0.95), 0.32, false);
    k.lens(a, (0.08, 0.45), (0.55, 0.15), 0.3, false);
}

/// Jakobsmuschel: Fächer mit Rippen.
fn m_scallop(k: &mut Ink, a: &At) {
    k.arc(a, 0.0, 0.6, 1.4, -PI * 0.82, -PI * 0.18);
    k.pl(a, &[(-1.15, -0.2), (0.0, 0.6), (1.15, -0.2)]);
    k.rays(a, 0.0, 0.6, 0.1, 1.36, 9, -PI * 0.82, -PI * 0.18);
    k.pl(a, &[(-0.3, 0.6), (-0.25, 0.85), (0.25, 0.85), (0.3, 0.6)]);
}

/// Nautilus: logarithmische Spirale mit Kammern.
fn m_nautilus(k: &mut Ink, a: &At) {
    let b = 0.18f32;
    let n = 56;
    let pt = |t: f32| {
        let r = 0.08 * (b * t).exp();
        (r * t.cos() - 0.1, r * t.sin())
    };
    let tmax = (1.0f32 / 0.08).ln() / b;
    let pts: Vec<(f32, f32)> = (0..=n).map(|i| pt(tmax * i as f32 / n as f32)).collect();
    k.pl(a, &pts);
    for i in 1..8 {
        let t = tmax * (0.4 + 0.6 * i as f32 / 8.0);
        let p = pt(t);
        let q = pt(t - TAU);
        k.quad(a, p, ((p.0 + q.0) * 0.5 + 0.08, (p.1 + q.1) * 0.5), q);
    }
}

/// Seestern mit fünf Armen.
fn m_starfish(k: &mut Ink, a: &At) {
    k.star(a, 0.0, 0.0, 1.0, 0.42, 5);
    k.star(a, 0.0, 0.0, 0.55, 0.22, 5);
}

/// Mondsichel.
fn m_moon(k: &mut Ink, a: &At) {
    k.arc(a, 0.0, 0.0, 0.8, PI * 0.3, PI * 1.7);
    k.quad(a, (0.8 * (PI * 0.3).cos(), 0.8 * (PI * 0.3).sin()), (-0.15, 0.0), (0.8 * (PI * 1.7).cos(), 0.8 * (PI * 1.7).sin()));
}

/// Sonne: Scheibe und Strahlen.
fn m_sun(k: &mut Ink, a: &At) {
    k.ring(a, 0.0, 0.0, 0.42);
    k.rays(a, 0.0, 0.0, 0.58, 1.0, 12, 0.0, TAU);
}

/// Stern mit fünf Zacken.
fn m_star5(k: &mut Ink, a: &At) {
    k.star(a, 0.0, 0.0, 0.9, 0.38, 5);
}

/// Funkelstern (vier Zacken).
fn m_star4(k: &mut Ink, a: &At) {
    k.star(a, 0.0, 0.0, 0.8, 0.18, 4);
}

/// Art-déco-Bogen: verschachtelte Bögen auf Pfeilern, Strahlen im innersten.
fn m_deco_arch(k: &mut Ink, a: &At) {
    for (i, r) in [1.0f32, 0.8, 0.6].iter().enumerate() {
        k.arc(a, 0.0, 0.0, *r, PI, TAU);
        k.pl(a, &[(-r, 0.0), (-r, 1.6 - i as f32 * 0.1)]);
        k.pl(a, &[(*r, 0.0), (*r, 1.6 - i as f32 * 0.1)]);
    }
    k.rays(a, 0.0, 0.0, 0.1, 0.45, 7, PI, TAU);
    k.pl(a, &[(-1.0, 1.6), (1.0, 1.6)]);
}

/// Arkade: Rundbogen auf zwei Säulen mit Kapitell und Basis.
fn m_bay(k: &mut Ink, a: &At) {
    k.arc(a, 0.0, -0.2, 0.78, PI, TAU);
    k.arc(a, 0.0, -0.2, 0.66, PI, TAU);
    for x in [-0.84f32, 0.84] {
        k.pl(a, &[(x - 0.08, -0.12), (x - 0.08, 1.3)]);
        k.pl(a, &[(x + 0.08, -0.12), (x + 0.08, 1.3)]);
        k.pl(a, &[(x - 0.16, -0.12), (x + 0.16, -0.12)]);
        k.pl(a, &[(x - 0.16, 1.3), (x + 0.16, 1.3)]);
    }
    k.pl(a, &[(-1.0, -1.05), (1.0, -1.05)]);
    k.pl(a, &[(-1.0, -1.15), (1.0, -1.15)]);
    k.pg(a, &[(-0.06, -1.0), (0.06, -1.0), (0.04, -0.86), (-0.04, -0.86)]);
}

/// Bauhaus-Kleinkomposition: Kreis, Quadrat und Dreieck überlagert.
fn m_trio(k: &mut Ink, a: &At) {
    k.ring(a, -0.25, -0.2, 0.55);
    k.pg(a, &[(-0.1, -0.1), (0.8, -0.1), (0.8, 0.8), (-0.1, 0.8)]);
    k.pg(a, &[(-0.9, 0.8), (-0.35, -0.2), (0.2, 0.8)]);
}

fn m_trio2(k: &mut Ink, a: &At) {
    k.pg(a, &[(-0.8, -0.8), (0.3, -0.8), (0.3, 0.3), (-0.8, 0.3)]);
    k.ring(a, 0.3, 0.3, 0.5);
    k.pl(a, &[(-0.8, 0.85), (0.9, -0.85)]);
}

fn m_trio3(k: &mut Ink, a: &At) {
    k.pg(a, &[(0.0, -0.9), (0.9, 0.7), (-0.9, 0.7)]);
    k.ring(a, 0.0, 0.25, 0.32);
    k.pl(a, &[(-1.0, 0.85), (1.0, 0.85)]);
}

// ================================================================ Muster
// A. Spirituell & religiös

/// Katholisch, minimalistisch: feine lateinische Kreuze mit Punkten dazwischen.
pub(super) fn latin_cross(c: &mut Ctx) {
    let g = gap(c, 70.0, 120.0);
    let brick = c.r.chance(0.6);
    let st = Stamp { ang: tilt(c, 0.15), ..Stamp::grid(g, g * c.r.range(0.95, 1.2), if brick { 0.5 } else { 0.0 }, g * c.r.range(0.18, 0.26), Pick::Checker) };
    let cross: Motif = if c.r.chance(0.5) { m_cross_outline } else { m_cross };
    let mut ink = Ink::default();
    stamp(c, &st, &[cross, m_point], &mut ink);
    let (line, a) = (c.p.ink[1], c.r.range(0.14, 0.24));
    ink.flush(c, line, a, (line, 0.0));
}

/// Katholisch, minimalistisch: Chi-Rho-Monogramme, dazwischen kleine griechische Kreuze.
pub(super) fn chi_rho(c: &mut Ctx) {
    let g = gap(c, 110.0, 170.0);
    let ringed = c.r.chance(0.5);
    let st = Stamp::grid(g, g * 0.866, 0.5, g * c.r.range(0.16, 0.24), Pick::Checker);
    let mono: Motif = if ringed { m_chi_rho_ring } else { m_chi_rho };
    let mut ink = Ink::default();
    stamp(c, &st, &[mono, m_greek], &mut ink);
    let (line, a) = (c.p.ink[1], c.r.range(0.14, 0.22));
    ink.flush(c, line, a, (line, 0.0));
}

/// Katholisch, traditionell: Rosenkränze als Girlanden – Gesätze aus zehn
/// Perlen, dazwischen eine größere, unten ein Medaillon mit Kreuz.
pub(super) fn rosary(c: &mut Ctx) {
    let span = c.r.range(300.0, 460.0) * c.u.max(0.5);
    let rows_gap = gap(c, 230.0, 340.0);
    let sag = rows_gap * c.r.range(0.22, 0.36);
    let bead = c.r.range(2.2, 3.2) * c.u.max(0.6);
    let step = bead * c.r.range(3.4, 4.2);
    let cross = c.r.range(12.0, 18.0) * c.u.max(0.6);
    let mut thread = Ink::default();
    let mut beads = Ink::default();
    let rows = (c.h / rows_gap).ceil() as i32 + 1;
    let cols = (c.w / span).ceil() as i32 + 1;
    for j in 0..rows {
        let y0 = (j as f32 - 0.25) * rows_gap;
        let off = if j % 2 != 0 { span * 0.5 } else { 0.0 };
        for i in -1..cols {
            let x0 = i as f32 * span + off;
            let pts: Vec<(f32, f32)> = (0..=32).map(|q| {
                let s = q as f32 / 32.0;
                (x0 + span * s, y0 + sag * 4.0 * s * (1.0 - s))
            }).collect();
            thread.path(&pts, false);
            let (mut acc, mut next, mut slot) = (0.0f32, step * 0.5, 0usize);
            for w in pts.windows(2) {
                let l = dist(w[0], w[1]);
                while next <= acc + l {
                    let t = (next - acc) / l.max(1e-3);
                    let p = (w[0].0 + (w[1].0 - w[0].0) * t, w[0].1 + (w[1].1 - w[0].1) * t);
                    if slot % 11 == 10 {
                        beads.rings.push((p.0, p.1, bead * 1.7));
                        beads.dots.push((p.0, p.1, bead * 0.8));
                    } else {
                        beads.dots.push((p.0, p.1, bead));
                    }
                    slot += 1;
                    next += step;
                }
                acc += l;
            }
            if (i + j).rem_euclid(2) == 0 {
                let (px, py) = (x0 + span * 0.5, y0 + sag);
                let medal = bead * 2.2;
                beads.rings.push((px, py + step + medal, medal));
                thread.seg((px, py), (px, py + step));
                thread.seg((px, py + step + 2.0 * medal), (px, py + step * 2.5 + 2.0 * medal));
                let at = At { x: px, y: py + step * 2.5 + 2.0 * medal + cross, s: cross, a: 0.0, flip: false };
                m_cross(&mut beads, &at);
            }
        }
    }
    let line = c.p.ink[1];
    let (at, ab) = (c.r.range(0.08, 0.12), c.r.range(0.2, 0.3));
    thread.flush(c, line, at, (line, 0.0));
    beads.flush(c, line, ab, (line, 0.0));
}

/// Katholisch, traditionell: Heiligstes Herz, Marienmonogramm, Hostie und
/// Kreuz im Wechsel – klein und zurückhaltend.
pub(super) fn sacred_motifs(c: &mut Ctx) {
    let g = gap(c, 150.0, 220.0);
    let st = Stamp::grid(g, g * 0.866, 0.5, g * c.r.range(0.2, 0.26), Pick::Cycle);
    let mut ink = Ink::default();
    stamp(c, &st, &[m_sacred_heart, m_marian, m_host, m_cross_outline], &mut ink);
    let (line, a) = (c.p.ink[1], c.r.range(0.15, 0.24));
    ink.flush(c, line, a, (line, 0.0));
}

/// Christlich: Ichthys-Fische in Reihen (abwechselnd gespiegelt), kleine Kreuze.
pub(super) fn ichthys(c: &mut Ctx) {
    let g = gap(c, 90.0, 140.0);
    let st = Stamp { flip: true, ..Stamp::grid(g, g * 0.7, 0.5, g * c.r.range(0.26, 0.34), Pick::Checker) };
    let mut ink = Ink::default();
    stamp(c, &st, &[m_fish, m_greek], &mut ink);
    let (line, a) = (c.p.ink[1], c.r.range(0.16, 0.26));
    ink.flush(c, line, a, (line, 0.0));
}

/// Christlich: Tauben und Ölzweige.
pub(super) fn dove_olive(c: &mut Ctx) {
    let g = gap(c, 150.0, 210.0);
    let st = Stamp { flip: true, spin: 0.15, ..Stamp::grid(g, g * 0.75, 0.5, g * c.r.range(0.24, 0.3), Pick::Checker) };
    let mut ink = Ink::default();
    stamp(c, &st, &[m_dove, m_olive], &mut ink);
    let (line, a) = (c.p.ink[1], c.r.range(0.16, 0.24));
    ink.flush(c, line, a, (line, 0.0));
}

/// Christlich: verzierte Kreuze (Knospen-, keltisches, Krückenkreuz) mit
/// feinem Rautennetz wie auf alten Buchseiten.
pub(super) fn cross_ornament(c: &mut Ctx) {
    let g = gap(c, 120.0, 180.0);
    let kind: Motif = *c.r.pick(&[m_budded as Motif, m_celtic, m_potent]);
    let st = Stamp::grid(g, g, 0.5, g * c.r.range(0.18, 0.24), Pick::Checker);
    let mut ink = Ink::default();
    stamp(c, &st, &[kind, m_point], &mut ink);
    let mut net = Ink::default();
    if c.r.chance(0.6) {
        // Rautennetz durch die Zwischenräume.
        let d = (c.w * c.w + c.h * c.h).sqrt();
        let n = (d / g) as i32 + 2;
        for k in -n..=n {
            let o = k as f32 * g * FRAC_1_SQRT_2;
            for ang in [PI / 4.0, -PI / 4.0] {
                let (p, q) = (rot((-d, o), ang), rot((d, o), ang));
                net.seg((c.w * 0.5 + p.0, c.h * 0.5 + p.1), (c.w * 0.5 + q.0, c.h * 0.5 + q.1));
            }
        }
    }
    let line = c.p.ink[1];
    let a = c.r.range(0.16, 0.24);
    net.flush(c, line, 0.05, (line, 0.0));
    ink.flush(c, line, a, (line, 0.0));
}

/// Islamisch: Achtstern-Muster (Hankin auf 4.8.8 oder Quadraten), Sterne getönt.
pub(super) fn girih(c: &mut Ctx) {
    let kind = if c.r.chance(0.6) { 3 } else { 0 };
    let theta = if kind == 3 { *c.r.pick(&[62.0f32, 67.5]) } else { *c.r.pick(&[56.0f32, 60.0, 67.5]) }.to_radians();
    star_tiling(c, kind, theta, (40.0, 70.0));
}

/// Islamisch: Sechs- und Zwölfstern-Muster (Hankin auf Sechsecken oder Dreiecken).
pub(super) fn hex_star(c: &mut Ctx) {
    let kind = if c.r.chance(0.65) { 1 } else { 2 };
    let theta = if kind == 1 { *c.r.pick(&[50.0f32, 60.0, 70.0]) } else { *c.r.pick(&[25.0f32, 30.0, 40.0]) }.to_radians();
    star_tiling(c, kind, theta, if kind == 1 { (45.0, 80.0) } else { (70.0, 120.0) });
}

/// Gemeinsam für Stern-Parkettierungen: Kacheln, Hankin-Linien, getönte Rosetten.
fn star_tiling(c: &mut Ctx, kind: u32, theta: f32, size: (f32, f32)) {
    let s = gap(c, size.0, size.1);
    let ang = tilt(c, 0.2);
    let sides = [4.0, 6.0, 3.0, 6.0][kind as usize];
    let s = fit_tiles(c, kind, s, sides * 7.0);
    let cells = tiles(kind, s, c.w, c.h, ang);
    let edges = c.r.chance(0.5);
    let mut lines = Ink::default();
    let mut grid = Ink::default();
    let mut stars = Ink::default();
    let tint_big = c.r.chance(0.6);
    for cell in &cells {
        let star = hankin(cell, theta, &mut lines);
        if edges {
            grid.pg(&ID, cell);
        }
        if (cell.len() >= 6) == tint_big && star.len() >= 6 {
            stars.area(&ID, &star);
        }
    }
    let (line, acc) = (c.p.ink[1], c.p.ink[0]);
    let a = c.r.range(0.22, 0.34);
    let tint = c.r.range(0.05, 0.1);
    stars.flush(c, line, 0.0, (acc, tint));
    grid.flush(c, line, 0.06, (line, 0.0));
    lines.flush(c, line, a, (line, 0.0));
}

/// Islamisch: Arabeske – zwei verschlungene Ranken, Spiralen in den Bögen,
/// Palmettenblätter an den Kreuzungen; spiegelsymmetrisch.
pub(super) fn arabesque(c: &mut Ctx) {
    let mut period = gap(c, 320.0, 440.0);
    let (ka, kr) = (c.r.range(0.18, 0.24), c.r.range(2.8, 3.4));
    let mut step = 10.0 * c.u.max(0.6);
    // Je Reihe zwei Ranken; je halbe Periode sechs Blätter und zwei Spiralen
    // (zusammen gut 600 Punkte). Passt das nicht, wird das Ornament größer.
    for _ in 0..4 {
        let row = period * ka * kr;
        let need = (c.h / row + 1.0) * (4.0 * (c.w / step + 3.0) + (2.0 * c.w / period + 3.0) * 650.0) / room(c);
        if need <= 1.0 {
            break;
        }
        period *= need.sqrt() * 1.05;
        step *= need.sqrt();
    }
    let amp = period * ka;
    let row = amp * kr;
    let mut ink = Ink::default();
    let mut leaves = Ink::default();
    let rows = (c.h / row).ceil() as i32 + 1;
    let half = (period * 0.5).max(1.0);
    for j in 0..rows {
        let y0 = (j as f32 + 0.5) * row;
        let ph = if j % 2 != 0 { half } else { 0.0 };
        for sgn in [1.0f32, -1.0] {
            let pts: Vec<(f32, f32)> = (0..=(c.w / step) as usize + 2).map(|i| {
                let x = i as f32 * step;
                (x, y0 + sgn * amp * ((x + ph) / period * TAU).sin())
            }).collect();
            ink.path(&pts, false);
        }
        let n = (c.w / half) as i32 + 2;
        for k in -1..n {
            // Kreuzung der Ranken: Palmette nach oben und unten.
            let x = k as f32 * half - ph;
            for d in [-1.0f32, 1.0] {
                let at = At { x, y: y0, s: amp, a: 0.0, flip: false };
                leaves.lens(&at, (0.0, 0.0), (0.0, d * 0.9), 0.3, true);
                leaves.lens(&at, (0.0, 0.0), (0.45, d * 0.6), 0.25, false);
                leaves.lens(&at, (0.0, 0.0), (-0.45, d * 0.6), 0.25, false);
            }
            // Im Auge zwischen zwei Kreuzungen: zwei gegenläufige Spiralen.
            let xm = x + half * 0.5;
            let at = At { x: xm, y: y0, s: amp, a: 0.0, flip: false };
            let up = if k.rem_euclid(2) == 0 { 1.0 } else { -1.0 };
            ink.spiral(&at, -0.25, -up * 0.35, 0.42, 1.1, -up * PI / 2.0, 1.0);
            ink.spiral(&at, 0.25, up * 0.35, 0.42, 1.1, up * PI / 2.0, 1.0);
        }
    }
    let (line, acc) = (c.p.ink[1], c.p.ink[0]);
    let a = c.r.range(0.2, 0.3);
    ink.flush(c, line, a, (line, 0.0));
    leaves.flush(c, line, a, (acc, 0.08));
}

/// Buddhistisch: Lotosblüten im versetzten Gitter, Punkte dazwischen.
pub(super) fn lotus(c: &mut Ctx) {
    let g = gap(c, 120.0, 180.0);
    let st = Stamp::grid(g, g * 0.75, 0.5, g * c.r.range(0.22, 0.3), Pick::Checker);
    let mut ink = Ink::default();
    stamp(c, &st, &[m_lotus, m_dot_small], &mut ink);
    let (line, a) = (c.p.ink[1], c.r.range(0.16, 0.26));
    ink.flush(c, line, a, (line, 0.0));
}

/// Buddhistisch: Mandala aus Ringen, Blattkränzen, Punkten und Strahlen.
pub(super) fn mandala(c: &mut Ctx) {
    let sym = *c.r.pick(&[8usize, 12, 16]);
    let centers: Vec<(f32, f32, f32)> = if c.r.chance(0.5) {
        vec![(c.w * 0.5, c.h * 0.5, c.h * c.r.range(0.42, 0.6))]
    } else {
        let x = c.w * *c.r.pick(&[0.25, 0.75]);
        vec![(x, c.h * c.r.range(0.4, 0.6), c.h * c.r.range(0.4, 0.55)), (c.w - x, c.h * c.r.pick(&[-0.05, 1.05]), c.h * c.r.range(0.3, 0.45))]
    };
    let mut ink = Ink::default();
    let mut petals = Ink::default();
    for (cx, cy, rad) in centers {
        let at = At { x: cx, y: cy, s: rad, a: 0.0, flip: false };
        let mut r = 0.08;
        ink.ring(&at, 0.0, 0.0, r);
        let mut layer = 0;
        while r < 1.0 {
            let w = c.r.range(0.07, 0.13);
            let n = sym * (1 + (layer % 3 == 2) as usize);
            match c.r.int(4) {
                0 => {
                    for i in 0..n {
                        let t = i as f32 * TAU / n as f32 + layer as f32 * 0.1;
                        petals.lens(&at, (r * t.cos(), r * t.sin()), ((r + w) * t.cos(), (r + w) * t.sin()), 0.3, layer % 2 == 0);
                    }
                }
                1 => {
                    for i in 0..n * 2 {
                        let t = i as f32 * PI / n as f32;
                        ink.dot(&at, (r + w * 0.5) * t.cos(), (r + w * 0.5) * t.sin(), 0.006);
                    }
                }
                2 => {
                    // Bogenkranz.
                    for i in 0..n {
                        let t = i as f32 * TAU / n as f32;
                        let rr = r * (PI / n as f32).sin();
                        ink.arc(&at, r * t.cos(), r * t.sin(), rr, t - PI / 2.0, t + PI / 2.0);
                    }
                }
                _ => ink.rays(&at, 0.0, 0.0, r, r + w, n * 2, 0.0, TAU),
            }
            r += w;
            ink.ring(&at, 0.0, 0.0, r);
            r += 0.015;
            layer += 1;
        }
    }
    let (line, acc) = (c.p.ink[1], c.p.ink[0]);
    let a = c.r.range(0.18, 0.28);
    petals.flush(c, line, a, (acc, 0.06));
    ink.flush(c, line, a, (line, 0.0));
}

/// Zen-Garten: Steine mit geharkten Ringen, ringsum gerade Rillen.
pub(super) fn zen_garden(c: &mut Ctx) {
    let g = gap(c, 12.0, 20.0);
    let n = c.r.int(4) as usize + 2;
    let stones: Vec<(f32, f32, f32, f32)> = (0..n).map(|_| {
        let r = c.h * c.r.range(0.025, 0.06);
        (c.w * c.r.range(0.08, 0.92), c.h * c.r.range(0.1, 0.9), r, r + g * (c.r.int(5) + 4) as f32)
    }).collect();
    let mut ink = Ink::default();
    let mut rocks = Ink::default();
    for &(x, y, r, outer) in &stones {
        let mut rr = r + g;
        while rr <= outer {
            ink.rings.push((x, y, rr));
            rr += g;
        }
        let pts: Vec<(f32, f32)> = (0..12).map(|i| {
            let t = i as f32 / 12.0 * TAU;
            let q = r * (0.85 + 0.15 * (t * 3.0 + x).sin());
            (x + q * t.cos(), y + q * 0.8 * t.sin())
        }).collect();
        rocks.area(&ID, &pts);
        rocks.path(&pts, true);
    }
    // Gerade Rillen, um die Ringe herum unterbrochen.
    let mut y = g * 0.5;
    let mut gaps: Vec<(f32, f32)> = Vec::new();
    while y < c.h {
        gaps.clear();
        for &(x, sy, _, outer) in &stones {
            let d = y - sy;
            let o = outer + g * 0.5;
            if d.abs() < o {
                let half = (o * o - d * d).sqrt();
                gaps.push((x - half, x + half));
            }
        }
        gaps.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut x = 0.0;
        for &(a, b) in &gaps {
            if a > x {
                ink.seg((x, y), (a, y));
            }
            x = x.max(b);
        }
        if x < c.w {
            ink.seg((x, y), (c.w, y));
        }
        y += g;
    }
    let (line, acc) = (c.p.ink[1], c.p.ink[0]);
    let a = c.r.range(0.12, 0.2);
    ink.flush(c, line, a, (line, 0.0));
    rocks.flush(c, line, 0.3, (acc, 0.18));
}

/// Zen: Ensō – offene, pinselartige Kreise, dazu ein ruhiges Raster kleiner Kreise.
pub(super) fn enso(c: &mut Ctx) {
    let mut ink = Ink::default();
    let mut grid = Ink::default();
    if c.r.chance(0.6) {
        let g = gap(c, 60.0, 90.0);
        for (x, y, _, _) in lattice(c.w, c.h, g, g, 0.0, 0.0, g) {
            grid.rings.push((x, y, g * 0.12));
        }
    }
    let n = c.r.int(3) as usize + 1;
    for k in 0..n {
        let (x, y) = if n == 1 { (c.w * *c.r.pick(&[0.38, 0.5, 0.62]), c.h * 0.48) } else { (c.w * c.r.range(0.15, 0.85), c.h * c.r.range(0.2, 0.8)) };
        let r = c.h * if k == 0 { c.r.range(0.22, 0.32) } else { c.r.range(0.08, 0.16) };
        let a0 = c.r.range(0.0, TAU);
        let span = c.r.range(1.72, 1.9) * PI;
        let at = At { x, y, s: 1.0, a: 0.0, flip: false };
        let strokes = (r / 14.0).clamp(4.0, 12.0) as usize;
        for s in 0..strokes {
            let o = (s as f32 - strokes as f32 * 0.5) * 1.3 * c.u.max(0.6);
            let taper = 1.0 - (s as f32 / strokes as f32 - 0.5).abs() * 0.5;
            ink.arc(&at, 0.0, 0.0, r + o, a0 + (1.0 - taper) * 0.3, a0 + span * taper);
        }
    }
    let line = c.p.ink[1];
    let a = c.r.range(0.22, 0.32);
    grid.flush(c, line, 0.08, (line, 0.0));
    ink.flush(c, line, a, (line, 0.0));
}

// B. Kultur & Erbe

/// Batik Kawung: vier Palmfrüchte je Zelle, Diagonalraster.
pub(super) fn kawung(c: &mut Ctx) {
    let g = gap(c, 90.0, 140.0);
    let st = Stamp { ang: if c.r.chance(0.3) { PI / 4.0 } else { 0.0 }, ..Stamp::grid(g, g, 0.0, g * 0.5, Pick::Cycle) };
    let mut ink = Ink::default();
    stamp(c, &st, &[m_kawung], &mut ink);
    let (line, acc) = (c.p.ink[1], c.p.ink[0]);
    let a = c.r.range(0.2, 0.3);
    let tint = c.r.range(0.04, 0.09);
    ink.flush(c, line, a, (acc, tint));
}

/// Batik Parang: diagonale Bänder aus S-Klingen.
pub(super) fn parang(c: &mut Ctx) {
    let s = gap(c, 32.0, 50.0);
    let ang = if c.r.chance(0.5) { PI / 4.0 } else { -PI / 4.0 };
    let st = Stamp { ang, ..Stamp::grid(2.4 * s, 2.75 * s, 0.0, s, Pick::Cycle) };
    let mut ink = Ink::default();
    stamp(c, &st, &[m_parang], &mut ink);
    let (line, a) = (c.p.ink[1], c.r.range(0.18, 0.28));
    ink.flush(c, line, a, (line, 0.0));
}

/// Batik Ceplok: Sternblüten im Quadratraster, Viertelkreise bilden Ringe.
pub(super) fn ceplok(c: &mut Ctx) {
    let g = gap(c, 100.0, 150.0);
    let st = Stamp::grid(g, g, 0.0, g * 0.5, Pick::Cycle);
    let mut ink = Ink::default();
    stamp(c, &st, &[m_ceplok], &mut ink);
    let (line, acc) = (c.p.ink[1], c.p.ink[0]);
    let a = c.r.range(0.18, 0.28);
    let tint = c.r.range(0.04, 0.08);
    ink.flush(c, line, a, (acc, tint));
}

/// Japanisch: Seigaiha – Wellenschuppen in versetzten Reihen.
pub(super) fn seigaiha(c: &mut Ctx) {
    let r = gap(c, 40.0, 70.0);
    let rings = c.r.int(3) as usize + 3;
    fans(c, r, rings, 0, 0.02);
}

/// Japanisch: Asanoha (Hanfblatt) – Dreiecksnetz mit Speichen zur Mitte.
pub(super) fn asanoha(c: &mut Ctx) {
    let s = gap(c, 60.0, 100.0);
    let s = fit_tiles(c, 2, s, 9.0);
    let ang = if c.r.chance(0.3) { PI / 2.0 } else { 0.0 };
    let mut ink = Ink::default();
    for (n, t) in tiles(2, s, c.w, c.h, ang).iter().enumerate() {
        let m = super::centroid(t);
        for &p in t {
            ink.seg(m, p);
        }
        if n % 2 == 0 {
            ink.pg(&ID, t);
        }
    }
    let (line, a) = (c.p.ink[1], c.r.range(0.18, 0.28));
    ink.flush(c, line, a, (line, 0.0));
}

/// Japanisch: Shippō (sich überlappende Kreise) oder Kikkō (Schildpatt-Sechsecke).
pub(super) fn shippo(c: &mut Ctx) {
    let g = gap(c, 60.0, 100.0);
    let mut ink = Ink::default();
    let mut acc = Ink::default();
    if c.r.chance(0.65) {
        for (x, y, i, j) in lattice(c.w, c.h, g, g, 0.0, 0.0, g) {
            ink.rings.push((x, y, g * FRAC_1_SQRT_2));
            if (i + j) % 2 == 0 {
                m_star4(&mut acc, &At { x: x + g * 0.5, y: y + g * 0.5, s: g * 0.12, a: 0.0, flip: false });
            }
        }
    } else {
        let s = fit_tiles(c, 1, g * 0.6, 24.0);
        for t in tiles(1, s, c.w, c.h, PI / 6.0 * c.r.int(2) as f32) {
            ink.pg(&ID, &t);
            let m = super::centroid(&t);
            let inner: Vec<(f32, f32)> = t.iter().map(|p| (m.0 + (p.0 - m.0) * 0.72, m.1 + (p.1 - m.1) * 0.72)).collect();
            acc.pg(&ID, &inner);
        }
    }
    let line = c.p.ink[1];
    let a = c.r.range(0.18, 0.26);
    ink.flush(c, line, a, (line, 0.0));
    acc.flush(c, line, a * 0.8, (line, 0.0));
}

/// Chinesisch: Glückswolken (Xiangyun) in versetzten Reihen.
pub(super) fn xiangyun(c: &mut Ctx) {
    let g = gap(c, 130.0, 190.0);
    let st = Stamp { flip: true, spin: 0.08, ..Stamp::grid(g, g * 0.62, 0.5, g * c.r.range(0.28, 0.34), Pick::Cycle) };
    let mut ink = Ink::default();
    stamp(c, &st, &[m_cloud], &mut ink);
    let (line, a) = (c.p.ink[1], c.r.range(0.18, 0.28));
    ink.flush(c, line, a, (line, 0.0));
}

/// Chinesisch: Huiwen-Mäander (回) im Raster, abwechselnd gespiegelt, mit Rahmenlinien.
pub(super) fn huiwen(c: &mut Ctx) {
    let g = gap(c, 50.0, 80.0);
    let st = Stamp { flip: true, ..Stamp::grid(g, g, 0.0, g * 0.38, Pick::Cycle) };
    let mut ink = Ink::default();
    stamp(c, &st, &[m_fret], &mut ink);
    let mut frame = Ink::default();
    if c.r.chance(0.6) {
        // Doppelte Gitterlinien wie bei Fenstergittern, alle paar Zellen.
        let every = (c.r.int(3) + 3) as f32 * g;
        let (ox, oy) = ((c.w * 0.5) % g - g * 0.5, (c.h * 0.5) % g - g * 0.5);
        let mut x = ox + (c.w * 0.5 - ox) % every;
        while x < c.w {
            frame.seg((x - 3.0, 0.0), (x - 3.0, c.h));
            frame.seg((x + 3.0, 0.0), (x + 3.0, c.h));
            x += every;
        }
        let mut y = oy + (c.h * 0.5 - oy) % every;
        while y < c.h {
            frame.seg((0.0, y - 3.0), (c.w, y - 3.0));
            frame.seg((0.0, y + 3.0), (c.w, y + 3.0));
            y += every;
        }
    }
    let line = c.p.ink[1];
    let a = c.r.range(0.16, 0.26);
    frame.flush(c, line, a * 0.6, (line, 0.0));
    ink.flush(c, line, a, (line, 0.0));
}

/// Chinesisch: Münzgitter – Fenstergitter mit Münzen an den Kreuzungen.
pub(super) fn coin_lattice(c: &mut Ctx) {
    let g = gap(c, 80.0, 130.0);
    let diag = c.r.chance(0.5);
    let ang = if diag { PI / 4.0 } else { 0.0 };
    let st = Stamp { ang, ..Stamp::grid(g, g, 0.0, g * 0.5, Pick::Cycle) };
    let mut coins = Ink::default();
    stamp(c, &st, &[m_coin], &mut coins);
    // Gitterstäbe zwischen den Münzen (in der Mitte jeder Kante eine Raute).
    let mut bars = Ink::default();
    for (x, y, _, _) in lattice(c.w, c.h, g, g, 0.0, ang, g) {
        for d in [(1.0f32, 0.0f32), (0.0, 1.0)] {
            let dd = rot(d, ang);
            let at = At { x: x + dd.0 * g * 0.5, y: y + dd.1 * g * 0.5, s: g * 0.08, a: ang, flip: false };
            bars.pg(&at, &[(0.0, -1.0), (1.0, 0.0), (0.0, 1.0), (-1.0, 0.0)]);
        }
    }
    let (line, acc) = (c.p.ink[1], c.p.ink[0]);
    let a = c.r.range(0.18, 0.26);
    bars.flush(c, line, a * 0.7, (acc, 0.0));
    coins.flush(c, line, a, (acc, 0.0));
}

// C. Natur & Umwelt

/// Botanisch: Blattumrisse, frei gedreht.
pub(super) fn leaves(c: &mut Ctx) {
    let g = gap(c, 90.0, 140.0);
    let st = Stamp { spin: PI, vary: 0.25, skip: 0.12, ..Stamp::grid(g, g * 0.866, 0.5, g * c.r.range(0.32, 0.42), Pick::Random) };
    let mut ink = Ink::default();
    stamp(c, &st, &[m_leaf, m_leaf_round, m_leaf_long, m_ginkgo], &mut ink);
    let (line, a) = (c.p.ink[1], c.r.range(0.16, 0.26));
    ink.flush(c, line, a, (line, 0.0));
}

/// Botanisch: Ranken mit wechselständigen Blättern, Spiralranken und Blüten.
pub(super) fn vines(c: &mut Ctx) {
    let count = (c.r.int(3) + 3) as usize;
    let mut leaf = c.r.range(18.0, 28.0) * c.u.max(0.6);
    // Ein Blatt kostet bis zu 64 Punkte; zu viele Blätter → größere Blätter, weiter auseinander.
    let need = (count as f32 * (1.1 * c.w / (leaf * 1.6)) * 90.0 + count as f32 * 260.0) / room(c);
    if need > 1.0 {
        leaf *= need * 1.1;
    }
    let mut stems = Ink::default();
    let mut deco = Ink::default();
    for v in 0..count {
        let y0 = c.h * (v as f32 + 0.5 + c.r.range(-0.25, 0.25)) / count as f32;
        let (amp, fq, ph) = (c.h * c.r.range(0.04, 0.1), c.r.range(1.0, 2.5), c.r.range(0.0, TAU));
        let n = 120;
        let pts: Vec<(f32, f32)> = (0..=n).map(|i| {
            let s = i as f32 / n as f32;
            let x = -0.05 * c.w + 1.1 * c.w * s;
            (x, y0 + amp * (s * fq * TAU + ph).sin() + c.n.get(s * 3.0, v as f32 * 1.7) * c.h * 0.03)
        }).collect();
        stems.path(&pts, false);
        let every = (leaf * 1.6 / (1.1 * c.w / n as f32)).max(2.0) as usize;
        let mut side = 1.0;
        let mut i = every / 2;
        while i + 1 < pts.len() {
            let (p, q) = (pts[i], pts[i + 1]);
            let ang = (q.1 - p.1).atan2(q.0 - p.0) + side * 0.8;
            let at = At { x: p.0, y: p.1, s: leaf, a: ang + PI / 2.0, flip: false };
            match c.r.int(9) {
                0 => {
                    deco.spiral(&At { a: ang, ..at }, 0.0, -0.7, 0.6, 1.4, PI / 2.0, side);
                }
                1 => m_flower5(&mut deco, &At { x: p.0 + ang.cos() * leaf * 0.8, y: p.1 + ang.sin() * leaf * 0.8, s: leaf * 0.5, ..at }),
                _ => deco.lens(&at, (0.0, 0.0), (0.0, -1.0), 0.28, false),
            }
            side = -side;
            i += every;
        }
    }
    let line = c.p.ink[1];
    let a = c.r.range(0.18, 0.28);
    stems.flush(c, line, a, (line, 0.0));
    deco.flush(c, line, a, (line, 0.0));
}

/// Botanisch: kleine Blüten, Knospen und Margeriten – minimalistische Umrisse.
pub(super) fn blossoms(c: &mut Ctx) {
    let g = gap(c, 80.0, 130.0);
    let st = Stamp { spin: PI, vary: 0.3, skip: 0.2, ..Stamp::grid(g, g * 0.866, 0.5, g * c.r.range(0.2, 0.3), Pick::Random) };
    let mut ink = Ink::default();
    stamp(c, &st, &[m_flower5, m_daisy, m_bud, m_flower5], &mut ink);
    let (line, a) = (c.p.ink[1], c.r.range(0.16, 0.26));
    ink.flush(c, line, a, (line, 0.0));
}

/// Ozean: gestapelte Wellenlinien, Kämme rollen sich zu Spiralen ein.
pub(super) fn ocean_waves(c: &mut Ctx) {
    let mut row = gap(c, 60.0, 100.0);
    let mut step = 6.0 * c.u.max(0.6);
    // Je Reihe drei Linien über die ganze Breite und eine Spirale je Welle.
    let per_row = |row: f32, step: f32| 3.0 * (c.w / step + 3.0) * 2.0 + (c.w / (row * 2.2) + 3.0) * 80.0;
    let need = (c.h / row + 1.0) * per_row(row, step) / room(c);
    if need > 1.0 {
        row *= need.sqrt();
        step *= need.sqrt();
    }
    let period = row * c.r.range(2.2, 3.2);
    let amp = row * c.r.range(0.18, 0.28);
    let mut ink = Ink::default();
    let mut foam = Ink::default();
    let rows = (c.h / row).ceil() as i32 + 1;
    for j in 0..rows {
        let y0 = j as f32 * row + row * 0.5;
        let ph = j as f32 * period * 0.37;
        for (k, o) in [0.0f32, 0.18, 0.36].iter().enumerate() {
            let pts: Vec<(f32, f32)> = (0..=(c.w / step) as usize + 2).map(|i| {
                let x = i as f32 * step;
                let s = (x + ph) / period * TAU;
                (x, y0 + row * o - amp * (s.sin() + 0.25 * (2.0 * s).sin()) * (1.0 - k as f32 * 0.25))
            }).collect();
            ink.path(&pts, false);
        }
        let n = (c.w / period) as i32 + 2;
        for k in -1..n {
            let x = k as f32 * period + period * 0.25 - ph % period + period * 0.08;
            let at = At { x, y: y0 - amp * 1.05, s: amp, a: 0.0, flip: false };
            foam.spiral(&at, 0.35, 0.35, 0.5, 1.2, -PI / 2.0, 1.0);
        }
    }
    let line = c.p.ink[1];
    let a = c.r.range(0.18, 0.28);
    ink.flush(c, line, a, (line, 0.0));
    foam.flush(c, line, a, (line, 0.0));
}

/// Ozean: Muscheln, Nautilus und Seesterne.
pub(super) fn shells(c: &mut Ctx) {
    let g = gap(c, 110.0, 160.0);
    let st = Stamp { spin: 0.5, vary: 0.2, skip: 0.1, ..Stamp::grid(g, g * 0.8, 0.5, g * c.r.range(0.26, 0.32), Pick::Random) };
    let mut ink = Ink::default();
    stamp(c, &st, &[m_scallop, m_nautilus, m_starfish, m_scallop], &mut ink);
    let (line, a) = (c.p.ink[1], c.r.range(0.16, 0.26));
    ink.flush(c, line, a, (line, 0.0));
}

/// Ozean: Wasserringe, die ausklingen, und kurze Wellenstriche.
pub(super) fn ripples(c: &mut Ctx) {
    let g = gap(c, 14.0, 24.0);
    let mut bands = [Ink::default(), Ink::default(), Ink::default()];
    let drops = c.r.int(4) as usize + 2;
    for _ in 0..drops {
        let (x, y) = (c.w * c.r.range(0.05, 0.95), c.h * c.r.range(0.05, 0.95));
        let n = c.r.int(8) as usize + 8;
        for i in 1..=n {
            let r = g * i as f32 * (1.0 + i as f32 * 0.04);
            bands[(i * 3 / (n + 1)).min(2)].rings.push((x, y, r));
        }
    }
    let mut strokes = Ink::default();
    let sg = g * c.r.range(4.0, 6.0);
    for (x, y, i, j) in lattice(c.w, c.h, sg * 1.6, sg * 0.7, 0.5, 0.0, sg) {
        if (i * 7 + j * 3).rem_euclid(5) == 0 {
            let at = At { x, y, s: sg * 0.3, a: 0.0, flip: false };
            strokes.arc(&at, -0.5, 0.3, 0.5, -PI * 0.85, -PI * 0.15);
            strokes.arc(&at, 0.5, -0.1, 0.5, PI * 0.15, PI * 0.85);
        }
    }
    let line = c.p.ink[1];
    let a = c.r.range(0.2, 0.3);
    for (k, b) in bands.into_iter().enumerate() {
        b.flush(c, line, a * (1.0 - k as f32 * 0.3), (line, 0.0));
    }
    strokes.flush(c, line, a * 0.5, (line, 0.0));
}

/// Topografisch: Höhenlinien eines Gebirges (gratiges Rauschen) mit
/// Zählkurven, Kartengitter und Gipfelmarken.
pub(super) fn topo_contours(c: &mut Ctx) {
    let f = c.r.range(1.2, 2.4) / c.w.max(c.h);
    let n = c.n;
    let t = c.t * 0.01;
    let field = move |x: f32, y: f32| 1.0 - (n.fbm(x * f + t, y * f, 4) * 1.6).abs();
    let count = (c.r.range(16.0, 26.0) * c.k.sqrt()) as usize;
    let (ink, major) = (c.p.ink[1], c.p.ink[0]);
    let levels: Vec<(f32, Rgb, f32)> = (0..count).map(|i| {
        let lv = 0.15 + 0.85 * i as f32 / count as f32;
        if i % 5 == 0 { (lv, major, 0.34) } else { (lv, ink, 0.13) }
    }).collect();
    contours(c, 7.0 * c.u.max(0.6), &field, &levels);
    let mut grid = Ink::default();
    let mut marks = Ink::default();
    let g = c.w.max(c.h) / c.r.range(6.0, 9.0);
    let mut x = g * 0.5;
    while x < c.w {
        grid.seg((x, 0.0), (x, c.h));
        x += g;
    }
    let mut y = g * 0.5;
    while y < c.h {
        grid.seg((0.0, y), (c.w, y));
        y += g;
    }
    for _ in 0..c.count(40.0) {
        let (x, y) = (c.r.range(0.0, c.w), c.r.range(0.0, c.h));
        if field(x, y) > 0.93 {
            let at = At { x, y, s: 5.0 * c.u.max(0.6), a: 0.0, flip: false };
            marks.pg(&at, &[(0.0, -1.0), (0.9, 0.6), (-0.9, 0.6)]);
        }
    }
    let line = c.p.ink[1];
    grid.flush(c, line, 0.06, (line, 0.0));
    marks.flush(c, line, 0.4, (line, 0.0));
}

/// Topografisch: Bergketten hintereinander, vordere verdecken hintere.
pub(super) fn ridgelines(c: &mut Ctx) {
    let layers = (c.r.range(6.0, 10.0) * c.k.sqrt()) as usize;
    let step = 8.0 * c.u.max(0.6);
    let xs: Vec<f32> = (0..=(c.w / step) as usize + 1).map(|i| i as f32 * step).collect();
    let f = c.r.range(2.0, 4.0) / c.w;
    let bottom: Vec<f32> = xs.iter().map(|_| c.h + 40.0).collect();
    if c.r.chance(0.5) {
        let (sx, sy) = (c.w * c.r.range(0.2, 0.8), c.h * c.r.range(0.18, 0.32));
        let mut sun = Ink::default();
        let r = c.h * c.r.range(0.06, 0.1);
        sun.rings.push((sx, sy, r));
        sun.rings.push((sx, sy, r * 1.25));
        let line = c.p.ink[1];
        sun.flush(c, line, 0.3, (line, 0.0));
    }
    for i in 0..layers {
        let base = c.h * (0.35 + 0.6 * i as f32 / layers as f32);
        let hgt = c.h * (0.22 - 0.12 * i as f32 / layers as f32);
        let up: Vec<f32> = xs.iter().map(|&x| {
            let v = 1.0 - c.n.fbm(x * f + i as f32 * 3.1 + c.t * 0.002, i as f32 * 1.7, 4).abs() * 2.0;
            base - hgt * v.max(-0.2)
        }).collect();
        let ink = c.p.ink[i % 3];
        let a = 0.04 + 0.12 * (i as f32 / layers as f32);
        c.s.band(&xs, &up, &bottom, ink, a);
        let edge: Vec<(f32, f32)> = xs.iter().zip(&up).map(|(&x, &y)| (x, y)).collect();
        c.s.line(&edge, c.p.ink[1], 0.3, c.lw);
    }
}

/// Topografisch: sich wiederholendes Gelände (periodische Höhenfunktion).
pub(super) fn terrain_tiles(c: &mut Ctx) {
    let p = gap(c, 240.0, 380.0);
    let k = TAU / p;
    let (ax, ay) = (c.r.range(0.0, TAU), c.r.range(0.0, TAU));
    let mix = c.r.range(0.2, 0.5);
    let ang = c.r.range(-0.4, 0.4);
    let (sa, ca) = ang.sin_cos();
    let t = c.t * 0.02;
    let field = move |x: f32, y: f32| {
        let (u, v) = (x * ca - y * sa, x * sa + y * ca);
        (u * k + ax + t).sin() * (v * k + ay).cos() + mix * ((u + v) * k * 2.0).sin()
    };
    let count = (c.r.range(10.0, 16.0) * c.k.sqrt()) as usize;
    let (ink, major) = (c.p.ink[1], c.p.ink[0]);
    let levels: Vec<(f32, Rgb, f32)> = (0..count).map(|i| {
        let lv = -1.1 + 2.2 * (i as f32 + 0.5) / count as f32;
        if i % 4 == 0 { (lv, major, 0.3) } else { (lv, ink, 0.14) }
    }).collect();
    contours(c, 6.0 * c.u.max(0.6), &field, &levels);
}

/// Himmlisch: Sterne, Monde und Sonnen – gestreut oder als Muster.
pub(super) fn night_sky(c: &mut Ctx) {
    let mut ink = Ink::default();
    let mut tiny = Ink::default();
    if c.r.chance(0.5) {
        let g = gap(c, 100.0, 150.0);
        let st = Stamp { spin: 0.3, ..Stamp::grid(g, g * 0.866, 0.5, g * c.r.range(0.16, 0.22), Pick::Cycle) };
        stamp(c, &st, &[m_star5, m_moon, m_star4, m_sun, m_star4], &mut ink);
    } else {
        let n = c.count(30.0);
        let pts = scatter(&mut c.r, c.w, c.h, n, 0.45);
        for p in pts {
            let s = c.r.range(8.0, 18.0) * c.u.max(0.6);
            let at = At { x: p.0, y: p.1, s, a: c.r.range(-0.3, 0.3), flip: false };
            match c.r.int(6) {
                0 => m_moon(&mut ink, &At { s: s * 1.6, ..at }),
                1 => m_sun(&mut ink, &At { s: s * 1.4, ..at }),
                2 | 3 => m_star4(&mut ink, &at),
                _ => m_star5(&mut ink, &at),
            }
        }
    }
    for _ in 0..c.count(260.0) {
        let (x, y) = (c.r.range(0.0, c.w), c.r.range(0.0, c.h));
        tiny.dots.push((x, y, if c.r.chance(0.15) { 1.6 * c.u.max(0.6) } else { 1.0 }));
    }
    let line = c.p.ink[1];
    let a = c.r.range(0.22, 0.32);
    tiny.flush(c, line, 0.3, (line, 0.0));
    ink.flush(c, line, a, (line, 0.0));
}

/// Himmlisch: Umlaufbahnen (geneigte Ellipsen) um eine Sonne, mit Planeten.
pub(super) fn orbits(c: &mut Ctx) {
    let (cx, cy) = (c.w * c.r.range(0.2, 0.8), c.h * c.r.range(0.3, 0.7));
    let tilt = c.r.range(-0.5, 0.5);
    let flat = c.r.range(0.3, 0.6);
    let n = (c.r.range(7.0, 11.0) * c.k.sqrt()) as usize;
    let mut ink = Ink::default();
    let mut planets = Ink::default();
    let rmax = (c.w * c.w + c.h * c.h).sqrt() * 0.55;
    let r0 = c.h * 0.08;
    for i in 0..n {
        let r = r0 + (rmax - r0) * ((i as f32 + 1.0) / n as f32).powf(1.3);
        let steps = ((r * 0.2) as usize).clamp(48, 240);
        let pts: Vec<(f32, f32)> = (0..steps).map(|k| {
            let t = k as f32 / steps as f32 * TAU;
            let q = rot((r * t.cos(), r * flat * t.sin()), tilt);
            (cx + q.0, cy + q.1)
        }).collect();
        if i % 3 == 2 {
            for p in pts.iter().step_by(4) {
                ink.dots.push((p.0, p.1, 1.0));
            }
        } else {
            ink.path(&pts, true);
        }
        let t = c.r.range(0.0, TAU) + c.t * 0.01 / (i as f32 + 1.0);
        let q = rot((r * t.cos(), r * flat * t.sin()), tilt);
        let pr = c.r.range(3.0, 9.0) * c.u.max(0.6);
        planets.dots.push((cx + q.0, cy + q.1, pr));
        if c.r.chance(0.3) {
            planets.rings.push((cx + q.0, cy + q.1, pr * 2.0));
        }
    }
    let line = c.p.ink[1];
    let a = c.r.range(0.14, 0.22);
    m_sun(&mut planets, &At { x: cx, y: cy, s: r0 * 0.8, a: 0.0, flip: false });
    ink.flush(c, line, a, (line, 0.0));
    planets.flush(c, line, a * 1.6, (line, 0.0));
}

/// Himmlisch: Sternkarte – Gradnetz um einen Pol, Sternbilder als Linienzüge.
pub(super) fn star_chart(c: &mut Ctx) {
    let (px, py) = (c.w * c.r.range(0.3, 0.7), c.h * c.r.range(-0.3, 0.4));
    let rmax = (c.w * c.w + c.h * c.h).sqrt() * 1.2;
    let ring = c.h * c.r.range(0.12, 0.18);
    let mut grid = Ink::default();
    let mut r = ring;
    while r < rmax {
        grid.rings.push((px, py, r));
        r += ring;
    }
    grid.rays(&ID, px, py, ring, rmax, 24, 0.0, TAU);
    let mut lines = Ink::default();
    let mut stars = Ink::default();
    for _ in 0..c.count(9.0) {
        let (mut x, mut y) = (c.r.range(0.05, 0.95) * c.w, c.r.range(0.05, 0.95) * c.h);
        let len = c.r.int(4) + 4;
        let mut dir = c.r.range(0.0, TAU);
        for k in 0..len {
            stars.dots.push((x, y, c.r.range(1.5, 3.5) * c.u.max(0.6)));
            if k + 1 == len {
                break;
            }
            dir += c.r.range(-1.2, 1.2);
            let d = c.r.range(40.0, 110.0) * c.u.max(0.6);
            let (nx, ny) = (x + dir.cos() * d, y + dir.sin() * d);
            lines.seg((x, y), (nx, ny));
            x = nx;
            y = ny;
        }
    }
    for _ in 0..c.count(220.0) {
        stars.dots.push((c.r.range(0.0, c.w), c.r.range(0.0, c.h), 1.0));
    }
    let line = c.p.ink[1];
    grid.flush(c, line, 0.08, (line, 0.0));
    lines.flush(c, line, 0.22, (line, 0.0));
    stars.flush(c, line, 0.4, (line, 0.0));
}

// D. Kunst- und Designbewegungen

/// Art déco: Fächer mit Strahlen in versetzten Reihen.
pub(super) fn deco_fans(c: &mut Ctx) {
    let r = gap(c, 55.0, 90.0);
    let rays = *c.r.pick(&[7usize, 9, 11]);
    fans(c, r, 2, rays, 0.03);
}

/// Art déco: verschachtelte Bögen auf Pfeilern.
pub(super) fn deco_arches(c: &mut Ctx) {
    let g = gap(c, 90.0, 140.0);
    let st = Stamp::grid(g, g * 1.25, 0.0, g * 0.5, Pick::Cycle);
    let mut ink = Ink::default();
    stamp(c, &st, &[m_deco_arch], &mut ink);
    let (line, a) = (c.p.ink[1], c.r.range(0.18, 0.28));
    ink.flush(c, line, a, (line, 0.0));
}

/// Art déco: Sonnenaufgang – Strahlenpaare und gestufte Bögen.
pub(super) fn sunburst(c: &mut Ctx) {
    let top = c.r.chance(0.3);
    let (cx, cy) = (c.w * 0.5, if top { -c.h * 0.05 } else { c.h * 1.05 });
    let rmax = (c.w * c.w + c.h * c.h).sqrt() * 1.1;
    let n = *c.r.pick(&[24usize, 32, 40]);
    let (a0, a1) = if top { (0.0, PI) } else { (PI, TAU) };
    let mut rays = Ink::default();
    let mut arcs = Ink::default();
    let r0 = c.h * c.r.range(0.18, 0.26);
    for i in 0..n {
        let t = a0 + (a1 - a0) * (i as f32 + 0.5) / n as f32;
        let w = 0.006;
        let len = if i % 2 == 0 { rmax } else { rmax * 0.55 };
        for o in [-w, w] {
            let (ct, st) = ((t + o).cos(), (t + o).sin());
            rays.seg((cx + r0 * ct, cy + r0 * st), (cx + len * ct, cy + len * st));
        }
    }
    let mut r = r0;
    let mut k = 0;
    while r < rmax * 0.6 {
        arcs.arc(&ID, cx, cy, r, a0, a1);
        if k % 3 == 0 {
            arcs.arc(&ID, cx, cy, r + 5.0 * c.u.max(0.6), a0, a1);
        }
        r *= 1.35;
        k += 1;
    }
    let line = c.p.ink[1];
    let a = c.r.range(0.14, 0.22);
    rays.flush(c, line, a, (line, 0.0));
    arcs.flush(c, line, a * 1.3, (line, 0.0));
}

/// Bauhaus: Raster aus Kreis, Halbkreis, Viertelkreis, Dreieck und Quadrat
/// in kontrastierenden Tönen.
pub(super) fn bauhaus_grid(c: &mut Ctx) {
    let g = gap(c, 110.0, 180.0);
    let cols = (c.w / g).ceil() as i32 + 1;
    let rows = (c.h / g).ceil() as i32 + 1;
    let mut fills = [Ink::default(), Ink::default(), Ink::default()];
    let mut lines = Ink::default();
    let q = g * 0.5;
    for j in 0..rows {
        for i in 0..cols {
            let (x, y) = ((i as f32 + 0.5) * g, (j as f32 + 0.5) * g);
            lines.pg(&ID, &[(x - q, y - q), (x + q, y - q), (x + q, y + q), (x - q, y + q)]);
            let at = At { x, y, s: q * 0.82, a: c.r.int(4) as f32 * PI / 2.0, flip: false };
            let ink = &mut fills[c.r.int(3) as usize];
            let circle = |a0: f32, a1: f32, cx: f32, cy: f32, r: f32| -> Vec<(f32, f32)> {
                let n = 20;
                let mut v: Vec<(f32, f32)> = (0..=n).map(|k| {
                    let t = a0 + (a1 - a0) * k as f32 / n as f32;
                    (cx + r * t.cos(), cy + r * t.sin())
                }).collect();
                if (a1 - a0) < TAU - 0.01 {
                    v.push((cx, cy));
                }
                v
            };
            match c.r.int(7) {
                0 => ink.area(&at, &circle(0.0, TAU, 0.0, 0.0, 1.0)),
                1 => ink.area(&at, &circle(PI, TAU, 0.0, 0.0, 1.0)),
                2 => ink.area(&at, &circle(PI, PI * 1.5, 1.0, 1.0, 2.0)),
                3 => ink.area(&at, &[(-1.0, 1.0), (1.0, 1.0), (-1.0, -1.0)]),
                4 => ink.area(&at, &[(-0.6, -0.6), (0.6, -0.6), (0.6, 0.6), (-0.6, 0.6)]),
                5 => lines.ring(&at, 0.0, 0.0, 0.7),
                _ => {}
            }
        }
    }
    let line = c.p.ink[1];
    let tones = [c.p.ink[0], c.p.ink[2], c.p.ink[3]];
    let a = c.r.range(0.1, 0.18);
    for (k, f) in fills.into_iter().enumerate() {
        f.flush(c, line, 0.0, (tones[k], a + 0.04 * k as f32));
    }
    lines.flush(c, line, 0.12, (line, 0.0));
}

/// Bauhaus: große Komposition aus Kreis, Balken, Dreieck und Linien.
pub(super) fn bauhaus_composition(c: &mut Ctx) {
    let (w, h) = (c.w, c.h);
    let mut fills = [Ink::default(), Ink::default(), Ink::default()];
    let mut lines = Ink::default();
    let thirds = [0.25f32, 0.382, 0.5, 0.618, 0.75];
    for _ in 0..c.r.int(2) + 1 {
        let (x, y, r) = (w * *c.r.pick(&thirds), h * *c.r.pick(&thirds), h * c.r.range(0.12, 0.26));
        let pts: Vec<(f32, f32)> = (0..48).map(|k| {
            let t = k as f32 / 48.0 * TAU;
            (x + r * t.cos(), y + r * t.sin())
        }).collect();
        fills[0].area(&ID, &pts);
    }
    for _ in 0..c.r.int(3) + 2 {
        let ang = *c.r.pick(&[0.0f32, PI / 2.0, PI / 4.0, -PI / 6.0]);
        let (x, y) = (w * c.r.range(0.1, 0.9), h * c.r.range(0.1, 0.9));
        let (l, t) = (h * c.r.range(0.2, 0.6), h * c.r.range(0.015, 0.04));
        let at = At { x, y, s: 1.0, a: ang, flip: false };
        fills[1].area(&at, &[(-l, -t), (l, -t), (l, t), (-l, t)]);
    }
    {
        let (x, y, s) = (w * *c.r.pick(&thirds), h * *c.r.pick(&thirds), h * c.r.range(0.12, 0.22));
        let at = At { x, y, s, a: c.r.int(4) as f32 * PI / 2.0, flip: false };
        fills[2].area(&at, &[(0.0, -1.0), (0.87, 0.5), (-0.87, 0.5)]);
    }
    for _ in 0..c.r.int(4) + 3 {
        let y = h * c.r.range(0.05, 0.95);
        if c.r.chance(0.5) {
            lines.seg((0.0, y), (w, y));
        } else {
            let x = w * c.r.range(0.05, 0.95);
            lines.seg((x, 0.0), (x, h));
        }
    }
    for _ in 0..c.r.int(3) + 2 {
        lines.dots.push((w * c.r.range(0.1, 0.9), h * c.r.range(0.1, 0.9), h * c.r.range(0.01, 0.025)));
    }
    let line = c.p.ink[1];
    let tones = [c.p.ink[0], c.p.ink[2], c.p.ink[3]];
    let a = c.r.range(0.12, 0.2);
    for (k, f) in fills.into_iter().enumerate() {
        f.flush(c, line, 0.0, (tones[k], a));
    }
    lines.flush(c, line, 0.18, (line, 0.0));
}

/// Bauhaus: kleine Kompositionen aus Kreis, Quadrat und Dreieck im Raster.
pub(super) fn bauhaus_shapes(c: &mut Ctx) {
    let g = gap(c, 100.0, 150.0);
    let st = Stamp::grid(g, g, 0.0, g * 0.3, Pick::Cycle);
    let mut ink = Ink::default();
    stamp(c, &st, &[m_trio, m_trio2, m_trio3], &mut ink);
    let (line, a) = (c.p.ink[1], c.r.range(0.18, 0.28));
    ink.flush(c, line, a, (line, 0.0));
}

// E. Architektur & Struktur

/// Architektonisch: Arkaden – Rundbögen auf Säulen, Geschoss über Geschoss.
pub(super) fn arcade(c: &mut Ctx) {
    let g = gap(c, 90.0, 140.0);
    let st = Stamp::grid(g, g * 1.25, 0.0, g * 0.5, Pick::Cycle);
    let mut ink = Ink::default();
    stamp(c, &st, &[m_bay], &mut ink);
    let (line, a) = (c.p.ink[1], c.r.range(0.16, 0.26));
    ink.flush(c, line, a, (line, 0.0));
}

/// Architektonisch: Fassadenansicht – Gebäude mit Fensterraster, Dächer
/// flach, als Giebel oder Kuppel.
pub(super) fn facade(c: &mut Ctx) {
    let mut ink = Ink::default();
    let mut windows: Vec<(f32, f32, f32, f32)> = Vec::new();
    let win = c.r.range(8.0, 14.0) * c.u.max(0.6);
    let mut x = -c.r.range(0.0, 60.0) * c.u.max(0.6);
    while x < c.w {
        let bw = c.r.range(90.0, 220.0) * c.u.max(0.6);
        let top = c.h * c.r.range(0.25, 0.75);
        ink.pl(&ID, &[(x, c.h), (x, top), (x + bw, top), (x + bw, c.h)]);
        match c.r.int(4) {
            0 => ink.pl(&ID, &[(x, top), (x + bw * 0.5, top - bw * 0.3), (x + bw, top)]),
            1 => ink.arc(&ID, x + bw * 0.5, top, bw * 0.3, PI, TAU),
            _ => ink.seg((x - 4.0, top - 6.0), (x + bw + 4.0, top - 6.0)),
        }
        let (cols, gx) = {
            let n = ((bw - win) / (win * 2.2)).max(1.0) as usize;
            (n, (bw - n as f32 * win) / (n as f32 + 1.0))
        };
        let mut y = top + win * 2.0;
        let mut floor = 0;
        while y + win < c.h - win {
            if floor % 3 == 2 {
                ink.seg((x, y - win * 0.5), (x + bw, y - win * 0.5));
            }
            for k in 0..cols {
                let wx = x + gx + k as f32 * (win + gx);
                windows.push((wx, y, wx + win, y + win * 1.4));
            }
            y += win * 2.4;
            floor += 1;
        }
        if windows.len() * 2 + ink.cost() > c.s.budget / 2 {
            break;
        }
        x += bw + c.r.range(0.0, 30.0) * c.u.max(0.6);
    }
    let (line, acc) = (c.p.ink[1], c.p.ink[0]);
    let a = c.r.range(0.18, 0.26);
    c.s.rects(&windows, acc, a * 0.6);
    ink.flush(c, line, a, (line, 0.0));
}

/// Architektonisch: Fachwerkträger (Warren/Pratt) in Reihen, dazu Stützen.
pub(super) fn truss(c: &mut Ctx) {
    let row = gap(c, 110.0, 170.0);
    let depth = row * c.r.range(0.3, 0.45);
    let panel = depth * c.r.range(1.0, 1.6);
    let pratt = c.r.chance(0.5);
    let mut ink = Ink::default();
    let mut posts = Ink::default();
    let rows = (c.h / row).ceil() as i32 + 1;
    for j in 0..rows {
        let y0 = (j as f32 + 0.3) * row;
        let y1 = y0 + depth;
        ink.seg((0.0, y0), (c.w, y0));
        ink.seg((0.0, y1), (c.w, y1));
        let off = if j % 2 != 0 { panel * 0.5 } else { 0.0 };
        let n = (c.w / panel) as i32 + 2;
        for i in -1..n {
            let x = i as f32 * panel + off;
            if pratt {
                ink.seg((x, y0), (x, y1));
                if (x + panel * 0.5) < c.w * 0.5 { ink.seg((x, y0), (x + panel, y1)) } else { ink.seg((x, y1), (x + panel, y0)) };
            } else if i % 2 == 0 {
                ink.seg((x, y1), (x + panel, y0));
            } else {
                ink.seg((x, y0), (x + panel, y1));
            }
        }
    }
    let colgap = row * c.r.range(2.5, 4.0);
    let mut x = colgap * 0.5;
    while x < c.w {
        posts.seg((x - 3.0, 0.0), (x - 3.0, c.h));
        posts.seg((x + 3.0, 0.0), (x + 3.0, c.h));
        x += colgap;
    }
    let line = c.p.ink[1];
    let a = c.r.range(0.14, 0.22);
    posts.flush(c, line, a * 0.5, (line, 0.0));
    ink.flush(c, line, a, (line, 0.0));
}

/// Parkettierung: Waben – dicht gepackte Kreise mit eingeschriebenen
/// Sechsecken und dem Dreiecksnetz der Mittelpunkte.
pub(super) fn honeycomb(c: &mut Ctx) {
    let g = gap(c, 50.0, 80.0);
    let ang = tilt(c, 0.25);
    let mut net = Ink::default();
    let mut ink = Ink::default();
    let hexes = c.r.chance(0.5);
    for (x, y, i, j) in lattice(c.w, c.h, g, g * 0.866, 0.5, ang, g) {
        for d in [0.0f32, PI / 3.0, PI * 2.0 / 3.0] {
            let q = rot((g * d.cos(), g * d.sin()), ang);
            net.seg((x, y), (x + q.0, y + q.1));
        }
        let at = At { x, y, s: g * 0.5, a: ang, flip: false };
        if hexes {
            let pts: Vec<(f32, f32)> = (0..6).map(|k| {
                let t = k as f32 * PI / 3.0;
                (0.62 * t.cos(), 0.62 * t.sin())
            }).collect();
            ink.pg(&at, &pts);
            if (i + j).rem_euclid(3) == 0 {
                ink.area(&at, &pts);
            }
        } else {
            ink.ring(&at, 0.0, 0.0, 1.0);
            ink.ring(&at, 0.0, 0.0, 0.45);
        }
    }
    let (line, acc) = (c.p.ink[1], c.p.ink[0]);
    let a = c.r.range(0.16, 0.26);
    net.flush(c, line, 0.06, (line, 0.0));
    ink.flush(c, line, a, (acc, 0.07));
}

/// Parkettierung: Kairo-Fünfecke (verzahnt, je zwei Quadrate abwechselnd
/// waagrecht und senkrecht geteilt).
pub(super) fn cairo(c: &mut Ctx) {
    let s = gap(c, 60.0, 100.0);
    let b = c.r.range(0.14, 0.24);
    let ang = tilt(c, 0.3);
    let mut ink = Ink::default();
    let mut tint = Ink::default();
    let tinted = c.r.chance(0.6);
    for (x, y, i, j) in lattice(c.w, c.h, s, s, 0.0, ang, s) {
        let at = At { x, y, s: s * 0.5, a: ang, flip: false };
        let (p, q) = if (i + j).rem_euclid(2) == 0 { ((-b * 2.0, 0.0), (b * 2.0, 0.0)) } else { ((0.0, -b * 2.0), (0.0, b * 2.0)) };
        ink.pl(&at, &[p, q]);
        if (i + j).rem_euclid(2) == 0 {
            ink.pl(&at, &[(-1.0, -1.0), p, (-1.0, 1.0)]);
            ink.pl(&at, &[(1.0, -1.0), q, (1.0, 1.0)]);
            if tinted && (i + 2 * j).rem_euclid(4) == 0 {
                tint.area(&at, &[(-1.0, -1.0), (1.0, -1.0), q, p]);
            }
        } else {
            ink.pl(&at, &[(-1.0, -1.0), p, (1.0, -1.0)]);
            ink.pl(&at, &[(-1.0, 1.0), q, (1.0, 1.0)]);
        }
    }
    let (line, acc) = (c.p.ink[1], c.p.ink[0]);
    let a = c.r.range(0.18, 0.28);
    tint.flush(c, line, 0.0, (acc, 0.08));
    ink.flush(c, line, a, (line, 0.0));
}

/// Parkettierung: Truchet-Kacheln – Viertelbögen, zufällig gedreht, ergeben
/// verschlungene Bahnen (doppelt gezogen).
pub(super) fn truchet(c: &mut Ctx) {
    let mut s = gap(c, 40.0, 70.0);
    let double = c.r.chance(0.6);
    for _ in 0..4 {
        let steps = Ink::steps(&At { s: s * 0.5, ..ID }, PI / 2.0) as f32;
        let need = (c.w + 2.0 * s) * (c.h + 2.0 * s) / (s * s) * steps * 4.0 * if double { 2.0 } else { 1.0 } / room(c);
        if need <= 1.0 {
            break;
        }
        s *= need.sqrt() * 1.05;
    }
    let mut ink = Ink::default();
    for (x, y, _, _) in lattice(c.w, c.h, s, s, 0.0, 0.0, s) {
        let at = At { x, y, s: s * 0.5, a: if c.r.chance(0.5) { 0.0 } else { PI / 2.0 }, flip: false };
        for r in if double { [0.8f32, 1.2].as_slice() } else { [1.0f32].as_slice() } {
            ink.arc(&at, -1.0, -1.0, *r, 0.0, PI / 2.0);
            ink.arc(&at, 1.0, 1.0, *r, PI, PI * 1.5);
        }
    }
    let (line, a) = (c.p.ink[1], c.r.range(0.2, 0.3));
    ink.flush(c, line, a, (line, 0.0));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hankin_square_makes_star() {
        let sq = [(0.0, 0.0), (10.0, 0.0), (10.0, 10.0), (0.0, 10.0)];
        let mut ink = Ink::default();
        let star = hankin(&sq, 60f32.to_radians(), &mut ink);
        assert_eq!(star.len(), 8);
        assert_eq!(ink.segs.len(), 8);
        // Die Spitzen liegen auf den Diagonalen, innerhalb des Quadrats.
        for p in star.iter().skip(1).step_by(2) {
            assert!((p.0 - 5.0).abs() - (p.1 - 5.0).abs() < 1e-3, "{p:?}");
            assert!(p.0 > 0.0 && p.0 < 10.0 && p.1 > 0.0 && p.1 < 10.0, "{p:?}");
        }
    }

    #[test]
    fn lattice_covers_rotated_screen() {
        let pts = lattice(800.0, 600.0, 50.0, 50.0, 0.0, PI / 5.0, 25.0);
        assert!(pts.iter().any(|p| p.0 < 30.0 && p.1 < 30.0));
        assert!(pts.iter().any(|p| p.0 > 770.0 && p.1 > 570.0));
        assert!(pts.iter().all(|p| p.0 > -25.0 && p.1 > -25.0 && p.0 < 825.0 && p.1 < 625.0));
    }
}
