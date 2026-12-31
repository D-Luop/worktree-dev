//! The tray's flyout: a Windows 11-style panel opened from the notification-area icon. Daemon state
//! and controls, per-account usage, and the sessions grouped by repo. "New session" swaps the list
//! for an inline form (flyout_new.rs holds its rules); Create runs in the background.
//!
//! Drawn into a 32-bit DIB: shapes (buttons, bars, status dots) are antialiased per pixel here, then
//! GDI draws ClearType text on top. Lives on the tray's UI thread.

use std::cell::RefCell;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows_sys::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, SetFocus, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_CONTROL, VK_DOWN, VK_ESCAPE, VK_F4, VK_LEFT, VK_RETURN, VK_RIGHT, VK_SHIFT, VK_SPACE, VK_TAB, VK_UP,
};
use windows_sys::Win32::UI::Shell::{Shell_NotifyIconGetRect, NOTIFYICONIDENTIFIER};
use windows_sys::Win32::UI::WindowsAndMessaging::*;
use wtd_core::model::{Metrics, ProcUsage, Worktree, WorktreeKind};
use wtd_core::status::Status;

use crate::flyout_update::{self as upd, Do, Line};
use crate::flyout_new::{self as new, Choice, Field, Form, IssueOpt, Kind, PlatformOpt, RepoOpt};
use crate::frontend::{self, Frontend};
use crate::daemon::usage::{self, Login};
use crate::{paths, tray, sys};

mod confirm;
pub use confirm::{confirm, Action};

const CLASS: &str = "wtd-flyout";
const WIDTH: f32 = 300.0;
const PAD: f32 = 12.0;
const ROW_H: f32 = 24.0;
const GROUP_H: f32 = 20.0;
const BTN_H: f32 = 24.0;
const FOOT_BTN_H: f32 = 28.0;
const BAR_H: f32 = 4.0;
const MAX_ACCOUNTS: usize = 4;
// winuser.h; windows-sys files these under UI::Controls
const WM_MOUSELEAVE: u32 = 0x02A3;
const EM_SETSEL: u32 = 0x00B1;
// the New Session form
const LABEL_H: f32 = 18.0;
const FIELD_H: f32 = 28.0;
const NOTE_H: f32 = 15.0;
const FIELD_GAP: f32 = 6.0;
/// a worker thread's result (lparam: Box<Bg>)
const WM_BG: u32 = WM_APP + 20;
/// Tab / Enter / Esc pressed in a text field (wparam: key, lparam: shift held)
const WM_FORM_KEY: u32 = WM_APP + 21;
const SPIN_TIMER: usize = 1;

const MI_OPEN: usize = 1; // + index into Frontend::ALL
const MI_STOP: usize = 10;
const MI_DEFAULT: usize = 20; // + index into Frontend::ALL
const MI_LOGON: usize = 30;
const MI_QUIT: usize = 31;
const MI_UPD_APPLY: usize = 40;
const MI_UPD_CHECK: usize = 41;
const MI_UPD_AUTO: usize = 42;
const MI_UPD_CHANNEL: usize = 43; // + index into CHANNELS
const MI_UPD_LIVE: usize = 46; // + index into LIVE
const CHANNELS: [(&str, &str); 2] = [("stable", "Stable"), ("beta", "Beta")];
const LIVE: [(&str, &str); 3] = [("never", "Wait until they end"), ("ask", "Ask me"), ("auto", "Restart anyway")];

#[derive(Clone, Copy)]
struct Rgb(u8, u8, u8);
impl Rgb {
    fn cref(self) -> COLORREF {
        self.0 as u32 | (self.1 as u32) << 8 | (self.2 as u32) << 16
    }
}

struct Theme {
    bg: Rgb,
    text: Rgb,
    muted: Rgb,
    divider: Rgb,
    hover: Rgb,
    button: Rgb,
    button_hover: Rgb,
    track: Rgb,
    accent: Rgb,
    on_accent: Rgb,
    field: Rgb,
    border: Rgb,
    danger: Rgb,
    warn: Rgb,
}

fn theme(dark: bool) -> Theme {
    if dark {
        Theme {
            bg: Rgb(0x24, 0x24, 0x24),
            text: Rgb(0xf3, 0xf3, 0xf3),
            muted: Rgb(0x9d, 0x9d, 0x9d),
            divider: Rgb(0x38, 0x38, 0x38),
            hover: Rgb(0x32, 0x32, 0x32),
            button: Rgb(0x30, 0x30, 0x30),
            button_hover: Rgb(0x3a, 0x3a, 0x3a),
            track: Rgb(0x3a, 0x3a, 0x3a),
            accent: Rgb(0x4a, 0xa3, 0xff),
            on_accent: Rgb(0x0b, 0x1a, 0x2b),
            field: Rgb(0x2c, 0x2c, 0x2c),
            border: Rgb(0x45, 0x45, 0x45),
            danger: Rgb(0xff, 0x99, 0xa4),
            warn: Rgb(0xfc, 0xe1, 0x00),
        }
    } else {
        Theme {
            bg: Rgb(0xf9, 0xf9, 0xf9),
            text: Rgb(0x1b, 0x1b, 0x1b),
            muted: Rgb(0x61, 0x61, 0x61),
            divider: Rgb(0xe3, 0xe3, 0xe3),
            hover: Rgb(0xee, 0xee, 0xee),
            button: Rgb(0xff, 0xff, 0xff),
            button_hover: Rgb(0xf0, 0xf0, 0xf0),
            track: Rgb(0xe0, 0xe0, 0xe0),
            accent: Rgb(0x00, 0x67, 0xc0),
            on_accent: Rgb(0xff, 0xff, 0xff),
            field: Rgb(0xff, 0xff, 0xff),
            border: Rgb(0xd0, 0xd0, 0xd0),
            danger: Rgb(0xc4, 0x2b, 0x1c),
            warn: Rgb(0x9d, 0x5d, 0x00),
        }
    }
}

fn status_color(s: Status) -> Rgb {
    match s {
        Status::Input => Rgb(0xff, 0xb9, 0x00),
        Status::Working => Rgb(0x4a, 0xa3, 0xff),
        Status::Limited => Rgb(0xff, 0x8c, 0x00),
        Status::Reviewing => Rgb(0xb3, 0x88, 0xff),
        Status::Pr => Rgb(0x60, 0xcd, 0xff),
        Status::Ir => Rgb(0xe8, 0xc5, 0x47),
        Status::Done => Rgb(0x6c, 0xcb, 0x5f),
        Status::Merged => Rgb(0xa3, 0x71, 0xf7),
        Status::None | Status::Stopped | Status::Hold => Rgb(0x8a, 0x8a, 0x8a),
    }
}

fn status_word(w: &Worktree) -> String {
    match w.status {
        Status::Limited => return format!("⚠ {}", crate::limit::label_now(w.limit_resets_at, w.resume_at)),
        Status::Input => "needs you",
        Status::Working => "working",
        Status::Reviewing => "reviewing",
        Status::Pr => "PR ready",
        Status::Ir => "in review",
        Status::Done => "done",
        Status::Merged => "merged",
        Status::Hold => "on hold",
        Status::None | Status::Stopped => if w.live { "idle" } else { "stopped" },
    }
    .into()
}

#[derive(Clone, PartialEq)]
enum Act {
    Restart,
    Daemon,
    VsCode,
    Update(Do),
    Row(String),
    New,
    Gear,
    // the New Session form
    Back,
    Wizard,
    Focus(Field),
    Select(Field),
    Kind(Kind),
    Prefix(usize),
    Create,
}

/// x0, y0, x1, y1 in DIP; rounded only once scaled to device pixels.
#[derive(Clone, Copy)]
struct Rf(f32, f32, f32, f32);

struct Hit {
    r: Rf,
    act: Act,
    /// inside the scrolling list (only clickable where the list is visible)
    in_list: bool,
}

enum Op {
    Round { x0: f32, y0: f32, x1: f32, y1: f32, r: f32, c: Rgb, clip: bool },
    Ring { cx: f32, cy: f32, r: f32, t: f32, c: Rgb, clip: bool },
    /// part of a ring: `sweep` radians clockwise from `start`
    Arc { cx: f32, cy: f32, r: f32, t: f32, c: Rgb, start: f32, sweep: f32 },
    Text { r: Rf, s: String, font: Font, c: Rgb, flags: u32, clip: bool },
}

#[derive(Clone, Copy, PartialEq)]
enum Font {
    Title,
    Body,
    Small,
    SmallBold,
    Icon,
}

struct Fly {
    hwnd: HWND,
    scale: f32,
    dark: bool,
    fonts: Vec<(Font, HFONT)>,
    icon_face: &'static str,
    hits: Vec<Hit>,
    hover: Option<Act>,
    scroll: f32,
    max_scroll: f32,
    list: (f32, f32), // visible list band (y0, y1), DIP
    height: f32,
    /// when it last closed by losing focus: a click on the tray icon closes it first, so don't reopen
    closed_at: Instant,
    tracking: bool,
    /// the New Session form, while it replaces the list
    nv: Option<NewView>,
    /// the text fields' background (WM_CTLCOLOREDIT)
    field_brush: HBRUSH,
    /// the repo the last Create used, preselected next time
    last_repo: Option<String>,
}

struct NewView {
    form: Form,
    focus: Field,
    name_edit: HWND,
    prompt_edit: HWND,
    /// each field's box, from the last layout
    boxes: Vec<(Field, Rf)>,
    spin: f32,
}

/// Results from the form's worker threads.
enum Bg {
    Repos(Vec<RepoOpt>),
    Platforms(Vec<PlatformOpt>),
    Branches(String, Result<Vec<String>, String>),
    Issues(String, Result<Vec<IssueOpt>, String>),
    Created(String, Result<(), String>, Option<Frontend>),
}

thread_local! {
    static FLY: RefCell<Option<Fly>> = const { RefCell::new(None) };
}

pub fn toggle() {
    let (exists, visible, recently) = FLY.with(|f| match f.borrow().as_ref() {
        Some(f) => (true, unsafe { IsWindowVisible(f.hwnd) } != 0, f.closed_at.elapsed() < Duration::from_millis(300)),
        None => (false, false, false),
    });
    if visible {
        hide();
        return;
    }
    if recently {
        return;
    }
    if !exists && !create() {
        return;
    }
    show();
}

/// The fleet or daemon state changed: redraw (and resize) if open.
pub fn refresh() {
    let hwnd = FLY.with(|f| {
        let mut b = f.borrow_mut();
        let f = b.as_mut()?;
        if let Some(nv) = f.nv.as_mut() {
            nv.form.existing = tray::FLEET.lock().unwrap().iter().map(|w| w.id.clone()).collect();
        }
        Some(f.hwnd)
    });
    if let Some(h) = hwnd {
        if unsafe { IsWindowVisible(h) } != 0 {
            place();
            unsafe { InvalidateRect(h, std::ptr::null(), 0) };
            sync_edits();
        }
    }
}

// Win32 calls that move, show or hide the window can deliver messages to wndproc synchronously, so
// none of them run while FLY is borrowed.

