//! "Run on startup" through Task Scheduler (own task name, so the C# task is untouched until asked).
use crate::util::{dry, log};
use std::os::windows::process::CommandExt;
use std::process::Command;

const TASK: &str = "GHelperRust";
const NO_WINDOW: u32 = 0x0800_0000;

fn schtasks(args: &[&str]) -> Option<std::process::Output> {
    Command::new("schtasks").args(args).creation_flags(NO_WINDOW).output().ok()
}

pub fn enabled() -> bool {
    schtasks(&["/Query", "/TN", TASK]).is_some_and(|o| o.status.success())
}

/// The C# app's auto-start tasks: `GHelper_<user SID>`, or plain `GHelper` from older versions.
/// Both apps must never start together.
fn old_tasks() -> Vec<String> {
    let sid = Command::new("whoami")
        .args(["/user", "/fo", "csv", "/nh"])
        .creation_flags(NO_WINDOW)
        .output()
        .ok()
        .and_then(|o| sid_from(&String::from_utf8_lossy(&o.stdout)));
    sid.map(|s| format!("GHelper_{s}"))
        .into_iter()
        .chain(["GHelper".to_string()])
        .filter(|name| schtasks(&["/Query", "/TN", name]).is_some_and(|o| o.status.success()))
        .collect()
}

/// `whoami` prints `"DOMAIN\name","S-1-5-..."`.
fn sid_from(line: &str) -> Option<String> {
    let sid = line.trim().rsplit(',').next()?.trim_matches('"');
    sid.starts_with("S-1-").then(|| sid.to_string())
}

fn admin() -> bool {
    unsafe { windows_sys::Win32::UI::Shell::IsUserAnAdmin() != 0 }
}

fn xml(exe: &str, user: &str, elevated: bool) -> String {
    let esc = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    let level = if elevated { "HighestAvailable" } else { "LeastPrivilege" };
    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <Triggers><LogonTrigger><UserId>{user}</UserId></LogonTrigger></Triggers>
  <Principals><Principal><UserId>{user}</UserId><LogonType>InteractiveToken</LogonType><RunLevel>{level}</RunLevel></Principal></Principals>
  <Settings>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
  </Settings>
  <Actions><Exec><Command>{exe}</Command><Arguments>--tray</Arguments></Exec></Actions>
</Task>"#,
        user = esc(user),
        exe = esc(exe),
    )
}

/// Returns an error message suitable for showing to the user.
pub fn set(enable: bool) -> Result<(), String> {
    if dry() {
        log(format!("skip startup task = {enable}"));
        return Ok(());
    }
    if enable {
        for old in old_tasks() {
            if !schtasks(&["/Change", "/TN", &old, "/DISABLE"]).is_some_and(|o| o.status.success()) {
                return Err("run as administrator once, so the old G-Helper startup can be turned off".into());
            }
        }
    }
    let out = if enable {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let user = format!(
            "{}\\{}",
            std::env::var("USERDOMAIN").unwrap_or_default(),
            std::env::var("USERNAME").unwrap_or_default()
        );
        let text = xml(&exe.to_string_lossy(), &user, admin());
        let mut bytes = vec![0xFF, 0xFE];
        bytes.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
        let path = std::env::temp_dir().join("ghelper-rs-task.xml");
        std::fs::write(&path, bytes).map_err(|e| e.to_string())?;
        let out = schtasks(&["/Create", "/F", "/TN", TASK, "/XML", &path.to_string_lossy()]);
        let _ = std::fs::remove_file(&path);
        out
    } else {
        schtasks(&["/Delete", "/F", "/TN", TASK])
    };
    match out {
        Some(o) if o.status.success() => Ok(()),
        Some(o) => Err(String::from_utf8_lossy(&o.stderr).trim().to_string()),
        None => Err("could not run schtasks".into()),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn reads_user_sid() {
        assert_eq!(super::sid_from("\"pc\\me\",\"S-1-5-21-1-2-3-1001\"\r\n").as_deref(), Some("S-1-5-21-1-2-3-1001"));
        assert_eq!(super::sid_from("error"), None);
    }
}
