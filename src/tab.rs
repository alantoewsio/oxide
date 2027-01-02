//! One tab: Explorer's own file view and navigation pane, hosted through the
//! documented IExplorerBrowser API, plus Oxide's navigation history.
use crate::doc::Doc;
use crate::gfx::Image;
use crate::settings::{self as cfg};
use crate::shell::*;
use crate::taskman;
use crate::term::page::{Page, Pg};
use crate::term::{Spec as TermSpec, Terminal};
use crate::update;
use crate::window::{App, ICON_FILES, ICON_NOTE, ICON_SETTINGS, ICON_TASKMAN, ICON_TERMINAL, own_icon};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use windows::Win32::Foundation::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Ole::IOleWindow;
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Controls::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

pub const S_FALSE_ERR: HRESULT = HRESULT(1);

/// Visited folders with a current position, as in a web browser.
pub struct History<T> {
    pub list: Vec<T>,
    pub at: usize,
    pending: Option<usize>,
}
impl<T> Default for History<T> {
    fn default() -> Self {
        History { list: vec![], at: 0, pending: None }
    }
}
impl<T> History<T> {
    /// Records an arrival. Returning to a history entry only moves the position.
    pub fn arrive(&mut self, place: T, same: impl Fn(&T, &T) -> bool) {
        if let Some(i) = self.pending.take()
            && self.list.get(i).is_some_and(|p| same(p, &place))
        {
            self.at = i;
            return;
        }
        if self.list.get(self.at).is_some_and(|p| same(p, &place)) {
            return;
        }
        if !self.list.is_empty() {
            self.list.truncate(self.at + 1);
        }
        self.list.push(place);
        if self.list.len() > 100 {
            self.list.remove(0);
        }
        self.at = self.list.len() - 1;
    }
    pub fn go(&mut self, i: usize) -> Option<&T> {
        let p = self.list.get(i)?;
        self.pending = Some(i);
        Some(p)
    }
    pub fn cancel(&mut self) {
        self.pending = None;
    }
    pub fn can_back(&self) -> bool {
        self.at > 0
    }
    pub fn can_forward(&self) -> bool {
        self.at + 1 < self.list.len()
    }
}

/// What a tab shows: a folder (Explorer's view), a document, a terminal, the
/// settings or the Task Manager.
pub enum Kind {
    Folder,
    Doc(Rc<Doc>),
    Terminal(Lazy<TermSpec, Terminal>),
    Settings(Lazy<Pg, Page>),
    TaskMan(Lazy<taskman::Tp, taskman::Page>),
    /// A new version; the window keeps this tab apart from the others.
    Update(Lazy<(), update::page::Page>),
}

/// A window made when its tab is first shown: what to open, and once open,
/// the window. Restored terminals start no shell until they are looked at.
pub struct Lazy<S, T> {
    pub start: RefCell<S>,
    open: RefCell<Option<Rc<T>>>,
}
impl<S, T> Lazy<S, T> {
    pub fn new(start: S) -> Lazy<S, T> {
        Lazy { start: RefCell::new(start), open: RefCell::new(None) }
    }
    pub fn get(&self) -> Option<Rc<T>> {
        self.open.borrow().clone()
    }
}

pub struct Tab {
    pub id: u32,
    pub kind: Kind,
    browser: RefCell<Option<IExplorerBrowser>>,
    cookie: Cell<u32>,
    /// Where the tab is, or where it will open once first shown.
    pub place: RefCell<Pidl>,
    pub title: RefCell<String>,
    pub icon: RefCell<Option<Rc<Image>>>,
    pub history: RefCell<History<Pidl>>,
    /// While showing search results: the folder that was searched, and the text.
    pub search: RefCell<Option<(Pidl, String)>>,
    /// The results folder of that search.
    pub results: RefCell<Option<Pidl>>,
    pub view: Cell<HWND>,
    /// An item to select once the folder is shown.
    pub select: RefCell<Option<Pidl>>,
}

