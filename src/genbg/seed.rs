//! Seed-Generator, Zufallszahlen und Rauschen – ohne Tabellen, ohne Windows.
//!
//! Alles ist deterministisch aus einem 64-Bit-Seed: Derselbe Seed ergibt auf
//! jedem Rechner dasselbe Bild. Rauschen wird aus einem Hash berechnet statt
//! aus Permutationstabellen, belegt also keinen Speicher.

/// SplitMix64: klein, schnell, gute Verteilung – für Grafik reicht das.
#[derive(Clone)]
pub struct Rng(u64);

pub fn mix64(mut z: u64) -> u64 {
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

impl Rng {
    pub fn new(seed: u64) -> Self {
        Rng(mix64(seed ^ 0x9E37_79B9_7F4A_7C15))
    }
    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        mix64(self.0)
    }
    /// Gleichverteilt in [0, 1).
    pub fn f(&mut self) -> f32 {
        (self.next_u64() >> 40) as f32 / (1u64 << 24) as f32
    }
    pub fn range(&mut self, a: f32, b: f32) -> f32 {
        a + (b - a) * self.f()
    }
    /// Ganzzahl in 0..n (n = 0 ergibt 0).
    pub fn int(&mut self, n: u32) -> u32 {
        if n == 0 {
            return 0;
        }
        (((self.next_u64() >> 32) * n as u64) >> 32) as u32
    }
    pub fn chance(&mut self, p: f32) -> bool {
        self.f() < p
    }
    /// Etwa normalverteilt (Mittel 0, Streuung ~1).
    pub fn gauss(&mut self) -> f32 {
        (self.f() + self.f() + self.f() + self.f() - 2.0) * 1.732
    }
    pub fn pick<'a, T>(&mut self, v: &'a [T]) -> &'a T {
        &v[self.int(v.len() as u32) as usize]
    }
    /// Unabhängiger Teilstrom (z. B. je Bildschirm), ohne diesen zu verbrauchen.
    pub fn fork(&self, salt: u64) -> Rng {
        Rng::new(self.0 ^ mix64(salt.wrapping_add(1)))
    }
}

/// Neuer Seed für eine Sitzung: Uhrzeit (ns), Prozess-ID und eine Stack-Adresse
/// (ASLR) und ein Zähler gemischt – auch zwei Aufrufe im selben Takt unterscheiden sich.
pub fn fresh() -> u64 {
    let ns = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(0);
    static CALLS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = CALLS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let local = 0u8;
    let addr = &local as *const u8 as u64;
    mix64(ns ^ (std::process::id() as u64).rotate_left(32) ^ addr.rotate_left(17) ^ mix64(n))
}

/// Gradientenrauschen (Perlin-artig) aus einem Hash.
#[derive(Clone, Copy)]
pub struct Noise {
    seed: u32,
}

#[inline]
fn hash(x: i32, y: i32, seed: u32) -> u32 {
    let mut h = (x as u32).wrapping_mul(0x8DA6_B343) ^ (y as u32).wrapping_mul(0xD816_3841) ^ seed.wrapping_mul(0xCB1A_B31F);
    h ^= h >> 13;
    h = h.wrapping_mul(0x5BD1_E995);
    h ^ (h >> 15)
}

#[inline]
fn fade(t: f32) -> f32 {
    t * t * t * (t * (t * 6.0 - 15.0) + 10.0)
}

#[inline]
fn grad(h: u32, dx: f32, dy: f32) -> f32 {
    // 8 Richtungen genügen, kein trigonometrischer Aufruf.
    match h & 7 {
        0 => dx + dy,
        1 => dx - dy,
        2 => -dx + dy,
        3 => -dx - dy,
        4 => dx * 1.414,
        5 => -dx * 1.414,
        6 => dy * 1.414,
        _ => -dy * 1.414,
    }
}

impl Noise {
    pub fn new(seed: u64) -> Self {
        Noise { seed: (mix64(seed) >> 32) as u32 }
    }
    /// Etwa in [-1, 1].
    pub fn get(&self, x: f32, y: f32) -> f32 {
        let (fx, fy) = (x.floor(), y.floor());
        let (ix, iy) = (fx as i32, fy as i32);
        let (dx, dy) = (x - fx, y - fy);
        let (u, v) = (fade(dx), fade(dy));
        let s = self.seed;
        let a = grad(hash(ix, iy, s), dx, dy);
        let b = grad(hash(ix + 1, iy, s), dx - 1.0, dy);
        let c = grad(hash(ix, iy + 1, s), dx, dy - 1.0);
        let d = grad(hash(ix + 1, iy + 1, s), dx - 1.0, dy - 1.0);
        let ab = a + (b - a) * u;
        let cd = c + (d - c) * u;
        (ab + (cd - ab) * v) * 0.7
    }
    /// Fraktales Rauschen (mehrere Oktaven), etwa in [-1, 1].
    pub fn fbm(&self, x: f32, y: f32, octaves: u32) -> f32 {
        let (mut sum, mut amp, mut f, mut norm) = (0.0, 1.0, 1.0, 0.0);
        for o in 0..octaves {
            // Jede Oktave leicht verdreht und verschoben: keine sichtbaren Raster.
            let (rx, ry) = (x * 0.8 - y * 0.6, x * 0.6 + y * 0.8);
            let (px, py) = if o % 2 == 0 { (x, y) } else { (rx, ry) };
            sum += amp * self.get(px * f + o as f32 * 17.3, py * f - o as f32 * 9.1);
            norm += amp;
            amp *= 0.5;
            f *= 2.03;
        }
        sum / norm
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deterministic() {
        let (mut a, mut b) = (Rng::new(42), Rng::new(42));
        for _ in 0..100 {
            assert_eq!(a.next_u64(), b.next_u64());
        }
        assert_ne!(Rng::new(1).next_u64(), Rng::new(2).next_u64());
    }

    #[test]
    fn ranges() {
        let mut r = Rng::new(7);
        for _ in 0..10_000 {
            let f = r.f();
            assert!((0.0..1.0).contains(&f));
            assert!(r.int(5) < 5);
        }
        assert_eq!(r.int(0), 0);
    }

    #[test]
    fn noise_bounded_and_smooth() {
        let n = Noise::new(3);
        let mut prev = n.get(0.0, 0.5);
        for i in 1..2000 {
            let x = i as f32 * 0.01;
            let v = n.get(x, 0.5);
            assert!(v.abs() <= 1.0, "{v}");
            assert!((v - prev).abs() < 0.05);
            prev = v;
            assert!(n.fbm(x, x * 0.3, 4).abs() <= 1.0);
        }
    }

    #[test]
    fn fresh_seeds_differ() {
        assert_ne!(fresh(), fresh());
    }
}
