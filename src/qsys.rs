//! Back-ends of the extra quick settings (Windows 11 tray parity): airplane
//! mode, mobile hotspot, night light, nearby sharing, accessibility helpers,
//! power mode, paired Bluetooth devices and removable drives.
//!
//! Everything here is called on demand: nothing runs, polls or allocates
//! while the quick settings are closed. Calls that may block (WinRT async
//! operations, COM out-of-process servers, PnP eject) run on a short-lived
//! worker thread started by the caller, never on the UI thread.

use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};

use windows_sys::core::GUID;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::System::Registry::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::util::w16;

// ------------------------------------------------------------ Airplane mode

/// Radio management API of Windows (the one the Settings app and the quick
/// settings use). Not in the SDK headers, but stable since Windows 8.
#[allow(non_snake_case)]
mod rm {
    use std::ffi::c_void;
    #[windows_core::interface("db3afbfb-08e6-46c6-aa70-bf9a34c30ab7")]
    pub unsafe trait IRadioManager: windows_core::IUnknown {
        fn IsRMSupported(&self, state: *mut u32) -> windows_core::HRESULT;
        fn GetUIRadioInstances(&self, out: *mut *mut c_void) -> windows_core::HRESULT;
        fn GetSystemRadioState(&self, enabled: *mut i32, hw: *mut i32, reason: *mut i32) -> windows_core::HRESULT;
        fn SetSystemRadioState(&self, enabled: i32) -> windows_core::HRESULT;
    }

    const CLSID_RADIO_MANAGEMENT: windows_core::GUID = windows_core::GUID::from_u128(0x581333f6_28db_41be_bc7a_ff201f12f3f6);

    fn radio_manager() -> windows_core::Result<IRadioManager> {
        use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_ALL};
        unsafe { CoCreateInstance(&CLSID_RADIO_MANAGEMENT, None, CLSCTX_ALL) }
    }

    /// Airplane mode on? `None` = not available. Call with COM initialised.
    pub fn airplane() -> Option<bool> {
        let rm = radio_manager().ok()?;
        let (mut enabled, mut hw, mut reason) = (0i32, 0i32, 0i32);
        unsafe { rm.GetSystemRadioState(&mut enabled, &mut hw, &mut reason) }.ok().ok()?;
        // "System radio state enabled" = radios allowed = airplane mode off.
        Some(enabled == 0)
    }

    pub fn set_airplane(on: bool) -> windows_core::Result<()> {
        let rm = radio_manager()?;
        unsafe { rm.SetSystemRadioState(if on { 0 } else { 1 }) }.ok()
    }
}
pub use rm::{airplane, set_airplane};

// ----------------------------------------------------------- Mobile hotspot

fn tethering() -> windows_core::Result<windows::Networking::NetworkOperators::NetworkOperatorTetheringManager> {
    use windows::Networking::Connectivity::NetworkInformation;
    use windows::Networking::NetworkOperators::*;
    let profile = NetworkInformation::GetInternetConnectionProfile()?;
    if NetworkOperatorTetheringManager::GetTetheringCapabilityFromConnectionProfile(&profile)? != TetheringCapability::Enabled {
        return Err(windows_core::Error::from_hresult(windows_core::HRESULT(0x80004001u32 as i32)));
    }
    NetworkOperatorTetheringManager::CreateFromConnectionProfile(&profile)
}

/// Mobile hotspot on? `None` = no internet connection to share, or not supported.
pub fn hotspot() -> Option<bool> {
    use windows::Networking::NetworkOperators::TetheringOperationalState;
    let m = tethering().ok()?;
    Some(m.TetheringOperationalState().ok()? == TetheringOperationalState::On)
}

pub fn set_hotspot(on: bool) -> windows_core::Result<()> {
    use windows::Networking::NetworkOperators::TetheringOperationStatus;
    let m = tethering()?;
    let op = if on { m.StartTetheringAsync()? } else { m.StopTetheringAsync()? };
    let r = op.get()?;
    if r.Status()? != TetheringOperationStatus::Success {
        let msg = r.AdditionalErrorMessage().map(|s| s.to_string()).unwrap_or_default();
        crate::util::log(&format!("Mobile hotspot: status {:?} {msg}", r.Status()?.0));
    }
    Ok(())
}