impl Tab {
    pub fn new(id: u32, place: Pidl) -> Tab {
        Tab {
            id,
            kind: Kind::Folder,
            title: RefCell::new(place.title()),
            icon: RefCell::new(own_icon(ICON_FILES)),
            browser: RefCell::new(None),
            cookie: Cell::new(0),
            place: RefCell::new(place),
            history: Default::default(),
            search: RefCell::new(None),
            results: RefCell::new(None),
            view: Cell::new(HWND::default()),
            select: RefCell::new(None),
        }
    }

    /// A document, terminal or settings tab. `place` is only a stand-in there.
    pub fn other(id: u32, kind: Kind, place: Pidl) -> Tab {
        let title = match &kind {
            Kind::Doc(d) => d.title(),
            Kind::Terminal(l) => l.start.borrow().title.clone().unwrap_or_else(|| "Terminal".into()),
            Kind::Settings(_) => "Settings".to_string(),
            Kind::TaskMan(_) => "Task Manager".to_string(),
            Kind::Update(_) => "Update Available".to_string(),
            Kind::Folder => place.title(),
        };
        let icon = match &kind {
            Kind::Doc(d) => {
                let file = d.path.borrow().as_ref().and_then(|p| Pidl::parse(&p.to_string_lossy()).ok()).and_then(|p| p.small_icon()).map(Rc::new);
                file.or_else(|| own_icon(ICON_NOTE))
            }
            Kind::Terminal(_) => own_icon(ICON_TERMINAL),
            Kind::Settings(_) => own_icon(ICON_SETTINGS),
            Kind::TaskMan(_) => own_icon(ICON_TASKMAN),
            Kind::Update(_) => None,
            Kind::Folder => own_icon(ICON_FILES),
        };
        Tab { kind, title: RefCell::new(title), icon: RefCell::new(icon), ..Tab::new(id, place) }
    }
    pub fn is_folder(&self) -> bool {
        matches!(self.kind, Kind::Folder)
    }
    pub fn doc(&self) -> Option<Rc<Doc>> {
        if let Kind::Doc(d) = &self.kind { Some(d.clone()) } else { None }
    }
    pub fn terminal(&self) -> Option<Rc<Terminal>> {
        if let Kind::Terminal(l) = &self.kind { l.get() } else { None }
    }
    pub fn page(&self) -> Option<Rc<Page>> {
        if let Kind::Settings(l) = &self.kind { l.get() } else { None }
    }
    pub fn taskman(&self) -> Option<Rc<taskman::Page>> {
        if let Kind::TaskMan(l) = &self.kind { l.get() } else { None }
    }
    pub fn update(&self) -> Option<Rc<update::page::Page>> {
        if let Kind::Update(l) = &self.kind { l.get() } else { None }
    }
    /// The window of a terminal, settings or Task Manager tab, once it is open.
    fn pane(&self) -> Option<HWND> {
        match &self.kind {
            Kind::Terminal(l) => l.get().map(|t| t.hwnd()),
            Kind::Settings(l) => l.get().map(|p| p.hwnd()),
            Kind::TaskMan(l) => l.get().map(|p| p.hwnd()),
            Kind::Update(l) => l.get().map(|p| p.hwnd()),
            _ => None,
        }
    }
    /// How the tab is saved with the session: None for a terminal that isn't
    /// kept, such as one running an installer, and for an empty document.
    pub fn session(&self) -> Option<String> {
        match &self.kind {
            Kind::Folder => Some(self.search.borrow().as_ref().map_or_else(|| self.place.borrow().parsing(), |s| s.0.parsing())),
            Kind::Doc(d) => d.kept().then(|| format!("{}{}", crate::session::DOC, d.ghost.borrow())),
            Kind::Terminal(l) => l.get().map_or_else(|| l.start.borrow().clone(), |t| t.spec_now()).session(),
            Kind::Settings(l) => Some(l.get().map_or_else(|| Page::session_of(&l.start.borrow()), |p| p.session())),
            Kind::TaskMan(l) => Some(l.get().map_or_else(|| taskman::Page::session_of(*l.start.borrow()), |p| p.session())),
            Kind::Update(_) => None,
        }
    }

    pub fn browser(&self) -> Option<IExplorerBrowser> {
        self.browser.borrow().clone()
    }

