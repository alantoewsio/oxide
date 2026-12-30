//! Windows 11 style popup menus: icon row, submenus, keyboard control, and
//! entries that can arrive late from a slow extension without blocking.
use crate::gfx::*;
use crate::theme::Theme;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

pub type Act = Rc<dyn Fn()>;
pub type Sub = Rc<dyn Fn() -> Vec<Item>>;
pub type LateItem = Box<dyn FnOnce() -> Item + Send>;

#[derive(Clone, Default)]
pub enum Icon {
    #[default]
    None,
    Glyph(char),
    Image(Rc<Image>),
}
#[derive(Clone, Copy, PartialEq, Default)]
pub enum Check {
    #[default]
    None,
    Off,
    Dot,
    Tick,
}
#[derive(Clone, Default)]
pub struct Item {
    pub text: String,
    pub accel: &'static str,
    pub icon: Icon,
    pub disabled: bool,
    pub check: Check,
    /// Marks the place where late entries with the same tag are inserted.
    pub tag: u32,
    /// Order among late entries that share a tag.
    pub seq: u32,
    pub act: Option<Act>,
    pub sub: Option<Sub>,
    pub sep: bool,
}
impl Item {
    pub fn new(text: impl Into<String>, glyph: char, act: impl Fn() + 'static) -> Item {
        let icon = if glyph == '\0' { Icon::None } else { Icon::Glyph(glyph) };
        Item { text: text.into(), icon, act: Some(Rc::new(act)), ..Default::default() }
    }
    pub fn submenu(text: impl Into<String>, glyph: char, f: impl Fn() -> Vec<Item> + 'static) -> Item {
        let icon = if glyph == '\0' { Icon::None } else { Icon::Glyph(glyph) };
        Item { text: text.into(), icon, sub: Some(Rc::new(f)), ..Default::default() }
    }
    pub fn sep() -> Item {
        Item { sep: true, ..Default::default() }
    }
    pub fn accel(mut self, a: &'static str) -> Item {
        self.accel = a;
        self
    }
    pub fn enabled(mut self, on: bool) -> Item {
        self.disabled = !on;
        self
    }
    pub fn radio(mut self, on: bool) -> Item {
        self.check = if on { Check::Dot } else { Check::Off };
        self
    }
    pub fn tick(mut self, on: bool) -> Item {
        self.check = if on { Check::Tick } else { Check::Off };
        self
    }
    pub fn mark(mut self) -> Item {
        self.seq = MARK;
        self
    }
    pub fn tag(mut self, t: u32) -> Item {
        self.tag = t;
        self
    }
}

#[derive(Default)]
pub struct Menu {
    pub top: Vec<Item>,
    pub items: Vec<Item>,
    pub late: Option<Receiver<LateItem>>,
    /// Keep the menu clear of this screen rectangle (a toolbar button).
    pub under: Option<RECT>,
    pub min_width: f32,
}

const PAD: f32 = 4.0;
const ROW: f32 = 32.0;
const SEP: f32 = 9.0;
const TOP: f32 = 60.0;
const TOP_W: f32 = 65.0;
/// `seq` of the entry that late entries with the same tag go in front of.
pub const MARK: u32 = u32::MAX;

