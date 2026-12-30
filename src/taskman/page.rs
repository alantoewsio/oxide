//! The window of the Task Manager tab: the page list, the search box, the
//! command bar, the tables and all their menus.
use super::actions::{self, LiveDump, Svc};
use super::dialogs::{self, Form, ask, confirm, on_accent, tell};
use super::hw::Pc;
use super::lists::{self, AppUse, Source, Startup};
use super::perf::{self, Perf, Res, Spot};
use super::proc::{INTERRUPTS, Proc};
use super::table::*;
use super::view::*;
use super::{Ctl, News, Outbox, WM_NEWS, nt, period, sampler};
use crate::gfx::*;
use crate::menu::{self, Item, Menu};
use crate::settings as cfg;
use crate::shell::Pidl;
use crate::term::page::{Pg, colors};
use crate::window::App;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::sync::mpsc::Sender;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::*;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

const ROW: f32 = 30.0;
const STRIP: f32 = 52.0;
const BAR: f32 = 48.0;
const SEARCH_ID: usize = 1;
const NEED_ADMIN: &str = "You need administrator privileges to complete this task. Select 'Run as administrator' from the Navigation pane and try again.";

/// Everything a menu entry, command or key can do.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Do {
    RunTask,
    End,
    EndTree,
    Restart,
    Eco,
    ViewMenu,
    Expand,
    Collapse,
    SwitchTo,
    Front,
    Minimize,
    Maximize,
    Priority(usize),
    Affinity,
    WaitChain,
    Debug,
    Virtual,
    Dump,
    Kernel(bool),
    DumpSettings,
    OnTop,
    Details,
    Location,
    Search,
    Properties,
    Feedback,
    GoServices,
    Service(Svc),
    OpenServices,
    Connect,
    Disconnect,
    SignOff,
    Message,
    Accounts,
    Startup(bool),
    ClearHistory,
    Copy,
    Monitor,
    Grouping,
    ExpandAll,
    CollapseAll,
    Summary,
    Graphs,
    KernelTimes,
    NetDetails,
    Refresh,
    Admin,
    Settings,
    ResetFilter,
}
#[derive(Clone, Copy, PartialEq, Debug)]
enum Hit {
    Burger,
    Nav(Tp),
    Cmd(Do),
    Head(&'static str),
    Edge(&'static str),
    Row(usize),
    Chevron(usize),
    VBar,
    HBar,
    Perf(Spot),
}
#[derive(Clone, Copy, PartialEq)]
enum Drag {
    None,
    Edge(&'static str, f32, f32),
    Head(&'static str, f32, bool),
    V(f32, f32),
    H(f32, f32),
}

pub struct Page {
    hwnd: Cell<HWND>,
    app: &'static App,
    tp: Cell<Tp>,
    data: RefCell<Rc<Data>>,
    pc: RefCell<Rc<Pc>>,
    startup: RefCell<Option<Rc<Vec<Startup>>>>,
    bios: Cell<Option<f64>>,
    history: RefCell<Option<Rc<Vec<AppUse>>>>,
    tables: RefCell<HashMap<Tp, Table>>,
    perf: RefCell<Perf>,
    spots: RefCell<Vec<(R, Hit)>>,
    hot: Cell<Option<Hit>>,
    drag: Cell<Drag>,
    /// Where a dragged column would go.
    drop_at: Cell<Option<f32>>,
    edit: Cell<HWND>,
    brush: Cell<HBRUSH>,
    font: Cell<HFONT>,
    filter: RefCell<String>,
    typed: RefCell<(String, u64)>,
    tip: Cell<Option<Hit>>,
    admin: bool,
    /// An elevated copy is taking over, so this one no longer counts.
    leaving: Cell<bool>,
    out: Outbox,
    ctl: Sender<Ctl>,
}

thread_local! {
    static PAGE: RefCell<Weak<Page>> = const { RefCell::new(Weak::new()) };
}
fn page() -> Option<Rc<Page>> {
    PAGE.with(|p| p.borrow().upgrade()).filter(|p| !p.hwnd().is_invalid())
}
fn item(text: &str, d: Do) -> Item {
    glyphed(text, '\0', d)
}
fn glyphed(text: &str, g: char, d: Do) -> Item {
    Item::new(text, g, move || {
        if let Some(p) = page() {
            p.run(d);
        }
    })
}
fn plain(s: &str) -> String {
    s.replace('&', "&&")
}

impl Page {
    pub fn open(app: &'static App, tp: Tp, parent: HWND, rc: RECT) -> Result<Rc<Page>> {
        let (hwnd, edit) = unsafe {
            let inst = GetModuleHandleW(None)?;
            let wc = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                style: CS_DBLCLKS,
                lpfnWndProc: Some(wndproc),
                hInstance: inst.into(),
                hCursor: LoadCursorW(None, IDC_ARROW)?,
                lpszClassName: w!("OxideTaskManager"),
                ..Default::default()
            };
            RegisterClassExW(&wc);
            let style = WS_CHILD | WS_CLIPCHILDREN | WS_CLIPSIBLINGS;
            let h = CreateWindowExW(Default::default(), w!("OxideTaskManager"), w!("Task Manager"), style, rc.left, rc.top, rc.right - rc.left, rc.bottom - rc.top, Some(parent), None, Some(inst.into()), None)?;
            let st = WS_CHILD | WS_TABSTOP | WINDOW_STYLE(ES_AUTOHSCROLL as u32);
            let e = CreateWindowExW(Default::default(), w!("EDIT"), None, st, 0, 0, 10, 10, Some(h), Some(HMENU(SEARCH_ID as _)), Some(inst.into()), None)?;
            let _ = SetWindowSubclass(e, Some(edit_proc), 1, 0);
            SendMessageW(e, EM_SETCUEBANNER, Some(WPARAM(1)), Some(LPARAM(w!("Type a name, publisher, or PID to search").as_ptr() as isize)));
            (h, e)
        };
        let out = Outbox::new(hwnd);
        let ctl = sampler(out.clone(), period());
        let p = Rc::new(Page {
            hwnd: Cell::new(hwnd),
            app,
            tp: Cell::new(tp),
            data: Default::default(),
            pc: Default::default(),
            startup: Default::default(),
            bios: Cell::new(None),
            history: Default::default(),
            tables: Default::default(),
            perf: Default::default(),
            spots: Default::default(),
            hot: Cell::new(None),
            drag: Cell::new(Drag::None),
            drop_at: Cell::new(None),
            edit: Cell::new(edit),
            brush: Cell::default(),
            font: Cell::default(),
            filter: Default::default(),
            typed: Default::default(),
            tip: Cell::new(None),
            admin: nt::elevated(),
            leaving: Cell::new(false),
            out,
            ctl,
        });
        PAGE.with(|x| *x.borrow_mut() = Rc::downgrade(&p));
        p.style_edit();
        p.shown(tp);
        Ok(p)
    }
    pub fn hwnd(&self) -> HWND {
        self.hwnd.get()
    }
    pub fn session(&self) -> String {
        Page::session_of(self.tp.get())
    }
    pub fn session_of(tp: Tp) -> String {
        format!("oxide:taskmgr|{}", tp.info().0)
    }
    /// Whether this is still the one Task Manager.
    pub fn holds(&self) -> bool {
        !self.leaving.get()
    }
    pub fn destroy(&self) {
        let _ = self.ctl.send(Ctl::Stop);
        unsafe {
            let _ = DestroyWindow(self.hwnd.replace(HWND::default()));
            let _ = DeleteObject(self.brush.get().into());
            let _ = DeleteObject(self.font.get().into());
        }
    }
    pub fn theme_changed(&self) {
        self.style_edit();
        self.repaint();
    }
    /// A setting changed, here or in another window.
    pub fn settings_changed(&self) {
        let _ = self.ctl.send(Ctl::Period(period()));
        // "Restore defaults" also puts the columns back.
        for (tp, t) in self.tables.borrow_mut().iter_mut() {
            if let Some(defs) = tp.columns().filter(|_| cfg::get(tp.setting()).is_empty()) {
                let new = Table::new(defs, "");
                (t.cols, t.sort, t.desc) = (new.cols, new.sort, new.desc);
            }
        }
        self.refresh();
    }
    fn scale(&self) -> f32 {
        unsafe { GetDpiForWindow(self.hwnd()).max(96) as f32 / 96.0 }
    }
    fn size(&self) -> (f32, f32) {
        let mut r = RECT::default();
        unsafe {
            let _ = GetClientRect(self.hwnd(), &mut r);
        }
        let s = self.scale();
        (r.right as f32 / s, r.bottom as f32 / s)
    }
    fn repaint(&self) {
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd()), None, false);
        }
    }
    fn style_edit(&self) {
        let t = self.app.theme.get();
        let e = self.edit.get();
        unsafe {
            let px = -(12.5 * self.scale()).round() as i32;
            let f = CreateFontW(px, 0, 0, 0, 400, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, CLEARTYPE_QUALITY, 0, w!("Segoe UI Variable Text"));
            SendMessageW(e, WM_SETFONT, Some(WPARAM(f.0 as usize)), Some(LPARAM(1)));
            let _ = DeleteObject(self.font.replace(f).into());
            let _ = DeleteObject(self.brush.replace(CreateSolidBrush(t.field.colorref())).into());
        }
        t.apply_control(e);
        self.place_edit();
    }

    // ----- layout -----

    /// Wide enough for the names of the pages.
    fn nav_open(&self) -> bool {
        cfg::on("task.nav") && self.size().0 >= 760.0
    }
    fn nav_w(&self) -> f32 {
        if self.nav_open() { 208.0 } else { 48.0 }
    }
    fn search_rect(&self) -> R {
        let (w, _) = self.size();
        let (x, room) = (self.nav_w(), w - self.nav_w());
        let sw = (room - 48.0).clamp(80.0, 500.0);
        R::new(x + (room - sw) / 2.0, 12.0, sw, 32.0)
    }
    fn place_edit(&self) {
        let s = self.search_rect();
        let r = R::new(s.x + 36.0, s.y + 7.0, s.w - 48.0, 18.0).px(self.scale());
        let on = self.tp.get().columns().is_some();
        unsafe {
            let _ = MoveWindow(self.edit.get(), r.left, r.top, r.right - r.left, r.bottom - r.top, true);
            let _ = ShowWindow(self.edit.get(), if on { SW_SHOWNA } else { SW_HIDE });
        }
    }
    fn info_h(&self) -> f32 {
        if matches!(self.tp.get(), Tp::History | Tp::Startup) { 32.0 } else { 0.0 }
    }
    /// The table or the graphs.
    fn area(&self) -> R {
        let (w, h) = self.size();
        let top = if self.tp.get().columns().is_some() { STRIP + BAR + self.info_h() } else { BAR + 8.0 };
        R::new(self.nav_w(), top, w - self.nav_w(), (h - top).max(0.0))
    }
    fn head_h(&self) -> f32 {
        if self.tp.get().totals() { 56.0 } else { 32.0 }
    }
    fn body(&self) -> R {
        let a = self.area();
        R::new(a.x + 12.0, a.y + self.head_h(), (a.w - 16.0).max(0.0), (a.h - self.head_h() - 4.0).max(0.0))
    }

    // ----- contents -----