/// Closing drops an unsubmitted New Session form, as Windows' own flyouts do; one that's creating
/// stays, to show its outcome.
fn hide() {
    let hwnd = FLY.with(|f| {
        let mut b = f.try_borrow_mut().ok()?;
        let f = b.as_mut()?;
        f.closed_at = Instant::now();
        f.hover = None;
        Some((f.hwnd, f.nv.as_ref().is_some_and(|nv| !nv.form.busy)))
    });
    if let Some((h, drop_form)) = hwnd {
        tray::watch_metrics(false);
        unsafe { ShowWindow(h, SW_HIDE) };
        if drop_form {
            leave_form(h);
        }
    }
}

fn create() -> bool {
    unsafe {
        let hinst = GetModuleHandleW(std::ptr::null());
        let class = sys::wide(CLASS);
        let wc = WNDCLASSW {
            style: CS_DROPSHADOW,
            lpfnWndProc: Some(wndproc),
            hInstance: hinst,
            hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
            lpszClassName: class.as_ptr(),
            ..std::mem::zeroed()
        };
        RegisterClassW(&wc);
        let hwnd = CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_TOPMOST, class.as_ptr(), sys::wide("WorkTreeDev").as_ptr(), WS_POPUP | WS_CLIPCHILDREN,
            0, 0, 10, 10, std::ptr::null_mut(), std::ptr::null_mut(), hinst, std::ptr::null());
        if hwnd.is_null() {
            return false;
        }
        let round = DWMWCP_ROUND;
        DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE as u32, &round as *const _ as *const _, 4);
        FLY.with(|f| {
            *f.borrow_mut() = Some(Fly {
                hwnd,
                scale: 1.0,
                dark: true,
                fonts: vec![],
                icon_face: "Segoe Fluent Icons",
                hits: vec![],
                hover: None,
                scroll: 0.0,
                max_scroll: 0.0,
                list: (0.0, 0.0),
                height: 0.0,
                closed_at: Instant::now() - Duration::from_secs(1),
                tracking: false,
                nv: None,
                field_brush: std::ptr::null_mut(),
                last_repo: None,
            })
        });
        true
    }
}

fn show() {
    let hwnd = FLY.with(|f| f.borrow().as_ref().map(|f| f.hwnd)).unwrap();
    unsafe {
        // move onto the icon's monitor first, so the DPI we read is that monitor's
        let (anchor, _) = anchor_rect();
        SetWindowPos(hwnd, HWND_TOPMOST, anchor.left, anchor.top, 10, 10, SWP_NOACTIVATE);
        let dark = !light_theme();
        let mode: i32 = dark as i32;
        DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE as u32, &mode as *const _ as *const _, 4);
        FLY.with(|f| {
            let mut b = f.borrow_mut();
            let f = b.as_mut().unwrap();
            let scale = GetDpiForWindow(hwnd).max(96) as f32 / 96.0;
            if scale != f.scale || f.fonts.is_empty() || dark != f.dark {
                for (_, h) in f.fonts.drain(..) {
                    DeleteObject(h);
                }
                f.scale = scale;
                f.dark = dark;
                f.icon_face = pick_face("Segoe Fluent Icons", "Segoe MDL2 Assets");
                f.fonts = make_fonts(scale, pick_face("Segoe UI Variable Text", "Segoe UI"), f.icon_face);
                if !f.field_brush.is_null() {
                    DeleteObject(f.field_brush);
                }
                f.field_brush = CreateSolidBrush(theme(dark).field.cref());
            }
            f.scroll = 0.0;
        });
        tray::watch_metrics(true);
        upd::opened(tray::redraw());
        place();
        ShowWindow(hwnd, SW_SHOW);
        SetForegroundWindow(hwnd);
        InvalidateRect(hwnd, std::ptr::null(), 0);
        sync_edits();
    }
}

/// The tray icon's screen rect and the work area of its monitor.
fn anchor_rect() -> (RECT, RECT) {
    unsafe {
        let mut r: RECT = std::mem::zeroed();
        let id = NOTIFYICONIDENTIFIER { cbSize: std::mem::size_of::<NOTIFYICONIDENTIFIER>() as u32, hWnd: tray::hwnd(), uID: 1, ..std::mem::zeroed() };
        if Shell_NotifyIconGetRect(&id, &mut r) != 0 {
            let mut pt = POINT { x: 0, y: 0 };
            GetCursorPos(&mut pt);
            r = RECT { left: pt.x, top: pt.y, right: pt.x, bottom: pt.y };
        }
        let mon = MonitorFromPoint(POINT { x: (r.left + r.right) / 2, y: (r.top + r.bottom) / 2 }, MONITOR_DEFAULTTONEAREST);
        let mut mi: MONITORINFO = std::mem::zeroed();
        mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        GetMonitorInfoW(mon, &mut mi);
        (r, mi.rcWork)
    }
}

/// Size the window to its content (capped to the screen) and put it next to the tray icon.
fn place() {
    let (icon, work) = anchor_rect();
    let pos = FLY.with(|f| {
        let mut b = f.borrow_mut();
        let f = b.as_mut()?;
        let s = f.scale;
        let content = layout(f, &theme(f.dark)).2;
        let max_h = (work.bottom - work.top) as f32 * 0.85 / s;
        f.height = content.min(max_h);
        let (w, h) = ((WIDTH * s).round() as i32, (f.height * s).round() as i32);
        let gap = (12.0 * s) as i32;
        let cx = (icon.left + icon.right) / 2;
        let x = (cx - w / 2).clamp(work.left + gap, work.right - gap - w);
        let y = if icon.top >= work.bottom {
            work.bottom - gap - h // taskbar at the bottom
        } else if icon.bottom <= work.top {
            work.top + gap
        } else {
            ((icon.top + icon.bottom) / 2 - h / 2).clamp(work.top + gap, work.bottom - gap - h)
        };
        Some((f.hwnd, x, y, w, h))
    });
    if let Some((hwnd, x, y, w, h)) = pos {
        // also runs while a menu or dialog of ours is open: keep the order, or we'd cover it
        unsafe { SetWindowPos(hwnd, std::ptr::null_mut(), x, y, w, h, SWP_NOACTIVATE | SWP_NOZORDER) };
    }
}

fn light_theme() -> bool {
    let mut v: u32 = 0;
    let mut size = 4u32;
    let key = sys::wide(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize");
    let ok = unsafe {
        RegGetValueW(HKEY_CURRENT_USER, key.as_ptr(), sys::wide("SystemUsesLightTheme").as_ptr(), RRF_RT_REG_DWORD, std::ptr::null_mut(),
            &mut v as *mut u32 as *mut _, &mut size)
    } == 0;
    ok && v == 1
}

/// Windows 11 ships Segoe UI Variable and Segoe Fluent Icons; Windows 10 has Segoe UI and the same
/// glyphs in Segoe MDL2 Assets.
fn pick_face(want: &'static str, fallback: &'static str) -> &'static str {
    unsafe {
        let dc = GetDC(std::ptr::null_mut());
        let f = CreateFontW(16, 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 0, 0, sys::wide(want).as_ptr());
        let old = SelectObject(dc, f);
        let mut buf = [0u16; 64];
        let n = GetTextFaceW(dc, buf.len() as i32, buf.as_mut_ptr());
        SelectObject(dc, old);
        DeleteObject(f);
        ReleaseDC(std::ptr::null_mut(), dc);
        let face = String::from_utf16_lossy(&buf[..(n.max(1) - 1) as usize]);
        if face.eq_ignore_ascii_case(want) { want } else { fallback }
    }
}

fn make_fonts(s: f32, text_face: &str, icon_face: &str) -> Vec<(Font, HFONT)> {
    let mk = |px: f32, weight: i32, face: &str| unsafe {
        CreateFontW(-(px * s).round() as i32, 0, 0, 0, weight, 0, 0, 0, 1, 0, 0, CLEARTYPE_QUALITY as u32, 0, sys::wide(face).as_ptr())
    };
    vec![
        (Font::Title, mk(14.0, 600, text_face)),
        (Font::Body, mk(12.0, 400, text_face)),
        (Font::Small, mk(11.0, 400, text_face)),
        (Font::SmallBold, mk(10.0, 600, text_face)),
        (Font::Icon, mk(12.0, 400, icon_face)),
    ]
}

// --- layout -----------------------------------------------------------------------------------------

struct Data {
    view: tray::View,
    rows: Vec<(String, Vec<Worktree>)>,
    logins: Vec<Login>,
}

fn data() -> Data {
    let rank = |s: Status| match s {
        Status::Input | Status::Limited => 0,
        Status::Working => 1,
        Status::Reviewing => 2,
        Status::Pr | Status::Ir => 3,
        Status::None | Status::Stopped => 4,
        Status::Done | Status::Merged => 5,
        Status::Hold => 6,
    };
    let mut groups: std::collections::BTreeMap<String, Vec<Worktree>> = Default::default();
    let fleet = tray::FLEET.lock().unwrap();
    let group_of = |w: &Worktree| match w.kind {
        WorktreeKind::Delegate => w.name.clone(),
        WorktreeKind::Plan => "planning".into(),
        _ => w.slug.clone(),
    };
    for w in fleet.iter().filter(|w| w.kind != WorktreeKind::Dev) {
        // a delegator's workers sit in its group, whatever their own
        let parent = w.parent.as_ref().and_then(|p| fleet.iter().find(|x| &x.id == p));
        groups.entry(group_of(parent.unwrap_or(w))).or_default().push(w.clone());
    }
    drop(fleet);
    for v in groups.values_mut() {
        v.sort_by(|a, b| {
            (a.kind != WorktreeKind::Delegate, rank(a.status), !a.live, &a.name).cmp(&(b.kind != WorktreeKind::Delegate, rank(b.status), !b.live, &b.name))
        });
    }
    let logins = usage::logins(&tray::ACCOUNTS.lock().unwrap(), "Windows", &tray::PEERS.lock().unwrap());
    let logins = logins.into_iter().filter(|l| l.account.five_hour.is_some() || l.account.seven_day.is_some()).take(MAX_ACCOUNTS).collect();
    Data { view: tray::view(), rows: groups.into_iter().map(|(g, v)| (g, wtd_core::model::nest_under_parents(v))).collect(), logins }
}

fn text_width(f: &Fly, font: Font, s: &str) -> f32 {
    unsafe {
        let dc = GetDC(f.hwnd);
        let old = SelectObject(dc, font_of(f, font));
        let w = sys::wide(s);
        let mut sz = SIZE { cx: 0, cy: 0 };
        GetTextExtentPoint32W(dc, w.as_ptr(), (w.len() - 1) as i32, &mut sz);
        SelectObject(dc, old);
        ReleaseDC(f.hwnd, dc);
        sz.cx as f32 / f.scale
    }
}

fn font_of(f: &Fly, font: Font) -> HFONT {
    font_in(&f.fonts, font)
}

fn font_in(fonts: &[(Font, HFONT)], font: Font) -> HFONT {
    fonts.iter().find(|(k, _)| *k == font).map(|(_, h)| *h).unwrap_or(std::ptr::null_mut())
}

fn rect(x0: f32, y0: f32, x1: f32, y1: f32) -> Rf {
    Rf(x0, y0, x1, y1)
}

/// Everything to draw, in DIP; the hit areas; and the full content height (unscrolled).
fn layout(f: &mut Fly, t: &Theme) -> (Vec<Op>, Vec<Hit>, f32) {
    if f.nv.is_some() {
        return layout_form(f, t);
    }
    layout_list(f, t)
}

