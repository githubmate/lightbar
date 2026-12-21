//! WLAN-Netzwerke für die Schnelleinstellungen: verfügbare Netze auflisten,
//! verbinden und trennen (Native Wifi API, `wlanapi.dll`).
//!
//! Alle Aufrufe laufen auf einem eigenen Thread, der das Ergebnis per
//! Nachricht zurückmeldet; der UI-Thread wartet nie auf den WLAN-Dienst.
//!
//! Bekannte Netze (mit gespeichertem Profil) und offene Netze verbinden direkt.
//! Für ein neues Netz mit Kennwort (WPA/WPA2/WPA3-Personal) fragt die
//! Netzseite das Kennwort ab; Lightbar legt damit ein Profil an, wie es die
//! Windows-Netzwerkauswahl tut (die ohne Explorer nicht erscheint).
//! Firmen-Netze (802.1X) brauchen die Windows-Einstellungen.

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
    auth: DOT11_AUTH_ALGORITHM,
    cipher: DOT11_CIPHER_ALGORITHM,
}

impl Network {
    /// Kennwort-Netz, für das Lightbar ein Profil anlegen kann.
    pub fn needs_password(&self) -> bool {
        self.secured && !self.known && psk_auth(self.auth).is_some()
    }

    /// Firmen-Netz o. Ä.: nur über die Windows-Einstellungen.
    pub fn unsupported(&self) -> bool {
        self.secured && !self.known && psk_auth(self.auth).is_none()
    }
}

/// Profil-Name für `authentication` je Verfahren (nur Personal/PSK).
fn psk_auth(a: DOT11_AUTH_ALGORITHM) -> Option<&'static str> {
    match a {
        DOT11_AUTH_ALGO_RSNA_PSK => Some("WPA2PSK"),
        DOT11_AUTH_ALGO_WPA_PSK => Some("WPAPSK"),
        DOT11_AUTH_ALGO_WPA3_SAE => Some("WPA3SAE"),
        _ => None,
    }
}

/// Was nach einem Klick passiert ist.
pub enum Join {
    /// Verbindung läuft (Ergebnis kommt über die Netzwerkmeldungen).
    Started,
    /// Neues geschütztes Netz: Kennwort nötig.
    NeedsPassword,
    /// Firmen-Netz: geht nur über die Windows-Einstellungen.
    Unsupported,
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
    if n.needs_password() {
        return Join::NeedsPassword;
    }
    if n.unsupported() {
        return Join::Unsupported;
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

/// Mit Kennwort verbinden: Profil anlegen (wie die Windows-Netzwerkauswahl,
/// „automatisch verbinden“) und damit verbinden. Bei falschem Kennwort
/// entfernt `forget` das Profil wieder.
pub fn connect_with_password(n: &Network, password: &str) {
    let Some(auth) = psk_auth(n.auth) else { return };
    let n = n.clone();
    let xml = psk_profile(&n.ssid, &n.raw, auth, n.cipher, password);
    std::thread::spawn(move || unsafe {
        with_client(|h| {
            let xml = crate::util::w16(&xml);
            let mut reason = 0u32;
            let e = WlanSetProfile(h, &n.iface, 0, xml.as_ptr(), null(), 1, null(), &mut reason);
            if e != 0 {
                crate::util::log(&format!("WLAN-Profil nicht angelegt ({}): {e}, Grund {reason}", n.ssid));
                return;
            }
            let name = crate::util::w16(&n.ssid);
            let mut ssid = n.raw;
            let params = WLAN_CONNECTION_PARAMETERS {
                wlanConnectionMode: wlan_connection_mode_profile,
                strProfile: name.as_ptr(),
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
}

/// Von Lightbar angelegtes Profil wieder löschen (Verbindung kam nicht zustande).
pub fn forget(n: &Network) {
    let (iface, name) = (n.iface, crate::util::w16(&n.ssid));
    std::thread::spawn(move || unsafe {
        with_client(|h| {
            WlanDeleteProfile(h, &iface, name.as_ptr(), null());
        });
    });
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
                auth: a.dot11DefaultAuthAlgorithm,
                cipher: a.dot11DefaultCipherAlgorithm,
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

/// Profil für ein Kennwort-Netz (WPA/WPA2/WPA3-Personal), automatisch verbinden.
fn psk_profile(name: &str, ssid: &DOT11_SSID, auth: &str, cipher: DOT11_CIPHER_ALGORITHM, password: &str) -> String {
    let len = (ssid.uSSIDLength as usize).min(32);
    let hex: String = ssid.ucSSID[..len].iter().map(|b| format!("{b:02X}")).collect();
    let enc = if cipher == DOT11_CIPHER_ALGO_TKIP { "TKIP" } else { "AES" };
    // 64 Hex-Zeichen sind ein fertiger Schlüssel, sonst eine Passphrase.
    let key_type = if password.len() == 64 && password.chars().all(|c| c.is_ascii_hexdigit()) { "networkKey" } else { "passPhrase" };
    format!(
        "<?xml version=\"1.0\"?><WLANProfile xmlns=\"http://www.microsoft.com/networking/WLAN/profile/v1\"><name>{}</name>\
<SSIDConfig><SSID><hex>{hex}</hex></SSID></SSIDConfig><connectionType>ESS</connectionType><connectionMode>auto</connectionMode>\
<MSM><security><authEncryption><authentication>{auth}</authentication><encryption>{enc}</encryption><useOneX>false</useOneX></authEncryption>\
<sharedKey><keyType>{key_type}</keyType><protected>false</protected><keyMaterial>{}</keyMaterial></sharedKey></security></MSM></WLANProfile>",
        xml_escape(name),
        xml_escape(password)
    )
}

/// Länge passt zu WPA (8–63 Zeichen Passphrase oder 64 Hex-Zeichen).
pub fn password_ok(p: &str) -> bool {
    let n = p.chars().count();
    (8..=63).contains(&n) || (n == 64 && p.chars().all(|c| c.is_ascii_hexdigit()))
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
        Network { ssid: ssid.into(), signal, secured: true, connected, known: false, profile: Vec::new(), raw: unsafe { std::mem::zeroed() }, bss: dot11_BSS_type_infrastructure, iface: unsafe { std::mem::zeroed() }, auth: DOT11_AUTH_ALGO_RSNA_PSK, cipher: DOT11_CIPHER_ALGO_CCMP }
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

    #[test]
    fn psk_profile_has_key_and_auth() {
        let mut s: DOT11_SSID = unsafe { std::mem::zeroed() };
        s.uSSIDLength = 4;
        s.ucSSID[..4].copy_from_slice(b"Home");
        let p = psk_profile("Home", &s, "WPA2PSK", DOT11_CIPHER_ALGO_CCMP, "pa<ss>word");
        assert!(p.contains("<authentication>WPA2PSK</authentication><encryption>AES</encryption>"));
        assert!(p.contains("<keyType>passPhrase</keyType>"));
        assert!(p.contains("<keyMaterial>pa&lt;ss&gt;word</keyMaterial>"));
        assert!(password_ok("12345678") && !password_ok("1234567"));
        assert!(!password_ok(&"x".repeat(64)) && password_ok(&"a".repeat(64)));
    }

    #[test]
    fn enterprise_networks_are_unsupported() {
        let mut n = net("corp", 50, false);
        n.auth = DOT11_AUTH_ALGO_RSNA;
        assert!(n.unsupported() && !n.needs_password());
        n.auth = DOT11_AUTH_ALGO_RSNA_PSK;
        assert!(n.needs_password() && !n.unsupported());
    }
}
