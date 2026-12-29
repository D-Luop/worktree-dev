//! The tray's "stop the daemon?" dialog, drawn like the flyout: which sessions it touches, what happens
//! to them, and buttons that say what they do.

use windows_sys::Win32::UI::Input::KeyboardAndMouse::EnableWindow;

use super::*;

const CLASS: &str = "wtd-confirm";
const WIDTH: f32 = 380.0;
const PAD: f32 = 20.0;
const ROW_H: f32 = 26.0;
const BTN_H: f32 = 30.0;
const MAX_ROWS: usize = 5;
const NOTE_FLAGS: u32 = DT_LEFT | DT_WORDBREAK | DT_NOPREFIX;
const RED: Rgb = Rgb(0xc4, 0x2b, 0x1c);
const RED_HOVER: Rgb = Rgb(0xd6, 0x3f, 0x30);

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Action {
    Stop,
    Restart,
    Update,
}

#[derive(Debug, PartialEq)]
struct Ask {
    title: &'static str,
    lead: String,
    note: String,
    confirm: &'static str,
    danger: bool,
}

/// `sessions`: how many the daemon hosts; `busy`: how many of them are in the middle of a turn.
fn wording(action: Action, sessions: usize, busy: usize) -> Ask {
    let n = format!("{sessions} running session{}", if sessions == 1 { "" } else { "s" });
    let is = if busy == 1 { "is" } else { "are" };
    let (title, confirm) = match action {
        Action::Stop => ("Stop the daemon?", "Stop daemon"),
        Action::Restart => ("Restart the daemon?", "Restart daemon"),
        Action::Update => ("Restart to update?", "Restart and update"),
    };
    let stop = action == Action::Stop;
    let cut = if busy == 0 { String::new() } else { format!("{busy} {is} mid-turn and will be interrupted. ") };
    Ask {
        title,
        lead: format!("{n} will {}", if stop { "end" } else { "restart" }),
        note: cut + if stop { "Conversations are kept: reopen a worktree to pick up where it left off." } else { "Sessions reopen by themselves and keep their conversations." },
        confirm,
        danger: stop,
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Btn {
    Cancel,
    Confirm,
}

struct Row {
    name: String,
    word: String,
    dot: Rgb,
}

struct Dlg {
    ask: Ask,
    rows: Vec<Row>,
    scale: f32,
    dark: bool,
    fonts: Vec<(Font, HFONT)>,
    hits: Vec<(Btn, Rf)>,
    hover: Option<Btn>,
    focus: Btn,
    /// show the focus ring only once the keyboard is used
    keys: bool,
    answer: Option<bool>,
}

thread_local! {
    static DLG: RefCell<Option<Dlg>> = const { RefCell::new(None) };
}

fn with<R>(f: impl FnOnce(&mut Dlg) -> R) -> Option<R> {
    DLG.with(|d| d.try_borrow_mut().ok()?.as_mut().map(f))
}

/// Ask before `action` touches the sessions in `hosted`. True = go ahead.
pub fn confirm(owner: HWND, action: Action, hosted: &[Worktree]) -> bool {
    if hosted.is_empty() {
        return true;
    }
    if DLG.with(|d| d.borrow().is_some()) {
        return false; // already asking
    }
    unsafe {
        let hwnd = create(owner, action, hosted);
        if hwnd.is_null() {
            DLG.with(|d| d.borrow_mut().take());
            return false;
        }
        if !owner.is_null() {
            EnableWindow(owner, 0);
        }
        ShowWindow(hwnd, SW_SHOW);
        SetForegroundWindow(hwnd);
        let mut m: MSG = std::mem::zeroed();
        while with(|d| d.answer.is_none()) == Some(true) {
            match GetMessageW(&mut m, std::ptr::null_mut(), 0, 0) {
                0 => {
                    PostQuitMessage(m.wParam as i32); // the tray is quitting: let its own loop see it
                    break;
                }
                -1 => break,
                _ => {
                    TranslateMessage(&m);
                    DispatchMessageW(&m);
                }
            }
        }
        // before the dialog goes, or Windows activates some other app
        if !owner.is_null() {
            EnableWindow(owner, 1);
        }
        DestroyWindow(hwnd);
        finish()
    }
}

/// Drop the dialog's state. → the answer; closed without one = no
fn finish() -> bool {
    let Some(d) = DLG.with(|d| d.borrow_mut().take()) else { return false };
    for (_, h) in d.fonts {
        unsafe { DeleteObject(h) };
    }
    d.answer == Some(true)
}

/// The dialog, sized and centered on the owner's screen, not shown yet.
unsafe fn create(owner: HWND, action: Action, hosted: &[Worktree]) -> HWND {
    let busy = |w: &&Worktree| w.status == Status::Working;
    let mut order: Vec<&Worktree> = hosted.iter().collect();
    order.sort_by_key(|w| !busy(w));
    let rows = order
        .iter()
        .map(|w| Row { name: if w.kind == WorktreeKind::Dev { "Assistant".into() } else { w.id.clone() }, word: status_word(w), dot: status_color(w.status) })
        .collect();
    let ask = wording(action, hosted.len(), order.iter().filter(|w| busy(w)).count());

    let hinst = GetModuleHandleW(std::ptr::null());
    let class = sys::wide(CLASS);
    let wc = WNDCLASSW { style: CS_DROPSHADOW, lpfnWndProc: Some(wndproc), hInstance: hinst, hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW), lpszClassName: class.as_ptr(), ..std::mem::zeroed() };
    RegisterClassW(&wc);
    // nothing in the window is a control, so a screen reader gets the whole message from its title
    let title = sys::wide(&format!("{} {}. {}", ask.title, ask.lead, ask.note));

    let mut pt = POINT { x: 0, y: 0 };
    let mon = if owner.is_null() {
        GetCursorPos(&mut pt);
        MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST)
    } else {
        MonitorFromWindow(owner, MONITOR_DEFAULTTONEAREST)
    };
    let mut mi: MONITORINFO = std::mem::zeroed();
    mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
    GetMonitorInfoW(mon, &mut mi);
    let work = mi.rcWork;

    let hwnd = CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_TOPMOST, class.as_ptr(), title.as_ptr(), WS_POPUP, work.left, work.top, 10, 10, owner, std::ptr::null_mut(), hinst, std::ptr::null());
    if hwnd.is_null() {
        return hwnd;
    }
    let dark = !light_theme();
    let (round, mode) = (DWMWCP_ROUND, dark as i32);
    DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE as u32, &round as *const _ as *const _, 4);
    DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE as u32, &mode as *const _ as *const _, 4);
    DLG.with(|d| *d.borrow_mut() = Some(Dlg { ask, rows, scale: 1.0, dark, fonts: vec![], hits: vec![], hover: None, focus: Btn::Cancel, keys: false, answer: None }));
    let (w, h) = rescale(hwnd, GetDpiForWindow(hwnd));
    SetWindowPos(hwnd, HWND_TOPMOST, (work.left + work.right - w) / 2, (work.top + work.bottom - h) / 2, w, h, SWP_NOACTIVATE);
    hwnd
}

