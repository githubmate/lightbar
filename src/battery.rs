//! Low battery notice in shell mode (Explorer's job otherwise).
//!
//! Called whenever the bar reads the battery anyway (power events and its slow
//! safety check), so there is no timer or thread of its own. The levels are
//! Windows' own from the active power plan.

use std::cell::Cell;
use std::ptr::null_mut;

use windows_sys::core::GUID;
use windows_sys::Win32::Foundation::{LocalFree, ERROR_SUCCESS};
use windows_sys::Win32::System::Power::{PowerGetActiveScheme, PowerReadDCValueIndex};

use crate::util::log;

/// Not in windows-sys without another feature: winnt.h, battery subgroup.
const SUBGROUP: GUID = GUID::from_u128(0xe73a048d_bf27_4f12_9731_8b2076e8891f);
const CRITICAL_LEVEL: GUID = GUID::from_u128(0x9a66d8d7_4ff7_4ef9_b5a2_5a326ca2a469);
const LOW_LEVEL: GUID = GUID::from_u128(0x8183ba9a_e910_48da_8769_14ae6dc1170a);
/// "Low battery notification" on or off.
const LOW_NOTICE: GUID = GUID::from_u128(0xbcded951_187b_4d05_bccc_f7e51960c258);

/// The reading may wobble by this much without a second notice.
const WOBBLE: u8 = 3;

#[derive(Clone, Copy, Debug, PartialEq, PartialOrd)]
enum Level {
    Fine,
    Low,
    Critical,
}

thread_local! {
    /// The most serious notice since the battery was last fine.
    static TOLD: Cell<Level> = const { Cell::new(Level::Fine) };
}

struct Plan {
    low: u8,
    critical: u8,
    notify_low: bool,
}

/// What was told before, the reading now → (what counts as told, notice due).
fn judge(told: Level, percent: u8, plugged: bool, plan: &Plan) -> (Level, bool) {
    if plugged || percent > plan.low.max(plan.critical).saturating_add(WOBBLE) {
        return (Level::Fine, false);
    }
    let now = if percent <= plan.critical {
        Level::Critical
    } else if percent <= plan.low && plan.notify_low {
        Level::Low
    } else {
        Level::Fine
    };
    if now > told { (now, true) } else { (told, false) }
}

unsafe fn plan() -> Plan {
    let mut scheme: *mut GUID = null_mut();
    let active = PowerGetActiveScheme(null_mut(), &mut scheme) == ERROR_SUCCESS && !scheme.is_null();
    let read = |setting: &GUID, default: u32| {
        let mut v = 0u32;
        if active && PowerReadDCValueIndex(null_mut(), scheme, &SUBGROUP, setting, &mut v) == ERROR_SUCCESS { v } else { default }
    };
    let p = Plan { low: read(&LOW_LEVEL, 10).min(100) as u8, critical: read(&CRITICAL_LEVEL, 5).min(100) as u8, notify_low: read(&LOW_NOTICE, 1) != 0 };
    if active {
        LocalFree(scheme as _);
    }
    p
}

/// New reading (percent, plugged in) on the bar's thread.
pub unsafe fn check(battery: Option<(u8, bool)>) {
    let Some((percent, plugged)) = battery else { return };
    // Nearly always: nothing to read from the power plan.
    if plugged || percent > 60 || !crate::shellmode::active() {
        TOLD.set(Level::Fine);
        return;
    }
    let (told, due) = judge(TOLD.get(), percent, plugged, &plan());
    // Not shown yet (Explorer is still ending): try again at the next reading.
    if !due {
        TOLD.set(told);
        return;
    }
    let title = if told == Level::Critical {
        tf!("Akku fast leer ({} %)", "Battery almost empty ({} %)", percent)
    } else {
        tf!("Akku schwach ({} %)", "Battery low ({} %)", percent)
    };
    if crate::toasts::notice(&title, t!("Netzteil anschließen.", "Plug in your PC."), Some("ms-settings:batterysaver"), true) {
        TOLD.set(told);
        log(&format!("Akkuwarnung bei {percent} % gezeigt ({told:?})"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLAN: Plan = Plan { low: 20, critical: 5, notify_low: true };

    #[test]
    fn each_level_is_told_once() {
        assert_eq!(judge(Level::Fine, 21, false, &PLAN), (Level::Fine, false));
        assert_eq!(judge(Level::Fine, 20, false, &PLAN), (Level::Low, true));
        assert_eq!(judge(Level::Low, 19, false, &PLAN), (Level::Low, false));
        // The reading wobbles around the limit.
        assert_eq!(judge(Level::Low, 21, false, &PLAN), (Level::Low, false));
        assert_eq!(judge(Level::Low, 5, false, &PLAN), (Level::Critical, true));
        assert_eq!(judge(Level::Critical, 4, false, &PLAN), (Level::Critical, false));
    }

    #[test]
    fn charging_starts_over() {
        assert_eq!(judge(Level::Low, 15, true, &PLAN), (Level::Fine, false));
        assert_eq!(judge(Level::Low, 40, false, &PLAN), (Level::Fine, false));
        assert_eq!(judge(Level::Fine, 15, false, &PLAN), (Level::Low, true));
    }

    #[test]
    fn low_notice_can_be_off_in_windows() {
        let plan = Plan { notify_low: false, ..PLAN };
        assert_eq!(judge(Level::Fine, 15, false, &plan), (Level::Fine, false));
        assert_eq!(judge(Level::Fine, 5, false, &plan), (Level::Critical, true));
    }

    #[test]
    fn windows_power_plan_is_readable() {
        let p = unsafe { plan() };
        assert!(p.low <= 100 && p.critical <= 100);
    }
}