struct Level {
    hwnd: HWND,
    top: Vec<Item>,
    items: Vec<Item>,
    hot: Option<usize>,
    scale: f32,
    size: (f32, f32),
    checks: bool,
    scroll: f32,
    min_w: f32,
}
impl Level {
    fn get(&self, i: usize) -> Option<&Item> {
        if i < self.top.len() { self.top.get(i) } else { self.items.get(i - self.top.len()) }
    }
    fn count(&self) -> usize {
        self.top.len() + self.items.len()
    }
    fn usable(&self, i: usize) -> bool {
        self.get(i).is_some_and(|x| !x.sep && !x.disabled)
    }
    fn rect(&self, i: usize) -> R {
        let t = self.top.len();
        if i < t {
            return R::new(PAD + TOP_W * i as f32, PAD, TOP_W, TOP - 8.0);
        }
        let mut y = if t > 0 { TOP + PAD } else { PAD } - self.scroll;
        for it in &self.items[..i - t] {
            y += if it.sep { SEP } else { ROW };
        }
        R::new(PAD, y, self.size.0 - 2.0 * PAD, if self.items[i - t].sep { SEP } else { ROW })
    }
    fn hit(&self, x: f32, y: f32) -> Option<usize> {
        let t = self.top.len();
        (0..self.count()).find(|&i| self.rect(i).has(x, y) && (i < t || t == 0 || y >= TOP))
    }
    fn full_height(&self) -> f32 {
        let body: f32 = self.items.iter().map(|i| if i.sep { SEP } else { ROW }).sum();
        body + 2.0 * PAD + if self.top.is_empty() { 0.0 } else { TOP }
    }
    fn measure(&mut self, g: &Gfx) {
        self.checks = self.items.iter().any(|i| i.check != Check::None);
        let icons = self.items.iter().any(|i| !matches!(i.icon, Icon::None));
        let lead = 14.0 + if self.checks { 24.0 } else { 0.0 } + if icons { 28.0 } else { 0.0 };
        let w = self
            .items
            .iter()
            .map(|i| {
                let a = if i.accel.is_empty() { 0.0 } else { g.text_width(i.accel, Font::Small) + 24.0 };
                lead + g.text_width(&i.text, Font::Body) + a + if i.sub.is_some() { 32.0 } else { 0.0 } + 24.0
            })
            .fold(self.min_w.max(self.top.len() as f32 * TOP_W), f32::max);
        self.size = (w.min(440.0) + 2.0 * PAD, self.full_height());
    }
}

struct State {
    levels: Vec<Level>,
    gfx: Rc<Gfx>,
    theme: Theme,
}
thread_local! {
    static ST: RefCell<Option<State>> = const { RefCell::new(None) };
    static DISMISS: Cell<bool> = const { Cell::new(false) };
}

/// Closes any open menu, for example when the owner loses activation.
pub fn dismiss() {
    DISMISS.set(true);
}
pub fn is_open() -> bool {
    ST.with(|s| s.try_borrow().map(|s| s.is_some()).unwrap_or(true))
}

/// One entry as the accessibility tree sees it.
pub struct Seen {
    pub name: String,
    pub rect: RECT,
    pub index: usize,
    pub enabled: bool,
    pub checked: bool,
}
pub fn snapshot(h: HWND) -> Vec<Seen> {
    ST.with(|s| {
        let Ok(s) = s.try_borrow() else { return vec![] };
        let Some(l) = s.as_ref().and_then(|s| s.levels.iter().find(|l| l.hwnd == h)) else { return vec![] };
        let mut wr = RECT::default();
        let _ = unsafe { GetWindowRect(h, &mut wr) };
        (0..l.count())
            .filter_map(|i| {
                let it = l.get(i)?;
                if it.sep {
                    return None;
                }
                let r = l.rect(i).px(l.scale);
                Some(Seen {
                    name: it.text.replace('&', ""),
                    rect: RECT { left: r.left + wr.left, right: r.right + wr.left, top: r.top + wr.top, bottom: r.bottom + wr.top },
                    index: i,
                    enabled: !it.disabled,
                    checked: matches!(it.check, Check::Dot | Check::Tick),
                })
            })
            .collect()
    })
}
/// Posted by the accessibility tree to choose entry `wParam`.
pub const WM_PICK: u32 = WM_APP + 90;

