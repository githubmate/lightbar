//! Szene: ein kompakter Satz Zeichenbefehle (Display-Liste) plus ein
//! analytischer Grund (Verlauf mit Lichtflecken). Lebt nur während eines
//! Zeichnens und wird danach freigegeben – gespeichert wird nur der Seed.
//!
//! Farben sind beim Eintragen schon fertig gemischt (Zeichenfarbe mit Deckung
//! gegen den Grund an dieser Stelle). Lange Linien und große Flächen werden in
//! Stücke geteilt, damit die Mischung überall stimmt und das bandweise
//! Zeichnen (siehe `render`) nur die Stücke im Band anfasst.

use super::palette::Rgb;

/// Gleiches Speicherlayout wie Win32 `POINT`.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pt {
    pub x: i32,
    pub y: i32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    /// Linienzug (`Polyline`).
    Line,
    /// Bézierkurven (`PolyBezier`, 3n+1 Punkte).
    Bezier,
    /// Gefülltes Vieleck ohne Rand.
    Fill,
    /// Gefülltes Vieleck mit Rand (`color2`).
    FillStroke,
    /// Einzelne Strecken: Punktpaare (`PolyPolyline`).
    Segments,
    /// Gefüllte Kreise mit Radius `r` je Punkt.
    Dots,
    /// Kreisringe mit Radius `r` je Punkt.
    Rings,
    /// Gefüllte Rechtecke: Punktpaare (links oben, rechts unten).
    Rects,
    /// Dreieck mit Farbverlauf (`GradientFill`), Ecken in `color`, `color2`, `color3`.
    Tri,
}

#[derive(Clone, Copy, Debug)]
pub struct Prim {
    pub kind: Kind,
    pub start: u32,
    pub len: u32,
    pub color: u32,
    pub color2: u32,
    pub color3: u32,
    pub width: u16,
    pub r: u16,
    /// Senkrechte Ausdehnung (für das Aussortieren je Band).
    pub top: i32,
    pub bottom: i32,
}

#[derive(Clone, Copy, Debug)]
pub struct Glow {
    pub x: f32,
    pub y: f32,
    /// Radius in Pixeln.
    pub r: f32,
    pub c: Rgb,
    /// Stärke 0..1.
    pub k: f32,
}

/// Grund: linearer Verlauf zwischen zwei Tönen, darüber weiche Lichtflecken,
/// am Rand leicht abgedunkelt. Wird an den Ecken eines groben Netzes
/// ausgewertet und per `GradientFill` gezeichnet.
#[derive(Clone, Debug)]
pub struct Field {
    pub a: Rgb,
    pub b: Rgb,
    /// Richtung des Verlaufs (Einheitsvektor).
    pub dir: (f32, f32),
    pub glows: [Option<Glow>; 4],
    pub vignette: f32,
    pub w: f32,
    pub h: f32,
}

impl Field {
    pub fn at(&self, x: f32, y: f32) -> Rgb {
        let (u, v) = (x / self.w - 0.5, y / self.h - 0.5);
        let t = (u * self.dir.0 + v * self.dir.1) * 1.2 + 0.5;
        let t = t.clamp(0.0, 1.0);
        let mut c = self.a.mix(self.b, t * t * (3.0 - 2.0 * t));
        for g in self.glows.iter().flatten() {
            let (dx, dy) = (x - g.x, y - g.y);
            let d2 = (dx * dx + dy * dy) / (g.r * g.r);
            if d2 < 6.0 {
                c = c.mix(g.c, g.k * (-d2 * 2.2).exp());
            }
        }
        let e = (u * u + v * v) * self.vignette;
        c.scale(1.0 - e.min(0.6))
    }
}

pub struct Scene {
    pub w: i32,
    pub h: i32,
    pub field: Field,
    /// Kantenlänge der Netzzellen des Grunds in Pixeln.
    pub mesh: i32,
    pub prims: Vec<Prim>,
    pub pts: Vec<Pt>,
    /// Ruhezone in der Mitte (für den Willkommenstext): Zeichenfarben dort schwächer.
    pub calm: bool,
    /// Höchstzahl der Punkte (Speicherdeckel je nach Komplexität).
    pub budget: usize,
    /// Verstärkung der Deckung (heller Grund braucht etwas mehr).
    pub gain: f32,
}

/// Punkte je Stück eines langen Linienzugs.
const CHUNK: usize = 48;
/// Raster für die Farbmischung von Strecken- und Punktgruppen.
const TILES: usize = 6;

