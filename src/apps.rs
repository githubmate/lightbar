//! App-Katalog über `shell:AppsFolder` – dieselbe Quelle wie "Alle Apps" im
//! Windows-Startmenü, inklusive Store-Apps. Icons kommen über
//! IShellItemImageFactory in exakt der gewünschten Größe.

use std::mem::{size_of, zeroed};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use windows::core::{w, Interface, HSTRING};
use windows::Win32::Foundation::SIZE;
use windows::Win32::Storage::EnhancedStorage::PKEY_Link_TargetParsingPath;
use windows::Win32::System::Com::{CoTaskMemFree, IBindCtx};
use windows::Win32::UI::Shell::*;
use windows::Win32::Storage::EnhancedStorage::PKEY_AppUserModel_ID;
use windows::Win32::System::Com::StructuredStorage::PropVariantToStringAlloc;
use windows::Win32::UI::Shell::PropertiesSystem::{IPropertyStore, SHGetPropertyStoreForWindow};
use windows_sys::Win32::Graphics::Gdi::{CreateBitmap, DeleteObject, GetObjectW, BITMAP, HBITMAP};
use windows_sys::Win32::UI::WindowsAndMessaging::{CreateIconIndirect, HICON, ICONINFO, SW_SHOWNORMAL};

use crate::util::shell_open;

pub struct App {
    pub name: String,
    pub lower: String,
    /// Parsing-Name im AppsFolder (AUMID bei Store-Apps, Pfad/Known-Folder bei Desktop-Apps).
    pub id: String,
    item: IShellItem,
}

pub fn enumerate() -> Vec<App> {
    unsafe { enumerate_inner().unwrap_or_default() }
}

unsafe fn enumerate_inner() -> windows::core::Result<Vec<App>> {
    let mut apps = Vec::new();
    walk(|item, name, id| apps.push(App { lower: name.to_lowercase(), name, id, item }))?;
    apps.sort_by(|a, b| a.lower.cmp(&b.lower));
    apps.dedup_by(|a, b| a.id == b.id);
    Ok(apps)
}

/// Nur Namen und Kennungen des Katalogs, ohne Shell-Elemente – lässt sich
/// aus einem Hintergrund-Thread (mit eigenem COM-Apartment) aufrufen und
/// über Threads reichen. Für die Prüfung, ob sich der Katalog geändert hat.
pub fn enumerate_ids() -> Vec<(String, String)> {
    let mut out = Vec::new();
    let _ = unsafe { walk(|_, name, id| out.push((name, id))) };
    out
}

/// Suchbarer Kern einer App-Kennung, klein geschrieben: bei Store-Apps der
/// Paketname ohne Herausgeber ("Microsoft.WindowsNotepad_8wekyb3d8bbwe!App"
/// → "windowsnotepad"), bei Pfaden der Dateiname ohne ".exe"
/// ("{GUID}\cmd.exe" → "cmd"), sonst die ganze Kennung.
pub fn id_key(id: &str) -> String {
    let id = id.to_lowercase();
    if let Some((pkg, _)) = id.split_once('!') {
        let pkg = pkg.split('_').next().unwrap_or(pkg);
        return pkg.rsplit('.').next().unwrap_or(pkg).to_string();
    }
    exe_stem(&id)
}

/// Dateiname ohne Verzeichnis und ohne ".exe", klein geschrieben.
pub fn exe_stem(path: &str) -> String {
    let file = path.rsplit(['\\', '/']).next().unwrap_or(path).to_lowercase();
    match file.strip_suffix(".exe") {
        Some(stem) => stem.to_string(),
        None => file,
    }
}

/// Alle Einträge von `shell:AppsFolder` als (Element, Anzeigename, Kennung).
unsafe fn walk(mut f: impl FnMut(IShellItem, String, String)) -> windows::core::Result<()> {
    let folder: IShellItem = SHCreateItemFromParsingName(w!("shell:AppsFolder"), None::<&IBindCtx>)?;
    let items: IEnumShellItems = folder.BindToHandler(None::<&IBindCtx>, &BHID_EnumItems)?;
    loop {
        let mut batch: [Option<IShellItem>; 1] = [None];
        let mut fetched = 0u32;
        let _ = items.Next(&mut batch, Some(&mut fetched));
        if fetched == 0 {
            break;
        }
        let Some(item) = batch[0].take() else { break };
        let (Some(name), Some(id)) =
            (display(&item, SIGDN_NORMALDISPLAY), display(&item, SIGDN_PARENTRELATIVEPARSING))
        else {
            continue;
        };
        f(item, name, id);
    }
    Ok(())
}