    /// Runs `f` with the samples and the current page's table.
    fn with<T>(&self, f: impl FnOnce(&Ctx, &mut Table) -> T) -> Option<T> {
        let tp = self.tp.get();
        let defs = tp.columns()?;
        let (d, s, h) = (self.data.borrow().clone(), self.startup.borrow().clone(), self.history.borrow().clone());
        let filter = self.filter.borrow().clone();
        let c = Ctx::new(&d, s.as_deref().map_or(&[], |v| v), h.as_deref().map_or(&[], |v| v), &filter);
        let mut all = self.tables.borrow_mut();
        let t = all.entry(tp).or_insert_with(|| {
            let mut t = Table::new(defs, &cfg::get(tp.setting()));
            t.multi = tp == Tp::Details;
            t
        });
        Some(f(&c, t))
    }
    /// Reads the rows again after anything they depend on changed.
    pub fn refresh(&self) {
        let (tp, body) = (self.tp.get(), self.body());
        self.with(|c, t| {
            let rows = c.rows(tp, t);
            t.set_rows(rows);
            t.scroll = t.scroll.min(t.rows.len() as f32 * ROW - body.h).max(0.0);
            t.xscroll = t.xscroll.min(t.width() - body.w).max(0.0);
        });
        self.repaint();
    }
    fn keep_layout(&self) {
        let v = self.with(|_, t| t.save());
        if let Some(v) = v {
            cfg::set_quietly(self.tp.get().setting(), &v);
        }
    }
    pub fn show_page(&self, tp: Tp) {
        self.tp.set(tp);
        self.hot.set(None);
        self.shown(tp);
        self.app.tab_changed_any();
    }
    fn shown(&self, tp: Tp) {
        match tp {
            Tp::Startup => self.load_startup(),
            Tp::History => self.load_history(),
            _ => {}
        }
        self.place_edit();
        self.refresh();
    }
    fn load_startup(&self) {
        self.out.work(|| News::Startup(lists::startup(), lists::bios_time()));
    }
    fn since() -> u64 {
        let month = lists::now().saturating_sub(30 * 86400 * 10_000_000);
        cfg::get("taskhistory.since").parse().map_or(month, |t: u64| t.max(month))
    }
    fn load_history(&self) {
        let (from, hz) = (Page::since(), self.pc.borrow().base_ghz * 1e9);
        // The clock rate comes with the first news; history waits for it.
        if hz > 0.0 {
            self.out.work(move || News::History(lists::history(from, hz)));
        }
    }
    fn news(&self) {
        for n in self.out.take() {
            match n {
                News::Pc(p) => {
                    *self.pc.borrow_mut() = Rc::new(*p);
                    if self.tp.get() == Tp::History {
                        self.load_history();
                    }
                }
                News::Data(d) => {
                    {
                        let mut p = self.perf.borrow_mut();
                        p.hist.push(&d.snap.sys);
                        // What is shown can be unplugged.
                        if !perf::resources(&d.snap.sys).contains(&p.res) {
                            p.res = Res::Cpu;
                        }
                    }
                    *self.data.borrow_mut() = Rc::new(*d);
                    // Holding Ctrl keeps the rows still, as in Task Manager.
                    let ctrl = unsafe { GetKeyState(VK_CONTROL.0 as i32) } < 0;
                    if !(ctrl && self.tp.get().columns().is_some()) && self.drag.get() == Drag::None {
                        self.refresh();
                    }
                }
                News::Startup(v, b) => {
                    *self.startup.borrow_mut() = Some(Rc::new(v));
                    self.bios.set(b);
                    self.refresh();
                }
                News::History(v) => {
                    *self.history.borrow_mut() = Some(Rc::new(v));
                    self.refresh();
                }
                News::Said(head, text, file) => {
                    self.again();
                    match file {
                        Some(f) => {
                            let a = ask(self.app, Form { title: "Task Manager".into(), head, text, buttons: vec!["OK".into(), "Open file location".into()], ..Default::default() });
                            if a.button == Some(1) {
                                self.app.open_beside(&f);
                            }
                        }
                        None => tell(self.app, &head, &text),
                    }
                }
                News::Done => self.again(),
            }
        }
    }
    fn again(&self) {
        let _ = self.ctl.send(Ctl::Now);
        match self.tp.get() {
            Tp::Startup => self.load_startup(),
            Tp::History => self.load_history(),
            _ => {}
        }
    }

    // ----- what is selected -----

    fn key(&self) -> Option<Key> {
        self.with(|_, t| t.focus.clone().filter(|k| t.sel.contains(k)).or_else(|| t.sel.first().cloned())).flatten()
    }
    /// The process the selected row is about.
    fn target(&self) -> Option<Proc> {
        let d = self.data.borrow().clone();
        match self.key()? {
            Key::App(p) | Key::Proc(p) => d.proc(p).cloned(),
            Key::Win(h) => d.snap.wins.iter().find(|w| w.hwnd == h).and_then(|w| d.proc(w.pid)).cloned(),
            _ => None,
        }
    }
    /// Every selected process; an app counts with all of its processes.
    fn targets(&self) -> Vec<Proc> {
        let d = self.data.borrow().clone();
        let sel = self.with(|_, t| t.sel.clone()).unwrap_or_default();
        let mut v: Vec<u32> = vec![];
        for k in sel {
            match k {
                Key::App(p) => v.extend(d.family(p).map(|f| f.pids.clone()).unwrap_or_default()),
                Key::Proc(p) => v.push(p),
                _ => {}
            }
        }
        v.into_iter().filter_map(|p| d.proc(p).cloned()).collect()
    }
    /// The windows Switch to can choose from: the row's own, or its process'.
    fn window(&self) -> Option<isize> {
        let d = self.data.borrow().clone();
        match self.key()? {
            Key::Win(h) => Some(h),
            Key::App(p) => d.family(p)?.pids.iter().find_map(|p| d.wins(*p).next()).map(|w| w.hwnd),
            Key::Proc(p) => d.wins(p).next().map(|w| w.hwnd),
            _ => None,
        }
    }
    fn service(&self) -> Option<lists::Service> {
        let Key::Service(n) = self.key()? else { return None };
        self.data.borrow().snap.services.iter().find(|s| s.name == n).cloned()
    }
    fn session_row(&self) -> Option<lists::Session> {
        let Key::User(id) = self.key()? else { return None };
        self.data.borrow().snap.sessions.iter().find(|s| s.id == id).cloned()
    }
    fn startup_row(&self) -> Option<Startup> {
        let k = self.key()?;
        self.with(|c, _| c.startup_of(&k).cloned()).flatten()
    }
    fn history_row(&self) -> Option<AppUse> {
        let k = self.key()?;
        self.with(|c, _| c.history_of(&k).cloned()).flatten()
    }
    /// The file behind the selected row.
    fn file(&self) -> Option<String> {
        let f = match self.key()? {
            Key::StartupChild(_, i) => self.startup_row()?.use_?.children.get(i)?.0.clone(),
            Key::Startup(_) => self.startup_row().filter(|s| s.source != Source::Task)?.path,
            Key::History(_) => self.history_row().filter(|h| !h.packaged)?.path,
            _ => self.target()?.info.path.clone(),
        };
        (!f.is_empty()).then_some(f)
    }
    fn may(&self, d: Do) -> bool {
        let real = |p: &Proc| p.pid > 4 && p.pid != INTERRUPTS;
        let p = || self.target();
        let explorer = |p: &Proc| p.name.eq_ignore_ascii_case("explorer.exe");
        match d {
            Do::End if matches!(self.key(), Some(Key::Win(_))) => true,
            Do::End | Do::EndTree => {
                let v = self.targets();
                !v.is_empty() && v.iter().all(real)
            }
            Do::Restart => p().is_some_and(|p| explorer(&p)),
            // Only one process at a time, and none Windows depends on.
            Do::Eco => {
                let v = self.targets();
                v.len() == 1 && real(&v[0]) && !v[0].info.critical && !v[0].info.path.is_empty()
            }
            Do::SwitchTo if self.tp.get() == Tp::History => self.history_row().is_some_and(|h| !h.path.is_empty()),
            Do::SwitchTo => self.window().is_some(),
            Do::Priority(_) | Do::Affinity | Do::WaitChain | Do::Dump => p().is_some_and(|p| real(&p)),
            Do::Debug => p().is_some_and(|p| real(&p)) && actions::debugger().is_some(),
            Do::Virtual => p().is_some_and(|p| matches!(p.virt, "Enabled" | "Disabled")),
            Do::Kernel(_) => p().is_some_and(|p| p.pid == 4),
            Do::Details => match self.service() {
                Some(s) => s.pid != 0,
                None => p().is_some(),
            },
            Do::GoServices => p().is_some_and(|p| !self.data.borrow().hosted(p.pid).is_empty()),
            Do::Location => self.file().is_some(),
            Do::Properties => self.file().is_some() || self.history_row().is_some_and(|h| h.packaged),
            Do::Search => self.key().is_some_and(|k| !matches!(k, Key::Group(_) | Key::User(_))),
            Do::Service(Svc::Start) => self.service().is_some_and(|s| s.status() == "Stopped"),
            // 1: the service says it can be stopped.
            Do::Service(_) => self.service().is_some_and(|s| s.status() == "Running" && s.accepts & 1 != 0),
            Do::Connect => self.session_row().is_some_and(|s| !s.own),
            Do::Disconnect | Do::SignOff | Do::Message => self.session_row().is_some(),
            Do::Startup(on) => matches!(self.key(), Some(Key::Startup(_))) && self.startup_row().is_some_and(|s| s.enabled != on && !s.locked),
            Do::Expand | Do::Collapse => {
                let k = self.key();
                self.with(|_, t| k.and_then(|k| t.index(&k)).and_then(|i| t.rows[i].open)).flatten() == Some(d == Do::Collapse)
            }
            _ => true,
        }
    }

    // ----- doing things -----

    /// Tells about an action that failed.
    fn failed(&self, head: &str, e: Error) {
        tell(self.app, head, &reason(&e, self.admin));
    }
    fn check(&self, head: &str, r: Result<()>) {
        match r {
            Ok(()) => self.again(),
            Err(e) => self.failed(head, e),
        }
    }
    fn open_url(&self, what: &str) {
        crate::context::run(self.app.hwnd(), what, "", None);
    }

