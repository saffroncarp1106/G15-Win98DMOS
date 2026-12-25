#![cfg_attr(not(test), windows_subsystem = "windows")]

mod acpi;
mod config;
mod control;
mod display;
mod hid;
mod startup;
mod ui;
mod util;
mod view;
mod winpower;

use control::{Command, Controller, Gpu, Status};
use std::cell::RefCell;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex};
use util::{log, wide};
use view::{Id, Page, View};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::CreateMutexW;
use windows_sys::Win32::UI::HiDpi::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::Shell::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const CLASS: &str = "GHelperRustWindow";
const WM_STATUS: u32 = WM_APP + 1;
const WM_TRAY: u32 = WM_APP + 2;
const WM_SHOW: u32 = WM_APP + 3;
const MOUSE_LEAVE: u32 = 0x02A3;
const TIMER_POWER: usize = 1;
const TIMER_WAKE: usize = 2;

struct App {
    tx: Sender<Command>,
    status: Arc<Mutex<Status>>,
    view: View,
    scale: f32,
    tray_icon: usize,
}

thread_local!(static APP: RefCell<Option<App>> = const { RefCell::new(None) });

/// Borrow the app state; re-entrant window messages simply get `None`.
fn with<T>(f: impl FnOnce(&mut App) -> T) -> Option<T> {
    APP.with(|a| a.try_borrow_mut().ok()?.as_mut().map(f))
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let flag = |f: &str| args.iter().any(|a| a == f);
    let value = |f: &str| args.iter().position(|a| a == f).and_then(|i| args.get(i + 1)).cloned();
    if flag("--dry-run") || flag("--probe") || flag("--preview") {
        util::DRY_RUN.store(true, Ordering::Relaxed);
    }
    unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };

    if let Some(path) = value("--probe") {
        probe(&path);
    } else if let Some(dir) = value("--preview") {
        preview(&dir);
    } else {
        run(flag("--tray"));
    }
}

fn read_status() -> Status {
    let status = Arc::new(Mutex::new(Status::default()));
    let (tx, rx) = channel();
    let shared = status.clone();
    drop(tx);
    // With the channel closed, run() reads everything once and returns. Nothing is written.
    Controller::new(shared, Box::new(|| {})).run(rx);
    let s = status.lock().unwrap().clone();
    s
}

/// Read-only hardware report, for checking detection without changing anything.
fn probe(path: &str) {
    let s = read_status();
    let text = format!(
        "connected={}\nperformance={} on_ac={} battery={:?}\ngpu={:?}\ncpu={:?}C {:?}rpm  gpu={:?}C {:?}rpm\nscreen internal={} current={:?} max_hz={} modes={}\noverdrive={:?} pin={}\ncharge_limit={} brightness={} aura={} colour={:06X}\ncurves cpu={} gpu={}\nstartup={}\n{}\n",
        s.connected, s.performance, s.on_ac, s.battery, s.gpu, s.cpu_temp, s.cpu_rpm, s.gpu_temp, s.gpu_rpm,
        s.screen.internal, s.screen.current, s.screen.max_hz(), s.screen.modes.len(), s.overdrive, s.overdrive_pin,
        s.charge_limit, s.brightness, s.aura, s.colour,
        config::format_curve(&s.curves[0]), config::format_curve(&s.curves[1]), s.startup, hid::describe()
    );
    let modes: Vec<String> = s.screen.modes.iter().map(|m| format!("{}x{}@{}", m.width, m.height, m.hz)).collect();
    let _ = std::fs::write(path, text + &modes.join(" ") + "\n");
}

