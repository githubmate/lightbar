//! Recently used commands: `%APPDATA%\Lightbar\commands.txt`, one command id
//! per line, newest first. Only ids of apps, settings pages, workspaces and
//! Lightbar's own commands: never what was typed, no files, windows, web
//! addresses or questions to the AI (those commands have no id).

const MAX: usize = 20;

fn path() -> Option<std::path::PathBuf> {
    crate::util::data_dir().map(|d| d.join("commands.txt"))
}

fn parse(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for l in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if out.len() < MAX && !out.iter().any(|o| o == l) {
            out.push(l.to_string());
        }
    }
    out
}

/// `id` moves to the front; the list stays bounded.
fn push(list: &mut Vec<String>, id: &str) {
    list.retain(|l| l != id);
    list.insert(0, id.to_string());
    list.truncate(MAX);
}

pub fn load() -> Vec<String> {
    path().and_then(|p| std::fs::read_to_string(p).ok()).map(|t| parse(&t)).unwrap_or_default()
}

pub fn remember(id: &str) {
    if !crate::settings::get().command_history || id.contains(['\n', '\r']) {
        return;
    }
    let Some(p) = path() else { return };
    let mut list = load();
    push(&mut list, id);
    if let Err(e) = crate::util::write_atomic(&p, (list.join("\n") + "\n").as_bytes()) {
        crate::util::log(&format!("Command Center: history not saved ({e})"));
    }
}

pub fn clear() {
    let Some(p) = path() else { return };
    match std::fs::remove_file(p) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => crate::util::log(&format!("Command Center: history not cleared ({e})")),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn newest_first_without_duplicates_and_bounded() {
        let mut l = parse("a\n\n b \na\nc\n");
        assert_eq!(l, ["a", "b", "c"]);
        push(&mut l, "c");
        assert_eq!(l, ["c", "a", "b"]);
        for i in 0..50 {
            push(&mut l, &format!("n{i}"));
        }
        assert_eq!(l.len(), MAX);
        assert_eq!(l[0], "n49");
        assert_eq!(parse(&l.join("\n")), l);
    }
}
