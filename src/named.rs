//! Things the user names and keeps as one text file each: workspaces and
//! workflows. The file name is the name, so they can be edited, copied and
//! backed up with any tool.

use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

use crate::util::{log, w16};

pub struct Store {
    /// Folder in `%APPDATA%\Lightbar`.
    folder: &'static str,
    /// Word in shortcuts.txt: "workspace Coding = …".
    pub kind: &'static str,
}

pub static WORKSPACES: Store = Store { folder: "workspaces", kind: "workspace" };
pub static WORKFLOWS: Store = Store { folder: "workflows", kind: "workflow" };

/// Message for something that has been deleted or renamed meanwhile.
pub fn gone(name: &str) -> String {
    tf!("„{}“ gibt es nicht mehr", "\"{}\" no longer exists", name)
}

impl Store {
    pub fn dir(&self) -> Option<std::path::PathBuf> {
        crate::util::data_dir().map(|d| d.join(self.folder))
    }

    /// Path for a name; `None` if it is not a valid name.
    pub fn file(&self, name: &str) -> Option<std::path::PathBuf> {
        Some(self.dir()?.join(format!("{}.txt", valid_name(name).ok()?)))
    }

    /// The first 20 names, for the bar menu.
    pub fn list(&self) -> Vec<String> {
        let mut v = self.all();
        v.truncate(20);
        v
    }

    /// All names, sorted.
    pub fn all(&self) -> Vec<String> {
        let files = self.dir().and_then(|d| std::fs::read_dir(d).ok()).into_iter().flatten().flatten();
        let mut v: Vec<String> = files
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("txt")))
            .filter_map(|p| p.file_stem().map(|s| s.to_string_lossy().into_owned()))
            .collect();
        v.sort_by_key(|n| n.to_lowercase());
        v
    }

    fn existing(&self, name: &str) -> Result<std::path::PathBuf, String> {
        self.file(name).filter(|p| p.is_file()).ok_or_else(|| gone(name))
    }

    /// Delete (into the recycle bin). The caller has asked the user.
    pub unsafe fn delete(&self, name: &str) -> Result<(), String> {
        if recycle(&self.existing(name)?) {
            log(&format!("{}: in den Papierkorb gelegt", self.kind));
            return Ok(());
        }
        Err(tf!("„{}“ ließ sich nicht löschen", "\"{}\" could not be deleted", name))
    }

    /// Rename; its shortcut in shortcuts.txt follows. Returns the new name.
    pub fn rename(&self, old: &str, new: &str) -> Result<String, String> {
        let new = valid_name(new)?;
        let from = self.existing(old)?;
        let to = self.file(&new).ok_or_else(|| gone(old))?;
        // Only the case changes: then the target is the same file.
        if to.exists() && old.trim().to_lowercase() != new.to_lowercase() {
            return Err(tf!("„{}“ gibt es schon", "\"{}\" already exists", new));
        }
        std::fs::rename(from, to).map_err(|e| {
            log(&format!("{}: nicht umbenannt: {e}", self.kind));
            tf!("„{}“ ließ sich nicht umbenennen", "\"{}\" could not be renamed", old)
        })?;
        crate::shortcuts::rename_target(self.kind, old.trim(), &new);
        Ok(new)
    }

    /// Open the file in Notepad.
    pub unsafe fn edit(&self, name: &str) {
        if let Ok(p) = self.existing(name) {
            crate::util::shell_open("notepad.exe", &format!("\"{}\"", p.display()), SW_SHOWNORMAL);
        }
    }

    /// Show the folder in File Explorer.
    pub unsafe fn open_folder(&self) {
        if let Some(d) = self.dir() {
            let _ = std::fs::create_dir_all(&d);
            crate::util::shell_open("explorer.exe", &format!("\"{}\"", d.display()), SW_SHOWNORMAL);
        }
    }
}

/// A name that can be a file name (pure). Returns it trimmed.
pub fn valid_name(name: &str) -> Result<String, String> {
    let n = name.trim();
    let stem = n.split('.').next().unwrap_or("").trim().to_ascii_uppercase();
    let device = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL") || (stem.len() == 4 && (stem.starts_with("COM") || stem.starts_with("LPT")) && stem.ends_with(|c: char| c.is_ascii_digit()));
    if n.is_empty() || n.chars().count() > 60 || n.ends_with('.') || device || n.chars().any(|c| c.is_control() || "<>:\"/\\|?*".contains(c)) {
        return Err(t!("Dieser Name geht nicht als Dateiname", "This name cannot be used as a file name").into());
    }
    Ok(n.to_string())
}

/// Into the recycle bin, so that it can be brought back.
pub unsafe fn recycle(path: &std::path::Path) -> bool {
    use windows_sys::Win32::UI::Shell::{SHFileOperationW, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, FO_DELETE, SHFILEOPSTRUCTW};
    // A list of paths: ends with an empty one.
    let mut from = w16(&path.to_string_lossy());
    from.push(0);
    let mut op: SHFILEOPSTRUCTW = std::mem::zeroed();
    op.wFunc = FO_DELETE;
    op.pFrom = from.as_ptr();
    op.fFlags = (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI) as u16;
    SHFileOperationW(&mut op) == 0 && op.fAnyOperationsAborted == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_must_be_file_names() {
        assert_eq!(valid_name("  Mein Projekt 2 ").as_deref(), Ok("Mein Projekt 2"));
        for bad in ["", "  ", "..", "a/b", "..\\x", "a:b", "nul", "COM1", "con.x", "x.", "a\nb", &"x".repeat(61)] {
            assert!(valid_name(bad).is_err(), "{bad:?}");
        }
        assert!(valid_name("Common").is_ok() && valid_name("Console").is_ok());
    }
}
