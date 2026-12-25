//! What is on the two pages, and what each control does.
use crate::config::Curve;
use crate::control::{Command, Gpu, Status, AURA_MODES, BALANCED, COLOURS, SILENT, TURBO};
use crate::ui::*;

pub const WIDTH: i32 = 420;
pub const HEIGHT: i32 = 560;
pub const CAPTION: i32 = 24;

#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub enum Page {
    #[default]
    Main,
    Fans,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Id {
    Minimize,
    Close,
    Tab(Page),
    Perf(i64),
    Gpu(Gpu),
    ScreenAuto,
    Screen60,
    ScreenMax,
    Overdrive,
    Resolution,
    Refresh,
    Apply,
    Brightness(u8),
    Aura,
    Colour,
    Charge,
    Startup,
    Quit,
    FanTab(usize),
    FanPoint(usize),
    FanCustom,
    PowerCustom,
    Limit(usize),
    Reset,
    Item(usize),
}

#[derive(Clone, Copy, PartialEq)]
pub enum Drop {
    Resolution,
    Refresh,
    Aura,
    Colour,
}

/// Power sliders: config key, label, range, unit.
pub const LIMITS: [(&str, &str, i64, i64, &str); 5] = [
    ("limit_total", "CPU sustained (SPL)", 15, 80, "W"),
    ("limit_slow", "CPU slow boost (sPPT)", 15, 80, "W"),
    ("limit_fast", "CPU fast boost (fPPT)", 15, 80, "W"),
    ("gpu_boost", "GPU dynamic boost", 5, 25, "W"),
    ("gpu_temp", "GPU temp target", 75, 87, "\u{B0}C"),
];

pub const GRAPH: R = R { x: 46, y: 108, w: 352, h: 160 };

/// Window-side state that the hardware does not know about.
#[derive(Default)]
pub struct View {
    pub page: Page,
    pub hover: Option<Id>,
    pub down: Option<Id>,
    pub open: Option<Drop>,
    pub fan: usize,
    /// Edits in progress while dragging.
    pub drag_curve: Option<Curve>,
    pub drag_value: Option<i64>,
    pub pick_resolution: Option<(u32, u32)>,
    pub pick_hz: Option<u32>,
    pub hits: Vec<(R, Id)>,
}

impl View {
    fn look(&self, id: Id, on: bool) -> Look {
        Look { on, hover: self.hover == Some(id), down: self.down == Some(id), disabled: false }
    }

    fn button(&mut self, c: &Canvas, a: R, id: Id, label: &str, on: bool) {
        c.button(a, label, self.look(id, on));
        self.hits.push((a, id));
    }

    pub fn hit(&self, x: i32, y: i32) -> Option<Id> {
        self.hits.iter().rev().find(|(a, _)| a.contains(x, y)).map(|h| h.1)
    }

    pub fn resolution(&self, s: &Status) -> Option<(u32, u32)> {
        self.pick_resolution.or_else(|| s.screen.current.map(|m| (m.width, m.height)))
    }

    pub fn resolutions(&self, s: &Status) -> Vec<(u32, u32)> {
        let mut v: Vec<_> = s.screen.modes.iter().map(|m| (m.width, m.height)).collect();
        v.dedup();
        v
    }

    pub fn rates(&self, s: &Status) -> Vec<u32> {
        let res = self.resolution(s);
        s.screen.modes.iter().filter(|m| Some((m.width, m.height)) == res).map(|m| m.hz).collect()
    }

    pub fn hz(&self, s: &Status) -> Option<u32> {
        let rates = self.rates(s);
        self.pick_hz
            .or_else(|| s.screen.current.map(|m| m.hz))
            .filter(|h| rates.contains(h))
            .or_else(|| rates.first().copied())
    }