fn draw(p: &Painter, l: &Level, t: &Theme) {
    let (w, h) = l.size;
    p.fill(R::new(0.0, 0.0, w, h), t.menu);
    let n = l.top.len();
    let lead = PAD + 10.0 + if l.checks { 24.0 } else { 0.0 };
    let icons = l.items.iter().any(|i| !matches!(i.icon, Icon::None));
    for i in n..l.count() {
        let it = &l.items[i - n];
        let r = l.rect(i);
        if r.y + r.h < 0.0 || r.y > h {
            continue;
        }
        if it.sep {
            p.fill(R::new(0.0, r.y + 4.0, w, 1.0), t.menu_line);
            continue;
        }
        let c = if it.disabled { t.disabled } else { t.text };
        if l.hot == Some(i) && !it.disabled {
            p.round(R::new(r.x, r.y + 1.0, r.w, r.h - 2.0), 4.0, t.hover);
        }
        let mark = R::new(PAD + 6.0, r.y, 20.0, r.h);
        match it.check {
            Check::Dot => p.round(R::new(mark.x + 8.0, r.y + r.h / 2.0 - 2.0, 4.0, 4.0), 2.0, c),
            Check::Tick => p.glyph_small('\u{E73E}', mark, c),
            _ => {}
        }
        let ic = R::new(lead, r.y + 8.0, 16.0, 16.0);
        match &it.icon {
            Icon::Glyph(g) => p.glyph(*g, R::new(ic.x - 4.0, r.y, 24.0, r.h), c),
            Icon::Image(m) => p.image(m, ic, if it.disabled { 0.4 } else { 1.0 }),
            Icon::None => {}
        }
        let tx = lead + if icons { 28.0 } else { 0.0 };
        let right = if it.sub.is_some() { 32.0 } else { 14.0 };
        let aw = if it.accel.is_empty() { 0.0 } else { p.g.text_width(it.accel, Font::Small) };
        p.text(&it.text.replace('&', ""), R::new(tx, r.y, w - tx - right - aw, r.h), Font::Body, c, false);
        if aw > 0.0 {
            p.text(it.accel, R::new(w - right - aw - 2.0, r.y, aw + 4.0, r.h), Font::Small, t.dim, false);
        }
        if it.sub.is_some() {
            p.glyph_small('\u{E76C}', R::new(w - 32.0, r.y, 24.0, r.h), t.dim);
        }
    }
    if n > 0 {
        p.fill(R::new(0.0, 0.0, w, TOP), t.menu);
        for (i, it) in l.top.iter().enumerate() {
            let r = l.rect(i);
            let c = if it.disabled { t.disabled } else { t.text };
            if l.hot == Some(i) && !it.disabled {
                p.round(R::new(r.x + 2.0, r.y, r.w - 4.0, r.h), 4.0, t.hover);
            }
            if let Icon::Glyph(g) = it.icon {
                p.glyph(g, R::new(r.x, r.y + 4.0, r.w, 24.0), c);
            }
            p.text(&it.text, R::new(r.x, r.y + 28.0, r.w, 18.0), Font::Small, c, true);
        }
        p.fill(R::new(0.0, TOP - 1.0, w, 1.0), t.menu_line);
    }
}

unsafe extern "system" fn wndproc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        match m {
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(h, &mut ps);
                ST.with(|s| {
                    if let Ok(s) = s.try_borrow()
                        && let Some(s) = &*s
                        && let Some(l) = s.levels.iter().find(|l| l.hwnd == h)
                    {
                        let _ = s.gfx.paint(dc, R::new(0.0, 0.0, l.size.0, l.size.1), l.scale, |p| draw(p, l, &s.theme));
                    }
                });
                let _ = EndPaint(h, &ps);
                LRESULT(0)
            }
            WM_ERASEBKGND => LRESULT(1),
            WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
            WM_GETOBJECT => match crate::uia::get_object(h, w, l, crate::uia::Of::Menu) {
                Some(r) => r,
                None => DefWindowProcW(h, m, w, l),
            },
            _ => DefWindowProcW(h, m, w, l),
        }
    }
}

fn work_area(p: POINT) -> RECT {
    let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    unsafe {
        let _ = GetMonitorInfoW(MonitorFromPoint(p, MONITOR_DEFAULTTONEAREST), &mut mi);
    }
    mi.rcWork
}