// -------------------------------------------------------------- Night light

/// Warm filter through the display gamma ramp: public GDI API, works with or
/// without Explorer and needs no background work. Windows drops the ramp on a
/// display change and after resume, so the bar re-applies it then
/// (`reapply`). Lightbar resets it when it exits.
#[repr(C)]
struct Ramp {
    r: [u16; 256],
    g: [u16; 256],
    b: [u16; 256],
}

/// Channel factors, strongest first. Windows rejects ramps that stray too
/// far from identity on some drivers; then the milder one is used.
const WARM: [(f32, f32, f32); 2] = [(1.0, 0.86, 0.70), (1.0, 0.92, 0.82)];

fn ramp(f: (f32, f32, f32)) -> Ramp {
    let mut r = Ramp { r: [0; 256], g: [0; 256], b: [0; 256] };
    for i in 0..256 {
        let v = (i * 257) as f32;
        r.r[i] = (v * f.0).min(65535.0) as u16;
        r.g[i] = (v * f.1).min(65535.0) as u16;
        r.b[i] = (v * f.2).min(65535.0) as u16;
    }
    r
}

/// Apply `ramp` to every display attached to the desktop. `true` if at
/// least one display took it.
unsafe fn set_ramp_all(ramp: &Ramp) -> bool {
    use windows_sys::Win32::Graphics::Gdi::*;
    use windows_sys::Win32::UI::ColorSystem::SetDeviceGammaRamp;
    let mut any = false;
    for i in 0.. {
        let mut dd: DISPLAY_DEVICEW = zeroed();
        dd.cb = size_of::<DISPLAY_DEVICEW>() as u32;
        if EnumDisplayDevicesW(null(), i, &mut dd, 0) == 0 {
            break;
        }
        if dd.StateFlags & DISPLAY_DEVICE_ATTACHED_TO_DESKTOP == 0 {
            continue;
        }
        let dc = CreateDCW(null(), dd.DeviceName.as_ptr(), null(), null());
        if dc.is_null() {
            continue;
        }
        if SetDeviceGammaRamp(dc, ramp as *const Ramp as *const c_void) != 0 {
            any = true;
        }
        DeleteDC(dc);
    }
    any
}

/// Night light on/off. `true` if the displays accepted it.
pub unsafe fn set_night_light(on: bool) -> bool {
    if !on {
        return set_ramp_all(&ramp((1.0, 1.0, 1.0)));
    }
    WARM.iter().any(|f| set_ramp_all(&ramp(*f)))
}

/// After display changes and resume: re-apply if switched on.
pub unsafe fn reapply_night_light() {
    if crate::settings::get().night_light {
        set_night_light(true);
    }
}

// ---------------------------------------------------------- Nearby sharing

const CDP: &str = r"Software\Microsoft\Windows\CurrentVersion\CDP";
const NEAR_SHARE: &str = "NearShareChannelUserAuthzPolicy";

unsafe fn reg_dword(path: &str, name: &str) -> Option<u32> {
    let mut v = 0u32;
    let mut size = 4u32;
    let r = RegGetValueW(HKEY_CURRENT_USER, w16(path).as_ptr(), w16(name).as_ptr(), RRF_RT_REG_DWORD, null_mut(), &mut v as *mut u32 as *mut c_void, &mut size);
    (r == 0).then_some(v)
}

unsafe fn set_reg_dword(path: &str, name: &str, v: u32) -> bool {
    RegSetKeyValueW(HKEY_CURRENT_USER, w16(path).as_ptr(), w16(name).as_ptr(), REG_DWORD, &v as *const u32 as *const c_void, 4) == 0
}

/// Nearby sharing: 0 = off, 1 = my devices only, 2 = everyone nearby (the
/// same value the Settings app writes).
pub unsafe fn nearby() -> u32 {
    reg_dword(CDP, NEAR_SHARE).unwrap_or(0).min(2)
}