    fn run(&self, d: Do) {
        let h = self.app.hwnd();
        match d {
            Do::RunTask => self.run_task(),
            Do::End => self.end(false),
            Do::EndTree => self.end(true),
            Do::Restart => {
                if let Some(p) = self.target() {
                    self.out.work(move || {
                        if let Err(e) = actions::end(p.pid, p.start) {
                            return News::Said("Unable to terminate process".into(), reason(&e, false), None);
                        }
                        // Windows starts the taskbar again by itself, mostly.
                        std::thread::sleep(std::time::Duration::from_secs(2));
                        if unsafe { GetShellWindow() }.is_invalid() {
                            let _ = actions::launch("explorer.exe", None);
                        }
                        News::Done
                    });
                }
            }
            Do::Eco => self.eco(),
            Do::ViewMenu => {
                let g = cfg::on("task.group");
                let v = vec![item("&Group by type", Do::Grouping).tick(g), Item::sep(), item("&Expand all", Do::ExpandAll), item("&Collapse all", Do::CollapseAll)];
                self.menu_under(Hit::Cmd(d), v);
            }
            Do::Grouping => {
                cfg::set_bool("task.group", !cfg::on("task.group"));
                self.refresh();
            }
            Do::ExpandAll | Do::CollapseAll => {
                self.with(|c, t| {
                    t.open.clear();
                    t.closed.clear();
                    if d == Do::ExpandAll {
                        t.open.extend(c.d.families.iter().map(|f| Key::App(f.lead)));
                    }
                });
                self.refresh();
            }
            Do::Expand | Do::Collapse => {
                if let Some(k) = self.key() {
                    self.toggle(&k);
                }
            }
            Do::SwitchTo if self.tp.get() == Tp::History => {
                if let Some(a) = self.history_row() {
                    let what = if a.packaged { format!(r"shell:AppsFolder\{}", a.path) } else { a.path };
                    self.open_url(&what);
                }
            }
            Do::SwitchTo => {
                if let Some(w) = self.window() {
                    actions::switch_to(w);
                    if cfg::on("task.minimize") && w != h.0 as isize {
                        actions::show_window(h.0 as isize, SW_MINIMIZE);
                    }
                }
            }
            Do::Front | Do::Minimize | Do::Maximize => {
                if let Some(w) = self.window() {
                    match d {
                        Do::Front => actions::switch_to(w),
                        Do::Minimize => actions::show_window(w, SW_MINIMIZE),
                        _ => actions::show_window(w, SW_MAXIMIZE),
                    }
                }
            }
            Do::Priority(i) => self.priority(i),
            Do::Affinity => self.affinity(),
            Do::WaitChain => self.wait_chain(),
            Do::Debug => {
                if let Some(p) = self.target()
                    && let Err(e) = actions::debug(p.pid)
                {
                    self.failed("Unable to attach debugger", e);
                }
            }
            Do::Virtual => {
                if let Some(p) = self.target()
                    && confirm(
                        self.app,
                        &format!("Do you want to change virtualization for '{}'?", p.name),
                        "Changing virtualization for a process may lead to undesired results including loss of data. You should do this only for debugging.",
                        "Change virtualization",
                    )
                {
                    self.check("Unable to set virtualization", actions::toggle_virtualization(p.pid, p.start, p.virt != "Enabled"));
                }
            }
            Do::Dump => {
                if let Some(p) = self.target() {
                    let admin = self.admin;
                    self.app.show_tip("");
                    self.out.work(move || said(actions::dump(p.pid, p.start, &p.name), "Dump process", admin));
                }
            }
            Do::Kernel(stacks) => {
                let o = LiveDump {
                    stacks_only: stacks,
                    abort_low_memory: cfg::on("task.dump.abort"),
                    hypervisor: cfg::on("task.dump.hypervisor"),
                    nonessential: cfg::on("task.dump.hypervisor") && cfg::on("task.dump.nonessential"),
                    user: cfg::on("task.dump.user"),
                };
                let admin = self.admin;
                self.out.work(move || said(actions::kernel_dump(o), "Live kernel memory dump", admin));
            }
            Do::DumpSettings | Do::Settings => self.app.open_settings(Some(Pg::TaskManager)),
            Do::OnTop => cfg::set_bool("task.ontop", !cfg::on("task.ontop")),
            Do::Details => {
                let pids: Vec<u32> = match self.service() {
                    Some(s) => vec![s.pid],
                    None => self.target().iter().map(|p| p.pid).collect(),
                };
                self.go(Tp::Details, pids.into_iter().map(Key::Proc).collect());
            }
            Do::GoServices => {
                if let Some(p) = self.target() {
                    let v = self.data.borrow().hosted(p.pid).iter().map(|s| Key::Service(s.name.clone())).collect();
                    self.go(Tp::Services, v);
                }
            }
            Do::Location => {
                if let Some(f) = self.file() {
                    self.app.open_beside(&f);
                }
            }
            Do::Properties => match self.file() {
                Some(f) => {
                    let r = Pidl::parse(&f).and_then(|p| crate::context::verb_on(h, &p, "properties"));
                    crate::context::report(self.app, r);
                }
                None => self.open_url("ms-settings:appsfeatures"),
            },
            Do::Search => {
                let q = match (self.key(), self.target()) {
                    (_, Some(p)) => format!("{} {}", p.name, p.info.description),
                    (Some(Key::Service(_)), _) => self.service().map(|s| format!("{} {}", s.name, s.display)).unwrap_or_default(),
                    (Some(k), _) => {
                        let f = self.file().and_then(|f| f.rsplit('\\').next().map(String::from)).unwrap_or_default();
                        let n = self.with(|c, _| c.cell(self.tp.get(), &k, "name").text).unwrap_or_default();
                        format!("{f} {n}")
                    }
                    _ => return,
                };
                self.open_url(&cfg::search_url(q.trim()));
            }
            Do::Feedback => self.open_url("feedback-hub:"),
            Do::Service(what) => {
                if let Some(s) = self.service() {
                    let admin = self.admin;
                    self.out.work(move || match actions::service(&s.name, what) {
                        Ok(()) => News::Done,
                        Err(e) => News::Said(format!("Unable to {} service", match what {
                            Svc::Start => "start",
                            Svc::Stop => "stop",
                            Svc::Restart => "restart",
                        }), reason(&e, admin), None),
                    });
                }
            }
            Do::OpenServices => self.open_url("services.msc"),
            Do::Monitor => {
                crate::context::run(h, "resmon.exe", "", None);
            }
            Do::Accounts => self.open_url("ms-settings:otherusers"),
            Do::Connect | Do::Disconnect | Do::SignOff | Do::Message => self.user(d),
            Do::Startup(on) => {
                if let Some(s) = self.startup_row() {
                    let admin = self.admin;
                    self.out.work(move || match lists::set_startup(&s, on) {
                        Ok(()) => News::Done,
                        Err(e) => News::Said(format!("Unable to {} '{}'", if on { "enable" } else { "disable" }, s.name), reason(&e, admin), None),
                    });
                }
            }
            Do::ClearHistory => {
                cfg::set_quietly("taskhistory.since", &lists::now().to_string());
                *self.history.borrow_mut() = None;
                self.load_history();
                self.refresh();
            }
            Do::Copy => self.copy(),
            Do::Summary => {
                let mut p = self.perf.borrow_mut();
                p.summary = if p.summary == 0 { 1 } else { 0 };
                drop(p);
                self.repaint();
            }
            Do::Graphs => {
                cfg::set_quietly("task.graphs", if cfg::on("task.graphs") { "0" } else { "1" });
                self.repaint();
            }
            Do::KernelTimes => {
                cfg::set_quietly("task.kernel", if cfg::on("task.kernel") { "0" } else { "1" });
                self.repaint();
            }
            Do::NetDetails => {
                let f: dialogs::Facts = Rc::new(|| page().map(|p| perf::network_details(&p.data.borrow().snap.sys)).unwrap_or_default());
                let n = self.data.borrow().snap.sys.nets.len() as f32;
                ask(self.app, Form { title: "Network details".into(), facts: Some(f), buttons: vec!["Close".into()], width: (300.0 + n * 170.0).min(900.0), ..Default::default() });
            }
            Do::Refresh => self.again(),
            Do::ResetFilter => unsafe {
                let _ = SetWindowTextW(self.edit.get(), w!(""));
            },
            Do::Admin => {
                let Ok(exe) = std::env::current_exe() else { return };
                self.leaving.set(true);
                let args = format!("--new-window \"{}\"", self.session());
                if run_as(h, &exe.to_string_lossy(), &args, None) {
                    self.app.close_taskman();
                } else {
                    self.leaving.set(false);
                }
            }
        }
    }

    fn run_task(&self) {
        let text = "Type the name of a program, folder, document, or Internet resource, and Windows will open it for you.";
        let admin = self.admin;
        let a = ask(
            self.app,
            Form {
                title: "Create new task".into(),
                text: if admin { format!("{text}\n\nThis task will be created with administrative privileges.") } else { text.into() },
                edits: vec![("Open:".into(), String::new(), false)],
                checks: if admin { vec![] } else { vec![("Create this task with administrative privileges.".into(), false)] },
                buttons: vec!["OK".into(), "Cancel".into(), "Browse...".into()],
                browse: Some(2),
                ..Default::default()
            },
        );
        let line = a.edits.first().map(|s| crate::shell::expand(s.trim())).unwrap_or_default();
        if a.button != Some(0) || line.is_empty() {
            return;
        }
        let (file, args) = split(&line);
        let dir = std::env::var("USERPROFILE").ok();
        let ok = if a.checks.first() == Some(&true) { run_as(self.app.hwnd(), &file, &args, dir.as_deref()) } else { crate::context::run(self.app.hwnd(), &file, &args, dir.as_deref()) };
        let e = Error::from_thread();
        if !ok && e.code() != ERROR_CANCELLED.to_hresult() {
            tell(self.app, &format!("Windows cannot find '{file}'."), "Make sure you typed the name correctly, and then try again.");
        }
        self.again();
    }