/// Fonts for this DPI. → the window size it needs
fn rescale(hwnd: HWND, dpi: u32) -> (i32, i32) {
    with(|d| {
        for (_, h) in d.fonts.drain(..) {
            unsafe { DeleteObject(h) };
        }
        d.scale = dpi.max(96) as f32 / 96.0;
        d.fonts = make_fonts(d.scale, pick_face("Segoe UI Variable Text", "Segoe UI"), pick_face("Segoe Fluent Icons", "Segoe MDL2 Assets"));
        let height = layout(hwnd, d).1;
        ((WIDTH * d.scale).round() as i32, (height * d.scale).round() as i32)
    })
    .unwrap_or((10, 10))
}

/// Text size in DIP, wrapped at `width`.
fn measure(hwnd: HWND, d: &Dlg, font: Font, s: &str, width: f32, flags: u32) -> (f32, f32) {
    unsafe {
        let dc = GetDC(hwnd);
        let old = SelectObject(dc, font_in(&d.fonts, font));
        let mut r = RECT { left: 0, top: 0, right: (width * d.scale) as i32, bottom: 0 };
        let w = sys::wide(s);
        DrawTextW(dc, w.as_ptr(), (w.len() - 1) as i32, &mut r, flags | DT_CALCRECT);
        SelectObject(dc, old);
        ReleaseDC(hwnd, dc);
        (r.right as f32 / d.scale, r.bottom as f32 / d.scale)
    }
}