/// Places a level next to `anchor`: below or above it for a first level,
/// beside it for a submenu.
fn place(l: &mut Level, anchor: RECT, side: bool) {
    let wa = work_area(POINT { x: anchor.left, y: anchor.top });
    let max = (wa.bottom - wa.top) as f32 / l.scale - 8.0;
    l.size.1 = l.full_height().min(max);
    let (w, h) = ((l.size.0 * l.scale).round() as i32, (l.size.1 * l.scale).round() as i32);
    let (mut x, mut y);
    if side {
        x = anchor.right - 4;
        y = anchor.top - (PAD * l.scale) as i32;
        if x + w > wa.right {
            x = anchor.left - w + 4;
        }
    } else {
        x = anchor.left;
        y = anchor.bottom;
        if y + h > wa.bottom && anchor.top - h >= wa.top {
            y = anchor.top - h;
        }
    }
    x = x.min(wa.right - w).max(wa.left);
    y = y.min(wa.bottom - h).max(wa.top);
    unsafe {
        let _ = SetWindowPos(l.hwnd, Some(HWND_TOPMOST), x, y, w, h, SWP_NOACTIVATE | SWP_SHOWWINDOW);
    }
}

fn open(owner: HWND, top: Vec<Item>, items: Vec<Item>, anchor: RECT, side: bool, scale: f32, min_w: f32) {
    unsafe {
        let inst = GetModuleHandleW(None).unwrap_or_default();
        let class = w!("OxideMenu");
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_DROPSHADOW,
            lpfnWndProc: Some(wndproc),
            hInstance: inst.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: class,
            ..Default::default()
        };
        RegisterClassExW(&wc);
        let ex = WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE;
        let Ok(hwnd) = CreateWindowExW(ex, class, w!("Menu"), WS_POPUP, 0, 0, 10, 10, Some(owner), None, Some(inst.into()), None) else {
            return;
        };
        let round = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &round as *const _ as _, 4);
        // No borrow may be held while placing: SetWindowPos sends messages.
        let mut l = Level { hwnd, top, items, hot: None, scale, size: (0.0, 0.0), checks: false, scroll: 0.0, min_w };
        if let Some((g, t)) = with(|s| (s.gfx.clone(), s.theme)) {
            t.apply_window(hwnd);
            l.measure(&g);
        }
        place(&mut l, anchor, side);
        with(|s| s.levels.push(l));
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
}

fn close_to(n: usize) {
    let gone: Vec<HWND> =
        with(|s| if s.levels.len() > n { s.levels.drain(n..).map(|l| l.hwnd).collect() } else { vec![] }).unwrap_or_default();
    for h in gone {
        unsafe {
            let _ = DestroyWindow(h);
        }
    }
}

fn with<T>(f: impl FnOnce(&mut State) -> T) -> Option<T> {
    ST.with(|s| s.borrow_mut().as_mut().map(f))
}

fn set_hot(lv: usize, hot: Option<usize>) {
    let h = with(|s| {
        let l = s.levels.get_mut(lv)?;
        if l.hot == hot {
            return None;
        }
        l.hot = hot;
        if let Some(i) = hot
            && i >= l.top.len()
        {
            let r = l.rect(i);
            let head = if l.top.is_empty() { 0.0 } else { TOP };
            if r.y < head {
                l.scroll -= head - r.y + PAD;
            } else if r.y + r.h > l.size.1 {
                l.scroll += r.y + r.h - l.size.1 + PAD;
            }
            l.scroll = l.scroll.clamp(0.0, (l.full_height() - l.size.1).max(0.0));
        }
        Some(l.hwnd)
    });
    if let Some(Some(h)) = h {
        unsafe {
            let _ = InvalidateRect(Some(h), None, false);
        }
    }
}

fn step(lv: usize, d: isize) {
    let n = with(|s| {
        let l = s.levels.get(lv)?;
        let c = l.count() as isize;
        let mut i = l.hot.map(|h| h as isize).unwrap_or(if d > 0 { -1 } else { c });
        for _ in 0..c {
            i = (i + d).rem_euclid(c);
            if l.usable(i as usize) {
                return Some(i as usize);
            }
        }
        None
    });
    if let Some(Some(i)) = n {
        set_hot(lv, Some(i));
    }
}