pub unsafe fn set_nearby(v: u32) {
    if !set_reg_dword(CDP, NEAR_SHARE, v.min(2)) {
        crate::util::log("Nearby sharing: registry value not writable");
    }
}

// ------------------------------------------------------------ Accessibility

/// Process ids of running processes with this exe name (case-insensitive).
pub unsafe fn processes(exe: &str) -> Vec<u32> {
    use windows_sys::Win32::System::Diagnostics::ToolHelp::*;
    let mut out = Vec::new();
    let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
    if snap == INVALID_HANDLE_VALUE {
        return out;
    }
    let mut e: PROCESSENTRY32W = zeroed();
    e.dwSize = size_of::<PROCESSENTRY32W>() as u32;
    let mut ok = Process32FirstW(snap, &mut e) != 0;
    while ok {
        let len = e.szExeFile.iter().position(|&c| c == 0).unwrap_or(e.szExeFile.len());
        if String::from_utf16_lossy(&e.szExeFile[..len]).eq_ignore_ascii_case(exe) {
            out.push(e.th32ProcessID);
        }
        ok = Process32NextW(snap, &mut e) != 0;
    }
    CloseHandle(snap);
    out
}

pub unsafe fn running(exe: &str) -> bool {
    !processes(exe).is_empty()
}

/// (pids to close, posts refused). Magnifier, Narrator and Live captions run
/// with UIAccess, one integrity step above Lightbar: Windows (UIPI) refuses
/// messages to their windows and termination by Lightbar.
struct CloseCtx {
    pids: Vec<u32>,
    refused: usize,
    posted: usize,
}

unsafe extern "system" fn close_cb(h: HWND, lp: LPARAM) -> BOOL {
    let ctx = &mut *(lp as *mut CloseCtx);
    let mut pid = 0u32;
    GetWindowThreadProcessId(h, &mut pid);
    if ctx.pids.contains(&pid) && GetWindow(h, GW_OWNER).is_null() && IsWindowVisible(h) != 0 {
        if PostMessageW(h, WM_CLOSE, 0, 0) != 0 {
            ctx.posted += 1;
        } else {
            ctx.refused += 1;
        }
    }
    1
}

/// The app's own exit shortcut: these apps register it themselves, so it
/// works across the UIAccess boundary and without Explorer.
fn exit_keys(exe: &str) -> Option<&'static [(u16, bool)]> {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
    const MAG: [(u16, bool); 4] = [(VK_LWIN, false), (VK_ESCAPE, false), (VK_ESCAPE, true), (VK_LWIN, true)];
    const NARRATOR: [(u16, bool); 6] = [(VK_LCONTROL, false), (VK_LWIN, false), (VK_RETURN, false), (VK_RETURN, true), (VK_LWIN, true), (VK_LCONTROL, true)];
    const CAPTIONS: [(u16, bool); 6] = [(VK_LCONTROL, false), (VK_LWIN, false), (b'L' as u16, false), (b'L' as u16, true), (VK_LWIN, true), (VK_LCONTROL, true)];
    match exe.to_ascii_lowercase().as_str() {
        "magnify.exe" => Some(&MAG),
        "narrator.exe" => Some(&NARRATOR),
        "livecaptions.exe" => Some(&CAPTIONS),
        _ => None,
    }
}

/// Close a running app or start it. Used for Magnifier, Narrator and Live
/// captions. Closing tries, in order: WM_CLOSE to its windows (as its close
/// button would); if Windows refuses that, the app's own exit shortcut;
/// if it still runs two seconds later, ending the process (where allowed).
pub unsafe fn toggle_app(exe: &str) {
    let pids = processes(exe);
    if pids.is_empty() {
        let sys = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
        crate::util::shell_open(&format!(r"{sys}\System32\{exe}"), "", SW_SHOWNORMAL);
        return;
    }
    let mut ctx = CloseCtx { pids, refused: 0, posted: 0 };
    EnumWindows(Some(close_cb), &mut ctx as *mut CloseCtx as LPARAM);
    // Shortcut only when no close got through: it toggles, and would
    // otherwise start the app again right after it closed.
    if ctx.posted > 0 {
        // Closing normally (Narrator may still ask to confirm): leave it be.
        return;
    }
    crate::util::log(&format!("{exe}: close refused for {} window(s), using its exit shortcut", ctx.refused));
    if let Some(keys) = exit_keys(exe) {
        crate::util::send_keys(keys);
    }
    let exe = exe.to_string();
    std::thread::spawn(move || unsafe {
        std::thread::sleep(std::time::Duration::from_secs(2));
        for pid in processes(&exe) {
            use windows_sys::Win32::System::Threading::{OpenProcess, TerminateProcess, PROCESS_TERMINATE};
            let h = OpenProcess(PROCESS_TERMINATE, 0, pid);
            if h.is_null() {
                crate::util::log(&format!("{exe} still running, not allowed to end it (error {})", GetLastError()));
                continue;
            }
            TerminateProcess(h, 0);
            CloseHandle(h);
        }
    });
}

