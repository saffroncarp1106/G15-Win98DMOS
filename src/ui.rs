//! A tiny immediate-mode Win98 Dark toolkit over GDI. Every paint redraws and records hit areas.
use crate::util::wide;
use windows_sys::Win32::Foundation::{POINT, RECT};
use windows_sys::Win32::Graphics::Gdi::*;

pub const BLACK: u32 = 0x000000;
pub const PANEL: u32 = 0x121212;
pub const FACE: u32 = 0x1C1C1C;
pub const HOVER: u32 = 0x292929;
pub const SELECTED: u32 = 0x3B3B3B;
pub const TEXT: u32 = 0xFFFFFF;
pub const MUTED: u32 = 0xD7D7D7;
pub const STROKE: u32 = 0xB8B8B8;
pub const ACCENT: u32 = 0xE0E0E0;
pub const GRAY: u32 = 0x808080;
pub const SHADOW: u32 = 0x6E6E6E;

/// Logical-unit rectangle.
#[derive(Clone, Copy, Debug, Default)]
pub struct R {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

pub const fn r(x: i32, y: i32, w: i32, h: i32) -> R {
    R { x, y, w, h }
}

impl R {
    pub fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.x && y >= self.y && x < self.x + self.w && y < self.y + self.h
    }
    pub fn inset(&self, n: i32) -> R {
        r(self.x + n, self.y + n, self.w - 2 * n, self.h - 2 * n)
    }
}

/// GDI wants 0x00BBGGRR.
fn bgr(c: u32) -> u32 {
    (c >> 16) | (c & 0xFF00) | ((c & 0xFF) << 16)
}

pub struct Canvas {
    pub dc: HDC,
    pub scale: f32,
    font: HFONT,
    bold: HFONT,
}

fn make_font(px: i32, weight: i32) -> HFONT {
    let face = wide("Tahoma");
    unsafe { CreateFontW(-px, 0, 0, 0, weight, 0, 0, 0, DEFAULT_CHARSET as u32, 0, 0, NONANTIALIASED_QUALITY as u32, 0, face.as_ptr()) }
}

impl Canvas {
    pub fn new(dc: HDC, scale: f32) -> Self {
        let px = (12.0 * scale).round() as i32;
        Canvas { dc, scale, font: make_font(px, 400), bold: make_font(px, 700) }
    }

    pub fn px(&self, v: i32) -> i32 {
        (v as f32 * self.scale).round() as i32
    }

    fn rect(&self, a: R) -> RECT {
        RECT { left: self.px(a.x), top: self.px(a.y), right: self.px(a.x + a.w), bottom: self.px(a.y + a.h) }
    }

    pub fn fill(&self, a: R, colour: u32) {
        unsafe {
            let brush = CreateSolidBrush(bgr(colour));
            FillRect(self.dc, &self.rect(a), brush);
            DeleteObject(brush);
        }
    }

    pub fn bevel(&self, a: R, sunken: bool) {
        let (hi, lo) = if sunken { (SHADOW, TEXT) } else { (TEXT, SHADOW) };
        self.fill(r(a.x, a.y, a.w, 1), hi);
        self.fill(r(a.x, a.y, 1, a.h), hi);
        self.fill(r(a.x, a.y + a.h - 1, a.w, 1), lo);
        self.fill(r(a.x + a.w - 1, a.y, 1, a.h), lo);
    }

    pub fn outline(&self, a: R, colour: u32) {
        self.fill(r(a.x, a.y, a.w, 1), colour);
        self.fill(r(a.x, a.y + a.h - 1, a.w, 1), colour);
        self.fill(r(a.x, a.y, 1, a.h), colour);
        self.fill(r(a.x + a.w - 1, a.y, 1, a.h), colour);
    }

    fn draw_text(&self, a: R, s: &str, colour: u32, bold: bool, flags: u32) {
        let text = wide(s);
        let mut rc = self.rect(a);
        unsafe {
            SelectObject(self.dc, if bold { self.bold } else { self.font });
            SetBkMode(self.dc, TRANSPARENT as i32);
            SetTextColor(self.dc, bgr(colour));
            DrawTextW(self.dc, text.as_ptr(), -1, &mut rc, flags | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS);
        }
    }

