//! The "Update Available" tab: the newest release, its notes, and the button
//! that installs it.
use super::notes::{self, Look};
use super::{Download, Release, VERSION};
use crate::gfx::*;
use crate::leave::{self, Why};
use crate::taskman::dialogs::{on_accent, wrap};
use crate::term::page::colors;
use crate::theme::Theme;
use crate::uia;
use crate::window::App;
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, LoadLibraryW};
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::Controls::RichEdit::*;
use windows::Win32::UI::Controls::*;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

const T_LOOK: usize = 1;
const PAD: f32 = 32.0;

/// The red of the tab: as it is, pointed at, and selected.
pub fn red(t: &Theme, hot: bool, on: bool) -> C {
    C(match (t.dark, on, hot) {
        (true, true, _) => 0xffa32222,
        (true, _, true) => 0xff991e1e,
        (true, ..) => 0xff8b1a1a,
        (false, true, _) => 0xffb80c19,
        (false, _, true) => 0xffc60d1b,
        (false, ..) => 0xffd90f1e,
    })
}
pub fn on_red(t: &Theme) -> C {
    C(if t.dark { 0xfff3f3f3 } else { 0xffffffff })
}

enum Phase {
    Ready,
    Downloading(Download),
    /// Downloaded; archives are still being extracted by this program.
    Extracting(PathBuf),
    Installing,
    Failed(String),
}
#[derive(Clone, Copy, PartialEq, Debug)]
enum At {
    Update,
    Cancel,
    Skip,
    GitHub,
}
const ALL: [At; 4] = [At::Update, At::Cancel, At::Skip, At::GitHub];
struct Spot {
    r: R,
    at: At,
    name: String,
    enabled: bool,
}

pub struct Page {
    app: &'static App,
    hwnd: Cell<HWND>,
    edit: Cell<HWND>,
    release: RefCell<Release>,
    phase: RefCell<Phase>,
    /// Said below the version, such as why nothing was installed.
    note: RefCell<String>,
    spots: RefCell<Vec<Spot>>,
    hot: Cell<Option<At>>,
    focus: Cell<Option<At>>,
    dpi: Cell<u32>,
}

thread_local! {
    static PAGE: RefCell<Weak<Page>> = const { RefCell::new(Weak::new()) };
}
fn page() -> Option<Rc<Page>> {
    PAGE.with(|p| p.borrow().upgrade())
}

