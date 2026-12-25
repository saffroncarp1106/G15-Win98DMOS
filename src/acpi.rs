//! ASUS firmware interface (`\\.\ATKACPI`), the same calls the C# app makes.
use crate::config::Curve;
use crate::util::{dry, log, wide};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::{CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING};
use windows_sys::Win32::System::IO::DeviceIoControl;

const IOCTL: u32 = 0x0022_240C;
const DSTS: u32 = 0x5354_5344;
const DEVS: u32 = 0x5356_4544;

pub mod id {
    pub const UNIVERSAL: u32 = 0x0010_0021;
    pub const CPU_FAN: u32 = 0x0011_0013;
    pub const GPU_FAN: u32 = 0x0011_0014;
    pub const PERFORMANCE: u32 = 0x0012_0075;
    pub const GPU_ECO: u32 = 0x0009_0020;
    pub const BATTERY_LIMIT: u32 = 0x0012_0057;
    pub const OVERDRIVE: u32 = 0x0005_0019;
    pub const CPU_CURVE: u32 = 0x0011_0024;
    pub const GPU_CURVE: u32 = 0x0011_0025;
    pub const TEMP_CPU: u32 = 0x0012_0094;
    pub const TEMP_GPU: u32 = 0x0012_0097;
    pub const PPT_SPPT: u32 = 0x0012_00A0;
    pub const PPT_SPL: u32 = 0x0012_00A3;
    pub const PPT_FPPT: u32 = 0x0012_00C1;
    pub const GPU_BOOST: u32 = 0x0012_00C0;
    pub const GPU_TEMP: u32 = 0x0012_00C2;
}

pub const BRIGHTNESS_DOWN: u32 = 0x10;
pub const BRIGHTNESS_UP: u32 = 0x20;

pub struct Acpi {
    handle: HANDLE,
}

// The handle is only used for independent, synchronous IOCTLs.
unsafe impl Send for Acpi {}

impl Acpi {
    pub fn open() -> Self {
        let path = wide(r"\\.\ATKACPI");
        let handle = unsafe {
            CreateFileW(path.as_ptr(), 0xC000_0000, FILE_SHARE_READ | FILE_SHARE_WRITE, std::ptr::null(), OPEN_EXISTING, 0x80, std::ptr::null_mut())
        };
        if handle == INVALID_HANDLE_VALUE {
            log("ATKACPI not available (ASUS System Control Interface missing?)");
        }
        Acpi { handle }
    }

    pub fn connected(&self) -> bool {
        self.handle != INVALID_HANDLE_VALUE
    }

    fn call(&self, method: u32, args: &[u8]) -> Option<[u8; 16]> {
        if !self.connected() {
            return None;
        }
        let input = frame(method, args);
        let mut out = [0u8; 16];
        let mut returned = 0u32;
        let ok = unsafe {
            DeviceIoControl(self.handle, IOCTL, input.as_ptr().cast(), input.len() as u32, out.as_mut_ptr().cast(), out.len() as u32, &mut returned, std::ptr::null_mut())
        };
        (ok != 0).then_some(out)
    }

    pub fn raw(&self, device: u32, arg: u32) -> Option<[u8; 16]> {
        let mut args = [0u8; 8];
        args[..4].copy_from_slice(&device.to_le_bytes());
        args[4..].copy_from_slice(&arg.to_le_bytes());
        self.call(DSTS, &args)
    }

    /// Negative means "not supported".
    pub fn get(&self, device: u32) -> i32 {
        match self.raw(device, 0) {
            Some(out) => i32::from_le_bytes([out[0], out[1], out[2], out[3]]).wrapping_sub(65536),
            None => -1,
        }
    }

    pub fn supported(&self, device: u32) -> bool {
        self.get(device) >= 0
    }

    pub fn set(&self, device: u32, value: i32, name: &str) -> bool {
        self.set_bytes(device, &value.to_le_bytes(), &format!("{name} = {value}"))
    }

    fn set_bytes(&self, device: u32, params: &[u8], what: &str) -> bool {
        if dry() {
            log(format!("skip write {what}"));
            return true;
        }
        let mut args = device.to_le_bytes().to_vec();
        args.extend_from_slice(params);
        let result = self.call(DEVS, &args).map(|o| i32::from_le_bytes([o[0], o[1], o[2], o[3]]));
        log(format!("{what} : {}", match result {
            Some(1) => "OK".to_string(),
            Some(n) => n.to_string(),
            None => "no device".to_string(),
        }));
        result == Some(1)
    }

    pub fn fan_rpm(&self, device: u32) -> Option<u32> {
        let v = self.get(device);
        let fan = v & 0xFFFF;
        (v >= 0 && fan <= 120).then_some(fan as u32 * 100)
    }

    pub fn temp(&self, device: u32) -> Option<i32> {
        let t = self.get(device);
        (1..=120).contains(&t).then_some(t)
    }

    pub fn set_curve(&self, device: u32, curve: &Curve) -> bool {
        self.set_bytes(device, curve, &format!("fan curve {device:#x} {}", crate::config::format_curve(curve)))
    }

    /// Firmware default curve for a performance mode (ASUS swaps 1 and 2 here).
    pub fn default_curve(&self, device: u32, mode: i64) -> Option<Curve> {
        let arg = match mode {
            1 => 2,
            2 => 1,
            _ => 0,
        };
        let out = self.raw(device, arg)?;
        crate::config::valid_curve(&out).then_some(out)
    }
}

fn frame(method: u32, args: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(8 + args.len());
    v.extend_from_slice(&method.to_le_bytes());
    v.extend_from_slice(&(args.len() as u32).to_le_bytes());
    v.extend_from_slice(args);
    v
}

impl Drop for Acpi {
    fn drop(&mut self) {
        if self.connected() {
            unsafe { CloseHandle(self.handle) };
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn request_layout() {
        let f = super::frame(super::DEVS, &[1, 2, 3, 4]);
        assert_eq!(&f[..4], b"DEVS");
        assert_eq!(&f[4..8], &[4, 0, 0, 0]);
        assert_eq!(&f[8..], &[1, 2, 3, 4]);
    }
}
