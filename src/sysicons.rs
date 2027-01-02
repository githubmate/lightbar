//! Lightbar's own notification-area icons, as Windows 11 shows them:
//! Bluetooth (while Bluetooth is on) and "Safely Remove Hardware" (while a
//! USB or SD drive is plugged in). Explorer draws these itself, so they are
//! missing when Lightbar runs without it.
//!
//! Event-driven: a hidden top-level window gets WM_DEVICECHANGE (drives,
//! adapters), display and power broadcasts. No timer runs except a one-shot
//! debounce after a device change. The same window re-applies the night
//! light after display changes and resume (Windows drops the gamma ramp).

use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicPtr, Ordering};
use std::sync::Mutex;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::Shell::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::menus::Item;
use crate::qsys::Drive;
use crate::util::*;

const WM_TRAYCB: u32 = WM_APP + 40;
/// Zustand gelesen (wParam: Bit 0 Bluetooth an, Bit 1 Laufwerke da).
const WM_STATE: u32 = WM_APP + 41;
/// Bluetooth-Zustand aus den Schnelleinstellungen (wParam 1 = an).
const WM_BT: u32 = WM_APP + 42;
const TIMER_DEBOUNCE: usize = 1;

const UID_BT: u32 = 1;
const UID_USB: u32 = 2;

const DBT_DEVNODES_CHANGED: usize = 0x0007;
const DBT_DEVICEARRIVAL: usize = 0x8000;
const DBT_DEVICEREMOVECOMPLETE: usize = 0x8004;
const PBT_APMRESUMESUSPEND: usize = 0x0007;
const PBT_APMRESUMEAUTOMATIC: usize = 0x0012;

static HWND_ICONS: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
/// Removable drives from the last scan (for the eject menu).
static DRIVES: Mutex<Vec<Drive>> = Mutex::new(Vec::new());

thread_local! {
    /// Shown icons: (uid, our HICON). The tray keeps its own copy.
    static SHOWN: std::cell::RefCell<Vec<(u32, HICON)>> = const { std::cell::RefCell::new(Vec::new()) };
}

fn hwnd() -> HWND {
    HWND_ICONS.load(Ordering::Relaxed)
}

/// Bluetooth an/aus (aus den Schnelleinstellungen gemeldet).
pub fn radios_changed(bt_on: bool) {
    let h = hwnd();
    if !h.is_null() {
        unsafe { PostMessageW(h, WM_BT, bt_on as usize, 0) };
    }
}

/// Glyph from the icon font in the text color as an alpha icon (`size` pixels).
unsafe fn glyph_icon(glyph: &str, size: i32) -> HICON {
    let screen = GetDC(null_mut());
    let dc = CreateCompatibleDC(screen);
    ReleaseDC(null_mut(), screen);
    let mut bi: BITMAPINFO = zeroed();
    bi.bmiHeader = BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: size, biHeight: -size, biPlanes: 1, biBitCount: 32, biCompression: BI_RGB, ..zeroed() };
    let mut bits: *mut c_void = null_mut();
    let color = CreateDIBSection(dc, &bi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
    if color.is_null() || bits.is_null() {
        DeleteDC(dc);
        return null_mut();
    }
    let old = SelectObject(dc, color);
    let font = icon_font(96, size * 3 / 4);
    let of = SelectObject(dc, font);
    SetBkMode(dc, TRANSPARENT as i32);
    SetTextColor(dc, rgb(255, 255, 255));
    let mut r = RECT { left: 0, top: 0, right: size, bottom: size };
    let w = w16(glyph);
    DrawTextW(dc, w.as_ptr(), (w.len() - 1) as i32, &mut r, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
    GdiFlush();
    // Brightness becomes alpha: premultiplied text color with the glyph's coverage.
    let c = pal().text;
    let (cr, cg, cb) = (c & 0xff, (c >> 8) & 0xff, (c >> 16) & 0xff);
    let px = std::slice::from_raw_parts_mut(bits as *mut u32, (size * size) as usize);
    for p in px.iter_mut() {
        let a = (*p & 0xff).max((*p >> 8) & 0xff).max((*p >> 16) & 0xff);
        *p = (a << 24) | ((cr * a / 255) << 16) | ((cg * a / 255) << 8) | (cb * a / 255);
    }
    SelectObject(dc, of);
    DeleteObject(font);
    SelectObject(dc, old);
    DeleteDC(dc);
    let mask = CreateBitmap(size, size, 1, 1, null());
    let info = ICONINFO { fIcon: 1, xHotspot: 0, yHotspot: 0, hbmMask: mask, hbmColor: color };
    let icon = CreateIconIndirect(&info);
    DeleteObject(mask);
    DeleteObject(color);
    icon
}

unsafe fn nid(uid: u32) -> NOTIFYICONDATAW {
    let mut n: NOTIFYICONDATAW = zeroed();
    n.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
    n.hWnd = hwnd();
    n.uID = uid;
    n
}

fn glyph_of(uid: u32) -> &'static str {
    if uid == UID_BT { "\u{E702}" } else { "\u{E88E}" }
}