impl Page {
    pub fn open(app: &'static App, parent: HWND, rc: RECT) -> Result<Rc<Page>> {
        let (hwnd, edit) = unsafe {
            let inst = GetModuleHandleW(None)?;
            let _ = LoadLibraryW(w!("Msftedit.dll"));
            let wc = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(wndproc),
                hInstance: inst.into(),
                hCursor: LoadCursorW(None, IDC_ARROW)?,
                lpszClassName: w!("OxideUpdate"),
                ..Default::default()
            };
            RegisterClassExW(&wc);
            let h = CreateWindowExW(Default::default(), w!("OxideUpdate"), w!("Update Available"), WS_CHILD | WS_CLIPCHILDREN | WS_CLIPSIBLINGS, rc.left, rc.top, rc.right - rc.left, rc.bottom - rc.top, Some(parent), None, Some(inst.into()), None)?;
            let style = WS_CHILD | WS_VISIBLE | WS_VSCROLL | WS_TABSTOP | WINDOW_STYLE((ES_MULTILINE | ES_AUTOVSCROLL | ES_READONLY) as u32);
            let e = CreateWindowExW(Default::default(), MSFTEDIT_CLASS, w!("Release notes"), style, 0, 0, 10, 10, Some(h), None, Some(inst.into()), None)?;
            SendMessageW(e, EM_SETEVENTMASK, None, Some(LPARAM(ENM_LINK as isize)));
            (h, e)
        };
        let p = Rc::new(Page {
            app,
            hwnd: Cell::new(hwnd),
            edit: Cell::new(edit),
            release: Default::default(),
            phase: RefCell::new(Phase::Ready),
            note: Default::default(),
            spots: Default::default(),
            hot: Cell::new(None),
            focus: Cell::new(None),
            dpi: Cell::new(0),
        });
        PAGE.with(|x| *x.borrow_mut() = Rc::downgrade(&p));
        p.layout();
        p.refresh();
        Ok(p)
    }
    pub fn hwnd(&self) -> HWND {
        self.hwnd.get()
    }
    pub fn destroy(&self) {
        // Ends a download with it.
        *self.phase.borrow_mut() = Phase::Ready;
        self.edit.set(HWND::default());
        unsafe {
            let _ = DestroyWindow(self.hwnd.replace(HWND::default()));
        }
    }
    pub fn focus_page(&self) {
        unsafe {
            if GetFocus() != self.edit.get() {
                let _ = SetFocus(Some(self.hwnd()));
            }
        }
    }
    /// A newer release may have been found. One that is being installed stays.
    pub fn refresh(&self) {
        if matches!(*self.phase.borrow(), Phase::Ready | Phase::Failed(_))
            && let Some(r) = super::available()
            && r != *self.release.borrow()
        {
            *self.release.borrow_mut() = r;
            *self.phase.borrow_mut() = Phase::Ready;
            self.note.borrow_mut().clear();
            self.fill();
        }
        self.repaint();
    }
    pub fn theme_changed(&self) {
        self.fill();
        self.repaint();
    }
    fn fill(&self) {
        let t = self.app.theme.get();
        let e = self.edit.get();
        let r = self.release.borrow();
        let look = Look { text: t.text.0 & 0xffffff, dim: t.dim.0 & 0xffffff, link: if t.dark { 0x62b8f5 } else { 0x005fb8 } };
        let md = if r.notes.trim().is_empty() { "This release has no notes." } else { &r.notes };
        let s = std::ffi::CString::new(notes::rtf(md, &look)).unwrap_or_default();
        t.apply_control(e);
        self.dpi.set(unsafe { GetDpiForWindow(self.hwnd()) });
        unsafe {
            SendMessageW(e, EM_SETBKGNDCOLOR, Some(WPARAM(0)), Some(LPARAM(colors(&t).1.colorref().0 as isize)));
            // EM_SETTEXTEX, unlike WM_SETTEXT, takes RTF of any length.
            let how = SETTEXTEX { flags: ST_DEFAULT, codepage: 0 };
            SendMessageW(e, EM_EXLIMITTEXT, None, Some(LPARAM(0x7FFF_FFFE)));
            SendMessageW(e, EM_SETTEXTEX, Some(WPARAM(&how as *const _ as usize)), Some(LPARAM(s.as_ptr() as isize)));
            SendMessageW(e, EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(0)));
        }
    }

    // ----- what the buttons do -----

    /// The Update button, here or on the About page.
    pub fn start(&self) {
        if !matches!(*self.phase.borrow(), Phase::Ready | Phase::Failed(_)) {
            return;
        }
        self.note.borrow_mut().clear();
        let r = Download::start(&self.release.borrow());
        *self.phase.borrow_mut() = match r {
            Ok(d) => Phase::Downloading(d),
            Err(e) => Phase::Failed(e),
        };
        self.look_soon();
        self.repaint();
    }
    fn look_soon(&self) {
        unsafe {
            SetTimer(Some(self.hwnd()), T_LOOK, 200, None);
        }
    }
    /// While something goes on: has it finished?
    fn look(self: &Rc<Self>) {
        let done = match &mut *self.phase.borrow_mut() {
            Phase::Downloading(d) => d.finished(),
            Phase::Extracting(p) => Some(Ok(p.clone())),
            _ => return,
        };
        match done {
            None => self.look_soon(),
            Some(Err(e)) => *self.phase.borrow_mut() = Phase::Failed(e),
            Some(Ok(setup)) => {
                // An extraction runs in a process of this program, whose file
                // is about to be replaced.
                if self.app.extracts().active() > 0 {
                    *self.phase.borrow_mut() = Phase::Extracting(setup);
                    self.look_soon();
                } else {
                    self.install(setup);
                }
            }
        }
        self.repaint();
    }
    fn install(self: &Rc<Self>, setup: PathBuf) {
        *self.phase.borrow_mut() = Phase::Ready;
        let (a, b) = (self.clone(), self.clone());
        let then = move || {
            *a.phase.borrow_mut() = Phase::Installing;
            a.repaint();
            unsafe {
                let _ = UpdateWindow(a.hwnd());
            }
            match super::install(&setup) {
                Ok(()) => true,
                Err(e) => {
                    *a.phase.borrow_mut() = Phase::Failed(e);
                    a.repaint();
                    false
                }
            }
        };
        let cancelled = move || {
            if matches!(*b.phase.borrow(), Phase::Failed(_)) {
                return;
            }
            *b.phase.borrow_mut() = Phase::Ready;
            *b.note.borrow_mut() = "The update wasn't installed.".into();
            b.repaint();
        };
        leave::begin(self.app, Why::Update, Some(Box::new(then)), Some(Box::new(cancelled)));
    }
    fn press(self: &Rc<Self>, at: At) {
        if !self.spots.borrow().iter().any(|s| s.at == at && s.enabled) {
            return;
        }
        match at {
            At::Update => self.start(),
            At::Cancel => {
                *self.phase.borrow_mut() = Phase::Ready;
                self.repaint();
            }
            At::Skip => super::skip(),
            At::GitHub => open(self.app, &self.release.borrow().page),
        }
    }

    // ----- painting -----

    fn scale(&self) -> f32 {
        unsafe { GetDpiForWindow(self.hwnd()).max(96) as f32 / 96.0 }
    }
    fn repaint(&self) {
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd()), None, false);
        }
    }
    fn paint(&self, dc: HDC) {
        let t = self.app.theme.get();
        let (bg, card, line) = colors(&t);
        let mut rc = RECT::default();
        unsafe {
            let _ = GetClientRect(self.hwnd(), &mut rc);
        }
        let s = self.scale();
        let (w, h) = (rc.right as f32 / s, rc.bottom as f32 / s);
        let r = self.release.borrow().clone();
        let phase = self.phase.borrow();
        // Big, at the top right.
        let (label, part) = match &*phase {
            Phase::Ready => ("Update".to_string(), None),
            Phase::Downloading(d) => {
                let p = d.progress();
                (format!("Downloading {:.0}%", p * 100.0), Some(p))
            }
            Phase::Extracting(_) => ("Waiting...".into(), Some(1.0)),
            Phase::Installing => ("Installing...".into(), Some(1.0)),
            Phase::Failed(_) => ("Retry".into(), None),
        };
        let big = R::new(w - PAD - 208.0, 24.0, 208.0, 56.0);
        let mut small: Vec<(At, &str)> = match &*phase {
            Phase::Ready => vec![(At::Skip, "Skip this version")],
            Phase::Downloading(_) | Phase::Extracting(_) => vec![(At::Cancel, "Cancel")],
            Phase::Installing => vec![],
            Phase::Failed(_) => vec![(At::GitHub, "Open on GitHub"), (At::Skip, "Skip this version")],
        };
        if w < 560.0 {
            small.truncate(1);
        }
        let mut spots = vec![Spot { r: big, at: At::Update, name: label.clone(), enabled: part.is_none() }];
        let mut x = w - PAD;
        for (at, name) in &small {
            let bw = self.app.gfx.text_width(name, Font::Body) + 28.0;
            x -= bw;
            spots.push(Spot { r: R::new(x, 90.0, bw, 30.0), at: *at, name: name.to_string(), enabled: true });
            x -= 8.0;
        }
        let tw = (big.x - PAD - 20.0).max(60.0);
        let mut said = vec![];
        let day = r.day().map(|d| format!(", released {d}")).unwrap_or_default();
        said.push((format!("You have version {VERSION}. The new version is {}{day}.", r.version), t.text));
        said.push(match &*phase {
            Phase::Failed(e) => (e.clone(), if t.dark { C(0xffff9ea1) } else { C(0xffb3261e) }),
            Phase::Extracting(_) => ("The update starts once the archives have been extracted.".into(), t.dim),
            _ if !self.note.borrow().is_empty() => (self.note.borrow().clone(), t.text),
            _ => ("Every Oxide window closes for the update, and opens again as you left it.".into(), t.dim),
        });
        let _ = self.app.gfx.paint(dc, R::new(0.0, 0.0, w, h), s, |p| {
            p.fill(R::new(0.0, 0.0, w, h), bg);
            p.text(&r.title, R::new(PAD, 18.0, tw, 44.0), Font::Title, t.text, false);
            let mut y = 64.0;
            for (text, c) in &said {
                for l in wrap(&self.app.gfx, text, tw).iter().take(2) {
                    if y < TOP - 18.0 {
                        p.text(l, R::new(PAD, y, tw, 19.0), Font::Body, *c, false);
                    }
                    y += 19.0;
                }
            }
            let ring = |r: R, at: At| {
                if self.focus.get() == Some(at) && unsafe { GetFocus() } == self.hwnd() {
                    p.outline(R::new(r.x - 3.0, r.y - 3.0, r.w + 6.0, r.h + 6.0), 8.0, t.text, 2.0);
                }
            };
            for s in &spots {
                if s.at == At::Update {
                    match part {
                        Some(v) => {
                            p.round(s.r, 6.0, t.field);
                            p.clip(R::new(s.r.x, s.r.y, s.r.w * v, s.r.h), || p.round(s.r, 6.0, t.accent.fade(0.45)));
                            p.outline(s.r, 6.0, t.line, 1.0);
                        }
                        None => {
                            p.round(s.r, 6.0, t.accent);
                            if self.hot.get() == Some(s.at) {
                                p.round(s.r, 6.0, t.hover);
                            }
                        }
                    }
                    p.text(&s.name, s.r, Font::Subtitle, if part.is_none() { on_accent(t.dark) } else { t.text }, true);
                } else {
                    p.round(s.r, 4.0, if self.hot.get() == Some(s.at) { t.press } else { t.field });
                    p.outline(s.r, 4.0, t.line, 1.0);
                    p.text(&s.name, s.r, Font::Body, t.text, true);
                }
                ring(s.r, s.at);
            }
            let n = notes_rect(w, h);
            p.round(n, 8.0, card);
            p.outline(n, 8.0, line, 1.0);
        });
        *self.spots.borrow_mut() = spots;
    }
    fn layout(&self) {
        let mut rc = RECT::default();
        unsafe {
            let _ = GetClientRect(self.hwnd(), &mut rc);
        }
        let s = self.scale();
        let n = notes_rect(rc.right as f32 / s, rc.bottom as f32 / s);
        let r = R::new(n.x + 20.0, n.y + 12.0, (n.w - 24.0).max(1.0), (n.h - 24.0).max(1.0)).px(s);
        unsafe {
            let _ = MoveWindow(self.edit.get(), r.left, r.top, r.right - r.left, r.bottom - r.top, true);
            if self.dpi.get() != GetDpiForWindow(self.hwnd()) {
                self.fill();
            }
        }
        self.repaint();
    }
    fn hit(&self, l: LPARAM) -> Option<At> {
        let s = self.scale();
        let (x, y) = ((l.0 & 0xffff) as i16 as f32 / s, (l.0 >> 16 & 0xffff) as i16 as f32 / s);
        self.spots.borrow().iter().find(|s| s.enabled && s.r.has(x, y)).map(|s| s.at)
    }
    /// Tab goes through the buttons and into the notes.
    fn step(&self, back: bool) {
        let all: Vec<At> = self.spots.borrow().iter().filter(|s| s.enabled).map(|s| s.at).collect();
        let on_notes = unsafe { GetFocus() } == self.edit.get();
        let i = if on_notes { Some(all.len()) } else { self.focus.get().and_then(|f| all.iter().position(|a| *a == f)) };
        let n = all.len() + 1;
        let to = match (i, back) {
            (None, false) => 0,
            (None, true) => n - 1,
            (Some(i), false) => (i + 1) % n,
            (Some(i), true) => (i + n - 1) % n,
        };
        self.focus.set(all.get(to).copied());
        unsafe {
            let _ = SetFocus(Some(if to == all.len() { self.edit.get() } else { self.hwnd() }));
        }
        self.repaint();
    }
    /// Keys the main window passes on before the notes get them.
    pub fn key(self: &Rc<Self>, k: VIRTUAL_KEY, shift: bool) -> bool {
        match k {
            VK_TAB => self.step(shift),
            VK_RETURN | VK_SPACE if unsafe { GetFocus() } == self.hwnd() => {
                if let Some(at) = self.focus.get() {
                    self.press(at);
                }
            }
            _ => return false,
        }
        true
    }
    /// The address of a link: RichEdit keeps it hidden in the text, in front
    /// of the words that show. Where those are the address itself, it drops
    /// the hidden one.
    fn address(&self, from: i32, to: i32) -> Option<String> {
        let shown = self.text(from, to);
        if notes::is_web(shown.trim()) {
            return Some(shown.trim().to_string());
        }
        let s = self.text((to - 4096).max(0), to);
        let u = s.rsplit_once("HYPERLINK \"")?.1;
        Some(u.split('"').next()?.to_string())
    }
    fn text(&self, from: i32, to: i32) -> String {
        let mut b = vec![0u16; (to - from).max(0) as usize + 1];
        let mut r = TEXTRANGEW { chrg: CHARRANGE { cpMin: from, cpMax: to }, lpstrText: PWSTR(b.as_mut_ptr()) };
        let n = unsafe { SendMessageW(self.edit.get(), EM_GETTEXTRANGE, None, Some(LPARAM(&mut r as *mut _ as isize))) }.0 as usize;
        String::from_utf16_lossy(&b[..n.min(b.len())])
    }
}
/// Where the notes begin.
const TOP: f32 = 140.0;
fn notes_rect(w: f32, h: f32) -> R {
    R::new(PAD, TOP, (w - 2.0 * PAD).max(1.0), (h - TOP - 24.0).max(1.0))
}
/// A web page in the browser.
pub fn open(app: &'static App, url: &str) {
    if notes::is_web(url) {
        crate::context::run(app.hwnd(), url, "", None);
    }
}