    /// Creates the browser on first use, so restored tabs cost nothing.
    pub fn ensure(&self, app: &'static App, rc: RECT) -> Result<()> {
        match &self.kind {
            Kind::Doc(d) => return d.ensure(rc),
            Kind::Terminal(l) => {
                if l.get().is_none() {
                    let t = Terminal::open(app, self.id, l.start.borrow().clone(), app.hwnd(), rc)?;
                    *self.title.borrow_mut() = t.title();
                    *l.open.borrow_mut() = Some(t);
                }
                return Ok(());
            }
            Kind::Settings(l) => {
                if l.get().is_none() {
                    *l.open.borrow_mut() = Some(Page::open(app, l.start.borrow().clone(), app.hwnd(), rc)?);
                }
                return Ok(());
            }
            Kind::TaskMan(l) => {
                if l.get().is_none() {
                    *l.open.borrow_mut() = Some(taskman::Page::open(app, *l.start.borrow(), app.hwnd(), rc)?);
                }
                return Ok(());
            }
            Kind::Update(l) => {
                if l.get().is_none() {
                    *l.open.borrow_mut() = Some(update::page::Page::open(app, app.hwnd(), rc)?);
                }
                return Ok(());
            }
            Kind::Folder => {}
        }
        if self.browser.borrow().is_some() {
            return Ok(());
        }
        unsafe {
            let b: IExplorerBrowser = CoCreateInstance(&ExplorerBrowser, None, CLSCTX_INPROC_SERVER)?;
            let host: IServiceProvider = Host(Sta::new(HostState { app, id: self.id })).into();
            IUnknown_SetSite(&b, &host)?;
            b.SetOptions(EBO_SHOWFRAMES | EBO_NOTRAVELLOG | EBO_NOBORDER)?;
            // "Reset folders" moves to a fresh bag; Explorer's own stays untouched.
            let bag = match cfg::get(cfg::BAG).as_str() {
                "0" | "" => "Oxide".to_string(),
                n => format!("Oxide.{n}"),
            };
            b.SetPropertyBag(&HSTRING::from(bag))?;
            let fs = FOLDERSETTINGS {
                ViewMode: FVM_DETAILS.0 as u32,
                fFlags: (FWF_SHOWSELALWAYS.0 | FWF_AUTOARRANGE.0) as u32,
            };
            b.Initialize(app.hwnd(), &rc, Some(&fs))?;
            self.cookie.set(b.Advise(&host.cast::<IExplorerBrowserEvents>()?)?);
            *self.browser.borrow_mut() = Some(b);
        }
        let p = self.place.borrow().clone();
        self.browse(&p)
    }

    /// Ends a terminal's shell. `ensure` starts another one, with what this
    /// one showed.
    pub fn park(&self) {
        if let Kind::Terminal(l) = &self.kind
            && let Some(t) = l.get()
        {
            t.keep();
            *l.start.borrow_mut() = t.spec_now();
            self.destroy();
        }
    }
    /// The tab is closed for good: what its terminal kept goes too.
    pub fn forget_kept(&self) {
        if let Kind::Terminal(l) = &self.kind {
            let id = l.get().map_or_else(|| l.start.borrow().keep.clone(), |t| t.spec_now().keep);
            if let Some(id) = id {
                crate::term::keep::forget(&id);
            }
        }
    }

    /// Drops the browser; `ensure` builds a new one at the same place.
    pub fn destroy(&self) {
        match &self.kind {
            Kind::Doc(d) => return d.destroy(),
            Kind::Terminal(l) => {
                let gone = l.open.borrow_mut().take();
                if let Some(t) = gone {
                    t.destroy();
                }
                return;
            }
            Kind::Settings(l) => {
                let gone = l.open.borrow_mut().take();
                if let Some(p) = gone {
                    p.destroy();
                }
                return;
            }
            Kind::TaskMan(l) => {
                let gone = l.open.borrow_mut().take();
                if let Some(p) = gone {
                    p.destroy();
                }
                return;
            }
            Kind::Update(l) => {
                let gone = l.open.borrow_mut().take();
                if let Some(p) = gone {
                    p.destroy();
                }
                return;
            }
            Kind::Folder => {}
        }
        let b = self.browser.borrow_mut().take();
        self.view.set(HWND::default());
        if let Some(b) = b {
            unsafe {
                let _ = b.Unadvise(self.cookie.get());
                let _ = IUnknown_SetSite(&b, None::<&IUnknown>);
                let _ = b.Destroy();
            }
        }
    }