    fn items(&self, s: &Status, drop: Drop) -> Vec<String> {
        match drop {
            Drop::Resolution => self.resolutions(s).iter().map(|(w, h)| format!("{w}x{h}")).collect(),
            Drop::Refresh => self.rates(s).iter().map(|h| format!("{h} Hz")).collect(),
            Drop::Aura => AURA_MODES.iter().map(|m| m.1.to_string()).collect(),
            Drop::Colour => COLOURS.iter().map(|m| m.0.to_string()).collect(),
        }
    }

    /// Choose entry `i` of the open drop-down.
    pub fn choose(&mut self, s: &Status, i: usize) -> Option<Command> {
        let drop = self.open.take()?;
        match drop {
            Drop::Resolution => {
                self.pick_resolution = self.resolutions(s).get(i).copied();
                None
            }
            Drop::Refresh => {
                self.pick_hz = self.rates(s).get(i).copied();
                None
            }
            Drop::Aura => AURA_MODES.get(i).map(|m| Command::Aura(m.0)),
            Drop::Colour => COLOURS.get(i).map(|m| Command::Colour(m.1)),
        }
    }

    pub fn paint(&mut self, c: &Canvas, s: &Status) {
        self.hits.clear();
        let all = r(0, 0, WIDTH, HEIGHT);
        c.fill(all, PANEL);
        c.outline(all, STROKE);
        self.caption(c, s);

        let tab_main = r(8, 30, 90, 22);
        let tab_fans = r(99, 30, 110, 22);
        self.button(c, tab_main, Id::Tab(Page::Main), "Main", self.page == Page::Main);
        self.button(c, tab_fans, Id::Tab(Page::Fans), "Fans + Power", self.page == Page::Fans);
        let source = match s.battery {
            Some(p) => format!("{} {p}%", if s.on_ac { "Charger" } else { "Battery" }),
            None => String::new(),
        };
        c.right(r(220, 30, 190, 22), &source, MUTED);

        match self.page {
            Page::Main => self.main_page(c, s),
            Page::Fans => self.fan_page(c, s),
        }

        let well = r(8, HEIGHT - 27, WIDTH - 16, 21);
        c.fill(well, BLACK);
        c.bevel(well, true);
        let text = if !s.connected { "ASUS control interface not found" } else { s.message.as_str() };
        c.text(r(well.x + 6, well.y, well.w - 12, well.h), if text.is_empty() { "Ready" } else { text }, MUTED);

        if let Some(drop) = self.open {
            self.popup(c, s, drop);
        }
    }

    fn caption(&mut self, c: &Canvas, s: &Status) {
        let bar = r(1, 1, WIDTH - 2, CAPTION - 1);
        c.fill(bar, BLACK);
        c.fill(r(1, CAPTION, WIDTH - 2, 1), STROKE);
        let mark = r(5, 6, 14, 12);
        c.bevel(mark, false);
        c.fill(r(8, 9, 8, 6), STROKE);
        let mode = match s.performance {
            SILENT => "Silent",
            TURBO => "Turbo",
            _ => "Balanced",
        };
        c.bold(r(24, 1, 300, CAPTION - 1), &format!("G-Helper - {mode}"), TEXT);

        for (a, id) in [(r(WIDTH - 40, 5, 16, 14), Id::Minimize), (r(WIDTH - 21, 5, 16, 14), Id::Close)] {
            let down = self.down == Some(id);
            c.fill(a, if self.hover == Some(id) { HOVER } else { FACE });
            c.bevel(a, down);
            let o = i32::from(down);
            if id == Id::Minimize {
                c.fill(r(a.x + 4 + o, a.y + 10 + o, 6, 2), TEXT);
            } else {
                for i in 0..7 {
                    c.fill(r(a.x + 4 + i + o, a.y + 3 + i + o, 2, 1), TEXT);
                    c.fill(r(a.x + 10 - i + o, a.y + 3 + i + o, 2, 1), TEXT);
                }
            }
            self.hits.push((a, id));
        }
    }

