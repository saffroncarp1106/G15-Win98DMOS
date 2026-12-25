//! The controller: one worker thread owns every slow hardware call.
use crate::acpi::{self, id, Acpi};
use crate::config::{format_curve, parse_curve, Config, Curve};
use crate::display::{self, Screen};
use crate::util::log;
use crate::{hid, startup, winpower};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const SILENT: i64 = 2;
pub const BALANCED: i64 = 0;
pub const TURBO: i64 = 1;

pub const AURA_MODES: &[(i64, &str)] = &[(0, "Static"), (1, "Breathe"), (2, "Color Cycle"), (10, "Strobe"), (20, "Heatmap")];
pub const COLOURS: &[(&str, u32)] = &[
    ("White", 0xFFFFFF),
    ("Red", 0xFF0000),
    ("Orange", 0xFF8000),
    ("Yellow", 0xFFFF00),
    ("Green", 0x00FF00),
    ("Cyan", 0x00FFFF),
    ("Blue", 0x0000FF),
    ("Purple", 0x8000FF),
    ("Pink", 0xFF0080),
];

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Gpu {
    Eco,
    Standard,
    Optimized,
}

#[derive(Debug)]
pub enum Command {
    /// Apply everything (start-up and wake).
    ApplyAll,
    /// The charger may have changed; applies only when it really did.
    PowerCheck,
    Performance(i64),
    CyclePerformance,
    Gpu(Gpu),
    ScreenAuto,
    ScreenHz(u32),
    ScreenMax,
    ScreenMode(display::Mode),
    Overdrive,
    Charge(u8),
    Brightness(u8),
    BrightnessStep(i8),
    Aura(i64),
    AuraCycle,
    Colour(u32),
    Curve(usize, Curve),
    /// Set a per-mode integer such as `limit_total`.
    ModeValue(&'static str, i64),
    ResetMode,
    Startup(bool),
    Refresh,
    Key(u8),
}

/// What the window shows.
#[derive(Clone, Default)]
pub struct Status {
    pub connected: bool,
    pub performance: i64,
    pub gpu: Option<Gpu>,
    pub on_ac: bool,
    pub battery: Option<u8>,
    pub cpu_temp: Option<i32>,
    pub gpu_temp: Option<i32>,
    pub cpu_rpm: Option<u32>,
    pub gpu_rpm: Option<u32>,
    pub screen: Screen,
    pub screen_auto: bool,
    pub overdrive: Option<bool>,
    pub overdrive_pin: i64,
    pub charge_limit: u8,
    pub brightness: u8,
    pub aura: i64,
    pub colour: u32,
    pub curves: [Curve; 2],
    pub fans_custom: bool,
    pub power_custom: bool,
    pub spl: i64,
    pub sppt: i64,
    pub fppt: i64,
    pub gpu_boost: i64,
    pub gpu_target: i64,
    pub startup: bool,
    pub message: String,
}

/// Overdrive follows the refresh rate unless the button pins it.
pub fn overdrive_wanted(pin: i64, hz: u32) -> bool {
    match pin {
        0 => false,
        1 => true,
        _ => hz > 60,
    }
}

/// Optimized = Eco on battery, Standard on the charger (kept on while a monitor is attached).
pub fn optimized_eco(on_ac: bool, external_display: bool) -> bool {
    !on_ac && !external_display
}

pub fn heat_colour(temp: i32) -> [u8; 3] {
    let t = ((temp - 40).clamp(0, 50) * 510 / 50) as u32;
    [t.min(255) as u8, (510 - t).min(255) as u8, 0]
}

pub struct Controller {
    pub acpi: Acpi,
    pub config: Config,
    status: Arc<Mutex<Status>>,
    last_ac: Option<bool>,
    last_heat: [u8; 3],
    force_eco: Option<Instant>,
    notify: Box<dyn Fn() + Send>,
}

impl Controller {
    pub fn new(status: Arc<Mutex<Status>>, notify: Box<dyn Fn() + Send>) -> Self {
        Controller { acpi: Acpi::open(), config: Config::load(), status, last_ac: None, last_heat: [0; 3], force_eco: None, notify }
    }