fn layout_list(f: &mut Fly, t: &Theme) -> (Vec<Op>, Vec<Hit>, f32) {
    let d = data();
    let mut ops = vec![];
    let mut hits = vec![];
    let hov = |a: &Act| f.hover.as_ref() == Some(a);
    let right = WIDTH - PAD;
    let txt = |ops: &mut Vec<Op>, x0: f32, y0: f32, x1: f32, y1: f32, s: &str, font: Font, c: Rgb, flags: u32| {
        ops.push(Op::Text { r: rect(x0, y0, x1, y1), s: s.into(), font, c, flags: flags | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX, clip: false });
    };

    // header
    let mut y = 8.0;
    txt(&mut ops, PAD, y, right, y + 20.0, "WorkTreeDev", Font::Title, t.text, DT_LEFT);
    let tw = text_width(f, Font::Title, "WorkTreeDev");
    txt(&mut ops, PAD + tw + 6.0, y, right, y + 20.0, crate::program::VERSION, Font::Small, t.muted, DT_LEFT);
    let (state, sc) = if d.view.running { ("Running", Rgb(0x6c, 0xcb, 0x5f)) } else { ("Stopped", Rgb(0x8a, 0x8a, 0x8a)) };
    let sw = text_width(f, Font::Small, state);
    txt(&mut ops, right - sw, y, right, y + 20.0, state, Font::Small, t.muted, DT_RIGHT);
    ops.push(Op::Round { x0: right - sw - 11.0, y0: y + 7.0, x1: right - sw - 5.0, y1: y + 13.0, r: 3.0, c: sc, clip: false });
    y += 20.0;
    let summary = if !d.view.running {
        "The daemon is stopped".to_string()
    } else {
        let mut s = format!("{} live session{}", d.view.sessions, if d.view.sessions == 1 { "" } else { "s" });
        if d.view.need_you > 0 {
            s.push_str(&format!(" · {} need{} you", d.view.need_you, if d.view.need_you == 1 { "s" } else { "" }));
        }
        s
    };
    txt(&mut ops, PAD, y, right, y + 16.0, &summary, Font::Small, t.muted, DT_LEFT);
    let update = upd::line(&upd::status(tray::UPDATE.lock().unwrap().clone()), &upd::now(), crate::daemon::now());
    // a small text link ending at `x1`; returns where it starts
    let link = |ops: &mut Vec<Op>, hits: &mut Vec<Hit>, x1: f32, y: f32, h: f32, s: &str, act: Option<Do>| {
        let x0 = x1 - text_width(f, Font::Small, s);
        let act = act.map(Act::Update);
        let c = if act.is_none() { t.muted } else if act.as_ref().is_some_and(&hov) { t.text } else { t.accent };
        txt(ops, x0, y, x1 + 2.0, y + h, s, Font::Small, c, DT_LEFT);
        if let Some(act) = act {
            hits.push(Hit { r: rect(x0 - 4.0, y, x1 + 4.0, y + h), act, in_list: false });
        }
        x0
    };
    if let Some(Line::Quiet(s, act)) = &update {
        link(&mut ops, &mut hits, right, y, 16.0, s, *act);
    }
    y += 16.0 + 8.0;

    // daemon buttons: icon glyph + label
    let mut x = PAD;
    let mut buttons: Vec<(Act, &str, &str)> = vec![];
    if d.view.running {
        buttons.push((Act::Restart, "\u{E72C}", "Restart"));
        buttons.push((Act::Daemon, "\u{E71A}", "Stop"));
    } else {
        buttons.push((Act::Daemon, "\u{E768}", "Start daemon"));
    }
    buttons.push((Act::VsCode, "\u{E8A7}", "Open VS Code"));
    for (act, icon, label) in buttons {
        let w = 8.0 + 12.0 + 6.0 + text_width(f, Font::Body, label) + 10.0;
        ops.push(Op::Round { x0: x, y0: y, x1: x + w, y1: y + BTN_H, r: 4.0, c: if hov(&act) { t.button_hover } else { t.button }, clip: false });
        txt(&mut ops, x + 8.0, y, x + 20.0, y + BTN_H, icon, Font::Icon, t.text, DT_CENTER);
        txt(&mut ops, x + 26.0, y, x + w, y + BTN_H, label, Font::Body, t.text, DT_LEFT);
        hits.push(Hit { r: rect(x, y, x + w, y + BTN_H), act, in_list: false });
        x += w + 4.0;
    }
    y += BTN_H + 8.0;

    // an update: what's new, and the button for it
    if let Some(Line::Row { text, bad, button, notes }) = &update {
        let mut x1 = right;
        if let Some(label) = button {
            let act = Act::Update(Do::Update);
            let w = text_width(f, Font::Body, label) + 20.0;
            let mut c = t.accent;
            if hov(&act) {
                c = Rgb(c.0.saturating_add(18), c.1.saturating_add(18), c.2.saturating_add(18));
            }
            ops.push(Op::Round { x0: x1 - w, y0: y, x1, y1: y + BTN_H, r: 4.0, c, clip: false });
            txt(&mut ops, x1 - w, y, x1, y + BTN_H, label, Font::Body, t.on_accent, DT_CENTER);
            hits.push(Hit { r: rect(x1 - w, y, x1, y + BTN_H), act, in_list: false });
            x1 -= w + 10.0;
        }
        if *notes {
            x1 = link(&mut ops, &mut hits, x1, y, BTN_H, "What's new", Some(Do::Notes)) - 8.0;
        }
        txt(&mut ops, PAD, y, x1, y + BTN_H, text, Font::Body, if *bad { t.danger } else { t.text }, DT_LEFT | DT_END_ELLIPSIS);
        y += BTN_H + 8.0;
    }

    let divider = |ops: &mut Vec<Op>, y: f32| ops.push(Op::Round { x0: 0.0, y0: y, x1: WIDTH, y1: y + 1.0, r: 0.0, c: t.divider, clip: false });

    // usage
    if !d.logins.is_empty() {
        divider(&mut ops, y);
        y += 1.0 + 4.0;
        for Login { account: a, places } in &d.logins {
            let who = if a.email.is_empty() { a.name.strip_prefix("codex:").unwrap_or(&a.name) } else { &a.email };
            let label = if a.provider == "codex" { format!("Codex · {who}") } else { who.to_string() };
            let known = [&a.five_hour, &a.seven_day].into_iter().flatten().any(|l| l.used.is_some());
            let note = if known { age(crate::daemon::now() - a.ts) } else { Some("no current usage".into()) };
            let mut x1 = right;
            for (x0, y0, bx1, y1, r, c) in places.iter().rev().filter_map(|p| place_icon(p)).flat_map(|icon| {
                x1 -= PLACE_ICON;
                let (x, y) = (x1, y + 2.0);
                x1 -= 5.0;
                icon.iter().map(move |b| (x + b.0, y + b.1, x + b.2, y + b.3, b.4, b.5))
            }) {
                ops.push(Op::Round { x0, y0, x1: bx1, y1, r, c, clip: false });
            }
            // other computers go by name
            let names = places.iter().filter(|p| place_icon(p).is_none()).cloned();
            let note = names.chain(note).collect::<Vec<_>>().join(" · ");
            let nw = if note.is_empty() { 0.0 } else { text_width(f, Font::Small, &note) + 8.0 };
            txt(&mut ops, PAD, y, x1 - nw, y + 16.0, &label, Font::Body, t.text, DT_LEFT | DT_END_ELLIPSIS);
            txt(&mut ops, x1 - nw, y, x1, y + 16.0, &note, Font::Small, t.muted, DT_RIGHT);
            y += 16.0;
            if !known {
                y += 6.0;
                continue;
            }
            let half = (WIDTH - 2.0 * PAD - 12.0) / 2.0;
            for (i, (tag, lim)) in [("5h", &a.five_hour), ("7d", &a.seven_day)].into_iter().enumerate() {
                let x0 = PAD + i as f32 * (half + 12.0);
                let used = lim.as_ref().and_then(|l| l.used);
                let pct = used.map(|u| format!("{:.0}%", u)).unwrap_or_else(|| "--".into());
                txt(&mut ops, x0, y, x0 + 16.0, y + 14.0, tag, Font::Small, t.muted, DT_LEFT);
                let (bx0, bx1) = (x0 + 18.0, x0 + half - 32.0);
                let (by0, by1) = (y + 7.0 - BAR_H / 2.0, y + 7.0 + BAR_H / 2.0);
                ops.push(Op::Round { x0: bx0, y0: by0, x1: bx1, y1: by1, r: BAR_H / 2.0, c: t.track, clip: false });
                if let Some(u) = used {
                    let c = if u >= 90.0 { Rgb(0xe8, 0x4a, 0x4a) } else if u >= 70.0 { Rgb(0xff, 0xb9, 0x00) } else { t.accent };
                    let fill = bx0 + (bx1 - bx0) * (u.clamp(0.0, 100.0) as f32 / 100.0);
                    if fill > bx0 + 1.0 {
                        ops.push(Op::Round { x0: bx0, y0: by0, x1: fill.max(bx0 + BAR_H), y1: by1, r: BAR_H / 2.0, c, clip: false });
                    }
                }
                txt(&mut ops, bx1 + 4.0, y, x0 + half, y + 14.0, &pct, Font::Small, t.muted, DT_RIGHT);
            }
            y += 14.0 + 6.0;
        }
        y -= 2.0;
    }

    // resources: one line
    if let Some(line) = d.view.running.then(|| tray::METRICS.lock().unwrap().as_ref().map(resource_line)).flatten() {
        if d.logins.is_empty() {
            divider(&mut ops, y);
            y += 1.0 + 4.0;
        }
        let (left, right_txt, hot) = line;
        let rw = text_width(f, Font::Small, &right_txt);
        txt(&mut ops, PAD, y, right - rw - 8.0, y + 16.0, &left, Font::Small, if hot { Rgb(0xff, 0xb9, 0x00) } else { t.muted }, DT_LEFT | DT_END_ELLIPSIS);
        txt(&mut ops, right - rw, y, right, y + 16.0, &right_txt, Font::Small, t.muted, DT_RIGHT);
        y += 16.0 + 6.0;
    }

    // sessions
    divider(&mut ops, y);
    y += 1.0 + 2.0;
    let list_top = y;
    let footer_h = 1.0 + 8.0 + FOOT_BTN_H + 8.0;
    let mut ly = list_top - f.scroll;
    if d.rows.is_empty() {
        let msg = if d.view.running { "No worktrees yet" } else { "Start the daemon to see your sessions" };
        ops.push(Op::Text { r: rect(PAD, ly, right, ly + 36.0), s: msg.into(), font: Font::Body, c: t.muted, flags: DT_SINGLELINE | DT_VCENTER | DT_CENTER, clip: true });
        ly += 36.0;
    }
    for (group, rows) in &d.rows {
        ops.push(Op::Text { r: rect(PAD, ly, right, ly + GROUP_H - 2.0), s: group.to_uppercase(), font: Font::SmallBold, c: t.muted,
            flags: DT_SINGLELINE | DT_BOTTOM | DT_NOPREFIX, clip: true });
        ly += GROUP_H;
        for w in rows {
            let act = Act::Row(w.id.clone());
            if hov(&act) {
                ops.push(Op::Round { x0: 4.0, y0: ly, x1: WIDTH - 4.0, y1: ly + ROW_H, r: 4.0, c: t.hover, clip: true });
            }
            let x = PAD + if w.parent.is_some() { 12.0 } else { 0.0 };
            let (cx, cy) = (x + 3.0, ly + ROW_H / 2.0);
            let c = status_color(w.status);
            if w.live || !matches!(w.status, Status::None | Status::Stopped) {
                ops.push(Op::Round { x0: cx - 3.0, y0: cy - 3.0, x1: cx + 3.0, y1: cy + 3.0, r: 3.0, c, clip: true });
            } else {
                ops.push(Op::Ring { cx, cy, r: 2.6, t: 1.1, c, clip: true });
            }
            let word = status_word(w);
            let ww = text_width(f, Font::Small, &word);
            let name = if w.kind == WorktreeKind::Delegate { "delegator".to_string() } else { w.name.clone() };
            let nc = if w.live { t.text } else { t.muted };
            ops.push(Op::Text { r: rect(x + 12.0, ly, right - ww - 10.0, ly + ROW_H), s: name, font: Font::Body, c: nc,
                flags: DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX, clip: true });
            ops.push(Op::Text { r: rect(right - ww - 4.0, ly, right, ly + ROW_H), s: word, font: Font::Small,
                c: if matches!(w.status, Status::Input | Status::Limited) { c } else { t.muted }, flags: DT_SINGLELINE | DT_VCENTER | DT_RIGHT | DT_NOPREFIX, clip: true });
            hits.push(Hit { r: rect(4.0, ly, WIDTH - 4.0, ly + ROW_H), act, in_list: true });
            ly += ROW_H;
        }
        ly += 2.0;
    }
    let list_h = ly + f.scroll - list_top + 2.0;
    let content = list_top + list_h + footer_h;
    // the visible list band, given the window height place() settled on
    let height = if f.height > 0.0 { f.height } else { content };
    let list_bottom = height - footer_h;
    f.list = (list_top, list_bottom);
    f.max_scroll = (list_h - (list_bottom - list_top)).max(0.0);

    // footer, pinned to the bottom
    let mut y = list_bottom;
    divider(&mut ops, y);
    y += 1.0 + 8.0;
    let act = Act::New;
    let w = WIDTH - 2.0 * PAD - FOOT_BTN_H - 6.0;
    let mut accent = t.accent;
    if hov(&act) {
        accent = Rgb(accent.0.saturating_add(18), accent.1.saturating_add(18), accent.2.saturating_add(18));
    }
    let enabled = d.view.running;
    ops.push(Op::Round { x0: PAD, y0: y, x1: PAD + w, y1: y + FOOT_BTN_H, r: 4.0, c: if enabled { accent } else { t.button }, clip: false });
    let fg = if enabled { t.on_accent } else { t.muted };
    let label = "New session";
    let lw = 12.0 + 6.0 + text_width(f, Font::Body, label);
    let lx = PAD + (w - lw) / 2.0;
    txt(&mut ops, lx, y, lx + 12.0, y + FOOT_BTN_H, "\u{E710}", Font::Icon, fg, DT_CENTER);
    txt(&mut ops, lx + 18.0, y, PAD + w, y + FOOT_BTN_H, label, Font::Body, fg, DT_LEFT);
    if enabled {
        hits.push(Hit { r: rect(PAD, y, PAD + w, y + FOOT_BTN_H), act, in_list: false });
    }
    let act = Act::Gear;
    let gx = right - FOOT_BTN_H;
    ops.push(Op::Round { x0: gx, y0: y, x1: right, y1: y + FOOT_BTN_H, r: 4.0, c: if hov(&act) { t.button_hover } else { t.button }, clip: false });
    txt(&mut ops, gx, y, right, y + FOOT_BTN_H, "\u{E713}", Font::Icon, t.text, DT_CENTER);
    hits.push(Hit { r: rect(gx, y, right, y + FOOT_BTN_H), act, in_list: false });

    (ops, hits, content)
}

