//! The main window: tab strip, navigation bar, command bar and input handling around the hosted file views.
use crate::gfx::*;
use crate::menu::{self, Item, Menu};
use crate::shell::*;
use crate::doc::{self, Doc, Spec};
use crate::settings::{self as cfg};
use crate::tab::{Kind, Lazy, Tab, cmd};
use crate::term::page::Pg;
use crate::term::{self, config};
use crate::theme::Theme;
use crate::{assoc, context, dnd, extract, leave, search, session, taskman, uia, update};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::DataExchange::IsClipboardFormatAvailable;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::Controls::*;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

const TABS_H: f32 = 40.0;
const NAV_H: f32 = 48.0;
const CMD_Y: f32 = TABS_H + NAV_H;
const TOP_H: f32 = 136.0;
const CAPTION_W: f32 = 146.0;
/// The app icon in front of the first tab.
const ICON_W: f32 = 40.0;

const WM_ADDRESS: u32 = WM_APP + 1;
const WM_CHILDREN: u32 = WM_APP + 2;
/// Posted by the accessibility tree to press element `wParam`.
pub const WM_PRESS: u32 = WM_APP + 4;
const WM_FOCUS_VIEW: u32 = WM_APP + 5;
const WM_FOUND: u32 = WM_APP + 6;
const WM_OPEN_DOCS: u32 = WM_APP + 7;
/// Closes tab `wParam` once the current message is done.
const WM_CLOSE_TAB: u32 = WM_APP + 8;
/// An encrypted archive waits for its password.
const WM_PASSWORD: u32 = WM_APP + 20;
/// Another window asks for tab `wParam` to be shown.
const WM_SHOW_TAB: u32 = WM_APP + 21;
/// Another window, which is closing Oxide, has everything ready.
const WM_LEAVE: u32 = WM_APP + 22;
const T_STATUS: usize = 1;
const T_SEARCH: usize = 2;
const T_SAVE: usize = 3;
const T_TREE: usize = 4;
const T_ASSOC: usize = 5;
const T_EXTRACT: usize = 6;
const T_RING: usize = 7;
/// While Oxide waits for programs before it closes.
const T_LEAVE: usize = 8;
/// The window has lasted long enough to be brought back after a crash.
const T_LASTED: usize = 9;
/// Is it time to look for an update?
const T_UPDATE: usize = 10;
const EN_CHANGE_CODE: usize = 0x300;

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Panes {
    pub nav: bool,
    pub details: bool,
    pub preview: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Cmd {
    Back,
    Forward,
    Up,
    Refresh,
    New,
    Cut,
    Copy,
    Paste,
    Rename,
    Share,
    Delete,
    Sort,
    View,
    More,
    Details,
    Extract,
    Wallpaper,
    EmptyBin,
    RestoreAll,
    Settings,
}
const CMDS: [Cmd; 20] = [
    Cmd::Back, Cmd::Forward, Cmd::Up, Cmd::Refresh, Cmd::New, Cmd::Cut, Cmd::Copy, Cmd::Paste, Cmd::Rename, Cmd::Share, Cmd::Delete,
    Cmd::Sort, Cmd::View, Cmd::More, Cmd::Details, Cmd::Extract, Cmd::Wallpaper, Cmd::EmptyBin, Cmd::RestoreAll, Cmd::Settings,
];

/// What a window opens with.
pub enum Start {
    Folder(Pidl),
    Doc(Spec),
    Terminal(term::Spec),
    Settings(Pg),
    TaskMan(taskman::Tp),
}
impl Start {
    /// Reads a saved tab or a command-line argument: a folder,
    /// `oxide:terminal|profile|folder`, `oxide:settings|page`,
    /// `oxide:taskmgr|page`, `oxide:home` (where new tabs start) or
    /// `oxide:note` (an empty document).
    pub fn parse(s: &str) -> Option<Start> {
        match s {
            "oxide:home" => return session::home().ok().map(Start::Folder),
            "oxide:note" => return Some(Start::Doc(Spec::default())),
            _ => {}
        }
        if let Some(g) = s.strip_prefix(session::DOC) {
            return Some(Start::Doc(Spec { ghost: Some(g.into()), ..Default::default() }));
        }
        if let Some(spec) = term::Spec::parse(s) {
            return Some(Start::Terminal(spec));
        }
        if let Some(rest) = s.strip_prefix("oxide:settings") {
            return Some(Start::Settings(Pg::parse(rest.trim_start_matches('|'))));
        }
        if let Some(rest) = s.strip_prefix("oxide:taskmgr") {
            return Some(Start::TaskMan(taskman::Tp::parse(rest.trim_start_matches('|')).unwrap_or_else(taskman::Tp::start)));
        }
        Pidl::parse(&clean_address(s)).ok().map(Start::Folder)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Hot {
    Tab(u32),
    Close(u32),
    /// Oxide's icon in front of the tabs: a menu of new windows.
    AppIcon,
    NewTab,
    /// The caret beside "+": the new tab dropdown.
    NewMenu,
    Cmd(Cmd),
    Crumb(usize),
    Arrow(usize),
    Overflow,
    Address,
    /// The ring that shows extractions.
    Ring,
}
impl Hot {
    fn key(self) -> usize {
        match self {
            Hot::NewTab => 1,
            Hot::Overflow => 2,
            Hot::Address => 3,
            Hot::NewMenu => 4,
            Hot::AppIcon => 5,
            Hot::Ring => 6,
            Hot::Cmd(c) => 100 + c as usize,
            Hot::Crumb(i) => 1000 + i,
            Hot::Arrow(i) => 2000 + i,
            Hot::Tab(i) => 10_000 + i as usize * 2,
            Hot::Close(i) => 10_001 + i as usize * 2,
        }
    }
    fn from_key(k: usize) -> Option<Hot> {
        Some(match k {
            1 => Hot::NewTab,
            2 => Hot::Overflow,
            3 => Hot::Address,
            4 => Hot::NewMenu,
            5 => Hot::AppIcon,
            6 => Hot::Ring,
            100..1000 => Hot::Cmd(*CMDS.get(k - 100)?),
            1000..2000 => Hot::Crumb(k - 1000),
            2000..3000 => Hot::Arrow(k - 2000),
            k if k >= 10_000 && k % 2 == 0 => Hot::Tab((k as u32 - 10_000) / 2),
            k if k >= 10_000 => Hot::Close((k as u32 - 10_000) / 2),
            _ => return None,
        })
    }
}

#[derive(Clone)]
struct Spot {
    r: R,
    id: Hot,
    name: String,
    enabled: bool,
}

struct Crumb {
    title: String,
    pidl: Pidl,
}

#[derive(Default, Clone)]
struct Status {
    items: i32,
    selected: i32,
    can_edit: bool,
    can_paste: bool,
    zip: bool,
    image: bool,
    bin: bool,
}

pub struct App {
    hwnd: Cell<HWND>,
    pub gfx: Rc<Gfx>,
    pub theme: Cell<Theme>,
    tabs: RefCell<Vec<Rc<Tab>>>,
    /// The "Update Available" tab, at the right edge and not one of `tabs`.
    update: RefCell<Option<Rc<Tab>>>,
    active: Cell<u32>,
    next: Cell<u32>,
    pub panes: Cell<Panes>,
    spots: RefCell<Vec<Spot>>,
    crumbs: RefCell<Vec<Crumb>>,
    hot: Cell<Option<Hot>>,
    pressed: Cell<Option<Hot>>,
    press_at: Cell<(f32, f32)>,
    drag_tab: Cell<bool>,
    addr: Cell<HWND>,
    search: Cell<HWND>,
    tip: Cell<HWND>,
    font: Cell<HFONT>,
    field_brush: Cell<HBRUSH>,
    editing: Cell<bool>,
    muting: Cell<bool>,
    status: RefCell<Status>,
    saved_placement: Cell<Option<(WINDOWPLACEMENT, i32)>>,
    pub bypass_menu: Cell<bool>,
    /// The navigation pane may still highlight the previous folder.
    tree_stale: Cell<bool>,
    /// `tab::hides`, as the folder views were last filled by.
    hides: Cell<crate::tab::Hides>,
    closing: Cell<bool>,
    /// The tab that was in front before the update tab.
    before_update: Cell<u32>,
    asked_once: Cell<bool>,
    /// Terminal tabs that ended while Oxide waits to close, with their places.
    parked: RefCell<Vec<(usize, Rc<Tab>)>>,
    /// See `session::State`.
    tries: Cell<u32>,
    /// Files and places handed over by another Oxide process, opened after the hand-over.
    incoming: RefCell<Vec<assoc::Incoming>>,
    extracts: extract::panel::Panel,
}

thread_local! {
    static APP: Cell<Option<&'static App>> = const { Cell::new(None) };
}
pub fn app() -> Option<&'static App> {
    APP.get()
}

struct Address {
    text: String,
    dir: Option<String>,
    found: Option<(Pidl, bool)>,
}
struct Found {
    tab: u32,
    base: Pidl,
    query: String,
    results: Option<Pidl>,
}
struct Children {
    spot: Hot,
    list: Vec<(String, Pidl, Option<Image>)>,
}

impl App {
    /// Builds the window. It lives for the whole process, hence `'static`.
    pub fn start(starts: Vec<Start>, active: usize, state: &session::State) -> Result<&'static App> {
        let theme = Theme::current();
        theme.apply_process();
        let a: &'static App = Box::leak(Box::new(App {
            hwnd: Cell::default(),
            gfx: Rc::new(Gfx::new()?),
            theme: Cell::new(theme),
            tabs: Default::default(),
            update: Default::default(),
            active: Cell::new(0),
            next: Cell::new(1),
            panes: Cell::new(state.panes),
            spots: Default::default(),
            crumbs: Default::default(),
            hot: Cell::new(None),
            pressed: Cell::new(None),
            press_at: Cell::new((0.0, 0.0)),
            drag_tab: Cell::new(false),
            addr: Cell::default(),
            search: Cell::default(),
            tip: Cell::default(),
            font: Cell::default(),
            field_brush: Cell::default(),
            editing: Cell::new(false),
            muting: Cell::new(false),
            status: Default::default(),
            saved_placement: Cell::new(None),
            bypass_menu: Cell::new(false),
            tree_stale: Cell::new(false),
            hides: Cell::new(crate::tab::hides()),
            closing: Cell::new(false),
            before_update: Cell::new(0),
            asked_once: Cell::new(false),
            parked: Default::default(),
            tries: Cell::new(state.tries),
            incoming: Default::default(),
            extracts: Default::default(),
        }));
        APP.set(Some(a));
        let mut active_id = None;
        for (i, s) in starts.into_iter().enumerate() {
            // What is there already is shown instead of opened again.
            let there = a.tabs.borrow().iter().find(|t| match (&s, &t.kind) {
                (Start::Settings(_), Kind::Settings(_)) | (Start::TaskMan(_), Kind::TaskMan(_)) => true,
                (Start::Doc(Spec { path: Some(p), ghost: None, .. }), Kind::Doc(d)) => d.path.borrow().as_ref().is_some_and(|q| same_file(p, q)),
                _ => false,
            }).map(|t| t.id);
            if let Some(id) = there {
                if i == active {
                    active_id = Some(id);
                }
                continue;
            }
            let id = a.next.replace(a.next.get() + 1);
            let tab = match s {
                Start::Folder(p) => Some(Tab::new(id, p)),
                Start::Doc(spec) => match Doc::new(a, id, spec.clone()) {
                    Ok(d) => {
                        d.save_ghost();
                        Some(Tab::other(id, Kind::Doc(d), session::home()?))
                    }
                    Err(e) => {
                        session::log(&e);
                        // A file of the last session that is gone is left out.
                        if spec.ghost.is_none() {
                            let m = HSTRING::from(e);
                            unsafe {
                                MessageBoxW(None, &m, w!("Oxide"), MB_OK | MB_ICONERROR);
                            }
                        }
                        None
                    }
                },
                Start::Terminal(spec) => Some(Tab::other(id, Kind::Terminal(Lazy::new(spec)), session::home()?)),
                Start::Settings(pg) => Some(Tab::other(id, Kind::Settings(Lazy::new(pg)), session::home()?)),
                // Another window may have it open already, and there is one.
                Start::TaskMan(_) if taskman::elsewhere(HWND::default(), taskman::ASK) => None,
                Start::TaskMan(p) => Some(Tab::other(id, Kind::TaskMan(Lazy::new(p)), session::home()?)),
            };
            if let Some(t) = tab {
                if i == active {
                    active_id = Some(id);
                }
                a.tabs.borrow_mut().push(Rc::new(t));
            }
        }
        if a.tabs.borrow().is_empty() {
            let id = a.next.replace(a.next.get() + 1);
            a.tabs.borrow_mut().push(Rc::new(Tab::new(id, session::home()?)));
        }
        let first = active_id.or(a.tabs.borrow().first().map(|t| t.id)).unwrap_or(0);
        a.active.set(first);
        if cfg::windows().is_empty() {
            extract::sweep();
        }
        unsafe {
            let inst = GetModuleHandleW(None)?;
            let wc = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                style: CS_DBLCLKS,
                lpfnWndProc: Some(wndproc),
                hInstance: inst.into(),
                hCursor: LoadCursorW(None, IDC_ARROW)?,
                hIcon: app_icon(SM_CXICON),
                hIconSm: app_icon(SM_CXSMICON),
                lpszClassName: w!("OxideWindow"),
                ..Default::default()
            };
            RegisterClassExW(&wc);
            let style = WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN;
            CreateWindowExW(Default::default(), w!("OxideWindow"), w!("Oxide"), style, CW_USEDEFAULT, CW_USEDEFAULT, 1200, 760, None, None, Some(inst.into()), None)?;
            cfg::mark_home(a.hwnd());
            a.create_controls()?;
            a.extracts.create(a.hwnd())?;
            theme.apply_window(a.hwnd());
            a.frame();
            let mut show = SW_SHOWNORMAL;
            let s = a.scale();
            let _ = SetWindowPos(a.hwnd(), None, 0, 0, (1200.0 * s) as i32, (760.0 * s) as i32, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED);
            if let Some(r) = state.rect
                && !MonitorFromRect(&r, MONITOR_DEFAULTTONULL).is_invalid()
            {
                let _ = SetWindowPos(a.hwnd(), None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
                if state.maximized {
                    show = SW_SHOWMAXIMIZED;
                }
            }
            let _ = ShowWindow(a.hwnd(), show);
            let _ = UpdateWindow(a.hwnd());
        }
        a.activate(first);
        let target: windows::Win32::System::Ole::IDropTarget = dnd::Target::new(a).into();
        unsafe {
            let _ = windows::Win32::System::Ole::RegisterDragDrop(a.hwnd(), &target);
            // Windows without administrator rights may ask one that has them.
            let _ = ChangeWindowMessageFilterEx(a.hwnd(), taskman::show_message(), MSGFLT_ALLOW, None);
            // After an update: are text files still Oxide's?
            SetTimer(Some(a.hwnd()), T_ASSOC, 2500, None);
            SetTimer(Some(a.hwnd()), T_EXTRACT, 100, None);
            SetTimer(Some(a.hwnd()), T_LASTED, 11_000, None);
            SetTimer(Some(a.hwnd()), T_UPDATE, 2000, None);
        }
        a.update_changed();
        a.save();
        Ok(a)
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd.get()
    }
    fn scale(&self) -> f32 {
        unsafe { GetDpiForWindow(self.hwnd()).max(96) as f32 / 96.0 }
    }
    /// Client size in DIPs.
    fn size(&self) -> (f32, f32) {
        let mut r = RECT::default();
        unsafe {
            let _ = GetClientRect(self.hwnd(), &mut r);
        }
        let s = self.scale();
        (r.right as f32 / s, r.bottom as f32 / s)
    }

    fn create_controls(&self) -> Result<()> {
        unsafe {
            let inst = Some(GetModuleHandleW(None)?.into());
            let style = WS_CHILD | WINDOW_STYLE(ES_AUTOHSCROLL as u32);
            let h = Some(self.hwnd());
            let edit = |id: isize, style| CreateWindowExW(Default::default(), w!("EDIT"), None, style, 0, 0, 10, 10, h, Some(HMENU(id as _)), inst, None);
            self.addr.set(edit(1, style)?);
            self.search.set(edit(2, style | WS_VISIBLE)?);
            let _ = SHAutoComplete(self.addr.get(), SHACF_FILESYS_DIRS | SHACF_AUTOSUGGEST_FORCE_ON);
            let tip = CreateWindowExW(WS_EX_TOPMOST, TOOLTIPS_CLASSW, None, WS_POPUP | WINDOW_STYLE(TTS_ALWAYSTIP | TTS_NOPREFIX), 0, 0, 0, 0, h, None, inst, None)?;
            self.tip.set(tip);
            let ti = self.tool(w!(""));
            SendMessageW(tip, TTM_ADDTOOLW, None, Some(LPARAM(&ti as *const _ as isize)));
        }
        self.control_theme();
        self.control_font();
        Ok(())
    }
    fn tool(&self, text: PCWSTR) -> TTTOOLINFOW {
        let mut rect = RECT::default();
        unsafe {
            let _ = GetClientRect(self.hwnd(), &mut rect);
        }
        TTTOOLINFOW {
            cbSize: size_of::<TTTOOLINFOW>() as u32,
            uFlags: TTF_SUBCLASS,
            hwnd: self.hwnd(),
            uId: 1,
            rect,
            lpszText: PWSTR(text.0 as _),
            ..Default::default()
        }
    }
    fn set_tip(&self, text: &str) {
        let h = HSTRING::from(text);
        let ti = self.tool(PCWSTR(h.as_ptr()));
        let t = self.tip.get();
        unsafe {
            SendMessageW(t, TTM_POP, None, None);
            SendMessageW(t, TTM_NEWTOOLRECTW, None, Some(LPARAM(&ti as *const _ as isize)));
            SendMessageW(t, TTM_UPDATETIPTEXTW, None, Some(LPARAM(&ti as *const _ as isize)));
        }
    }
    fn control_theme(&self) {
        let t = self.theme.get();
        unsafe {
            let old = self.field_brush.replace(CreateSolidBrush(t.field.colorref()));
            let _ = DeleteObject(old.into());
        }
        for h in [self.addr.get(), self.search.get(), self.tip.get()] {
            t.apply_control(h);
        }
    }
    fn control_font(&self) {
        let px = -(12.5 * self.scale()).round() as i32;
        unsafe {
            let f = CreateFontW(px, 0, 0, 0, 400, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, CLEARTYPE_QUALITY, 0, w!("Segoe UI Variable Text"));
            for h in [self.addr.get(), self.search.get()] {
                SendMessageW(h, WM_SETFONT, Some(WPARAM(f.0 as usize)), Some(LPARAM(1)));
            }
            let _ = DeleteObject(self.font.replace(f).into());
        }
    }

    /// Glass (Mica) only behind the tab strip; everything below is opaque.
    fn frame(&self) {
        let m = MARGINS { cyTopHeight: (TABS_H * self.scale()).round() as i32, ..Default::default() };
        let mica = DWMSBT_TABBEDWINDOW;
        unsafe {
            let _ = DwmExtendFrameIntoClientArea(self.hwnd(), &m);
            let _ = DwmSetWindowAttribute(self.hwnd(), DWMWA_SYSTEMBACKDROP_TYPE, &mica as *const _ as _, 4);
        }
    }

    // ----- tabs -----

    pub fn tab(&self, id: u32) -> Option<Rc<Tab>> {
        let t = self.tabs.borrow().iter().find(|t| t.id == id).cloned();
        t.or_else(|| self.update.borrow().clone().filter(|t| t.id == id))
    }
    /// Where a new tab goes: beside the one in front. Beside the update tab
    /// means at the end.
    fn new_place(&self) -> usize {
        let t = self.tabs.borrow();
        t.iter().position(|t| t.id == self.active.get()).map_or(t.len(), |i| i + 1)
    }
    pub fn current(&self) -> Option<Rc<Tab>> {
        self.tab(self.active.get())
    }
    fn body(&self) -> RECT {
        let (w, h) = self.size();
        let full = self.saved_placement.get().is_some();
        let folder = self.current().is_none_or(|t| t.is_folder());
        let top = if full { 0.0 } else if folder { TOP_H } else { TABS_H };
        let side = if self.extracts.is_open() && !full && !self.over_details() { self.extracts_width() } else { 0.0 };
        let bar = if leave::waiting() { leave::BAR_H } else { 0.0 };
        R::new(0.0, top, w - side, (h - top - bar).max(1.0)).px(self.scale())
    }

    // ----- extracting archives -----

    pub fn extracts(&self) -> &extract::panel::Panel {
        &self.extracts
    }
    pub fn extract(&'static self, archives: &[std::path::PathBuf]) {
        self.extracts.start(archives);
        self.extracts_changed();
    }
    fn extracts_width(&self) -> f32 {
        extract::panel::WIDTH.min(self.size().0 * 0.6)
    }
    /// The details or preview pane is there: extractions cover it. The hosted
    /// view can't be told to hide it without building the view anew.
    fn over_details(&self) -> bool {
        let p = self.panes.get();
        (p.details || p.preview) && self.current().is_some_and(|t| t.is_folder())
    }
    fn place_extracts(&self, raise: bool) {
        let h = self.extracts.hwnd();
        unsafe {
            if !self.extracts.is_open() || self.saved_placement.get().is_some() {
                let _ = ShowWindow(h, SW_HIDE);
                return;
            }
            let mut r = self.body();
            let mut all = RECT::default();
            let _ = GetClientRect(self.hwnd(), &mut all);
            let least = (self.extracts_width() * self.scale()).round() as i32;
            r.left = all.right - least;
            r.right = all.right;
            if self.over_details()
                && let Some(t) = self.current()
            {
                // From where the list of files ends.
                let mut v = RECT::default();
                if GetWindowRect(t.view.get(), &mut v).is_ok() {
                    let mut p = [POINT { x: v.right, y: v.top }];
                    MapWindowPoints(None, Some(self.hwnd()), &mut p);
                    r.left = r.left.min(p[0].x.max(all.right / 4));
                }
                // The hosted view must not paint over the panel.
                if let Some(b) = t.window() {
                    let s = GetWindowLongPtrW(b, GWL_STYLE);
                    if s & WS_CLIPSIBLINGS.0 as isize == 0 {
                        SetWindowLongPtrW(b, GWL_STYLE, s | WS_CLIPSIBLINGS.0 as isize);
                    }
                }
            }
            let mut now = RECT::default();
            let _ = GetWindowRect(h, &mut now);
            let mut p = [POINT { x: now.left, y: now.top }, POINT { x: now.right, y: now.bottom }];
            MapWindowPoints(None, Some(self.hwnd()), &mut p);
            if raise || !IsWindowVisible(h).as_bool() || (p[0].x, p[0].y, p[1].x, p[1].y) != (r.left, r.top, r.right, r.bottom) {
                let _ = SetWindowPos(h, Some(HWND_TOP), r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOACTIVATE | SWP_SHOWWINDOW);
            }
        }
    }
    /// Reads what is being extracted, by any window, and shows it.
    fn extracts_changed(&'static self) {
        let was = (self.extracts.is_open(), self.extracts.any());
        self.extracts.refresh();
        self.extracts_shown(was);
        unsafe {
            if self.extracts.busy() {
                SetTimer(Some(self.hwnd()), T_EXTRACT, 100, None);
            }
            if self.extracts.wants_password() {
                let _ = PostMessageW(Some(self.hwnd()), WM_PASSWORD, WPARAM(0), LPARAM(0));
            }
        }
    }
    fn extracts_shown(&'static self, was: (bool, bool)) {
        if was != (self.extracts.is_open(), self.extracts.any()) {
            self.layout();
        } else {
            self.place_extracts(false);
        }
        self.turn_ring();
    }
    /// Shows or hides the panel in this window.
    pub fn show_extractions(&'static self, on: bool) {
        let was = (self.extracts.is_open(), self.extracts.any());
        self.extracts.set_open(on);
        self.extracts_shown(was);
    }
    fn turn_ring(&self) {
        if !self.extracts.any() {
            return;
        }
        let more = self.extracts.step_ring();
        let r = {
            let mut s = self.spots.borrow_mut();
            let Some(s) = s.iter_mut().find(|s| s.id == Hot::Ring) else { return };
            s.name = self.extracts.ring_name();
            s.r.px(self.scale())
        };
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd()), Some(&r), false);
            if more {
                SetTimer(Some(self.hwnd()), T_RING, 16, None);
            }
        }
    }
    fn folder_tab(&self, folder: &str) -> Option<u32> {
        let same = |t: &&Rc<Tab>| t.is_folder() && t.search.borrow().is_none() && t.place.borrow().path().is_some_and(|p| p.trim_end_matches('\\').to_lowercase() == folder.trim_end_matches('\\').to_lowercase());
        // The tab in front first, if several have it open.
        self.current().filter(|t| same(&t)).or_else(|| self.tabs.borrow().iter().find(same).cloned()).map(|t| t.id)
    }
    /// Brings the tab with a folder forward, whichever window has it, or
    /// opens it in a new tab here.
    pub fn show_folder(&'static self, folder: &str) {
        if let Some(id) = self.folder_tab(folder) {
            return self.activate_tab(id);
        }
        if assoc::show_elsewhere(folder) {
            return;
        }
        match Pidl::parse(folder) {
            Ok(p) => self.open_tab(p, true),
            Err(e) => context::report(self, Err(e)),
        }
    }
    pub fn activate(&'static self, id: u32) {
        let Some(t) = self.tab(id) else { return };
        let old = self.current();
        self.end_edit();
        if self.update.borrow().as_ref().is_some_and(|u| u.id == id) && self.active.get() != id {
            self.before_update.set(self.active.get());
        }
        self.active.set(id);
        t.set_rect(self.body());
        if let Err(e) = t.ensure(self, self.body()) {
            session::log(&format!("could not open {}: {e}", t.title.borrow()));
            self.navigation_failed(id);
        }
        t.show(true);
        if let Some(o) = old
            && o.id != id
        {
            o.show(false);
        }
        self.sync_top();
        self.focus_soon();
        self.place_changed();
    }
    pub fn open_tab(&'static self, p: Pidl, front: bool) {
        let id = self.next.replace(self.next.get() + 1);
        let at = self.new_place();
        self.tabs.borrow_mut().insert(at, Rc::new(Tab::new(id, p)));
        if front {
            self.activate(id);
        }
        self.save_soon();
        self.repaint();
    }
    pub fn close_tab(&'static self, id: u32) {
        if self.update.borrow().as_ref().is_some_and(|t| t.id == id) {
            return update::close();
        }
        if let Some(d) = self.tab(id).and_then(|t| t.doc()) {
            if !d.confirm_close() {
                return;
            }
            d.discard();
        }
        if !self.may_end(id) {
            return;
        }
        if self.tabs.borrow().len() <= 1 {
            // Closed by hand, so it doesn't come back either.
            return self.depart(false);
        }
        let Some(i) = self.tabs.borrow().iter().position(|t| t.id == id) else { return };
        if self.active.get() == id {
            let n = {
                let t = self.tabs.borrow();
                t.get(i + 1).or_else(|| t.get(i.wrapping_sub(1))).map(|t| t.id)
            };
            if let Some(n) = n {
                self.activate(n);
            }
        }
        let t = self.tabs.borrow_mut().remove(i);
        match &t.kind {
            Kind::Folder => session::remember_closed(&t.place.borrow().parsing()),
            Kind::Doc(d) => {
                if let Some(p) = &*d.path.borrow() {
                    session::remember_closed(&format!("doc:{}", p.display()));
                }
            }
            Kind::Terminal(l) => {
                // Opened again, it starts in the same folder, but empty.
                let spec = l.get().map_or_else(|| l.start.borrow().clone(), |x| x.spec_now());
                if let Some(s) = (term::Spec { keep: None, ..spec }).session() {
                    session::remember_closed(&s);
                }
                t.forget_kept();
            }
            Kind::Update(_) => {}
            Kind::Settings(_) | Kind::TaskMan(_) => {
                if let Some(s) = t.session() {
                    session::remember_closed(&s);
                }
            }
        }
        t.destroy();
        self.save_soon();
        self.repaint();
    }
    /// Programs still run in a terminal tab: close it all the same?
    fn may_end(&'static self, id: u32) -> bool {
        let Some(t) = self.tab(id) else { return true };
        let run = t.terminal().map(|x| x.programs()).unwrap_or_default();
        if run.is_empty() {
            return true;
        }
        self.activate_tab(id);
        let form = taskman::dialogs::Form {
            title: "Oxide".into(),
            head: "A program is still running".into(),
            text: format!("Closing this tab ends {}.", run.join(", ")),
            buttons: vec!["Close anyway".into(), "Cancel".into()],
            ..Default::default()
        };
        taskman::dialogs::ask(self, form).button == Some(0)
    }
    fn cycle(&'static self, d: isize) {
        let id = {
            let t = self.tabs.borrow();
            // From the update tab: to the first or the last.
            let i = t.iter().position(|t| t.id == self.active.get()).map_or(if d > 0 { -1 } else { 0 }, |i| i as isize);
            t[(i + d).rem_euclid(t.len() as isize) as usize].id
        };
        self.activate(id);
    }

    // ----- events from the hosted view -----

    pub fn view_created(&'static self, id: u32, view: HWND) {
        if let Some(t) = self.tab(id) {
            t.view.set(view);
            t.apply_flags();
        }
        unsafe {
            let _ = SetWindowSubclass(view, Some(view_proc), 1, id as usize);
        }
    }
    pub fn navigated(&'static self, id: u32, p: Pidl) {
        let Some(t) = self.tab(id) else { return };
        let is_search = t.results.borrow().as_ref().is_some_and(|r| r.same(&p));
        if !is_search {
            *t.search.borrow_mut() = None;
        }
        *t.title.borrow_mut() = match &*t.search.borrow() {
            Some((from, _)) => format!("Search Results in {}", from.title()),
            None => p.title(),
        };
        t.history.borrow_mut().arrive(p.clone(), |a, b| a.same(b));
        *t.place.borrow_mut() = p;
        // Again, should the folder's saved view have come after `view_created`; before
        // the selection, which a change of flags could disturb.
        t.apply_flags();
        if id == self.active.get() {
            self.tree_stale.set(true);
            // A new navigation pane fills itself a little later.
            unsafe {
                SetTimer(Some(self.hwnd()), T_TREE, 700, None);
            }
            t.select_asked();
            self.place_changed();
            if unsafe { GetFocus() } == self.hwnd() {
                self.focus_soon();
            }
        }
        self.save_soon();
        self.repaint();
    }
    pub fn navigation_failed(&'static self, id: u32) {
        if let Some(t) = self.tab(id) {
            t.history.borrow_mut().cancel();
            // A tab that has nothing to show yet falls back to a safe place.
            if t.history.borrow().list.is_empty()
                && t.browser().is_some()
                && let Ok(p) = Pidl::parse(THIS_PC)
                && !p.same(&t.place.borrow())
            {
                *t.place.borrow_mut() = p.clone();
                let _ = t.browse(&p);
            }
        }
        self.repaint();
    }
    pub fn selection_changed(&self, id: u32) {
        if id == self.active.get() {
            self.status_soon();
        }
    }
    /// Gives the file view the focus once the current message is done. Doing
    /// it directly can reach a view that is just being destroyed: Windows moves
    /// the focus here in the middle of a navigation, and that crashes the view.
    pub fn focus_soon(&self) {
        unsafe {
            let _ = PostMessageW(Some(self.hwnd()), WM_FOCUS_VIEW, WPARAM(0), LPARAM(0));
        }
    }
    fn status_soon(&self) {
        unsafe {
            SetTimer(Some(self.hwnd()), T_STATUS, 40, None);
        }
    }
    fn save_soon(&self) {
        unsafe {
            SetTimer(Some(self.hwnd()), T_SAVE, 1500, None);
        }
    }

    /// Refreshes everything that depends on which folder is shown.
    fn place_changed(&'static self) {
        let Some(t) = self.current() else { return };
        if !t.is_folder() {
            let title = match t.doc() {
                Some(d) => format!("{}{} - Oxide", if d.dirty() { "*" } else { "" }, d.path.borrow().as_ref().filter(|_| cfg::on("view.fullpath")).map_or_else(|| d.title(), |p| p.display().to_string())),
                None => format!("{} - Oxide", t.title.borrow()),
            };
            unsafe {
                let _ = SetWindowTextW(self.hwnd(), &HSTRING::from(title));
            }
            self.layout();
            return;
        }
        let mut crumbs = vec![];
        let mut c = Some(match &*t.search.borrow() {
            Some((from, _)) => from.clone(),
            None => t.place.borrow().clone(),
        });
        while let Some(p) = c {
            c = p.parent();
            // The desktop is the root of everything; Explorer leaves it out.
            if c.is_some() || crumbs.is_empty() {
                crumbs.push(Crumb { title: p.title(), pidl: p });
            }
        }
        crumbs.reverse();
        *self.crumbs.borrow_mut() = crumbs;
        let title = t.title.borrow().clone();
        let base = match &*t.search.borrow() {
            Some((p, _)) => p.title(),
            None => title.clone(),
        };
        let query = t.search.borrow().as_ref().map(|s| s.1.clone()).unwrap_or_default();
        let shown = if cfg::on("view.fullpath") && t.search.borrow().is_none() { t.place.borrow().path().unwrap_or(title.clone()) } else { title.clone() };
        unsafe {
            let _ = SetWindowTextW(self.hwnd(), &HSTRING::from(format!("{shown} - Oxide")));
            let cue = HSTRING::from(format!("Search {base}"));
            SendMessageW(self.search.get(), EM_SETCUEBANNER, Some(WPARAM(0)), Some(LPARAM(cue.as_ptr() as isize)));
        }
        if text_of(self.search.get()) != query {
            self.muting.set(true);
            unsafe {
                let _ = SetWindowTextW(self.search.get(), &HSTRING::from(query));
            }
            self.muting.set(false);
        }
        self.status_soon();
        self.layout();
    }

    fn update_status(&self) {
        let Some(t) = self.current() else { return };
        let (items, selected) = t.counts();
        if self.tree_stale.replace(false) {
            t.sync_tree();
        }
        let sel = t.selected(200);
        let first = sel.first().and_then(Pidl::of);
        let name = first.as_ref().map(|p| p.parsing().to_ascii_lowercase()).unwrap_or_default();
        let attrs = context::attributes(&sel);
        let place = t.place.borrow().parsing();
        *self.status.borrow_mut() = Status {
            items,
            selected,
            can_edit: attrs.can_move,
            can_paste: can_paste(),
            zip: selected == 1 && name.ends_with(".zip"),
            image: selected == 1 && context::is_image(&name),
            bin: place.eq_ignore_ascii_case(RECYCLE_BIN),
        };
        self.repaint();
    }

    // ----- navigation -----

    pub fn go(&'static self, p: &Pidl) {
        if let Some(t) = self.current() {
            self.end_edit();
            if t.browse(p).is_err() {
                self.navigation_failed(t.id);
            }
            self.focus_soon();
        }
    }
    fn travel(&'static self, d: isize) {
        let Some(t) = self.current() else { return };
        let to = t.history.borrow().at.checked_add_signed(d);
        self.travel_to(&t, to);
    }
    fn travel_to(&'static self, t: &Rc<Tab>, i: Option<usize>) {
        let p = i.and_then(|i| t.history.borrow_mut().go(i).cloned());
        if let Some(p) = p
            && t.browse(&p).is_err()
        {
            t.history.borrow_mut().cancel();
        }
    }
    fn up(&'static self) {
        let Some(t) = self.current() else { return };
        let from = t.search.borrow().as_ref().map(|s| s.0.clone());
        let p = from.or_else(|| t.place.borrow().parent());
        if let Some(p) = p {
            self.go(&p);
        }
    }
    /// Resolves typed text on a worker thread, then navigates or runs it.
    fn submit_address(&'static self) {
        let text = clean_address(&text_of(self.addr.get()));
        self.end_edit();
        if text.is_empty() {
            return;
        }
        let dir = self.current().and_then(|t| t.place.borrow().path());
        // Explorer runs these in a console window; Oxide opens a terminal tab.
        if let Some(spec) = terminal_command(&text, dir.clone()) {
            self.open_terminal(spec, true);
            return;
        }
        background(self.hwnd(), WM_ADDRESS, move || {
            let rel = dir.as_ref().map(|d| std::path::Path::new(d).join(&text)).filter(|p| p.exists());
            // `absolute` also resolves "..".
            let rel = rel.and_then(|p| std::path::absolute(p).ok()).and_then(|p| Pidl::parse(&p.to_string_lossy()).ok());
            let p = rel.or_else(|| Pidl::parse(&text).ok()).or_else(|| Pidl::named(&text));
            let found = p.map(|p| {
                let folder = p.item().is_ok_and(|i| context::is_folder(&i));
                (p, folder)
            });
            Address { text, dir, found }
        });
    }
    fn address_ready(&'static self, a: Address) {
        match a.found {
            Some((p, true)) => self.go(&p),
            Some((p, false)) => context::open_file(self.hwnd(), &p),
            None => {
                // Explorer also accepts programs and URLs, such as "cmd".
                let (file, args) = a.text.split_once(' ').unwrap_or((&a.text, ""));
                if !context::run(self.hwnd(), file, args, a.dir.as_deref()) {
                    let m = HSTRING::from(format!("Oxide can't find '{}'. Check the spelling and try again.", a.text));
                    unsafe {
                        MessageBoxW(Some(self.hwnd()), &m, w!("Oxide"), MB_OK | MB_ICONERROR);
                    }
                }
            }
        }
    }
    fn begin_edit(&'static self) {
        let Some(t) = self.current() else { return };
        let p = match &*t.search.borrow() {
            Some((f, _)) => f.clone(),
            None => t.place.borrow().clone(),
        };
        let text = p.path().unwrap_or_else(|| p.title());
        self.editing.set(true);
        unsafe {
            let _ = SetWindowTextW(self.addr.get(), &HSTRING::from(text));
        }
        self.layout();
        unsafe {
            let _ = ShowWindow(self.addr.get(), SW_SHOW);
            let _ = SetFocus(Some(self.addr.get()));
            SendMessageW(self.addr.get(), EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(-1)));
        }
    }
    fn end_edit(&self) {
        if self.editing.replace(false) {
            unsafe {
                let had = GetFocus() == self.addr.get();
                let _ = ShowWindow(self.addr.get(), SW_HIDE);
                if had {
                    self.focus_soon();
                }
            }
            self.repaint();
        }
    }
    fn run_search(&'static self) {
        unsafe {
            let _ = KillTimer(Some(self.hwnd()), T_SEARCH);
        }
        let Some(t) = self.current() else { return };
        let q = text_of(self.search.get()).trim().to_string();
        let old = t.search.borrow().clone();
        let base = old.as_ref().map(|s| s.0.clone()).unwrap_or_else(|| t.place.borrow().clone());
        if q.is_empty() {
            if old.is_some() {
                let _ = t.browse(&base);
            }
            return;
        }
        if old.is_some_and(|o| o.1 == q) {
            return;
        }
        let id = t.id;
        background(self.hwnd(), WM_FOUND, move || {
            let results = search::results(&q, &base).ok();
            Found { tab: id, base, query: q, results }
        });
    }
    fn found(&'static self, f: Found) {
        // Typing may have gone on, or the tab may have moved elsewhere.
        let Some(t) = self.tab(f.tab) else { return };
        let here = t.search.borrow().as_ref().map(|s| s.0.clone()).unwrap_or_else(|| t.place.borrow().clone());
        let current = self.active.get() == f.tab && text_of(self.search.get()).trim() == f.query && here.same(&f.base);
        let Some(p) = f.results.filter(|_| current) else { return };
        let prev = t.search.replace(Some((f.base, f.query)));
        t.results.replace(Some(p.clone()));
        if t.browse(&p).is_err() {
            *t.search.borrow_mut() = prev;
        }
    }

    // ----- commands -----

    pub fn press(&'static self, h: Hot) {
        match h {
            Hot::Tab(id) => {
                if id != self.active.get() {
                    self.activate(id)
                }
            }
            Hot::Close(id) => self.close_tab(id),
            Hot::NewTab => self.new_tab(),
            Hot::NewMenu => self.new_tab_menu(),
            Hot::AppIcon => self.new_window_menu(),
            Hot::Address => self.begin_edit(),
            Hot::Ring => self.show_extractions(!self.extracts.is_open()),
            Hot::Crumb(i) => {
                let p = self.crumbs.borrow().get(i).map(|c| c.pidl.clone());
                if let Some(p) = p {
                    self.go(&p);
                }
            }
            Hot::Arrow(i) => {
                let p = self.crumbs.borrow().get(i).map(|c| c.pidl.clone());
                if let Some(p) = p {
                    background(self.hwnd(), WM_CHILDREN, move || Children { spot: h, list: context::subfolders(&p) });
                }
            }
            Hot::Overflow => {
                let shown = self.first_crumb();
                let items = self.crumbs.borrow()[..shown].iter().rev().map(|c| self.place_item(&c.title, c.pidl.clone())).collect();
                self.dropdown(h, items);
            }
            Hot::Cmd(c) => self.command(c),
        }
    }
    fn new_tab(&'static self) {
        if let Ok(p) = session::home() {
            self.open_tab(p, true);
        }
    }
    fn place_item(&'static self, title: &str, p: Pidl) -> Item {
        let icon = p.small_icon().map_or(menu::Icon::None, |i| menu::Icon::Image(Rc::new(i)));
        Item { icon, ..Item::new(title.replace('&', "&&"), '\0', move || self.go(&p)) }
    }
    /// Opens a menu under the element that was pressed.
    fn dropdown(&'static self, at: Hot, items: Vec<Item>) {
        let r = self.spots.borrow().iter().find(|s| s.id == at).map(|s| s.r);
        let Some(r) = r else { return };
        let rc = r.px(self.scale());
        let mut pts = [POINT { x: rc.left, y: rc.top }, POINT { x: rc.right, y: rc.bottom }];
        unsafe {
            MapWindowPoints(Some(self.hwnd()), None, &mut pts);
        }
        let under = Some(RECT { left: pts[0].x, top: pts[0].y, right: pts[1].x, bottom: pts[1].y });
        let kb = unsafe { GetKeyState(VK_RETURN.0 as i32) } < 0;
        menu::show(&self.gfx, self.theme.get(), self.hwnd(), Menu { items, under, ..Default::default() }, pts[0], kb);
        self.hot.set(None);
        self.repaint();
    }

    pub fn command(&'static self, c: Cmd) {
        let Some(t) = self.current() else { return };
        match c {
            Cmd::Back => self.travel(-1),
            Cmd::Forward => self.travel(1),
            Cmd::Up => self.up(),
            Cmd::Refresh => t.view_command(cmd::REFRESH),
            Cmd::New => self.dropdown(Hot::Cmd(c), context::new_items(self, &t)),
            Cmd::Cut => t.view_command(cmd::CUT),
            Cmd::Copy => t.view_command(cmd::COPY),
            Cmd::Paste => t.view_command(cmd::PASTE),
            Cmd::Rename => self.rename(),
            Cmd::Share => context::share(self, &t),
            Cmd::Delete => t.view_command(cmd::DELETE),
            Cmd::Sort => {
                let mut items = context::sort_items(&t);
                let tab = t.clone();
                items.push(Item::sep());
                items.push(Item::submenu("Group by", '\0', move || context::group_items(&tab)).radio(false));
                self.dropdown(Hot::Cmd(c), items);
            }
            Cmd::View => {
                let mut items = context::view_items(self, &t);
                let p = self.panes.get();
                items.push(Item::sep());
                items.push(Item::new("Details pane", '\u{E8A0}', move || self.toggle_details()).radio(p.details));
                items.push(Item::new("Preview pane", '\u{E8FF}', move || self.toggle_preview()).radio(p.preview));
                items.push(Item::sep());
                items.push(Item::submenu("Show", '\0', move || context::show_items(self)).radio(false));
                self.dropdown(Hot::Cmd(c), items);
            }
            Cmd::More => self.dropdown(Hot::Cmd(c), self.more_items(&t)),
            Cmd::Details => self.toggle_details(),
            Cmd::Extract => context::report(self, t.verb("extract")),
            Cmd::Wallpaper => context::report(self, t.verb("setdesktopwallpaper")),
            Cmd::EmptyBin => context::empty_bin(self),
            Cmd::RestoreAll => {
                t.view_command(cmd::SELECT_ALL);
                context::report(self, t.verb("undelete"));
            }
            Cmd::Settings => self.open_settings(Some(Pg::Browsing)),
        }
        self.status_soon();
    }
    pub fn set_view(&self, mode: FOLDERVIEWMODE, size: i32) {
        if let Some(v) = self.current().and_then(|t| t.folder_view()) {
            unsafe {
                let _ = v.SetViewModeAndIconSize(mode, size);
            }
        }
        self.status_soon();
    }
    pub fn rename(&self) {
        if let Some(v) = self.current().and_then(|t| t.folder_view()) {
            unsafe {
                let _ = v.DoRename();
            }
        }
    }
    pub fn toggle_details(&'static self) {
        let p = self.panes.get();
        if self.reveal_pane(p.details) {
            return;
        }
        self.set_panes(Panes { details: !p.details, preview: false, ..p });
    }
    pub fn toggle_preview(&'static self) {
        let p = self.panes.get();
        if self.reveal_pane(p.preview) {
            return;
        }
        self.set_panes(Panes { preview: !p.preview, details: false, ..p });
    }
    /// Extractions share the panes' place and make room for one that is asked
    /// for. True if that is all it takes, the pane being there already.
    fn reveal_pane(&'static self, there: bool) -> bool {
        let covered = self.extracts.is_open();
        if covered {
            self.show_extractions(false);
        }
        covered && there
    }
    /// The hosted frame reads pane visibility only when it is created.
    pub fn set_panes(&'static self, p: Panes) {
        self.panes.set(p);
        for t in self.tabs.borrow().clone().iter().filter(|t| t.is_folder()) {
            t.destroy();
        }
        self.activate(self.active.get());
        self.save_soon();
    }
    fn more_items(&'static self, t: &Rc<Tab>) -> Vec<Item> {
        let place = t.place.borrow().parsing();
        let view = |id: usize| {
            let t = t.clone();
            move || t.view_command(id)
        };
        let mut v = vec![];
        if t.place.borrow().path().is_some() {
            let p = t.place.borrow().clone();
            v.push(Item::new("Pin to Quick access", '\u{E718}', move || context::report(self, context::verb_on(self.hwnd(), &p, "pintohome"))));
            v.push(Item::sep());
        }
        v.push(Item::new("Select all", '\u{E8B3}', view(cmd::SELECT_ALL)).accel("Ctrl+A"));
        let tab = t.clone();
        v.push(Item::new("Select none", '\u{E8E6}', move || context::select_none(&tab)));
        v.push(Item::new("Invert selection", '\u{E8A9}', view(cmd::INVERT)));
        v.push(Item::sep());
        if place.to_ascii_uppercase().contains("20D04FE0") {
            v.push(Item::new("Map network drive", '\u{E8CE}', move || context::network_drive(self.hwnd(), true)));
            v.push(Item::new("Disconnect network drive", '\u{E8CD}', move || context::network_drive(self.hwnd(), false)));
            v.push(Item::sep());
        }
        let tab = t.clone();
        v.push(Item::new("Properties", '\u{E90F}', move || context::properties(self, &tab)).accel("Alt+Enter"));
        // Oxide's own options, kept apart from File Explorer's.
        v.push(Item::new("Options", '\u{E713}', move || self.open_settings(Some(Pg::Browsing))));
        v
    }

    fn full_screen(&'static self) {
        unsafe {
            let h = self.hwnd();
            if let Some((p, style)) = self.saved_placement.take() {
                SetWindowLongW(h, GWL_STYLE, style);
                let _ = SetWindowPlacement(h, &p);
                let _ = SetWindowPos(h, None, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_FRAMECHANGED);
                let _ = ShowWindow(self.search.get(), SW_SHOW);
            } else {
                self.end_edit();
                let mut p = WINDOWPLACEMENT { length: size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
                let _ = GetWindowPlacement(h, &mut p);
                let style = GetWindowLongW(h, GWL_STYLE);
                self.saved_placement.set(Some((p, style)));
                let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
                let _ = GetMonitorInfoW(MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST), &mut mi);
                let r = mi.rcMonitor;
                let _ = ShowWindow(self.search.get(), SW_HIDE);
                SetWindowLongW(h, GWL_STYLE, style & !(WS_OVERLAPPEDWINDOW.0 as i32));
                let _ = SetWindowPos(h, Some(HWND_TOP), r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_FRAMECHANGED);
            }
        }
        self.layout();
    }

    // ----- layout and painting -----

    fn repaint(&self) {
        self.rebuild();
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd()), None, false);
        }
    }
    fn layout(&'static self) {
        let (w, _) = self.size();
        let s = self.scale();
        let search = search_rect(w);
        let addr = addr_rect(w);
        let place = |h: HWND, r: R| {
            let r = r.px(s);
            unsafe {
                let _ = MoveWindow(h, r.left, r.top, r.right - r.left, r.bottom - r.top, true);
            }
        };
        place(self.search.get(), R::new(search.x + 12.0, search.y + 7.0, search.w - 46.0, 18.0));
        place(self.addr.get(), R::new(addr.x + 12.0, addr.y + 7.0, addr.w - 24.0, 18.0));
        let folder = self.current().is_none_or(|t| t.is_folder());
        unsafe {
            let _ = ShowWindow(self.search.get(), if folder && self.saved_placement.get().is_none() { SW_SHOW } else { SW_HIDE });
        }
        if let Some(t) = self.current() {
            t.set_rect(self.body());
        }
        self.place_extracts(true);
        let (w, h) = self.size();
        leave::place_bar(self, R::new(0.0, h - leave::BAR_H, w, leave::BAR_H).px(s), self.saved_placement.get().is_none());
        self.repaint();
    }

    /// Crumbs before this index are behind the "..." button.
    fn first_crumb(&self) -> usize {
        self.spots.borrow().iter().find_map(|s| if let Hot::Crumb(i) = s.id { Some(i) } else { None }).unwrap_or(0)
    }

    /// Recomputes every clickable area. Painting and hit testing share it.
    fn rebuild(&self) {
        let (w, _) = self.size();
        let mut v: Vec<Spot> = vec![];
        let mut add = |r: R, id: Hot, name: &str, enabled: bool| v.push(Spot { r, id, name: name.to_string(), enabled });
        let tabs = self.tabs.borrow();
        add(R::new(4.0, 8.0, ICON_W, 32.0), Hot::AppIcon, "Open a new window", true);
        let ring = self.extracts.any();
        let folder = self.current().is_none_or(|t| t.is_folder());
        // Tabs without a command bar have the ring in the tab strip.
        let mut kept = if ring && !folder { 40.0 } else { 0.0 };
        // The update tab stays at the right edge, whatever happens to the others.
        let new = self.update.borrow().clone();
        let uw = if new.is_none() { 0.0 } else if w < 640.0 { 44.0 } else { 188.0 };
        if kept > 0.0 {
            add(R::new(w - CAPTION_W - uw - 40.0, 2.0, 36.0, 36.0), Hot::Ring, &self.extracts.ring_name(), true);
        }
        if let Some(t) = &new {
            let x = w - CAPTION_W - uw;
            add(R::new(x, 8.0, uw - 4.0, 32.0), Hot::Tab(t.id), &t.title.borrow(), true);
            if uw > 100.0 {
                add(R::new(x + uw - 40.0, 12.0, 30.0, 24.0), Hot::Close(t.id), "Close until Oxide starts again", true);
            }
            kept += uw + 8.0;
        }
        let tw = ((w - CAPTION_W - 84.0 - ICON_W - kept) / tabs.len().max(1) as f32).clamp(40.0, 248.0);
        let mut x = 4.0 + ICON_W;
        for t in tabs.iter() {
            add(R::new(x, 8.0, tw, 32.0), Hot::Tab(t.id), &t.title.borrow(), true);
            if tw >= 90.0 || t.id == self.active.get() {
                add(R::new(x + tw - 36.0, 12.0, 30.0, 24.0), Hot::Close(t.id), "Close tab (Ctrl+W)", true);
            }
            x += tw;
        }
        add(R::new(x + 4.0, 12.0, 32.0, 24.0), Hot::NewTab, "Add new tab (Ctrl+T)", true);
        add(R::new(x + 36.0, 12.0, 24.0, 24.0), Hot::NewMenu, "Open a new tab (Ctrl+Shift+Space)", true);
        let Some(t) = self.current().filter(|t| t.is_folder()) else {
            *self.spots.borrow_mut() = v;
            return;
        };
        let (back, fwd) = {
            let h = t.history.borrow();
            (h.can_back(), h.can_forward())
        };
        let up = t.search.borrow().is_some() || !t.place.borrow().is_root();
        let y = TABS_H + 8.0;
        for (i, (c, n, on)) in [
            (Cmd::Back, "Back (Alt + Left Arrow)", back),
            (Cmd::Forward, "Forward (Alt + Right Arrow)", fwd),
            (Cmd::Up, "Up (Alt + Up Arrow)", up),
            (Cmd::Refresh, "Refresh (F5)", true),
        ]
        .into_iter()
        .enumerate()
        {
            add(R::new(11.0 + 48.0 * i as f32, y, 32.0, 32.0), Hot::Cmd(c), n, on);
        }
        // Breadcrumbs: as many as fit, dropping from the left.
        let a = addr_rect(w);
        add(a, Hot::Address, "Address bar (Ctrl+L)", true);
        if !self.editing.get() {
            let crumbs = self.crumbs.borrow();
            let widths: Vec<f32> = crumbs.iter().map(|c| self.gfx.text_width(&c.title, Font::Body).min(220.0) + 18.0 + 24.0).collect();
            let room = a.w - 63.0 - 60.0;
            let mut first = crumbs.len();
            let mut used = 0.0;
            while first > 0 && (used + widths[first - 1] <= room || first == crumbs.len()) {
                first -= 1;
                used += widths[first];
            }
            let mut x = a.x + 63.0;
            if first > 0 {
                add(R::new(x, a.y + 4.0, 32.0, 24.0), Hot::Overflow, "More", true);
                x += 34.0;
            }
            for i in first..crumbs.len() {
                let cw = widths[i].min(a.x + a.w - x - 4.0);
                add(R::new(x, a.y + 4.0, cw - 24.0, 24.0), Hot::Crumb(i), &crumbs[i].title, true);
                add(R::new(x + cw - 24.0, a.y + 4.0, 24.0, 24.0), Hot::Arrow(i), &format!("Folders in {}", crumbs[i].title), true);
                x += cw;
            }
        }
        let s = self.status.borrow();
        let sel = s.selected > 0;
        let edit = sel && s.can_edit;
        let mut cmds: Vec<(f32, f32, Cmd, &str, bool)> = vec![
            (6.0, 86.0, Cmd::New, "New", true),
            (103.0, 40.0, Cmd::Cut, "Cut (Ctrl+X)", edit),
            (151.0, 40.0, Cmd::Copy, "Copy (Ctrl+C)", sel),
            (199.0, 40.0, Cmd::Paste, "Paste (Ctrl+V)", s.can_paste),
            (247.0, 40.0, Cmd::Rename, "Rename (F2)", edit),
            (295.0, 40.0, Cmd::Share, "Share", sel),
            (343.0, 40.0, Cmd::Delete, "Delete (Delete)", edit || (s.bin && sel)),
            (394.0, 84.0, Cmd::Sort, "Sort", true),
            (482.0, 87.0, Cmd::View, "View", true),
        ];
        let mut x = 576.0;
        for (on, c, n) in [
            (s.zip, Cmd::Extract, "Extract all"),
            (s.image, Cmd::Wallpaper, "Set as background"),
            (s.bin, Cmd::EmptyBin, "Empty Recycle Bin"),
            (s.bin, Cmd::RestoreAll, "Restore all items"),
        ] {
            let cw = self.gfx.text_width(n, Font::Body) + 48.0;
            if on && x + cw < w - 160.0 - if ring { 44.0 } else { 0.0 } {
                cmds.push((x, cw, c, n, s.items > 0));
                x += cw + 4.0;
            }
        }
        cmds.push((x, 48.0, Cmd::More, "See more", true));
        let right = w - 95.0 - 44.0;
        let free = right - if ring { 44.0 } else { 0.0 };
        if ring {
            add(R::new(free, CMD_Y + 5.0, 40.0, 38.0), Hot::Ring, &self.extracts.ring_name(), true);
        }
        for (x, cw, c, n, on) in cmds {
            if x + cw <= free || matches!(c, Cmd::New) {
                add(R::new(x, CMD_Y + 5.0, cw, 38.0), Hot::Cmd(c), n, on);
            }
        }
        add(R::new(right, CMD_Y + 5.0, 85.0, 38.0), Hot::Cmd(Cmd::Details), "Details pane (Alt+Shift+P)", true);
        add(R::new(w - 50.0, CMD_Y + 5.0, 40.0, 38.0), Hot::Cmd(Cmd::Settings), "Settings", true);
        *self.spots.borrow_mut() = v;
    }

    fn hit(&self, x: f32, y: f32) -> Option<Hot> {
        if self.saved_placement.get().is_some() {
            return None;
        }
        self.spots.borrow().iter().rev().find(|s| s.r.has(x, y)).filter(|s| s.enabled).map(|s| s.id)
    }

    fn paint(&self, dc: HDC) {
        if self.saved_placement.get().is_some() {
            return;
        }
        let (w, _) = self.size();
        let s = self.scale();
        let t = self.theme.get();
        let folder = self.current().is_none_or(|t| t.is_folder());
        let r = self.gfx.paint(dc, R::new(0.0, 0.0, w, if folder { TOP_H } else { TABS_H }), s, |p| self.draw_top(p, &t, w, folder));
        if let Err(e) = r {
            session::log(&format!("paint: {e}"));
        }
    }

    fn back(&self, p: &Painter, s: &Spot, t: &Theme) {
        if self.hot.get() == Some(s.id) && s.enabled {
            p.round(s.r, 4.0, if self.pressed.get() == Some(s.id) { t.press } else { t.hover });
        }
    }

    fn draw_top(&self, p: &Painter, t: &Theme, w: f32, folder: bool) {
        // Rows below the strip cover the glass.
        if !folder {
            return self.draw_spots(p, t);
        }
        p.fill(R::new(0.0, TABS_H, w, NAV_H), t.nav);
        p.fill(R::new(0.0, CMD_Y, w, TOP_H - CMD_Y), t.cmd);
        p.fill(R::new(0.0, CMD_Y, w, 1.0), t.line);
        p.fill(R::new(0.0, TOP_H - 1.0, w, 1.0), t.line);
        for x in [96.0, 389.0, 573.0] {
            if x < w - 100.0 {
                p.fill(R::new(x, CMD_Y + 9.0, 1.0, 30.0), t.line);
            }
        }
        for r in [addr_rect(w), search_rect(w)] {
            p.round(r, 4.0, t.field);
        }
        let sr = search_rect(w);
        p.glyph('\u{E721}', R::new(sr.x + sr.w - 32.0, sr.y, 28.0, 32.0), t.dim);
        let ar = addr_rect(w);
        if !self.editing.get() {
            p.glyph('\u{E7F4}', R::new(ar.x + 9.0, ar.y, 24.0, 32.0), t.dim);
            p.glyph_small('\u{E76C}', R::new(ar.x + 39.0, ar.y, 24.0, 32.0), t.dim);
        }
        self.draw_spots(p, t);
    }
    /// The colour under the active tab and the text on it: a terminal's tab
    /// takes the terminal's background, as in Windows Terminal.
    fn tab_colors(&self, tab: &Tab, t: &Theme) -> (C, C) {
        if let Some(term) = tab.terminal() {
            let bg = term.background();
            let l = ((bg >> 16 & 255) * 299 + (bg >> 8 & 255) * 587 + (bg & 255) * 114) / 1000;
            return (C(0xff000000 | bg), if l > 140 { C(0xff1b1b1b) } else { C(0xffffffff) });
        }
        if matches!(tab.kind, Kind::Update(_)) {
            return (update::page::red(t, false, true), update::page::on_red(t));
        }
        if matches!(tab.kind, Kind::Settings(_) | Kind::TaskMan(_)) {
            return (crate::term::page::background(t), t.text);
        }
        (t.nav, t.text)
    }
    fn draw_spots(&self, p: &Painter, t: &Theme) {
        let details = self.panes.get().details;
        let spots = self.spots.borrow();
        let text_on = self.current().map_or(t.text, |a| self.tab_colors(&a, t).1);
        for s in spots.iter() {
            let c = if s.enabled { t.text } else { t.disabled };
            let r = s.r;
            match s.id {
                Hot::Tab(id) => {
                    let on = id == self.active.get();
                    let tab = self.tab(id);
                    let mut c = c;
                    let new = tab.as_ref().is_some_and(|t| matches!(t.kind, Kind::Update(_)));
                    let hot = matches!(self.hot.get(), Some(Hot::Tab(i) | Hot::Close(i)) if i == id);
                    if new {
                        let bg = update::page::red(t, hot, on);
                        c = update::page::on_red(t);
                        p.round(R::new(r.x, r.y, r.w, if on { r.h + 8.0 } else { r.h - 4.0 }), if on { 8.0 } else { 6.0 }, bg);
                    } else if on {
                        let (bg, fg) = tab.as_ref().map_or((t.nav, t.text), |x| self.tab_colors(x, t));
                        // Rounded at the top, joined to the row below.
                        p.round(R::new(r.x, r.y, r.w, r.h + 8.0), 8.0, bg);
                        c = fg;
                    } else if hot {
                        p.round(R::new(r.x + 2.0, r.y + 2.0, r.w - 4.0, r.h - 6.0), 6.0, t.hover);
                    }
                    let icon = tab.as_ref().and_then(|t| t.icon.borrow().clone());
                    match (icon, tab.as_ref().map(|t| &t.kind)) {
                        (Some(i), _) => p.image(&i, R::new(r.x + 12.0, r.y + 8.0, 16.0, 16.0), 1.0),
                        (None, Some(Kind::Doc(_))) => p.glyph('\u{E8A5}', R::new(r.x + 8.0, r.y + 4.0, 24.0, 24.0), c),
                        (None, Some(Kind::Settings(_))) => p.glyph('\u{E713}', R::new(r.x + 8.0, r.y + 4.0, 24.0, 24.0), c),
                        (None, Some(Kind::TaskMan(_))) => p.glyph('\u{E9D9}', R::new(r.x + 8.0, r.y + 4.0, 24.0, 24.0), c),
                        _ => {}
                    }
                    if new {
                        p.glyph('\u{E896}', R::new(r.x + 8.0, r.y + 2.0, 24.0, 24.0), c);
                        if r.w > 100.0 {
                            p.text(&s.name, R::new(r.x + 38.0, r.y, r.w - 38.0 - 34.0, r.h - 4.0), Font::Body, c, false);
                        }
                        continue;
                    }
                    p.text(&s.name, R::new(r.x + 38.0, r.y, r.w - 38.0 - 40.0, r.h), Font::Body, c, false);
                }
                Hot::Close(id) => {
                    // Unsaved documents show a dot until pointed at, as editors do.
                    let dirty = self.tab(id).and_then(|t| t.doc()).is_some_and(|d| d.dirty());
                    let c = if id == self.active.get() { text_on } else { t.text };
                    if self.update.borrow().as_ref().is_some_and(|u| u.id == id) {
                        let r = R::new(r.x, r.y - 2.0, r.w, r.h);
                        let c = update::page::on_red(t);
                        if self.hot.get() == Some(s.id) {
                            p.round(r, 4.0, c.fade(0.2));
                        }
                        p.glyph_small('\u{E8BB}', r, c);
                        continue;
                    }
                    if dirty && self.hot.get() != Some(s.id) {
                        p.glyph_small('\u{E91F}', r, c);
                    } else {
                        self.back(p, s, t);
                        p.glyph_small('\u{E8BB}', r, c);
                    }
                }
                // Placed like the icon of a tab that isn't selected; it never lights up.
                Hot::AppIcon => {
                    if let Some(i) = own_icon(ICON_OXIDE) {
                        p.image(&i, R::new(r.x + 12.0, r.y + 8.0, 16.0, 16.0), 1.0);
                    }
                }
                Hot::NewTab => {
                    self.back(p, s, t);
                    p.glyph_small('\u{E710}', r, t.text);
                }
                Hot::NewMenu => {
                    self.back(p, s, t);
                    p.glyph_small('\u{E70D}', r, t.text);
                }
                Hot::Address => {}
                Hot::Ring => {
                    if self.extracts.is_open() {
                        p.round(r, 4.0, t.press);
                    }
                    self.back(p, s, t);
                    self.extracts.draw_ring(p, r, t, t.text);
                }
                Hot::Overflow => {
                    self.back(p, s, t);
                    p.glyph_small('\u{E712}', r, c);
                }
                Hot::Crumb(_) => {
                    self.back(p, s, t);
                    p.text(&s.name, R::new(r.x + 9.0, r.y, r.w - 10.0, r.h), Font::Body, c, false);
                }
                Hot::Arrow(_) => {
                    self.back(p, s, t);
                    p.glyph_small('\u{E76C}', r, t.dim);
                }
                Hot::Cmd(k) => {
                    if k == Cmd::Details && details {
                        p.round(r, 4.0, t.press);
                    }
                    self.back(p, s, t);
                    let accent = if s.enabled { t.accent } else { t.disabled };
                    match k {
                        Cmd::Back => p.glyph('\u{E72B}', r, c),
                        Cmd::Forward => p.glyph('\u{E72A}', r, c),
                        Cmd::Up => p.glyph('\u{E74A}', r, c),
                        Cmd::Refresh => p.glyph('\u{E72C}', r, c),
                        Cmd::Cut => p.glyph('\u{E8C6}', r, accent),
                        Cmd::Copy => p.glyph('\u{E8C8}', r, accent),
                        Cmd::Paste => p.glyph('\u{E77F}', r, c),
                        Cmd::Rename => p.glyph('\u{E8AC}', r, accent),
                        Cmd::Share => p.glyph('\u{E72D}', r, accent),
                        Cmd::Delete => p.glyph('\u{E74D}', r, c),
                        Cmd::More => p.glyph('\u{E712}', r, c),
                        Cmd::Settings => p.glyph('\u{E713}', r, c),
                        _ => {
                            let (g, label, drop) = match k {
                                Cmd::New => ('\u{ECC8}', "New", true),
                                Cmd::Sort => ('\u{E8CB}', "Sort", true),
                                Cmd::View => ('\u{E700}', "View", true),
                                Cmd::Details => ('\u{E8A0}', "Details", false),
                                Cmd::Extract => ('\u{E8B7}', "Extract all", false),
                                Cmd::Wallpaper => ('\u{E91B}', "Set as background", false),
                                Cmd::EmptyBin => ('\u{E74D}', "Empty Recycle Bin", false),
                                _ => ('\u{E7A7}', "Restore all items", false),
                            };
                            p.glyph(g, R::new(r.x + 8.0, r.y, 24.0, r.h), accent);
                            p.text(label, R::new(r.x + 38.0, r.y, r.w - 40.0, r.h), Font::Body, c, false);
                            if drop {
                                p.glyph_small('\u{E70D}', R::new(r.x + r.w - 22.0, r.y + 1.0, 16.0, r.h), t.dim);
                            }
                        }
                    }
                }
            }
        }
    }

    // ----- mouse -----

    fn mouse_pos(&self, l: LPARAM) -> (f32, f32) {
        let s = self.scale();
        ((l.0 & 0xffff) as i16 as f32 / s, (l.0 >> 16 & 0xffff) as i16 as f32 / s)
    }
    fn set_hot(&self, h: Option<Hot>) {
        if self.hot.get() == h {
            return;
        }
        self.hot.set(h);
        let name = h.and_then(|h| {
            // Crumbs and tabs already show their names; the app icon stays still.
            if matches!(h, Hot::Crumb(_) | Hot::Address | Hot::AppIcon) {
                return None;
            }
            self.spots.borrow().iter().find(|s| s.id == h).map(|s| s.name.clone())
        });
        self.set_tip(&name.unwrap_or_default());
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd()), None, false);
        }
    }
    fn mouse_move(&self, x: f32, y: f32) {
        let mut tme = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: self.hwnd(), dwHoverTime: 0 };
        unsafe {
            let _ = TrackMouseEvent(&mut tme);
        }
        if let Some(Hot::Tab(id)) = self.pressed.get() {
            if self.update.borrow().as_ref().is_some_and(|t| t.id == id) {
                // It stays where it is.
            } else if (x - self.press_at.get().0).abs() > 6.0 || (y - self.press_at.get().1).abs() > 20.0 {
                self.drag_tab.set(true);
            }
            if self.drag_tab.get() && (0.0..TABS_H).contains(&y) {
                let over = self.spots.borrow().iter().find_map(|s| match s.id {
                    Hot::Tab(o) if o != id && s.r.has(x, 12.0) => Some(o),
                    _ => None,
                });
                if let Some(o) = over {
                    let mut t = self.tabs.borrow_mut();
                    let at = |t: &[Rc<Tab>], id| t.iter().position(|t| t.id == id);
                    if let (Some(a), Some(b)) = (at(&t, id), at(&t, o)) {
                        let moved = t.remove(a);
                        t.insert(b, moved);
                    }
                    drop(t);
                    self.repaint();
                }
            }
            return;
        }
        self.set_hot(self.hit(x, y));
    }
    fn button_up(&'static self, x: f32, y: f32) {
        let was = self.pressed.take();
        let drag = self.drag_tab.replace(false);
        unsafe {
            let _ = ReleaseCapture();
        }
        if let Some(Hot::Tab(id)) = was
            && drag
        {
            // Dropped away from the strip: the tab becomes its own window.
            // A running terminal can't move to another process.
            let movable = self.tab(id).is_some_and(|t| !matches!(t.kind, Kind::Terminal(_)));
            if movable && !(-30.0..TABS_H + 40.0).contains(&y) && self.tabs.borrow().len() > 1 {
                if let Some(t) = self.tab(id) {
                    match t.doc() {
                        Some(d) => {
                            // The new window takes over the unsaved work.
                            d.hand_over();
                            session::spawn_ghost(&d.ghost.borrow());
                        }
                        None => {
                            if let Some(s) = t.session() {
                                session::spawn(&s);
                            }
                        }
                    }
                }
                self.close_tab(id);
            }
            self.save_soon();
            return;
        }
        if was.is_some() && was == self.hit(x, y) && !matches!(was, Some(Hot::Tab(_))) {
            self.press(was.unwrap());
        }
        self.repaint();
    }
    fn tab_menu(&'static self, id: u32, at: POINT) {
        if self.update.borrow().as_ref().is_some_and(|t| t.id == id) {
            let items = vec![Item::new("Close until Oxide starts again", '\0', update::close), Item::new("Skip this version", '\0', update::skip)];
            menu::show(&self.gfx, self.theme.get(), self.hwnd(), Menu { items, ..Default::default() }, at, false);
            return;
        }
        let many = self.tabs.borrow().len() > 1;
        let index = self.tabs.borrow().iter().position(|t| t.id == id).unwrap_or(0);
        let last = index + 1 == self.tabs.borrow().len();
        let others = move |right_only: bool| {
            let ids: Vec<u32> = self.tabs.borrow().iter().enumerate().filter(|(i, t)| t.id != id && (!right_only || *i > index)).map(|(_, t)| t.id).collect();
            ids.into_iter().for_each(|i| self.close_tab(i));
        };
        let items = vec![
            Item::new("Close tab", '\0', move || self.close_tab(id)),
            Item::new("Close other tabs", '\0', move || others(false)).enabled(many),
            Item::new("Close tabs to the right", '\0', move || others(true)).enabled(!last),
            Item::sep(),
            Item::new("Duplicate tab", '\0', move || self.duplicate(id))
                .enabled(self.tab(id).is_some_and(|t| t.is_folder() || matches!(t.kind, Kind::Terminal(_)) || t.doc().is_some_and(|d| d.path.borrow().is_some()))),
            Item::new("Reopen closed tab", '\0', move || self.reopen()).accel("Ctrl+Shift+T").enabled(session::has_closed()),
        ];
        menu::show(&self.gfx, self.theme.get(), self.hwnd(), Menu { items, ..Default::default() }, at, false);
    }
    fn history_menu(&'static self) {
        let Some(t) = self.current() else { return };
        let (list, at): (Vec<Pidl>, usize) = {
            let h = t.history.borrow();
            (h.list.clone(), h.at)
        };
        let from = at.saturating_sub(8);
        let items = list
            .into_iter()
            .enumerate()
            .skip(from)
            .take(17)
            .rev()
            .map(|(i, p)| {
                let t = t.clone();
                Item::new(p.title().replace('&', "&&"), '\0', move || self.travel_to(&t, Some(i))).radio(i == at)
            })
            .collect();
        self.dropdown(Hot::Cmd(Cmd::Back), items);
    }
    fn reopen(&'static self) {
        let Some(s) = session::take_closed() else { return };
        if let Some(path) = s.strip_prefix("doc:") {
            self.open_doc(Spec { path: Some(path.into()), ..Default::default() }, true);
            return;
        }
        match Start::parse(&s) {
            Some(Start::Folder(p)) => self.open_tab(p, true),
            Some(Start::Terminal(spec)) => self.open_terminal(spec, true),
            Some(Start::Settings(pg)) => self.open_settings(Some(pg)),
            Some(Start::TaskMan(p)) => self.open_taskman(Some(p)),
            _ => {}
        }
    }
    fn duplicate(&'static self, id: u32) {
        let Some(t) = self.tab(id) else { return };
        match &t.kind {
            Kind::Doc(d) => self.open_doc(Spec { path: d.path.borrow().clone(), markdown: d.markdown.get(), ..Default::default() }, true),
            Kind::Folder => {
                let p = t.place.borrow().clone();
                self.open_tab(p, true);
            }
            // The copy of a terminal starts where the shell is now.
            // One that Windows handed over can only be there once.
            Kind::Terminal(l) if l.start.borrow().adopt.is_some() => self.open_terminal(term::Spec::default(), true),
            Kind::Terminal(l) => {
                let spec = l.get().map_or_else(|| l.start.borrow().clone(), |x| x.spec_now());
                self.open_terminal(term::Spec { keep: None, ..spec }, true);
            }
            Kind::Settings(_) | Kind::TaskMan(_) | Kind::Update(_) => {}
        }
    }
    /// The spot under a screen point: used by drag and drop.
    pub fn spot_at(&self, pt: POINT) -> Option<Hot> {
        let mut p = [pt];
        unsafe {
            MapWindowPoints(None, Some(self.hwnd()), &mut p);
        }
        let s = self.scale();
        self.hit(p[0].x as f32 / s, p[0].y as f32 / s)
    }
    pub fn spot_place(&self, h: Hot) -> Option<Pidl> {
        match h {
            Hot::Tab(id) | Hot::Close(id) => self.tab(id).filter(|t| t.is_folder()).map(|t| t.place.borrow().clone()),
            Hot::Crumb(i) => self.crumbs.borrow().get(i).map(|c| c.pidl.clone()),
            _ => None,
        }
    }

    // ----- keyboard -----

    /// Handles a queued message before normal dispatch. Returns true if used.
    pub fn translate(&'static self, m: &MSG) -> bool {
        if menu::is_open() {
            return false;
        }
        if let Some(t) = self.current()
            && !t.is_folder()
        {
            return self.translate_other(&t, m);
        }
        unsafe {
            let class = class_of(m.hwnd);
            match m.message {
                WM_XBUTTONUP => {
                    self.travel(if m.wParam.0 >> 16 == 1 { -1 } else { 1 });
                    return true;
                }
                // Middle click on a folder opens it in a background tab. The view must
                // not see the press: it would open the folder in this tab at once. It
                // only knows about selection, so select first what is under the mouse.
                WM_MBUTTONDOWN | WM_MBUTTONDBLCLK if class == "DirectUIHWND" && self.in_view(m.hwnd) => return true,
                WM_MBUTTONUP if class == "DirectUIHWND" && self.in_view(m.hwnd) => {
                    if crate::boxes::select_only(m.hwnd, m.lParam)
                        && let Some(i) = self.current().and_then(|t| t.selected(1).pop())
                        && context::is_folder(&i)
                        && let Some(p) = Pidl::of(&i)
                    {
                        self.open_tab(p, false);
                    }
                    return true;
                }
                WM_KEYDOWN | WM_SYSKEYDOWN => {}
                _ => return self.view_accel(m),
            }
            let down = |k: VIRTUAL_KEY| GetKeyState(k.0 as i32) < 0;
            let (ctrl, shift, alt) = (down(VK_CONTROL), down(VK_SHIFT), down(VK_MENU));
            let k = VIRTUAL_KEY(m.wParam.0 as u16);
            let ch = k.0 as u8 as char;
            if m.hwnd == self.addr.get() || m.hwnd == self.search.get() {
                let is_search = m.hwnd == self.search.get();
                match k {
                    VK_RETURN if is_search => self.run_search(),
                    VK_RETURN => self.submit_address(),
                    VK_ESCAPE if is_search => {
                        let _ = SetWindowTextW(m.hwnd, w!(""));
                        self.run_search();
                        self.focus_soon();
                    }
                    VK_ESCAPE => self.end_edit(),
                    VK_TAB if !ctrl => {
                        self.focus_soon();
                    }
                    _ if ctrl && matches!(ch, 'T' | 'W' | 'N') || (ctrl && k == VK_TAB) || k == VK_F11 => return self.shortcut(k, ctrl, shift, alt),
                    _ => return false,
                }
                return true;
            }
            // While a name is being typed every key belongs to the edit box.
            if class == "Edit" {
                return self.view_accel(m);
            }
            self.shortcut(k, ctrl, shift, alt) || self.view_accel(m)
        }
    }
    /// Keys while a document or the settings page is in front: the editor
    /// gets them first, then the window keeps its tab shortcuts.
    fn translate_other(&'static self, t: &Rc<Tab>, m: &MSG) -> bool {
        if let Some(d) = t.doc()
            && d.translate(m)
        {
            return true;
        }
        if !matches!(m.message, WM_KEYDOWN | WM_SYSKEYDOWN) {
            return false;
        }
        let down = |k: VIRTUAL_KEY| unsafe { GetKeyState(k.0 as i32) } < 0;
        let (ctrl, shift, alt) = (down(VK_CONTROL), down(VK_SHIFT), down(VK_MENU));
        let k = VIRTUAL_KEY(m.wParam.0 as u16);
        let ch = k.0 as u8 as char;
        if !ctrl
            && !alt
            && let Some(p) = t.update()
            && p.key(k, shift)
        {
            return true;
        }
        if matches!(t.kind, Kind::Terminal(_)) && term::is_terminal(m.hwnd) {
            return self.terminal_key(k, ctrl, shift, alt);
        }
        let tabs = match (ctrl, shift, alt) {
            (true, false, false) => matches!(k, VK_TAB | VK_F4 | VK_OEM_COMMA) || matches!(ch, '1'..='9' | 'W' | 'T' | 'N'),
            (true, true, false) => matches!(k, VK_TAB | VK_SPACE) || ch == 'T',
            (false, false, false) => k == VK_F11,
            _ => false,
        };
        if !tabs {
            return false;
        }
        self.shortcut(k, ctrl, shift, alt)
    }
    fn view_accel(&self, m: &MSG) -> bool {
        let Some(b) = self.current().and_then(|t| t.browser()) else { return false };
        if m.hwnd == self.addr.get() || m.hwnd == self.search.get() {
            return false;
        }
        let Ok(i) = b.cast::<IInputObject>() else { return false };
        // The raw call, because the wrapper hides S_FALSE ("not handled").
        unsafe { (Interface::vtable(&i).TranslateAcceleratorIO)(i.as_raw(), m) == S_OK }
    }
    fn in_view(&self, h: HWND) -> bool {
        self.current().is_some_and(|t| unsafe { IsChild(t.view.get(), h).as_bool() })
    }
    fn shortcut(&'static self, k: VIRTUAL_KEY, ctrl: bool, shift: bool, alt: bool) -> bool {
        let ch = k.0 as u8 as char;
        let digit = ch.is_ascii_digit() && ch != '0';
        let n = (k.0 as usize).wrapping_sub(b'1' as usize);
        match (ctrl, shift, alt) {
            (true, false, false) => match k {
                VK_TAB => self.cycle(1),
                VK_F4 => self.close_tab(self.active.get()),
                _ if digit => {
                    let id = {
                        let t = self.tabs.borrow();
                        if n == 8 { t.last() } else { t.get(n) }.map(|t| t.id)
                    };
                    if let Some(id) = id {
                        self.activate(id);
                    }
                }
                _ => match ch {
                    'T' if self.current().is_some_and(|t| t.doc().is_some()) => self.open_doc(Spec::default(), true),
                    'T' => self.new_tab(),
                    'W' => self.close_tab(self.active.get()),
                    'N' => {
                        if let Some(t) = self.current() {
                            session::spawn(&if t.is_folder() { t.place.borrow().parsing() } else { session::home().map(|p| p.parsing()).unwrap_or_default() });
                        }
                    }
                    'L' => self.begin_edit(),
                    'E' | 'F' => self.focus_search(),
                    'R' => self.command(Cmd::Refresh),
                    _ if k == VK_OEM_COMMA => self.open_settings(None),
                    _ => return false,
                },
            },
            (true, true, false) => match k {
                VK_TAB => self.cycle(-1),
                VK_SPACE => self.new_tab_menu(),
                _ if digit && n < 8 => {
                    let (m, s) = context::VIEWS[n];
                    self.set_view(m, s);
                }
                _ => match ch {
                    'T' => self.reopen(),
                    'N' => {
                        if let Some(t) = self.current() {
                            context::report(self, context::new_folder(&t));
                        }
                    }
                    'C' => {
                        if let Some(t) = self.current() {
                            context::copy_paths(self, &t);
                        }
                    }
                    _ => return false,
                },
            },
            (false, false, true) => match k {
                VK_LEFT => self.travel(-1),
                VK_RIGHT => self.travel(1),
                VK_UP => self.up(),
                VK_RETURN => {
                    if let Some(t) = self.current() {
                        context::properties(self, &t);
                    }
                }
                _ => match ch {
                    'D' => self.begin_edit(),
                    'P' => self.toggle_preview(),
                    _ => return false,
                },
            },
            (false, true, true) if ch == 'P' => self.toggle_details(),
            (false, true, false) if k == VK_F10 => return false,
            (false, false, false) => match k {
                VK_F5 => self.command(Cmd::Refresh),
                VK_F3 => self.focus_search(),
                VK_F4 => self.begin_edit(),
                VK_F11 => self.full_screen(),
                VK_BACK => self.travel(-1),
                _ => return false,
            },
            _ => return false,
        }
        true
    }
    fn focus_search(&self) {
        unsafe {
            let _ = SetFocus(Some(self.search.get()));
            SendMessageW(self.search.get(), EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(-1)));
        }
    }

    // ----- lifetime -----

    pub fn save(&self) {
        let mut p = WINDOWPLACEMENT { length: size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
        unsafe {
            let _ = GetWindowPlacement(self.hwnd(), &mut p);
        }
        let mut rect = RECT::default();
        let maximized = p.showCmd == SW_SHOWMAXIMIZED.0 as u32;
        unsafe {
            let _ = GetWindowRect(self.hwnd(), &mut rect);
        }
        if maximized || p.showCmd == SW_SHOWMINIMIZED.0 as u32 || self.saved_placement.get().is_some() {
            rect = self.saved_placement.get().map_or(p.rcNormalPosition, |s| s.0.rcNormalPosition);
        }
        if session::uptime().as_secs() >= 10 {
            self.tries.set(0);
        }
        let mut tabs = self.tabs.borrow().clone();
        for (at, t) in self.parked.borrow().iter().rev() {
            tabs.insert((*at).min(tabs.len()), t.clone());
        }
        let kept: Vec<(u32, String)> = tabs.iter().filter_map(|t| Some((t.id, t.session()?))).collect();
        session::save(&session::State {
            rect: Some(rect),
            maximized,
            panes: self.panes.get(),
            // Instead of the update tab, which isn't kept, the one before it.
            active: [self.active.get(), self.before_update.get()].iter().find_map(|a| kept.iter().position(|t| t.0 == *a)).unwrap_or(0),
            tabs: kept.into_iter().map(|t| t.1).collect(),
            tries: self.tries.get(),
        });
    }
    /// The window's own close button. The last window closes all of Oxide.
    fn close(&'static self) {
        if self.closing.get() {
            return;
        }
        let others = cfg::windows().iter().any(|h| *h != self.hwnd());
        leave::begin(self, if others { leave::Why::Window } else { leave::Why::App }, None, None);
    }
    /// Writes everything down that comes back at the next start.
    fn prepare(&self) -> bool {
        let docs = self.tabs.borrow().iter().filter_map(|t| t.doc()).collect::<Vec<_>>();
        for t in self.tabs.borrow().iter().filter_map(|t| t.terminal()) {
            t.keep();
        }
        // All of them, also after one has failed.
        let ok = docs.iter().fold(true, |ok, d| d.save_ghost() && ok);
        self.save();
        ok
    }
    /// The window that closes Oxide asks for something (leave.rs).
    pub fn leave_asked(&'static self, what: usize, arg: isize) -> isize {
        match what {
            leave::PREPARE => return self.prepare() as isize,
            leave::RUNNING => {
                let tabs = self.tabs.borrow().clone();
                let run = tabs.iter().filter_map(|t| Some((t.id, t.title.borrow().clone(), t.terminal()?.programs())));
                leave::write_running(&run.filter(|r| !r.2.is_empty()).collect::<Vec<_>>());
            }
            leave::PARK => self.park(arg as u32),
            leave::UNPARK => self.unpark(),
            // Once the asking window has its answer.
            leave::LEAVE => unsafe {
                let _ = PostMessageW(Some(self.hwnd()), WM_LEAVE, WPARAM(0), LPARAM(0));
            },
            _ => {}
        }
        1
    }
    /// Ends a terminal tab that comes back with the session, or if Oxide
    /// stays open after all. The only tab of a window stays, with a note.
    fn park(&'static self, id: u32) {
        let Some(i) = self.tabs.borrow().iter().position(|t| t.id == id) else { return };
        if self.tabs.borrow().len() == 1 {
            if let Some(x) = self.tabs.borrow()[0].terminal() {
                x.end();
            }
            return;
        }
        if self.active.get() == id {
            let next = {
                let t = self.tabs.borrow();
                t.get(i + 1).or_else(|| t.get(i.wrapping_sub(1))).map(|t| t.id)
            };
            next.into_iter().for_each(|n| self.activate(n));
        }
        let t = self.tabs.borrow_mut().remove(i);
        t.park();
        self.parked.borrow_mut().push((i, t));
        self.repaint();
    }
    fn unpark(&'static self) {
        while let Some((i, t)) = { self.parked.borrow_mut().pop() } {
            let mut tabs = self.tabs.borrow_mut();
            let i = i.min(tabs.len());
            tabs.insert(i, t);
        }
        // One that ended in place starts again.
        for t in self.tabs.borrow().clone() {
            if t.terminal().is_some_and(|x| x.ended()) {
                t.park();
                if t.id == self.active.get() {
                    self.activate(t.id);
                }
            }
        }
        self.repaint();
    }
    pub fn leave_tick_soon(&self) {
        unsafe {
            SetTimer(Some(self.hwnd()), T_LEAVE, 1000, None);
        }
    }
    pub fn leave_bar_changed(&'static self) {
        self.layout();
    }
    /// Closes the window without asking. It comes back at the next start, or
    /// is gone for good; unsaved work that is still there is kept either way.
    pub fn depart(&'static self, back: bool) {
        if self.closing.replace(true) {
            return;
        }
        self.tries.set(0);
        session::release();
        if back {
            self.prepare();
        } else {
            for d in self.tabs.borrow().iter().filter_map(|t| t.doc()) {
                if d.dirty() {
                    d.save_ghost();
                } else {
                    d.discard();
                }
            }
            self.save();
            session::forget();
            self.tabs.borrow().iter().for_each(|t| t.forget_kept());
            self.parked.borrow().iter().for_each(|t| t.1.forget_kept());
        }
        menu::dismiss();
        for t in self.tabs.borrow().clone() {
            t.destroy();
        }
        unsafe {
            let _ = KillTimer(Some(self.hwnd()), T_SAVE);
            let _ = windows::Win32::System::Ole::RevokeDragDrop(self.hwnd());
            let _ = DestroyWindow(self.hwnd());
        }
    }
    fn theme_changed(&self) {
        let t = Theme::current();
        if t.dark != self.theme.get().dark {
            self.theme.set(t);
            for d in doc::all() {
                d.apply_settings();
            }
            for p in crate::prefs::all() {
                p.apply_theme();
            }
            self.theme.set(t);
            t.apply_process();
            t.apply_window(self.hwnd());
            self.control_theme();
            self.extracts.repaint();
            let views: Vec<HWND> = self.tabs.borrow().iter().filter(|t| t.is_folder()).filter_map(|t| t.window()).collect();
            t.recolour_views(&views);
            for tab in self.tabs.borrow().iter() {
                if let Some(p) = tab.page() {
                    p.theme_changed();
                }
                if let Some(p) = tab.taskman() {
                    p.theme_changed();
                }
            }
            if let Some(p) = self.update.borrow().as_ref().and_then(|t| t.update()) {
                p.theme_changed();
            }
            self.repaint();
        }
    }
}

