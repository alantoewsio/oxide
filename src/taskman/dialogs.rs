//! One modal window for every question Task Manager and extracting ask: text, fields,
//! check boxes, a table of facts and buttons, in Oxide's own style.
use crate::gfx::*;
use crate::term::page::colors;
use crate::window::App;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::EM_SETSEL;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

pub type Facts = Rc<dyn Fn() -> Vec<Vec<String>>>;

#[derive(Default)]
pub struct Form {
    pub title: String,
    /// The question, in larger letters.
    pub head: String,
    pub text: String,
    /// Label, value, and whether it is a password.
    pub edits: Vec<(String, String, bool)>,
    pub checks: Vec<(String, bool)>,
    /// The first check switches all the others.
    pub all: bool,
    /// The first button works only once the first check is set.
    pub gate: bool,
    /// Some check has to be set.
    pub some: bool,
    /// Rows of text in columns, read again every second.
    pub facts: Option<Facts>,
    pub buttons: Vec<String>,
    /// Pressing this button opens a file picker that fills the first field.
    pub browse: Option<usize>,
    pub width: f32,
}
#[derive(Default, Debug)]
pub struct Answer {
    pub button: Option<usize>,
    pub edits: Vec<String>,
    pub checks: Vec<bool>,
}

const ROW: f32 = 30.0;
const LIST: f32 = 320.0;
#[derive(Clone, Copy, PartialEq, Debug)]
enum At {
    Check(usize),
    Button(usize),
}
struct Dlg {
    hwnd: Cell<HWND>,
    app: &'static App,
    f: Form,
    checks: RefCell<Vec<bool>>,
    edits: RefCell<Vec<HWND>>,
    spots: RefCell<Vec<(R, At)>>,
    lines: Vec<String>,
    hot: Cell<Option<At>>,
    /// Keyboard position: fields, then checks, then buttons.
    focus: Cell<usize>,
    keys: Cell<bool>,
    scroll: Cell<f32>,
    done: Cell<bool>,
    button: Cell<Option<usize>>,
    brush: Cell<HBRUSH>,
}
thread_local! {
    static DLG: RefCell<Option<Rc<Dlg>>> = const { RefCell::new(None) };
}
fn dlg() -> Option<Rc<Dlg>> {
    DLG.with(|d| d.borrow().clone())
}
pub fn is_open() -> bool {
    dlg().is_some()
}

/// A question with buttons; true if the first one was chosen.
pub fn confirm(app: &'static App, head: &str, text: &str, yes: &str) -> bool {
    ask(app, Form { title: "Task Manager".into(), head: head.into(), text: text.into(), buttons: vec![yes.into(), "Cancel".into()], ..Default::default() }).button == Some(0)
}
pub fn tell(app: &'static App, head: &str, text: &str) {
    ask(app, Form { title: "Task Manager".into(), head: head.into(), text: text.into(), buttons: vec!["OK".into()], ..Default::default() });
}

/// Breaks text into lines no wider than `w`.
pub fn wrap(g: &Gfx, s: &str, w: f32) -> Vec<String> {
    let mut v = vec![];
    for para in s.lines() {
        let mut line = String::new();
        for word in para.split(' ') {
            let next = if line.is_empty() { word.to_string() } else { format!("{line} {word}") };
            if !line.is_empty() && g.text_width(&next, Font::Body) > w {
                v.push(std::mem::replace(&mut line, word.to_string()));
            } else {
                line = next;
            }
        }
        v.push(line);
    }
    v
}