/// (fleet CPU · RAM · top consumer, system CPU, the fleet is busy). Linked WSL installs' sessions count too.
fn resource_line(m: &Metrics) -> (String, String, bool) {
    let theirs: f64 = m.peers.iter().map(|p| p.cpu_pct).sum();
    let cpu = m.per_session.iter().map(|s| s.cpu_pct).sum::<f64>() + theirs + 0.0; // an empty sum is -0
    let mem = m.mem_mb + m.peers.iter().map(|p| p.mem_mb).sum::<u64>();
    let gb = |mb: u64| if mb >= 1024 { format!("{:.1} GB", mb as f64 / 1024.0) } else { format!("{mb} MB") };
    let trim = |n: &str| n.strip_suffix(".exe").unwrap_or(n).to_string();
    let mut parts = vec![];
    if !m.per_session.is_empty() || m.peers.iter().any(|p| p.sessions > 0) {
        parts.push(if m.interval_ms > 0 { format!("Fleet {cpu:.0}% CPU · {}", gb(mem)) } else { format!("Fleet {}", gb(mem)) });
    }
    let top = m.per_session.first().into_iter().chain(m.peers.iter().filter_map(|p| p.busiest.as_ref()))
        .filter(|t| t.cpu_pct >= 1.0).max_by(|a, b| a.cpu_pct.total_cmp(&b.cpu_pct));
    // the WSL VM's CPU includes the sessions in there
    let rest = |o: &ProcUsage| if o.name.to_lowercase().starts_with("vmmem") { o.cpu_pct - theirs } else { o.cpu_pct };
    let other = m.others.iter().map(|o| (o, rest(o))).max_by(|a, b| a.1.total_cmp(&b.1)).filter(|(_, c)| *c >= cpu.max(5.0));
    if let Some((o, c)) = other {
        parts.push(format!("top {} {c:.0}%{}", trim(&o.name), if parts.is_empty() { "" } else { " (not fleet)" }));
    } else if let Some(t) = top {
        let name = t.worktree.rsplit('/').next().unwrap_or(&t.worktree);
        parts.push(match t.top.first() {
            Some(p) => format!("top {name} ({})", trim(&p.name)),
            None => format!("top {name}"),
        });
    }
    let sys = if m.interval_ms > 0 { format!("system {:.0}%", m.sys_cpu_pct) } else { String::new() };
    (parts.join(" · "), sys, cpu >= 50.0)
}

/// Where a login is signed in, as rounded boxes on a 12 x 12 grid: x0, y0, x1, y1, radius, colour.
/// The sidebar draws the same ones (`PLATS` in extension.js).
const WINDOWS_ICON: &[(f32, f32, f32, f32, f32, Rgb)] = &[
    (0.5, 0.5, 5.6, 5.6, 0.4, Rgb(0x2b, 0x9a, 0xf3)),
    (6.4, 0.5, 11.5, 5.6, 0.4, Rgb(0x2b, 0x9a, 0xf3)),
    (0.5, 6.4, 5.6, 11.5, 0.4, Rgb(0x2b, 0x9a, 0xf3)),
    (6.4, 6.4, 11.5, 11.5, 0.4, Rgb(0x2b, 0x9a, 0xf3)),
];
const WSL_ICON: &[(f32, f32, f32, f32, f32, Rgb)] = &[
    (3.3, 0.3, 8.7, 7.0, 2.7, Rgb(0x66, 0x71, 0x7f)),
    (2.0, 3.8, 10.0, 11.0, 3.4, Rgb(0x66, 0x71, 0x7f)),
    (3.7, 5.2, 8.3, 10.6, 2.2, Rgb(0xff, 0xff, 0xff)),
    (4.2, 1.9, 5.6, 3.7, 0.7, Rgb(0xff, 0xff, 0xff)),
    (6.4, 1.9, 7.8, 3.7, 0.7, Rgb(0xff, 0xff, 0xff)),
    (4.9, 3.4, 7.1, 4.7, 0.6, Rgb(0xf5, 0xa6, 0x23)),
    (1.9, 10.2, 5.4, 11.7, 0.7, Rgb(0xf5, 0xa6, 0x23)),
    (6.6, 10.2, 10.1, 11.7, 0.7, Rgb(0xf5, 0xa6, 0x23)),
];
const PLACE_ICON: f32 = 12.0;

fn place_icon(place: &str) -> Option<&'static [(f32, f32, f32, f32, f32, Rgb)]> {
    match place {
        "Windows" => Some(WINDOWS_ICON),
        "WSL" => Some(WSL_ICON),
        _ => None,
    }
}

/// How old numbers are, once that's worth knowing.
fn age(secs: i64) -> Option<String> {
    match secs {
        ..600 => None,
        ..3600 => Some(format!("{}m ago", secs / 60)),
        ..86_400 => Some(format!("{}h ago", secs / 3600)),
        _ => Some(format!("{}d ago", secs / 86_400)),
    }
}

fn field_label(form: &Form, fld: Field) -> &'static str {
    match fld {
        Field::Repo => "Repository",
        Field::Kind => "Kind",
        Field::Name if form.kind == Kind::Plan => "Plan name",
        Field::Name => "Branch name",
        Field::Base => "Base",
        Field::Platform => "Platform",
        Field::Account => "Account",
        Field::Issue => "Issue (optional)",
        Field::Prompt => "First prompt (optional)",
        Field::Open => "Open after create",
    }
}