pub unsafe fn sticky_keys() -> bool {
    use windows_sys::Win32::UI::Accessibility::*;
    let mut sk: STICKYKEYS = zeroed();
    sk.cbSize = size_of::<STICKYKEYS>() as u32;
    SystemParametersInfoW(SPI_GETSTICKYKEYS, sk.cbSize, &mut sk as *mut _ as *mut c_void, 0) != 0 && sk.dwFlags & SKF_STICKYKEYSON != 0
}

pub unsafe fn set_sticky_keys(on: bool) {
    use windows_sys::Win32::UI::Accessibility::*;
    let mut sk: STICKYKEYS = zeroed();
    sk.cbSize = size_of::<STICKYKEYS>() as u32;
    if SystemParametersInfoW(SPI_GETSTICKYKEYS, sk.cbSize, &mut sk as *mut _ as *mut c_void, 0) == 0 {
        return;
    }
    if on {
        sk.dwFlags |= SKF_STICKYKEYSON;
    } else {
        sk.dwFlags &= !SKF_STICKYKEYSON;
    }
    SystemParametersInfoW(SPI_SETSTICKYKEYS, sk.cbSize, &mut sk as *mut _ as *mut c_void, SPIF_UPDATEINIFILE | SPIF_SENDCHANGE);
}

// -------------------------------------------------------------- Power mode

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum PowerMode {
    Efficiency,
    Balanced,
    Performance,
}

impl PowerMode {
    pub const ALL: [PowerMode; 3] = [PowerMode::Efficiency, PowerMode::Balanced, PowerMode::Performance];

    fn guid(self) -> GUID {
        match self {
            PowerMode::Efficiency => GUID::from_u128(0x961cc777_2547_4f9d_8174_7d86181b8a7a),
            PowerMode::Balanced => GUID::from_u128(0),
            PowerMode::Performance => GUID::from_u128(0xded574b5_45a0_4f42_8737_46345c09c238),
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            PowerMode::Efficiency => t!("Beste Energieeffizienz", "Best power efficiency"),
            PowerMode::Balanced => t!("Ausbalanciert", "Balanced"),
            PowerMode::Performance => t!("Beste Leistung", "Best performance"),
        }
    }
}

type GetOverlay = unsafe extern "system" fn(*mut GUID) -> u32;
type SetOverlay = unsafe extern "system" fn(GUID) -> u32;

/// powrprof's overlay functions (what Settings › Power mode uses), looked up
/// at run time: not every powrprof.lib exports them.
unsafe fn powrprof(name: &str) -> Option<unsafe extern "system" fn() -> isize> {
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
    let lib = LoadLibraryW(w16("powrprof.dll").as_ptr());
    if lib.is_null() {
        return None;
    }
    let mut cname = name.as_bytes().to_vec();
    cname.push(0);
    GetProcAddress(lib, cname.as_ptr())
}

pub unsafe fn power_mode() -> Option<PowerMode> {
    let f: GetOverlay = std::mem::transmute(powrprof("PowerGetEffectiveOverlayScheme")?);
    let mut g: GUID = zeroed();
    if f(&mut g) != 0 {
        return None;
    }
    PowerMode::ALL.into_iter().find(|m| {
        let o = m.guid();
        o.data1 == g.data1 && o.data2 == g.data2 && o.data3 == g.data3 && o.data4 == g.data4
    })
}