/// Opens item `i`'s submenu, or returns its action.
fn activate(owner: HWND, lv: usize, i: usize, keyboard: bool) -> Option<Act> {
    let (act, sub, rc, scale) = with(|s| {
        let l = s.levels.get(lv)?;
        if !l.usable(i) {
            return None;
        }
        let it = l.get(i)?;
        let mut wr = RECT::default();
        unsafe {
            let _ = GetWindowRect(l.hwnd, &mut wr);
        }
        let r = l.rect(i).px(l.scale);
        let rc = RECT { left: wr.left + r.left, right: wr.left + r.right, top: wr.top + r.top, bottom: wr.top + r.bottom };
        Some((it.act.clone(), it.sub.clone(), rc, l.scale))
    })??;
    if let Some(sub) = sub {
        close_to(lv + 1);
        let mut items = sub();
        if items.is_empty() {
            items.push(Item { text: "(Empty)".into(), disabled: true, ..Default::default() });
        }
        open(owner, vec![], items, rc, true, scale, 120.0);
        set_hot(lv, Some(i));
        if keyboard {
            step(lv + 1, 1);
        }
        return None;
    }
    act
}

/// Shows a menu and runs the chosen action after it has closed.
pub fn show(gfx: &Rc<Gfx>, theme: Theme, owner: HWND, menu: Menu, at: POINT, keyboard: bool) {
    if is_open() {
        return;
    }
    DISMISS.set(false);
    ST.with(|s| *s.borrow_mut() = Some(State { levels: vec![], gfx: gfx.clone(), theme }));
    let scale = unsafe { GetDpiForWindow(owner) } as f32 / 96.0;
    let anchor = menu.under.unwrap_or(RECT { left: at.x, top: at.y, right: at.x, bottom: at.y });
    open(owner, menu.top, menu.items, anchor, false, scale, menu.min_width.max(120.0));
    let act = run(owner, menu.late, anchor, keyboard);
    close_to(0);
    ST.with(|s| *s.borrow_mut() = None);
    if let Some(a) = act {
        a();
    }
}

/// The level and entry under a screen point.
fn find(pt: POINT) -> Option<(usize, Option<usize>)> {
    with(|s| {
        for (n, l) in s.levels.iter().enumerate().rev() {
            let mut wr = RECT::default();
            unsafe {
                let _ = GetWindowRect(l.hwnd, &mut wr);
            }
            if pt.x >= wr.left && pt.x < wr.right && pt.y >= wr.top && pt.y < wr.bottom {
                let (x, y) = ((pt.x - wr.left) as f32 / l.scale, (pt.y - wr.top) as f32 / l.scale);
                return Some((n, l.hit(x, y)));
            }
        }
        None
    })?
}