unsafe fn display(item: &IShellItem, kind: SIGDN) -> Option<String> {
    let p = item.GetDisplayName(kind).ok()?;
    let s = p.to_string().ok();
    CoTaskMemFree(Some(p.0 as _));
    s.filter(|s| !s.is_empty())
}

/// App aus dem Katalog starten, ohne explorer.exe (ohne laufende
/// Explorer-Shell meldet `explorer.exe shell:AppsFolder\…` und auch das
/// Standardverb des Shell-Elements "Klasse nicht registriert"):
/// - Store-Apps (`Familie!App`) über den Aktivierungsdienst,
/// - Desktop-Apps über das Ziel ihrer Verknüpfung (mit deren Argumenten) oder
///   ihren Pfad (`{Known-Folder-GUID}\pfad\app.exe`),
/// - erst danach die alten Wege als Rückfallebene.
pub fn launch(id: &str) {
    // Shell-Modus mit Store-App-Host: aktivieren wie mit Explorer; scheitert
    // das, bleiben die Wege ohne ihn.
    if id.contains('!') && crate::apphost::ready() {
        let id = id.to_string();
        crate::apphost::in_background(move || {
            let ok = unsafe { activate(&id) };
            crate::util::log(&format!("App-Start über Store-App-Host: {ok}"));
            if !ok {
                launch_direct(&id);
            }
        });
        return;
    }
    launch_direct(id);
}

/// Start an app from the catalog as administrator. With Explorer its catalog
/// entry does that; without Explorer the app's execution alias comes first,
/// because Windows starts it without the shell's activation service.
pub fn launch_admin(id: &str) {
    use crate::util::{run_as_admin, Elevation};
    let id = id.to_string();
    crate::apphost::in_background(move || {
        let mut routes = vec![(format!("shell:AppsFolder\\{id}"), true)];
        if let Some(alias) = crate::package::alias_path(&id) {
            let at = if crate::shellmode::active() { 0 } else { 1 };
            routes.insert(at, (alias.to_string_lossy().into_owned(), false));
        }
        let last = routes.len() - 1;
        for (n, (target, item)) in routes.iter().enumerate() {
            let result = unsafe { run_as_admin(target, *item, n < last) };
            crate::util::log(&format!("Admin-Start über {}: {result:?}", if *item { "App-Katalog" } else { "Ausführungsalias" }));
            if !matches!(result, Elevation::Failed(_)) {
                return;
            }
        }
    });
}

fn launch_direct(id: &str) {
    unsafe {
        // Der Aktivierungsdienst läuft in Explorer: ohne ihn blockiert der
        // Aufruf ~45 s und scheitert dann (0x80040900) – im Shell-Test gar nicht erst.
        if id.contains('!') && !crate::shellmode::active() && activate(id) {
            return;
        }
        // Ohne Explorer: Store-Apps mit App-Ausführungsalias über diesen starten
        // (`%LOCALAPPDATA%\Microsoft\WindowsApps\<Familie>\<alias>.exe`). Den
        // Paketstart übernimmt dabei Windows selbst, nicht Explorer.
        if crate::shellmode::active() && launch_without_explorer(id) {
            return;
        }
        if id.contains('!') && crate::shellmode::active() {
            if let Some(alias) = execution_alias(id) {
                let ok = crate::util::shell_exec("open", &alias, "");
                crate::util::log(&format!("App-Start über Ausführungsalias: {ok}"));
                if ok {
                    return;
                }
            }
        }
        if let Some((path, args)) = desktop_target(id) {
            if crate::util::shell_exec("open", &path, &args) {
                return;
            }
        }
        // Ohne Explorer-Shell öffnen beide Rückfallwege nur einen Fehlerdialog
        // "Klasse nicht registriert" in einem neuen explorer.exe – der hält
        // dann auch das Beenden von Explorer auf.
        if crate::shellmode::active() {
            crate::util::log("App-Start: Store-App ohne Ausführungsalias – ohne Explorer nicht startbar");
            return;
        }
        crate::util::log("App-Start: kein direkter Weg, über die Shell");
        if !crate::util::open_parsing(&format!("shell:AppsFolder\\{id}"), "open") {
            shell_open("explorer.exe", &format!("shell:AppsFolder\\{id}"), SW_SHOWNORMAL)
        }
    }
}