    fn main_page(&mut self, c: &Canvas, s: &Status) {
        let temp = |t: Option<i32>| t.map_or("--".into(), |t| format!("{t}\u{B0}C"));
        let rpm = |v: Option<u32>| v.map_or("--".into(), |v| format!("{v} RPM"));

        c.group(r(8, 58, 404, 80), "Performance Mode");
        for (i, (mode, label)) in [(SILENT, "Silent"), (BALANCED, "Balanced"), (TURBO, "Turbo")].iter().enumerate() {
            self.button(c, r(18 + i as i32 * 129, 80, 126, 30), Id::Perf(*mode), label, s.performance == *mode);
        }
        c.text(r(18, 113, 190, 18), &format!("CPU {}  fan {}", temp(s.cpu_temp), rpm(s.cpu_rpm)), MUTED);
        c.right(r(210, 113, 190, 18), &format!("GPU {}  fan {}", temp(s.gpu_temp), rpm(s.gpu_rpm)), MUTED);

        c.group(r(8, 144, 404, 60), "GPU Mode");
        for (i, (mode, label)) in [(Gpu::Eco, "Eco"), (Gpu::Standard, "Standard"), (Gpu::Optimized, "Optimized")].iter().enumerate() {
            self.button(c, r(18 + i as i32 * 129, 166, 126, 30), Id::Gpu(*mode), label, s.gpu == Some(*mode));
        }

        let name = if s.screen.internal { "Laptop Screen" } else { "Primary Display (laptop screen off)" };
        let now = s.screen.current.map_or(String::new(), |m| format!(": {} Hz", m.hz));
        c.group(r(8, 210, 404, 96), &format!("{name}{now}"));
        let hz = s.screen.current.map_or(0, |m| m.hz);
        let max = s.screen.max_hz();
        self.button(c, r(18, 232, 93, 30), Id::ScreenAuto, "Auto", s.screen_auto);
        let current = s.screen.current.map(|m| (m.width, m.height));
        if s.screen.modes.iter().any(|m| Some((m.width, m.height)) == current && m.hz == 60) {
            self.button(c, r(114, 232, 93, 30), Id::Screen60, "60 Hz", !s.screen_auto && hz == 60);
        } else {
            c.button(r(114, 232, 93, 30), "60 Hz", Look { disabled: true, ..Default::default() });
        }
        self.button(c, r(210, 232, 93, 30), Id::ScreenMax, &format!("{max} Hz"), !s.screen_auto && hz == max && max > 60);
        let od = match s.overdrive_pin {
            0 => "OD: Off",
            1 => "OD: On",
            _ => "OD: Auto",
        };
        if s.overdrive.is_some() {
            self.button(c, r(306, 232, 96, 30), Id::Overdrive, od, s.overdrive_pin == 1);
        }
        let res = self.resolution(s).map_or("-".into(), |(w, h)| format!("{w}x{h}"));
        let rate = self.hz(s).map_or("-".into(), |h| format!("{h} Hz"));
        for (a, id, label, drop) in [
            (r(18, 270, 152, 24), Id::Resolution, res, Drop::Resolution),
            (r(174, 270, 129, 24), Id::Refresh, rate, Drop::Refresh),
        ] {
            c.dropdown(a, &label, self.open == Some(drop));
            self.hits.push((a, id));
        }
        self.button(c, r(306, 270, 96, 24), Id::Apply, "Apply", false);

        c.group(r(8, 312, 404, 96), "Laptop Keyboard");
        c.text(r(18, 334, 70, 24), "Backlight", TEXT);
        for (i, label) in ["Off", "Low", "Mid", "Max"].iter().enumerate() {
            self.button(c, r(92 + i as i32 * 78, 334, 76, 24), Id::Brightness(i as u8), label, s.brightness == i as u8);
        }
        c.text(r(18, 372, 70, 24), "Effect", TEXT);
        let aura = AURA_MODES.iter().find(|m| m.0 == s.aura).map_or("Other", |m| m.1);
        c.dropdown(r(92, 372, 154, 24), aura, self.open == Some(Drop::Aura));
        self.hits.push((r(92, 372, 154, 24), Id::Aura));
        let colour = COLOURS.iter().find(|m| m.1 == s.colour).map_or("Custom", |m| m.0);
        c.dropdown(r(250, 372, 124, 24), colour, self.open == Some(Drop::Colour));
        self.hits.push((r(250, 372, 124, 24), Id::Colour));
        let swatch = r(378, 372, 24, 24);
        c.fill(swatch, s.colour);
        c.bevel(swatch, true);

        let limit = self.drag_value.filter(|_| self.down == Some(Id::Charge)).unwrap_or(s.charge_limit as i64);
        c.group(r(8, 414, 404, 58), &format!("Battery Charge Limit: {limit}%"));
        let track = r(18, 438, 384, 22);
        c.slider(track, (limit - 40) as f32 / 60.0);
        self.hits.push((track, Id::Charge));

        let check = r(18, 490, 170, 22);
        c.checkbox(check, "Run on startup", s.startup, self.hover == Some(Id::Startup));
        self.hits.push((check, Id::Startup));
        self.button(c, r(312, 488, 100, 26), Id::Quit, "Quit", false);
    }