/// Draw both pages (and an open list) to BMP files without opening a window.
fn preview(dir: &str) {
    let status = read_status();
    let shots = [("main", Page::Main, None), ("fans", Page::Fans, None), ("list", Page::Main, Some(view::Drop::Resolution))];
    for (name, page, open) in shots {
        let mut v = View { page, open, ..Default::default() };
        let (w, h) = (view::WIDTH, view::HEIGHT);
        let pixels = unsafe {
            let screen = GetDC(std::ptr::null_mut());
            let dc = CreateCompatibleDC(screen);
            let bmp = CreateCompatibleBitmap(screen, w, h);
            let old = SelectObject(dc, bmp);
            v.paint(&ui::Canvas::new(dc, 1.0), &status);
            SelectObject(dc, old);
            let mut info: BITMAPINFO = std::mem::zeroed();
            info.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
            info.bmiHeader.biWidth = w;
            info.bmiHeader.biHeight = h;
            info.bmiHeader.biPlanes = 1;
            info.bmiHeader.biBitCount = 32;
            let mut pixels = vec![0u8; (w * h * 4) as usize];
            GetDIBits(dc, bmp, 0, h as u32, pixels.as_mut_ptr().cast(), &mut info, DIB_RGB_COLORS);
            DeleteObject(bmp);
            DeleteDC(dc);
            ReleaseDC(std::ptr::null_mut(), screen);
            pixels
        };
        let mut file = b"BM".to_vec();
        for n in [54 + pixels.len() as u32, 0, 54, 40, w as u32, h as u32] {
            file.extend(n.to_le_bytes());
        }
        file.extend(1u16.to_le_bytes());
        file.extend(32u16.to_le_bytes());
        file.extend([0u8; 24]);
        file.extend(pixels);
        let _ = std::fs::write(format!("{dir}\\{name}.bmp"), file);
    }
}

fn run(start_hidden: bool) {
    let class = wide(CLASS);
    unsafe {
        CreateMutexW(std::ptr::null(), 0, wide("Local\\GHelperRust").as_ptr());
        if GetLastError() == ERROR_ALREADY_EXISTS {
            let other = FindWindowW(class.as_ptr(), std::ptr::null());
            if !other.is_null() {
                PostMessageW(other, WM_SHOW, 0, 0);
            }
            return;
        }
        // Two controllers would fight over the hardware.
        if !util::dry() && csharp_running() {
            let text = wide("The original G-Helper is still running.\n\nQuit it from its tray icon, then start this one again.");
            MessageBoxW(std::ptr::null_mut(), text.as_ptr(), wide("G-Helper").as_ptr(), MB_OK | MB_ICONWARNING);
            return;
        }

        let instance = GetModuleHandleW(std::ptr::null());
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: 0,
            lpfnWndProc: Some(wndproc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: instance,
            hIcon: LoadIconW(instance, 1 as *const u16),
            hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
            hbrBackground: std::ptr::null_mut(),
            lpszMenuName: std::ptr::null(),
            lpszClassName: class.as_ptr(),
            hIconSm: LoadIconW(instance, 1 as *const u16),
        };
        RegisterClassExW(&wc);
        let hwnd = CreateWindowExW(
            0, class.as_ptr(), wide("G-Helper").as_ptr(), WS_POPUP | WS_MINIMIZEBOX | WS_SYSMENU,
            0, 0, view::WIDTH, view::HEIGHT, std::ptr::null_mut(), std::ptr::null_mut(), instance, std::ptr::null(),
        );
        if hwnd.is_null() {
            log("could not create the window");
            return;
        }

        let status = Arc::new(Mutex::new(Status::default()));
        let (tx, rx) = channel();
        let target = hwnd as isize;
        let controller_status = status.clone();
        std::thread::spawn(move || {
            let notify = Box::new(move || {
                PostMessageW(target as HWND, WM_STATUS, 0, 0);
            });
            Controller::new(controller_status, notify).run(rx);
        });
        let _ = tx.send(Command::ApplyAll);
        spawn_hotkeys(tx.clone());

        APP.with(|a| *a.borrow_mut() = Some(App { tx, status, view: View::default(), scale: GetDpiForWindow(hwnd) as f32 / 96.0, tray_icon: 0 }));
        tray(hwnd, NIM_ADD, 3, "G-Helper");
        if !start_hidden {
            show(hwnd);
        }

        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        tray(hwnd, NIM_DELETE, 3, "");
    }
}