    fn end(&self, tree: bool) {
        if let Some(Key::Win(w)) = self.key() {
            actions::close_window(w);
            return;
        }
        let mut v = self.targets();
        if v.is_empty() || !self.may(Do::End) {
            return;
        }
        let name = v[0].name.clone();
        if tree {
            let all: Vec<_> = self.data.borrow().snap.procs.iter().map(|p| (p.pid, p.parent, p.start)).collect();
            let d = self.data.borrow().clone();
            let roots: Vec<u32> = v.iter().map(|p| p.pid).collect();
            for r in roots {
                for (pid, _) in actions::tree(r, &all) {
                    if !v.iter().any(|p| p.pid == pid) {
                        v.extend(d.proc(pid).cloned());
                    }
                }
            }
        }
        if let Some(c) = v.iter().find(|p| p.info.critical) {
            let f = Form {
                title: "Task Manager".into(),
                head: format!("Do you want to end the system process '{}'?", c.name),
                text: "Ending this process will cause Windows to become unusable or shut down, causing you to lose any data that hasn't been saved. Are you sure you want to continue?".into(),
                checks: vec![("Abandon unsaved data and shut down.".into(), false)],
                gate: true,
                buttons: vec!["Shut down".into(), "Cancel".into()],
                ..Default::default()
            };
            if ask(self.app, f).button != Some(0) {
                return;
            }
        } else if self.tp.get() == Tp::Details || tree {
            let many = self.with(|_, t| t.sel.len()).unwrap_or(0) > 1;
            let what = if tree { "process tree" } else { "process" };
            let head = match (many, tree) {
                (true, false) => "Do you want to end the selected processes?".to_string(),
                (true, true) => "Do you want to end the selected process trees?".to_string(),
                (false, true) => format!("Do you want to end the process tree of {name}?"),
                (false, false) => format!("Do you want to end {name}?"),
            };
            let text = format!("If open programs are associated with this {what}, they will close and you will lose any unsaved data. If you end a system process, it might result in system instability. Are you sure you want to continue?");
            if !confirm(self.app, &head, &text, if tree { "End process tree" } else { "End process" }) {
                return;
            }
        }
        // The rest may end by itself once the first one is gone.
        let r: Vec<Result<()>> = v.iter().map(|p| actions::end(p.pid, p.start)).collect();
        let first = r.into_iter().next().unwrap_or(Ok(()));
        self.check(if tree { "Unable to terminate process tree" } else { "Unable to terminate process" }, first);
    }
    fn eco(&self) {
        let v = self.targets();
        let [p] = v.as_slice() else { return };
        if !p.eco
            && cfg::on("task.askeco")
            && !confirm(
                self.app,
                &format!("Do you want to turn on Efficiency mode for '{}'?", p.name),
                "Efficiency mode will lower process priority and improve power efficiency but may cause instability for certain processes. Do you want to continue?",
                "Turn on Efficiency mode",
            )
        {
            return;
        }
        self.check(if p.eco { "Unable to turn off Efficiency mode" } else { "Unable to turn on Efficiency mode" }, actions::set_efficiency(p.pid, p.start, !p.eco));
    }
    fn priority(&self, i: usize) {
        let Some(p) = self.target() else { return };
        let head = format!("Do you want to change the priority of '{}'?", p.name);
        let text = if p.eco { "Changing the priority will turn off Efficiency mode. Do you want to continue?" } else { "Changing the priority of certain processes could cause system instability." };
        if !confirm(self.app, &head, text, "Change priority") {
            return;
        }
        if p.eco {
            let _ = actions::set_efficiency(p.pid, p.start, false);
        }
        match actions::set_priority(p.pid, p.start, actions::PRIORITIES[i].1) {
            Ok(true) => self.again(),
            Ok(false) => {
                self.again();
                tell(self.app, "Unable to change priority", "Unable to set priority to Realtime. The priority was set to High instead.");
            }
            Err(e) => self.failed("Unable to change priority", e),
        }
    }
    fn affinity(&self) {
        let Some(p) = self.target() else { return };
        let (mask, all) = match actions::affinity(p.pid) {
            Ok(m) => m,
            Err(e) => return self.failed("Unable to access or set process affinity", e),
        };
        let cpus: Vec<usize> = (0..usize::BITS as usize).filter(|i| all >> i & 1 != 0).collect();
        let mut checks = vec![("<All Processors>".to_string(), mask == all)];
        checks.extend(cpus.iter().map(|i| (format!("CPU {i}"), mask >> i & 1 != 0)));
        let a = ask(
            self.app,
            Form { title: "Processor affinity".into(), text: format!("Which processors are allowed to run \"{}\"?", p.name), checks, all: true, some: true, buttons: vec!["OK".into(), "Cancel".into()], ..Default::default() },
        );
        if a.button == Some(0) {
            let new = cpus.iter().zip(&a.checks[1..]).filter(|c| *c.1).fold(0, |m, c| m | 1 << c.0);
            self.check("Unable to access or set process affinity", actions::set_affinity(p.pid, p.start, new));
        }
    }
    fn wait_chain(&self) {
        let Some(p) = self.target() else { return };
        let d = self.data.borrow().clone();
        let c = actions::wait_chain(p.pid, &p.name, p.hung, p.suspended, |pid| d.proc(pid).map(|p| p.name.clone()).unwrap_or_default());
        let ends: Vec<(String, u32)> = c.lines.iter().filter_map(|(n, s, pid)| Some((format!("{}{s}", "      ".repeat(*n)), (*pid)?))).collect();
        let mut f = Form { title: "Analyze wait chain".into(), head: format!("{} (PID: {})", p.name, p.pid), text: c.text, width: 520.0, ..Default::default() };
        if ends.is_empty() {
            f.buttons = vec!["Close".into()];
            ask(self.app, f);
            return;
        }
        f.checks = ends.iter().map(|e| (e.0.clone(), false)).collect();
        f.some = true;
        f.buttons = vec!["End process".into(), "Cancel".into()];
        let a = ask(self.app, f);
        if a.button == Some(0) {
            let r: Result<Vec<()>> = ends.iter().zip(&a.checks).filter(|e| *e.1).filter_map(|e| d.proc(e.0.1)).map(|p| actions::end(p.pid, p.start)).collect();
            self.check("Unable to terminate process", r.map(|_| ()));
        }
    }
    fn user(&self, d: Do) {
        let Some(s) = self.session_row() else { return };
        match d {
            Do::Disconnect => {
                if confirm(self.app, "Are you sure you want to disconnect the selected user(s)?", &s.user, "Disconnect user") {
                    self.check(&format!("User {} (SessionId={}) could not be disconnected.", s.user, s.id), actions::disconnect(s.id));
                }
            }
            Do::SignOff => {
                if confirm(self.app, &format!("Do you want to sign out {}?", s.user), "If you sign out a user, the user's unsaved data might be lost. Do you want to continue?", "Sign out user") {
                    self.check("The operation could not be completed.", actions::sign_off(s.id));
                }
            }
            Do::Message => {
                let me = std::env::var("USERNAME").unwrap_or_default();
                let title = format!("Message from {me} - {}", date(lists::now(), true));
                let a = ask(
                    self.app,
                    Form { title: "Send message".into(), edits: vec![("Message title:".into(), title, false), ("Message:".into(), String::new(), false)], buttons: vec!["Send".into(), "Cancel".into()], ..Default::default() },
                );
                if a.button == Some(0) {
                    self.check(&format!("Your message to user with SessionId={} could not be sent.", s.id), actions::message(s.id, &a.edits[0], &a.edits[1]));
                }
            }
            _ => {
                let a = ask(
                    self.app,
                    Form { title: "Connect".into(), text: "Enter the selected user's password".into(), edits: vec![("".into(), String::new(), true)], buttons: vec!["OK".into(), "Cancel".into()], ..Default::default() },
                );
                if a.button == Some(0) {
                    self.check("Unhandled error occurred while connecting.", actions::connect(s.id, &a.edits[0]));
                }
            }
        }
    }
    /// The selected rows with their headings, or the figures of a graph.
    fn copy(&self) {
        let text = if self.tp.get() == Tp::Performance {
            perf::copy_text(&self.data.borrow().snap.sys, &self.pc.borrow(), self.perf.borrow().res)
        } else {
            let tp = self.tp.get();
            let v = self.with(|c, t| {
                if t.sel.is_empty() {
                    return String::new();
                }
                let mut v = vec![t.shown().map(|c| c.def.title.to_string()).collect::<Vec<_>>()];
                v.extend(t.rows.iter().filter(|r| t.sel.contains(&r.key)).map(|r| t.shown().map(|x| c.cell(tp, &r.key, x.def.id).text).collect()));
                v.iter().map(|r| r.join("\t")).collect::<Vec<_>>().join("\r\n")
            });
            v.unwrap_or_default()
        };
        if !text.is_empty() {
            crate::context::set_clipboard(self.app.hwnd(), &text);
        }
    }
    /// Shows a page with these rows selected.
    fn go(&self, tp: Tp, keys: Vec<Key>) {
        if keys.is_empty() {
            return;
        }
        // A search would hide them.
        if !self.filter.borrow().is_empty() {
            self.run(Do::ResetFilter);
        }
        self.show_page(tp);
        self.with(|_, t| {
            t.focus = keys.first().cloned();
            t.anchor = t.focus.clone();
            t.sel = keys;
            let rows = std::mem::take(&mut t.rows);
            t.set_rows(rows);
        });
        self.reveal();
    }
    fn reveal(&self) {
        let b = self.body();
        self.with(|_, t| {
            if let Some(i) = t.focus.as_ref().and_then(|k| t.index(k)) {
                let y = i as f32 * ROW;
                t.scroll = t.scroll.min(y).max(y + ROW - b.h).max(0.0);
            }
        });
        self.repaint();
    }
    fn toggle(&self, k: &Key) {
        self.with(|_, t| t.toggle(k));
        self.refresh();
    }

    // ----- menus -----