/// Apps ohne Ausführungsalias, die einen anderen Weg ohne Explorer haben:
/// Datei-Explorer als Ordnerfenster, Einstellungen und Store über ihr
/// Protokoll. Protokollstarts laufen auf einem eigenen Thread – ob Windows sie
/// ohne Explorer bedient, zeigt das Protokoll (ein Hänger träfe nicht die Leiste).
fn launch_without_explorer(id: &str) -> bool {
    let family = id.split('!').next().unwrap_or(id).to_lowercase();
    if id.eq_ignore_ascii_case("Microsoft.Windows.Explorer") {
        // Mit einem Ordner als Argument öffnet explorer.exe nur ein Fenster
        // und wird nicht zur Shell.
        let home = std::env::var("USERPROFILE").unwrap_or_else(|_| "C:\\".into());
        let ok = unsafe { crate::util::shell_exec("open", "explorer.exe", &format!("\"{home}\"")) };
        crate::util::log(&format!("App-Start Datei-Explorer (Ordnerfenster): {ok}"));
        return ok;
    }
    // Einstellungen: Ihr Protokoll bedient Windows ohne Explorer nicht (Test
    // auf dem ARM64-Gerät) – stattdessen die Systemsteuerung als Ordnerfenster.
    if family == "windows.immersivecontrolpanel_cw5n1h2txyewy" {
        let ok = unsafe { crate::util::shell_exec("open", "explorer.exe", "shell:::{26EE0668-A00A-44D7-9371-BEB064C98683}") };
        crate::util::log(&format!("App-Start Einstellungen als Systemsteuerung: {ok}"));
        return ok;
    }
    let uri = match family.as_str() {
        "microsoft.windowsstore_8wekyb3d8bbwe" => "ms-windows-store:",
        _ => return false,
    };
    std::thread::spawn(move || unsafe {
        let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_APARTMENTTHREADED);
        let t = std::time::Instant::now();
        let ok = crate::util::shell_exec("open", uri, "");
        crate::util::log(&format!("App-Start über {uri}: {ok} (nach {} ms)", t.elapsed().as_millis()));
    });
    true
}

/// Store-App mit einer Datei öffnen, über ihren Ausführungsalias (geht ohne
/// Explorer). `false`, wenn die App keinen Alias hat oder der Start scheitert.
pub fn open_file_with(aumid: &str, file: &str) -> bool {
    let Some(alias) = execution_alias(aumid) else {
        crate::util::log(&format!("Datei öffnen: kein Ausführungsalias für {aumid}"));
        return false;
    };
    unsafe { crate::util::shell_exec("open", &alias, &crate::textext::quote_arg(file)) }
}

/// Ausführungsalias einer Store-App (`Familie!App`). Hat das Paket mehrere,
/// zählt der, dessen Name der App-ID am nächsten kommt, sonst der erste.
fn execution_alias(aumid: &str) -> Option<String> {
    let (family, app) = aumid.split_once('!')?;
    let dir = std::path::Path::new(&std::env::var("LOCALAPPDATA").ok()?).join("Microsoft").join("WindowsApps").join(family);
    let mut exes: Vec<std::path::PathBuf> = std::fs::read_dir(&dir)
        .ok()?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("exe")))
        .collect();
    exes.sort();
    let app = app.to_lowercase();
    let best = exes
        .iter()
        .find(|p| p.file_stem().is_some_and(|s| app.contains(&s.to_string_lossy().to_lowercase())))
        .or(exes.first())?;
    Some(best.to_string_lossy().into_owned())
}

/// Store-App über IApplicationActivationManager starten.
unsafe fn activate(aumid: &str) -> bool {
    use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_LOCAL_SERVER};
    let r = CoCreateInstance::<_, IApplicationActivationManager>(&ApplicationActivationManager, None, CLSCTX_LOCAL_SERVER)
        .and_then(|m| m.ActivateApplication(&HSTRING::from(aumid), &HSTRING::new(), AO_NONE));
    if let Err(e) = &r {
        crate::util::log(&format!("App-Start über Aktivierung fehlgeschlagen (0x{:08X})", e.code().0));
    }
    r.is_ok()
}

/// (Programm, Argumente) einer Desktop-App aus dem Katalog.
pub(crate) unsafe fn desktop_target(id: &str) -> Option<(String, String)> {
    use windows::Win32::Storage::EnhancedStorage::PKEY_Link_Arguments;
    let item: Option<IShellItem2> = SHCreateItemFromParsingName(&HSTRING::from(format!("shell:AppsFolder\\{id}")), None::<&IBindCtx>).ok();
    let prop = |key| -> Option<String> {
        let p = item.as_ref()?.GetString(key).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as _));
        s.filter(|s| !s.is_empty())
    };
    if let Some(target) = prop(&PKEY_Link_TargetParsingPath) {
        if std::path::Path::new(&target).exists() {
            return Some((target, prop(&PKEY_Link_Arguments).unwrap_or_default()));
        }
    }
    known_folder_path(id).filter(|p| std::path::Path::new(p).exists()).map(|p| (p, String::new()))
}