/// Everything to draw, and the height. Also records where the buttons are.
fn layout(hwnd: HWND, d: &mut Dlg) -> (Vec<Op>, f32) {
    let t = theme(d.dark);
    let right = WIDTH - PAD;
    let mut ops = vec![];
    let line = |ops: &mut Vec<Op>, r: Rf, s: &str, font: Font, c: Rgb, flags: u32| {
        ops.push(Op::Text { r, s: s.into(), font, c, flags: flags | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX, clip: false });
    };
    let round = |ops: &mut Vec<Op>, r: Rf, rad: f32, c: Rgb| ops.push(Op::Round { x0: r.0, y0: r.1, x1: r.2, y1: r.3, r: rad, c, clip: false });

    let mut y = 18.0;
    line(&mut ops, rect(PAD, y, right, y + 20.0), d.ask.title, Font::Title, t.text, DT_LEFT);
    y += 20.0 + 4.0;
    line(&mut ops, rect(PAD, y, right, y + 18.0), &d.ask.lead, Font::Body, t.muted, DT_LEFT);
    y += 18.0 + 10.0;

    let shown = if d.rows.len() > MAX_ROWS { MAX_ROWS - 1 } else { d.rows.len() };
    let lines = shown + (d.rows.len() > shown) as usize;
    let list_h = lines as f32 * ROW_H + 8.0;
    round(&mut ops, rect(PAD, y, right, y + list_h), 6.0, t.border);
    round(&mut ops, rect(PAD + 1.0, y + 1.0, right - 1.0, y + list_h - 1.0), 5.0, t.field);
    let mut ry = y + 4.0;
    for r in &d.rows[..shown] {
        let ww = measure(hwnd, d, Font::Small, &r.word, WIDTH, DT_SINGLELINE | DT_NOPREFIX).0;
        round(&mut ops, rect(PAD + 12.0, ry + ROW_H / 2.0 - 3.5, PAD + 19.0, ry + ROW_H / 2.0 + 3.5), 3.5, r.dot);
        line(&mut ops, rect(PAD + 28.0, ry, right - 12.0 - ww - 10.0, ry + ROW_H), &r.name, Font::Body, t.text, DT_LEFT | DT_END_ELLIPSIS);
        line(&mut ops, rect(right - 12.0 - ww - 2.0, ry, right - 12.0, ry + ROW_H), &r.word, Font::Small, t.muted, DT_RIGHT);
        ry += ROW_H;
    }
    if d.rows.len() > shown {
        line(&mut ops, rect(PAD + 28.0, ry, right - 12.0, ry + ROW_H), &format!("and {} more", d.rows.len() - shown), Font::Small, t.muted, DT_LEFT);
    }
    y += list_h + 12.0;

    let nh = measure(hwnd, d, Font::Body, &d.ask.note, right - PAD, NOTE_FLAGS).1;
    ops.push(Op::Text { r: rect(PAD, y, right, y + nh + 1.0), s: d.ask.note.clone(), font: Font::Body, c: t.muted, flags: NOTE_FLAGS, clip: false });
    y += nh + 20.0;

    let mut x = right;
    let mut hits = vec![];
    for (btn, label) in [(Btn::Cancel, "Cancel"), (Btn::Confirm, d.ask.confirm)] {
        let w = (measure(hwnd, d, Font::Body, label, WIDTH, DT_SINGLELINE | DT_NOPREFIX).0 + 32.0).max(84.0);
        let r = rect(x - w, y, x, y + BTN_H);
        let hover = d.hover == Some(btn);
        let (fill, fg) = match btn {
            Btn::Cancel => (if hover { t.button_hover } else { t.button }, t.text),
            Btn::Confirm if d.ask.danger => (if hover { RED_HOVER } else { RED }, Rgb(0xff, 0xff, 0xff)),
            Btn::Confirm => (if hover { Rgb(t.accent.0.saturating_add(18), t.accent.1.saturating_add(18), t.accent.2.saturating_add(18)) } else { t.accent }, t.on_accent),
        };
        if d.keys && d.focus == btn {
            round(&mut ops, rect(r.0 - 3.0, r.1 - 3.0, r.2 + 3.0, r.3 + 3.0), 7.0, t.text);
            round(&mut ops, rect(r.0 - 1.5, r.1 - 1.5, r.2 + 1.5, r.3 + 1.5), 5.5, t.bg);
        }
        if btn == Btn::Cancel {
            round(&mut ops, r, 4.0, t.border);
            round(&mut ops, rect(r.0 + 1.0, r.1 + 1.0, r.2 - 1.0, r.3 - 1.0), 3.0, fill);
        } else {
            round(&mut ops, r, 4.0, fill);
        }
        line(&mut ops, r, label, Font::Body, fg, DT_CENTER);
        hits.push((btn, r));
        x -= w + 8.0;
    }
    d.hits = hits;
    (ops, y + BTN_H + PAD)
}

