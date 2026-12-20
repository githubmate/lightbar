//! WLAN-Netzwerke für die Schnelleinstellungen: verfügbare Netze auflisten,
//! verbinden und trennen (Native Wifi API, `wlanapi.dll`).
//!
//! Alle Aufrufe laufen auf einem eigenen Thread, der das Ergebnis per
//! Nachricht zurückmeldet; der UI-Thread wartet nie auf den WLAN-Dienst.
//!
//! Bekannte Netze (mit gespeichertem Profil) und offene Netze verbinden direkt.
//! Für ein neues, geschütztes Netz braucht es ein Kennwort – dafür öffnet
//! Lightbar die Netzwerkauswahl von Windows.

use std::ptr::{null, null_mut};
use std::sync::Mutex;

use windows_sys::core::GUID;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::NetworkManagement::WiFi::*;
use windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW;

#[derive(Clone)]
pub struct Network {
    pub ssid: String,
    /// Signalstärke 0–100.
    pub signal: u32,
    pub secured: bool,
    pub connected: bool,
    /// Gespeichertes Profil (Windows kennt das Kennwort).
    pub known: bool,
    profile: Vec<u16>,
    raw: DOT11_SSID,
    bss: DOT11_BSS_TYPE,
    iface: GUID,
}

/// Was nach einem Klick passiert ist.
pub enum Join {
    /// Verbindung läuft (Ergebnis kommt über die Netzwerkmeldungen).
    Started,
    /// Neues geschütztes Netz: Kennwort nötig.
    NeedsPassword,
}

/// Letzte Liste vom Arbeits-Thread.
static LAST: Mutex<Option<Vec<Network>>> = Mutex::new(None);

/// Ergebnis des letzten `refresh` abholen (None = noch keins da).
pub fn take() -> Option<Vec<Network>> {
    LAST.lock().ok()?.take()
}

/// Liste im Hintergrund lesen und `msg` an `target` schicken. Mit `scan`
/// sucht Windows vorher neu (das Ergebnis der Suche kommt erst ein paar
/// Sekunden später, ein erneutes `refresh` holt es dann ab).
pub fn refresh(target: HWND, msg: u32, scan: bool) {
    let target = target as isize;
    std::thread::spawn(move || unsafe {
        let list = with_client(|h| {
            if scan {
                for g in interfaces(h) {
                    WlanScan(h, &g, null(), null(), null());
                }
            }
            networks(h)
        })
        .unwrap_or_default();
        if let Ok(mut g) = LAST.lock() {
            *g = Some(list);
        }
        PostMessageW(target as HWND, msg, 0, 0);
    });
}

/// Mit einem Netz verbinden.
pub fn connect(n: &Network) -> Join {
    if !n.known && n.secured {
        return Join::NeedsPassword;
    }
    let n = n.clone();
    std::thread::spawn(move || unsafe {
        with_client(|h| {
            let mut ssid = n.raw;
            let (mode, profile) = if n.known {
                let mut p = n.profile.clone();
                if p.last() != Some(&0) {
                    p.push(0);
                }
                (wlan_connection_mode_profile, p)
            } else {
                (wlan_connection_mode_temporary_profile, crate::util::w16(&open_profile(&n.ssid, &ssid)))
            };
            let params = WLAN_CONNECTION_PARAMETERS {
                wlanConnectionMode: mode,
                strProfile: profile.as_ptr(),
                pDot11Ssid: &mut ssid,
                pDesiredBssidList: null_mut(),
                dot11BssType: n.bss,
                dwFlags: 0,
            };
            let e = WlanConnect(h, &n.iface, &params, null());
            if e != 0 {
                crate::util::log(&format!("WLAN verbinden fehlgeschlagen ({}): {e}", n.ssid));
            }
        });
    });
    Join::Started
}

/// Verbindung der Schnittstelle dieses Netzes trennen.
pub fn disconnect(n: &Network) {
    let iface = n.iface;
    std::thread::spawn(move || unsafe {
        with_client(|h| {
            WlanDisconnect(h, &iface, null());
        });
    });
}

/// Symbol (Segoe Fluent Icons) für die Signalstärke.
pub fn glyph(signal: u32) -> &'static str {
    crate::status::net_glyph(&crate::status::Net::Wifi(signal, String::new()))
}

unsafe fn with_client<R>(f: impl FnOnce(HANDLE) -> R) -> Option<R> {
    let mut ver = 0u32;
    let mut h: HANDLE = null_mut();
    if WlanOpenHandle(2, null(), &mut ver, &mut h) != 0 || h.is_null() {
        return None;
    }
    let r = f(h);
    WlanCloseHandle(h, null());
    Some(r)
}

