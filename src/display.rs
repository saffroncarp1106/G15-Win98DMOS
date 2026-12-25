//! Screen modes: finds the laptop panel (or the primary display) and switches resolution / Hz.
use crate::util::{dry, from_wide, log, wide};
use windows_sys::Win32::Devices::Display::*;
use windows_sys::Win32::Graphics::Gdi::*;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Mode {
    pub width: u32,
    pub height: u32,
    pub hz: u32,
}

#[derive(Clone, Default)]
pub struct Screen {
    /// GDI name such as `\\.\DISPLAY1`; `None` targets the primary display.
    pub device: Option<String>,
    pub internal: bool,
    pub current: Option<Mode>,
    pub modes: Vec<Mode>,
}

impl Screen {
    pub fn max_hz(&self) -> u32 {
        let Some(c) = self.current else { return 0 };
        self.modes.iter().filter(|m| m.width == c.width && m.height == c.height).map(|m| m.hz).max().unwrap_or(c.hz)
    }
}

/// (GDI device name of the built-in panel if active, whether any external display is active)
fn topology() -> (Option<String>, bool) {
    let (mut internal, mut external) = (None, false);
    unsafe {
        let (mut paths_len, mut modes_len) = (0u32, 0u32);
        if GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut paths_len, &mut modes_len) != 0 {
            return (None, false);
        }
        let mut paths: Vec<DISPLAYCONFIG_PATH_INFO> = vec![std::mem::zeroed(); paths_len as usize];
        let mut modes: Vec<DISPLAYCONFIG_MODE_INFO> = vec![std::mem::zeroed(); modes_len as usize];
        if QueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS, &mut paths_len, paths.as_mut_ptr(), &mut modes_len, modes.as_mut_ptr(), std::ptr::null_mut()) != 0 {
            return (None, false);
        }
        for path in paths.iter().take(paths_len as usize) {
            let mut target: DISPLAYCONFIG_TARGET_DEVICE_NAME = std::mem::zeroed();
            target.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME;
            target.header.size = std::mem::size_of_val(&target) as u32;
            target.header.adapterId = path.targetInfo.adapterId;
            target.header.id = path.targetInfo.id;
            if DisplayConfigGetDeviceInfo(&mut target.header) != 0 {
                continue;
            }
            let tech = target.outputTechnology;
            if tech != DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INTERNAL && tech != DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EMBEDDED {
                external = true;
                continue;
            }
            let mut source: DISPLAYCONFIG_SOURCE_DEVICE_NAME = std::mem::zeroed();
            source.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME;
            source.header.size = std::mem::size_of_val(&source) as u32;
            source.header.adapterId = path.sourceInfo.adapterId;
            source.header.id = path.sourceInfo.id;
            if DisplayConfigGetDeviceInfo(&mut source.header) == 0 {
                internal = Some(from_wide(&source.viewGdiDeviceName));
            }
        }
    }
    (internal, external)
}

pub fn external_connected() -> bool {
    topology().1
}

fn devmode() -> DEVMODEW {
    let mut dm: DEVMODEW = unsafe { std::mem::zeroed() };
    dm.dmSize = std::mem::size_of::<DEVMODEW>() as u16;
    dm
}

fn to_mode(dm: &DEVMODEW) -> Mode {
    Mode { width: dm.dmPelsWidth, height: dm.dmPelsHeight, hz: dm.dmDisplayFrequency }
}

fn name_ptr(name: &Option<Vec<u16>>) -> *const u16 {
    name.as_ref().map_or(std::ptr::null(), |n| n.as_ptr())
}

pub fn query() -> Screen {
    let device = topology().0;
    let name = device.as_deref().map(wide);
    let mut screen = Screen { internal: device.is_some(), device, ..Default::default() };
    let mut dm = devmode();
    unsafe {
        if EnumDisplaySettingsExW(name_ptr(&name), ENUM_CURRENT_SETTINGS, &mut dm, 0) != 0 {
            screen.current = Some(to_mode(&dm));
        }
        let mut i = 0;
        while EnumDisplaySettingsExW(name_ptr(&name), i, &mut dm, 0) != 0 {
            let m = to_mode(&dm);
            if dm.dmBitsPerPel == 32 && !screen.modes.contains(&m) {
                screen.modes.push(m);
            }
            i += 1;
        }
    }
    screen.modes.sort_by(|a, b| (b.width, b.height, b.hz).cmp(&(a.width, a.height, a.hz)));
    screen
}

pub fn set(screen: &Screen, mode: Mode) {
    let what = format!("screen {}x{} {}Hz", mode.width, mode.height, mode.hz);
    if screen.current == Some(mode) {
        return;
    }
    if dry() {
        log(format!("skip {what}"));
        return;
    }
    let name = screen.device.as_deref().map(wide);
    let mut dm = devmode();
    unsafe {
        if EnumDisplaySettingsExW(name_ptr(&name), ENUM_CURRENT_SETTINGS, &mut dm, 0) == 0 {
            return;
        }
        dm.dmPelsWidth = mode.width;
        dm.dmPelsHeight = mode.height;
        dm.dmDisplayFrequency = mode.hz;
        dm.dmFields = DM_PELSWIDTH | DM_PELSHEIGHT | DM_DISPLAYFREQUENCY;
        let result = ChangeDisplaySettingsExW(name_ptr(&name), &dm, std::ptr::null_mut(), CDS_UPDATEREGISTRY, std::ptr::null());
        log(format!("{what} : {result}"));
    }
}
