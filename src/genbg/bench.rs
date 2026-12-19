//! Messung (`lightbar.exe --bg-bench <ordner>`): erzeugt und zeichnet jedes
//! Muster auf typischen Auflösungen mit dem echten GDI-Backend und schreibt
//! Zeiten, Speicher und GDI-Objekte nach `<ordner>\bench.txt`, dazu je Muster
//! ein kleines Vorschaubild (BMP, nur für die Prüfung – die Shell schreibt nie
//! ein Bild). Läuft ohne Fenster, auch auf dem CI-Runner.

use std::fmt::Write as _;
use std::mem::zeroed;
use std::path::Path;
use std::ptr::null_mut;
use std::time::Instant;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetGuiResources, GetProcessTimes, GR_GDIOBJECTS};

use super::generator::{self, Complexity, Params, Spec};
use super::palette::PaletteId;
use super::patterns;
use super::render;
use super::store;

#[derive(Clone, Copy, Default)]
struct Mem {
    ws: usize,
    private: usize,
    gdi: u32,
}

unsafe fn mem() -> Mem {
    let mut c: PROCESS_MEMORY_COUNTERS_EX = zeroed();
    c.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
    K32GetProcessMemoryInfo(GetCurrentProcess(), &mut c as *mut _ as *mut PROCESS_MEMORY_COUNTERS, c.cb);
    Mem { ws: c.WorkingSetSize, private: c.PrivateUsage, gdi: GetGuiResources(GetCurrentProcess(), GR_GDIOBJECTS) }
}

unsafe fn cpu_ms() -> f64 {
    let (mut a, mut b, mut k, mut u): (FILETIME, FILETIME, FILETIME, FILETIME) = (zeroed(), zeroed(), zeroed(), zeroed());
    GetProcessTimes(GetCurrentProcess(), &mut a, &mut b, &mut k, &mut u);
    let t = |f: FILETIME| ((f.dwHighDateTime as u64) << 32 | f.dwLowDateTime as u64) as f64 / 10_000.0;
    t(k) + t(u)
}

fn kb(b: usize) -> String {
    format!("{:.0} KB", b as f64 / 1024.0)
}

fn signed_kb(a: usize, b: usize) -> String {
    format!("{:+.0} KB", (b as f64 - a as f64) / 1024.0)
}

/// Zeichenziel wie eine Fensterfläche (DIB-Section), gehört nicht zum Hintergrund.
struct Target {
    dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u8,
    w: i32,
    h: i32,
}

impl Target {
    unsafe fn new(w: i32, h: i32) -> Option<Target> {
        let mut bi: BITMAPINFO = zeroed();
        bi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        bi.bmiHeader.biWidth = w;
        bi.bmiHeader.biHeight = -h;
        bi.bmiHeader.biPlanes = 1;
        bi.bmiHeader.biBitCount = 32;
        let dc = CreateCompatibleDC(null_mut());
        let mut bits = null_mut();
        let bmp = CreateDIBSection(dc, &bi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        if bmp.is_null() {
            DeleteDC(dc);
            return None;
        }
        let old = SelectObject(dc, bmp);
        Some(Target { dc, bmp, old, bits: bits as *mut u8, w, h })
    }
    /// Als 24-Bit-BMP speichern.
    unsafe fn save(&self, path: &Path) {
        GdiFlush();
        let row = (self.w as usize * 3).div_ceil(4) * 4;
        let size = 54 + row * self.h as usize;
        let mut f = Vec::with_capacity(size);
        f.extend_from_slice(b"BM");
        f.extend_from_slice(&(size as u32).to_le_bytes());
        f.extend_from_slice(&0u32.to_le_bytes());
        f.extend_from_slice(&54u32.to_le_bytes());
        f.extend_from_slice(&40u32.to_le_bytes());
        f.extend_from_slice(&self.w.to_le_bytes());
        f.extend_from_slice(&self.h.to_le_bytes());
        f.extend_from_slice(&1u16.to_le_bytes());
        f.extend_from_slice(&24u16.to_le_bytes());
        f.extend_from_slice(&[0u8; 24]);
        let px = std::slice::from_raw_parts(self.bits, self.w as usize * self.h as usize * 4);
        for y in (0..self.h as usize).rev() {
            let start = f.len();
            for x in 0..self.w as usize {
                let i = (y * self.w as usize + x) * 4;
                f.extend_from_slice(&px[i..i + 3]);
            }
            f.resize(start + row, 0);
        }
        let _ = std::fs::write(path, f);
    }
}

impl Drop for Target {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            DeleteObject(self.bmp);
            DeleteDC(self.dc);
        }
    }
}