/// The New Session form: header, fields with their inline notes, Create / Cancel.
fn layout_form(f: &mut Fly, t: &Theme) -> (Vec<Op>, Vec<Hit>, f32) {
    let mut ops = vec![];
    let mut hits = vec![];
    let mut boxes = vec![];
    let nv = f.nv.as_ref().unwrap();
    let form = &nv.form;
    let hov = |a: &Act| f.hover.as_ref() == Some(a);
    let right = WIDTH - PAD;
    let txt = |ops: &mut Vec<Op>, r: Rf, s: &str, font: Font, c: Rgb, flags: u32| {
        ops.push(Op::Text { r, s: s.into(), font, c, flags: flags | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX, clip: false });
    };
    let round = |ops: &mut Vec<Op>, r: Rf, rad: f32, c: Rgb| ops.push(Op::Round { x0: r.0, y0: r.1, x1: r.2, y1: r.3, r: rad, c, clip: false });
    // a field's box: a 1px border, or a 2px accent ring when focused
    let field_box = |ops: &mut Vec<Op>, r: Rf, focused: bool, fill: Rgb| {
        let w = if focused { 2.0 } else { 1.0 };
        round(ops, r, 4.0, if focused { t.accent } else { t.border });
        round(ops, rect(r.0 + w, r.1 + w, r.2 - w, r.3 - w), 4.0 - w, fill);
    };

    // header: ← New session ······ VS Code wizard
    let y = 8.0;
    let act = Act::Back;
    if hov(&act) {
        round(&mut ops, rect(PAD - 6.0, y, PAD + 18.0, y + 24.0), 4.0, t.hover);
    }
    txt(&mut ops, rect(PAD - 6.0, y, PAD + 18.0, y + 24.0), "\u{E72B}", Font::Icon, t.text, DT_CENTER);
    hits.push(Hit { r: rect(PAD - 6.0, y, PAD + 18.0, y + 24.0), act, in_list: false });
    txt(&mut ops, rect(PAD + 24.0, y, right, y + 24.0), "New session", Font::Title, t.text, DT_LEFT);
    let link = "VS Code wizard";
    let lw = text_width(f, Font::Small, link) + 16.0;
    let act = Act::Wizard;
    if hov(&act) {
        round(&mut ops, rect(right - lw - 4.0, y + 2.0, right + 4.0, y + 22.0), 4.0, t.hover);
    }
    txt(&mut ops, rect(right - lw, y, right - 14.0, y + 24.0), link, Font::Small, t.accent, DT_RIGHT);
    txt(&mut ops, rect(right - 12.0, y, right, y + 24.0), "\u{E8A7}", Font::Icon, t.accent, DT_CENTER);
    hits.push(Hit { r: rect(right - lw - 4.0, y + 2.0, right + 4.0, y + 22.0), act, in_list: false });
    let mut y = y + 24.0 + 6.0;

    let notes = form.notes();
    let fields = form.fields();
    let mut i = 0;
    while i < fields.len() {
        // Base and Platform share a row
        let row: Vec<Field> = if fields[i] == Field::Base && fields.get(i + 1) == Some(&Field::Platform) { vec![Field::Base, Field::Platform] } else { vec![fields[i]] };
        i += row.len();
        let col_w = (right - PAD - 8.0 * (row.len() - 1) as f32) / row.len() as f32;
        for (c, &fld) in row.iter().enumerate() {
            let x0 = PAD + c as f32 * (col_w + 8.0);
            let x1 = x0 + col_w;
            let focused = nv.focus == fld;
            if fld != Field::Kind {
                txt(&mut ops, rect(x0, y, x1, y + LABEL_H - 2.0), field_label(form, fld), Font::Small, t.muted, DT_LEFT);
            }
            // prefix chips on the branch name's label row
            if fld == Field::Name && form.kind == Kind::Branch {
                let mut cx = x1;
                for (k, p) in new::PREFIXES.iter().enumerate().rev() {
                    let w = text_width(f, Font::Small, p) + 12.0;
                    let r = rect(cx - w, y - 1.0, cx, y + LABEL_H - 3.0);
                    let act = Act::Prefix(k);
                    let on = form.name.starts_with(p);
                    round(&mut ops, r, 7.0, if on { t.accent } else if hov(&act) { t.button_hover } else { t.button });
                    txt(&mut ops, r, p, Font::Small, if on { t.on_accent } else { t.text }, DT_CENTER);
                    hits.push(Hit { r, act, in_list: false });
                    cx -= w + 4.0;
                }
            }
            let by = if fld == Field::Kind { y } else { y + LABEL_H };
            let r = rect(x0, by, x1, by + FIELD_H);
            boxes.push((fld, r));
            match fld {
                Field::Kind => {
                    let sw = (x1 - x0) / Kind::ALL.len() as f32;
                    field_box(&mut ops, r, focused, t.button);
                    for (k, kind) in Kind::ALL.into_iter().enumerate() {
                        let sr = rect(x0 + k as f32 * sw, by, x0 + (k + 1) as f32 * sw, by + FIELD_H);
                        let act = Act::Kind(kind);
                        let on = form.kind == kind;
                        let inset = rect(sr.0 + 3.0, sr.1 + 3.0, sr.2 - 3.0, sr.3 - 3.0);
                        if on {
                            round(&mut ops, inset, 3.0, t.accent);
                        } else if hov(&act) {
                            round(&mut ops, inset, 3.0, t.button_hover);
                        }
                        txt(&mut ops, sr, kind.label(), Font::Body, if on { t.on_accent } else { t.text }, DT_CENTER);
                        hits.push(Hit { r: sr, act, in_list: false });
                    }
                }
                // native EDITs sit inside these (sync_edits); a click on the padding focuses them
                Field::Name | Field::Prompt => {
                    field_box(&mut ops, r, focused, t.field);
                    hits.push(Hit { r, act: Act::Focus(fld), in_list: false });
                }
                _ => {
                    let act = Act::Select(fld);
                    field_box(&mut ops, r, focused, if hov(&act) { t.button_hover } else { t.field });
                    let value = form.value_text(fld);
                    let quiet = value.starts_with("None") || value.starts_with("Loading");
                    ops.push(Op::Text { r: rect(x0 + 9.0, by, x1 - 26.0, by + FIELD_H), s: value, font: Font::Body, c: if quiet { t.muted } else { t.text },
                        flags: DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX, clip: false });
                    txt(&mut ops, rect(x1 - 24.0, by, x1 - 8.0, by + FIELD_H), "\u{E70D}", Font::Icon, t.muted, DT_CENTER);
                    hits.push(Hit { r, act, in_list: false });
                }
            }
        }
        y += if row[0] == Field::Kind { FIELD_H } else { LABEL_H + FIELD_H };
        for n in notes.iter().filter(|n| row.contains(&n.field)) {
            ops.push(Op::Text { r: rect(PAD, y + 1.0, right, y + 1.0 + NOTE_H), s: n.text.clone(), font: Font::Small, c: if n.warn { t.warn } else { t.danger },
                flags: DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX, clip: false });
            y += NOTE_H;
        }
        y += FIELD_GAP;
    }

    // a failed Create: the error, wrapped
    if let Some(e) = &form.error {
        let lines = (text_width(f, Font::Small, e) / (right - PAD - 4.0)).ceil().clamp(1.0, 4.0);
        let h = lines * NOTE_H;
        ops.push(Op::Text { r: rect(PAD, y, right, y + h), s: e.clone(), font: Font::Small, c: t.danger, flags: DT_WORDBREAK | DT_END_ELLIPSIS | DT_NOPREFIX, clip: false });
        y += h + FIELD_GAP;
    }

    // footer: Create · Cancel
    ops.push(Op::Round { x0: 0.0, y0: y, x1: WIDTH, y1: y + 1.0, r: 0.0, c: t.divider, clip: false });
    let y = y + 1.0 + 8.0;
    let cancel_w = 76.0;
    let cx1 = right - cancel_w - 6.0;
    let act = Act::Create;
    let enabled = form.can_create();
    let lit = enabled || form.busy;
    let mut accent = t.accent;
    if hov(&act) && enabled {
        accent = Rgb(accent.0.saturating_add(18), accent.1.saturating_add(18), accent.2.saturating_add(18));
    }
    round(&mut ops, rect(PAD, y, cx1, y + FOOT_BTN_H), 4.0, if lit { accent } else { t.button });
    let fg = if lit { t.on_accent } else { t.muted };
    let label = if form.busy { "Creating…" } else if form.exists() { "Open" } else { "Create" };
    let lw = text_width(f, Font::Body, label);
    let lx = PAD + (cx1 - PAD - lw) / 2.0 + if form.busy { 9.0 } else { 0.0 };
    if form.busy {
        ops.push(Op::Arc { cx: lx - 12.0, cy: y + FOOT_BTN_H / 2.0, r: 5.5, t: 1.6, c: fg, start: nv.spin, sweep: 4.4 });
    }
    txt(&mut ops, rect(lx, y, lx + lw + 4.0, y + FOOT_BTN_H), label, Font::Body, fg, DT_LEFT);
    if enabled {
        hits.push(Hit { r: rect(PAD, y, cx1, y + FOOT_BTN_H), act, in_list: false });
    }
    let act = Act::Back;
    let r = rect(right - cancel_w, y, right, y + FOOT_BTN_H);
    round(&mut ops, r, 4.0, if hov(&act) { t.button_hover } else { t.button });
    txt(&mut ops, r, "Cancel", Font::Body, t.text, DT_CENTER);
    hits.push(Hit { r, act, in_list: false });
    let content = y + FOOT_BTN_H + 10.0;

    f.nv.as_mut().unwrap().boxes = boxes;
    f.list = (0.0, content);
    f.max_scroll = 0.0;
    (ops, hits, content)
}

// --- painting ---------------------------------------------------------------------------------------

/// Blend `c` at `cov` (0..1) into a BGRA pixel.
fn blend(p: &mut u32, c: Rgb, cov: f32) {
    if cov <= 0.0 {
        return;
    }
    let mix = |d: u32, s: u8| ((s as f32) * cov + (d as f32) * (1.0 - cov)).round() as u32;
    let (b, g, r) = (*p & 0xff, (*p >> 8) & 0xff, (*p >> 16) & 0xff);
    *p = 0xff00_0000 | mix(r, c.0) << 16 | mix(g, c.1) << 8 | mix(b, c.2);
}

struct Canvas<'a> {
    px: &'a mut [u32],
    w: i32,
    h: i32,
    clip: (i32, i32),
}