    fn menu(&self, items: Vec<Item>, at: POINT, keyboard: bool) {
        self.app.show_tip("");
        menu::show(&self.app.gfx, self.app.theme.get(), self.app.hwnd(), Menu { items, ..Default::default() }, at, keyboard);
        self.repaint();
    }
    fn on_screen(&self, r: R) -> RECT {
        let mut p = r.px(self.scale());
        unsafe {
            MapWindowPoints(Some(self.hwnd()), None, std::slice::from_raw_parts_mut(&mut p as *mut RECT as *mut POINT, 2));
        }
        p
    }
    fn menu_under(&self, h: Hit, items: Vec<Item>) {
        let Some(r) = self.spots.borrow().iter().find(|s| s.1 == h).map(|s| s.0) else { return };
        let under = self.on_screen(r);
        menu::show(&self.app.gfx, self.app.theme.get(), self.app.hwnd(), Menu { items, under: Some(under), ..Default::default() }, POINT { x: under.left, y: under.bottom }, false);
        self.repaint();
    }
    fn values_menu() -> Vec<Item> {
        let one = |name: &'static str, key: &'static str| {
            Item::submenu(name, '\0', move || {
                let e = |t: &str, v: &'static str| {
                    Item::new(t, '\0', move || {
                        cfg::set(key, v);
                        if let Some(p) = page() {
                            p.refresh();
                        }
                    })
                    .radio(cfg::is(key, v))
                };
                vec![e("&Percents", "percents"), e("&Values", "values")]
            })
        };
        vec![one("&Memory", "task.memory"), one("Dis&k", "task.disk"), one("&Network", "task.network")]
    }
    fn kernel_menu(&self) -> Item {
        Item::submenu("Create &live kernel memory dump file", '\0', || {
            vec![item("&Full live kernel memory dump", Do::Kernel(false)), item("&Kernel stacks memory dump", Do::Kernel(true)), Item::sep(), item("Change memory dump &settings", Do::DumpSettings)]
        })
    }
    fn row_menu(&self) -> Vec<Item> {
        let Some(k) = self.key() else { return vec![] };
        let on = |t: &str, d: Do| item(t, d).enabled(self.may(d));
        let g = |t: &str, c: char, d: Do| glyphed(t, c, d).enabled(self.may(d));
        let mut v = vec![];
        let system = self.target().is_some_and(|p| p.pid == 4);
        let eco = |on: bool| glyphed("Efficiency &mode", '\0', Do::Eco).tick(on).enabled(self.may(Do::Eco));
        let is_eco = self.target().is_some_and(|p| p.eco);
        let explorer = self.may(Do::Restart);
        let open_close = |v: &mut Vec<Item>| {
            if self.may(Do::Collapse) {
                v.push(item("Colla&pse", Do::Collapse));
            } else {
                v.push(on("Ex&pand", Do::Expand));
            }
        };
        match (self.tp.get(), &k) {
            (_, Key::Win(_)) => v.extend([item("Switch &to", Do::SwitchTo), item("&Bring to front", Do::Front), item("&Minimize", Do::Minimize), item("Ma&ximize", Do::Maximize), g("&End task", '\u{E711}', Do::End)]),
            (Tp::Processes, Key::Service(_)) => v.extend([on("&Stop", Do::Service(Svc::Stop)), item("Open Ser&vices", Do::OpenServices), g("Search &online", '\u{E721}', Do::Search)]),
            (_, Key::Group(_)) => open_close(&mut v),
            (Tp::Processes | Tp::Users, Key::App(_) | Key::Proc(_)) => {
                if matches!(k, Key::App(_)) {
                    open_close(&mut v);
                    if self.may(Do::SwitchTo) {
                        v.push(item("Switch &to", Do::SwitchTo));
                    }
                }
                if explorer {
                    v.push(item("&Restart", Do::Restart));
                }
                v.extend([
                    g("&End task", '\u{E711}', Do::End),
                    Item::submenu("Resource &values", '\0', Page::values_menu),
                    item("Provide feed&back", Do::Feedback),
                    Item::sep(),
                    eco(is_eco),
                    on("&Debug", Do::Debug),
                    if system { self.kernel_menu() } else { on("&Create memory dump file", Do::Dump) },
                    item("Run &new task", Do::RunTask),
                    item("&Always on top", Do::OnTop).tick(cfg::on("task.ontop")),
                    Item::sep(),
                    on("&Go to details", Do::Details),
                    g("&Open file location", '\u{E838}', Do::Location),
                    g("&Search online", '\u{E721}', Do::Search),
                    g("Propert&ies", '\u{E90F}', Do::Properties),
                ]);
            }
            (Tp::Details, _) => {
                let now = self.target().and_then(|p| actions::priority(p.pid));
                let may = self.may(Do::Priority(0));
                v.extend([g("&End task", '\u{E711}', Do::End), on("End process &tree", Do::EndTree)]);
                if explorer {
                    v.push(item("&Restart", Do::Restart));
                }
                let virt = self.target().is_some_and(|p| p.virt == "Enabled");
                v.extend([
                    item("Provide feed&back", Do::Feedback),
                    Item::sep(),
                    eco(is_eco),
                    Item::submenu("Set &priority", '\0', move || {
                        let names = ["&Realtime", "&High", "&Above normal", "&Normal", "&Below normal", "&Low"];
                        names.iter().enumerate().map(|(i, n)| item(n, Do::Priority(i)).radio(now == Some(actions::PRIORITIES[i].1.0))).collect()
                    })
                    .enabled(may),
                    on("Set a&ffinity", Do::Affinity),
                    Item::sep(),
                    on("&Analyze wait chain", Do::WaitChain),
                    on("&Debug", Do::Debug),
                    item("UAC &virtualization", Do::Virtual).tick(virt).enabled(self.may(Do::Virtual)),
                    if system { self.kernel_menu() } else { on("&Create memory dump file", Do::Dump) },
                    Item::sep(),
                    g("&Open file location", '\u{E838}', Do::Location),
                    g("Search o&nline", '\u{E721}', Do::Search),
                    g("P&roperties", '\u{E90F}', Do::Properties),
                    on("Go to &service(s)", Do::GoServices),
                ]);
            }
            (Tp::Services, _) => v.extend([
                g("&Start", '\u{E768}', Do::Service(Svc::Start)),
                g("S&top", '\u{E71A}', Do::Service(Svc::Stop)),
                g("&Restart", '\u{E72C}', Do::Service(Svc::Restart)),
                Item::sep(),
                item("Open Ser&vices", Do::OpenServices),
                g("Search &online", '\u{E721}', Do::Search),
                on("Go to &details", Do::Details),
            ]),
            (Tp::Users, _) => {
                open_close(&mut v);
                v.extend([
                    on("&Connect", Do::Connect),
                    on("&Disconnect", Do::Disconnect),
                    on("S&ign off", Do::SignOff),
                    on("&Send message", Do::Message),
                    on("S&witch user account", Do::Connect),
                    Item::sep(),
                    item("&Manage user accounts", Do::Accounts),
                ]);
            }
            (Tp::Startup, _) => {
                if matches!(k, Key::Startup(_)) {
                    open_close(&mut v);
                    v.extend([on("&Enable", Do::Startup(true)), on("&Disable", Do::Startup(false)), Item::sep()]);
                }
                v.extend([g("&Open file location", '\u{E838}', Do::Location), g("&Search online", '\u{E721}', Do::Search), g("Propert&ies", '\u{E90F}', Do::Properties)]);
            }
            (Tp::History, _) => v.extend([on("Switch &to", Do::SwitchTo), g("&Search online", '\u{E721}', Do::Search), g("&Properties", '\u{E90F}', Do::Properties)]),
            _ => {}
        }
        v
    }
    fn head_menu(&self, id: &'static str) -> Vec<Item> {
        let tp = self.tp.get();
        if tp == Tp::Details {
            return vec![Item::new("Hi&de column", '\0', move || set_col(id, false)).enabled(id != "name"), Item::new("&Select columns", '\0', || {
                if let Some(p) = page() {
                    p.select_columns();
                }
            })];
        }
        let mut v: Vec<Item> = self
            .with(|_, t| {
                let on = |id: &str| t.cols.iter().any(|c| c.def.id == id && c.shown);
                let defs = tp.columns().unwrap_or(&[]);
                defs.iter().map(|d| { let (id, now) = (d.id, on(d.id)); Item::new(plain(d.title), '\0', move || set_col(id, !now)).tick(now).enabled(id != "name") }).collect()
            })
            .unwrap_or_default();
        if tp.totals() {
            v.push(Item::sep());
            v.push(Item::submenu("Resource &values", '\0', Page::values_menu));
        }
        v
    }
    fn select_columns(&self) {
        let defs = self.tp.get().columns().unwrap_or(&[]);
        let on: Vec<(String, bool)> = self.with(|_, t| defs[1..].iter().map(|d| (d.title.to_string(), t.cols.iter().any(|c| c.def.id == d.id && c.shown))).collect()).unwrap_or_default();
        let a = ask(self.app, Form { title: "Select columns".into(), text: "Select the columns that will appear in the table.".into(), checks: on, buttons: vec!["OK".into(), "Cancel".into()], ..Default::default() });
        if a.button == Some(0) {
            self.with(|_, t| {
                for (d, on) in defs[1..].iter().zip(&a.checks) {
                    if let Some(c) = t.cols.iter_mut().find(|c| c.def.id == d.id) {
                        c.shown = *on;
                    }
                }
            });
            self.keep_layout();
            self.refresh();
        }
    }
    fn perf_menu(&self, side: bool) -> Vec<Item> {
        let (summary, res) = (self.perf.borrow().summary, self.perf.borrow().res);
        let sys = self.data.borrow().clone();
        let copy = || item("&Copy", Do::Copy).accel("Ctrl+C");
        if side {
            let t = if cfg::on("task.graphs") { "&Hide graphs" } else { "&Show graphs" };
            let s = Item::new("Summary vie&w", '\0', move || {
                if let Some(p) = page() {
                    let now = p.perf.borrow().summary;
                    p.perf.borrow_mut().summary = if now == 2 { 0 } else { 2 };
                    p.repaint();
                }
            });
            return vec![s.tick(summary == 2), item(t, Do::Graphs), Item::sep(), copy()];
        }
        let pick = |t: &str, key: &'static str, v: &'static str| {
            Item::new(t, '\0', move || {
                cfg::set_quietly(key, v);
                if let Some(p) = page() {
                    p.repaint();
                }
            })
            .radio(cfg::is(key, v))
        };
        let mut v = vec![];
        match res {
            Res::Cpu => {
                let nodes = self.pc.borrow().nodes;
                v.push(Item::submenu("C&hange graph to", '\0', move || {
                    vec![pick("&Overall utilization", "task.cpugraph", "overall"), pick("&Logical processors", "task.cpugraph", "logical"), pick("&NUMA nodes", "task.cpugraph", "numa").enabled(nodes > 1)]
                }));
                v.push(item("Show &kernel times", Do::KernelTimes).tick(cfg::on("task.kernel")));
                v.push(Item::sep());
            }
            Res::Gpu(_) => {
                v.push(Item::submenu("C&hange graph to", '\0', move || vec![pick("&Single engine", "task.gpugraph", "single"), pick("Multiple &engines", "task.gpugraph", "multiple")]));
                v.push(Item::sep());
            }
            _ => {}
        }
        v.push(item("Graph summary vie&w", Do::Summary).tick(summary == 1));
        v.push(Item::submenu("&View", '\0', move || {
            let kind = |r: &Res| match r {
                Res::Cpu => 0,
                Res::Mem => 1,
                Res::Disk(_) => 2,
                Res::Net(_) => 3,
                Res::Gpu(l) => 4 + sys.snap.sys.gpus.iter().any(|g| g.luid == *l && g.npu) as usize,
            };
            let all = perf::resources(&sys.snap.sys);
            let names = ["C&PU", "&Memory", "&Disk", "&Network", "&GPU", "NP&U"];
            let mut v = vec![];
            for (i, n) in names.iter().enumerate() {
                let of: Vec<Res> = all.iter().filter(|r| kind(r) == i).copied().collect();
                let sys = sys.clone();
                match of.as_slice() {
                    [] => {}
                    [one] => v.push(res_item(n, *one).radio(res == *one)),
                    _ => v.push(Item::submenu(*n, '\0', move || {
                        of.iter().map(|r| { let (a, b, _) = perf::side_text(&sys.snap.sys, *r); res_item(&plain(&if matches!(r, Res::Net(_) | Res::Gpu(_)) { format!("{a}: {b}") } else { a }), *r).radio(res == *r) }).collect()
                    })),
                }
            }
            v
        }));
        if matches!(res, Res::Net(_)) {
            v.push(item("View network &details", Do::NetDetails));
        }
        v.extend([Item::sep(), copy()]);
        v
    }
    fn engine_menu(&self, luid: u64, slot: usize) {
        let d = self.data.borrow().clone();
        let Some(g) = d.snap.sys.gpus.iter().find(|g| g.luid == luid) else { return };
        let now = self.perf.borrow().engine(g, slot);
        let v = g.engines.iter().enumerate().map(|(i, e)| {
            Item::new(plain(&e.0), '\0', move || {
                if let Some(p) = page() {
                    p.perf.borrow_mut().engines.insert((luid, slot), i);
                    p.repaint();
                }
            })
            .radio(i == now)
        });
        self.menu_under(Hit::Perf(Spot::Engine(luid, slot)), v.collect());
    }
    fn context(&self, hit: Option<Hit>, at: POINT, keyboard: bool) {
        let v = match hit {
            Some(Hit::Head(id) | Hit::Edge(id)) => self.head_menu(id),
            Some(Hit::Row(i) | Hit::Chevron(i)) => {
                self.with(|_, t| {
                    // A right click inside the selection keeps it.
                    if !t.rows.get(i).is_some_and(|r| t.sel.contains(&r.key)) {
                        t.select(i, false, false);
                    } else {
                        t.focus = t.rows.get(i).map(|r| r.key.clone());
                    }
                });
                self.repaint();
                self.row_menu()
            }
            Some(Hit::Perf(Spot::Res(r))) => {
                self.perf.borrow_mut().res = r;
                self.repaint();
                self.perf_menu(true)
            }
            Some(Hit::Perf(Spot::Side)) => self.perf_menu(true),
            Some(Hit::Perf(_)) => self.perf_menu(false),
            _ if self.tp.get() == Tp::Performance => self.perf_menu(false),
            _ => vec![],
        };
        if !v.is_empty() {
            self.menu(v, at, keyboard);
        }
    }

    // ----- painting -----

    fn commands(&self) -> Vec<(&'static str, char, Do)> {
        let mut v = vec![("Run new task", '\u{E8F4}', Do::RunTask)];
        let restart = self.may(Do::Restart);
        match self.tp.get() {
            Tp::Processes => v.extend([
                if restart { ("Restart task", '\u{E72C}', Do::Restart) } else { ("End task", '\u{E711}', Do::End) },
                ("Efficiency mode", '\u{EC0A}', Do::Eco),
                ("View", '\u{E8FD}', Do::ViewMenu),
            ]),
            Tp::Performance => v.extend([("Copy", '\u{E8C8}', Do::Copy), ("Resource Monitor", '\u{E9D9}', Do::Monitor)]),
            Tp::History => v.push(("Open app", '\u{E8A7}', Do::SwitchTo)),
            Tp::Startup => v.extend([
                ("Enable", '\u{E73E}', Do::Startup(true)),
                ("Disable", '\u{E711}', Do::Startup(false)),
                ("Properties", '\u{E90F}', Do::Properties),
                ("Open file location", '\u{E838}', Do::Location),
                ("Search online", '\u{E721}', Do::Search),
            ]),
            Tp::Users => v.extend([
                ("Disconnect", '\u{E8CD}', Do::Disconnect),
                ("Manage user accounts", '\u{E7EE}', Do::Accounts),
                ("Open file location", '\u{E838}', Do::Location),
                ("Search online", '\u{E721}', Do::Search),
            ]),
            Tp::Details => {
                v.push(("End task", '\u{E711}', Do::End));
                if restart {
                    v.push(("Restart task", '\u{E72C}', Do::Restart));
                }
                v.push(("Properties", '\u{E90F}', Do::Properties));
            }
            Tp::Services => v.extend([
                ("Start", '\u{E768}', Do::Service(Svc::Start)),
                ("Stop", '\u{E71A}', Do::Service(Svc::Stop)),
                ("Restart", '\u{E72C}', Do::Service(Svc::Restart)),
                ("Open Services", '\u{E8A7}', Do::OpenServices),
                ("Go to details", '\u{E8FD}', Do::Details),
                ("Search online", '\u{E721}', Do::Search),
            ]),
        }
        v
    }
    fn paint(&self, dc: HDC) {
        let (w, h) = self.size();
        let mut spots = vec![];
        let r = self.app.gfx.paint(dc, R::new(0.0, 0.0, w, h), self.scale(), |p| self.draw(p, w, h, &mut spots));
        if let Err(e) = r {
            crate::session::log(&format!("task manager paint: {e}"));
        }
        *self.spots.borrow_mut() = spots;
    }
    fn draw(&self, p: &Painter, w: f32, h: f32, spots: &mut Vec<(R, Hit)>) {
        let t = self.app.theme.get();
        let (bg, card, line) = colors(&t);
        let hot = self.hot.get();
        let tp = self.tp.get();
        p.fill(R::new(0.0, 0.0, w, h), bg);

        // Pages.
        let (nw, wide) = (self.nav_w(), self.nav_open());
        let mut entry = |y: f32, glyph: char, label: &str, hit: Hit, on: bool| {
            let r = R::new(4.0, y, nw - 8.0, 36.0);
            if on {
                p.round(r, 4.0, t.press);
                p.round(R::new(r.x, r.y + 10.0, 3.0, 16.0), 1.5, t.accent);
            } else if hot == Some(hit) {
                p.round(r, 4.0, t.hover);
            }
            p.glyph(glyph, R::new(r.x + 8.0, r.y, 24.0, 36.0), t.text);
            if wide {
                p.text(label, R::new(r.x + 44.0, r.y, r.w - 48.0, 36.0), Font::Body, t.text, false);
            }
            spots.push((r, hit));
        };
        entry(8.0, '\u{E700}', "", Hit::Burger, false);
        for (i, (x, _, label, glyph)) in PAGES.iter().enumerate() {
            entry(52.0 + i as f32 * 40.0, *glyph, label, Hit::Nav(*x), *x == tp);
        }
        let foot = (h - 44.0).max(52.0 + 9.0 * 40.0);
        entry(foot, '\u{E713}', "Settings", Hit::Cmd(Do::Settings), false);
        if self.admin {
            p.glyph('\u{EA18}', R::new(12.0, foot - 40.0, 24.0, 36.0), t.accent);
            if wide {
                p.text("Administrator Mode", R::new(48.0, foot - 40.0, nw - 52.0, 36.0), Font::Body, t.dim, false);
            }
        } else {
            entry(foot - 40.0, '\u{EA18}', "Run as administrator", Hit::Cmd(Do::Admin), false);
        }

        // Search box, title and commands.
        let table = tp.columns().is_some();
        let top = if table { STRIP } else { 4.0 };
        if table {
            let s = self.search_rect();
            p.round(s, 4.0, t.field);
            p.outline(s, 4.0, t.line, 1.0);
            if unsafe { GetFocus() } == self.edit.get() {
                p.fill(R::new(s.x + 2.0, s.y + s.h - 2.0, s.w - 4.0, 2.0), t.accent);
            }
            p.glyph_small('\u{E721}', R::new(s.x + 8.0, s.y, 24.0, 32.0), t.dim);
        }
        let title = tp.info().1;
        let tw = p.g.text_width(title, Font::Title);
        p.text(title, R::new(nw + 20.0, top, tw + 4.0, BAR), Font::Title, t.text, false);
        let cmds = self.commands();
        let widths: Vec<f32> = cmds.iter().map(|c| p.g.text_width(c.0, Font::Body) + 46.0).collect();
        let labels = widths.iter().sum::<f32>() < w - nw - tw - 56.0;
        let mut x = w - 12.0 - if labels { widths.iter().sum::<f32>() } else { cmds.len() as f32 * 38.0 };
        for (c, cw) in cmds.iter().zip(&widths) {
            let r = R::new(x, top + 7.0, if labels { *cw } else { 38.0 } - 2.0, 34.0);
            x += r.w + 2.0;
            let on = self.may(c.2);
            if on && hot == Some(Hit::Cmd(c.2)) {
                p.round(r, 4.0, t.hover);
            }
            let col = if on { t.text } else { t.disabled };
            p.glyph(c.1, R::new(r.x + 6.0, r.y, 24.0, r.h), col);
            if labels {
                p.text(c.0, R::new(r.x + 34.0, r.y, r.w - 36.0, r.h), Font::Body, col, false);
            }
            spots.push((r, Hit::Cmd(c.2)));
        }
        let a = self.area();
        if !table {
            let (d, pc) = (self.data.borrow().clone(), self.pc.borrow().clone());
            let perf = self.perf.borrow();
            let area = perf::Area { y: &d.snap.sys, pc: &pc, perf: &perf, t, hot: if let Some(Hit::Perf(s)) = hot { Some(s) } else { None } };
            let v = area.draw(p, a);
            spots.extend(v.into_iter().map(|(r, s)| (r, Hit::Perf(s))));
            return;
        }
        let y = a.y - 32.0;
        match tp {
            Tp::History => {
                let s = format!("Resource usage since {} for current user account.", date(Page::since(), false));
                let sw = p.g.text_width(&s, Font::Body);
                p.text(&s, R::new(a.x + 20.0, y, a.w - 40.0, 24.0), Font::Body, t.dim, false);
                let l = R::new(a.x + 28.0 + sw, y, p.g.text_width("Delete usage history", Font::Body) + 4.0, 24.0);
                p.text("Delete usage history", l, Font::Body, t.accent, false);
                if hot == Some(Hit::Cmd(Do::ClearHistory)) {
                    p.fill(R::new(l.x, l.y + 20.0, l.w - 4.0, 1.0), t.accent);
                }
                spots.push((l, Hit::Cmd(Do::ClearHistory)));
            }
            Tp::Startup => {
                if let Some(b) = self.bios.get() {
                    p.text_right(&format!("Last BIOS time: {b:.1} seconds"), R::new(a.x, y, a.w - 20.0, 24.0), Font::Body, t.dim);
                }
            }
            _ => {}
        }
        p.fill(R::new(a.x, a.y, a.w, a.h), card);
        p.fill(R::new(a.x, a.y, a.w, 1.0), line);
        self.with(|c, tb| self.draw_table(p, c, tb, spots));
    }

    fn draw_table(&self, p: &Painter, c: &Ctx, tb: &Table, spots: &mut Vec<(R, Hit)>) {
        let t = self.app.theme.get();
        let (_, card, line) = colors(&t);
        let (tp, hot, b, hh) = (self.tp.get(), self.hot.get(), self.body(), self.head_h());
        let head = R::new(b.x, b.y - hh, b.w, hh);
        let name_w = tb.cols[0].w.min(b.w);
        // The first column stays put; the rest scrolls behind it.
        let rest = R::new(b.x + name_w, head.y, (b.w - name_w).max(0.0), hh + b.h);
        let mut xs = vec![(b.x, tb.cols[0].def, name_w)];
        let mut x = b.x + name_w - tb.xscroll;
        for col in tb.shown().skip(1) {
            xs.push((x, col.def, col.w));
            x += col.w;
        }
        let shade = |h: f32| C(t.accent.0 & 0xffffff | ((if t.dark { 0x14 } else { 0x10 } as f32 + h * 144.0) as u32) << 24);

        // Rows first, so the headings and the pinned column cover them.
        let first = (tb.scroll / ROW) as usize;
        let last = (((tb.scroll + b.h) / ROW).ceil() as usize).min(tb.rows.len());
        let rows = || tb.rows.iter().enumerate().take(last).skip(first).map(|(i, r)| (i, r, R::new(b.x, b.y + i as f32 * ROW - tb.scroll, b.w, ROW)));
        let back = |p: &Painter, i: usize, row: &Row, r: R| {
            if tb.sel.contains(&row.key) {
                p.fill(r, C(t.accent.0 & 0xffffff | 0x40000000));
            } else if matches!(hot, Some(Hit::Row(n) | Hit::Chevron(n)) if n == i) {
                p.fill(r, t.hover);
            }
        };
        p.clip(R::new(rest.x, b.y, rest.w, b.h), || {
            for (i, row, r) in rows() {
                if matches!(row.key, Key::Group(_)) {
                    back(p, i, row, r);
                    continue;
                }
                for (x, d, w) in xs.iter().skip(1).filter(|x| x.0 + x.2 > rest.x && x.0 < rest.x + rest.w) {
                    let v = c.cell(tp, &row.key, d.id);
                    if let Some(h) = v.heat {
                        p.fill(R::new(*x, r.y, *w, ROW), shade(h));
                    }
                    let tr = R::new(x + 8.0, r.y, w - 16.0, ROW);
                    if d.right { p.text_right(&v.text, tr, Font::Body, t.text) } else { p.text(&v.text, tr, Font::Body, t.text, false) }
                }
                back(p, i, row, r);
            }
        });
        p.clip(R::new(b.x, b.y, name_w, b.h), || {
            for (i, row, r) in rows() {
                spots.push((R::new(r.x, r.y.max(b.y), r.w, (r.y + ROW).min(b.y + b.h) - r.y.max(b.y)), Hit::Row(i)));
                back(p, i, row, R::new(r.x, r.y, name_w, ROW));
                let group = matches!(row.key, Key::Group(_));
                let trees = !matches!(tp, Tp::Details | Tp::Services | Tp::History);
                let mut x = r.x + 4.0 + row.depth as f32 * 22.0;
                if trees {
                    let ch = R::new(x, r.y + 3.0, 24.0, 24.0);
                    if let Some(open) = row.open {
                        if hot == Some(Hit::Chevron(i)) {
                            p.round(ch, 4.0, t.hover);
                        }
                        p.glyph_small(if open { '\u{E70D}' } else { '\u{E76C}' }, ch, t.dim);
                        if ch.y + 24.0 > b.y {
                            spots.push((ch, Hit::Chevron(i)));
                        }
                    }
                    x += 26.0;
                }
                if !group {
                    let ir = R::new(x, r.y + 7.0, 16.0, 16.0);
                    let icon = match &row.key {
                        Key::App(_) | Key::Proc(_) => c.proc(&row.key).and_then(|p| p.info.icon.clone()),
                        Key::Win(h) => c.d.snap.wins.iter().find(|w| w.hwnd == *h).and_then(|w| c.d.proc(w.pid)).and_then(|p| p.info.icon.clone()),
                        Key::Startup(_) => c.startup_of(&row.key).and_then(|s| s.icon.clone()),
                        Key::History(_) => c.history_of(&row.key).and_then(|h| h.icon.clone()),
                        _ => None,
                    };
                    match icon {
                        Some(img) => p.image(&img, ir, 1.0),
                        None => p.glyph_small(match row.key {
                            Key::Service(_) => '\u{E713}',
                            Key::User(_) => '\u{E77B}',
                            _ => '\u{ECAA}',
                        }, R::new(x - 4.0, r.y, 24.0, ROW), t.dim),
                    }
                    x += 24.0;
                }
                let s = c.cell(tp, &row.key, "name").text;
                p.text(&s, R::new(x, r.y, (b.x + name_w - x - 6.0).max(0.0), ROW), if group { Font::Bold } else { Font::Body }, t.text, false);
            }
        });
        if xs.len() > 1 && tb.xscroll > 0.0 {
            p.fill(R::new(rest.x, b.y, 1.0, b.h), line);
        }

        // Headings.
        let one = |p: &Painter, x: f32, d: &ColDef, w: f32| {
            let r = R::new(x, head.y, w, hh);
            if hot == Some(Hit::Head(d.id)) {
                p.fill(r, t.hover);
            }
            if tb.sort == d.id {
                p.glyph_small(if tb.desc { '\u{E70D}' } else { '\u{E70E}' }, R::new(x + w / 2.0 - 8.0, head.y, 16.0, 10.0), t.dim);
            }
            let tr = R::new(x + 8.0, head.y + hh - 27.0, w - 14.0, 22.0);
            match c.total(d.id).filter(|_| tp.totals()) {
                Some(v) => {
                    p.text_right(&v, R::new(x + 4.0, head.y + 9.0, w - 12.0, 22.0), Font::Subtitle, t.text);
                    p.text_right(d.title, tr, Font::Small, t.dim);
                }
                None if d.right => p.text_right(d.title, tr, Font::Small, t.dim),
                None => p.text(d.title, tr, Font::Small, t.dim, false),
            }
            p.fill(R::new(x + w - 1.0, head.y + 6.0, 1.0, hh - 12.0), line);
        };
        p.clip(R::new(rest.x, head.y, rest.w, hh), || xs.iter().skip(1).for_each(|(x, d, w)| one(p, *x, d, *w)));
        p.clip(R::new(b.x, head.y, name_w, hh), || one(p, b.x, xs[0].1, name_w));
        p.fill(R::new(head.x, head.y + hh - 1.0, head.w, 1.0), line);
        for (i, (x, d, w)) in xs.iter().enumerate() {
            let (l, r) = if i == 0 { (*x, x + w) } else { (x.max(rest.x), (x + w).min(rest.x + rest.w)) };
            if r > l {
                spots.push((R::new(l, head.y, r - l, hh), Hit::Head(d.id)));
            }
        }
        for (i, (x, d, w)) in xs.iter().enumerate() {
            let e = x + w;
            if i == 0 || e > rest.x + 4.0 && e < rest.x + rest.w + 4.0 {
                spots.push((R::new(e - 4.0, head.y, 8.0, hh), Hit::Edge(d.id)));
            }
        }
        if let Some(x) = self.drop_at.get() {
            p.fill(R::new(x - 1.0, head.y, 2.0, hh), t.accent);
        }

        // Nothing to show.
        if tb.rows.is_empty() {
            let mid = b.y + (b.h / 3.0).min(120.0);
            let say = |s: &str, y: f32, f: Font| p.text(s, R::new(b.x, y, b.w, 24.0), f, if f == Font::Subtitle { t.text } else { t.dim }, true);
            let wait = match tp {
                Tp::Startup => self.startup.borrow().is_none(),
                Tp::History => self.history.borrow().is_none(),
                _ => c.d.snap.procs.is_empty(),
            };
            if wait {
                say("Loading...", mid, Font::Body);
            } else if !c.filter.is_empty() {
                say("No filter results", mid, Font::Subtitle);
                say("Try typing in a different name, publisher, or PID to filter.", mid + 26.0, Font::Body);
                let r = R::new(b.x + b.w / 2.0 - 60.0, mid + 62.0, 120.0, 32.0);
                p.round(r, 4.0, t.accent);
                p.text("Reset filter", r, Font::Body, on_accent(t.dark), true);
                spots.push((r, Hit::Cmd(Do::ResetFilter)));
            } else {
                say("No data available", mid, Font::Body);
            }
        }

        // Scroll bars, over the rows at the edges.
        let all = tb.rows.len() as f32 * ROW;
        if all > b.h {
            let track = R::new(b.x + b.w - 8.0, b.y, 12.0, b.h);
            let (hgt, grab) = ((b.h * b.h / all).max(28.0), matches!(self.drag.get(), Drag::V(..)) || hot == Some(Hit::VBar));
            let y = b.y + tb.scroll / (all - b.h) * (b.h - hgt);
            let bw = if grab { 7.0 } else { 3.0 };
            p.round(R::new(track.x + 11.0 - bw, y, bw, hgt), bw / 2.0, t.dim);
            spots.push((track, Hit::VBar));
        }
        let wide = tb.width();
        if wide > b.w {
            let track = R::new(b.x, b.y + b.h - 10.0, b.w - 10.0, 14.0);
            let (wid, grab) = ((track.w * b.w / wide).max(28.0), matches!(self.drag.get(), Drag::H(..)) || hot == Some(Hit::HBar));
            let x = track.x + tb.xscroll / (wide - b.w) * (track.w - wid);
            let bh = if grab { 7.0 } else { 3.0 };
            p.fill(R::new(b.x, b.y + b.h - 1.0, b.w, 5.0), card);
            p.round(R::new(x, track.y + 13.0 - bh, wid, bh), bh / 2.0, t.dim);
            spots.push((track, Hit::HBar));
        }
    }

    // ----- mouse and keys -----

    fn hit(&self, x: f32, y: f32) -> Option<Hit> {
        self.spots.borrow().iter().rev().find(|s| s.0.has(x, y)).map(|s| s.1)
    }
    fn point(&self, x: f32, y: f32) {
        let (b, s) = (self.body(), self.drag.get());
        match s {
            Drag::Edge(id, x0, w0) => {
                self.with(|_, t| {
                    if let Some(c) = t.cols.iter_mut().find(|c| c.def.id == id) {
                        c.w = (w0 + x - x0).clamp(40.0, 2000.0);
                    }
                });
                return self.refresh();
            }
            Drag::Head(id, x0, moved) => {
                if moved || (x - x0).abs() > 6.0 {
                    self.drag.set(Drag::Head(id, x0, true));
                    self.drop_at.set((id != "name").then(|| self.drop_target(x).1));
                    self.repaint();
                }
                return;
            }
            Drag::V(y0, s0) => {
                self.with(|_, t| {
                    let all = t.rows.len() as f32 * ROW;
                    let h = (b.h * b.h / all.max(1.0)).max(28.0);
                    t.scroll = (s0 + (y - y0) / (b.h - h).max(1.0) * (all - b.h)).clamp(0.0, (all - b.h).max(0.0));
                });
                return self.repaint();
            }
            Drag::H(x0, s0) => {
                self.with(|_, t| {
                    let (all, track) = (t.width(), b.w - 10.0);
                    let w = (track * b.w / all).max(28.0);
                    t.xscroll = (s0 + (x - x0) / (track - w).max(1.0) * (all - b.w)).clamp(0.0, (all - b.w).max(0.0));
                });
                return self.repaint();
            }
            Drag::None => {}
        }
        let h = self.hit(x, y);
        if h != self.hot.get() {
            self.hot.set(h);
            self.repaint();
            self.show_tip(h);
        }
    }
    fn show_tip(&self, h: Option<Hit>) {
        if h == self.tip.replace(h) {
            return;
        }
        let tip = match h {
            Some(Hit::Head(id)) => self.tp.get().columns().and_then(|c| c.iter().find(|c| c.id == id)).map(|c| if c.tip.is_empty() { c.title } else { c.tip }),
            Some(Hit::Cmd(d)) => self.commands().iter().find(|c| c.2 == d).map(|c| c.0).or(match d {
                Do::Settings if !self.nav_open() => Some("Settings"),
                Do::Admin if !self.nav_open() => Some("Run as administrator"),
                _ => None,
            }),
            Some(Hit::Nav(p)) if !self.nav_open() => Some(p.info().1),
            Some(Hit::Burger) => Some("Navigation pane"),
            _ => None,
        };
        self.app.show_tip(tip.unwrap_or(""));
    }
    /// The column a dragged heading lands in front of, and where that is.
    fn drop_target(&self, x: f32) -> (Option<&'static str>, f32) {
        let b = self.body();
        self.with(|_, t| {
            let mut at = b.x + t.cols[0].w - t.xscroll;
            for c in t.shown().skip(1) {
                if x < at + c.w / 2.0 {
                    return (Some(c.def.id), at);
                }
                at += c.w;
            }
            (None, at)
        })
        .unwrap_or((None, 0.0))
    }
    fn press(&self, x: f32, y: f32) {
        let hit = self.hit(x, y);
        let keys = |k: VIRTUAL_KEY| unsafe { GetKeyState(k.0 as i32) } < 0;
        let drag = match hit {
            Some(Hit::Edge(id)) => Drag::Edge(id, x, self.with(|_, t| t.cols.iter().find(|c| c.def.id == id).map_or(0.0, |c| c.w)).unwrap_or(0.0)),
            Some(Hit::Head(id)) => Drag::Head(id, x, false),
            Some(Hit::VBar) => Drag::V(y, self.with(|_, t| t.scroll).unwrap_or(0.0)),
            Some(Hit::HBar) => Drag::H(x, self.with(|_, t| t.xscroll).unwrap_or(0.0)),
            Some(Hit::Row(i)) => {
                self.with(|_, t| t.select(i, keys(VK_CONTROL), keys(VK_SHIFT)));
                self.repaint();
                Drag::None
            }
            None if self.tp.get().columns().is_some() => {
                self.with(|_, t| t.sel.clear());
                self.repaint();
                Drag::None
            }
            _ => Drag::None,
        };
        self.drag.set(drag);
        if drag != Drag::None {
            unsafe {
                SetCapture(self.hwnd());
            }
        }
    }
    fn release(&self, x: f32, y: f32) {
        let drag = self.drag.replace(Drag::None);
        self.drop_at.set(None);
        if drag != Drag::None {
            unsafe {
                let _ = ReleaseCapture();
            }
        }
        match drag {
            Drag::Head(id, _, moved) => {
                let to = self.drop_target(x).0;
                self.with(|_, t| if moved { if to != Some(id) { t.move_col(id, to) } } else { t.sort_by(id) });
                self.keep_layout();
                return self.refresh();
            }
            Drag::Edge(..) => return self.keep_layout(),
            Drag::V(..) | Drag::H(..) => return self.repaint(),
            Drag::None => {}
        }
        match self.hit(x, y) {
            Some(Hit::Burger) => {
                cfg::set_quietly("task.nav", if cfg::on("task.nav") { "0" } else { "1" });
                self.place_edit();
                self.refresh();
            }
            Some(Hit::Nav(p)) => self.show_page(p),
            Some(Hit::Cmd(d)) if self.may(d) => self.run(d),
            Some(Hit::Chevron(i)) => {
                if let Some(k) = self.with(|_, t| t.rows.get(i).map(|r| r.key.clone())).flatten() {
                    self.toggle(&k);
                }
            }
            Some(Hit::Perf(Spot::Res(r))) => {
                self.perf.borrow_mut().res = r;
                self.repaint();
            }
            Some(Hit::Perf(Spot::Engine(l, i))) => self.engine_menu(l, i),
            _ => {}
        }
    }
    fn double(&self, x: f32, y: f32) {
        match self.hit(x, y) {
            Some(Hit::Edge(id)) => self.fit(id),
            Some(Hit::Row(i)) => {
                self.press(x, y);
                let r = self.with(|_, t| t.rows.get(i).cloned()).flatten();
                match r {
                    Some(r) if r.open.is_some() => self.toggle(&r.key),
                    Some(Row { key: Key::Win(_), .. }) => self.run(Do::SwitchTo),
                    _ => {}
                }
            }
            // Task Manager shrinks to the graph, or to the list, and back.
            Some(Hit::Perf(Spot::Graph)) => self.run(Do::Summary),
            Some(Hit::Perf(Spot::Res(_))) => {
                let now = self.perf.borrow().summary;
                self.perf.borrow_mut().summary = if now == 2 { 0 } else { 2 };
                self.repaint();
            }
            _ => self.press(x, y),
        }
    }
    /// As wide as its longest text.
    fn fit(&self, id: &str) {
        let tp = self.tp.get();
        self.with(|c, t| {
            let g = &self.app.gfx;
            let title = t.cols.iter().find(|c| c.def.id == id).map_or("", |c| c.def.title);
            let w = t.rows.iter().map(|r| g.text_width(&c.cell(tp, &r.key, id).text, Font::Body) + if id == "name" { 64.0 + r.depth as f32 * 22.0 } else { 20.0 }).fold(g.text_width(title, Font::Small) + 20.0, f32::max);
            if let Some(c) = t.cols.iter_mut().find(|c| c.def.id == id) {
                c.w = w.min(1200.0).ceil();
            }
        });
        self.keep_layout();
        self.refresh();
    }
    fn wheel(&self, d: f32, x: f32, across: bool) {
        let b = self.body();
        if self.tp.get() == Tp::Performance {
            let (d2, pc) = (self.data.borrow().clone(), self.pc.borrow().clone());
            let mut p = self.perf.borrow_mut();
            let h = perf::Area { y: &d2.snap.sys, pc: &pc, perf: &p, t: self.app.theme.get(), hot: None }.side_height();
            if x > self.nav_w() {
                p.scroll = (p.scroll - d).clamp(0.0, (h - self.area().h).max(0.0));
            }
            drop(p);
            return self.repaint();
        }
        self.with(|_, t| {
            if across {
                t.xscroll = (t.xscroll - d).clamp(0.0, (t.width() - b.w).max(0.0));
            } else {
                t.scroll = (t.scroll - d).clamp(0.0, (t.rows.len() as f32 * ROW - b.h).max(0.0));
            }
        });
        self.repaint();
    }
    fn key_down(&self, k: VIRTUAL_KEY) -> bool {
        let down = |k: VIRTUAL_KEY| unsafe { GetKeyState(k.0 as i32) } < 0;
        let (ctrl, shift) = (down(VK_CONTROL), down(VK_SHIFT));
        let perf = self.tp.get() == Tp::Performance;
        match (k, ctrl) {
            (VK_F5, _) => self.run(Do::Refresh),
            (VK_F, true) | (VK_E, true) | (VK_F3, _) => self.focus_search(),
            (VK_C, true) => self.run(Do::Copy),
            (VK_A, true) => {
                self.with(|_, t| if t.multi { t.sel = t.rows.iter().map(|r| r.key.clone()).collect() });
                self.repaint();
            }
            (VK_DELETE, _) if !perf && matches!(self.tp.get(), Tp::Processes | Tp::Details | Tp::Users) => {
                if self.may(Do::End) {
                    self.run(Do::End);
                }
            }
            (VK_UP | VK_DOWN, _) if perf => {
                let all = perf::resources(&self.data.borrow().snap.sys);
                let mut p = self.perf.borrow_mut();
                let i = all.iter().position(|r| *r == p.res).unwrap_or(0);
                let n = if k == VK_UP { i.saturating_sub(1) } else { (i + 1).min(all.len() - 1) };
                p.res = all[n];
                drop(p);
                self.repaint();
            }
            (VK_LEFT | VK_RIGHT, _) => {
                let r = self.key().and_then(|k| self.with(|_, t| t.index(&k).map(|i| (i, t.rows[i].clone()))).flatten());
                let Some((i, r)) = r else { return true };
                match (k == VK_RIGHT, r.open) {
                    (true, Some(false)) | (false, Some(true)) => self.toggle(&r.key),
                    // From a child to its parent.
                    (false, _) if r.depth > 0 => {
                        self.with(|_, t| {
                            if let Some(up) = (0..i).rev().find(|j| t.rows[*j].depth < r.depth) {
                                t.select(up, false, false);
                            }
                        });
                        self.reveal();
                    }
                    _ => {}
                }
            }
            (VK_UP | VK_DOWN | VK_HOME | VK_END | VK_PRIOR | VK_NEXT, _) if !perf => {
                let page = (self.body().h / ROW).max(2.0) as usize - 1;
                self.with(|_, t| {
                    if t.rows.is_empty() {
                        return;
                    }
                    let (last, at) = (t.rows.len() - 1, t.focus.as_ref().and_then(|k| t.index(k)));
                    let n = match (k, at) {
                        (VK_HOME, _) => 0,
                        (VK_END, _) => last,
                        (_, None) => 0,
                        (VK_UP, Some(i)) => i.saturating_sub(1),
                        (VK_DOWN, Some(i)) => (i + 1).min(last),
                        (VK_PRIOR, Some(i)) => i.saturating_sub(page),
                        (_, Some(i)) => (i + page).min(last),
                    };
                    t.select(n, false, shift);
                });
                self.reveal();
            }
            (VK_RETURN, _) => {
                if self.may(Do::Expand) || self.may(Do::Collapse) {
                    self.run(Do::Expand);
                }
            }
            (VK_APPS, _) => self.keyboard_menu(),
            (VK_F10, _) if shift => self.keyboard_menu(),
            // Pages, as Ctrl+Page Up and Down change them elsewhere, stay with Tab.
            (VK_TAB, false) => {
                let i = PAGES.iter().position(|p| p.0 == self.tp.get()).unwrap_or(0);
                let n = PAGES.len();
                self.show_page(PAGES[(i + if shift { n - 1 } else { 1 }) % n].0);
            }
            _ => return false,
        }
        true
    }
    fn keyboard_menu(&self) {
        if self.tp.get() == Tp::Performance {
            let r = self.on_screen(self.area());
            return self.context(None, POINT { x: r.left + 40, y: r.top + 40 }, true);
        }
        self.reveal();
        let b = self.body();
        let Some((i, y)) = self.with(|_, t| t.focus.as_ref().and_then(|k| t.index(k)).map(|i| (i, i as f32 * ROW - t.scroll))).flatten() else { return };
        let r = self.on_screen(R::new(b.x + 40.0, b.y + y, 10.0, ROW));
        self.context(Some(Hit::Row(i)), POINT { x: r.left, y: r.bottom }, true);
    }
    /// Typing the start of a name goes to it.
    fn type_ahead(&self, ch: char) {
        if ch.is_control() || self.tp.get() == Tp::Performance {
            return;
        }
        let now = unsafe { windows::Win32::System::SystemInformation::GetTickCount64() };
        let s = {
            let mut t = self.typed.borrow_mut();
            if now - t.1 > 1000 {
                t.0.clear();
            }
            t.0.extend(ch.to_lowercase());
            t.1 = now;
            t.0.clone()
        };
        let tp = self.tp.get();
        self.with(|c, t| {
            let at = t.focus.as_ref().and_then(|k| t.index(k)).unwrap_or(0);
            // One letter again and again goes from match to match.
            let from = if s.chars().count() == 1 { at + 1 } else { at };
            let n = t.rows.len();
            let found = (0..n).map(|i| (from + i) % n).find(|i| !matches!(t.rows[*i].key, Key::Group(_)) && c.cell(tp, &t.rows[*i].key, "name").text.to_lowercase().starts_with(&s));
            if let Some(i) = found {
                t.select(i, false, false);
            }
        });
        self.reveal();
    }
    pub fn focus_search(&self) {
        if self.tp.get().columns().is_some() {
            unsafe {
                let _ = SetFocus(Some(self.edit.get()));
                SendMessageW(self.edit.get(), EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(-1)));
            }
        }
    }
    fn searched(&self) {
        let mut b = [0u16; 200];
        let n = unsafe { GetWindowTextW(self.edit.get(), &mut b) } as usize;
        *self.filter.borrow_mut() = String::from_utf16_lossy(&b[..n]);
        self.with(|_, t| t.scroll = 0.0);
        self.refresh();
    }
}