unsafe fn interfaces(h: HANDLE) -> Vec<GUID> {
    let mut list: *mut WLAN_INTERFACE_INFO_LIST = null_mut();
    if WlanEnumInterfaces(h, null(), &mut list) != 0 || list.is_null() {
        return Vec::new();
    }
    let n = (*list).dwNumberOfItems as usize;
    let out = std::slice::from_raw_parts((*list).InterfaceInfo.as_ptr(), n).iter().map(|i| i.InterfaceGuid).collect();
    WlanFreeMemory(list as _);
    out
}

/// Sichtbare Netze aller Schnittstellen: je SSID ein Eintrag (verbunden bzw.
/// mit Profil bevorzugt), verbundenes zuerst, dann nach Signal.
unsafe fn networks(h: HANDLE) -> Vec<Network> {
    let mut out: Vec<Network> = Vec::new();
    for g in interfaces(h) {
        let mut list: *mut WLAN_AVAILABLE_NETWORK_LIST = null_mut();
        if WlanGetAvailableNetworkList(h, &g, 0, null(), &mut list) != 0 || list.is_null() {
            continue;
        }
        let count = (*list).dwNumberOfItems as usize;
        for a in std::slice::from_raw_parts((*list).Network.as_ptr(), count) {
            let len = (a.dot11Ssid.uSSIDLength as usize).min(32);
            if len == 0 || a.dot11BssType != dot11_BSS_type_infrastructure {
                continue; // verborgene Netze und Ad-hoc auslassen
            }
            let ssid = String::from_utf8_lossy(&a.dot11Ssid.ucSSID[..len]).into_owned();
            let plen = a.strProfileName.iter().position(|&c| c == 0).unwrap_or(0);
            let n = Network {
                ssid,
                signal: a.wlanSignalQuality.min(100),
                secured: a.bSecurityEnabled != 0,
                connected: a.dwFlags & WLAN_AVAILABLE_NETWORK_CONNECTED != 0,
                known: a.dwFlags & WLAN_AVAILABLE_NETWORK_HAS_PROFILE != 0 && plen > 0,
                profile: a.strProfileName[..plen].to_vec(),
                raw: a.dot11Ssid,
                bss: a.dot11BssType,
                iface: g,
            };
            match out.iter_mut().find(|o| o.ssid == n.ssid) {
                Some(o) => {
                    if rank(&n) > rank(o) {
                        *o = n;
                    }
                }
                None => out.push(n),
            }
        }
        WlanFreeMemory(list as _);
    }
    sort(&mut out);
    out
}

fn rank(n: &Network) -> (bool, bool, u32) {
    (n.connected, n.known, n.signal)
}

fn sort(v: &mut [Network]) {
    v.sort_by(|a, b| b.connected.cmp(&a.connected).then(b.signal.cmp(&a.signal)).then(a.ssid.cmp(&b.ssid)));
}

/// Profil für ein offenes Netz (keine Verschlüsselung), nur für diese Verbindung.
fn open_profile(name: &str, ssid: &DOT11_SSID) -> String {
    let len = (ssid.uSSIDLength as usize).min(32);
    let hex: String = ssid.ucSSID[..len].iter().map(|b| format!("{b:02X}")).collect();
    format!(
        "<?xml version=\"1.0\"?><WLANProfile xmlns=\"http://www.microsoft.com/networking/WLAN/profile/v1\"><name>{}</name>\
<SSIDConfig><SSID><hex>{hex}</hex></SSID></SSIDConfig><connectionType>ESS</connectionType><connectionMode>manual</connectionMode>\
<MSM><security><authEncryption><authentication>open</authentication><encryption>none</encryption><useOneX>false</useOneX></authEncryption></security></MSM></WLANProfile>",
        xml_escape(name)
    )
}

fn xml_escape(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '"' => o.push_str("&quot;"),
            '\'' => o.push_str("&apos;"),
            c if (c as u32) < 0x20 => {}
            c => o.push(c),
        }
    }
    o
}

#[cfg(test)]
mod tests {
    use super::*;

    fn net(ssid: &str, signal: u32, connected: bool) -> Network {
        Network { ssid: ssid.into(), signal, secured: true, connected, known: false, profile: Vec::new(), raw: unsafe { std::mem::zeroed() }, bss: dot11_BSS_type_infrastructure, iface: unsafe { std::mem::zeroed() } }
    }

    #[test]
    fn connected_first_then_signal() {
        let mut v = vec![net("a", 40, false), net("b", 90, false), net("c", 10, true)];
        sort(&mut v);
        let names: Vec<_> = v.iter().map(|n| n.ssid.as_str()).collect();
        assert_eq!(names, ["c", "b", "a"]);
    }

    #[test]
    fn profile_escapes_name_and_hexes_ssid() {
        let mut s: DOT11_SSID = unsafe { std::mem::zeroed() };
        s.uSSIDLength = 3;
        s.ucSSID[..3].copy_from_slice(b"A&B");
        let p = open_profile("A&B", &s);
        assert!(p.contains("<name>A&amp;B</name>"));
        assert!(p.contains("<hex>412642</hex>"));
    }
}