pub unsafe fn set_power_mode(m: PowerMode) {
    let Some(p) = powrprof("PowerSetActiveOverlayScheme") else { return };
    let f: SetOverlay = std::mem::transmute(p);
    let r = f(m.guid());
    if r != 0 {
        crate::util::log(&format!("Power mode not set: error {r}"));
    }
}

/// (percent, charging, minutes left, energy saver on); `None` without battery.
pub unsafe fn battery() -> Option<(u8, bool, Option<u32>, bool)> {
    use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
    let mut s: SYSTEM_POWER_STATUS = zeroed();
    if GetSystemPowerStatus(&mut s) == 0 || s.BatteryFlag & 128 != 0 || s.BatteryLifePercent > 100 {
        return None;
    }
    let left = (s.BatteryLifeTime != u32::MAX && s.ACLineStatus != 1).then_some(s.BatteryLifeTime / 60);
    Some((s.BatteryLifePercent, s.ACLineStatus == 1, left, s.SystemStatusFlag == 1))
}

// -------------------------------------------------------- Bluetooth devices

#[derive(Clone, Debug)]
pub struct BtDevice {
    pub name: String,
    pub connected: bool,
    /// Has audio endpoints: can be connected/disconnected from here.
    pub audio: bool,
    container: Option<windows_core::GUID>,
}

/// Paired Bluetooth devices (classic and LE), connected first. Blocking:
/// call on a worker thread with COM initialised.
pub fn bt_devices() -> Vec<BtDevice> {
    bt_list().unwrap_or_else(|e| {
        crate::util::log(&format!("Bluetooth devices: {e}"));
        Vec::new()
    })
}

fn bt_list() -> windows_core::Result<Vec<BtDevice>> {
    use windows::Devices::Enumeration::{DeviceInformation, DeviceInformationKind};
    use windows::Foundation::Collections::IIterable;
    use windows::Foundation::IReference;
    use windows_core::{Interface, HSTRING};
    const AQS: &str = "(System.Devices.Aep.ProtocolId:=\"{e0cbf06c-cd8b-4647-bb8a-263b43f0f974}\" OR System.Devices.Aep.ProtocolId:=\"{bb7bb05e-5972-42b5-94fc-76eaa7084d49}\") AND System.Devices.Aep.IsPaired:=System.StructuredQueryType.Boolean#True";
    let (k_conn, k_cont) = (HSTRING::from("System.Devices.Aep.IsConnected"), HSTRING::from("System.Devices.Aep.ContainerId"));
    let props: IIterable<HSTRING> = vec![k_conn.clone(), k_cont.clone()].try_into()?;
    let list = DeviceInformation::FindAllAsyncWithKindAqsFilterAndAdditionalProperties(&HSTRING::from(AQS), &props, DeviceInformationKind::AssociationEndpoint)?.get()?;
    let audio = unsafe { audio_containers() };
    let mut out: Vec<BtDevice> = Vec::new();
    for i in 0..list.Size()? {
        let d = list.GetAt(i)?;
        let name = d.Name()?.to_string();
        if name.is_empty() {
            continue;
        }
        let p = d.Properties()?;
        let connected = p.Lookup(&k_conn).ok().and_then(|v| v.cast::<IReference<bool>>().ok()).and_then(|v| v.Value().ok()).unwrap_or(false);
        let container = p.Lookup(&k_cont).ok().and_then(|v| v.cast::<IReference<windows_core::GUID>>().ok()).and_then(|v| v.Value().ok());
        // Classic and LE entries of one device share a container: list it once.
        if let Some(c) = container {
            if let Some(e) = out.iter_mut().find(|e| e.container == Some(c)) {
                e.connected |= connected;
                continue;
            }
        }
        let is_audio = container.is_some_and(|c| audio.contains(&c));
        out.push(BtDevice { name, connected, audio: is_audio, container });
    }
    out.sort_by(|a, b| b.connected.cmp(&a.connected).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    out.truncate(12);
    Ok(out)
}

/// Each audio endpoint (any state) with its container id.
unsafe fn audio_endpoints() -> Vec<(windows::Win32::Media::Audio::IMMDevice, windows_core::GUID)> {
    use windows::Win32::Media::Audio::*;
    use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_ALL, STGM_READ};
    let mut out = Vec::new();
    let Ok(en) = CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL) else { return out };
    let Ok(all) = en.EnumAudioEndpoints(eAll, DEVICE_STATE(DEVICE_STATEMASK_ALL)) else { return out };
    for i in 0..all.GetCount().unwrap_or(0) {
        let Ok(dev) = all.Item(i) else { continue };
        let Ok(store) = dev.OpenPropertyStore(STGM_READ) else { continue };
        let Ok(pv) = store.GetValue(&windows::Win32::Devices::FunctionDiscovery::PKEY_Device_ContainerId) else { continue };
        if let Ok(g) = windows::Win32::System::Com::StructuredStorage::PropVariantToGUID(&pv) {
            out.push((dev, g));
        }
    }
    out
}

