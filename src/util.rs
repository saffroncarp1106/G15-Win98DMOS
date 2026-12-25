//! Small shared helpers: wide strings, logging, app paths.
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

/// When set, nothing is written to hardware, Windows settings or the config file.
pub static DRY_RUN: AtomicBool = AtomicBool::new(false);

/// Sensors are only polled while someone is looking.
pub static VISIBLE: AtomicBool = AtomicBool::new(false);

pub fn dry() -> bool {
    DRY_RUN.load(Ordering::Relaxed)
}

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn from_wide(w: &[u16]) -> String {
    let end = w.iter().position(|&c| c == 0).unwrap_or(w.len());
    String::from_utf16_lossy(&w[..end])
}

pub fn data_dir() -> PathBuf {
    let base = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    base.join("GHelper")
}

pub fn log(msg: impl AsRef<str>) {
    let mut st = unsafe { std::mem::zeroed() };
    unsafe { windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut st) };
    let line = format!(
        "{:02}-{:02} {:02}:{:02}:{:02}: {}{}\n",
        st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond,
        if dry() { "[dry] " } else { "" },
        msg.as_ref()
    );
    let dir = data_dir();
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("ghelper-rs.log");
    if std::fs::metadata(&path).map(|m| m.len() > 512 * 1024).unwrap_or(false) {
        let _ = std::fs::rename(&path, dir.join("ghelper-rs.old.log"));
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = f.write_all(line.as_bytes());
    }
}