    pub fn browse(&self, p: &Pidl) -> Result<()> {
        match self.browser() {
            Some(b) => unsafe { b.BrowseToIDList(p.ptr(), SBSP_ABSOLUTE) },
            None => {
                *self.place.borrow_mut() = p.clone();
                Ok(())
            }
        }
    }

    pub fn set_rect(&self, rc: RECT) {
        match &self.kind {
            Kind::Doc(d) => return d.set_rect(rc),
            Kind::Terminal(_) | Kind::Settings(_) | Kind::TaskMan(_) | Kind::Update(_) => {
                if let Some(h) = self.pane() {
                    unsafe {
                        let _ = MoveWindow(h, rc.left, rc.top, rc.right - rc.left, rc.bottom - rc.top, true);
                    }
                }
                return;
            }
            Kind::Folder => {}
        }
        if let Some(b) = self.browser() {
            unsafe {
                let _ = b.SetRect(None, rc);
            }
        }
    }

    pub fn window(&self) -> Option<HWND> {
        if let Some(h) = self.pane() {
            return Some(h);
        }
        unsafe { self.browser()?.cast::<IOleWindow>().ok()?.GetWindow().ok() }
    }
    pub fn show(&self, on: bool) {
        match &self.kind {
            Kind::Doc(d) => return d.show(on),
            _ => {}
        }
        if let Some(h) = self.window() {
            unsafe {
                let _ = ShowWindow(h, if on { SW_SHOW } else { SW_HIDE });
            }
        }
    }

    pub fn shell_view(&self) -> Option<IShellView> {
        unsafe { self.browser()?.GetCurrentView().ok() }
    }
    pub fn folder_view(&self) -> Option<IFolderView2> {
        self.shell_view()?.cast().ok()
    }
    pub fn focus_view(&self) {
        match &self.kind {
            Kind::Doc(d) => return d.focus(),
            Kind::Update(l) => {
                if let Some(p) = l.get() {
                    p.focus_page();
                }
                return;
            }
            Kind::Terminal(_) | Kind::Settings(_) | Kind::TaskMan(_) => {
                if let Some(h) = self.pane() {
                    unsafe {
                        let _ = windows::Win32::UI::Input::KeyboardAndMouse::SetFocus(Some(h));
                    }
                }
                return;
            }
            Kind::Folder => {}
        }
        if let Some(v) = self.shell_view()
            && unsafe { v.GetWindow() }.is_ok_and(|h| h == self.view.get() && unsafe { IsWindow(Some(h)) }.as_bool())
        {
            unsafe {
                let _ = v.UIActivate(SVUIA_ACTIVATE_FOCUS.0 as u32);
            }
        }
    }

    /// Selected items; empty when nothing is selected.
    pub fn selection(&self) -> Option<IShellItemArray> {
        unsafe { self.folder_view()?.GetSelection(false).ok() }
    }
    pub fn selected(&self, max: u32) -> Vec<IShellItem> {
        let Some(a) = self.selection() else { return vec![] };
        unsafe { (0..a.GetCount().unwrap_or(0).min(max)).filter_map(|i| a.GetItemAt(i).ok()).collect() }
    }
    /// (all items, selected items)
    pub fn counts(&self) -> (i32, i32) {
        let Some(v) = self.folder_view() else { return (0, 0) };
        unsafe { (v.ItemCount(SVGIO_ALLVIEW).unwrap_or(0), v.ItemCount(SVGIO_SELECTION).unwrap_or(0)) }
    }