fn smooth(a: f32, b: f32, x: f32) -> f32 {
    let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

impl Scene {
    pub fn new(w: i32, h: i32, field: Field, budget: usize) -> Scene {
        let mesh = (w.max(h) / 40).clamp(24, 96);
        Scene { w, h, field, mesh, prims: Vec::new(), pts: Vec::new(), calm: false, budget, gain: 1.0 }
    }

    pub fn full(&self) -> bool {
        self.pts.len() >= self.budget
    }

    /// Dämpfung in der Ruhezone (1 = volle Deckung).
    pub fn calm_at(&self, x: f32, y: f32) -> f32 {
        if !self.calm {
            return 1.0;
        }
        let (u, v) = ((x / self.w as f32 - 0.5) / 0.34, (y / self.h as f32 - 0.47) / 0.2);
        0.3 + 0.7 * smooth(0.55, 1.35, (u * u + v * v).sqrt())
    }

    /// Zeichenfarbe `c` mit Deckung `a` über dem Grund an (x, y).
    pub fn ink(&self, x: f32, y: f32, c: Rgb, a: f32) -> u32 {
        self.field.at(x, y).mix(c, a * self.gain * self.calm_at(x, y)).colorref()
    }

    fn push(&mut self, kind: Kind, pts: &[(f32, f32)], color: u32, color2: u32, width: u16, r: u16) {
        if pts.is_empty() || self.full() {
            return;
        }
        // Speicherdeckel: Gruppen kürzen (Paare bleiben ganz), Flächen auslassen.
        let room = self.budget - self.pts.len();
        let pts = if pts.len() <= room {
            pts
        } else {
            match kind {
                Kind::Line if room >= 2 => &pts[..room],
                Kind::Dots | Kind::Rings => &pts[..room],
                Kind::Segments | Kind::Rects if room >= 2 => &pts[..room & !1],
                _ => {
                    self.pts.truncate(self.budget);
                    self.budget = self.pts.len();
                    return;
                }
            }
        };
        let start = self.pts.len() as u32;
        let (mut top, mut bottom) = (i32::MAX, i32::MIN);
        for &(x, y) in pts {
            let p = Pt { x: x.round() as i32, y: y.round() as i32 };
            top = top.min(p.y);
            bottom = bottom.max(p.y);
            self.pts.push(p);
        }
        let grow = r as i32 + width as i32;
        self.prims.push(Prim { kind, start, len: pts.len() as u32, color, color2, color3: 0, width: width.max(1), r, top: top - grow, bottom: bottom + grow });
    }

    fn center(pts: &[(f32, f32)]) -> (f32, f32) {
        let n = pts.len().max(1) as f32;
        let (sx, sy) = pts.iter().fold((0.0, 0.0), |a, p| (a.0 + p.0, a.1 + p.1));
        (sx / n, sy / n)
    }

    /// Linienzug; lange Züge in Stücken (je eigene Mischfarbe).
    pub fn line(&mut self, pts: &[(f32, f32)], c: Rgb, a: f32, width: u16) {
        if pts.len() < 2 {
            return;
        }
        let mut i = 0;
        while i + 1 < pts.len() {
            let end = (i + CHUNK).min(pts.len() - 1);
            let part = &pts[i..=end];
            let (cx, cy) = Self::center(part);
            let col = self.ink(cx, cy, c, a);
            self.push(Kind::Line, part, col, 0, width, 0);
            i = end;
        }
    }

    /// Geschlossener Linienzug.
    pub fn ring_line(&mut self, pts: &[(f32, f32)], c: Rgb, a: f32, width: u16) {
        if pts.len() < 3 {
            return;
        }
        let mut v = pts.to_vec();
        v.push(pts[0]);
        self.line(&v, c, a, width);
    }

    /// Bézierkurven (3n+1 Punkte); Stücke an Kurvengrenzen.
    pub fn bezier(&mut self, pts: &[(f32, f32)], c: Rgb, a: f32, width: u16) {
        if pts.len() < 4 {
            return;
        }
        let per = 15; // 5 Kurven je Stück
        let mut i = 0;
        while i + 3 < pts.len() {
            let end = (i + per).min((pts.len() - 1) / 3 * 3);
            let part = &pts[i..=end];
            let (cx, cy) = Self::center(part);
            let col = self.ink(cx, cy, c, a);
            self.push(Kind::Bezier, part, col, 0, width, 0);
            i = end;
        }
    }

    /// Vieleck, gefüllt und/oder umrandet; Farben in der Mitte gemischt.
    pub fn poly(&mut self, pts: &[(f32, f32)], fill: Option<(Rgb, f32)>, stroke: Option<(Rgb, f32)>) {
        if pts.len() < 3 {
            return;
        }
        let (cx, cy) = Self::center(pts);
        match (fill, stroke) {
            (Some((f, fa)), Some((s, sa))) => {
                let (fc, sc) = (self.ink(cx, cy, f, fa), self.ink(cx, cy, s, sa));
                self.push(Kind::FillStroke, pts, fc, sc, 1, 0);
            }
            (Some((f, fa)), None) => {
                let fc = self.ink(cx, cy, f, fa);
                self.push(Kind::Fill, pts, fc, 0, 1, 0);
            }
            (None, Some((s, sa))) => self.ring_line(pts, s, sa, 1),
            (None, None) => {}
        }
    }

    /// Fläche über die ganze Breite (z. B. Flüssigkeitsschichten): in
    /// senkrechte Streifen geteilt, jede mit eigener Mischfarbe.
    /// `upper`/`lower`: Ober- und Unterkante als Funktion von x.
    pub fn band(&mut self, xs: &[f32], upper: &[f32], lower: &[f32], c: Rgb, a: f32) {
        let n = xs.len();
        if n < 2 {
            return;
        }
        // Streifen von etwa 24 px: Farbsprünge zwischen Streifen bleiben unsichtbar.
        let per = ((24.0 / ((xs[n - 1] - xs[0]) / (n - 1) as f32).max(1.0)) as usize).max(2);
        let mut i = 0;
        let mut poly: Vec<(f32, f32)> = Vec::with_capacity(per * 2 + 2);
        while i + 1 < n {
            let end = (i + per).min(n - 1);
            poly.clear();
            for j in i..=end {
                poly.push((xs[j], upper[j]));
            }
            for j in (i..=end).rev() {
                poly.push((xs[j], lower[j]));
            }
            let (cx, cy) = Self::center(&poly);
            let col = self.ink(cx, cy, c, a);
            // Streifen um ein Pixel überlappen: keine Haarlinien an den Nähten.
            if let Some(p) = poly.get_mut(end - i) {
                p.0 += 1.0;
            }
            let k = poly.len() - (end - i) - 1;
            poly[k].0 += 1.0;
            self.push(Kind::Fill, &poly, col, 0, 1, 0);
            i = end;
        }
    }

    fn tile(&self, x: f32, y: f32) -> usize {
        let tx = ((x / self.w as f32 * TILES as f32) as isize).clamp(0, TILES as isize - 1) as usize;
        let ty = ((y / self.h as f32 * TILES as f32) as isize).clamp(0, TILES as isize - 1) as usize;
        ty * TILES + tx
    }

    /// Viele Strecken gleicher Farbe, nach Kacheln gruppiert (Mischfarbe je Kachel).
    pub fn segments(&mut self, segs: &[(f32, f32, f32, f32)], c: Rgb, a: f32) {
        if segs.is_empty() {
            return;
        }
        let mut order: Vec<(u16, u32)> = segs.iter().enumerate().map(|(i, s)| (self.tile((s.0 + s.2) * 0.5, (s.1 + s.3) * 0.5) as u16, i as u32)).collect();
        order.sort_unstable();
        let mut buf: Vec<(f32, f32)> = Vec::new();
        let mut k = 0;
        while k < order.len() {
            let t = order[k].0;
            buf.clear();
            while k < order.len() && order[k].0 == t {
                let s = segs[order[k].1 as usize];
                buf.push((s.0, s.1));
                buf.push((s.2, s.3));
                k += 1;
            }
            let (tx, ty) = ((t as usize % TILES) as f32 + 0.5, (t as usize / TILES) as f32 + 0.5);
            let col = self.ink(tx / TILES as f32 * self.w as f32, ty / TILES as f32 * self.h as f32, c, a);
            self.push(Kind::Segments, &buf, col, 0, 1, 0);
        }
    }

    /// Viele gleich große Punkte (gefüllt oder als Ring), nach Kacheln gruppiert.
    pub fn dots(&mut self, pts: &[(f32, f32)], r: f32, c: Rgb, a: f32, ring: bool) {
        if pts.is_empty() {
            return;
        }
        let mut order: Vec<(u16, u32)> = pts.iter().enumerate().map(|(i, p)| (self.tile(p.0, p.1) as u16, i as u32)).collect();
        order.sort_unstable();
        let mut buf: Vec<(f32, f32)> = Vec::new();
        let mut k = 0;
        let r = r.round().clamp(0.0, 4000.0) as u16;
        while k < order.len() {
            let t = order[k].0;
            buf.clear();
            while k < order.len() && order[k].0 == t {
                buf.push(pts[order[k].1 as usize]);
                k += 1;
            }
            let (cx, cy) = Self::center(&buf);
            let col = self.ink(cx, cy, c, a);
            self.push(if ring { Kind::Rings } else { Kind::Dots }, &buf, col, 0, 1, r);
        }
    }

    /// Ein Kreis (Ring oder gefüllt) – Farbe in der Mitte gemischt.
    pub fn circle(&mut self, x: f32, y: f32, r: f32, c: Rgb, a: f32, ring: bool) {
        if r > self.w.max(self.h) as f32 * 0.12 && ring {
            // Große Ringe als Linienzug: Mischfarbe stückweise richtig.
            let n = ((r * 0.25) as usize).clamp(48, 720);
            let pts: Vec<(f32, f32)> = (0..n).map(|i| {
                let t = i as f32 / n as f32 * std::f32::consts::TAU;
                (x + r * t.cos(), y + r * t.sin())
            }).collect();
            self.ring_line(&pts, c, a, 1);
            return;
        }
        let col = self.ink(x, y, c, a);
        let r16 = r.round().clamp(0.0, 30000.0) as u16;
        self.push(if ring { Kind::Rings } else { Kind::Dots }, &[(x, y)], col, 0, 1, r16);
    }

    /// Gefüllte Rechtecke (x0, y0, x1, y1) einer Farbe, nach Kacheln gruppiert.
    pub fn rects(&mut self, rs: &[(f32, f32, f32, f32)], c: Rgb, a: f32) {
        if rs.is_empty() {
            return;
        }
        let mut order: Vec<(u16, u32)> = rs.iter().enumerate().map(|(i, r)| (self.tile((r.0 + r.2) * 0.5, (r.1 + r.3) * 0.5) as u16, i as u32)).collect();
        order.sort_unstable();
        let mut buf: Vec<(f32, f32)> = Vec::new();
        let mut k = 0;
        while k < order.len() {
            let t = order[k].0;
            buf.clear();
            while k < order.len() && order[k].0 == t {
                let r = rs[order[k].1 as usize];
                buf.push((r.0, r.1));
                buf.push((r.2, r.3));
                k += 1;
            }
            let (cx, cy) = Self::center(&buf);
            let col = self.ink(cx, cy, c, a);
            self.push(Kind::Rects, &buf, col, 0, 1, 0);
        }
    }

    /// Dreieck mit Verlauf; Farben je Ecke bereits fertig.
    pub fn tri(&mut self, p: [(f32, f32); 3], c: [Rgb; 3]) {
        if self.full() {
            return;
        }
        let n = self.prims.len();
        self.push(Kind::Tri, &p, c[0].colorref(), c[1].colorref(), 1, 0);
        if let Some(pr) = self.prims.get_mut(n) {
            pr.color3 = c[2].colorref();
        }
    }

    /// Belegter Speicher der Display-Liste in Bytes (für Messungen).
    pub fn bytes(&self) -> usize {
        self.prims.capacity() * std::mem::size_of::<Prim>() + self.pts.capacity() * std::mem::size_of::<Pt>()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn field() -> Field {
        Field { a: Rgb(0.0, 0.0, 0.0), b: Rgb(0.2, 0.2, 0.2), dir: (0.0, 1.0), glows: [None; 4], vignette: 0.0, w: 1000.0, h: 500.0 }
    }

    #[test]
    fn long_lines_are_chunked() {
        let mut s = Scene::new(1000, 500, field(), 1 << 20);
        let pts: Vec<(f32, f32)> = (0..200).map(|i| (i as f32 * 5.0, 250.0)).collect();
        s.line(&pts, Rgb(1.0, 1.0, 1.0), 0.5, 1);
        assert!(s.prims.len() >= 4);
        // Stücke schließen lückenlos aneinander an.
        for w in s.prims.windows(2) {
            assert_eq!(s.pts[(w[0].start + w[0].len - 1) as usize], s.pts[w[1].start as usize]);
        }
    }

    #[test]
    fn budget_caps_points() {
        let mut s = Scene::new(100, 100, field(), 10);
        for _ in 0..10 {
            s.dots(&[(1.0, 1.0), (2.0, 2.0), (3.0, 3.0)], 1.0, Rgb(1.0, 1.0, 1.0), 1.0, false);
        }
        assert!(s.pts.len() <= 12);
    }

    #[test]
    fn ink_mixes_against_field() {
        let s = Scene::new(1000, 500, field(), 100);
        assert_eq!(s.ink(500.0, 0.0, Rgb(1.0, 1.0, 1.0), 0.0), s.field.at(500.0, 0.0).colorref());
        assert_eq!(s.ink(500.0, 0.0, Rgb(1.0, 1.0, 1.0), 1.0), 0xffffff);
    }

    #[test]
    fn segments_grouped_by_tile() {
        let mut s = Scene::new(600, 600, field(), 1 << 20);
        s.segments(&[(10.0, 10.0, 20.0, 20.0), (590.0, 590.0, 580.0, 580.0), (12.0, 12.0, 15.0, 15.0)], Rgb(1.0, 1.0, 1.0), 0.5);
        assert_eq!(s.prims.len(), 2);
        assert_eq!(s.prims.iter().map(|p| p.len).sum::<u32>(), 6);
    }
}