unsafe fn audio_containers() -> Vec<windows_core::GUID> {
    audio_endpoints().into_iter().map(|(_, g)| g).collect()
}

/// Ask the Bluetooth audio driver to connect or disconnect the device (the
/// same one-shot request Windows' own "Connect" button sends). Blocking:
/// worker thread, COM initialised.
pub fn bt_connect(dev: &BtDevice, connect: bool) -> bool {
    use windows::Win32::Media::Audio::*;
    use windows::Win32::Media::KernelStreaming::*;
    use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_ALL};
    use windows_core::Interface;
    let Some(container) = dev.container else { return false };
    unsafe {
        let Ok(en) = CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL) else { return false };
        let mut done: Vec<String> = Vec::new();
        let mut ok = false;
        for (ep, c) in audio_endpoints() {
            if c != container {
                continue;
            }
            let ks = (|| -> windows_core::Result<(String, IKsControl)> {
                let topo: IDeviceTopology = ep.Activate(CLSCTX_ALL, None)?;
                let part: IPart = topo.GetConnector(0)?.GetConnectedTo()?.cast()?;
                let id = part.GetTopologyObject()?.GetDeviceId()?;
                let id_s = id.to_string().unwrap_or_default();
                let kdev = en.GetDevice(windows_core::PCWSTR(id.0));
                CoTaskMemFree(Some(id.0 as *const c_void));
                Ok((id_s, kdev?.Activate(CLSCTX_ALL, None)?))
            })();
            let Ok((id, ks)) = ks else { continue };
            // Render and capture endpoints often share one driver: ask once.
            if done.contains(&id) {
                continue;
            }
            done.push(id);
            let prop = KSIDENTIFIER {
                Anonymous: KSIDENTIFIER_0 {
                    Anonymous: KSIDENTIFIER_0_0 {
                        Set: KSPROPSETID_BtAudio,
                        Id: if connect { KSPROPERTY_ONESHOT_RECONNECT.0 as u32 } else { KSPROPERTY_ONESHOT_DISCONNECT.0 as u32 },
                        Flags: KSPROPERTY_TYPE_GET,
                    },
                },
            };
            let mut ret = 0u32;
            match ks.KsProperty(&prop, size_of::<KSIDENTIFIER>() as u32, null_mut(), 0, &mut ret) {
                Ok(()) => ok = true,
                Err(e) => crate::util::log(&format!("Bluetooth {}: {e}", if connect { "connect" } else { "disconnect" })),
            }
        }
        ok
    }
}

// ------------------------------------------------------- Removable drives

#[derive(Clone, Debug)]
pub struct Drive {
    pub letter: char,
    pub label: String,
    device_number: u32,
}

impl Drive {
    pub fn title(&self) -> String {
        if self.label.is_empty() {
            format!("{} ({}:)", t!("Wechseldatenträger", "Removable drive"), self.letter)
        } else {
            format!("{} ({}:)", self.label, self.letter)
        }
    }
}

unsafe fn open_volume(path: &str) -> HANDLE {
    use windows_sys::Win32::Storage::FileSystem::*;
    CreateFileW(w16(path).as_ptr(), 0, FILE_SHARE_READ | FILE_SHARE_WRITE, null(), OPEN_EXISTING, 0, null_mut())
}