impl Dlg {
    fn scale(&self) -> f32 {
        unsafe { GetDpiForWindow(self.hwnd.get()).max(96) as f32 / 96.0 }
    }
    fn list_h(&self) -> f32 {
        (self.f.checks.len() as f32 * ROW).min(LIST)
    }
    fn facts_h(&self) -> f32 {
        self.f.facts.as_ref().map_or(0.0, |f| (f().len() as f32 * 24.0 + 12.0).min(560.0))
    }
    /// Tops of the text, the fields, the checks, the facts and the buttons.
    fn tops(&self) -> [f32; 6] {
        let text = if self.f.head.is_empty() { 20.0 } else { 20.0 + 24.0 * self.heads().len() as f32 + 8.0 };
        let edits = text + if self.f.text.is_empty() { 0.0 } else { self.lines.len() as f32 * 19.0 + 14.0 };
        let checks = edits + self.f.edits.iter().map(|e| if e.0.is_empty() { 44.0 } else { 64.0 }).sum::<f32>();
        let facts = checks + if self.f.checks.is_empty() { 0.0 } else { self.list_h() + 14.0 };
        let buttons = facts + if self.f.facts.is_some() { self.facts_h() + 12.0 } else { 0.0 };
        [text, edits, checks, facts, buttons + 6.0, buttons + 6.0 + 32.0 + 20.0]
    }
    fn heads(&self) -> Vec<String> {
        // Subtitle letters are a little wider than the body's.
        if self.f.head.is_empty() { vec![] } else { wrap(&self.app.gfx, &self.f.head, (self.f.width - 48.0) / 1.2) }
    }
    fn enabled(&self, b: usize) -> bool {
        let c = self.checks.borrow();
        b > 0 || !(self.f.gate && !c.first().copied().unwrap_or(true) || self.f.some && !c.iter().any(|c| *c))
    }
    fn stops(&self) -> usize {
        self.f.edits.len() + self.f.checks.len() + self.f.buttons.len()
    }
    fn at_focus(&self) -> Option<At> {
        let i = self.focus.get().checked_sub(self.f.edits.len())?;
        Some(if i < self.f.checks.len() { At::Check(i) } else { At::Button(i - self.f.checks.len()) })
    }
    fn repaint(&self) {
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd.get()), None, false);
        }
    }
    fn paint(&self, dc: HDC) {
        let t = self.app.theme.get();
        let (bg, card, line) = colors(&t);
        let w = self.f.width;
        let tops = self.tops();
        let mut spots = vec![];
        let ring = |p: &Painter, r: R| p.outline(R::new(r.x - 2.0, r.y - 2.0, r.w + 4.0, r.h + 4.0), 5.0, t.text, 2.0);
        let focus = self.at_focus().filter(|_| self.keys.get());
        let r = self.app.gfx.paint(dc, R::new(0.0, 0.0, w, tops[5]), self.scale(), |p| {
            p.fill(R::new(0.0, 0.0, w, tops[5]), card);
            for (i, l) in self.heads().iter().enumerate() {
                p.text(l, R::new(24.0, 18.0 + i as f32 * 24.0, w - 48.0, 24.0), Font::Subtitle, t.text, false);
            }
            if !self.f.text.is_empty() {
                for (i, l) in self.lines.iter().enumerate() {
                    p.text(l, R::new(24.0, tops[0] + i as f32 * 19.0, w - 48.0, 19.0), Font::Body, t.text, false);
                }
            }
            let mut y = tops[1];
            for (l, ..) in &self.f.edits {
                if !l.is_empty() {
                    p.text(l, R::new(24.0, y, w - 48.0, 18.0), Font::Body, t.text, false);
                    y += 20.0;
                }
                let r = R::new(24.0, y, w - 48.0, 32.0);
                p.round(r, 4.0, t.field);
                p.outline(r, 4.0, t.line, 1.0);
                p.fill(R::new(r.x + 1.0, r.y + r.h - 2.0, r.w - 2.0, 1.0), t.dim);
                y += 44.0;
            }
            if !self.f.checks.is_empty() {
                let area = R::new(20.0, tops[2], w - 40.0, self.list_h());
                let on = self.checks.borrow();
                p.clip(area, || {
                    for (i, (label, _)) in self.f.checks.iter().enumerate() {
                        let r = R::new(area.x, area.y + i as f32 * ROW - self.scroll.get(), area.w - 10.0, ROW);
                        if r.y + r.h <= area.y || r.y >= area.y + area.h {
                            continue;
                        }
                        spots.push((r, At::Check(i)));
                        let b = R::new(r.x + 6.0, r.y + 6.0, 18.0, 18.0);
                        if self.hot.get() == Some(At::Check(i)) {
                            p.round(R::new(r.x, r.y + 1.0, r.w, r.h - 2.0), 4.0, t.hover);
                        }
                        if on[i] {
                            p.round(b, 4.0, t.accent);
                            p.glyph_small('\u{E73E}', b, on_accent(t.dark));
                        } else {
                            p.outline(b, 4.0, t.dim, 1.0);
                        }
                        if focus == Some(At::Check(i)) {
                            ring(p, b);
                        }
                        p.text(label, R::new(b.x + 28.0, r.y, r.w - 40.0, r.h), Font::Body, t.text, false);
                    }
                });
                let all = self.f.checks.len() as f32 * ROW;
                if all > area.h {
                    let h = area.h * area.h / all;
                    p.round(R::new(area.x + area.w - 5.0, area.y + self.scroll.get() / all * area.h, 3.0, h), 1.5, t.dim);
                }
            }
            if let Some(f) = &self.f.facts {
                let area = R::new(20.0, tops[3], w - 40.0, self.facts_h());
                p.round(area, 6.0, bg);
                p.clip(area, || {
                    for (i, row) in f().iter().enumerate() {
                        let first = 230.0f32.min(area.w * 0.45);
                        let cw = (area.w - 20.0 - first) / row.len().saturating_sub(1).max(1) as f32;
                        for (j, c) in row.iter().enumerate() {
                            let x = area.x + 10.0 + if j == 0 { 0.0 } else { first + (j - 1) as f32 * cw };
                            let cell = R::new(x, area.y + 6.0 + i as f32 * 24.0, if row.len() == 1 { area.w - 20.0 } else if j == 0 { first - 8.0 } else { cw - 8.0 }, 24.0);
                            p.text(c, cell, if i == 0 && row.len() > 1 { Font::Bold } else { Font::Body }, if j == 0 && row.len() > 1 { t.dim } else { t.text }, false);
                        }
                    }
                });
            }
            p.fill(R::new(0.0, tops[4] - 4.0, w, tops[5]), bg);
            p.fill(R::new(0.0, tops[4] - 4.0, w, 1.0), line);
            let mut x = w - 24.0;
            for (i, b) in self.f.buttons.iter().enumerate().rev() {
                let bw = (self.app.gfx.text_width(b, Font::Body) + 32.0).max(104.0);
                x -= bw;
                let r = R::new(x, tops[4] + 8.0, bw, 32.0);
                x -= 8.0;
                let en = self.enabled(i);
                let hot = self.hot.get() == Some(At::Button(i)) && en;
                if i == 0 && en {
                    p.round(r, 4.0, t.accent);
                    if hot {
                        p.round(r, 4.0, t.hover);
                    }
                    p.text(b, r, Font::Body, on_accent(t.dark), true);
                } else {
                    p.round(r, 4.0, card);
                    if hot {
                        p.round(r, 4.0, t.hover);
                    }
                    p.outline(r, 4.0, t.line, 1.0);
                    p.text(b, r, Font::Body, if en { t.text } else { t.disabled }, true);
                }
                if focus == Some(At::Button(i)) {
                    ring(p, r);
                }
                spots.push((r, At::Button(i)));
            }
        });
        if let Err(e) = r {
            crate::session::log(&format!("dialog paint: {e}"));
        }
        *self.spots.borrow_mut() = spots;
    }
    fn hit(&self, x: f32, y: f32) -> Option<At> {
        self.spots.borrow().iter().find(|s| s.0.has(x, y)).map(|s| s.1)
    }
    fn press(&self, a: At) {
        match a {
            At::Check(i) => {
                let mut c = self.checks.borrow_mut();
                c[i] = !c[i];
                if self.f.all {
                    if i == 0 {
                        let v = c[0];
                        c.iter_mut().for_each(|x| *x = v);
                    } else {
                        c[0] = c[1..].iter().all(|x| *x);
                    }
                }
            }
            At::Button(i) if self.f.browse == Some(i) => {
                if let Some(p) = pick(self.hwnd.get())
                    && let Some(e) = self.edits.borrow().first()
                {
                    unsafe {
                        let _ = SetWindowTextW(*e, &HSTRING::from(if p.contains(' ') { format!("\"{p}\"") } else { p }));
                    }
                }
            }
            At::Button(i) if self.enabled(i) => {
                self.button.set(Some(i));
                self.done.set(true);
            }
            At::Button(_) => {}
        }
        self.repaint();
    }
    fn go(&self, i: usize) {
        self.focus.set(i);
        self.keys.set(true);
        unsafe {
            let e = self.edits.borrow().get(i).copied();
            let _ = SetFocus(Some(e.unwrap_or(self.hwnd.get())));
            if let Some(e) = e {
                SendMessageW(e, EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(-1)));
            }
        }
        if let Some(At::Check(c)) = self.at_focus() {
            let (top, h) = (c as f32 * ROW, self.list_h());
            self.scroll.set(self.scroll.get().min(top).max(top + ROW - h));
        }
        self.repaint();
    }
    /// Keys a dialog is expected to know, wherever the focus is.
    fn key(&self, k: VIRTUAL_KEY) -> bool {
        let n = self.stops();
        let (i, edits) = (self.focus.get(), self.f.edits.len());
        let step = |d: usize| self.go((i + d) % n);
        match k {
            VK_ESCAPE => self.done.set(true),
            VK_RETURN => match self.at_focus() {
                Some(At::Button(b)) => self.press(At::Button(b)),
                _ => self.press(At::Button(0)),
            },
            VK_TAB if unsafe { GetKeyState(VK_SHIFT.0 as i32) } < 0 => match i.checked_sub(edits) {
                // The checks are one stop, as in a list.
                Some(c) if c > 0 && c < self.f.checks.len() => self.go(edits),
                _ => step(n - 1),
            },
            VK_TAB => match i.checked_sub(edits) {
                Some(c) if c < self.f.checks.len() => self.go(edits + self.f.checks.len()),
                _ => step(1),
            },
            VK_DOWN | VK_RIGHT if i >= edits => step(1),
            VK_UP | VK_LEFT if i >= edits => step(n - 1),
            VK_SPACE => match self.at_focus() {
                Some(a) => self.press(a),
                None => return false,
            },
            _ => return false,
        }
        true
    }
}
pub fn on_accent(dark: bool) -> C {
    if dark { C(0xff000000) } else { C(0xffffffff) }
}