fn csharp_running() -> bool {
    use std::os::windows::process::CommandExt;
    std::process::Command::new("tasklist")
        .args(["/FI", "IMAGENAME eq GHelper.exe", "/NH"])
        .creation_flags(0x0800_0000)
        .output()
        .is_ok_and(|o| String::from_utf8_lossy(&o.stdout).contains("GHelper.exe"))
}

fn spawn_hotkeys(tx: Sender<Command>) {
    if util::dry() {
        return;
    }
    std::thread::spawn(move || loop {
        if let Some(device) = hid::find(hid::INPUT_ID).into_iter().next() {
            hid::init_input();
            while let Some(code) = device.read_key() {
                // The ROG key opens the window; everything else is the controller's business.
                if code == 56 {
                    unsafe {
                        let hwnd = FindWindowW(wide(CLASS).as_ptr(), std::ptr::null());
                        PostMessageW(hwnd, WM_SHOW, 1, 0);
                    }
                } else if tx.send(Command::Key(code)).is_err() {
                    return;
                }
            }
        }
        std::thread::sleep(std::time::Duration::from_secs(3));
    });
}

unsafe fn tray(hwnd: HWND, action: u32, icon: usize, tip: &str) {
    let mut data: NOTIFYICONDATAW = std::mem::zeroed();
    data.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    data.hWnd = hwnd;
    data.uID = 1;
    data.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    data.uCallbackMessage = WM_TRAY;
    data.hIcon = LoadImageW(GetModuleHandleW(std::ptr::null()), icon as *const u16, IMAGE_ICON, GetSystemMetrics(SM_CXSMICON), GetSystemMetrics(SM_CYSMICON), LR_SHARED);
    for (slot, ch) in data.szTip.iter_mut().zip(wide(tip).into_iter().take(127)) {
        *slot = ch;
    }
    Shell_NotifyIconW(action, &data);
}

unsafe fn hide(hwnd: HWND, how: i32) {
    util::VISIBLE.store(false, Ordering::Relaxed);
    ShowWindow(hwnd, how);
}

/// Open in the lower-right corner of the work area.
unsafe fn show(hwnd: HWND) {
    let scale = GetDpiForWindow(hwnd) as f32 / 96.0;
    let (w, h) = ((view::WIDTH as f32 * scale) as i32, (view::HEIGHT as f32 * scale) as i32);
    let mut work: RECT = std::mem::zeroed();
    SystemParametersInfoW(SPI_GETWORKAREA, 0, (&mut work as *mut RECT).cast(), 0);
    SetWindowPos(hwnd, HWND_TOP, work.right - w - 10, (work.bottom - h - 10).max(work.top), w, h, SWP_SHOWWINDOW);
    ShowWindow(hwnd, SW_RESTORE);
    SetForegroundWindow(hwnd);
    util::VISIBLE.store(true, Ordering::Relaxed);
    with(|a| {
        a.scale = scale;
        let _ = a.tx.send(Command::Refresh);
    });
}

unsafe fn tray_menu(hwnd: HWND) {
    let menu = CreatePopupMenu();
    let items = [(1, "Silent"), (2, "Balanced"), (3, "Turbo"), (0, ""), (4, "Eco"), (5, "Standard"), (6, "Optimized"), (0, ""), (7, "Open"), (8, "Quit")];
    let status = with(|a| a.status.lock().unwrap().clone()).unwrap_or_default();
    for (id, label) in items {
        let checked = match id {
            1 => status.performance == control::SILENT,
            2 => status.performance == control::BALANCED,
            3 => status.performance == control::TURBO,
            4 => status.gpu == Some(Gpu::Eco),
            5 => status.gpu == Some(Gpu::Standard),
            6 => status.gpu == Some(Gpu::Optimized),
            _ => false,
        };
        let flags = if id == 0 { MF_SEPARATOR } else if checked { MF_STRING | MF_CHECKED } else { MF_STRING };
        AppendMenuW(menu, flags, id, wide(label).as_ptr());
    }
    let mut p = POINT { x: 0, y: 0 };
    GetCursorPos(&mut p);
    SetForegroundWindow(hwnd);
    let picked = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON, p.x, p.y, 0, hwnd, std::ptr::null());
    DestroyMenu(menu);
    let command = match picked {
        1 => Command::Performance(control::SILENT),
        2 => Command::Performance(control::BALANCED),
        3 => Command::Performance(control::TURBO),
        4 => Command::Gpu(Gpu::Eco),
        5 => Command::Gpu(Gpu::Standard),
        6 => Command::Gpu(Gpu::Optimized),
        7 => return show(hwnd),
        8 => {
            DestroyWindow(hwnd);
            return;
        }
        _ => return,
    };
    with(|a| {
        let _ = a.tx.send(command);
    });
}