unsafe fn device_number(h: HANDLE) -> Option<(u32, u32)> {
    use windows_sys::Win32::System::Ioctl::*;
    use windows_sys::Win32::System::IO::DeviceIoControl;
    let mut n: STORAGE_DEVICE_NUMBER = zeroed();
    let mut ret = 0u32;
    let ok = DeviceIoControl(h, IOCTL_STORAGE_GET_DEVICE_NUMBER, null(), 0, &mut n as *mut _ as *mut c_void, size_of::<STORAGE_DEVICE_NUMBER>() as u32, &mut ret, null_mut());
    (ok != 0).then_some((n.DeviceType, n.DeviceNumber))
}

/// Bus type of the disk behind a volume (USB, SD …).
unsafe fn bus_type(h: HANDLE) -> Option<i32> {
    use windows_sys::Win32::System::Ioctl::*;
    use windows_sys::Win32::System::IO::DeviceIoControl;
    let q = STORAGE_PROPERTY_QUERY { PropertyId: StorageDeviceProperty, QueryType: PropertyStandardQuery, AdditionalParameters: [0] };
    let mut buf = [0u8; 1024];
    let mut ret = 0u32;
    let ok = DeviceIoControl(h, IOCTL_STORAGE_QUERY_PROPERTY, &q as *const _ as *const c_void, size_of::<STORAGE_PROPERTY_QUERY>() as u32, buf.as_mut_ptr() as *mut c_void, buf.len() as u32, &mut ret, null_mut());
    if ok == 0 || (ret as usize) < size_of::<STORAGE_DEVICE_DESCRIPTOR>() {
        return None;
    }
    let d = &*(buf.as_ptr() as *const STORAGE_DEVICE_DESCRIPTOR);
    Some(d.BusType)
}

/// Drives that Windows would offer under "Safely Remove Hardware": USB and
/// SD disks (sticks, card readers, external drives).
pub unsafe fn removable_drives() -> Vec<Drive> {
    use windows_sys::Win32::Storage::FileSystem::*;
    use windows_sys::Win32::System::WindowsProgramming::{DRIVE_FIXED, DRIVE_REMOVABLE};
    let mut out = Vec::new();
    let mask = GetLogicalDrives();
    for i in 0..26u32 {
        if mask & (1 << i) == 0 {
            continue;
        }
        let letter = (b'A' + i as u8) as char;
        let root = format!("{letter}:\\");
        let kind = GetDriveTypeW(w16(&root).as_ptr());
        if kind != DRIVE_REMOVABLE && kind != DRIVE_FIXED {
            continue;
        }
        let h = open_volume(&format!(r"\\.\{letter}:"));
        if h == INVALID_HANDLE_VALUE {
            continue;
        }
        let bus = bus_type(h);
        let num = device_number(h);
        CloseHandle(h);
        let Some((ty, n)) = num else { continue };
        if ty != FILE_DEVICE_DISK || !(bus == Some(BusTypeUsb) || bus == Some(BusTypeSd) || kind == DRIVE_REMOVABLE) {
            continue;
        }
        let mut name = [0u16; 261];
        let label = if GetVolumeInformationW(w16(&root).as_ptr(), name.as_mut_ptr(), name.len() as u32, null_mut(), null_mut(), null_mut(), null_mut(), 0) != 0 {
            let len = name.iter().position(|&c| c == 0).unwrap_or(0);
            String::from_utf16_lossy(&name[..len])
        } else {
            String::new()
        };
        out.push(Drive { letter, label, device_number: n });
    }
    out
}