/// Shows the form over the window and waits for the answer.
pub fn ask(app: &'static App, mut f: Form) -> Answer {
    if is_open() {
        return Answer::default();
    }
    crate::menu::dismiss();
    if f.width == 0.0 {
        f.width = 460.0;
    }
    let owner = app.hwnd();
    let lines = wrap(&app.gfx, &f.text, f.width - 48.0);
    let checks = f.checks.iter().map(|c| c.1).collect();
    let d = Rc::new(Dlg {
        hwnd: Cell::new(HWND::default()),
        app,
        lines,
        checks: RefCell::new(checks),
        edits: Default::default(),
        spots: Default::default(),
        hot: Cell::new(None),
        focus: Cell::new(0),
        keys: Cell::new(false),
        scroll: Cell::new(0.0),
        done: Cell::new(false),
        button: Cell::new(None),
        brush: Cell::new(HBRUSH::default()),
        f,
    });
    unsafe {
        let Ok(inst) = GetModuleHandleW(None) else { return Answer::default() };
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wndproc),
            hInstance: inst.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: w!("OxideTaskDialog"),
            ..Default::default()
        };
        RegisterClassExW(&wc);
        d.hwnd.set(owner);
        let s = d.scale();
        let style = WS_POPUP | WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN;
        let mut rc = RECT { left: 0, top: 0, right: (d.f.width * s).round() as i32, bottom: (d.tops()[5] * s).round() as i32 };
        let _ = AdjustWindowRectExForDpi(&mut rc, style, false, WS_EX_DLGMODALFRAME, (s * 96.0) as u32);
        let (w, h) = (rc.right - rc.left, rc.bottom - rc.top);
        let mut o = RECT::default();
        let _ = GetWindowRect(owner, &mut o);
        let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(MonitorFromWindow(owner, MONITOR_DEFAULTTONEAREST), &mut mi);
        let wa = mi.rcWork;
        let x = ((o.left + o.right - w) / 2).min(wa.right - w).max(wa.left);
        let y = ((o.top + o.bottom - h) / 2).min(wa.bottom - h).max(wa.top);
        let title = HSTRING::from(d.f.title.as_str());
        let Ok(hwnd) = CreateWindowExW(WS_EX_DLGMODALFRAME, w!("OxideTaskDialog"), &title, style, x, y, w, h, Some(owner), None, Some(inst.into()), None) else { return Answer::default() };
        d.hwnd.set(hwnd);
        DLG.with(|x| *x.borrow_mut() = Some(d.clone()));
        let t = app.theme.get();
        t.apply_window(hwnd);
        d.brush.set(CreateSolidBrush(t.field.colorref()));
        let mut top = d.tops()[1];
        for (label, value, secret) in &d.f.edits {
            if !label.is_empty() {
                top += 20.0;
            }
            let r = R::new(34.0, top + 7.0, d.f.width - 68.0, 19.0).px(s);
            let st = WS_CHILD | WS_VISIBLE | WINDOW_STYLE(ES_AUTOHSCROLL as u32 | if *secret { ES_PASSWORD as u32 } else { 0 });
            if let Ok(e) = CreateWindowExW(Default::default(), w!("EDIT"), &HSTRING::from(value.as_str()), st, r.left, r.top, r.right - r.left, r.bottom - r.top, Some(hwnd), None, None, None) {
                SendMessageW(e, WM_SETFONT, Some(WPARAM(app.ui_font().0 as usize)), None);
                t.apply_control(e);
                if d.edits.borrow().is_empty() {
                    let _ = SHAutoComplete(e, SHACF_DEFAULT);
                }
                d.edits.borrow_mut().push(e);
            }
            top += 44.0;
        }
        if d.f.facts.is_some() {
            SetTimer(Some(hwnd), 1, 1000, None);
        }
        let _ = EnableWindow(owner, false);
        let _ = ShowWindow(hwnd, SW_SHOW);
        // Questions start on their first button, forms on their first field.
        d.go(if d.f.edits.is_empty() && !d.f.checks.is_empty() && !d.f.gate && d.f.buttons.len() > 1 { 0 } else if d.f.edits.is_empty() { d.f.checks.len() + if d.f.gate { 1 } else { 0 } } else { 0 });
        d.keys.set(false);
        let mut m = MSG::default();
        while !d.done.get() && IsWindow(Some(hwnd)).as_bool() {
            match GetMessageW(&mut m, None, 0, 0).0 {
                0 => {
                    // The app is closing: leave the message for its own loop.
                    PostQuitMessage(m.wParam.0 as i32);
                    break;
                }
                -1 => break,
                _ => {}
            }
            let mine = m.hwnd == hwnd || IsChild(hwnd, m.hwnd).as_bool();
            if mine && m.message == WM_KEYDOWN && d.key(VIRTUAL_KEY(m.wParam.0 as u16)) {
                continue;
            }
            if mine && m.message == WM_CHAR && matches!(m.wParam.0, 13 | 27 | 9) {
                continue;
            }
            let _ = TranslateMessage(&m);
            DispatchMessageW(&m);
        }
        let edits = d
            .edits
            .borrow()
            .iter()
            .map(|e| {
                let mut b = vec![0u16; GetWindowTextLengthW(*e) as usize + 1];
                let n = GetWindowTextW(*e, &mut b) as usize;
                String::from_utf16_lossy(&b[..n])
            })
            .collect();
        // Enabled first, or another program's window would come forward.
        let _ = EnableWindow(owner, true);
        let _ = DestroyWindow(hwnd);
        DLG.with(|x| *x.borrow_mut() = None);
        let _ = DeleteObject(d.brush.get().into());
        app.focus_soon();
        let checks = d.checks.borrow().clone();
        Answer { button: d.button.get(), edits, checks }
    }
}