fn run(owner: HWND, late: Option<Receiver<LateItem>>, anchor: RECT, keyboard: bool) -> Option<Act> {
    let root = with(|s| s.levels.first().map(|l| l.hwnd))??;
    if keyboard {
        step(0, 1);
    }
    let mut hover: Option<(usize, usize, Instant)> = None;
    let mut last = POINT { x: i32::MIN, y: 0 };
    unsafe {
        let _ = GetCursorPos(&mut last);
        SetCapture(root);
        SetTimer(Some(root), 1, 30, None);
    }
    let depth = || with(|s| s.levels.len()).unwrap_or(0);
    let mut msg = MSG::default();
    let result = loop {
        if DISMISS.get() || depth() == 0 {
            break None;
        }
        unsafe {
            if !GetMessageW(&mut msg, None, 0, 0).as_bool() {
                PostQuitMessage(msg.wParam.0 as i32);
                break None;
            }
        }
        match msg.message {
            WM_MOUSEMOVE => {
                // A window appearing under a still cursor also sends a move.
                if msg.pt == last {
                    continue;
                }
                last = msg.pt;
                match find(msg.pt) {
                    Some((lv, hit)) => {
                        set_hot(lv, hit);
                        match hit {
                            Some(i) if hover.map(|h| (h.0, h.1)) != Some((lv, i)) => {
                                hover = Some((lv, i, Instant::now() + Duration::from_millis(180)))
                            }
                            None => hover = None,
                            _ => {}
                        }
                    }
                    None => {
                        set_hot(depth() - 1, None);
                        hover = None;
                    }
                }
            }
            WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_NCLBUTTONDOWN | WM_NCRBUTTONDOWN => {
                if find(msg.pt).is_none() {
                    break None;
                }
            }
            WM_LBUTTONUP | WM_RBUTTONUP => {
                if let Some((lv, Some(i))) = find(msg.pt) {
                    hover = None;
                    if let Some(a) = activate(owner, lv, i, false) {
                        break Some(a);
                    }
                }
            }
            WM_PICK => {
                let lv = with(|s| s.levels.iter().position(|l| l.hwnd == msg.hwnd)).flatten();
                if let Some(lv) = lv
                    && let Some(a) = activate(owner, lv, msg.wParam.0, false)
                {
                    break Some(a);
                }
            }
            WM_MOUSEWHEEL => {
                let d = (msg.wParam.0 >> 16) as i16 as f32 / 120.0 * 48.0;
                if let Some((lv, _)) = find(msg.pt) {
                    let h = with(|s| {
                        let l = &mut s.levels[lv];
                        l.scroll = (l.scroll - d).clamp(0.0, (l.full_height() - l.size.1).max(0.0));
                        l.hwnd
                    });
                    unsafe {
                        let _ = InvalidateRect(h, None, false);
                    }
                }
            }
            WM_TIMER if msg.hwnd == root => {
                if let Some((lv, i, t)) = hover
                    && Instant::now() >= t
                {
                    hover = None;
                    let has_sub = with(|s| s.levels.get(lv).and_then(|l| l.get(i)).is_some_and(|x| x.sub.is_some()));
                    if has_sub == Some(true) {
                        activate(owner, lv, i, false);
                    } else {
                        close_to(lv + 1);
                    }
                }
                let mut changed = false;
                while let Some(Ok(make)) = late.as_ref().map(|r| r.try_recv()) {
                    let it = make();
                    changed |= with(|s| insert_late(&mut s.levels[0], it)).unwrap_or(false);
                }
                if changed {
                    // Entries moved, so a pending hover no longer fits.
                    hover = None;
                    grow(anchor);
                }
            }
            WM_KEYDOWN | WM_SYSKEYDOWN => {
                let lv = depth() - 1;
                let (hot, ntop) = with(|s| (s.levels[lv].hot, s.levels[lv].top.len())).unwrap_or((None, 0));
                match VIRTUAL_KEY(msg.wParam.0 as u16) {
                    VK_ESCAPE if lv > 0 => close_to(lv),
                    VK_ESCAPE | VK_MENU | VK_F10 => break None,
                    VK_DOWN if hot.is_some_and(|h| h < ntop) => {
                        set_hot(lv, Some(ntop - 1));
                        step(lv, 1)
                    }
                    VK_DOWN | VK_TAB => step(lv, 1),
                    VK_UP => step(lv, -1),
                    VK_LEFT if hot.is_some_and(|h| h < ntop) => step(lv, -1),
                    VK_RIGHT if hot.is_some_and(|h| h + 1 < ntop) => step(lv, 1),
                    VK_LEFT if lv > 0 => close_to(lv),
                    VK_RIGHT => {
                        if let Some(h) = hot
                            && with(|s| s.levels[lv].get(h).is_some_and(|i| i.sub.is_some())) == Some(true)
                        {
                            activate(owner, lv, h, true);
                        }
                    }
                    VK_RETURN | VK_SPACE => {
                        if let Some(h) = hot
                            && let Some(a) = activate(owner, lv, h, true)
                        {
                            break Some(a);
                        }
                    }
                    k => {
                        let ch = (k.0 as u8 as char).to_ascii_lowercase();
                        let hits: Vec<usize> = with(|s| {
                            let l = &s.levels[lv];
                            (0..l.count()).filter(|&i| l.usable(i) && l.get(i).is_some_and(|x| mnemonic(&x.text) == Some(ch))).collect()
                        })
                        .unwrap_or_default();
                        if hits.len() == 1 {
                            if let Some(a) = activate(owner, lv, hits[0], true) {
                                break Some(a);
                            }
                        } else if let Some(&n) = hits.iter().find(|&&i| Some(i) > hot).or(hits.first()) {
                            set_hot(lv, Some(n));
                        }
                    }
                }
            }
            WM_KEYUP | WM_SYSKEYUP | WM_CHAR | WM_SYSCHAR => {}
            _ => unsafe {
                DispatchMessageW(&msg);
            },
        }
    };
    unsafe {
        let _ = KillTimer(Some(root), 1);
        let _ = ReleaseCapture();
    }
    result
}