    pub fn text(&self, a: R, s: &str, colour: u32) {
        self.draw_text(a, s, colour, false, DT_LEFT);
    }
    pub fn bold(&self, a: R, s: &str, colour: u32) {
        self.draw_text(a, s, colour, true, DT_LEFT);
    }
    pub fn centre(&self, a: R, s: &str, colour: u32) {
        self.draw_text(a, s, colour, false, DT_CENTER);
    }
    pub fn right(&self, a: R, s: &str, colour: u32) {
        self.draw_text(a, s, colour, false, DT_RIGHT);
    }

    pub fn line(&self, from: (i32, i32), to: (i32, i32), colour: u32) {
        unsafe {
            let pen = CreatePen(PS_SOLID, self.px(1).max(1), bgr(colour));
            let old = SelectObject(self.dc, pen);
            let mut p = POINT { x: 0, y: 0 };
            MoveToEx(self.dc, self.px(from.0), self.px(from.1), &mut p);
            LineTo(self.dc, self.px(to.0), self.px(to.1));
            SelectObject(self.dc, old);
            DeleteObject(pen);
        }
    }

    pub fn button(&self, a: R, label: &str, state: Look) {
        let face = if state.on { SELECTED } else if state.hover || state.down { HOVER } else { FACE };
        self.fill(a, face);
        self.bevel(a, state.on || state.down);
        if state.hover && !state.disabled {
            self.outline(a.inset(1), ACCENT);
        }
        let shift = i32::from(state.down);
        self.centre(r(a.x + shift + 2, a.y + shift, a.w - 4, a.h), label, if state.disabled { GRAY } else { TEXT });
    }

    pub fn checkbox(&self, a: R, label: &str, checked: bool, hover: bool) {
        let b = r(a.x, a.y + (a.h - 13) / 2, 13, 13);
        self.fill(b, if hover { HOVER } else { BLACK });
        self.bevel(b, true);
        if checked {
            for i in 0..7 {
                let rise = if i < 3 { i } else { 4 - i };
                self.fill(r(b.x + 3 + i, b.y + 5 + rise, 1, 3), TEXT);
            }
        }
        self.text(r(a.x + 19, a.y, a.w - 19, a.h), label, TEXT);
    }

    pub fn dropdown(&self, a: R, label: &str, open: bool) {
        self.fill(a, BLACK);
        self.bevel(a, true);
        self.text(r(a.x + 5, a.y, a.w - 24, a.h), label, TEXT);
        let b = r(a.x + a.w - 18, a.y + 2, 16, a.h - 4);
        self.fill(b, FACE);
        self.bevel(b, open);
        let (cx, cy) = (b.x + 8, b.y + b.h / 2 - 1);
        for i in 0..4 {
            self.fill(r(cx - 3 + i, cy - 1 + i, 7 - 2 * i, 1), TEXT);
        }
    }

    /// Slider with a sunken track and raised thumb; `t` is 0..=1.
    pub fn slider(&self, a: R, t: f32) {
        let track = r(a.x, a.y + a.h / 2 - 2, a.w, 4);
        self.fill(track, BLACK);
        let x = a.x + (t.clamp(0.0, 1.0) * (a.w - 8) as f32).round() as i32;
        self.fill(r(track.x, track.y, x - a.x, track.h), STROKE);
        self.bevel(track, true);
        let thumb = r(x, a.y + 1, 8, a.h - 2);
        self.fill(thumb, FACE);
        self.bevel(thumb, false);
    }

    /// Group box: sunken outline with the label cut into the top edge.
    pub fn group(&self, a: R, title: &str) {
        let frame = r(a.x, a.y + 7, a.w, a.h - 7);
        self.outline(frame, SHADOW);
        self.outline(r(frame.x + 1, frame.y + 1, frame.w, frame.h), TEXT);
        self.outline(frame, SHADOW);
        let text = wide(title);
        let mut size = unsafe { std::mem::zeroed() };
        unsafe {
            SelectObject(self.dc, self.bold);
            GetTextExtentPoint32W(self.dc, text.as_ptr(), text.len() as i32 - 1, &mut size);
        }
        let w = (size.cx as f32 / self.scale) as i32 + 10;
        self.fill(r(a.x + 8, a.y, w, 15), PANEL);
        self.bold(r(a.x + 13, a.y, w, 15), title, TEXT);
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        unsafe {
            DeleteObject(self.font);
            DeleteObject(self.bold);
        }
    }
}

#[derive(Clone, Copy, Default)]
pub struct Look {
    pub on: bool,
    pub hover: bool,
    pub down: bool,
    pub disabled: bool,
}