    fn fan_page(&mut self, c: &Canvas, s: &Status) {
        c.group(r(8, 58, 404, 244), "Fan Curve");
        self.button(c, r(18, 78, 60, 22), Id::FanTab(0), "CPU", self.fan == 0);
        self.button(c, r(79, 78, 60, 22), Id::FanTab(1), "GPU", self.fan == 1);
        let curve = self.drag_curve.unwrap_or(s.curves[self.fan]);

        c.fill(GRAPH, BLACK);
        c.bevel(GRAPH.inset(-1), true);
        for i in 0..=5 {
            let y = GRAPH.y + GRAPH.h - 1 - i * (GRAPH.h - 1) / 5;
            c.line((GRAPH.x, y), (GRAPH.x + GRAPH.w, y), HOVER);
            c.right(r(6, y - 8, 36, 16), &format!("{}%", i * 20), MUTED);
        }
        for t in (20..=110).step_by(10) {
            let x = point(t, 0).0;
            c.line((x, GRAPH.y), (x, GRAPH.y + GRAPH.h), HOVER);
            c.centre(r(x - 16, GRAPH.y + GRAPH.h + 2, 32, 16), &t.to_string(), MUTED);
        }
        let points: Vec<(i32, i32)> = (0..8).map(|i| point(curve[i] as i32, curve[8 + i] as i32)).collect();
        for w in points.windows(2) {
            c.line(w[0], w[1], if s.fans_custom { TEXT } else { GRAY });
        }
        for (i, &(x, y)) in points.iter().enumerate() {
            let a = r(x - 4, y - 4, 9, 9);
            c.fill(a, if self.down == Some(Id::FanPoint(i)) { ACCENT } else { FACE });
            c.bevel(a, false);
            self.hits.push((r(x - 7, y - 7, 15, 15), Id::FanPoint(i)));
        }
        if let Some(Id::FanPoint(i)) = self.down.or(self.hover) {
            c.right(r(200, 78, 200, 22), &format!("{}\u{B0}C  {}%", curve[i], curve[8 + i]), TEXT);
        }
        let check = r(18, 287, 200, 14);
        c.checkbox(check, "Use this custom curve", s.fans_custom, self.hover == Some(Id::FanCustom));
        self.hits.push((check, Id::FanCustom));

        c.group(r(8, 308, 404, 184), "Power Limits");
        let values = [s.spl, s.sppt, s.fppt, s.gpu_boost, s.gpu_target];
        for (i, (_, label, min, max, unit)) in LIMITS.iter().enumerate() {
            let y = 328 + i as i32 * 26;
            let value = self.drag_value.filter(|_| self.down == Some(Id::Limit(i))).unwrap_or(values[i]);
            c.text(r(18, y, 140, 22), label, TEXT);
            let track = r(160, y, 196, 22);
            c.slider(track, (value - min) as f32 / (max - min) as f32);
            c.right(r(358, y, 44, 22), &format!("{value}{unit}"), MUTED);
            self.hits.push((track, Id::Limit(i)));
        }
        let check = r(18, 464, 240, 18);
        c.checkbox(check, "Apply CPU power limits", s.power_custom, self.hover == Some(Id::PowerCustom));
        self.hits.push((check, Id::PowerCustom));
        self.button(c, r(282, 500, 130, 24), Id::Reset, "Reset to default", false);
        c.text(r(12, 500, 260, 24), "Settings are per performance mode.", GRAY);
    }