/// `{GUID}\rest` → Pfad des bekannten Ordners + rest; ein Pfad bleibt, wie er ist.
unsafe fn known_folder_path(id: &str) -> Option<String> {
    if id.contains(":\\") {
        return Some(id.to_string());
    }
    let (guid, rest) = id.strip_prefix('{')?.split_once('}')?;
    let guid = windows::core::GUID::try_from(guid).ok()?;
    let p = SHGetKnownFolderPath(&guid, KNOWN_FOLDER_FLAG(0), None).ok()?;
    let base = p.to_string().ok();
    CoTaskMemFree(Some(p.0 as _));
    Some(format!("{}{rest}", base?))
}

/// exe hinter einer Desktop-App (für Anheften, Admin-Start, Speicherort).
/// Store-Apps haben keine.
pub unsafe fn target_path(app: &App) -> Option<String> {
    let is_exe = |s: &String| s.to_lowercase().ends_with(".exe") && s.contains(":\\");
    if is_exe(&app.id) {
        return Some(app.id.clone());
    }
    let item: IShellItem2 = app.item.cast().ok()?;
    let p = item.GetString(&PKEY_Link_TargetParsingPath).ok()?;
    let s = p.to_string().ok();
    CoTaskMemFree(Some(p.0 as _));
    s.filter(is_exe)
}

/// exe (normalisiert) → App-Kennung (AppsFolder-ID). Unter dieser ID führt
/// Windows die Sprungliste von Desktop-Apps ohne eigene AppUserModelID.
type ExeIds = std::collections::HashMap<String, String>;
static EXE_IDS: Mutex<Option<Arc<ExeIds>>> = Mutex::new(None);
/// Hält, wer die Zuordnung gerade baut; wer sie braucht, wartet hier.
static EXE_IDS_BUILD: Mutex<()> = Mutex::new(());
/// Aufträge zum Neubauen / davon erledigt (bündelt Aufträge in Schüben).
static EXE_IDS_WANTED: AtomicU32 = AtomicU32::new(0);

fn exe_ids() -> Option<Arc<ExeIds>> {
    EXE_IDS.lock().ok()?.clone()
}

/// Ganzen Katalog lesen (dauert, je nach Zahl der Apps): nur im Hintergrund
/// und mit COM.
fn build_exe_ids() {
    let map: ExeIds = enumerate().iter().filter_map(|a| unsafe { target_path(a) }.map(|t| (crate::bar::normalize_exe(&t), a.id.clone()))).collect();
    if let Ok(mut g) = EXE_IDS.lock() {
        // Lesen fehlgeschlagen: eine alte Zuordnung ist besser als keine.
        if !map.is_empty() || g.is_none() {
            *g = Some(Arc::new(map));
        }
    }
}

/// Zuordnung im Hintergrund (neu) bauen; bis dahin gilt die bisherige.
pub fn refresh_exe_ids() {
    // Läuft schon ein Auftrag, sieht er am Zähler, dass er nochmal lesen muss.
    if EXE_IDS_WANTED.fetch_add(1, Ordering::AcqRel) > 0 {
        return;
    }
    let spawned = std::thread::Builder::new().name("exe-ids".into()).spawn(|| {
        let _com = crate::util::ComGuard::sta();
        loop {
            let seen = EXE_IDS_WANTED.load(Ordering::Acquire);
            {
                let _build = EXE_IDS_BUILD.lock();
                build_exe_ids();
            }
            if EXE_IDS_WANTED.compare_exchange(seen, 0, Ordering::AcqRel, Ordering::Acquire).is_ok() {
                break;
            }
        }
        // Anheftungen können sich jetzt Fenstern zuordnen lassen.
        crate::bar::refresh_later();
    });
    if spawned.is_err() {
        EXE_IDS_WANTED.store(0, Ordering::Release);
    }
}

/// App-Kennung zu einer exe, ohne zu warten (UI-Thread): solange die
/// Zuordnung noch gebaut wird, `None`.
pub fn app_id_for_exe(exe: &str) -> Option<String> {
    exe_ids()?.get(&crate::bar::normalize_exe(exe)).cloned()
}