fn res_item(text: &str, r: Res) -> Item {
    Item::new(text, '\0', move || {
        if let Some(p) = page() {
            p.perf.borrow_mut().res = r;
            p.repaint();
        }
    })
}
fn set_col(id: &'static str, on: bool) {
    let Some(p) = page() else { return };
    p.with(|_, t| {
        if let Some(c) = t.cols.iter_mut().find(|c| c.def.id == id) {
            c.shown = on;
        }
        // A hidden column can't show the order, so the names take over.
        if !on && t.sort == id {
            (t.sort, t.desc) = ("name", false);
        }
    });
    p.keep_layout();
    p.refresh();
}
fn reason(e: &Error, admin: bool) -> String {
    if e.code() == E_ACCESSDENIED && !admin { NEED_ADMIN.into() } else { format!("The operation could not be completed.\n\n{}", e.message().trim()) }
}
fn said(r: Result<String>, head: &str, admin: bool) -> News {
    match r {
        Ok(f) => News::Said(head.into(), format!("The file has been successfully created.\n\nThe file is located at:\n{f}"), Some(f)),
        Err(e) => News::Said(head.into(), reason(&e, admin), None),
    }
}
/// The program of a command line and the rest, with quotes and known paths
/// that have spaces taken into account.
fn split(line: &str) -> (String, String) {
    if let Some(r) = line.strip_prefix('"') {
        let (a, b) = r.split_once('"').unwrap_or((r, ""));
        return (a.into(), b.trim().into());
    }
    if std::path::Path::new(line).exists() || line.contains("://") {
        return (line.into(), String::new());
    }
    let (a, b) = line.split_once(' ').unwrap_or((line, ""));
    (a.into(), b.trim().into())
}
/// Starts a program as administrator, after Windows asked.
fn run_as(h: HWND, file: &str, args: &str, dir: Option<&str>) -> bool {
    use windows::Win32::UI::Shell::*;
    let (f, a, d) = (HSTRING::from(file), HSTRING::from(args), HSTRING::from(dir.unwrap_or("")));
    let mut i = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_FLAG_NO_UI,
        hwnd: h,
        lpVerb: w!("runas"),
        lpFile: PCWSTR(f.as_ptr()),
        lpParameters: PCWSTR(a.as_ptr()),
        lpDirectory: if d.is_empty() { PCWSTR::null() } else { PCWSTR(d.as_ptr()) },
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    unsafe { ShellExecuteExW(&mut i) }.is_ok()
}