    /// The hosted navigation pane starts with its first entry highlighted and
    /// never clears it, so drop a highlight that is not the current folder.
    pub fn sync_tree(&self) {
        unsafe extern "system" fn visit(h: HWND, l: LPARAM) -> BOOL {
            let mut b = [0u16; 32];
            unsafe {
                let n = GetClassNameW(h, &mut b) as usize;
                if String::from_utf16_lossy(&b[..n]) == "SysTreeView32" {
                    *(l.0 as *mut HWND) = h;
                    return FALSE;
                }
            }
            TRUE
        }
        let mut tree = HWND::default();
        let Some(w) = self.window() else { return };
        unsafe {
            let _ = EnumChildWindows(Some(w), Some(visit), LPARAM(&mut tree as *mut _ as isize));
            let item = SendMessageW(tree, TVM_GETNEXTITEM, Some(WPARAM(TVGN_CARET as usize)), None);
            if tree.is_invalid() || item.0 == 0 {
                return;
            }
            let mut text = [0u16; 260];
            let mut i = TVITEMEXW { mask: TVIF_TEXT, hItem: HTREEITEM(item.0), pszText: PWSTR(text.as_mut_ptr()), cchTextMax: 259, ..Default::default() };
            SendMessageW(tree, TVM_GETITEMW, None, Some(LPARAM(&mut i as *mut _ as isize)));
            let n = text.iter().position(|c| *c == 0).unwrap_or(0);
            if String::from_utf16_lossy(&text[..n]) != *self.title.borrow() {
                SendMessageW(tree, TVM_SELECTITEM, Some(WPARAM(TVGN_CARET as usize)), Some(LPARAM(0)));
            }
        }
    }

    /// Single-click opening, from Oxide's File browsing settings. Windows' own
    /// check boxes are always off, also where a folder's saved view had them on.
    pub fn apply_flags(&self) {
        if let Some(v) = self.folder_view() {
            let on = if cfg::is("browse.click", "single") { FWF_SINGLECLICKACTIVATE.0 } else { 0 };
            let mask = (FWF_SINGLECLICKACTIVATE.0 | FWF_CHECKSELECT.0 | FWF_AUTOCHECKSELECT.0) as u32;
            unsafe {
                if !v.GetCurrentFolderFlags().is_ok_and(|now| now & mask == on as u32) {
                    let _ = v.SetCurrentFolderFlags(mask, on as u32);
                }
            }
        }
    }

    /// Selects the item asked for before the folder was shown.
    pub fn select_asked(&self) {
        let Some(p) = self.select.borrow_mut().take() else { return };
        if let Some(v) = self.shell_view() {
            let flags = SVSI_SELECT.0 | SVSI_DESELECTOTHERS.0 | SVSI_ENSUREVISIBLE.0 | SVSI_FOCUSED.0;
            unsafe {
                let _ = v.SelectItem(ILFindLastID(p.ptr()), flags as u32);
            }
        }
    }

    /// Runs a command of the hosted view by its menu ID (docs/evidence.md).
    pub fn view_command(&self, id: usize) {
        let h = self.view.get();
        if !h.is_invalid() {
            unsafe {
                SendMessageW(h, WM_COMMAND, Some(WPARAM(id)), None);
            }
        }
    }
    pub fn verb(&self, v: &str) -> Result<()> {
        let view = self.folder_view().ok_or_else(|| Error::from(E_FAIL))?;
        let v = std::ffi::CString::new(v).unwrap_or_default();
        unsafe { view.InvokeVerbOnSelection(PCSTR(v.as_ptr() as _)) }
    }
}

/// Command IDs of the shell view, read from the menus in shell32.dll.mui.
pub mod cmd {
    pub const DELETE: usize = 28689;
    pub const CUT: usize = 28696;
    pub const COPY: usize = 28697;
    pub const PASTE: usize = 28698;
    pub const PASTE_SHORTCUT: usize = 28700;
    pub const SELECT_ALL: usize = 28707;
    pub const INVERT: usize = 28708;
    pub const COLUMNS: usize = 28723;
    pub const EXPAND_GROUPS: usize = 28755;
    pub const COLLAPSE_GROUPS: usize = 28756;
    pub const REFRESH: usize = 28931;
}

/// The object Explorer's browser talks back to.
#[implement(IServiceProvider, IExplorerPaneVisibility, ICommDlgBrowser3, IExplorerBrowserEvents, Agile = false)]
struct Host(Sta<HostState>);
struct HostState {
    app: &'static App,
    id: u32,
}
impl std::ops::Deref for Host {
    type Target = HostState;
    fn deref(&self) -> &HostState {
        &self.0
    }
}