/// Text color changed (`theme`): draw the shown icons again.
pub unsafe fn recolor() {
    let shown: Vec<(u32, HICON)> = SHOWN.with(|s| s.borrow().clone());
    for (uid, old) in shown {
        let icon = glyph_icon(glyph_of(uid), 32);
        if icon.is_null() {
            continue;
        }
        let mut n = nid(uid);
        n.uFlags = NIF_ICON;
        n.hIcon = icon;
        // On failure the tray keeps showing its copy of the old icon.
        let taken = Shell_NotifyIconW(NIM_MODIFY, &n) != 0;
        if taken {
            SHOWN.with(|s| s.borrow_mut().iter_mut().filter(|e| e.0 == uid).for_each(|e| e.1 = icon));
        }
        DestroyIcon(if taken { old } else { icon });
    }
}

/// Icon `uid` zeigen bzw. entfernen.
unsafe fn set_icon(uid: u32, show: bool) {
    let shown = SHOWN.with(|s| s.borrow().iter().any(|e| e.0 == uid));
    if show == shown {
        return;
    }
    if !show {
        let n = nid(uid);
        Shell_NotifyIconW(NIM_DELETE, &n);
        SHOWN.with(|s| {
            s.borrow_mut().retain(|e| {
                if e.0 == uid {
                    DestroyIcon(e.1);
                }
                e.0 != uid
            })
        });
        return;
    }
    let tip = match uid {
        UID_BT => t!("Bluetooth-Geräte", "Bluetooth devices"),
        _ => t!("Hardware sicher entfernen und Medium auswerfen", "Safely Remove Hardware and Eject Media"),
    };
    let icon = glyph_icon(glyph_of(uid), 32);
    if icon.is_null() {
        return;
    }
    let mut n = nid(uid);
    n.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    n.uCallbackMessage = WM_TRAYCB;
    n.hIcon = icon;
    let t = w16(tip);
    let len = t.len().min(n.szTip.len());
    n.szTip[..len].copy_from_slice(&t[..len]);
    n.szTip[n.szTip.len() - 1] = 0;
    if Shell_NotifyIconW(NIM_ADD, &n) == 0 {
        DestroyIcon(icon);
        return;
    }
    n.Anonymous.uVersion = NOTIFYICON_VERSION_4;
    Shell_NotifyIconW(NIM_SETVERSION, &n);
    SHOWN.with(|s| s.borrow_mut().push((uid, icon)));
}

/// Bluetooth-Zustand und Laufwerke auf einem Arbeitsthread lesen.
fn scan() {
    let target = hwnd() as isize;
    std::thread::spawn(move || unsafe {
        let _com = ComGuard::mta();
        let bt = bt_on();
        let drives = crate::qsys::removable_drives();
        let any = !drives.is_empty();
        if let Ok(mut d) = DRIVES.lock() {
            *d = drives;
        }
        PostMessageW(target as HWND, WM_STATE, bt as usize | (any as usize) << 1, 0);
    });
}

fn bt_on() -> bool {
    use windows::Devices::Radios::{Radio, RadioKind, RadioState};
    (|| -> windows::core::Result<bool> {
        let radios = Radio::GetRadiosAsync()?.get()?;
        for i in 0..radios.Size()? {
            let r = radios.GetAt(i)?;
            if r.Kind()? == RadioKind::Bluetooth && r.State()? == RadioState::On {
                return Ok(true);
            }
        }
        Ok(false)
    })()
    .unwrap_or(false)
}

unsafe fn bt_menu(h: HWND) {
    let id = crate::menus::popup(
        h,
        &[
            Item::Cmd(1, t!("Bluetooth-Geräte anzeigen", "Show Bluetooth devices")),
            Item::Cmd(2, t!("Gerät hinzufügen", "Add a device")),
            Item::Sep,
            Item::Cmd(3, t!("Datei senden", "Send a file")),
            Item::Cmd(4, t!("Datei empfangen", "Receive a file")),
            Item::Sep,
            Item::Cmd(5, t!("Einstellungen öffnen", "Open Settings")),
        ],
    );
    match id {
        1 => crate::quick::open_bluetooth(),
        2 => shell_open("ms-settings-connectabledevices:devicediscovery", "", SW_SHOWNORMAL),
        3 => shell_open("fsquirt.exe", "-send", SW_SHOWNORMAL),
        4 => shell_open("fsquirt.exe", "-receive", SW_SHOWNORMAL),
        5 => shell_open("ms-settings:bluetooth", "", SW_SHOWNORMAL),
        _ => {}
    }
}