/// Device instance of the disk with this storage device number.
unsafe fn disk_devinst(number: u32) -> Option<u32> {
    use windows_sys::Win32::Devices::DeviceAndDriverInstallation::*;
    use windows_sys::Win32::System::Ioctl::GUID_DEVINTERFACE_DISK;
    let set = SetupDiGetClassDevsW(&GUID_DEVINTERFACE_DISK, null(), null_mut(), DIGCF_PRESENT | DIGCF_DEVICEINTERFACE);
    if set == INVALID_HANDLE_VALUE as HDEVINFO {
        return None;
    }
    let mut found = None;
    for i in 0.. {
        let mut iface: SP_DEVICE_INTERFACE_DATA = zeroed();
        iface.cbSize = size_of::<SP_DEVICE_INTERFACE_DATA>() as u32;
        if SetupDiEnumDeviceInterfaces(set, null(), &GUID_DEVINTERFACE_DISK, i, &mut iface) == 0 {
            break;
        }
        // Detail = cbSize + path; u32 buffer keeps the struct aligned.
        let mut buf = [0u32; 512];
        let detail = buf.as_mut_ptr() as *mut SP_DEVICE_INTERFACE_DETAIL_DATA_W;
        (*detail).cbSize = size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32;
        let mut info: SP_DEVINFO_DATA = zeroed();
        info.cbSize = size_of::<SP_DEVINFO_DATA>() as u32;
        if SetupDiGetDeviceInterfaceDetailW(set, &iface, detail, (buf.len() * 4) as u32, null_mut(), &mut info) == 0 {
            continue;
        }
        let path = (*detail).DevicePath.as_ptr();
        let h = windows_sys::Win32::Storage::FileSystem::CreateFileW(path, 0, 3, null(), 3, 0, null_mut());
        if h == INVALID_HANDLE_VALUE {
            continue;
        }
        let n = device_number(h);
        CloseHandle(h);
        if n.is_some_and(|(_, n)| n == number) {
            found = Some(info.DevInst);
            break;
        }
    }
    SetupDiDestroyDeviceInfoList(set);
    found
}

/// Prepare the drive for removal (PnP eject of the USB device, like
/// "Safely Remove Hardware"). `Ok` = safe to remove; `Err` = what blocks it.
/// Blocking for up to a few seconds: worker thread.
pub fn eject(drive: &Drive) -> Result<(), String> {
    use windows_sys::Win32::Devices::DeviceAndDriverInstallation::*;
    unsafe {
        let disk = disk_devinst(drive.device_number).ok_or_else(|| t!("Gerät nicht gefunden", "Device not found").to_string())?;
        let mut parent = 0u32;
        let target = if CM_Get_Parent(&mut parent, disk, 0) == CR_SUCCESS { parent } else { disk };
        let mut last = String::new();
        // Windows itself retries: the first request often races a flush.
        for attempt in 0..3 {
            let mut veto: PNP_VETO_TYPE = 0;
            let mut name = [0u16; 260];
            let r = CM_Request_Device_EjectW(target, &mut veto, name.as_mut_ptr(), name.len() as u32, 0);
            if r == CR_SUCCESS && veto == PNP_VetoTypeUnknown {
                return Ok(());
            }
            last = if veto == PNP_VetoOutstandingOpen || veto == PNP_VetoDevice {
                t!("Das Gerät wird noch verwendet. Schließen Sie Programme und Fenster, die es nutzen.", "The device is still in use. Close any programs or windows using it.").to_string()
            } else {
                tf!("Auswerfen nicht möglich (Fehler {r}, Veto {veto})", "Couldn't eject (error {r}, veto {veto})")
            };
            if attempt < 2 {
                std::thread::sleep(std::time::Duration::from_millis(300));
            }
        }
        Err(last)
    }
}

/// Windows' own "Safely Remove Hardware" dialog (works without Explorer).
pub unsafe fn safely_remove_dialog() {
    crate::util::shell_open("rundll32.exe", "shell32.dll,Control_RunDLL hotplug.dll", SW_SHOWNORMAL);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn warm_ramps_are_monotonic_and_capped() {
        for f in WARM {
            let r = ramp(f);
            assert_eq!(r.r[255], 65535);
            assert!(r.b[255] < r.g[255]);
            for i in 1..256 {
                assert!(r.r[i] >= r.r[i - 1] && r.g[i] >= r.g[i - 1] && r.b[i] >= r.b[i - 1]);
            }
        }
        let id = ramp((1.0, 1.0, 1.0));
        assert_eq!(id.g[128], 128 * 257);
    }
}