unsafe extern "system" fn edit_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM, _: usize, _: usize) -> LRESULT {
    unsafe {
        match m {
            WM_KEYDOWN => {
                let k = VIRTUAL_KEY(w.0 as u16);
                if let Some(p) = page() {
                    match k {
                        VK_ESCAPE => {
                            p.run(Do::ResetFilter);
                            let _ = SetFocus(Some(p.hwnd()));
                            return LRESULT(0);
                        }
                        VK_RETURN | VK_DOWN | VK_TAB => {
                            let _ = SetFocus(Some(p.hwnd()));
                            if p.key().is_none() {
                                p.key_down(VK_HOME);
                            }
                            return LRESULT(0);
                        }
                        _ => {}
                    }
                }
            }
            WM_CHAR if matches!(w.0, 9 | 13 | 27) => return LRESULT(0),
            WM_SETFOCUS | WM_KILLFOCUS => {
                if let Some(p) = page() {
                    p.repaint();
                }
            }
            WM_NCDESTROY => {
                let _ = RemoveWindowSubclass(h, Some(edit_proc), 1);
            }
            _ => {}
        }
        DefSubclassProc(h, m, w, l)
    }
}

unsafe extern "system" fn wndproc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        let Some(p) = page().filter(|p| p.hwnd() == h) else { return DefWindowProcW(h, m, w, l) };
        let s = p.scale();
        let pos = || ((l.0 & 0xffff) as i16 as f32 / s, (l.0 >> 16 & 0xffff) as i16 as f32 / s);
        match m {
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(h, &mut ps);
                p.paint(dc);
                let _ = EndPaint(h, &ps);
            }
            WM_ERASEBKGND => return LRESULT(1),
            WM_SIZE => {
                p.place_edit();
                p.refresh();
            }
            WM_NEWS => p.news(),
            WM_MOUSEMOVE => {
                let (x, y) = pos();
                let mut tme = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: h, dwHoverTime: 0 };
                let _ = TrackMouseEvent(&mut tme);
                p.point(x, y);
            }
            WM_MOUSELEAVE => {
                p.hot.set(None);
                p.show_tip(None);
                p.repaint();
            }
            WM_SETCURSOR if matches!(p.hot.get(), Some(Hit::Edge(_))) && l.0 as u32 & 0xffff == HTCLIENT => {
                SetCursor(LoadCursorW(None, IDC_SIZEWE).ok());
                return LRESULT(1);
            }
            WM_LBUTTONDOWN => {
                let _ = SetFocus(Some(h));
                let (x, y) = pos();
                p.press(x, y);
            }
            WM_LBUTTONDBLCLK => {
                let (x, y) = pos();
                p.double(x, y);
            }
            WM_LBUTTONUP => {
                let (x, y) = pos();
                p.release(x, y);
            }
            WM_CAPTURECHANGED => {
                p.drag.set(Drag::None);
                p.drop_at.set(None);
            }
            WM_RBUTTONUP => {
                let _ = SetFocus(Some(h));
                let (x, y) = pos();
                let mut at = POINT { x: (l.0 & 0xffff) as i16 as i32, y: (l.0 >> 16 & 0xffff) as i16 as i32 };
                let _ = ClientToScreen(h, &mut at);
                p.context(p.hit(x, y), at, false);
            }
            WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
                let mut pt = POINT { x: (l.0 & 0xffff) as i16 as i32, y: (l.0 >> 16 & 0xffff) as i16 as i32 };
                let _ = ScreenToClient(h, &mut pt);
                let d = (w.0 >> 16) as i16 as f32 / 120.0 * 90.0;
                let across = m == WM_MOUSEHWHEEL || w.0 & 4 != 0;
                p.wheel(if m == WM_MOUSEHWHEEL { -d } else { d }, pt.x as f32 / s, across);
            }
            WM_KEYDOWN | WM_SYSKEYDOWN => {
                if !p.key_down(VIRTUAL_KEY(w.0 as u16)) {
                    return DefWindowProcW(h, m, w, l);
                }
            }
            WM_CHAR => p.type_ahead(char::from_u32(w.0 as u32).unwrap_or('\0')),
            WM_COMMAND if w.0 >> 16 == EN_CHANGE as usize => p.searched(),
            WM_CTLCOLOREDIT => {
                let t = p.app.theme.get();
                let dc = HDC(w.0 as _);
                SetTextColor(dc, t.text.colorref());
                SetBkColor(dc, t.field.colorref());
                return LRESULT(p.brush.get().0 as isize);
            }
            _ => return DefWindowProcW(h, m, w, l),
        }
        LRESULT(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn typed_commands_split() {
        let s = |x: &str| split(x);
        assert_eq!(s("notepad a b.txt"), ("notepad".into(), "a b.txt".into()));
        assert_eq!(s(r#""C:\a b\c.exe" /x"#), (r"C:\a b\c.exe".into(), "/x".into()));
        assert_eq!(s(r"C:\Program Files"), (r"C:\Program Files".into(), String::new()));
        assert_eq!(s("https://a.b/c d").0, "https://a.b/c d");
    }
    #[test]
    fn denied_actions_point_to_the_way_out() {
        assert_eq!(reason(&E_ACCESSDENIED.into(), false), NEED_ADMIN);
        assert!(reason(&E_ACCESSDENIED.into(), true).starts_with("The operation could not"));
    }
}