impl Canvas<'_> {
    /// Antialiased rounded rectangle (device pixels), via its signed distance field.
    #[allow(clippy::too_many_arguments)]
    fn round(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, r: f32, c: Rgb, clip: bool) {
        let (cx, cy, hx, hy) = ((x0 + x1) / 2.0, (y0 + y1) / 2.0, (x1 - x0) / 2.0, (y1 - y0) / 2.0);
        let r = r.min(hx).min(hy);
        let (ylo, yhi) = if clip { self.clip } else { (0, self.h) };
        for y in (y0.floor() as i32).max(ylo)..(y1.ceil() as i32).min(yhi) {
            for x in (x0.floor() as i32).max(0)..(x1.ceil() as i32).min(self.w) {
                let (px, py) = (x as f32 + 0.5 - cx, y as f32 + 0.5 - cy);
                let (qx, qy) = (px.abs() - hx + r, py.abs() - hy + r);
                let d = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() + qx.max(qy).min(0.0) - r;
                blend(&mut self.px[(y * self.w + x) as usize], c, (0.5 - d).clamp(0.0, 1.0));
            }
        }
    }

    fn ring(&mut self, cx: f32, cy: f32, r: f32, t: f32, c: Rgb, clip: bool) {
        let (ylo, yhi) = if clip { self.clip } else { (0, self.h) };
        let e = r + t;
        for y in ((cy - e).floor() as i32).max(ylo)..((cy + e).ceil() as i32).min(yhi) {
            for x in ((cx - e).floor() as i32).max(0)..((cx + e).ceil() as i32).min(self.w) {
                let d = ((x as f32 + 0.5 - cx).powi(2) + (y as f32 + 0.5 - cy).powi(2)).sqrt();
                blend(&mut self.px[(y * self.w + x) as usize], c, (0.5 - ((d - r).abs() - t / 2.0)).clamp(0.0, 1.0));
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn arc(&mut self, cx: f32, cy: f32, r: f32, t: f32, c: Rgb, start: f32, sweep: f32) {
        let e = r + t;
        for y in ((cy - e).floor() as i32).max(0)..((cy + e).ceil() as i32).min(self.h) {
            for x in ((cx - e).floor() as i32).max(0)..((cx + e).ceil() as i32).min(self.w) {
                let (dx, dy) = (x as f32 + 0.5 - cx, y as f32 + 0.5 - cy);
                if (dy.atan2(dx) - start).rem_euclid(std::f32::consts::TAU) > sweep {
                    continue;
                }
                let d = (dx * dx + dy * dy).sqrt();
                blend(&mut self.px[(y * self.w + x) as usize], c, (0.5 - ((d - r).abs() - t / 2.0)).clamp(0.0, 1.0));
            }
        }
    }
}

unsafe fn paint(hwnd: HWND) {
    let mut ps: PAINTSTRUCT = std::mem::zeroed();
    let dc = BeginPaint(hwnd, &mut ps);
    let mut cr: RECT = std::mem::zeroed();
    GetClientRect(hwnd, &mut cr);
    FLY.with(|fl| {
        let mut b = fl.borrow_mut();
        let Some(f) = b.as_mut() else { return };
        let t = theme(f.dark);
        let s = f.scale;
        let (ops, hits, _) = layout(f, &t);
        f.hits = hits;
        let clip = ((f.list.0 * s).round() as i32, (f.list.1 * s).round() as i32);
        draw(dc, cr.right.max(1), cr.bottom.max(1), s, t.bg, clip, &ops, &f.fonts);
    });
    EndPaint(hwnd, &ps);
}

/// Draw `ops` (DIP, at scale `s`) over `bg` onto `dc`. `clip`: the band clipped ops stay in, in pixels.
#[allow(clippy::too_many_arguments)]
unsafe fn draw(dc: HDC, w: i32, h: i32, s: f32, bg: Rgb, clip: (i32, i32), ops: &[Op], fonts: &[(Font, HFONT)]) {
    let mem = CreateCompatibleDC(dc);
    let mut bmi: BITMAPINFO = std::mem::zeroed();
    bmi.bmiHeader = BITMAPINFOHEADER { biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32, biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32,
        biCompression: BI_RGB, ..std::mem::zeroed() };
    let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
    let dib = CreateDIBSection(dc, &bmi, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
    let old_bmp = SelectObject(mem, dib);
    let px = std::slice::from_raw_parts_mut(bits as *mut u32, (w * h) as usize);
    px.fill(0xff00_0000 | (bg.0 as u32) << 16 | (bg.1 as u32) << 8 | bg.2 as u32);
    let mut cv = Canvas { px, w, h, clip };
    for op in ops {
        match *op {
            Op::Round { x0, y0, x1, y1, r, c, clip } => cv.round(x0 * s, y0 * s, x1 * s, y1 * s, r * s, c, clip),
            Op::Ring { cx, cy, r, t, c, clip } => cv.ring(cx * s, cy * s, r * s, t * s, c, clip),
            Op::Arc { cx, cy, r, t, c, start, sweep } => cv.arc(cx * s, cy * s, r * s, t * s, c, start, sweep),
            Op::Text { .. } => {}
        }
    }
    GdiFlush();
    SetBkMode(mem, TRANSPARENT as i32);
    for op in ops {
        if let Op::Text { r, s: ref text, font, c, flags, clip: clipped } = *op {
            let mut rr = RECT { left: (r.0 * s).round() as i32, top: (r.1 * s).round() as i32, right: (r.2 * s).round() as i32, bottom: (r.3 * s).round() as i32 };
            if clipped && (rr.bottom <= clip.0 || rr.top >= clip.1) {
                continue;
            }
            let saved = SaveDC(mem);
            if clipped {
                IntersectClipRect(mem, 0, clip.0, w, clip.1);
            }
            SelectObject(mem, font_in(fonts, font));
            SetTextColor(mem, c.cref());
            let wt = sys::wide(text);
            DrawTextW(mem, wt.as_ptr(), (wt.len() - 1) as i32, &mut rr, flags);
            RestoreDC(mem, saved);
        }
    }
    BitBlt(dc, 0, 0, w, h, mem, 0, 0, SRCCOPY);
    SelectObject(mem, old_bmp);
    DeleteObject(dib);
    DeleteDC(mem);
}

// --- input ------------------------------------------------------------------------------------------

fn hit_at(f: &Fly, x: i32, y: i32) -> Option<Act> {
    let (x, y) = (x as f32 / f.scale, y as f32 / f.scale);
    f.hits
        .iter()
        .filter(|h| !h.in_list || (y >= f.list.0 && y < f.list.1))
        .find(|h| x >= h.r.0 && x < h.r.2 && y >= h.r.1 && y < h.r.3)
        .map(|h| h.act.clone())
}

fn xy(lp: LPARAM) -> (i32, i32) {
    ((lp & 0xffff) as i16 as i32, ((lp >> 16) & 0xffff) as i16 as i32)
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => {
            paint(hwnd);
            0
        }
        WM_ERASEBKGND => 1,
        WM_ACTIVATE => {
            // losing focus closes it, unless focus went to our own dialog (a confirm box)
            if (wp & 0xffff) as u32 == WA_INACTIVE && GetWindow(lp as HWND, GW_OWNER) != hwnd {
                hide();
            }
            0
        }
        WM_KEYDOWN | WM_FORM_KEY if FLY.with(|f| f.try_borrow().ok().is_some_and(|f| f.as_ref().is_some_and(|f| f.nv.is_some()))) => {
            let shift = if msg == WM_FORM_KEY { lp != 0 } else { GetKeyState(VK_SHIFT as i32) < 0 };
            form_key(hwnd, wp as u16, shift);
            0
        }
        WM_KEYDOWN if wp as u16 == VK_ESCAPE => {
            hide();
            0
        }
        WM_COMMAND => {
            let code = (wp >> 16) as u32 & 0xffff;
            let edit = lp as HWND;
            if code == EN_CHANGE || code == EN_SETFOCUS {
                let text = (code == EN_CHANGE).then(|| edit_text(edit));
                let hit = with_form(|nv| {
                    let fld = if edit == nv.name_edit { Field::Name } else if edit == nv.prompt_edit { Field::Prompt } else { return false };
                    match text {
                        Some(s) if fld == Field::Name => nv.form.name = s,
                        Some(s) => nv.form.prompt = s,
                        None => nv.focus = fld,
                    }
                    true
                });
                if hit == Some(true) {
                    refresh_form(hwnd);
                }
            }
            0
        }
        WM_CTLCOLOREDIT => {
            let colors = FLY.with(|fl| {
                let b = fl.try_borrow().ok()?;
                let f = b.as_ref()?;
                let t = theme(f.dark);
                Some((t.text, t.field, f.field_brush))
            });
            match colors {
                Some((fg, bg, brush)) => {
                    SetTextColor(wp as HDC, fg.cref());
                    SetBkColor(wp as HDC, bg.cref());
                    brush as LRESULT
                }
                None => DefWindowProcW(hwnd, msg, wp, lp),
            }
        }
        WM_TIMER if wp == SPIN_TIMER => {
            with_form(|nv| nv.spin = (nv.spin + 0.3) % std::f32::consts::TAU);
            InvalidateRect(hwnd, std::ptr::null(), 0);
            0
        }
        WM_BG => {
            on_bg(hwnd, *Box::from_raw(lp as *mut Bg));
            0
        }
        WM_MOUSEMOVE => {
            let (x, y) = xy(lp);
            let changed = FLY.with(|fl| {
                let mut b = fl.borrow_mut();
                let f = b.as_mut()?;
                if !f.tracking {
                    let mut tme = TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
                    TrackMouseEvent(&mut tme);
                    f.tracking = true;
                }
                let h = hit_at(f, x, y);
                (h != f.hover).then(|| f.hover = h)
            });
            if changed.is_some() {
                InvalidateRect(hwnd, std::ptr::null(), 0);
            }
            0
        }
        WM_MOUSELEAVE => {
            FLY.with(|fl| {
                if let Some(f) = fl.borrow_mut().as_mut() {
                    f.tracking = false;
                    f.hover = None;
                }
            });
            InvalidateRect(hwnd, std::ptr::null(), 0);
            0
        }
        WM_MOUSEWHEEL => {
            let delta = ((wp >> 16) & 0xffff) as i16 as f32 / 120.0;
            FLY.with(|fl| {
                if let Some(f) = fl.borrow_mut().as_mut() {
                    f.scroll = (f.scroll - delta * ROW_H * 2.0).clamp(0.0, f.max_scroll);
                }
            });
            InvalidateRect(hwnd, std::ptr::null(), 0);
            0
        }
        WM_LBUTTONUP | WM_RBUTTONUP => {
            let (x, y) = xy(lp);
            let act = FLY.with(|fl| fl.borrow().as_ref().and_then(|f| hit_at(f, x, y)));
            if let Some(a) = act {
                run(hwnd, a, msg == WM_RBUTTONUP);
            }
            0
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

fn run(hwnd: HWND, act: Act, right_click: bool) {
    let dev = paths::dev_root();
    let def = dev.as_ref().map(|d| frontend::default_frontend(d)).unwrap_or(Frontend::VsCode);
    match act {
        Act::Restart => tray::restart_daemon(hwnd),
        Act::Daemon => tray::toggle_daemon(hwnd),
        Act::VsCode => {
            hide();
            tray::open_vscode();
        }
        Act::Update(Do::Check) => tray::check_update(),
        Act::Update(Do::Update) => tray::update_now(hwnd),
        Act::Update(Do::Notes) => {
            hide();
            tray::open_notes();
        }
        Act::Row(id) => {
            let choice = if right_click { row_menu(hwnd, &id, def) } else { Some(MI_OPEN + Frontend::ALL.iter().position(|f| *f == def).unwrap_or(0)) };
            match choice {
                Some(MI_STOP) => tray::stop_session(&id),
                Some(c) if (MI_OPEN..MI_OPEN + Frontend::ALL.len()).contains(&c) => {
                    hide();
                    let fe = Frontend::ALL[c - MI_OPEN];
                    std::thread::spawn(move || tray::report(paths::dev_root().and_then(|dev| frontend::open(&dev, &id, fe)), &format!("open {id} in {}", fe.label())));
                }
                _ => {}
            }
        }
        Act::New => open_form(hwnd),
        Act::Gear => gear_menu(hwnd, def),
        Act::Back => leave_form(hwnd),
        Act::Wizard => {
            leave_form(hwnd);
            hide();
            std::thread::spawn(|| tray::report(paths::dev_root().and_then(|dev| frontend::new_session(&dev, Frontend::VsCode)), "open the VS Code wizard"));
        }
        Act::Focus(f) => focus_field(hwnd, f),
        Act::Select(f) => open_select(hwnd, f),
        Act::Kind(k) => set_kind(hwnd, k),
        Act::Prefix(i) => {
            with_form(|nv| nv.form.set_prefix(new::PREFIXES[i]));
            refresh_form(hwnd);
            focus_field(hwnd, Field::Name);
        }
        Act::Create => submit(hwnd),
    }
}

// --- the New Session form ---------------------------------------------------------------------------
//
// Win32 calls that send messages back to wndproc (SetFocus, SetWindowText, DestroyWindow, menus) run
// with FLY released, as above.

fn post(hwnd: isize, bg: Bg) {
    let p = Box::into_raw(Box::new(bg));
    if unsafe { PostMessageW(hwnd as HWND, WM_BG, 0, p as LPARAM) } == 0 {
        drop(unsafe { Box::from_raw(p) });
    }
}

fn spawn_bg(hwnd: HWND, work: impl FnOnce() -> Bg + Send + 'static) {
    let h = hwnd as isize;
    std::thread::spawn(move || post(h, work()));
}

/// Swap the session list for the form; its lists load in the background.
fn open_form(hwnd: HWND) {
    let Ok(dev) = paths::dev_root() else { return };
    let usage = tray::ACCOUNTS.lock().unwrap().clone();
    let existing = tray::FLEET.lock().unwrap().iter().map(|w| w.id.clone()).collect();
    let form = Form::new(frontend::default_frontend(&dev), new::accounts(&usage), existing);
    let (name_edit, prompt_edit) = unsafe { (make_edit(hwnd), make_edit(hwnd)) };
    FLY.with(|fl| {
        if let Some(f) = fl.borrow_mut().as_mut() {
            f.nv = Some(NewView { form, focus: Field::Name, name_edit, prompt_edit, boxes: vec![], spin: 0.0 });
            f.hover = None;
            f.scroll = 0.0;
        }
    });
    spawn_bg(hwnd, move || Bg::Repos(new::load_repos(&dev)));
    spawn_bg(hwnd, || Bg::Platforms(new::load_platforms()));
    refresh_form(hwnd);
    focus_field(hwnd, Field::Name);
}

/// Back to the session list.
fn leave_form(hwnd: HWND) {
    let nv = FLY.with(|fl| {
        let mut b = fl.try_borrow_mut().ok()?;
        let f = b.as_mut()?;
        f.hover = None;
        f.nv.take()
    });
    if let Some(nv) = nv {
        unsafe {
            KillTimer(hwnd, SPIN_TIMER);
            SetFocus(hwnd);
            DestroyWindow(nv.name_edit);
            DestroyWindow(nv.prompt_edit);
        }
        refresh();
    }
}

fn refresh_form(hwnd: HWND) {
    place();
    unsafe { InvalidateRect(hwnd, std::ptr::null(), 0) };
    sync_edits();
}

/// A borderless EDIT, subclassed so Tab / Enter / Esc drive the form.
unsafe fn make_edit(parent: HWND) -> HWND {
    let h = CreateWindowExW(0, sys::wide("EDIT").as_ptr(), sys::wide("").as_ptr(), WS_CHILD | ES_AUTOHSCROLL as u32, 0, 0, 10, 10, parent, std::ptr::null_mut(),
        GetModuleHandleW(std::ptr::null()), std::ptr::null());
    let old = SetWindowLongPtrW(h, GWLP_WNDPROC, edit_proc as *const () as isize);
    EDIT_PROC.store(old, Ordering::Relaxed);
    h
}

/// The EDIT class's own window procedure (the same for every EDIT).
static EDIT_PROC: AtomicIsize = AtomicIsize::new(0);

unsafe extern "system" fn edit_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let key = wp as u16;
    match msg {
        WM_KEYDOWN if matches!(key, VK_TAB | VK_RETURN | VK_ESCAPE) => {
            let shift = GetKeyState(VK_SHIFT as i32) < 0;
            PostMessageW(GetParent(hwnd), WM_FORM_KEY, wp, shift as LPARAM);
            return 0;
        }
        // Ctrl+A selects all (the classic EDIT doesn't); the others were handled on WM_KEYDOWN
        WM_CHAR if wp == 1 && GetKeyState(VK_CONTROL as i32) < 0 => {
            SendMessageW(hwnd, EM_SETSEL, 0, -1);
            return 0;
        }
        WM_CHAR if matches!(wp, 9 | 10 | 13 | 27) => return 0,
        _ => {}
    }
    let old: WNDPROC = std::mem::transmute(EDIT_PROC.load(Ordering::Relaxed));
    CallWindowProcW(old, hwnd, msg, wp, lp)
}

fn edit_text(h: HWND) -> String {
    unsafe {
        let n = GetWindowTextLengthW(h);
        let mut buf = vec![0u16; n as usize + 1];
        let got = GetWindowTextW(h, buf.as_mut_ptr(), buf.len() as i32);
        String::from_utf16_lossy(&buf[..got.max(0) as usize])
    }
}

/// Put the EDITs over their boxes from the last layout, with the form's text and the current font.
fn sync_edits() {
    let Some((edits, s, font)) = FLY.with(|fl| {
        let b = fl.try_borrow().ok()?;
        let f = b.as_ref()?;
        let nv = f.nv.as_ref()?;
        let at = |fld: Field| nv.boxes.iter().find(|(x, _)| *x == fld).map(|(_, r)| *r);
        Some(([(nv.name_edit, at(Field::Name), nv.form.name.clone()), (nv.prompt_edit, at(Field::Prompt), nv.form.prompt.clone())], f.scale, font_of(f, Font::Body)))
    }) else {
        return;
    };
    unsafe {
        let line = {
            let dc = GetDC(std::ptr::null_mut());
            let old = SelectObject(dc, font);
            let mut tm: TEXTMETRICW = std::mem::zeroed();
            GetTextMetricsW(dc, &mut tm);
            SelectObject(dc, old);
            ReleaseDC(std::ptr::null_mut(), dc);
            tm.tmHeight
        };
        for (h, r, text) in edits {
            let Some(r) = r else {
                ShowWindow(h, SW_HIDE);
                continue;
            };
            SendMessageW(h, WM_SETFONT, font as WPARAM, 0);
            let (x0, x1) = (((r.0 + 9.0) * s).round() as i32, ((r.2 - 9.0) * s).round() as i32);
            let y = (((r.1 + r.3) / 2.0) * s).round() as i32 - line / 2;
            SetWindowPos(h, std::ptr::null_mut(), x0, y, x1 - x0, line, SWP_NOZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW);
            if edit_text(h) != text {
                SetWindowTextW(h, sys::wide(&text).as_ptr());
                let n = text.encode_utf16().count();
                SendMessageW(h, EM_SETSEL, n, n as LPARAM);
            }
        }
    }
}

fn focus_field(hwnd: HWND, fld: Field) {
    let edit = FLY.with(|fl| {
        let mut b = fl.borrow_mut();
        let nv = b.as_mut()?.nv.as_mut()?;
        nv.focus = fld;
        match fld {
            Field::Name => Some(nv.name_edit),
            Field::Prompt => Some(nv.prompt_edit),
            _ => None,
        }
    });
    unsafe {
        match edit {
            Some(e) => {
                SetFocus(e);
                let n = GetWindowTextLengthW(e) as usize;
                SendMessageW(e, EM_SETSEL, n, n as LPARAM);
            }
            None => {
                SetFocus(hwnd);
            }
        }
        InvalidateRect(hwnd, std::ptr::null(), 0);
    }
}

/// Run `f` on the open form; None when there's none.
fn with_form<R>(f: impl FnOnce(&mut NewView) -> R) -> Option<R> {
    FLY.with(|fl| fl.try_borrow_mut().ok()?.as_mut()?.nv.as_mut().map(f))
}

/// The repo changed: load its branches and issues.
fn load_repo(hwnd: HWND) {
    let Some(Some(r)) = with_form(|nv| nv.form.repo_opt().cloned()) else { return };
    let slug = r.slug.clone();
    spawn_bg(hwnd, move || Bg::Branches(r.slug.clone(), new::load_branches(&r.path).map_err(|e| format!("{e:#}"))));
    spawn_bg(hwnd, move || Bg::Issues(slug.clone(), new::load_issues(&slug).map_err(|e| format!("{e:#}"))));
}

fn choose(hwnd: HWND, c: Choice) {
    let repo_changed = with_form(|nv| {
        let before = nv.form.repo.clone();
        nv.form.choose(c);
        nv.form.repo != before
    });
    if repo_changed == Some(true) {
        load_repo(hwnd);
    }
    refresh_form(hwnd);
}

/// A select's native menu, dropped from under its box.
fn open_select(hwnd: HWND, fld: Field) {
    focus_field(hwnd, fld);
    let Some((opts, Some(r), s)) = FLY.with(|fl| {
        let b = fl.borrow();
        let f = b.as_ref()?;
        let nv = f.nv.as_ref()?;
        Some((nv.form.options(fld), nv.boxes.iter().find(|(x, _)| *x == fld).map(|(_, r)| *r), f.scale))
    }) else {
        return;
    };
    let pick = unsafe {
        let m = CreatePopupMenu();
        for (i, o) in opts.iter().enumerate() {
            let flags = MF_STRING | if o.enabled { 0 } else { MF_GRAYED } | if o.checked { MF_CHECKED } else { MF_UNCHECKED };
            AppendMenuW(m, flags, i + 1, sys::wide(&o.label.replace('&', "&&")).as_ptr());
        }
        let mut pt = POINT { x: (r.0 * s).round() as i32, y: (r.3 * s).round() as i32 + 2 };
        ClientToScreen(hwnd, &mut pt);
        let c = TrackPopupMenu(m, TPM_RETURNCMD | TPM_LEFTALIGN | TPM_TOPALIGN, pt.x, pt.y, 0, hwnd, std::ptr::null());
        DestroyMenu(m);
        c as usize
    };
    if let Some(o) = pick.checked_sub(1).and_then(|i| opts.get(i)) {
        choose(hwnd, o.choice.clone());
    }
}

fn set_kind(hwnd: HWND, k: Kind) {
    with_form(|nv| {
        nv.form.set_kind(k);
        nv.focus = Field::Kind;
    });
    refresh_form(hwnd);
    focus_field(hwnd, Field::Kind);
}

fn form_key(hwnd: HWND, vk: u16, shift: bool) {
    let Some((focus, fields, kind)) = with_form(|nv| (nv.focus, nv.form.fields(), nv.form.kind)) else { return };
    let select = !matches!(focus, Field::Kind | Field::Name | Field::Prompt);
    match vk {
        VK_ESCAPE => leave_form(hwnd),
        VK_RETURN => submit(hwnd),
        VK_TAB => {
            let i = fields.iter().position(|f| *f == focus).unwrap_or(0);
            let n = fields.len();
            focus_field(hwnd, fields[if shift { (i + n - 1) % n } else { (i + 1) % n }]);
        }
        VK_LEFT | VK_RIGHT | VK_UP | VK_DOWN if focus == Field::Kind => {
            let i = Kind::ALL.iter().position(|k| *k == kind).unwrap_or(0);
            let n = Kind::ALL.len();
            set_kind(hwnd, Kind::ALL[if matches!(vk, VK_LEFT | VK_UP) { (i + n - 1) % n } else { (i + 1) % n }]);
        }
        VK_SPACE | VK_F4 if select => open_select(hwnd, focus),
        VK_UP | VK_DOWN if select => {
            if let Some(Some(c)) = with_form(|nv| nv.form.step(focus, vk == VK_DOWN)) {
                choose(hwnd, c);
            }
        }
        _ => {}
    }
}

/// Create (or open) the session off the UI thread; an invalid form focuses its first error instead.
fn submit(hwnd: HWND) {
    let Ok(dev) = paths::dev_root() else { return };
    enum Next {
        Focus(Field),
        Run(Box<new::Job>, Option<Frontend>),
    }
    let next = with_form(|nv| {
        let form = &mut nv.form;
        if form.busy {
            return None;
        }
        if !form.can_create() {
            return form.notes().into_iter().find(|n| !n.warn).map(|n| Next::Focus(n.field));
        }
        match form.job(&dev) {
            Ok(job) => {
                form.busy = true;
                form.error = None;
                Some(Next::Run(Box::new(job), form.open))
            }
            Err(e) => {
                form.error = Some(format!("{e:#}"));
                None
            }
        }
    })
    .flatten();
    match next {
        Some(Next::Focus(f)) => focus_field(hwnd, f),
        Some(Next::Run(job, open)) => {
            unsafe { SetTimer(hwnd, SPIN_TIMER, 30, None) };
            spawn_bg(hwnd, move || {
                let r = new::create(&dev, &job).map_err(|e| format!("{e:#}"));
                Bg::Created(job.id, r, open)
            });
        }
        None => {}
    }
    refresh_form(hwnd);
}

fn on_bg(hwnd: HWND, bg: Bg) {
    match bg {
        Bg::Repos(list) => {
            let picked = FLY.with(|fl| {
                let mut b = fl.borrow_mut();
                let f = b.as_mut()?;
                let last = f.last_repo.clone();
                let form = &mut f.nv.as_mut()?.form;
                let slug = last.filter(|l| list.iter().any(|r| &r.slug == l)).or_else(|| list.first().map(|r| r.slug.clone()));
                form.repos = new::Load::Ready(list);
                form.set_repo(slug.as_deref()?);
                Some(())
            });
            if picked.is_some() {
                load_repo(hwnd);
            }
        }
        Bg::Platforms(list) => {
            with_form(|nv| nv.form.platforms = new::Load::Ready(list));
        }
        Bg::Branches(slug, r) => {
            with_form(|nv| {
                if nv.form.repo.as_deref() == Some(&*slug) {
                    nv.form.branches = r.map_or_else(new::Load::Failed, new::Load::Ready);
                }
            });
        }
        Bg::Issues(slug, r) => {
            with_form(|nv| {
                if nv.form.repo.as_deref() == Some(&*slug) {
                    nv.form.issues = r.map_or_else(new::Load::Failed, new::Load::Ready);
                }
            });
        }
        Bg::Created(id, r, open) => {
            unsafe { KillTimer(hwnd, SPIN_TIMER) };
            match r {
                Ok(()) => {
                    FLY.with(|fl| {
                        if let Some(f) = fl.borrow_mut().as_mut() {
                            f.last_repo = f.nv.as_ref().and_then(|nv| nv.form.repo.clone()).or(f.last_repo.take());
                        }
                    });
                    leave_form(hwnd);
                    if let Some(fe) = open {
                        std::thread::spawn(move || tray::report(paths::dev_root().and_then(|dev| frontend::open(&dev, &id, fe)), &format!("open {id} in {}", fe.label())));
                    }
                }
                Err(e) => {
                    let shown = with_form(|nv| {
                        nv.form.busy = false;
                        nv.form.error = Some(e.clone());
                    })
                    .is_some()
                        && unsafe { IsWindowVisible(hwnd) } != 0;
                    if !shown {
                        tray::report(Err(anyhow::anyhow!(e)), &format!("create {id}"));
                    }
                }
            }
        }
    }
    refresh_form(hwnd);
}

/// A native popup menu at the cursor; returns the chosen id.
unsafe fn popup(hwnd: HWND, m: HMENU) -> Option<usize> {
    let mut pt = POINT { x: 0, y: 0 };
    GetCursorPos(&mut pt);
    let c = TrackPopupMenu(m, TPM_RETURNCMD | TPM_RIGHTBUTTON, pt.x, pt.y, 0, hwnd, std::ptr::null());
    DestroyMenu(m);
    (c > 0).then_some(c as usize)
}

fn row_menu(hwnd: HWND, id: &str, def: Frontend) -> Option<usize> {
    let live = tray::FLEET.lock().unwrap().iter().any(|w| w.id == id && w.live);
    unsafe {
        let m = CreatePopupMenu();
        for (i, fe) in Frontend::ALL.iter().enumerate() {
            AppendMenuW(m, MF_STRING, MI_OPEN + i, sys::wide(&format!("Open in {}", fe.label())).as_ptr());
            if *fe == def {
                SetMenuDefaultItem(m, (MI_OPEN + i) as u32, 0);
            }
        }
        if live {
            AppendMenuW(m, MF_SEPARATOR, 0, std::ptr::null());
            AppendMenuW(m, MF_STRING, MI_STOP, sys::wide("Stop session").as_ptr());
        }
        popup(hwnd, m)
    }
}

fn gear_menu(hwnd: HWND, def: Frontend) {
    let choice = unsafe {
        let m = CreatePopupMenu();
        let sub = CreatePopupMenu();
        for (i, fe) in Frontend::ALL.iter().enumerate() {
            AppendMenuW(sub, MF_STRING | if *fe == def { MF_CHECKED } else { MF_UNCHECKED }, MI_DEFAULT + i, sys::wide(fe.label()).as_ptr());
        }
        AppendMenuW(m, MF_POPUP, sub as usize, sys::wide("Open sessions in").as_ptr());
        AppendMenuW(m, MF_STRING | if tray::start_at_logon() { MF_CHECKED } else { MF_UNCHECKED }, MI_LOGON, sys::wide("Start tray at logon").as_ptr());
        AppendMenuW(m, MF_SEPARATOR, 0, std::ptr::null());
        update_items(m);
        AppendMenuW(m, MF_SEPARATOR, 0, std::ptr::null());
        AppendMenuW(m, MF_STRING, MI_QUIT, sys::wide("Quit tray").as_ptr());
        popup(hwnd, m)
    };
    match choice {
        Some(c) if (MI_DEFAULT..MI_DEFAULT + Frontend::ALL.len()).contains(&c) => {
            if let Ok(dev) = paths::dev_root() {
                let _ = frontend::set_default_frontend(&dev, Frontend::ALL[c - MI_DEFAULT]);
            }
        }
        Some(MI_LOGON) => tray::set_start_at_logon(!tray::start_at_logon()),
        Some(MI_UPD_APPLY) => tray::update_now(hwnd),
        Some(MI_UPD_CHECK) => tray::check_update(),
        Some(MI_UPD_AUTO) => {
            let on = !crate::updater::Settings::load().auto;
            tray::wtd_detached(&["update", "config", "--auto", if on { "on" } else { "off" }]);
        }
        Some(c) if (MI_UPD_CHANNEL..MI_UPD_CHANNEL + CHANNELS.len()).contains(&c) => tray::wtd_detached(&["update", "config", "--channel", CHANNELS[c - MI_UPD_CHANNEL].0]),
        Some(c) if (MI_UPD_LIVE..MI_UPD_LIVE + LIVE.len()).contains(&c) => tray::wtd_detached(&["update", "config", "--live", LIVE[c - MI_UPD_LIVE].0]),
        Some(MI_QUIT) => unsafe { PostQuitMessage(0) },
        _ => {}
    }
}

/// The ⚙ menu's update section: where the updater is at, "Restart to update", and its settings.
unsafe fn update_items(m: HMENU) {
    let daemon = tray::UPDATE.lock().unwrap().clone();
    let u = Some(upd::status(daemon)).filter(|u| !u.is_null()).unwrap_or_else(|| crate::updater::status_json("idle", None));
    let ver = u["version"].as_str().unwrap_or("?");
    let item = |flags: u32, id: usize, text: &str| AppendMenuW(m, flags, id, sys::wide(text).as_ptr());
    if u["mode"] == "dev" {
        item(MF_STRING | MF_GRAYED, 0, &format!("Dev build {ver} — updates off"));
        return;
    }
    let pct = u["progress"]["total"].as_u64().filter(|t| *t > 0).map(|t| u["progress"]["done"].as_u64().unwrap_or(0) * 100 / t);
    match (u["phase"].as_str().unwrap_or(""), u["staged"].as_str()) {
        ("applying", _) => item(MF_STRING | MF_GRAYED, 0, "Updating…"),
        (_, Some(staged)) => item(MF_STRING, MI_UPD_APPLY, &format!("Restart to update ({ver} → {staged})")),
        ("downloading", _) => item(MF_STRING | MF_GRAYED, 0, &format!("Downloading {}{}", u["latest"].as_str().unwrap_or(""), pct.map(|p| format!(" — {p}%")).unwrap_or_default())),
        ("checking", _) => item(MF_STRING | MF_GRAYED, 0, "Checking for updates…"),
        _ if !u["error"].is_null() => item(MF_STRING, MI_UPD_CHECK, &format!("WorkTreeDev {ver} — update check failed; retry")),
        _ => item(MF_STRING, MI_UPD_CHECK, &format!("WorkTreeDev {ver} — check for updates")),
    };
    let s = &u["settings"];
    item(MF_STRING | if s["auto"] == true { MF_CHECKED } else { MF_UNCHECKED }, MI_UPD_AUTO, "Automatic updates");
    let sub = |opts: &[(&str, &str)], cur: &serde_json::Value, base: usize| {
        let p = CreatePopupMenu();
        for (i, (key, label)) in opts.iter().enumerate() {
            AppendMenuW(p, MF_STRING | if cur == key { MF_CHECKED } else { MF_UNCHECKED }, base + i, sys::wide(label).as_ptr());
        }
        p
    };
    AppendMenuW(m, MF_POPUP, sub(&CHANNELS, &s["channel"], MI_UPD_CHANNEL) as usize, sys::wide("Update channel").as_ptr());
    AppendMenuW(m, MF_POPUP, sub(&LIVE, &s["restartWithLiveSessions"], MI_UPD_LIVE) as usize, sys::wide("Update while sessions are live").as_ptr());
}

#[cfg(test)]
mod tests {
    use wtd_core::model::{Metrics, PeerUsage, ProcUsage, SessionUsage};

    #[test]
    fn resource_line_names_the_top_consumer() {
        let p = |name: &str, cpu: f64| ProcUsage { name: name.into(), cpu_pct: cpu, ..Default::default() };
        let mut m = Metrics {
            interval_ms: 2000,
            mem_mb: 4300,
            sys_cpu_pct: 61.0,
            per_session: vec![SessionUsage { worktree: "r/feat/build".into(), cpu_pct: 38.0, top: vec![p("rustc.exe", 30.0)], ..Default::default() }],
            others: vec![p("chrome.exe", 4.0)],
            ..Default::default()
        };
        assert_eq!(super::resource_line(&m), ("Fleet 38% CPU · 4.2 GB · top build (rustc)".into(), "system 61%".into(), false));
        m.others = vec![p("VmmemWSL", 45.0)];
        assert_eq!(super::resource_line(&m).0, "Fleet 38% CPU · 4.2 GB · top VmmemWSL 45% (not fleet)");
        m.interval_ms = 0;
        assert_eq!(super::resource_line(&m).1, "");

        // sessions in WSL: part of the fleet, and no longer blamed on the VM
        let s = SessionUsage { worktree: "r/feat/there".into(), cpu_pct: 40.0, ..Default::default() };
        m = Metrics { interval_ms: 2000, others: vec![p("VmmemWSL", 45.0), p("chrome.exe", 4.0)], ..Default::default() };
        assert_eq!(super::resource_line(&m).0, "top VmmemWSL 45%");
        m.peers = vec![PeerUsage { sessions: 1, cpu_pct: 40.0, mem_mb: 800, busiest: Some(s), ..Default::default() }];
        assert_eq!(super::resource_line(&m).0, "Fleet 40% CPU · 800 MB · top there");
        m = Metrics { interval_ms: 2000, per_session: vec![SessionUsage::default()], ..Default::default() };
        assert_eq!(super::resource_line(&m).0, "Fleet 0% CPU · 0 MB");
    }
}
