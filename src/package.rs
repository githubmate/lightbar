//! Installed (MSIX/Store) packages: where they are and what their manifest
//! says about an app. A desktop app in a package (Claude, Windows Terminal …)
//! has no exe path in the app catalog, only its AUMID (`Family!App`).

use std::path::PathBuf;
use std::ptr::null_mut;

use crate::util::w16;

/// What the manifest says about one app of a package.
#[derive(Debug, Default, PartialEq)]
pub struct AppInfo {
    /// A normal desktop program. Only these can run as administrator; Windows
    /// always starts pure Store (UWP) apps in their sandbox.
    pub desktop: bool,
    /// File names of the app's own execution aliases ("wt.exe").
    aliases: Vec<String>,
}

/// Package family of an AUMID; `None` for the IDs of unpackaged apps.
pub fn family(aumid: &str) -> Option<&str> {
    let (family, app) = aumid.split_once('!')?;
    let (name, publisher) = family.rsplit_once('_')?;
    let ok = !app.is_empty() && !name.is_empty() && publisher.len() == 13 && publisher.bytes().all(|b| b.is_ascii_alphanumeric());
    ok.then_some(family)
}

/// Page of the Settings app for one package (permissions, startup, reset …).
pub fn settings_uri(aumid: &str) -> Option<String> {
    family(aumid).map(|f| format!("ms-settings:appsfeatures-app?{f}"))
}

/// Install folders of a package family. The folder changes with every version
/// and `WindowsApps` can't be listed, so Windows has to be asked. Can be more
/// than one, e.g. during an update.
pub fn dirs(family: &str) -> Vec<PathBuf> {
    use windows_sys::Win32::Storage::Packaging::Appx::{GetPackagePathByFullName, GetPackagesByPackageFamily};
    const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
    let family = w16(family);
    unsafe {
        let (mut count, mut len) = (0u32, 0u32);
        let r = GetPackagesByPackageFamily(family.as_ptr(), &mut count, null_mut(), &mut len, null_mut());
        if r != ERROR_INSUFFICIENT_BUFFER || count == 0 {
            return Vec::new();
        }
        let mut names = vec![null_mut::<u16>(); count as usize];
        let mut buf = vec![0u16; len as usize];
        if GetPackagesByPackageFamily(family.as_ptr(), &mut count, names.as_mut_ptr(), &mut len, buf.as_mut_ptr()) != 0 {
            return Vec::new();
        }
        names
            .iter()
            .take(count as usize)
            .filter_map(|&name| {
                let mut plen = 0u32;
                if GetPackagePathByFullName(name, &mut plen, null_mut()) != ERROR_INSUFFICIENT_BUFFER {
                    return None;
                }
                let mut path = vec![0u16; plen as usize];
                if GetPackagePathByFullName(name, &mut plen, path.as_mut_ptr()) != 0 {
                    return None;
                }
                let end = path.iter().position(|&c| c == 0).unwrap_or(path.len());
                Some(PathBuf::from(String::from_utf16_lossy(&path[..end])))
            })
            .collect()
    }
}

/// Manifest entry of an installed packaged app.
pub fn app_info(aumid: &str) -> Option<AppInfo> {
    let app = aumid.split_once('!')?.1;
    dirs(family(aumid)?).iter().find_map(|dir| {
        let manifest = std::fs::read(dir.join("AppxManifest.xml")).ok()?;
        parse(&String::from_utf8_lossy(&manifest), app)
    })
}

/// Full path of an execution alias of exactly this app, if it is switched on.
/// (A package can bring aliases for other programs too.)
pub fn alias_path(aumid: &str) -> Option<PathBuf> {
    let dir = std::path::Path::new(&std::env::var("LOCALAPPDATA").ok()?).join("Microsoft").join("WindowsApps").join(family(aumid)?);
    // An alias is a link that normal file functions can't follow: `exists`
    // would say no.
    app_info(aumid)?.aliases.iter().map(|a| dir.join(a)).find(|p| p.symlink_metadata().is_ok())
}

/// Value of an attribute in a tag (without its `<`).
fn attr<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let mut rest = tag;
    while let Some(i) = rest.find(name) {
        let starts = rest[..i].ends_with(|c: char| c.is_whitespace());
        rest = &rest[i + name.len()..];
        if !starts {
            continue;
        }
        let Some(value) = rest.trim_start().strip_prefix('=').map(str::trim_start) else { continue };
        let quote = value.chars().next().filter(|c| matches!(c, '"' | '\''))?;
        return value[1..].split(quote).next();
    }
    None
}