/// Wie `app_id_for_exe`, wartet aber auf die Zuordnung bzw. baut sie selbst.
/// Nur aus einem Hintergrund-Thread mit eigenem COM-Apartment.
pub fn app_id_for_exe_wait(exe: &str) -> Option<String> {
    if exe_ids().is_none() {
        let _build = EXE_IDS_BUILD.lock();
        if exe_ids().is_none() {
            build_exe_ids();
        }
    }
    app_id_for_exe(exe)
}

/// Dateien und Ordner aus dem Windows-Suchindex – derselbe Weg wie die
/// Explorer-Suche: Abfrage parsen (mit automatischem Platzhalter, "rus" findet
/// "rust"), als Bedingung an einen Suchordner über dem Benutzerordner hängen
/// und aufzählen. Das Aufzählen wartet auf die Index-Abfrage, blockiert also –
/// nur aus einem Hintergrund-Thread mit eigenem COM-Apartment aufrufen.
/// Rückgabe: (Anzeigename, Pfad).
pub fn search_index(query: &str, max: usize) -> Vec<(String, String)> {
    search_index_checked(query, max).unwrap_or_default()
}

/// Wie search_index, aber mit Fehlertext (für --search-test).
pub fn search_index_checked(query: &str, max: usize) -> Result<Vec<(String, String)>, String> {
    unsafe { search_index_inner(query, max).map_err(|e| format!("{e}")) }
}

unsafe fn search_index_inner(query: &str, max: usize) -> windows::core::Result<Vec<(String, String)>> {
    let step = |n: &'static str| move |e: windows::core::Error| windows::core::Error::new(e.code(), format!("{n}: {}", e.message()));
    use windows::Win32::System::Com::{CoCreateInstance, IEnumUnknown, CLSCTX_INPROC_SERVER};
    use windows::Win32::System::Search::*;

    let manager: IQueryParserManager = CoCreateInstance(&QueryParserManager, None, CLSCTX_INPROC_SERVER).map_err(step("QueryParserManager"))?;
    // 0x0400 = Sprache des Benutzers für Schlüsselwörter wie "art:".
    let parser: IQueryParser = manager.CreateLoadedParser(w!("SystemIndex"), 0x0400).map_err(step("CreateLoadedParser"))?;
    manager.InitializeOptions(false, true, &parser).map_err(step("InitializeOptions"))?;
    // Nur im Dateinamen suchen (nicht im Inhalt), mit automatischem Platzhalter.
    let cleaned = query.replace(['"', '(', ')'], " ");
    let aqs = format!("System.FileName:({cleaned})");
    let solution = parser.Parse(&HSTRING::from(aqs), None::<&IEnumUnknown>).map_err(step("Parse"))?;
    let mut condition: Option<ICondition> = None;
    solution.GetQuery(Some(&mut condition), None).map_err(step("GetQuery"))?;
    let Some(condition) = condition else { return Ok(Vec::new()) };
    // Bezugszeit ist Pflicht (für relative Angaben wie "gestern").
    let now = windows::Win32::System::SystemInformation::GetLocalTime();
    let resolved = solution.Resolve(&condition, SQRO_DONT_SPLIT_WORDS, Some(&now)).map_err(step("Resolve"))?;

    let factory: ISearchFolderItemFactory = CoCreateInstance(&SearchFolderItemFactory, None, CLSCTX_INPROC_SERVER).map_err(step("SearchFolderItemFactory"))?;
    factory.SetDisplayName(w!("Lightbar"))?;
    let home = HSTRING::from(std::env::var("USERPROFILE").unwrap_or_default());
    let scope_item: IShellItem = SHCreateItemFromParsingName(&home, None::<&IBindCtx>)?;
    let scope: IShellItemArray = SHCreateShellItemArrayFromShellItem(&scope_item)?;
    factory.SetScope(&scope).map_err(step("SetScope"))?;
    factory.SetCondition(&resolved).map_err(step("SetCondition"))?;
    let folder: IShellItem = factory.GetShellItem().map_err(step("GetShellItem"))?;
    let items: IEnumShellItems = folder.BindToHandler(None::<&IBindCtx>, &BHID_EnumItems).map_err(step("BindToHandler"))?;

    let mut out = Vec::new();
    let mut scanned = 0usize;
    while out.len() < max {
        let mut batch: [Option<IShellItem>; 1] = [None];
        let mut fetched = 0u32;
        let _ = items.Next(&mut batch, Some(&mut fetched));
        let Some(item) = (fetched > 0).then(|| batch[0].take()).flatten() else { break };
        if let (Some(name), Some(path)) = (display(&item, SIGDN_NORMALDISPLAY), display(&item, SIGDN_FILESYSPATH)) {
            if !is_noise(&path) {
                out.push((name, path));
            }
        }
        scanned += 1;
        if scanned > max * 20 {
            break; // Nicht ewig durch Rauschen blättern.
        }
    }
    Ok(out)
}
/// Ordner, deren Inhalt fast nie gemeint ist (Abhängigkeiten, Caches,
/// Versionsverwaltung, App-Daten).
fn is_noise(path: &str) -> bool {
    const NOISE: [&str; 9] = ["\\node_modules", "\\.git\\", "\\appdata\\", "\\go\\pkg\\", "\\.cargo\\", "\\target\\", "\\.venv\\", "\\__pycache__", "\\.nuget\\"];
    let p = path.to_lowercase();
    NOISE.iter().any(|n| p.contains(n))
}