unsafe fn usb_menu(h: HWND) {
    let drives = DRIVES.lock().map(|d| d.clone()).unwrap_or_default();
    let titles: Vec<String> = drives.iter().map(|d| tf!("{} auswerfen", "Eject {}", d.title())).collect();
    let mut items: Vec<Item> = titles.iter().enumerate().map(|(i, t)| Item::Cmd(100 + i, t.as_str())).collect();
    if !items.is_empty() {
        items.push(Item::Sep);
    }
    items.push(Item::Cmd(1, t!("Hardware sicher entfernen …", "Safely Remove Hardware…")));
    let id = crate::menus::popup(h, &items);
    if id == 1 {
        crate::qsys::safely_remove_dialog();
    } else if let Some(d) = id.checked_sub(100).and_then(|i| drives.get(i)).cloned() {
        // Eject blocks for a moment: worker thread, result as a message box
        // (like Windows' "Safe to remove hardware" note).
        std::thread::spawn(move || {
            let (title, body, flags) = match crate::qsys::eject(&d) {
                Ok(()) => (
                    t!("Hardware kann jetzt entfernt werden", "Safe To Remove Hardware"),
                    tf!("{} kann jetzt sicher entfernt werden.", "{} can now be safely removed from the computer.", d.title()),
                    MB_ICONINFORMATION,
                ),
                Err(e) => (t!("Problem beim Auswerfen", "Problem Ejecting"), format!("{}\n\n{e}", d.title()), MB_ICONWARNING),
            };
            unsafe {
                MessageBoxW(null_mut(), w16(&body).as_ptr(), w16(title).as_ptr(), flags | MB_OK | MB_TOPMOST | MB_SETFOREGROUND);
            }
        });
    }
}

unsafe extern "system" fn wndproc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    static TASKBAR_CREATED: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    let created = *TASKBAR_CREATED.get_or_init(|| RegisterWindowMessageW(w16("TaskbarCreated").as_ptr()));
    match msg {
        WM_TRAYCB => {
            // NOTIFYICON_VERSION_4: event in LOWORD(lParam), uid in HIWORD.
            let event = (lp as u32) & 0xffff;
            let uid = ((lp as u32) >> 16) & 0xffff;
            if event == NIN_SELECT || event == NIN_SELECT + 1 || event == WM_CONTEXTMENU {
                if uid == UID_BT {
                    bt_menu(h);
                } else if uid == UID_USB {
                    usb_menu(h);
                }
            }
            0
        }
        WM_STATE => {
            set_icon(UID_BT, wp & 1 != 0);
            set_icon(UID_USB, wp & 2 != 0);
            0
        }
        WM_BT => {
            set_icon(UID_BT, wp != 0);
            0
        }
        WM_DEVICECHANGE => {
            if matches!(wp, DBT_DEVNODES_CHANGED | DBT_DEVICEARRIVAL | DBT_DEVICEREMOVECOMPLETE) {
                // Plugging in a stick sends a burst of these: scan once after it.
                SetTimer(h, TIMER_DEBOUNCE, 1000, None);
            }
            1
        }
        WM_TIMER if wp == TIMER_DEBOUNCE => {
            KillTimer(h, TIMER_DEBOUNCE);
            scan();
            0
        }
        WM_DISPLAYCHANGE => {
            crate::qsys::reapply_night_light();
            0
        }
        WM_POWERBROADCAST => {
            if wp == PBT_APMRESUMEAUTOMATIC || wp == PBT_APMRESUMESUSPEND {
                crate::qsys::reapply_night_light();
                scan();
            }
            1
        }
        _ if msg == created && created != 0 => {
            // Tray (re)started: the icons are gone there, add them again.
            let uids: Vec<u32> = SHOWN.with(|s| s.borrow_mut().drain(..).map(|(u, i)| {
                DestroyIcon(i);
                u
            }).collect());
            for u in uids {
                set_icon(u, true);
            }
            0
        }
        _ => DefWindowProcW(h, msg, wp, lp),
    }
}

pub unsafe fn create(inst: HINSTANCE) {
    let class = w16("LightbarSysIcons");
    register_class(inst, &class, Some(wndproc), 0);
    // Top-level (not message-only): only those get device and display broadcasts.
    let h = CreateWindowExW(WS_EX_TOOLWINDOW, class.as_ptr(), class.as_ptr(), WS_POPUP, 0, 0, 0, 0, null_mut(), null_mut(), inst, null());
    if h.is_null() {
        log("Infobereich-Symbole: Fenster nicht angelegt");
        return;
    }
    HWND_ICONS.store(h, Ordering::Relaxed);
    crate::qsys::reapply_night_light();
    scan();
}

/// Beim Beenden: Icons entfernen, Nachtlicht zurücksetzen (sonst bliebe die
/// Gamma-Rampe warm, bis Windows sie verwirft).
pub unsafe fn shutdown() {
    set_icon(UID_BT, false);
    set_icon(UID_USB, false);
    if crate::settings::get().night_light {
        crate::qsys::set_night_light(false);
    }
    let h = hwnd();
    if !h.is_null() {
        DestroyWindow(h);
        HWND_ICONS.store(null_mut(), Ordering::Relaxed);
    }
}