/// Find the app in the manifest's text. Namespace prefixes differ between
/// packages and are ignored for elements.
fn parse(manifest: &str, app_id: &str) -> Option<AppInfo> {
    let mut found: Option<AppInfo> = None;
    let mut app_exe = "";
    // Does the current extension belong to the app's own program?
    let mut own_alias = false;
    let mut rest = manifest;
    while let Some(i) = rest.find('<') {
        rest = &rest[i + 1..];
        if rest.starts_with("!--") {
            rest = rest.split_once("-->")?.1;
            continue;
        }
        let tag = rest.split('<').next().unwrap_or(rest);
        let name = tag.split(|c: char| c.is_whitespace() || c == '>').next().unwrap_or("");
        let (close, name) = name.strip_prefix('/').map_or((false, name), |n| (true, n));
        let name = name.rsplit(':').next().unwrap_or(name).trim_end_matches('/');
        match (name, &mut found) {
            ("Application", None) if !close && attr(tag, "Id").is_some_and(|id| id.eq_ignore_ascii_case(app_id)) => {
                app_exe = attr(tag, "Executable").unwrap_or("");
                let entry = attr(tag, "EntryPoint").unwrap_or("");
                let trust = attr(tag, "uap10:TrustLevel").unwrap_or("");
                let desktop = entry.eq_ignore_ascii_case("Windows.FullTrustApplication") || trust.eq_ignore_ascii_case("mediumIL");
                found = Some(AppInfo { desktop, aliases: Vec::new() });
                // `<Application …/>` has no content and no closing tag.
                if tag.trim_end().ends_with("/>") {
                    break;
                }
            }
            ("Application", Some(_)) if close => break,
            ("Extension", Some(_)) => {
                own_alias = !close
                    && attr(tag, "Category") == Some("windows.appExecutionAlias")
                    && attr(tag, "Executable").is_none_or(|e| e.eq_ignore_ascii_case(app_exe));
            }
            ("ExecutionAlias", Some(info)) if own_alias && !close => {
                // Only a plain file name, never a path.
                info.aliases.extend(attr(tag, "Alias").filter(|a| !a.contains(['\\', '/', ':'])).map(String::from));
            }
            _ => {}
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    const MANIFEST: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<Package xmlns="x" xmlns:uap3="y"><Identity Name="A.B" Publisher="CN=x"/>
<Applications>
  <!-- <Application Id="App" EntryPoint="Old"> -->
  <Application Id="App" Executable="app\Tool.exe" EntryPoint="Windows.FullTrustApplication">
    <uap:VisualElements DisplayName="Tool" AppListEntry="default"/>
    <Extensions>
      <uap3:Extension Category="windows.appExecutionAlias" Executable="app\helper.exe" EntryPoint="Windows.FullTrustApplication">
        <uap3:AppExecutionAlias><desktop:ExecutionAlias Alias="helper.exe"/></uap3:AppExecutionAlias>
      </uap3:Extension>
      <uap3:Extension Category="windows.appExecutionAlias" Executable="App\tool.exe">
        <uap3:AppExecutionAlias><desktop:ExecutionAlias Alias="tool.exe" /></uap3:AppExecutionAlias>
      </uap3:Extension>
    </Extensions>
  </Application>
  <Application Id='Uwp' Executable='uwp.exe' EntryPoint='Uwp.App'/>
  <Application Id="New" Executable="new.exe" uap10:RuntimeBehavior="packagedClassicApp" uap10:TrustLevel="mediumIL">
    <uap5:Extension Category="windows.appExecutionAlias"><uap5:ExecutionAlias Alias="new.exe"/></uap5:Extension>
  </Application>
</Applications></Package>"#;

    #[test]
    fn reads_the_right_app() {
        let app = parse(MANIFEST, "App").unwrap();
        assert!(app.desktop);
        // Not the alias of the helper program, nor that of another app.
        assert_eq!(app.aliases, ["tool.exe"]);
        assert_eq!(parse(MANIFEST, "New").unwrap(), AppInfo { desktop: true, aliases: vec!["new.exe".into()] });
        assert_eq!(parse(MANIFEST, "Missing"), None);
        assert_eq!(parse("", "App"), None);
    }

    #[test]
    fn store_apps_are_not_desktop_apps() {
        assert_eq!(parse(MANIFEST, "Uwp").unwrap(), AppInfo::default());
    }

    #[test]
    fn families_and_settings_page() {
        assert_eq!(family("AnthropicPBC.Claude_fnn82j28hfe8t!Claude"), Some("AnthropicPBC.Claude_fnn82j28hfe8t"));
        assert_eq!(settings_uri("A.B_fnn82j28hfe8t!App").as_deref(), Some("ms-settings:appsfeatures-app?A.B_fnn82j28hfe8t"));
        for id in ["MSEdge", r"C:\Tools\a!b.exe", "Some.App!x", "A_short!App", "A.B_fnn82j28hfe8t!"] {
            assert_eq!(family(id), None, "{id}");
        }
    }

    /// Real packages on this machine: Windows names their folder and the
    /// manifest there can be read by a normal program.
    #[test]
    fn installed_packages_can_be_read() {
        let _com = crate::util::ComGuard::sta();
        let ids: Vec<String> = crate::apps::enumerate_ids().into_iter().map(|(_, id)| id).filter(|id| family(id).is_some()).collect();
        for id in &ids {
            println!("{id}: {:?}, alias {:?}", app_info(id), alias_path(id));
        }
        assert!(ids.is_empty() || ids.iter().any(|id| app_info(id).is_some()));
    }
}