unsafe extern "system" fn wndproc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        let Some(p) = page().filter(|p| p.hwnd() == h) else { return DefWindowProcW(h, m, w, l) };
        match m {
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(h, &mut ps);
                p.paint(dc);
                let _ = EndPaint(h, &ps);
            }
            WM_ERASEBKGND => return LRESULT(1),
            WM_SIZE => p.layout(),
            WM_TIMER => {
                let _ = KillTimer(Some(h), w.0);
                p.look();
            }
            WM_MOUSEMOVE => {
                let mut t = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: h, dwHoverTime: 0 };
                let _ = TrackMouseEvent(&mut t);
                let now = p.hit(l);
                if p.hot.replace(now) != now {
                    p.repaint();
                }
            }
            WM_MOUSELEAVE => {
                p.hot.set(None);
                p.repaint();
            }
            WM_LBUTTONDOWN => {
                let _ = SetFocus(Some(h));
            }
            WM_LBUTTONUP => {
                if let Some(at) = p.hit(l) {
                    p.focus.set(None);
                    p.press(at);
                }
            }
            WM_SETFOCUS | WM_KILLFOCUS => p.repaint(),
            WM_NOTIFY => {
                let n = &*(l.0 as *const ENLINK);
                if n.nmhdr.code == EN_LINK && n.msg == WM_LBUTTONUP {
                    let r = std::ptr::read_unaligned(std::ptr::addr_of!(n.chrg));
                    if let Some(u) = p.address(r.cpMin, r.cpMax) {
                        open(p.app, &u);
                    }
                }
            }
            crate::window::WM_PRESS => {
                if let Some(at) = ALL.get(w.0.wrapping_sub(1)) {
                    p.press(*at);
                }
            }
            WM_GETOBJECT => return uia::get_object(h, w, l, uia::Of::Update).unwrap_or_else(|| DefWindowProcW(h, m, w, l)),
            _ => return DefWindowProcW(h, m, w, l),
        }
        LRESULT(0)
    }
}

/// What the accessibility tree reports.
pub fn elements() -> Vec<uia::El> {
    let Some(p) = page() else { return vec![] };
    let mut o = [POINT::default()];
    unsafe {
        MapWindowPoints(Some(p.hwnd()), None, &mut o);
    }
    let s = p.scale();
    let spots = p.spots.borrow();
    spots
        .iter()
        .map(|x| {
            let r = x.r.px(s);
            uia::El {
                name: x.name.clone(),
                key: ALL.iter().position(|a| *a == x.at).unwrap_or(0) + 1,
                kind: UIA_ButtonControlTypeId,
                rect: RECT { left: r.left + o[0].x, right: r.right + o[0].x, top: r.top + o[0].y, bottom: r.bottom + o[0].y },
                enabled: x.enabled,
                checked: false,
            }
        })
        .collect()
}
