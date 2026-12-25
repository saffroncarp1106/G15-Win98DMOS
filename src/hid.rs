//! ASUS HID keyboard: backlight brightness, Aura effects and the hotkey stream.
use crate::util::{dry, log};
use windows_sys::Win32::Devices::DeviceAndDriverInstallation::*;
use windows_sys::Win32::Devices::HumanInterfaceDevice::*;
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::*;

const VID: u16 = 0x0B05;
const PIDS: &[u16] = &[0x19b6, 0x1866, 0x1869, 0x1854, 0x1a30, 0x1822, 0x1837, 0x184a, 0x183d];
pub const INPUT_ID: u8 = 0x5A;
pub const AURA_ID: u8 = 0x5D;

pub struct Device {
    handle: HANDLE,
    feature_len: usize,
    output_len: usize,
    input_len: usize,
}

unsafe impl Send for Device {}

impl Drop for Device {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.handle) };
    }
}

fn open(path: &[u16]) -> HANDLE {
    unsafe {
        CreateFileW(path.as_ptr(), 0xC000_0000, FILE_SHARE_READ | FILE_SHARE_WRITE, std::ptr::null(), OPEN_EXISTING, 0, std::ptr::null_mut())
    }
}

/// Every ASUS keyboard collection that accepts the given feature report id.
pub fn find(report_id: u8) -> Vec<Device> {
    let mut found = Vec::new();
    unsafe {
        let mut guid = std::mem::zeroed();
        HidD_GetHidGuid(&mut guid);
        let set = SetupDiGetClassDevsW(&guid, std::ptr::null(), std::ptr::null_mut(), DIGCF_PRESENT | DIGCF_DEVICEINTERFACE);
        for index in 0.. {
            let mut iface: SP_DEVICE_INTERFACE_DATA = std::mem::zeroed();
            iface.cbSize = std::mem::size_of::<SP_DEVICE_INTERFACE_DATA>() as u32;
            if SetupDiEnumDeviceInterfaces(set, std::ptr::null(), &guid, index, &mut iface) == 0 {
                break;
            }
            // u32 storage keeps the detail struct aligned
            let mut buf = [0u32; 256];
            let detail = buf.as_mut_ptr() as *mut SP_DEVICE_INTERFACE_DETAIL_DATA_W;
            (*detail).cbSize = std::mem::size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32;
            if SetupDiGetDeviceInterfaceDetailW(set, &iface, detail, 1024, std::ptr::null_mut(), std::ptr::null_mut()) == 0 {
                continue;
            }
            let start = std::ptr::addr_of!((*detail).DevicePath) as *const u16;
            let len = (0..500).take_while(|&i| *start.add(i) != 0).count();
            let path: Vec<u16> = std::slice::from_raw_parts(start, len + 1).to_vec();
            if let Some(dev) = probe(&path, report_id) {
                found.push(dev);
            }
        }
        SetupDiDestroyDeviceInfoList(set);
    }
    found
}

unsafe fn probe(path: &[u16], report_id: u8) -> Option<Device> {
    let handle = open(path);
    if handle == INVALID_HANDLE_VALUE {
        return None;
    }
    let mut dev = Device { handle, feature_len: 0, output_len: 0, input_len: 0 };
    let mut attr: HIDD_ATTRIBUTES = std::mem::zeroed();
    attr.Size = std::mem::size_of::<HIDD_ATTRIBUTES>() as u32;
    if !HidD_GetAttributes(handle, &mut attr) || attr.VendorID != VID || !PIDS.contains(&attr.ProductID) {
        return None;
    }
    let mut parsed: PHIDP_PREPARSED_DATA = std::mem::zeroed();
    if !HidD_GetPreparsedData(handle, &mut parsed) {
        return None;
    }
    let mut caps: HIDP_CAPS = std::mem::zeroed();
    HidP_GetCaps(parsed, &mut caps);
    dev.feature_len = caps.FeatureReportByteLength as usize;
    dev.output_len = caps.OutputReportByteLength as usize;
    dev.input_len = caps.InputReportByteLength as usize;

    let mut ids = Vec::new();
    let mut count = caps.NumberFeatureValueCaps;
    if count > 0 {
        let mut values: Vec<HIDP_VALUE_CAPS> = vec![std::mem::zeroed(); count as usize];
        HidP_GetValueCaps(HidP_Feature, values.as_mut_ptr(), &mut count, parsed);
        ids.extend(values.iter().take(count as usize).map(|v| v.ReportID));
    }
    let mut count = caps.NumberFeatureButtonCaps;
    if count > 0 {
        let mut buttons: Vec<HIDP_BUTTON_CAPS> = vec![std::mem::zeroed(); count as usize];
        HidP_GetButtonCaps(HidP_Feature, buttons.as_mut_ptr(), &mut count, parsed);
        ids.extend(buttons.iter().take(count as usize).map(|b| b.ReportID));
    }
    HidD_FreePreparsedData(parsed);
    (dev.feature_len > 0 && ids.contains(&report_id)).then_some(dev)
}

