//! Windows power plan, power-mode overlay, CPU boost and charger state.
use crate::util::{dry, log};
use windows_sys::core::GUID;
use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};

#[link(name = "powrprof")]
extern "system" {
    fn PowerGetActiveScheme(root: *mut core::ffi::c_void, scheme: *mut *mut GUID) -> u32;
    fn PowerSetActiveScheme(root: *mut core::ffi::c_void, scheme: *const GUID) -> u32;
    fn PowerWriteACValueIndex(root: *mut core::ffi::c_void, scheme: *const GUID, group: *const GUID, setting: *const GUID, value: u32) -> u32;
    fn PowerWriteDCValueIndex(root: *mut core::ffi::c_void, scheme: *const GUID, group: *const GUID, setting: *const GUID, value: u32) -> u32;
}

/// Not in the import library, so it is looked up in powrprof.dll at run time.
fn set_overlay(scheme: GUID) -> u32 {
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
    type SetOverlay = unsafe extern "system" fn(GUID) -> u32;
    unsafe {
        let library = LoadLibraryW(crate::util::wide("powrprof.dll").as_ptr());
        match GetProcAddress(library, c"PowerSetActiveOverlayScheme".as_ptr().cast()) {
            Some(f) => std::mem::transmute::<unsafe extern "system" fn() -> isize, SetOverlay>(f)(scheme),
            None => u32::MAX,
        }
    }
}

pub const OVERLAY_SILENT: &str = "961cc777-2547-4f9d-8174-7d86181b8a7a";
pub const OVERLAY_BALANCED: &str = "00000000-0000-0000-0000-000000000000";
pub const OVERLAY_TURBO: &str = "ded574b5-45a0-4f42-8737-46345c09c238";
const PLAN_BALANCED: &str = "381b4222-f694-41f0-9685-ff5bb260df2e";
const PLAN_HIGH: &str = "8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c";

pub fn guid(s: &str) -> Option<GUID> {
    let hex: String = s.chars().filter(|c| *c != '-').collect();
    (hex.len() == 32).then(|| u128::from_str_radix(&hex, 16).ok().map(GUID::from_u128)).flatten()
}

pub fn on_ac() -> bool {
    let mut s: SYSTEM_POWER_STATUS = unsafe { std::mem::zeroed() };
    unsafe { GetSystemPowerStatus(&mut s) };
    s.ACLineStatus == 1
}

pub fn battery_percent() -> Option<u8> {
    let mut s: SYSTEM_POWER_STATUS = unsafe { std::mem::zeroed() };
    unsafe { GetSystemPowerStatus(&mut s) };
    (s.BatteryLifePercent <= 100).then_some(s.BatteryLifePercent)
}

/// A mode's saved value is either a power plan or a Windows power-mode overlay.
pub fn apply_mode(saved: Option<&str>, base: i64) {
    let wanted = saved.unwrap_or(match base {
        1 => OVERLAY_TURBO,
        2 => OVERLAY_SILENT,
        _ => OVERLAY_BALANCED,
    });
    if dry() {
        log(format!("skip Windows power mode {wanted}"));
        return;
    }
    let overlay = [OVERLAY_SILENT, OVERLAY_BALANCED, OVERLAY_TURBO].contains(&wanted);
    let plan = if overlay { PLAN_BALANCED } else { wanted };
    if let Some(g) = guid(plan) {
        let status = unsafe { PowerSetActiveScheme(std::ptr::null_mut(), &g) };
        log(format!("power plan {plan} : {status}"));
    }
    if overlay {
        if let Some(g) = guid(wanted) {
            let status = set_overlay(g);
            log(format!("power mode {wanted} : {status}"));
        }
    } else if wanted != PLAN_HIGH {
        log(format!("custom power plan {wanted}"));
    }
}

pub fn set_cpu_boost(value: u32) {
    if dry() {
        log(format!("skip CPU boost {value}"));
        return;
    }
    let group = GUID::from_u128(0x54533251_82be_4824_96c1_47b60b740d00);
    let setting = GUID::from_u128(0xbe337238_0d82_4146_a960_4f3749d470c7);
    unsafe {
        let mut active: *mut GUID = std::ptr::null_mut();
        if PowerGetActiveScheme(std::ptr::null_mut(), &mut active) != 0 || active.is_null() {
            return;
        }
        PowerWriteACValueIndex(std::ptr::null_mut(), active, &group, &setting, value);
        PowerWriteDCValueIndex(std::ptr::null_mut(), active, &group, &setting, value);
        PowerSetActiveScheme(std::ptr::null_mut(), active);
        windows_sys::Win32::Foundation::LocalFree(active.cast());
    }
    log(format!("CPU boost {value}"));
}