fn pick(owner: HWND) -> Option<String> {
    use windows::Win32::System::Com::*;
    use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
    unsafe {
        let d: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let _ = d.SetTitle(w!("Browse"));
        let _ = d.SetFileTypes(&[COMDLG_FILTERSPEC { pszName: w!("Programs"), pszSpec: w!("*.exe;*.pif;*.com;*.bat;*.cmd") }, COMDLG_FILTERSPEC { pszName: w!("All files"), pszSpec: w!("*.*") }]);
        d.Show(Some(owner)).ok()?;
        d.GetResult().ok()?.GetDisplayName(SIGDN_FILESYSPATH).ok().map(crate::shell::take)
    }
}

unsafe extern "system" fn wndproc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        let Some(d) = dlg().filter(|d| d.hwnd.get() == h) else { return DefWindowProcW(h, m, w, l) };
        let s = d.scale();
        let pos = || ((l.0 & 0xffff) as i16 as f32 / s, (l.0 >> 16 & 0xffff) as i16 as f32 / s);
        match m {
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(h, &mut ps);
                d.paint(dc);
                let _ = EndPaint(h, &ps);
            }
            WM_ERASEBKGND => return LRESULT(1),
            WM_TIMER => d.repaint(),
            WM_CLOSE => d.done.set(true),
            WM_MOUSEMOVE => {
                let (x, y) = pos();
                let a = d.hit(x, y);
                if a != d.hot.get() {
                    d.hot.set(a);
                    d.repaint();
                }
            }
            WM_LBUTTONUP => {
                let (x, y) = pos();
                if let Some(a) = d.hit(x, y) {
                    let n = d.f.edits.len();
                    d.focus.set(match a {
                        At::Check(i) => n + i,
                        At::Button(i) => n + d.f.checks.len() + i,
                    });
                    d.keys.set(false);
                    d.press(a);
                }
            }
            WM_MOUSEWHEEL => {
                let max = (d.f.checks.len() as f32 * ROW - d.list_h()).max(0.0);
                d.scroll.set((d.scroll.get() - (w.0 >> 16) as i16 as f32 / 120.0 * 60.0).clamp(0.0, max));
                d.repaint();
            }
            WM_COMMAND if (w.0 >> 16) as u32 == EN_SETFOCUS => {
                if let Some(i) = d.edits.borrow().iter().position(|e| e.0 as isize == l.0) {
                    d.focus.set(i);
                }
            }
            WM_CTLCOLOREDIT => {
                let t = d.app.theme.get();
                let dc = HDC(w.0 as _);
                SetTextColor(dc, t.text.colorref());
                SetBkColor(dc, t.field.colorref());
                return LRESULT(d.brush.get().0 as isize);
            }
            _ => return DefWindowProcW(h, m, w, l),
        }
        LRESULT(0)
    }
}