    pub fn run(mut self, rx: Receiver<Command>) {
        self.refresh(true);
        loop {
            match rx.recv_timeout(Duration::from_secs(2)) {
                Ok(cmd) => {
                    self.handle(cmd);
                    self.refresh(false);
                }
                Err(RecvTimeoutError::Timeout) => self.tick(),
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
    }

    fn say(&self, text: impl Into<String>) {
        let text = text.into();
        log(&text);
        self.status.lock().unwrap().message = text;
        (self.notify)();
    }

    fn mode(&self) -> i64 {
        let m = self.config.int("performance_mode", BALANCED);
        if (0..=2).contains(&m) { m } else { BALANCED }
    }

    fn mode_key(&self, key: &str) -> String {
        format!("{key}_{}", self.mode())
    }

    fn mode_get(&self, key: &str) -> Option<i64> {
        self.config.get(&self.mode_key(key))
    }

    fn handle(&mut self, cmd: Command) {
        match cmd {
            Command::ApplyAll => self.apply_all(),
            Command::PowerCheck => {
                // Trailing-edge: the window re-arms a timer on every event, so the final state always lands here.
                if self.last_ac != Some(winpower::on_ac()) {
                    self.apply_all();
                }
            }
            Command::Performance(m) => self.set_performance(m),
            Command::CyclePerformance => {
                let next = match self.mode() {
                    SILENT => BALANCED,
                    BALANCED => TURBO,
                    _ => SILENT,
                };
                self.set_performance(next);
            }
            Command::Gpu(g) => self.set_gpu(g),
            Command::ScreenAuto => {
                self.config.set("screen_auto", 1);
                self.apply_screen();
            }
            Command::ScreenHz(hz) => self.manual_hz(hz),
            Command::ScreenMax => {
                let hz = display::query().max_hz();
                self.manual_hz(hz);
            }
            Command::ScreenMode(mode) => {
                let screen = display::query();
                if screen.internal {
                    self.config.set("screen_auto", 0);
                }
                display::set(&screen, mode);
                self.apply_overdrive(mode.hz);
            }
            Command::Overdrive => {
                let next = match self.config.int("overdrive_pin", -1) {
                    -1 => 1,
                    1 => 0,
                    _ => -1,
                };
                self.config.set("overdrive_pin", next);
                let hz = display::query().current.map_or(60, |m| m.hz);
                self.apply_overdrive(hz);
            }
            Command::Charge(limit) => {
                let limit = limit.clamp(40, 100) as i64;
                self.config.set("charge_limit", limit);
                self.apply_battery();
            }
            Command::Brightness(level) => self.set_brightness(level),
            Command::BrightnessStep(step) => {
                let level = (self.brightness() as i8 + step).clamp(0, 3) as u8;
                self.set_brightness(level);
            }
            Command::Aura(mode) => {
                self.config.set("aura_mode", mode);
                self.apply_aura();
            }
            Command::AuraCycle => {
                let current = self.config.int("aura_mode", 0);
                let i = AURA_MODES.iter().position(|m| m.0 == current).unwrap_or(0);
                self.config.set("aura_mode", AURA_MODES[(i + 1) % AURA_MODES.len()].0);
                self.apply_aura();
            }
            Command::Colour(rgb) => {
                self.config.set("aura_color", (rgb | 0xFF00_0000) as i32 as i64);
                self.apply_aura();
            }
            Command::Curve(fan, curve) => {
                if crate::config::valid_curve(&curve) {
                    let name = if fan == 0 { "fan_profile_cpu" } else { "fan_profile_gpu" };
                    let key = self.mode_key(name);
                    self.config.set(&key, format_curve(&curve));
                    if self.mode_get("auto_apply") == Some(1) {
                        self.apply_fans();
                    }
                }
            }
            Command::ModeValue(name, value) => {
                let key = self.mode_key(name);
                self.config.set(&key, value);
                match name {
                    // Switching a custom setting off needs a firmware mode reset to take effect.
                    "auto_apply" | "auto_apply_power" if value == 0 => self.set_performance(self.mode()),
                    "auto_apply" => self.apply_fans(),
                    "gpu_boost" | "gpu_temp" => self.apply_gpu_limits(),
                    _ => self.apply_power(),
                }
            }
            Command::ResetMode => {
                for name in ["auto_apply", "auto_apply_power"] {
                    let key = self.mode_key(name);
                    self.config.set(&key, 0);
                }
                for (fan, name) in ["fan_profile_cpu", "fan_profile_gpu"].iter().enumerate() {
                    let device = if fan == 0 { id::CPU_CURVE } else { id::GPU_CURVE };
                    if let Some(c) = self.acpi.default_curve(device, self.mode()) {
                        let key = self.mode_key(name);
                        self.config.set(&key, format_curve(&c));
                    }
                }
                self.set_performance(self.mode());
                self.say("Fans and power reset to firmware defaults");
            }
            Command::Startup(on) => match startup::set(on) {
                Ok(()) => {
                    self.status.lock().unwrap().startup = startup::enabled();
                }
                Err(e) => self.say(format!("Startup: {e}")),
            },
            Command::Refresh => self.status.lock().unwrap().startup = startup::enabled(),
            Command::Key(code) => self.hotkey(code),
        }
    }

    fn hotkey(&mut self, code: u8) {
        match code {
            93 | 153 | 174 => self.handle(Command::CyclePerformance),
            196 => self.handle(Command::BrightnessStep(1)),
            197 => self.handle(Command::BrightnessStep(-1)),
            199 => {
                let next = (self.brightness() + 1) % 4;
                self.set_brightness(next);
            }
            178 => self.handle(Command::AuraCycle),
            // Fn+F7 / Fn+F8 are normally handled by ASUS Optimization; cover for it when it is off.
            16 | 32 if !optimization_running() => {
                let key = if code == 16 { acpi::BRIGHTNESS_DOWN } else { acpi::BRIGHTNESS_UP };
                self.acpi.set(id::UNIVERSAL, key as i32, "screen brightness");
            }
            _ => log(format!("unhandled key {code}")),
        }
    }

    fn apply_all(&mut self) {
        let ac = winpower::on_ac();
        self.last_ac = Some(ac);
        log(format!("applying settings ({})", if ac { "charger" } else { "battery" }));
        self.apply_battery();
        hid::init_input();
        // Each power source remembers its own performance mode (same keys as the C# app).
        let saved = self.config.get(&format!("performance_{}", ac as i64));
        self.set_performance(saved.unwrap_or_else(|| self.mode()));
        if self.config.is("gpu_auto") {
            self.apply_optimized();
        }
        self.apply_screen();
        self.apply_backlight();
        self.apply_aura();
    }

    fn set_performance(&mut self, mode: i64) {
        let mode = if (0..=2).contains(&mode) { mode } else { BALANCED };
        self.config.set("performance_mode", mode);
        self.config.set(&format!("performance_{}", winpower::on_ac() as i64), mode);
        self.status.lock().unwrap().performance = mode;
        (self.notify)();

        self.acpi.set(id::PERFORMANCE, mode as i32, "performance mode");
        winpower::apply_mode(self.config.text(&format!("powermode_{mode}")), mode);
        if let Some(boost) = self.mode_get("auto_boost").filter(|b| *b >= 0) {
            winpower::set_cpu_boost(boost as u32);
        }
        pause(100);
        self.apply_fans();
        pause(800);
        self.apply_power();
        self.apply_gpu_limits();
    }

    fn curve(&self, fan: usize) -> Curve {
        let (name, device) = if fan == 0 { ("fan_profile_cpu", id::CPU_CURVE) } else { ("fan_profile_gpu", id::GPU_CURVE) };
        self.config
            .text(&self.mode_key(name))
            .and_then(parse_curve)
            .or_else(|| self.acpi.default_curve(device, self.mode()))
            .unwrap_or([30, 40, 50, 60, 70, 80, 90, 100, 0, 10, 20, 30, 40, 50, 60, 70])
    }

    fn apply_fans(&mut self) {
        if self.mode_get("auto_apply") != Some(1) {
            return;
        }
        let cpu = self.acpi.set_curve(id::CPU_CURVE, &self.curve(0));
        let gpu = self.acpi.set_curve(id::GPU_CURVE, &self.curve(1));
        if !(cpu && gpu) {
            self.say("Firmware rejected the custom fan curve");
            self.acpi.set(id::PERFORMANCE, self.mode() as i32, "performance mode reset");
        }
    }

    fn apply_power(&mut self) {
        if self.mode_get("auto_apply_power") != Some(1) {
            return;
        }
        let limit = |v: Option<i64>| v.filter(|w| (5..=150).contains(w)).map(|w| w as i32);
        let Some(spl) = limit(self.mode_get("limit_total")) else { return };
        let sppt = limit(self.mode_get("limit_slow")).unwrap_or(spl);
        if self.acpi.supported(id::PPT_SPPT) {
            self.acpi.set(id::PPT_SPL, spl, "power limit SPL");
            self.acpi.set(id::PPT_SPPT, sppt, "power limit sPPT");
        }
        if let Some(fppt) = limit(self.mode_get("limit_fast")) {
            if self.acpi.supported(id::PPT_FPPT) {
                self.acpi.set(id::PPT_FPPT, fppt, "power limit fPPT");
            }
        }
    }

    fn apply_gpu_limits(&mut self) {
        if let Some(b) = self.mode_get("gpu_boost").filter(|b| (5..=25).contains(b)) {
            if self.acpi.supported(id::GPU_BOOST) {
                self.acpi.set(id::GPU_BOOST, b as i32, "GPU boost");
            }
        }
        if let Some(t) = self.mode_get("gpu_temp").filter(|t| (75..=87).contains(t)) {
            if self.acpi.supported(id::GPU_TEMP) {
                self.acpi.set(id::GPU_TEMP, t as i32, "GPU temp target");
            }
        }
    }

    fn set_eco(&mut self, eco: bool) {
        let now = self.acpi.get(id::GPU_ECO);
        if now < 0 || (now == 1) == eco {
            return;
        }
        if eco && gpu_busy() {
            // A second press of Eco within ten seconds overrides.
            if self.force_eco.map_or(true, |t| t.elapsed() > Duration::from_secs(10)) {
                self.force_eco = Some(Instant::now());
                self.say("NVIDIA GPU is busy. Close the game, or press Eco again to force");
                return;
            }
        }
        self.force_eco = None;
        self.say(if eco { "Switching the NVIDIA GPU off..." } else { "Switching the NVIDIA GPU on..." });
        self.acpi.set(id::GPU_ECO, eco as i32, "GPU eco");
        self.config.set("gpu_mode", if eco { 0 } else { 1 });
        pause(500);
        if !eco {
            // The GPU forgets its limits while powered off.
            self.apply_gpu_limits();
        }
        self.say("");
    }

    fn apply_optimized(&mut self) {
        let eco = optimized_eco(winpower::on_ac(), display::external_connected());
        self.set_eco(eco);
    }

    fn set_gpu(&mut self, gpu: Gpu) {
        if self.acpi.get(id::GPU_ECO) < 0 {
            self.say("GPU switching is not supported here");
            return;
        }
        self.config.set("gpu_auto", (gpu == Gpu::Optimized) as i64);
        match gpu {
            Gpu::Eco => self.set_eco(true),
            Gpu::Standard => self.set_eco(false),
            Gpu::Optimized => self.apply_optimized(),
        }
        self.apply_screen();
    }

    fn manual_hz(&mut self, hz: u32) {
        let screen = display::query();
        let Some(mut mode) = screen.current else { return };
        if !screen.modes.iter().any(|m| m.width == mode.width && m.height == mode.height && m.hz == hz) {
            self.say(format!("{hz}Hz is not offered at this resolution"));
            return;
        }
        if screen.internal {
            self.config.set("screen_auto", 0);
        }
        mode.hz = hz;
        display::set(&screen, mode);
        self.apply_overdrive(hz);
    }

    fn apply_screen(&mut self) {
        let screen = display::query();
        let Some(mut mode) = screen.current else { return };
        if screen.internal && self.config.is("screen_auto") {
            let wanted = if winpower::on_ac() { screen.max_hz() } else { 60 };
            if screen.modes.iter().any(|m| m.width == mode.width && m.height == mode.height && m.hz == wanted) {
                mode.hz = wanted;
                display::set(&screen, mode);
            }
        }
        if screen.internal {
            self.apply_overdrive(mode.hz);
        }
    }

    fn apply_overdrive(&mut self, hz: u32) {
        let now = self.acpi.get(id::OVERDRIVE);
        if now < 0 || self.config.is("no_overdrive") {
            return;
        }
        let wanted = overdrive_wanted(self.config.int("overdrive_pin", -1), hz) as i32;
        if now != wanted {
            self.acpi.set(id::OVERDRIVE, wanted, "overdrive");
        }
    }

    fn apply_battery(&mut self) {
        let limit = self.config.int("charge_limit", 100);
        if (40..=100).contains(&limit) {
            self.acpi.set(id::BATTERY_LIMIT, limit as i32, "battery limit");
        }
    }

    fn brightness(&self) -> u8 {
        let key = if winpower::on_ac() { "keyboard_brightness" } else { "keyboard_brightness_ac" };
        self.config.int(key, 1).clamp(0, 3) as u8
    }

    fn set_brightness(&mut self, level: u8) {
        // (The C# key names are historical: "_ac" is the battery value.)
        let key = if winpower::on_ac() { "keyboard_brightness" } else { "keyboard_brightness_ac" };
        self.config.set(key, level.min(3) as i64);
        hid::brightness(level);
    }

    fn apply_backlight(&mut self) {
        let on = |k: &str| self.config.get(k) != Some(0);
        hid::power_flags(on("keyboard_awake"), on("keyboard_boot"), on("keyboard_sleep"), on("keyboard_shutdown"));
        hid::brightness(self.brightness());
    }

    fn colour(&self) -> u32 {
        self.config.int("aura_color", 0xFFFFFF) as u32 & 0xFFFFFF
    }

    fn apply_aura(&mut self) {
        if self.config.is("skip_aura") {
            return;
        }
        let mode = self.config.int("aura_mode", 0);
        let c = self.colour();
        let rgb = [(c >> 16) as u8, (c >> 8) as u8, c as u8];
        match mode {
            20 => {
                self.last_heat = [0; 3];
                self.heatmap();
            }
            0 | 1 | 2 | 10 => hid::effect(mode as u8, rgb, 0xEB),
            _ => log(format!("aura mode {mode} is not supported")),
        }
    }

    fn heatmap(&mut self) {
        if let Some(t) = self.acpi.temp(id::TEMP_CPU) {
            let colour = heat_colour(t);
            if colour != self.last_heat {
                self.last_heat = colour;
                hid::live_colour(colour);
            }
        }
    }

    fn tick(&mut self) {
        if self.config.int("aura_mode", 0) == 20 && !self.config.is("skip_aura") {
            self.heatmap();
        }
        if crate::util::VISIBLE.load(std::sync::atomic::Ordering::Relaxed) {
            self.refresh(false);
        }
    }

    fn refresh(&mut self, full: bool) {
        let a = &self.acpi;
        let eco = a.get(id::GPU_ECO);
        let overdrive = a.get(id::OVERDRIVE);
        let curves = [self.curve(0), self.curve(1)];
        let startup = full.then(startup::enabled);
        {
            let mut s = self.status.lock().unwrap();
            s.connected = a.connected();
            s.performance = self.mode();
            s.gpu = (eco >= 0).then(|| {
                if self.config.is("gpu_auto") { Gpu::Optimized } else if eco == 1 { Gpu::Eco } else { Gpu::Standard }
            });
            s.on_ac = winpower::on_ac();
            s.battery = winpower::battery_percent();
            s.cpu_temp = a.temp(id::TEMP_CPU);
            s.gpu_temp = if eco == 1 { None } else { a.temp(id::TEMP_GPU) };
            s.cpu_rpm = a.fan_rpm(id::CPU_FAN);
            s.gpu_rpm = a.fan_rpm(id::GPU_FAN);
            s.screen = display::query();
            s.screen_auto = self.config.is("screen_auto");
            s.overdrive = (overdrive >= 0 && !self.config.is("no_overdrive")).then_some(overdrive == 1);
            s.overdrive_pin = self.config.int("overdrive_pin", -1);
            s.charge_limit = self.config.int("charge_limit", 100).clamp(40, 100) as u8;
            s.brightness = self.brightness();
            s.aura = self.config.int("aura_mode", 0);
            s.colour = self.colour();
            s.curves = curves;
            s.fans_custom = self.mode_get("auto_apply") == Some(1);
            s.power_custom = self.mode_get("auto_apply_power") == Some(1);
            s.spl = self.mode_get("limit_total").unwrap_or(45);
            s.sppt = self.mode_get("limit_slow").unwrap_or(s.spl);
            s.fppt = self.mode_get("limit_fast").unwrap_or(65);
            s.gpu_boost = self.mode_get("gpu_boost").unwrap_or(15);
            s.gpu_target = self.mode_get("gpu_temp").unwrap_or(87);
            if let Some(v) = startup {
                s.startup = v;
            }
        }
        (self.notify)();
    }
}

fn pause(ms: u64) {
    if !crate::util::dry() {
        std::thread::sleep(Duration::from_millis(ms));
    }
}

/// Same threshold as the C# app. Only asked while the GPU is already powered.
fn gpu_busy() -> bool {
    use std::os::windows::process::CommandExt;
    !crate::util::dry()
        && std::process::Command::new("nvidia-smi")
            .args(["--query-gpu=utilization.gpu", "--format=csv,noheader,nounits"])
            .creation_flags(0x0800_0000)
            .output()
            .is_ok_and(|o| String::from_utf8_lossy(&o.stdout).trim().parse::<u32>().is_ok_and(|u| u > 10))
}

fn optimization_running() -> bool {
    use std::os::windows::process::CommandExt;
    std::process::Command::new("tasklist")
        .args(["/FI", "IMAGENAME eq AsusOptimization.exe", "/NH"])
        .creation_flags(0x0800_0000)
        .output()
        .is_ok_and(|o| String::from_utf8_lossy(&o.stdout).contains("AsusOptimization"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overdrive_follows_refresh_unless_pinned() {
        assert!(overdrive_wanted(-1, 165));
        assert!(!overdrive_wanted(-1, 60));
        assert!(overdrive_wanted(1, 60));
        assert!(!overdrive_wanted(0, 165));
    }

    #[test]
    fn optimized_gpu_rule() {
        assert!(optimized_eco(false, false));
        assert!(!optimized_eco(true, false));
        assert!(!optimized_eco(false, true));
    }

    #[test]
    fn heat_runs_green_to_red() {
        assert_eq!(heat_colour(30), [0, 255, 0]);
        assert_eq!(heat_colour(95), [255, 0, 0]);
    }
}