/// Ein Bild wie beim Zeichnen eines Fensters: Szene erzeugen, bandweise zeichnen.
/// Zurück: (Erzeugen ms, Zeichnen ms, Szene-Bytes, Bandpuffer-Bytes, Spitze privat).
unsafe fn frame(t: &Target, spec: &Spec, c: Complexity, budget: usize, calm: bool) -> (f64, f64, usize, usize, usize) {
    let t0 = Instant::now();
    let scene = generator::compose(spec, &Params { w: t.w, h: t.h, complexity: c, t: 0.0, calm, monitor: 0 });
    let gen = t0.elapsed().as_secs_f64() * 1000.0;
    let bytes = scene.bytes();
    let mut peak = 0usize;
    let t1 = Instant::now();
    let area = RECT { left: 0, top: 0, right: t.w, bottom: t.h };
    let st = render::paint_into(t.dc, &area, Some(&scene), budget, &mut |_| {
        // Mitten im Zeichnen: Szene und Bandpuffer sind belegt.
        peak = peak.max(mem().private);
    });
    GdiFlush();
    let draw = t1.elapsed().as_secs_f64() * 1000.0;
    drop(scene);
    (gen, draw, bytes, st.band_bytes, peak)
}

pub unsafe fn run(dir: &Path) {
    let _ = std::fs::create_dir_all(dir);
    let mut out = String::new();
    let base = mem();
    let _ = writeln!(out, "Lightbar generativer Hintergrund – Messung ({} Muster, {} Paletten)", patterns::ALL.len(), PaletteId::ALL.len());
    let _ = writeln!(out, "Prozess vor dem ersten Bild: Arbeitssatz {}, privat {}, GDI-Objekte {}\n", kb(base.ws), kb(base.private), base.gdi);

    // 1. Jedes Muster auf 1920×1080 (mittlere Komplexität) + Vorschau.
    let _ = writeln!(out, "Muster (1920x1080, mittel)       erzeugen  zeichnen  Szene     Band    Spitze privat");
    let mut worst = (0.0f64, "");
    if let Some(t) = Target::new(1920, 1080) {
        let after_target = mem();
        for (i, p) in patterns::ALL.iter().enumerate() {
            let spec = Spec { seed: 0x5eed_0000 + i as u64 * 977, pattern: i, palette: PaletteId::ALL[i % PaletteId::ALL.len()] };
            let (g, d, b, band, peak) = frame(&t, &spec, Complexity::Medium, render::BAND_BYTES, true);
            if g + d > worst.0 {
                worst = (g + d, p.key);
            }
            let _ = writeln!(out, "  {:<20} {:<9} {:7.1} ms {:7.1} ms {:>8} {:>8} {:>10}", p.key, spec.palette.key(), g, d, kb(b), kb(band), signed_kb(after_target.private, peak));
        }
    }
    let _ = writeln!(out, "  langsamstes Muster: {} ({:.1} ms)\n", worst.1, worst.0);

    // Vorschaubilder (klein, für die Durchsicht).
    if let Some(t) = Target::new(960, 540) {
        for (i, p) in patterns::ALL.iter().enumerate() {
            let spec = Spec { seed: 0x5eed_0000 + i as u64 * 977, pattern: i, palette: PaletteId::ALL[i % PaletteId::ALL.len()] };
            frame(&t, &spec, Complexity::Medium, render::BAND_BYTES, true);
            t.save(&dir.join(format!("{:02}-{}.bmp", i, p.key)));
        }
    }

    // 2. Auflösungen, Seitenverhältnisse, Komplexität, Sparmodus.
    let _ = writeln!(out, "Auflösungen (Mittel über alle Muster)   erzeugen+zeichnen  max  Szene max  Band  [Vollbild-Bitmap zum Vergleich]");
    for &(w, h) in &[(1366, 768), (1920, 1080), (2560, 1440), (3840, 2160), (3440, 1440), (1080, 1920)] {
        for (c, budget, name) in [(Complexity::Low, render::BAND_BYTES_LOW, "Sparmodus"), (Complexity::Medium, render::BAND_BYTES, "mittel"), (Complexity::High, render::BAND_BYTES, "hoch")] {
            let Some(t) = Target::new(w, h) else { continue };
            let (mut sum, mut max, mut bmax, mut band) = (0.0, 0.0f64, 0usize, 0usize);
            for i in 0..patterns::ALL.len() {
                let spec = Spec { seed: 0xabc0 + i as u64, pattern: i, palette: PaletteId::ALL[(i * 3) % PaletteId::ALL.len()] };
                let (g, d, b, bb, _) = frame(&t, &spec, c, budget, true);
                sum += g + d;
                max = max.max(g + d);
                bmax = bmax.max(b);
                band = bb;
            }
            let _ = writeln!(out, "  {:>4}x{:<4} {:<9}            {:7.1} ms {:7.1} ms {:>9} {:>8}  [{}]", w, h, name, sum / patterns::ALL.len() as f64, max, kb(bmax), kb(band), kb(w as usize * h as usize * 4));
        }
    }

    // 3. Wechsel des Hintergrunds und Dauerlast: Speicher und GDI-Objekte vorher/nachher.
    let rounds = 300;
    if let Some(t) = Target::new(1920, 1080) {
        // Einmal warm laufen (Heap, Schriftcache usw.).
        for i in 0..patterns::ALL.len() {
            frame(&t, &Spec { seed: i as u64, pattern: i, palette: PaletteId::Aurora }, Complexity::Medium, render::BAND_BYTES, true);
        }
        let before = mem();
        let cpu0 = cpu_ms();
        let t0 = Instant::now();
        let mut s = 1u64;
        for r in 0..rounds {
            s = super::seed::mix64(s + r as u64);
            let spec = generator::next(s, None, None, &[], None);
            frame(&t, &spec, Complexity::ALL[r % 3], render::BAND_BYTES, r % 2 == 0);
        }
        let wall = t0.elapsed().as_secs_f64() * 1000.0;
        let cpu = cpu_ms() - cpu0;
        let after = mem();
        let _ = writeln!(out, "\nWechsel des Hintergrunds, {rounds}× (1920x1080, alle Muster/Paletten/Komplexitäten):");
        let _ = writeln!(out, "  privat vorher {} → nachher {} ({}), Arbeitssatz {} → {}", kb(before.private), kb(after.private), signed_kb(before.private, after.private), kb(before.ws), kb(after.ws));
        let _ = writeln!(out, "  GDI-Objekte vorher {} → nachher {} (Leck: {})", before.gdi, after.gdi, if after.gdi > before.gdi { "JA" } else { "nein" });
        let _ = writeln!(out, "  im Mittel {:.1} ms je Bild (CPU {:.1} ms)", wall / rounds as f64, cpu / rounds as f64);
        let per = cpu / rounds as f64;
        let _ = writeln!(out, "  Animation (nur wenn eingeschaltet): 1 Bild je max({:.0} ms × {}, 1 s) → höchstens {:.1} % eines Kerns", per, super::COST_FACTOR, per / (per * super::COST_FACTOR as f64).max(1000.0) * 100.0);
    }

    // 4. Viele Anmeldungen: Sitzungsdatei bleibt klein, Muster wiederholen sich nicht.
    let mut saved = store::Saved::default();
    let mut repeats = 0;
    for i in 0..200u64 {
        let recent = saved.recent.clone();
        let spec = generator::next(super::seed::mix64(i), None, None, &saved.recent, saved.current.map(|c| c.palette));
        if recent.iter().any(|k| k == spec.key()) {
            repeats += 1;
        }
        saved = store::parse(&store::serialize(&{
            let mut s = saved;
            s.show(spec);
            s
        }));
    }
    let _ = writeln!(out, "\n200 simulierte Anmeldungen: Wiederholung eines der letzten {} Muster: {repeats}×, Größe background.txt: {} Byte", store::RECENT, store::serialize(&saved).len());

    let end = mem();
    let _ = writeln!(out, "\nProzess am Ende: Arbeitssatz {}, privat {} ({} gegenüber Start), GDI-Objekte {}", kb(end.ws), kb(end.private), signed_kb(base.private, end.private), end.gdi);
    let _ = writeln!(out, "Dauerhaft gehalten im Betrieb: Spec {} Byte + Fensterliste; ohne Animation kein Timer.", std::mem::size_of::<Spec>());
    let _ = std::fs::write(dir.join("bench.txt"), out);
}
