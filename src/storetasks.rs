//! Startup tasks of Store apps (`windows.startupTask`, e.g. Teams) at sign-in
//! in shell mode, otherwise run by Explorer.
//!
//! Explorer and ShellAppRuntime.exe use two internal WinRT classes of
//! `Windows.ApplicationModel.dll` for this: one lists the tasks with their
//! on/off state, the other starts one the way the app expects at startup (in
//! the background, not as if clicked). ShellAppRuntime would run them itself,
//! but only together with the Run keys, which Lightbar already handles
//! (`startup`, `apphost`). The interfaces were read from ShellAppRuntime.exe
//! with Microsoft's public symbols; they are undocumented, so everything runs in
//! a short-lived helper process (`lightbar.exe --detach store-tasks`): whatever
//! goes wrong there can't touch the bar, and nothing stays in memory.
//!
//! Logged are counts and error codes, no app names.

use std::ffi::c_void;
use std::ptr::null_mut;
use std::time::{Duration, Instant};

use windows::core::{h, Error, IInspectable, IUnknown, Interface, Result, GUID, HRESULT};
use windows::Foundation::{AsyncStatus, IAsyncInfo};
use windows::Win32::Foundation::{E_FAIL, E_POINTER};
use windows::Win32::System::WinRT::{RoActivateInstance, RoGetActivationFactory};

use crate::util::log;

pub const ARG: &str = "store-tasks";

const IID_TASKS: GUID = GUID::from_u128(0x9a3392ce_bb67_4d5d_a130_59b6ca9ee5a3);
const IID_ACTIVATOR: GUID = GUID::from_u128(0x104ba70f_4eed_4a8e_a5b5_cf4a5b86c218);
const LIST_WAIT: Duration = Duration::from_secs(30);

type OutPtr = unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT;
type OutU32 = unsafe extern "system" fn(*mut c_void, *mut u32) -> HRESULT;
type GetAt = unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> HRESULT;
type Activate = unsafe extern "system" fn(*mut c_void, *mut c_void, *mut u32) -> HRESULT;

/// Method `slot` of a COM object (0–5 belong to IInspectable).
unsafe fn method(obj: &IUnknown, slot: usize) -> *const c_void {
    let vtable = *(obj.as_raw() as *const *const *const c_void);
    *vtable.add(slot)
}

unsafe fn query(obj: &IInspectable, iid: &GUID) -> Result<IUnknown> {
    let mut p = null_mut();
    obj.query(iid, &mut p).ok()?;
    owned(p)
}

unsafe fn owned(p: *mut c_void) -> Result<IUnknown> {
    if p.is_null() { Err(Error::from(E_POINTER)) } else { Ok(IUnknown::from_raw(p)) }
}

unsafe fn call(obj: &IUnknown, slot: usize) -> Result<IUnknown> {
    let f: OutPtr = std::mem::transmute(method(obj, slot));
    let mut p = null_mut();
    f(obj.as_raw(), &mut p).ok()?;
    owned(p)
}

/// The startup tasks known to Windows, each with its state.
unsafe fn tasks() -> Result<Vec<(IUnknown, u32)>> {
    let factory: IInspectable = RoGetActivationFactory(h!("Windows.ApplicationModel.Internal.StartupTaskInternal"))?;
    let op = call(&query(&factory, &IID_TASKS)?, 7)?;
    let info: IAsyncInfo = op.cast()?;
    let t = Instant::now();
    while info.Status()? == AsyncStatus::Started {
        if t.elapsed() > LIST_WAIT {
            return Err(Error::new(E_FAIL, "timeout"));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    // IAsyncOperation::GetResults, then IVectorView::Size and GetAt.
    let list = call(&op, 8)?;
    let size: OutU32 = std::mem::transmute(method(&list, 7));
    let at: GetAt = std::mem::transmute(method(&list, 6));
    let mut n = 0u32;
    size(list.as_raw(), &mut n).ok()?;
    let mut out = Vec::new();
    for i in 0..n {
        let mut p = null_mut();
        at(list.as_raw(), i, &mut p).ok()?;
        let task = owned(p)?;
        let state: OutU32 = std::mem::transmute(method(&task, 16));
        let mut s = 0u32;
        state(task.as_raw(), &mut s).ok()?;
        out.push((task, s));
    }
    Ok(out)
}

/// `StartupTaskState`: 2 = on, 4 = on by policy; everything else is off.
fn enabled(state: u32) -> bool {
    matches!(state, 2 | 4)
}

unsafe fn run() -> Result<()> {
    let all = tasks()?;
    let total = all.len();
    let on: Vec<IUnknown> = all.into_iter().filter(|(_, s)| enabled(*s)).map(|(t, _)| t).collect();
    let (mut started, mut errors) = (0, Vec::new());
    if !on.is_empty() {
        let activator = query(&RoActivateInstance(h!("Windows.ApplicationModel.Internal.StartupTaskActivator"))?, &IID_ACTIVATOR)?;
        let activate: Activate = std::mem::transmute(method(&activator, 6));
        for t in &on {
            let mut pid = 0u32;
            match activate(activator.as_raw(), t.as_raw(), &mut pid).ok() {
                Ok(()) => started += 1,
                Err(e) => errors.push(format!("0x{:08X}", e.code().0)),
            }
        }
    }
    log(&format!("Autostart Store-Apps: {started} gestartet, {} fehlgeschlagen {errors:?}, {} abgeschaltet", errors.len(), total - on.len()));
    Ok(())
}

/// In the helper process.
pub fn helper_main() -> bool {
    let _com = crate::util::ComGuard::mta();
    let r = unsafe { run() };
    if let Err(e) = &r {
        log(&format!("Autostart Store-Apps nicht möglich (0x{:08X})", e.code().0));
    }
    r.is_ok()
}

/// At sign-in, on the startup thread. Store apps are activated through the
/// host (`apphost`), so wait until it is there.
pub fn start() {
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CLEANBOOT};
    // Like Windows: not in safe mode. Without the host Store apps don't start.
    if unsafe { GetSystemMetrics(SM_CLEANBOOT) } != 0 || !crate::settings::get().store_apps || !crate::apphost::available() {
        return;
    }
    let t = Instant::now();
    while !crate::apphost::ready() {
        if t.elapsed() > crate::apphost::START_LIMIT || !crate::shellmode::active() {
            log("Autostart Store-Apps: Store-App-Host nicht bereit, ausgelassen");
            return;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    let r = std::env::current_exe().and_then(|exe| std::process::Command::new(exe).args([crate::startup::DETACH_ARG, ARG]).status());
    match r {
        // 0 and 1 are logged by the helper itself.
        Ok(s) if matches!(s.code(), Some(0 | 1)) => {}
        r => log(&format!("Autostart Store-Apps: Hilfsprozess fehlgeschlagen ({r:?})")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn states() {
        assert_eq!([0, 1, 2, 3, 4].map(enabled), [false, false, true, false, true]);
    }

    /// Reads the real list (starts nothing): proves that the undocumented
    /// interfaces have the expected shape on this Windows.
    #[test]
    fn windows_lists_startup_tasks() {
        let _com = crate::util::ComGuard::mta();
        let all = unsafe { tasks() }.expect("startup task list");
        assert!(all.iter().all(|(_, s)| *s <= 4), "{:?}", all.iter().map(|t| t.1).collect::<Vec<_>>());
        println!("{} startup tasks", all.len());
    }
}