impl App {
    // ----- documents and settings -----

    pub fn open_doc(&'static self, spec: Spec, front: bool) {
        if let Some(p) = &spec.path {
            // A file already open here is shown, not opened twice.
            let open = self.tabs.borrow().iter().find(|t| t.doc().is_some_and(|d| d.path.borrow().as_ref().is_some_and(|q| same_file(q, p)))).map(|t| t.id);
            if let Some(id) = open {
                self.activate(id);
                return;
            }
            if !doc::is_supported(p) && !doc::looks_like_text(p) && !doc::confirm_binary(self.hwnd(), p) {
                return;
            }
        }
        let id = self.next.replace(self.next.get() + 1);
        let d = match Doc::new(self, id, spec) {
            Ok(d) => d,
            Err(e) => {
                let m = HSTRING::from(e);
                unsafe {
                    MessageBoxW(Some(self.hwnd()), &m, w!("Oxide"), MB_OK | MB_ICONERROR);
                }
                return;
            }
        };
        let Ok(place) = session::home() else { return };
        let at = self.new_place();
        self.tabs.borrow_mut().insert(at, Rc::new(Tab::other(id, Kind::Doc(d.clone()), place)));
        d.save_ghost();
        if front {
            self.activate(id);
        }
        self.save_soon();
        self.repaint();
    }
    pub fn open_dialog(&'static self) {
        for p in doc::ask_open(self.hwnd()) {
            self.open_doc(Spec { path: Some(p), ..Default::default() }, true);
        }
    }
    /// There is one settings tab; asking again brings it forward. Without a
    /// page it opens on the one for the tab in front.
    pub fn open_settings(&'static self, pg: Option<Pg>) {
        let found = self.tabs.borrow().iter().find(|t| matches!(t.kind, Kind::Settings(_))).cloned();
        if let Some(t) = found {
            self.activate(t.id);
            if let (Some(pg), Some(p)) = (pg, t.page()) {
                p.show_page(pg);
            }
            return;
        }
        let pg = pg.unwrap_or_else(|| match self.current().map(|t| match t.kind {
            Kind::Doc(_) => Pg::Editor,
            Kind::Terminal(_) => Pg::Startup,
            Kind::TaskMan(_) => Pg::TaskManager,
            _ => Pg::Browsing,
        }) {
            Some(pg) => pg,
            None => Pg::Browsing,
        });
        self.insert_tab(Kind::Settings(Lazy::new(pg)), true);
    }
    fn taskman_tab(&self) -> Option<Rc<Tab>> {
        self.tabs.borrow().iter().find(|t| matches!(t.kind, Kind::TaskMan(_))).cloned()
    }
    /// There is one Task Manager for all windows: the tab that is open comes
    /// forward, wherever it is. Without a page it stays on the one it shows.
    pub fn open_taskman(&'static self, page: Option<taskman::Tp>) {
        if self.show_taskman(page) || taskman::elsewhere(self.hwnd(), taskman::page_code(page)) {
            return;
        }
        self.insert_tab(Kind::TaskMan(Lazy::new(page.unwrap_or_else(taskman::Tp::start))), true);
    }
    fn show_taskman(&'static self, page: Option<taskman::Tp>) -> bool {
        let Some(t) = self.taskman_tab() else { return false };
        self.activate(t.id);
        if let (Some(p), Some(m)) = (page, t.taskman()) {
            m.show_page(p);
        }
        true
    }
    /// Another window asks for the Task Manager, or only whether it is here.
    fn taskman_asked(&'static self, what: usize) -> bool {
        if self.taskman_tab().is_none_or(|t| t.taskman().is_some_and(|p| !p.holds())) || self.closing.get() {
            return false;
        }
        if what != taskman::ASK {
            self.come_forward();
            self.show_taskman(taskman::page_of(what));
        }
        true
    }
    /// An elevated window has taken over.
    pub fn close_taskman(&self) {
        if let Some(t) = self.taskman_tab() {
            unsafe {
                let _ = PostMessageW(Some(self.hwnd()), WM_CLOSE_TAB, WPARAM(t.id as usize), LPARAM(0));
            }
        }
    }
    /// Always on top holds while the Task Manager is the tab in front.
    fn sync_top(&self) {
        let on = cfg::on("task.ontop") && self.current().is_some_and(|t| matches!(t.kind, Kind::TaskMan(_)));
        unsafe {
            let is = GetWindowLongPtrW(self.hwnd(), GWL_EXSTYLE) as u32 & WS_EX_TOPMOST.0 != 0;
            if is != on {
                let _ = SetWindowPos(self.hwnd(), Some(if on { HWND_TOPMOST } else { HWND_NOTOPMOST }), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            }
        }
    }
    /// The folder of a file in a new tab, with the file selected.
    pub fn open_beside(&'static self, file: &str) {
        let Ok(p) = Pidl::parse(file) else {
            let e = Error::from(ERROR_FILE_NOT_FOUND);
            return context::report(self, Err(e));
        };
        let Some(folder) = p.parent() else { return };
        self.open_tab(folder, false);
        let at = self.new_place();
        let Some(t) = self.tabs.borrow().get(at).cloned() else { return };
        *t.select.borrow_mut() = Some(p);
        self.activate(t.id);
    }
    pub fn open_terminal(&'static self, spec: term::Spec, front: bool) {
        self.insert_tab(Kind::Terminal(Lazy::new(spec)), front);
    }
    /// A terminal or settings tab beside the current one.
    fn insert_tab(&'static self, kind: Kind, front: bool) {
        let Ok(place) = session::home() else { return };
        let id = self.next.replace(self.next.get() + 1);
        let at = self.new_place();
        self.tabs.borrow_mut().insert(at, Rc::new(Tab::other(id, kind, place)));
        if front {
            self.activate(id);
        }
        self.save_soon();
        self.repaint();
    }
    /// Shows the update tab, or takes it away, as `updates\\` in the data
    /// folder says. It never comes forward by itself.
    fn update_changed(&'static self) {
        let there = self.update.borrow().clone();
        match (there, update::shown()) {
            (None, Some(_)) => {
                let Ok(place) = session::home() else { return };
                let id = self.next.replace(self.next.get() + 1);
                *self.update.borrow_mut() = Some(Rc::new(Tab::other(id, Kind::Update(Lazy::new(())), place)));
            }
            (Some(t), None) => {
                if self.active.get() == t.id {
                    let n = {
                        let tabs = self.tabs.borrow();
                        tabs.iter().find(|x| x.id == self.before_update.get()).or(tabs.last()).map(|x| x.id)
                    };
                    n.into_iter().for_each(|n| self.activate(n));
                }
                *self.update.borrow_mut() = None;
                t.destroy();
            }
            (Some(t), Some(_)) => {
                if let Some(p) = t.update() {
                    p.refresh();
                }
            }
            (None, None) => {}
        }
        for p in crate::prefs::all() {
            p.refresh();
        }
        self.repaint();
    }
    /// The Update button on the About page.
    pub fn update_now(&'static self) {
        if self.update.borrow().is_none() {
            update::bring_back();
            self.update_changed();
        }
        let Some(id) = self.update.borrow().as_ref().map(|t| t.id) else { return };
        self.activate(id);
        if let Some(p) = self.tab(id).and_then(|t| t.update()) {
            p.start();
        }
    }
    pub fn save_all_docs(&'static self) {
        for d in self.tabs.borrow().clone().iter().filter_map(|t| t.doc()) {
            if d.dirty() && !d.save() {
                break;
            }
        }
    }
    pub fn close_window(&self) {
        unsafe {
            let _ = PostMessageW(Some(self.hwnd()), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
    }
    pub fn activate_tab(&'static self, id: u32) {
        if self.active.get() != id {
            self.activate(id);
        }
    }
    /// A document's name, file or unsaved state changed.
    pub fn doc_changed(&'static self, id: u32) {
        if let Some(t) = self.tab(id)
            && let Some(d) = t.doc()
        {
            *t.title.borrow_mut() = d.title();
            // Once saved, it gets its file's icon.
            let new = match (&*t.icon.borrow(), own_icon(ICON_NOTE)) {
                (Some(i), Some(note)) => Rc::ptr_eq(i, &note),
                (i, _) => i.is_none(),
            };
            if new
                && let Some(p) = d.path.borrow().as_ref()
                && let Some(i) = Pidl::parse(&p.to_string_lossy()).ok().and_then(|p| p.small_icon())
            {
                *t.icon.borrow_mut() = Some(Rc::new(i));
            }
            if id == self.active.get() {
                self.place_changed();
            }
        }
        self.repaint();
    }
    pub fn doc_focused(&self, _id: u32) {
        menu::dismiss();
    }
    pub fn show_tip(&self, tip: &str) {
        self.set_tip(tip);
    }
    pub fn ui_font(&self) -> HFONT {
        self.font.get()
    }
    pub fn field_brush(&self) -> HBRUSH {
        self.field_brush.get()
    }
    /// After "Reset folders" or "Restore defaults": folder tabs start afresh.
    pub fn reload_folders(&'static self) {
        for t in self.tabs.borrow().clone().iter().filter(|t| t.is_folder()) {
            t.destroy();
        }
        self.activate(self.active.get());
    }
    /// Some setting changed, in this window or another.
    fn settings_changed(&'static self) {
        cfg::reload();
        term::handoff::sync(self.hwnd());
        term::page::refresh();
        let dark = self.theme.get().dark;
        self.theme_changed();
        if self.theme.get().dark == dark {
            for d in doc::all() {
                d.apply_settings();
            }
            for p in crate::prefs::all() {
                p.refresh();
            }
        }
        let hides = crate::tab::hides();
        let refill = self.hides.replace(hides) != hides;
        for t in self.tabs.borrow().iter().filter(|t| t.is_folder()) {
            t.apply_flags();
            // Only when other files are to be shown, as it clears the selection.
            if refill {
                t.view_command(cmd::REFRESH);
            }
        }
        if let Some(p) = self.taskman_tab().and_then(|t| t.taskman()) {
            p.settings_changed();
        }
        self.sync_top();
        self.place_changed();
        self.repaint();
    }
    fn open_incoming(&'static self) {
        let incoming = std::mem::take(&mut *self.incoming.borrow_mut());
        for i in incoming {
            let start = match i {
                assoc::Incoming::File(p) if p.is_dir() => Start::parse(&p.to_string_lossy()),
                assoc::Incoming::File(p) => Some(Start::Doc(Spec { path: Some(p), ..Default::default() })),
                assoc::Incoming::Place(s) => Start::parse(&s),
            };
            match start {
                Some(Start::Folder(p)) => self.open_tab(p, true),
                Some(Start::Doc(s)) => self.open_doc(s, true),
                Some(Start::Terminal(s)) => self.open_terminal(s, true),
                Some(Start::Settings(pg)) => self.open_settings(Some(pg)),
                Some(Start::TaskMan(p)) => self.open_taskman(Some(p)),
                None => {}
            }
        }
        self.come_forward();
    }
    /// Shows the window in front, also when it is minimized or hidden behind
    /// its notification icon.
    fn come_forward(&self) {
        unsafe {
            let h = self.hwnd();
            if !IsWindowVisible(h).as_bool() {
                taskman::tray(h, false);
            } else if IsIconic(h).as_bool() {
                let _ = ShowWindow(h, SW_RESTORE);
            }
            let _ = SetForegroundWindow(h);
        }
    }
}

/// The app icon's menu: title, glyph and what the new window opens with.
const NEW_WINDOWS: [(&str, char, &str); 5] = [
    ("New File Explorer window", '\u{EC50}', "oxide:home"),
    ("New Terminal window", '\u{E756}', "oxide:terminal"),
    ("New Text document window", '\u{E8A5}', "oxide:note"),
    ("New Task Manager window", '\u{E9D9}', "oxide:taskmgr"),
    ("New Settings window", '\u{E713}', "oxide:settings"),
];

/// Shortcut text for the first nine profiles, as Windows Terminal shows it.
const PROFILE_KEYS: [&str; 9] = ["Ctrl+Shift+1", "Ctrl+Shift+2", "Ctrl+Shift+3", "Ctrl+Shift+4", "Ctrl+Shift+5", "Ctrl+Shift+6", "Ctrl+Shift+7", "Ctrl+Shift+8", "Ctrl+Shift+9"];

impl App {
    // ----- terminals -----

    /// Opens a profile by its place in the dropdown.
    fn open_profile(&'static self, n: usize) {
        let g = config::current().visible().nth(n).map(|p| p.guid.clone());
        if let Some(g) = g {
            self.open_terminal(term::Spec { profile: Some(g), ..Default::default() }, true);
        }
    }
    /// A terminal's title or state changed.
    pub fn tab_changed(&self, id: u32) {
        let Some(t) = self.tab(id) else { return };
        if let Some(term) = t.terminal() {
            let title = term.title();
            if *t.title.borrow() != title {
                *t.title.borrow_mut() = title;
            }
        }
        if id == self.active.get() && t.terminal().is_some() {
            unsafe {
                let _ = SetWindowTextW(self.hwnd(), &HSTRING::from(format!("{} - Oxide", t.title.borrow())));
            }
        }
        self.repaint();
    }
    /// The settings tab moved to another page.
    pub fn tab_changed_any(&self) {
        self.save_soon();
        self.repaint();
    }
    pub fn close_tab_soon(&self, id: u32) {
        unsafe {
            let _ = PostMessageW(Some(self.hwnd()), WM_CLOSE_TAB, WPARAM(id as usize), LPARAM(0));
        }
    }
    /// Open terminals take changed settings at once.
    pub fn terminal_settings_changed(&self) {
        for t in self.tabs.borrow().iter() {
            if let Some(x) = t.terminal() {
                x.settings_changed();
            }
        }
        self.repaint();
    }

    /// Windows Terminal's new tab dropdown, with Oxide's own tabs added.
    fn new_tab_menu(&'static self) {
        let s = config::current();
        let mut items = vec![];
        for (i, p) in s.visible().enumerate() {
            let g = p.guid.clone();
            let mut it = Item::new(p.name.replace('&', "&&"), '\u{E756}', move || self.open_terminal(term::Spec { profile: Some(g.clone()), ..Default::default() }, true));
            if let Some(img) = s.icon_file(p).and_then(|f| Image::from_file(&f)) {
                it.icon = menu::Icon::Image(Rc::new(img));
            }
            if let Some(k) = PROFILE_KEYS.get(i) {
                it = it.accel(k);
            }
            items.push(it);
        }
        items.push(Item::sep());
        items.push(with_icon(Item::new("File Explorer", '\u{EC50}', move || self.new_tab()).accel("Ctrl+T"), ICON_FILES));
        items.push(with_icon(Item::new("Text document", '\u{E8A5}', move || self.open_doc(Spec::default(), true)), ICON_NOTE));
        items.push(with_icon(Item::new("Task Manager", '\u{E9D9}', move || self.open_taskman(None)), ICON_TASKMAN));
        items.push(Item::sep());
        items.push(with_icon(Item::new("Settings", '\u{E713}', move || self.open_settings(None)).accel("Ctrl+,"), ICON_SETTINGS));
        self.dropdown(Hot::NewMenu, items);
    }
    /// The app icon's menu: a new window with one tab of the chosen kind.
    fn new_window_menu(&'static self) {
        let icons = [ICON_FILES, ICON_TERMINAL, ICON_NOTE, ICON_TASKMAN, ICON_SETTINGS];
        let entry = |((title, glyph, place), icon): ((&str, char, &'static str), usize)| with_icon(Item::new(title, glyph, move || session::spawn_window(place)), icon);
        let mut items: Vec<Item> = NEW_WINDOWS.into_iter().zip(icons).map(entry).collect();
        items.insert(items.len() - 1, Item::sep());
        items.push(Item::sep());
        items.push(Item::new("Exit Oxide", '\u{E7E8}', move || leave::begin(self, leave::Why::App, None, None)));
        self.dropdown(Hot::AppIcon, items);
    }

    /// Windows Terminal's key bindings, for a terminal tab. Keys it does not
    /// bind go to the shell.
    fn terminal_key(&'static self, k: VIRTUAL_KEY, ctrl: bool, shift: bool, alt: bool) -> bool {
        use alacritty_terminal::grid::Scroll;
        let Some(tab) = self.current() else { return false };
        let Some(term) = tab.terminal() else { return false };
        let ch = k.0 as u8 as char;
        let digit = ('1'..='9').contains(&ch);
        let n = (k.0 as usize).wrapping_sub(b'1' as usize);
        let s = config::current();
        let user = |keys: &str| s.bound(keys).map(str::to_string);
        match (ctrl, shift, alt) {
            (true, true, false) => match k {
                VK_TAB => self.cycle(-1),
                VK_UP => term.scroll(Scroll::Delta(1)),
                VK_DOWN => term.scroll(Scroll::Delta(-1)),
                VK_PRIOR => term.scroll(Scroll::PageUp),
                VK_NEXT => term.scroll(Scroll::PageDown),
                VK_HOME => term.scroll(Scroll::Top),
                VK_END => term.scroll(Scroll::Bottom),
                VK_SPACE => self.new_tab_menu(),
                _ if digit => self.open_profile(n),
                _ => match ch {
                    'C' => {
                        term.copy();
                    }
                    'V' => term.paste(),
                    'A' => term.select_all(),
                    'T' => self.open_terminal(term::Spec::default(), true),
                    'D' => self.duplicate(tab.id),
                    'W' => self.close_tab(tab.id),
                    'N' => session::spawn(term::Spec::PREFIX),
                    _ => return false,
                },
            },
            (true, false, false) => match k {
                VK_TAB => self.cycle(1),
                VK_INSERT => {
                    term.copy();
                }
                VK_OEM_COMMA => self.open_settings(None),
                VK_OEM_PLUS | VK_ADD => term.zoom(0.1),
                VK_OEM_MINUS | VK_SUBTRACT => term.zoom(-0.1),
                _ if ch == '0' || k == VK_NUMPAD0 => term.zoom(0.0),
                // Ctrl+C copies only a selection, as in Windows Terminal.
                _ if ch == 'C' && term.has_selection() => {
                    term.copy();
                }
                _ if ch == 'V' && user("ctrl+v").as_deref() == Some("paste") => term.paste(),
                _ => return false,
            },
            (true, false, true) if digit => {
                let id = {
                    let t = self.tabs.borrow();
                    if n == 8 { t.last() } else { t.get(n) }.map(|t| t.id)
                };
                if let Some(id) = id {
                    self.activate(id);
                }
            }
            (false, true, false) if k == VK_INSERT => term.paste(),
            (false, false, true) if k == VK_RETURN => self.full_screen(),
            (false, false, false) if k == VK_F11 => self.full_screen(),
            _ => return false,
        }
        true
    }
}

/// The icon resources, as build.rs numbers them: the program's own, then the
/// kinds of tab.
pub const ICON_OXIDE: usize = 1;
pub const ICON_TERMINAL: usize = 2;
pub const ICON_FILES: usize = 3;
pub const ICON_NOTE: usize = 4;
pub const ICON_TASKMAN: usize = 5;
pub const ICON_SETTINGS: usize = 6;

pub fn terminal_icon() -> Option<Rc<Image>> {
    own_icon(ICON_TERMINAL)
}
/// An icon resource of this program, loaded once.
pub fn own_icon(id: usize) -> Option<Rc<Image>> {
    thread_local! {
        static ICONS: RefCell<[Option<Rc<Image>>; 6]> = const { RefCell::new([const { None }; 6]) };
    }
    ICONS.with(|l| {
        let slot = &mut l.borrow_mut()[id - 1];
        if slot.is_none() {
            *slot = Image::from_icon(load_icon(id, 32)).map(Rc::new);
        }
        slot.clone()
    })
}
/// The same, in another size.
pub fn own_icon_at(id: usize, size: i32) -> Option<Rc<Image>> {
    thread_local! {
        static ICONS: RefCell<Vec<(usize, i32, Rc<Image>)>> = const { RefCell::new(vec![]) };
    }
    ICONS.with(|l| {
        let mut l = l.borrow_mut();
        if let Some(i) = l.iter().find(|i| (i.0, i.1) == (id, size)) {
            return Some(i.2.clone());
        }
        let i = Rc::new(Image::from_icon(load_icon(id, size))?);
        l.push((id, size, i.clone()));
        Some(i)
    })
}
fn load_icon(id: usize, size: i32) -> HICON {
    unsafe {
        let Ok(inst) = GetModuleHandleW(None) else { return HICON::default() };
        LoadImageW(Some(inst.into()), PCWSTR(id as _), IMAGE_ICON, size, size, LR_DEFAULTCOLOR).map_or(HICON::default(), |h| HICON(h.0))
    }
}
/// A menu item with one of this program's icons in place of its glyph.
fn with_icon(mut it: Item, id: usize) -> Item {
    if let Some(i) = own_icon(id) {
        it.icon = menu::Icon::Image(i);
    }
    it
}

/// Shells typed into the address bar open as terminal tabs in this folder.
fn terminal_command(text: &str, dir: Option<String>) -> Option<term::Spec> {
    let text = text.trim();
    let (first, rest) = text.split_once(' ').unwrap_or((text, ""));
    let exe = first.trim_matches('"').to_ascii_lowercase();
    let exe = exe.strip_suffix(".exe").unwrap_or(&exe).to_string();
    if !matches!(exe.as_str(), "cmd" | "powershell" | "pwsh" | "wt" | "wsl" | "bash") {
        return None;
    }
    let dir = dir.filter(|d| std::path::Path::new(d).is_dir());
    if exe == "wt" {
        return Some(term::Spec { dir, ..Default::default() });
    }
    if rest.trim().is_empty() && exe != "bash" {
        let s = config::current();
        let program = |p: &config::Profile| {
            let c = p.commandline();
            let first = if let Some(r) = c.strip_prefix('"') { r.split('"').next().unwrap_or("").to_string() } else { c.split(' ').next().unwrap_or("").to_string() };
            let name = std::path::Path::new(&first).file_name().map(|n| n.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
            name.strip_suffix(".exe").unwrap_or(&name).to_string()
        };
        if let Some(p) = s.profiles.iter().filter(|p| !p.hidden).chain(s.profiles.iter()).find(|p| program(p) == exe) {
            return Some(term::Spec { profile: Some(p.guid.clone()), dir, ..Default::default() });
        }
    }
    Some(term::Spec { command: Some(text.to_string()), title: Some(first.trim_matches('"').to_string()), dir, ..Default::default() })
}

fn same_file(a: &std::path::Path, b: &std::path::Path) -> bool {
    a.as_os_str().eq_ignore_ascii_case(b.as_os_str()) || std::fs::canonicalize(a).ok().zip(std::fs::canonicalize(b).ok()).is_some_and(|(x, y)| x == y)
}

thread_local! {
    static SETTINGS_MSG: u32 = cfg::changed_message();
    static TASKMAN_MSG: u32 = taskman::show_message();
    static EXTRACT_MSG: u32 = extract::message();
    static LEAVE_MSG: u32 = leave::message();
    static UPDATE_MSG: u32 = update::message();
}

fn addr_rect(w: f32) -> R {
    let s = search_rect(w);
    R::new(201.0, TABS_H + 8.0, (s.x - 8.0 - 201.0).max(60.0), 32.0)
}
fn search_rect(w: f32) -> R {
    let sw = (w * 0.235).clamp(140.0, 360.0);
    R::new(w - 11.0 - sw, TABS_H + 8.0, sw, 32.0)
}

fn view_mode(t: &Tab) -> (FOLDERVIEWMODE, i32) {
    let (mut m, mut s) = (FOLDERVIEWMODE::default(), 0);
    if let Some(v) = t.folder_view() {
        unsafe {
            let _ = v.GetViewModeAndIconSize(&mut m, &mut s);
        }
    }
    (m, s)
}
pub fn current_view(t: &Tab) -> (FOLDERVIEWMODE, i32) {
    view_mode(t)
}

pub fn can_paste() -> bool {
    unsafe {
        let ids = windows::Win32::System::DataExchange::RegisterClipboardFormatW(w!("Shell IDList Array"));
        let desc = windows::Win32::System::DataExchange::RegisterClipboardFormatW(w!("FileGroupDescriptorW"));
        [15, ids, desc].iter().any(|f| IsClipboardFormatAvailable(*f).is_ok())
    }
}

fn text_of(h: HWND) -> String {
    let mut b = vec![0u16; unsafe { GetWindowTextLengthW(h) } as usize + 1];
    let n = unsafe { GetWindowTextW(h, &mut b) } as usize;
    String::from_utf16_lossy(&b[..n])
}
fn class_of(h: HWND) -> String {
    let mut b = [0u16; 64];
    let n = unsafe { GetClassNameW(h, &mut b) } as usize;
    String::from_utf16_lossy(&b[..n])
}
/// The window's icon (taskbar, Alt+Tab), at the size Windows wants.
fn app_icon(metric: SYSTEM_METRICS_INDEX) -> HICON {
    load_icon(ICON_OXIDE, unsafe { GetSystemMetrics(metric) })
}

/// What the accessibility tree reports for the main window.
pub fn elements() -> Vec<uia::El> {
    let Some(a) = app() else { return vec![] };
    let Ok(spots) = a.spots.try_borrow() else { return vec![] };
    let s = a.scale();
    let mut o = [POINT::default()];
    unsafe {
        MapWindowPoints(Some(a.hwnd()), None, &mut o);
    }
    let at = |r: R| {
        let r = r.px(s);
        RECT { left: r.left + o[0].x, right: r.right + o[0].x, top: r.top + o[0].y, bottom: r.bottom + o[0].y }
    };
    spots
        .iter()
        .map(|s| uia::El {
            name: s.name.clone(),
            key: s.id.key(),
            kind: if matches!(s.id, Hot::Tab(_)) { UIA_TabItemControlTypeId } else { UIA_ButtonControlTypeId },
            rect: at(s.r),
            enabled: s.enabled,
            checked: matches!(s.id, Hot::Tab(i) if i == a.active.get()),
        })
        .collect()
}

/// Sits in front of the hosted file view to replace its context menu, and to keep its
/// options Oxide's.
unsafe extern "system" fn view_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM, _: usize, id: usize) -> LRESULT {
    unsafe {
        if m == WM_CONTEXTMENU
            && let Some(a) = app()
            && !a.bypass_menu.get()
            && let Some(t) = a.tab(id as u32)
            && context::show(a, &t, w, l)
        {
            return LRESULT(0);
        }
        if m == WM_NCDESTROY {
            let _ = RemoveWindowSubclass(h, Some(view_proc), 1);
        }
        let r = DefSubclassProc(h, m, w, l);
        // After a refresh and an announced change of settings the view goes by Explorer's
        // own options again, such as Windows' check boxes.
        if (m == WM_SETTINGCHANGE || m == WM_COMMAND && w.0 & 0xffff == cmd::REFRESH)
            && let Some(t) = app().and_then(|a| a.tab(id as u32))
        {
            t.apply_flags();
        }
        r
    }
}

unsafe extern "system" fn wndproc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        let Some(a) = app() else { return DefWindowProcW(h, m, w, l) };
        if m == WM_NCCREATE {
            a.hwnd.set(h);
        }
        // DWM draws the real caption buttons, including the snap layouts flyout.
        let mut r = LRESULT(0);
        if a.saved_placement.get().is_none() && DwmDefWindowProc(h, m, w, l, &mut r).as_bool() {
            return r;
        }
        handle(a, h, m, w, l).unwrap_or_else(|| DefWindowProcW(h, m, w, l))
    }
}

unsafe fn handle(a: &'static App, h: HWND, m: u32, w: WPARAM, l: LPARAM) -> Option<LRESULT> {
    unsafe {
        match m {
            WM_NCCALCSIZE if w.0 != 0 && a.saved_placement.get().is_none() => {
                let p = &mut *(l.0 as *mut NCCALCSIZE_PARAMS);
                let top = p.rgrc[0].top;
                DefWindowProcW(h, m, w, l);
                p.rgrc[0].top = top;
                if IsZoomed(h).as_bool() {
                    let dpi = GetDpiForWindow(h);
                    p.rgrc[0].top += GetSystemMetricsForDpi(SM_CYSIZEFRAME, dpi) + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi);
                }
            }
            WM_NCHITTEST => {
                let r = DefWindowProcW(h, m, w, l);
                if r.0 != HTCLIENT as isize {
                    return Some(r);
                }
                let mut p = [POINT { x: (l.0 & 0xffff) as i16 as i32, y: (l.0 >> 16 & 0xffff) as i16 as i32 }];
                MapWindowPoints(None, Some(h), &mut p);
                let s = a.scale();
                let (x, y) = (p[0].x as f32 / s, p[0].y as f32 / s);
                if a.saved_placement.get().is_some() || y >= TABS_H {
                    return Some(LRESULT(HTCLIENT as isize));
                }
                if y < 6.0 && !IsZoomed(h).as_bool() {
                    return Some(LRESULT(HTTOP as isize));
                }
                return Some(LRESULT(if a.hit(x, y).is_some() { HTCLIENT } else { HTCAPTION } as isize));
            }
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(h, &mut ps);
                a.paint(dc);
                let _ = EndPaint(h, &ps);
            }
            WM_ERASEBKGND => return Some(LRESULT(1)),
            WM_SIZE => {
                if w.0 != SIZE_MINIMIZED as usize {
                    a.layout();
                    a.save_soon();
                } else if cfg::on("task.hide") && a.current().is_some_and(|t| matches!(t.kind, Kind::TaskMan(_))) {
                    taskman::tray(h, true);
                }
            }
            WM_MOVE => a.save_soon(),
            WM_GETMINMAXINFO => {
                let i = &mut *(l.0 as *mut MINMAXINFO);
                let s = a.scale();
                i.ptMinTrackSize = POINT { x: (520.0 * s) as i32, y: (320.0 * s) as i32 };
            }
            WM_DPICHANGED => {
                let r = &*(l.0 as *const RECT);
                a.control_font();
                a.frame();
                let _ = SetWindowPos(h, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
            }
            WM_ACTIVATE => {
                if w.0 & 0xffff == 0 {
                    menu::dismiss();
                } else {
                    cfg::mark_active(h);
                    a.status_soon();
                }
                a.frame();
                return None;
            }
            WM_SETFOCUS => {
                a.focus_soon();
            }
            WM_SETTINGCHANGE | WM_THEMECHANGED | WM_DWMCOLORIZATIONCOLORCHANGED => {
                a.theme_changed();
                crate::boxes::recolour();
                return None;
            }
            WM_MOUSEMOVE => {
                let (x, y) = a.mouse_pos(l);
                a.mouse_move(x, y);
            }
            WM_MOUSELEAVE => a.set_hot(None),
            WM_NCMOUSEMOVE => {
                a.set_hot(None);
                return None;
            }
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
                let (x, y) = a.mouse_pos(l);
                let hit = a.hit(x, y);
                a.set_hot(hit);
                a.pressed.set(hit);
                a.press_at.set((x, y));
                if hit.is_some() {
                    SetCapture(h);
                }
                if let Some(t @ Hot::Tab(_)) = hit {
                    a.press(t);
                }
                a.repaint();
            }
            WM_LBUTTONUP => {
                let (x, y) = a.mouse_pos(l);
                a.button_up(x, y);
            }
            WM_CAPTURECHANGED => {
                a.pressed.set(None);
                a.drag_tab.set(false);
            }
            WM_MBUTTONUP => {
                let (x, y) = a.mouse_pos(l);
                match a.hit(x, y) {
                    Some(Hot::Tab(id) | Hot::Close(id)) => a.close_tab(id),
                    Some(c @ Hot::Crumb(_)) => {
                        if let Some(p) = a.spot_place(c) {
                            a.open_tab(p, false);
                        }
                    }
                    _ => {}
                }
            }
            WM_RBUTTONUP => {
                let (x, y) = a.mouse_pos(l);
                let mut p = POINT::default();
                let _ = GetCursorPos(&mut p);
                match a.hit(x, y) {
                    Some(Hot::Tab(id) | Hot::Close(id)) => a.tab_menu(id, p),
                    Some(Hot::AppIcon) => a.new_window_menu(),
                    Some(Hot::Cmd(Cmd::Back | Cmd::Forward)) => a.history_menu(),
                    Some(c @ (Hot::Crumb(_) | Hot::Address)) => {
                        let place = a.spot_place(c).or_else(|| a.current().map(|t| t.place.borrow().clone()));
                        if let Some(place) = place {
                            let text = place.path().unwrap_or_else(|| place.parsing());
                            let q = place.clone();
                            let items = vec![
                                Item::new("Copy address", '\u{E8C8}', move || context::set_clipboard(h, &text)),
                                Item::new("Edit address", '\u{E70F}', move || a.begin_edit()),
                                Item::sep(),
                                Item::new("Open in new tab", '\u{E8A7}', move || a.open_tab(place.clone(), true)),
                                Item::new("Open in new window", '\u{E78B}', move || session::spawn(&q.parsing())),
                            ];
                            menu::show(&a.gfx, a.theme.get(), h, Menu { items, ..Default::default() }, p, false);
                        }
                    }
                    _ => {}
                }
            }
            WM_COMMAND if w.0 >> 16 == EN_CHANGE_CODE && w.0 & 0xffff == 2 => {
                if !a.muting.get() {
                    SetTimer(Some(h), T_SEARCH, 500, None);
                }
            }
            WM_COMMAND if w.0 >> 16 == EN_KILLFOCUS as usize && w.0 & 0xffff == 1 => a.end_edit(),
            WM_CTLCOLOREDIT => {
                let t = a.theme.get();
                let dc = HDC(w.0 as _);
                SetTextColor(dc, t.text.colorref());
                SetBkColor(dc, t.field.colorref());
                return Some(LRESULT(a.field_brush.get().0 as isize));
            }
            WM_TIMER => {
                let _ = KillTimer(Some(h), w.0);
                match w.0 {
                    T_STATUS => a.update_status(),
                    T_SEARCH => a.run_search(),
                    T_SAVE => a.save(),
                    T_TREE => {
                        if let Some(t) = a.current() {
                            t.sync_tree();
                        }
                    }
                    T_ASSOC => assoc::check_after_update(h),
                    T_EXTRACT => a.extracts_changed(),
                    T_RING => a.turn_ring(),
                    T_LEAVE => leave::tick(a),
                    T_LASTED => a.save(),
                    T_UPDATE => {
                        // The first time is the launch.
                        update::maybe_check(!a.asked_once.replace(true));
                        SetTimer(Some(h), T_UPDATE, update::EVERY.as_millis() as u32, None);
                    }
                    _ => return None,
                }
            }
            WM_ADDRESS => a.address_ready(*Box::from_raw(l.0 as *mut Address)),
            WM_FOUND => a.found(*Box::from_raw(l.0 as *mut Found)),
            WM_CHILDREN => {
                let c = *Box::from_raw(l.0 as *mut Children);
                let items = c.list.into_iter().map(|(n, p, i)| Item {
                    icon: i.map_or(menu::Icon::None, |i| menu::Icon::Image(Rc::new(i))),
                    ..Item::new(n.replace('&', "&&"), '\0', move || a.go(&p))
                });
                a.dropdown(c.spot, items.collect());
            }
            WM_PRESS => {
                if let Some(hot) = Hot::from_key(w.0) {
                    a.press(hot);
                }
            }
            WM_FOCUS_VIEW => {
                let edits = [a.addr.get(), a.search.get()];
                let f = GetFocus();
                if let Some(t) = a.current()
                    && (GetForegroundWindow() == h || f == h)
                    && !(a.editing.get() && f == edits[0])
                    && !a.in_view(f)
                {
                    t.focus_view();
                }
            }
            WM_GETOBJECT => return uia::get_object(h, w, l, uia::Of::Main),
            WM_COPYDATA => {
                // Another Oxide process hands over files or places; open them after it returns.
                if a.closing.get() {
                    return None;
                }
                if leave::received(l) {
                    return Some(LRESULT(1));
                }
                if let Some(f) = assoc::asked_to_show(l) {
                    let id = a.folder_tab(&f)?;
                    let _ = PostMessageW(Some(h), WM_SHOW_TAB, WPARAM(id as usize), LPARAM(0));
                    return Some(LRESULT(1));
                }
                if term::handoff::received(l) {
                    return Some(LRESULT(1));
                }
                let Some(paths) = assoc::received(l) else { return None };
                a.incoming.borrow_mut().extend(paths);
                let _ = PostMessageW(Some(h), WM_OPEN_DOCS, WPARAM(0), LPARAM(0));
                return Some(LRESULT(1));
            }
            WM_OPEN_DOCS => a.open_incoming(),
            term::handoff::WM_ADOPT => {
                a.open_terminal(term::Spec { adopt: Some(w.0 as u32), ..Default::default() }, true);
                a.come_forward();
            }
            WM_CLOSE_TAB => a.close_tab(w.0 as u32),
            WM_LEAVE => a.depart(true),
            m if m == LEAVE_MSG.with(|s| *s) => return Some(LRESULT(a.leave_asked(w.0, l.0))),
            WM_PASSWORD => {
                a.extracts.ask_password(a);
                a.extracts_changed();
            }
            WM_SHOW_TAB => {
                a.come_forward();
                a.activate_tab(w.0 as u32);
            }
            m if m == EXTRACT_MSG.with(|s| *s) => a.extracts_changed(),
            taskman::WM_TRAY => taskman::tray_event(a, l),
            m if m == UPDATE_MSG.with(|s| *s) => a.update_changed(),
            m if m == SETTINGS_MSG.with(|s| *s) => a.settings_changed(),
            m if m == TASKMAN_MSG.with(|s| *s) => return Some(LRESULT(a.taskman_asked(w.0) as isize)),
            WM_CLOSE => a.close(),
            WM_ENDSESSION if w.0 != 0 => {
                a.tries.set(0);
                a.prepare();
            }
            WM_DESTROY => {
                cfg::unmark_active(h);
                term::handoff::stop(h);
                PostQuitMessage(0);
            }
            _ => return None,
        }
        Some(LRESULT(0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn element_keys_round_trip() {
        let mut all = vec![Hot::AppIcon, Hot::NewTab, Hot::NewMenu, Hot::Overflow, Hot::Address, Hot::Ring, Hot::Crumb(3), Hot::Arrow(4), Hot::Tab(7), Hot::Close(7)];
        all.extend(CMDS.map(Hot::Cmd));
        for h in all {
            assert_eq!(Hot::from_key(h.key()), Some(h));
        }
        assert_eq!(Hot::from_key(0), None);
        assert_eq!(Hot::from_key(999), None);
    }
    #[test]
    fn shells_typed_in_the_address_bar() {
        assert!(terminal_command("notepad", None).is_none());
        assert_eq!(terminal_command("wt", Some(r"C:\Windows".into())).unwrap().dir.as_deref(), Some(r"C:\Windows"));
        let s = terminal_command("cmd /k dir", None).unwrap();
        assert_eq!((s.command.as_deref(), s.title.as_deref()), (Some("cmd /k dir"), Some("cmd")));
        assert!(terminal_command("cmd.exe", None).is_some());
    }
    #[test]
    fn saved_tabs_read_back() {
        assert!(matches!(Start::parse("oxide:settings|startup"), Some(Start::Settings(Pg::Startup))));
        assert!(matches!(Start::parse("oxide:settings|editor"), Some(Start::Settings(Pg::Editor))));
        assert!(matches!(Start::parse("oxide:taskmgr|details"), Some(Start::TaskMan(taskman::Tp::Details))));
        assert!(matches!(Start::parse("oxide:terminal||C:\\Windows"), Some(Start::Terminal(s)) if s.dir.as_deref() == Some("C:\\Windows")));
    }
    #[test]
    fn every_new_window_opens_its_kind_of_tab() {
        let kinds = NEW_WINDOWS.map(|e| match Start::parse(e.2) {
            Some(Start::Folder(_)) => "folder",
            Some(Start::Terminal(_)) => "terminal",
            Some(Start::Doc(_)) => "note",
            Some(Start::TaskMan(_)) => "taskmgr",
            Some(Start::Settings(_)) => "settings",
            None => "none",
        });
        assert_eq!(kinds, ["folder", "terminal", "note", "taskmgr", "settings"]);
    }
    #[test]
    fn bars_never_overlap() {
        for w in [520.0, 700.0, 1184.0, 3840.0] {
            let (a, s) = (addr_rect(w), search_rect(w));
            assert!(a.x + a.w <= s.x && s.x + s.w <= w, "{w}");
        }
    }
}