fn pad(data: &[u8], len: usize) -> Vec<u8> {
    let mut v = data.to_vec();
    v.resize(len.max(data.len()), 0);
    v
}

impl Device {
    fn set_feature(&self, data: &[u8]) -> bool {
        let p = pad(data, self.feature_len);
        unsafe { HidD_SetFeature(self.handle, p.as_ptr().cast(), p.len() as u32) }
    }

    fn write(&self, data: &[u8]) -> bool {
        let p = pad(data, self.output_len);
        let mut n = 0;
        unsafe { WriteFile(self.handle, p.as_ptr(), p.len() as u32, &mut n, std::ptr::null_mut()) != 0 }
    }

    /// Blocks until the next hotkey report; `None` when the device goes away.
    pub fn read_key(&self) -> Option<u8> {
        let mut buf = vec![0u8; self.input_len.max(64)];
        loop {
            let mut n = 0;
            let ok = unsafe { ReadFile(self.handle, buf.as_mut_ptr(), buf.len() as u32, &mut n, std::ptr::null_mut()) };
            if ok == 0 {
                return None;
            }
            if n > 1 && buf[0] == INPUT_ID && buf[1] > 0 && buf[1] != 236 {
                return Some(buf[1]);
            }
        }
    }
}

fn input_command(data: &[u8], what: &str) {
    if dry() {
        log(format!("skip HID {what}"));
        return;
    }
    for dev in find(INPUT_ID) {
        if !dev.set_feature(data) {
            log(format!("HID {what} failed"));
        }
    }
}

fn aura_commands(messages: &[Vec<u8>], what: &str) {
    if dry() {
        log(format!("skip HID {what}"));
        return;
    }
    for dev in find(AURA_ID) {
        for m in messages {
            if !dev.write(m) && !dev.set_feature(m) {
                log(format!("HID {what} failed"));
            }
        }
    }
}

/// Handshake that makes the keyboard report its hotkeys.
pub fn init_input() {
    let mut msg = vec![INPUT_ID];
    msg.extend_from_slice(b"ASUS Tech.Inc.");
    input_command(&msg, "input init");
}

pub fn brightness(level: u8) {
    input_command(&[INPUT_ID, 0xBA, 0xC5, 0xC4, level.min(3)], &format!("brightness {level}"));
}

/// Keep the backlight on while awake, asleep, booting and shutting down, as configured.
pub fn power_flags(awake: bool, boot: bool, sleep: bool, shutdown: bool) {
    aura_commands(&[power_message(awake, boot, sleep, shutdown)], "power flags");
}

fn power_message(awake: bool, boot: bool, sleep: bool, shutdown: bool) -> Vec<u8> {
    let bit = |on: bool, n: u8| (on as u8) << n;
    // keyboard and logo share a byte: boot=1, awake=3, sleep=5, shutdown=7 are the keyboard bits
    let keyboard = bit(boot, 1) | bit(awake, 3) | bit(sleep, 5) | bit(shutdown, 7);
    let logo = bit(boot, 0) | bit(awake, 2) | bit(sleep, 4) | bit(shutdown, 6);
    vec![AURA_ID, 0xBD, 0x01, keyboard | logo, 0, 0, 0, 0xFF]
}

pub fn effect_message(mode: u8, rgb: [u8; 3], speed: u8) -> Vec<u8> {
    let mut m = vec![0u8; 17];
    m[0] = AURA_ID;
    m[1] = 0xB3;
    m[3] = mode;
    m[4..7].copy_from_slice(&rgb);
    m[7] = speed;
    m[9] = if rgb == [0, 0, 0] { 0xFF } else if mode == 1 { 0x01 } else { 0x00 };
    m
}

/// Store the effect in the keyboard.
pub fn effect(mode: u8, rgb: [u8; 3], speed: u8) {
    aura_commands(&[effect_message(mode, rgb, speed), vec![AURA_ID, 0xB5, 0, 0, 0], vec![AURA_ID, 0xB4]], "effect");
}

/// Change the colour without saving it (used by the live heatmap).
pub fn live_colour(rgb: [u8; 3]) {
    if !dry() {
        for dev in find(AURA_ID) {
            dev.set_feature(&effect_message(0, rgb, 0xEB));
            dev.set_feature(&[AURA_ID, 0xB5, 0, 0, 0]);
        }
    }
}

pub fn describe() -> String {
    format!("aura collections: {}, hotkey collections: {}", find(AURA_ID).len(), find(INPUT_ID).len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn effect_layout() {
        let m = effect_message(1, [255, 0, 0], 0xEB);
        assert_eq!(&m[..10], &[0x5D, 0xB3, 0, 1, 255, 0, 0, 0xEB, 0, 1]);
        assert_eq!(m.len(), 17);
    }

    #[test]
    fn power_bits() {
        assert_eq!(power_message(true, true, true, true)[3], 0xFF);
        assert_eq!(power_message(false, false, false, false)[3], 0);
    }
}