enum After {
    Nothing,
    Hide,
    Minimize,
    Quit,
}

impl App {
    fn send(&self, c: Command) {
        let _ = self.tx.send(c);
    }

    /// Update a slider or fan point while the mouse is held.
    fn drag(&mut self, x: i32, y: i32) {
        let Some(id) = self.view.down else { return };
        let ratio = |a: ui::R| ((x - a.x - 4) as f32 / (a.w - 8) as f32).clamp(0.0, 1.0);
        let area = self.view.hits.iter().find(|h| h.1 == id).map(|h| h.0);
        match (id, area) {
            (Id::Charge, Some(a)) => self.view.drag_value = Some(40 + (ratio(a) * 60.0).round() as i64),
            (Id::Limit(i), Some(a)) => {
                let (_, _, min, max, _) = view::LIMITS[i];
                self.view.drag_value = Some(min + (ratio(a) * (max - min) as f32).round() as i64);
            }
            (Id::FanPoint(i), _) => {
                let current = self.view.drag_curve.unwrap_or_else(|| self.status.lock().unwrap().curves[self.view.fan]);
                let mut curve = current;
                view::drag_point(&mut curve, i, x, y);
                self.view.drag_curve = Some(curve);
            }
            _ => {}
        }
    }

    fn release(&mut self, x: i32, y: i32) -> After {
        let Some(id) = self.view.down.take() else { return After::Nothing };
        match id {
            Id::Charge => {
                if let Some(v) = self.view.drag_value.take() {
                    self.status.lock().unwrap().charge_limit = v as u8;
                    self.send(Command::Charge(v as u8));
                }
                return After::Nothing;
            }
            Id::Limit(i) => {
                if let Some(v) = self.view.drag_value.take() {
                    self.send(Command::ModeValue(view::LIMITS[i].0, v));
                }
                return After::Nothing;
            }
            Id::FanPoint(_) => {
                if let Some(c) = self.view.drag_curve.take() {
                    self.status.lock().unwrap().curves[self.view.fan] = c;
                    self.send(Command::Curve(self.view.fan, c));
                }
                return After::Nothing;
            }
            _ => {}
        }
        if self.view.hit(x, y) != Some(id) {
            return After::Nothing;
        }
        if util::dry() {
            log(format!("click {id:?}"));
        }
        let s = self.status.lock().unwrap().clone();
        let toggle = |drop| if self.view.open == Some(drop) { None } else { Some(drop) };
        match id {
            Id::Minimize => return After::Minimize,
            Id::Close => return After::Hide,
            Id::Quit => return After::Quit,
            Id::Tab(p) => self.view.page = p,
            Id::Perf(m) => self.send(Command::Performance(m)),
            Id::Gpu(g) => self.send(Command::Gpu(g)),
            Id::ScreenAuto => self.send(Command::ScreenAuto),
            Id::Screen60 => self.send(Command::ScreenHz(60)),
            Id::ScreenMax => self.send(Command::ScreenMax),
            Id::Overdrive => self.send(Command::Overdrive),
            Id::Resolution => self.view.open = toggle(view::Drop::Resolution),
            Id::Refresh => self.view.open = toggle(view::Drop::Refresh),
            Id::Aura => self.view.open = toggle(view::Drop::Aura),
            Id::Colour => self.view.open = toggle(view::Drop::Colour),
            Id::Apply => {
                if let (Some((width, height)), Some(hz)) = (self.view.resolution(&s), self.view.hz(&s)) {
                    self.send(Command::ScreenMode(display::Mode { width, height, hz }));
                    self.view.pick_resolution = None;
                    self.view.pick_hz = None;
                }
            }
            Id::Brightness(b) => self.send(Command::Brightness(b)),
            Id::Startup => self.send(Command::Startup(!s.startup)),
            Id::FanTab(f) => self.view.fan = f,
            Id::FanCustom => self.send(Command::ModeValue("auto_apply", !s.fans_custom as i64)),
            Id::PowerCustom => self.send(Command::ModeValue("auto_apply_power", !s.power_custom as i64)),
            Id::Reset => self.send(Command::ResetMode),
            Id::Item(i) => {
                if let Some(c) = self.view.choose(&s, i) {
                    self.send(c);
                }
            }
            Id::Charge | Id::Limit(_) | Id::FanPoint(_) => {}
        }
        After::Nothing
    }
}