impl IServiceProvider_Impl for Host_Impl {
    fn QueryService(&self, service: *const GUID, riid: *const GUID, out: *mut *mut core::ffi::c_void) -> Result<()> {
        unsafe {
            if out.is_null() {
                return Err(E_POINTER.into());
            }
            *out = std::ptr::null_mut();
            let s = *service;
            if s == IExplorerPaneVisibility::IID || s == ICommDlgBrowser::IID {
                let u: IUnknown = self.to_interface();
                return u.query(riid, out).ok();
            }
            Err(E_NOINTERFACE.into())
        }
    }
}

impl IExplorerPaneVisibility_Impl for Host_Impl {
    fn GetPaneState(&self, ep: *const GUID) -> Result<u32> {
        let ep = unsafe { *ep };
        let p = self.app.panes.get();
        let on = if ep == EP_NavPane {
            p.nav
        } else if ep == EP_DetailsPane {
            p.details
        } else if ep == EP_PreviewPane {
            p.preview
        } else {
            false // Oxide draws the command bar, search box and status bar.
        };
        Ok((if on { EPS_DEFAULT_ON.0 } else { EPS_DEFAULT_OFF.0 } | EPS_FORCE.0) as u32)
    }
}

impl ICommDlgBrowser_Impl for Host_Impl {
    /// Text files open in an editor tab; folders open in a window of their
    /// own when File browsing asks for that. Everything else: as Explorer does.
    fn OnDefaultCommand(&self, v: Ref<IShellView>) -> Result<()> {
        let Some(v) = v.as_ref() else { return Err(S_FALSE_ERR.into()) };
        let items: Vec<IShellItem> = unsafe {
            let Ok(fv) = v.cast::<IFolderView2>() else { return Err(S_FALSE_ERR.into()) };
            let Ok(a) = fv.GetSelection(false) else { return Err(S_FALSE_ERR.into()) };
            (0..a.GetCount().unwrap_or(0).min(64)).filter_map(|i| a.GetItemAt(i).ok()).collect()
        };
        if items.is_empty() {
            return Err(S_FALSE_ERR.into());
        }
        let paths: Vec<std::path::PathBuf> = items
            .iter()
            .filter(|i| !crate::context::is_folder(i))
            .filter_map(|i| unsafe { i.GetDisplayName(SIGDN_FILESYSPATH).ok() }.map(take).map(std::path::PathBuf::from))
            .collect();
        if paths.len() == items.len() && paths.iter().all(|p| crate::doc::is_supported(p)) {
            for p in paths {
                self.app.open_doc(crate::doc::Spec { path: Some(p), ..Default::default() }, true);
            }
            return Ok(());
        }
        if items.len() == 1 && cfg::is("browse.window", "new") && crate::context::is_folder(&items[0]) && let Some(p) = Pidl::of(&items[0]) {
            crate::session::spawn(&p.parsing());
            return Ok(());
        }
        Err(S_FALSE_ERR.into())
    }
    fn OnStateChange(&self, _: Ref<IShellView>, change: u32) -> Result<()> {
        if change == CDBOSC_SELCHANGE {
            self.app.selection_changed(self.id);
        }
        Ok(())
    }
    /// Hidden and protected files, by Oxide's File browsing settings only.
    fn IncludeObject(&self, v: Ref<IShellView>, child: *const ITEMIDLIST) -> Result<()> {
        let hides = hides();
        if !hides.protected || child.is_null() {
            return Ok(());
        }
        let Some(v) = v.as_ref() else { return Ok(()) };
        unsafe {
            let Ok(fv) = v.cast::<IFolderView>() else { return Ok(()) };
            let Ok(folder) = fv.GetFolder::<IShellFolder>() else { return Ok(()) };
            let mut fd = windows::Win32::Storage::FileSystem::WIN32_FIND_DATAW::default();
            let have = SHGetDataFromIDListW(&folder, child, SHGDFIL_FINDDATA, &mut fd as *mut _ as _, size_of_val(&fd) as i32).is_ok();
            let (hidden, system) = if have {
                (fd.dwFileAttributes & 2 != 0, fd.dwFileAttributes & 4 != 0)
            } else {
                let mut a = windows::Win32::System::SystemServices::SFGAO_HIDDEN.0;
                let list = [child];
                let _ = folder.GetAttributesOf(&list, &mut a);
                (a & windows::Win32::System::SystemServices::SFGAO_HIDDEN.0 != 0, false)
            };
            let drop = if hides.hidden { hidden } else { hidden && system };
            if drop { Err(S_FALSE_ERR.into()) } else { Ok(()) }
        }
    }
}
impl ICommDlgBrowser2_Impl for Host_Impl {
    fn Notify(&self, _: Ref<IShellView>, _: u32) -> Result<()> {
        Err(S_FALSE_ERR.into())
    }
    fn GetDefaultMenuText(&self, _: Ref<IShellView>, _: PWSTR, _: i32) -> Result<()> {
        Err(S_FALSE_ERR.into())
    }
    /// Asks for every file, so Oxide's own hidden-files setting decides.
    fn GetViewFlags(&self) -> Result<u32> {
        Ok(if cfg::is("view.hidden", "show") { CDB2GVF_SHOWALLFILES } else { 0 })
    }
}
impl ICommDlgBrowser3_Impl for Host_Impl {
    fn OnColumnClicked(&self, _: Ref<IShellView>, _: i32) -> Result<()> {
        Err(S_FALSE_ERR.into())
    }
    fn GetCurrentFilter(&self, _: PWSTR, _: i32) -> Result<()> {
        Err(S_FALSE_ERR.into())
    }
    fn OnPreViewCreated(&self, _: Ref<IShellView>) -> Result<()> {
        Ok(())
    }
}