/// AppUserModelID eines Fensters – danach gruppiert Windows die Taskleiste.
/// Viele klassische Programme setzen keine; dann gilt deren exe.
pub fn window_app_id(hwnd: *mut core::ffi::c_void) -> Option<String> {
    unsafe {
        let store: IPropertyStore = SHGetPropertyStoreForWindow(windows::Win32::Foundation::HWND(hwnd)).ok()?;
        let value = store.GetValue(&PKEY_AppUserModel_ID).ok()?;
        let p = PropVariantToStringAlloc(&value).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as _));
        s.filter(|s| !s.is_empty())
    }
}

/// Icon eines Shell-Elements (z. B. `shell:AppsFolder\<AUMID>`) als HICON in
/// exakt `size` Pixeln. Null, wenn die Shell keins liefert.
pub unsafe fn shell_hicon(parsing: &str, size: i32) -> HICON {
    let p = HSTRING::from(parsing);
    let Ok(item) = SHCreateItemFromParsingName::<_, _, IShellItem>(&p, None::<&IBindCtx>) else { return null_mut() };
    let Ok(factory) = item.cast::<IShellItemImageFactory>() else { return null_mut() };
    let Ok(bmp) = factory.GetImage(SIZE { cx: size, cy: size }, SIIGBF_ICONONLY) else { return null_mut() };
    let color = bmp.0 as HBITMAP;
    let mask = CreateBitmap(size, size, 1, 1, std::ptr::null());
    let info = ICONINFO { fIcon: 1, xHotspot: 0, yHotspot: 0, hbmMask: mask, hbmColor: color };
    let icon = CreateIconIndirect(&info);
    DeleteObject(mask);
    DeleteObject(color);
    icon
}

pub unsafe fn app_icon(app: &App, size: i32) -> HBITMAP {
    image(&app.item, size)
}

pub unsafe fn path_icon(path: &str, size: i32) -> HBITMAP {
    let p = HSTRING::from(path);
    match SHCreateItemFromParsingName::<_, _, IShellItem>(&p, None::<&IBindCtx>) {
        Ok(item) => image(&item, size),
        Err(_) => null_mut(),
    }
}

unsafe fn image(item: &IShellItem, size: i32) -> HBITMAP {
    let Ok(factory) = item.cast::<IShellItemImageFactory>() else { return null_mut() };
    match factory.GetImage(SIZE { cx: size, cy: size }, SIIGBF_ICONONLY) {
        Ok(bmp) => {
            let bmp = bmp.0 as HBITMAP;
            premultiply(bmp);
            bmp
        }
        Err(_) => null_mut(),
    }
}

/// Kontobild des angemeldeten Nutzers, kreisrund in `size` Pixeln (vormultipliziertes
/// Alpha). Windows legt es in mehreren Größen ab und trägt die Pfade unter
/// `HKLM\…\AccountPicture\Users\<SID>` ein. Null, wenn es keins gibt.
pub unsafe fn account_picture(size: i32) -> HBITMAP {
    const SIZES: [i32; 11] = [32, 40, 48, 64, 96, 192, 208, 240, 424, 448, 1080];
    let Some(sid) = user_sid() else { return null_mut() };
    let key = format!(r"SOFTWARE\Microsoft\Windows\CurrentVersion\AccountPicture\Users\{sid}");
    // Kleinste Ablage, die mindestens so groß ist; sonst die größte vorhandene.
    let mut order: Vec<i32> = SIZES.iter().copied().filter(|&s| s >= size).collect();
    order.extend(SIZES.iter().rev().copied().filter(|&s| s < size));
    let Some(path) = order.into_iter().find_map(|s| reg_string(&key, &format!("Image{s}"))) else { return null_mut() };
    let p = HSTRING::from(path.as_str());
    let Ok(item) = SHCreateItemFromParsingName::<_, _, IShellItem>(&p, None::<&IBindCtx>) else { return null_mut() };
    let Ok(factory) = item.cast::<IShellItemImageFactory>() else { return null_mut() };
    let Ok(bmp) = factory.GetImage(SIZE { cx: size, cy: size }, SIIGBF_THUMBNAILONLY) else { return null_mut() };
    let bmp = bmp.0 as HBITMAP;
    if !circle_mask(bmp, size) {
        DeleteObject(bmp);
        return null_mut();
    }
    bmp
}