unsafe fn repaint(hwnd: HWND) {
    InvalidateRect(hwnd, std::ptr::null(), 0);
}

unsafe fn paint(hwnd: HWND) {
    let mut ps: PAINTSTRUCT = std::mem::zeroed();
    let dc = BeginPaint(hwnd, &mut ps);
    let mut client: RECT = std::mem::zeroed();
    GetClientRect(hwnd, &mut client);
    let buffer = CreateCompatibleDC(dc);
    let bmp = CreateCompatibleBitmap(dc, client.right, client.bottom);
    let old = SelectObject(buffer, bmp);
    with(|a| {
        let status = a.status.lock().unwrap().clone();
        let canvas = ui::Canvas::new(buffer, a.scale);
        a.view.paint(&canvas, &status);
    });
    BitBlt(dc, 0, 0, client.right, client.bottom, buffer, 0, 0, SRCCOPY);
    SelectObject(buffer, old);
    DeleteObject(bmp);
    DeleteDC(buffer);
    EndPaint(hwnd, &ps);
}

/// Mouse position in logical units.
fn mouse(lp: LPARAM, scale: f32) -> (i32, i32) {
    let x = (lp & 0xFFFF) as i16 as f32;
    let y = ((lp >> 16) & 0xFFFF) as i16 as f32;
    ((x / scale).floor() as i32, (y / scale).floor() as i32)
}