fn mnemonic(s: &str) -> Option<char> {
    let c = match s.find('&') {
        Some(i) => s[i + 1..].chars().next(),
        None => s.chars().next(),
    };
    c.map(|c| c.to_ascii_lowercase())
}

fn insert_late(l: &mut Level, it: Item) -> bool {
    let Some(mark) = l.items.iter().position(|x| x.tag == it.tag && x.seq == MARK) else { return false };
    let late = |x: &Item| x.tag == it.tag && !x.sep;
    // The first entry of a group that ends in a separator also opens it with one.
    let first = l.items[mark].sep && !(mark > 0 && late(&l.items[mark - 1]));
    let mut at = mark;
    while at > 0 && late(&l.items[at - 1]) && l.items[at - 1].seq > it.seq {
        at -= 1;
    }
    let new = if first { vec![Item::sep(), it] } else { vec![it] };
    if let Some(h) = l.hot
        && h >= l.top.len() + at
    {
        l.hot = Some(h + new.len());
    }
    l.items.splice(at..at, new);
    true
}

/// Re-measures the first level after late entries arrived. It keeps its top
/// left corner unless it would run off the screen.
fn grow(anchor: RECT) {
    let info = with(|s| {
        let g = s.gfx.clone();
        let l = &mut s.levels[0];
        let old = l.size.0;
        l.measure(&g);
        l.size.0 = l.size.0.max(old);
        // `place` needs a level without a borrow, because it sends messages.
        Level { hwnd: l.hwnd, top: l.top.clone(), items: l.items.clone(), hot: l.hot, scale: l.scale, size: l.size, checks: l.checks, scroll: l.scroll, min_w: l.min_w }
    });
    if let Some(mut l) = info {
        place(&mut l, anchor, false);
        with(|s| s.levels[0].size = l.size);
        unsafe {
            let _ = InvalidateRect(Some(l.hwnd), None, false);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn level(items: Vec<Item>) -> Level {
        Level { hwnd: HWND::default(), top: vec![], items, hot: None, scale: 1.0, size: (200.0, 200.0), checks: false, scroll: 0.0, min_w: 0.0 }
    }
    #[test]
    fn late_items_keep_order_and_selection() {
        let mut l = level(vec![Item::new("a", '\0', || {}), Item::sep().tag(7).mark(), Item::new("z", '\0', || {})]);
        l.hot = Some(2);
        for seq in [3, 1, 2] {
            assert!(insert_late(&mut l, Item { text: seq.to_string(), seq, tag: 7, ..Default::default() }));
        }
        let t: Vec<_> = l.items.iter().map(|i| i.text.as_str()).collect();
        assert_eq!(t, ["a", "", "1", "2", "3", "", "z"]);
        assert_eq!(l.get(l.hot.unwrap()).unwrap().text, "z");
        assert!(!insert_late(&mut l, Item { tag: 99, ..Default::default() }));
    }
    #[test]
    fn mnemonics() {
        assert_eq!(mnemonic("Rena&me"), Some('m'));
        assert_eq!(mnemonic("Open"), Some('o'));
    }
    #[test]
    fn separators_are_not_usable() {
        let l = level(vec![Item::sep(), Item::new("a", '\0', || {})]);
        assert!(!l.usable(0) && l.usable(1) && !l.usable(9));
    }
}