/// SID des angemeldeten Nutzers als Zeichenkette (`S-1-5-21-…`).
unsafe fn user_sid() -> Option<String> {
    use windows_sys::Win32::Foundation::{CloseHandle, LocalFree, HANDLE};
    use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
    use windows_sys::Win32::Security::{GetTokenInformation, TokenUser, TOKEN_QUERY, TOKEN_USER};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    let mut token: HANDLE = null_mut();
    if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
        return None;
    }
    let mut buf = [0u64; 64];
    let mut len = 0u32;
    let ok = GetTokenInformation(token, TokenUser, buf.as_mut_ptr() as _, size_of::<[u64; 64]>() as u32, &mut len);
    CloseHandle(token);
    if ok == 0 {
        return None;
    }
    let user = &*(buf.as_ptr() as *const TOKEN_USER);
    let mut s: windows_sys::core::PWSTR = null_mut();
    if ConvertSidToStringSidW(user.User.Sid, &mut s) == 0 {
        return None;
    }
    let len = (0..).take_while(|&i| *s.add(i) != 0).count();
    let sid = String::from_utf16_lossy(std::slice::from_raw_parts(s, len));
    LocalFree(s as _);
    Some(sid)
}

/// REG_SZ unter HKLM lesen.
unsafe fn reg_string(key: &str, name: &str) -> Option<String> {
    use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ};
    let mut buf = [0u16; 1024];
    let mut bytes = size_of::<[u16; 1024]>() as u32;
    let (k, n) = (crate::util::w16(key), crate::util::w16(name));
    if RegGetValueW(HKEY_LOCAL_MACHINE, k.as_ptr(), n.as_ptr(), RRF_RT_REG_SZ, null_mut(), buf.as_mut_ptr() as _, &mut bytes) != 0 {
        return None;
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Some(String::from_utf16_lossy(&buf[..len])).filter(|s| !s.is_empty())
}

/// Bild deckend machen und auf einen Kreis zuschneiden, Rand geglättet.
/// `false`, wenn es keine 32-bit-Bitmap in `size` ist.
unsafe fn circle_mask(bmp: HBITMAP, size: i32) -> bool {
    let mut bm: BITMAP = zeroed();
    if GetObjectW(bmp, size_of::<BITMAP>() as i32, &mut bm as *mut _ as _) == 0
        || bm.bmBits.is_null()
        || bm.bmBitsPixel != 32
        || bm.bmWidth != size
        || bm.bmHeight.abs() != size
    {
        return false;
    }
    let stride = bm.bmWidthBytes as usize;
    let px = std::slice::from_raw_parts_mut(bm.bmBits as *mut u8, stride * size as usize);
    let (c, r) = (size as f32 / 2.0, size as f32 / 2.0);
    for y in 0..size as usize {
        for x in 0..size as usize {
            let (dx, dy) = (x as f32 + 0.5 - c, y as f32 + 0.5 - c);
            let cover = (r - (dx * dx + dy * dy).sqrt() + 0.5).clamp(0.0, 1.0);
            let a = (cover * 255.0).round() as u32;
            let p = &mut px[y * stride + x * 4..][..4];
            for ch in &mut p[..3] {
                *ch = (*ch as u32 * a / 255) as u8;
            }
            p[3] = a as u8;
        }
    }
    true
}