fn taskbar_created() -> u32 {
    static ID: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *ID.get_or_init(|| unsafe { RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()) })
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => paint(hwnd),
        WM_ERASEBKGND => return 1,
        WM_NCHITTEST => {
            // Drag by the caption, but not by its buttons.
            let mut p = POINT { x: (lp & 0xFFFF) as i16 as i32, y: ((lp >> 16) & 0xFFFF) as i16 as i32 };
            ScreenToClient(hwnd, &mut p);
            let scale = with(|a| a.scale).unwrap_or(1.0);
            let (x, y) = ((p.x as f32 / scale) as i32, (p.y as f32 / scale) as i32);
            if y < view::CAPTION && x < view::WIDTH - 44 {
                return HTCAPTION as LRESULT;
            }
            return HTCLIENT as LRESULT;
        }
        WM_MOUSEMOVE => {
            let mut track = TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
            TrackMouseEvent(&mut track);
            let changed = with(|a| {
                let (x, y) = mouse(lp, a.scale);
                if a.view.down.is_some() {
                    a.drag(x, y);
                }
                let hover = a.view.hit(x, y);
                let changed = hover != a.view.hover || a.view.down.is_some();
                a.view.hover = hover;
                changed
            });
            if changed == Some(true) {
                repaint(hwnd);
            }
        }
        MOUSE_LEAVE => {
            with(|a| a.view.hover = None);
            repaint(hwnd);
        }
        WM_LBUTTONDOWN => {
            SetCapture(hwnd);
            with(|a| {
                let (x, y) = mouse(lp, a.scale);
                let hit = a.view.hit(x, y);
                // A click outside an open list just closes it.
                if a.view.open.is_some() && !matches!(hit, Some(Id::Item(_) | Id::Resolution | Id::Refresh | Id::Aura | Id::Colour)) {
                    a.view.open = None;
                    return;
                }
                a.view.down = hit;
                a.drag(x, y);
            });
            repaint(hwnd);
        }
        WM_LBUTTONUP => {
            let after = with(|a| {
                let (x, y) = mouse(lp, a.scale);
                a.release(x, y)
            });
            ReleaseCapture();
            repaint(hwnd);
            match after {
                Some(After::Hide) => {
                    hide(hwnd, SW_HIDE);
                }
                Some(After::Minimize) => {
                    hide(hwnd, SW_MINIMIZE);
                }
                Some(After::Quit) => {
                    DestroyWindow(hwnd);
                }
                _ => {}
            }
        }
        WM_KEYDOWN if wp == VK_ESCAPE as usize => {
            let had_list = with(|a| a.view.open.take().is_some()).unwrap_or(false);
            if had_list {
                repaint(hwnd);
            } else {
                hide(hwnd, SW_HIDE);
            }
        }
        WM_CLOSE => {
            hide(hwnd, SW_HIDE);
        }
        WM_STATUS => {
            let update = with(|a| {
                let s = a.status.lock().unwrap();
                let icon = match (s.gpu, s.performance) {
                    (Some(Gpu::Eco), _) => 2,
                    (_, control::TURBO) => 4,
                    _ => 3,
                };
                let changed = icon != a.tray_icon;
                let mode = ["Balanced", "Turbo", "Silent"].get(s.performance as usize).copied().unwrap_or("");
                let tip = format!("G-Helper: {mode}");
                drop(s);
                a.tray_icon = icon;
                changed.then_some((icon, tip))
            });
            if let Some(Some((icon, tip))) = update {
                tray(hwnd, NIM_MODIFY, icon, &tip);
            }
            if IsWindowVisible(hwnd) != 0 {
                repaint(hwnd);
            }
        }
        WM_SHOW => {
            // wparam 1: the ROG key toggles
            if wp == 1 && IsWindowVisible(hwnd) != 0 && GetForegroundWindow() == hwnd {
                hide(hwnd, SW_HIDE);
            } else {
                show(hwnd);
                repaint(hwnd);
            }
        }
        WM_TRAY => match lp as u32 {
            WM_LBUTTONUP => {
                if IsWindowVisible(hwnd) != 0 && IsIconic(hwnd) == 0 {
                    hide(hwnd, SW_HIDE);
                } else {
                    show(hwnd);
                }
            }
            WM_RBUTTONUP => tray_menu(hwnd),
            _ => {}
        },
        WM_POWERBROADCAST => {
            // Each event re-arms the timer, so only the settled state is applied and none is lost.
            match wp as u32 {
                PBT_APMPOWERSTATUSCHANGE => {
                    SetTimer(hwnd, TIMER_POWER, 2000, None);
                }
                PBT_APMRESUMEAUTOMATIC => {
                    SetTimer(hwnd, TIMER_WAKE, 4000, None);
                }
                _ => {}
            }
            return 1;
        }
        WM_TIMER => {
            KillTimer(hwnd, wp);
            let command = if wp == TIMER_WAKE { Command::ApplyAll } else { Command::PowerCheck };
            with(|a| a.send(command));
        }
        WM_DPICHANGED => {
            with(|a| a.scale = (wp & 0xFFFF) as f32 / 96.0);
            let r = &*(lp as *const RECT);
            SetWindowPos(hwnd, std::ptr::null_mut(), r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
        }
        WM_DISPLAYCHANGE => {
            with(|a| a.send(Command::Refresh));
        }
        WM_DESTROY => PostQuitMessage(0),
        _ if msg == taskbar_created() => {
            let icon = with(|a| a.tray_icon).filter(|i| *i != 0).unwrap_or(3);
            tray(hwnd, NIM_ADD, icon, "G-Helper");
        }
        _ => return DefWindowProcW(hwnd, msg, wp, lp),
    }
    0
}