    fn popup(&mut self, c: &Canvas, s: &Status, drop: Drop) {
        let anchor = match drop {
            Drop::Resolution => r(18, 270, 152, 24),
            Drop::Refresh => r(174, 270, 129, 24),
            Drop::Aura => r(92, 372, 154, 24),
            Drop::Colour => r(250, 372, 124, 24),
        };
        let items = self.items(s, drop);
        // Long lists wrap into columns so everything stays inside the window.
        let row = 18;
        let below = anchor.y + anchor.h;
        let height = |n: usize| n as i32 * row + 6;
        let mut columns = 1;
        while height(items.len().div_ceil(columns)) > HEIGHT - 70 {
            columns += 1;
        }
        let rows = items.len().div_ceil(columns).max(1);
        let w = anchor.w.max(96);
        let h = height(rows);
        let y = if below + h <= HEIGHT - 4 { below } else { (anchor.y - h).max(CAPTION + 2) };
        let x = anchor.x.min(WIDTH - w * columns as i32 - 4).max(4);
        let frame = r(x, y, w * columns as i32, h);
        c.fill(frame, PANEL);
        c.bevel(frame, false);
        for (i, label) in items.iter().enumerate() {
            let a = r(x + 3 + (i / rows) as i32 * w, y + 3 + (i % rows) as i32 * row, w - 6, row);
            if self.hover == Some(Id::Item(i)) {
                c.fill(a, SELECTED);
            }
            c.text(r(a.x + 5, a.y, a.w - 6, a.h), label, TEXT);
            self.hits.push((a, Id::Item(i)));
        }
    }
}

/// Graph position of (temperature, percent); the x axis spans 20..=110 C.
pub fn point(temp: i32, percent: i32) -> (i32, i32) {
    let x = GRAPH.x + (temp.clamp(20, 110) - 20) * (GRAPH.w - 1) / 90;
    let y = GRAPH.y + GRAPH.h - 1 - percent.clamp(0, 100) * (GRAPH.h - 1) / 100;
    (x, y)
}

/// Move point `i` to graph position (x, y), keeping temperatures ordered and speeds non-decreasing.
pub fn drag_point(curve: &mut Curve, i: usize, x: i32, y: i32) {
    let temp = (20 + (x - GRAPH.x) * 90 / (GRAPH.w - 1)).clamp(20, 110);
    let percent = ((GRAPH.y + GRAPH.h - 1 - y) * 100 / (GRAPH.h - 1)).clamp(0, 100);
    let low = if i == 0 { 20 } else { curve[i - 1] as i32 };
    let high = if i == 7 { 110 } else { curve[i + 1] as i32 };
    curve[i] = temp.clamp(low, high) as u8;
    curve[8 + i] = percent as u8;
    for j in 0..8 {
        if (j < i && curve[8 + j] > curve[8 + i]) || (j > i && curve[8 + j] < curve[8 + i]) {
            curve[8 + j] = curve[8 + i];
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dragging_keeps_curve_valid() {
        let mut c: Curve = [30, 40, 50, 60, 70, 80, 90, 100, 0, 10, 20, 30, 40, 50, 60, 70];
        drag_point(&mut c, 3, 0, 0);
        assert!(crate::config::valid_curve(&c));
        assert_eq!(c[3], 50);
        assert!(c[8..].windows(2).all(|w| w[0] <= w[1]));
        drag_point(&mut c, 3, 9999, 9999);
        assert!(crate::config::valid_curve(&c));
        assert!(c[8..].windows(2).all(|w| w[0] <= w[1]));
    }
}