/// AlphaBlend erwartet vormultipliziertes Alpha; die Shell liefert je nach
/// Quelle beides. Erkennen statt raten: Farbe > Alpha geht nur unmultipliziert.
unsafe fn premultiply(bmp: HBITMAP) {
    let mut bm: BITMAP = zeroed();
    if GetObjectW(bmp, size_of::<BITMAP>() as i32, &mut bm as *mut _ as _) == 0
        || bm.bmBits.is_null()
        || bm.bmBitsPixel != 32
    {
        return;
    }
    let len = (bm.bmWidthBytes * bm.bmHeight) as usize;
    let px = std::slice::from_raw_parts_mut(bm.bmBits as *mut u8, len);
    if px.chunks(4).all(|p| p[3] == 0) {
        // Kein Alphakanal: komplett deckend.
        px.chunks_mut(4).for_each(|p| p[3] = 255);
        return;
    }
    if px.chunks(4).all(|p| p[0] <= p[3] && p[1] <= p[3] && p[2] <= p[3]) {
        return;
    }
    for p in px.chunks_mut(4) {
        let a = p[3] as u32;
        for c in &mut p[..3] {
            *c = (*c as u32 * a / 255) as u8;
        }
    }
}

/// Elemente eines Shell-Ordners (z. B. Schnellzugriff), höchstens `max`.
/// Rückgabe: (Anzeigename, Shell-Pfad).
pub fn folder_items(parsing: &str, max: usize) -> Vec<(String, String)> {
    unsafe {
        let run = || -> windows::core::Result<Vec<(String, String)>> {
            let folder: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(parsing), None::<&IBindCtx>)?;
            let items: IEnumShellItems = folder.BindToHandler(None::<&IBindCtx>, &BHID_EnumItems)?;
            let mut out = Vec::new();
            while out.len() < max {
                let mut batch: [Option<IShellItem>; 1] = [None];
                let mut fetched = 0u32;
                let _ = items.Next(&mut batch, Some(&mut fetched));
                let Some(item) = (fetched > 0).then(|| batch[0].take()).flatten() else { break };
                if let (Some(n), Some(p)) = (display(&item, SIGDN_NORMALDISPLAY), display(&item, SIGDN_DESKTOPABSOLUTEPARSING)) {
                    out.push((n, p));
                }
            }
            Ok(out)
        };
        run().unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn id_keys() {
        assert_eq!(id_key("Microsoft.WindowsNotepad_8wekyb3d8bbwe!App"), "windowsnotepad");
        assert_eq!(id_key("Microsoft.WindowsCalculator_8wekyb3d8bbwe!App"), "windowscalculator");
        assert_eq!(id_key(r"{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\cmd.exe"), "cmd");
        assert_eq!(id_key(r"C:\Program Files\App\Tool.EXE"), "tool");
        assert_eq!(id_key("MSEdge"), "msedge");
        assert_eq!(exe_stem("C:/x/Code.exe"), "code");
    }
}

/// Anzeigename einer App (AUMID) für Toasts; ohne Katalog-Eintrag der
/// letzte Teil der Kennung. Zwischengespeichert (höchstens 64 Einträge).
pub fn app_name(aumid: &str) -> String {
    use std::collections::HashMap;
    thread_local! {
        static NAMES: std::cell::RefCell<HashMap<String, String>> = std::cell::RefCell::new(HashMap::new());
    }
    if let Some(n) = NAMES.with(|m| m.borrow().get(aumid).cloned()) {
        return n;
    }
    let found = unsafe {
        SHCreateItemFromParsingName::<_, _, IShellItem>(&HSTRING::from(format!("shell:AppsFolder\\{aumid}")), None::<&IBindCtx>)
            .ok()
            .and_then(|item| display(&item, SIGDN_NORMALDISPLAY))
    };
    let name = found.unwrap_or_else(|| {
        let tail = aumid.rsplit(['!', '\\', '.']).next().unwrap_or(aumid);
        if tail.is_empty() { aumid.to_string() } else { tail.to_string() }
    });
    NAMES.with(|m| {
        let mut m = m.borrow_mut();
        if m.len() >= 64 {
            m.clear();
        }
        m.insert(aumid.to_string(), name.clone());
    });
    name
}

/// CLSID des Toast-Aktivators einer App (aus ihrer Startmenü-Verknüpfung).
pub unsafe fn toast_activator(aumid: &str) -> Option<windows::core::GUID> {
    use windows::Win32::Storage::EnhancedStorage::PKEY_AppUserModel_ToastActivatorCLSID;
    let item: IShellItem2 = SHCreateItemFromParsingName(&HSTRING::from(format!("shell:AppsFolder\\{aumid}")), None::<&IBindCtx>).ok()?;
    item.GetCLSID(&PKEY_AppUserModel_ToastActivatorCLSID).ok().filter(|g| *g != windows::core::GUID::zeroed())
}