unsafe fn paint_to(hwnd: HWND, dc: HDC) {
    let mut cr: RECT = std::mem::zeroed();
    GetClientRect(hwnd, &mut cr);
    with(|d| {
        let ops = layout(hwnd, d).0;
        draw(dc, cr.right.max(1), cr.bottom.max(1), d.scale, theme(d.dark).bg, (0, 0), &ops, &d.fonts);
    });
}

fn button_at(d: &Dlg, x: i32, y: i32) -> Option<Btn> {
    let (x, y) = (x as f32 / d.scale, y as f32 / d.scale);
    d.hits.iter().find(|(_, r)| x >= r.0 && x < r.2 && y >= r.1 && y < r.3).map(|(b, _)| *b)
}

fn key(d: &mut Dlg, vk: u16) {
    match vk {
        VK_ESCAPE => d.answer = Some(false),
        VK_RETURN | VK_SPACE => d.answer = Some(d.focus == Btn::Confirm),
        VK_TAB | VK_LEFT | VK_RIGHT => {
            // the first press on Tab moves too: Cancel is where Enter already goes
            d.keys = true;
            d.focus = match vk {
                VK_LEFT => Btn::Confirm,
                VK_RIGHT => Btn::Cancel,
                _ if d.focus == Btn::Cancel => Btn::Confirm,
                _ => Btn::Cancel,
            };
        }
        _ => {}
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let dc = BeginPaint(hwnd, &mut ps);
            paint_to(hwnd, dc);
            EndPaint(hwnd, &ps);
            0
        }
        WM_PRINTCLIENT => {
            paint_to(hwnd, wp as HDC);
            0
        }
        WM_ERASEBKGND => 1,
        // everything but the buttons drags the window
        WM_NCHITTEST => {
            let (x, y) = xy(lp);
            let mut p = POINT { x, y };
            ScreenToClient(hwnd, &mut p);
            if with(|d| button_at(d, p.x, p.y).is_some()) == Some(true) { HTCLIENT as LRESULT } else { HTCAPTION as LRESULT }
        }
        WM_DPICHANGED => {
            let (w, h) = rescale(hwnd, (wp & 0xffff) as u32);
            let to = &*(lp as *const RECT);
            SetWindowPos(hwnd, std::ptr::null_mut(), to.left, to.top, w, h, SWP_NOACTIVATE | SWP_NOZORDER);
            InvalidateRect(hwnd, std::ptr::null(), 0);
            0
        }
        WM_KEYDOWN => {
            with(|d| key(d, wp as u16));
            InvalidateRect(hwnd, std::ptr::null(), 0);
            0
        }
        WM_MOUSEMOVE | WM_MOUSELEAVE => {
            let (x, y) = xy(lp);
            let changed = with(|d| {
                let h = if msg == WM_MOUSEMOVE { button_at(d, x, y) } else { None };
                std::mem::replace(&mut d.hover, h) != h
            });
            if msg == WM_MOUSEMOVE {
                let mut tme = TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
                TrackMouseEvent(&mut tme);
            }
            if changed == Some(true) {
                InvalidateRect(hwnd, std::ptr::null(), 0);
            }
            0
        }
        WM_LBUTTONUP => {
            let (x, y) = xy(lp);
            with(|d| {
                if let Some(b) = button_at(d, x, y) {
                    d.answer = Some(b == Btn::Confirm);
                }
            });
            0
        }
        WM_CLOSE => {
            with(|d| d.answer = Some(false));
            0
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(id: &str, status: Status) -> Worktree {
        Worktree { id: id.into(), status, live: true, hosted: true, ..Default::default() }
    }

    #[test]
    fn says_what_happens_to_the_sessions() {
        let a = wording(Action::Stop, 1, 0);
        assert_eq!((a.lead.as_str(), a.danger), ("1 running session will end", true));
        assert!(!a.note.contains("mid-turn"));
        let a = wording(Action::Restart, 3, 2);
        assert_eq!((a.lead.as_str(), a.danger), ("3 running sessions will restart", false));
        assert!(a.note.starts_with("2 are mid-turn and will be interrupted. Sessions reopen by themselves"), "{}", a.note);
    }

    #[test]
    fn nothing_running_needs_no_question() {
        assert!(confirm(std::ptr::null_mut(), Action::Stop, &[]));
    }

    /// Open the dialog hidden, send it `msgs`, → its answer.
    fn answer(msgs: &[(u32, WPARAM)]) -> bool {
        unsafe {
            let h = create(std::ptr::null_mut(), Action::Stop, &[session("app/feat/a", Status::Working)]);
            assert!(!h.is_null());
            for (m, wp) in msgs {
                SendMessageW(h, *m, *wp, 0);
            }
            DestroyWindow(h);
            finish()
        }
    }

    #[test]
    fn only_an_explicit_yes_goes_ahead() {
        let k = |vk: u16| (WM_KEYDOWN, vk as WPARAM);
        assert!(!answer(&[]));
        assert!(!answer(&[k(VK_RETURN)]), "Enter alone cancels");
        assert!(!answer(&[k(VK_TAB), k(VK_ESCAPE)]));
        assert!(!answer(&[(WM_CLOSE, 0)]));
        assert!(!answer(&[k(VK_TAB), k(VK_TAB), k(VK_RETURN)]));
        assert!(answer(&[k(VK_TAB), k(VK_RETURN)]));
        assert!(answer(&[k(VK_LEFT), k(VK_SPACE)]));
    }

    #[test]
    fn clicks_land_on_the_buttons() {
        unsafe {
            let h = create(std::ptr::null_mut(), Action::Update, &[session("app/feat/a", Status::Input)]);
            let at = |b: Btn| with(|d| d.hits.iter().find(|(k, _)| *k == b).map(|(_, r)| ((((r.1 + r.3) / 2.0 * d.scale) as isize) << 16) | ((r.0 + r.2) / 2.0 * d.scale) as isize).unwrap()).unwrap();
            SendMessageW(h, WM_LBUTTONUP, 0, 5 << 16 | 5);
            assert_eq!(with(|d| d.answer), Some(None), "beside the buttons");
            SendMessageW(h, WM_LBUTTONUP, 0, at(Btn::Confirm));
            assert_eq!(with(|d| d.answer), Some(Some(true)));
            SendMessageW(h, WM_LBUTTONUP, 0, at(Btn::Cancel));
            assert_eq!(with(|d| d.answer), Some(Some(false)));
            DestroyWindow(h);
            finish();
        }
    }
}
