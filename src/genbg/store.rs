//! Sitzungsspeicher `%APPDATA%\Lightbar\background.txt`: nur Seed, Muster und
//! Palette des aktuellen Bilds, der gesperrte Favorit und die zuletzt
//! gezeigten Muster – ein paar Dutzend Byte, nie ein Bild.

use super::generator::Spec;

/// So viele zuletzt gezeigte Muster werden beim Würfeln übersprungen.
pub const RECENT: usize = 8;

#[derive(Default, Debug, PartialEq)]
pub struct Saved {
    pub current: Option<Spec>,
    /// Gesperrter Lieblingshintergrund: gilt bei jedem Start.
    pub favorite: Option<Spec>,
    /// Zuletzt gezeigte Muster (Schlüssel), neueste zuerst.
    pub recent: Vec<String>,
}

impl Saved {
    /// Neues aktuelles Bild merken (und in den Verlauf schreiben).
    pub fn show(&mut self, spec: Spec) {
        self.current = Some(spec);
        self.recent.retain(|k| k != spec.key());
        self.recent.insert(0, spec.key().to_string());
        self.recent.truncate(RECENT);
    }
}

pub fn parse(text: &str) -> Saved {
    let mut s = Saved::default();
    for line in text.lines() {
        let Some((k, v)) = line.split_once('=') else { continue };
        match k.trim() {
            "current" => s.current = Spec::decode(v),
            "favorite" => s.favorite = Spec::decode(v),
            "recent" => s.recent = v.split(',').map(|k| k.trim().to_string()).filter(|k| super::patterns::find(k).is_some()).take(RECENT).collect(),
            _ => {}
        }
    }
    s
}

pub fn serialize(s: &Saved) -> String {
    let mut t = String::from("# Lightbar: generativer Hintergrund (nur Seed und Auswahl, kein Bild)\n");
    if let Some(c) = &s.current {
        t += &format!("current = {}\n", c.encode());
    }
    if let Some(f) = &s.favorite {
        t += &format!("favorite = {}\n", f.encode());
    }
    t += &format!("recent = {}\n", s.recent.join(","));
    t
}

fn path() -> Option<std::path::PathBuf> {
    crate::util::data_dir().map(|d| d.join("background.txt"))
}

pub fn load() -> Saved {
    path().and_then(|p| std::fs::read(p).ok()).map(|b| parse(&String::from_utf8_lossy(&b))).unwrap_or_default()
}

pub fn save(s: &Saved) {
    let Some(p) = path() else { return };
    if let Err(e) = crate::util::write_atomic(&p, serialize(s).as_bytes()) {
        crate::util::log(&format!("background.txt nicht speicherbar ({e})"));
    }
}

#[cfg(test)]
mod tests {
    use super::super::palette::PaletteId;
    use super::*;

    #[test]
    fn round_trip() {
        let mut s = Saved::default();
        s.show(Spec { seed: 1, pattern: 0, palette: PaletteId::Dark });
        s.show(Spec { seed: 2, pattern: 5, palette: PaletteId::Aurora });
        s.favorite = Some(Spec { seed: 3, pattern: 2, palette: PaletteId::Mono });
        assert_eq!(parse(&serialize(&s)), s);
        assert_eq!(s.recent.len(), 2);
    }

    #[test]
    fn recent_is_capped_and_unique() {
        let mut s = Saved::default();
        for i in 0..40 {
            s.show(Spec { seed: i, pattern: (i % 12) as usize, palette: PaletteId::Dark });
        }
        assert_eq!(s.recent.len(), RECENT);
        let mut u = s.recent.clone();
        u.sort();
        u.dedup();
        assert_eq!(u.len(), RECENT);
        // Viele Sitzungen: Datei bleibt gleich klein.
        assert!(serialize(&s).len() < 400);
    }

    #[test]
    fn garbage_is_ignored() {
        let s = parse("current = ???\nrecent = flow,unknown,topography\nfoo=bar\n");
        assert_eq!(s.current, None);
        assert_eq!(s.recent, vec!["flow".to_string(), "topography".to_string()]);
    }
}