impl IExplorerBrowserEvents_Impl for Host_Impl {
    fn OnNavigationPending(&self, _: *const ITEMIDLIST) -> Result<()> {
        Ok(())
    }
    fn OnViewCreated(&self, v: Ref<IShellView>) -> Result<()> {
        if let Some(v) = v.as_ref()
            && let Ok(h) = unsafe { v.GetWindow() }
        {
            self.app.view_created(self.id, h);
            crate::boxes::attach(v, h);
        }
        Ok(())
    }
    fn OnNavigationComplete(&self, p: *const ITEMIDLIST) -> Result<()> {
        if let Some(p) = unsafe { Pidl::copy(p) } {
            self.app.navigated(self.id, p);
        }
        Ok(())
    }
    fn OnNavigationFailed(&self, _: *const ITEMIDLIST) -> Result<()> {
        self.app.navigation_failed(self.id);
        Ok(())
    }
}

/// The files that Oxide leaves out.
#[derive(Clone, Copy, PartialEq)]
pub struct Hides {
    hidden: bool,
    /// Protected operating system files. Hidden too, so never shown while those are not.
    protected: bool,
}
/// By the File browsing settings.
pub fn hides() -> Hides {
    let hidden = !cfg::is("view.hidden", "show");
    Hides { hidden, protected: hidden || cfg::on("view.hideprotected") }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn go(h: &mut History<i32>, i: usize) {
        let p = *h.go(i).unwrap();
        h.arrive(p, |a, b| a == b);
    }
    #[test]
    fn history_moves_like_a_browser() {
        let mut h = History::default();
        for p in [1, 2, 3] {
            h.arrive(p, |a, b| a == b);
        }
        assert!(h.can_back() && !h.can_forward());
        go(&mut h, 0);
        assert_eq!((h.at, h.list.len()), (0, 3));
        assert!(h.can_forward() && !h.can_back());
        h.arrive(9, |a, b| a == b);
        assert_eq!(h.list, [1, 9]);
        h.arrive(9, |a, b| a == b); // refresh
        assert_eq!(h.list, [1, 9]);
    }
    #[test]
    fn failed_step_does_not_corrupt_history() {
        let mut h = History::default();
        for p in [1, 2] {
            h.arrive(p, |a, b| a == b);
        }
        h.go(0);
        h.cancel();
        h.arrive(3, |a, b| a == b);
        assert_eq!((h.list.clone(), h.at), (vec![1, 2, 3], 2));
    }
    #[test]
    fn history_is_bounded() {
        let mut h = History::default();
        (0..500).for_each(|p| h.arrive(p, |a, b| a == b));
        assert_eq!((h.list.len(), h.at, h.list[99]), (100, 99, 499));
    }
}
