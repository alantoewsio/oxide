//! One tab: Explorer's own file view and navigation pane, hosted through the
//! documented IExplorerBrowser API, plus Oxide's navigation history.
use crate::gfx::Image;
use crate::settings::{Page, Pg};
use crate::shell::*;
use crate::term::{Spec, Terminal};
use crate::theme::Theme;
use crate::window::App;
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

/// What a tab shows.
#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    Files,
    Terminal(Spec),
    Settings(Pg),
}

/// Where a new tab opens: a folder, a terminal, or the settings.
pub enum Place {
    Files(Pidl),
    Other(Kind),
}
impl Place {
    /// Reads a saved tab or a command-line argument.
    pub fn parse(s: &str) -> Option<Place> {
        if let Some(spec) = Spec::parse(s) {
            return Some(Place::Other(Kind::Terminal(spec)));
        }
        if let Some(rest) = s.strip_prefix("oxide:settings") {
            return Some(Place::Other(Kind::Settings(Pg::parse(rest.trim_start_matches('|')))));
        }
        Pidl::parse(&clean_address(s)).ok().map(Place::Files)
    }
}

/// The window of a tab that is not a file view.
pub enum Pane {
    Term(Rc<Terminal>),
    Settings(Rc<Page>),
}
impl Pane {
    pub fn hwnd(&self) -> HWND {
        match self {
            Pane::Term(t) => t.hwnd(),
            Pane::Settings(p) => p.hwnd(),
        }
    }
}

pub struct Tab {
    pub id: u32,
    pub kind: RefCell<Kind>,
    pub pane: RefCell<Option<Pane>>,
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
}

impl Tab {
    pub fn new(id: u32, place: Place) -> Tab {
        let (place, kind) = match place {
            Place::Files(p) => (p, Kind::Files),
            Place::Other(k) => {
                let p = Pidl::parse(THIS_PC).or_else(|_| Pidl::parse(HOME)).expect("This PC");
                (p, k)
            }
        };
        let (title, icon) = match &kind {
            Kind::Files => (place.title(), place.small_icon().map(Rc::new)),
            Kind::Terminal(s) => (s.title.clone().unwrap_or_else(|| "Terminal".into()), crate::window::terminal_icon()),
            Kind::Settings(_) => ("Settings".into(), None),
        };
        Tab {
            id,
            kind: RefCell::new(kind),
            pane: RefCell::new(None),
            title: RefCell::new(title),
            icon: RefCell::new(icon),
            browser: RefCell::new(None),
            cookie: Cell::new(0),
            place: RefCell::new(place),
            history: Default::default(),
            search: RefCell::new(None),
            results: RefCell::new(None),
            view: Cell::new(HWND::default()),
        }
    }

    pub fn browser(&self) -> Option<IExplorerBrowser> {
        self.browser.borrow().clone()
    }
    pub fn is_files(&self) -> bool {
        matches!(*self.kind.borrow(), Kind::Files)
    }
    pub fn terminal(&self) -> Option<Rc<Terminal>> {
        match &*self.pane.borrow() {
            Some(Pane::Term(t)) => Some(t.clone()),
            _ => None,
        }
    }
    pub fn page(&self) -> Option<Rc<Page>> {
        match &*self.pane.borrow() {
            Some(Pane::Settings(p)) => Some(p.clone()),
            _ => None,
        }
    }
    /// How the tab is saved with the session; None for one that isn't kept,
    /// such as a terminal running an installer.
    pub fn session(&self) -> Option<String> {
        match &*self.kind.borrow() {
            Kind::Files => Some(self.search.borrow().as_ref().map_or_else(|| self.place.borrow().parsing(), |s| s.0.parsing())),
            Kind::Terminal(s) => s.session(),
            Kind::Settings(pg) => Some(self.page().map_or_else(|| Page::session_of(pg), |p| p.session())),
        }
    }
    /// A tab that opens the same thing.
    pub fn place_again(&self) -> Place {
        match &*self.kind.borrow() {
            Kind::Files => Place::Files(self.place.borrow().clone()),
            k => Place::Other(k.clone()),
        }
    }

    /// Creates the browser on first use, so restored tabs cost nothing.
    pub fn ensure(&self, app: &'static App, rc: RECT) -> Result<()> {
        if self.browser.borrow().is_some() || self.pane.borrow().is_some() {
            return Ok(());
        }
        let kind = self.kind.borrow().clone();
        match kind {
            Kind::Files => {}
            Kind::Terminal(spec) => {
                let t = Terminal::open(app, self.id, spec, app.hwnd(), rc)?;
                *self.title.borrow_mut() = t.title();
                *self.pane.borrow_mut() = Some(Pane::Term(t));
                return Ok(());
            }
            Kind::Settings(pg) => {
                let p = Page::open(app, pg, app.hwnd(), rc)?;
                *self.pane.borrow_mut() = Some(Pane::Settings(p));
                return Ok(());
            }
        }
        unsafe {
            let b: IExplorerBrowser = CoCreateInstance(&ExplorerBrowser, None, CLSCTX_INPROC_SERVER)?;
            let host: IServiceProvider = Host(Sta::new(HostState { app, id: self.id })).into();
            IUnknown_SetSite(&b, &host)?;
            b.SetOptions(EBO_SHOWFRAMES | EBO_NOTRAVELLOG | EBO_NOBORDER)?;
            b.SetPropertyBag(w!("Oxide"))?;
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

    /// Drops the browser; `ensure` builds a new one at the same place.
    pub fn destroy(&self) {
        match self.pane.borrow_mut().take() {
            Some(Pane::Term(t)) => t.destroy(),
            Some(Pane::Settings(p)) => p.destroy(),
            None => {}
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
        if let Some(p) = &*self.pane.borrow() {
            unsafe {
                let _ = MoveWindow(p.hwnd(), rc.left, rc.top, rc.right - rc.left, rc.bottom - rc.top, true);
            }
        }
        if let Some(b) = self.browser() {
            unsafe {
                let _ = b.SetRect(None, rc);
            }
        }
    }

    pub fn window(&self) -> Option<HWND> {
        if let Some(p) = &*self.pane.borrow() {
            return Some(p.hwnd());
        }
        unsafe { self.browser()?.cast::<IOleWindow>().ok()?.GetWindow().ok() }
    }
    pub fn show(&self, on: bool) {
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
        if let Some(p) = &*self.pane.borrow() {
            unsafe {
                let _ = windows::Win32::UI::Input::KeyboardAndMouse::SetFocus(Some(p.hwnd()));
            }
            return;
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
    fn OnDefaultCommand(&self, _: Ref<IShellView>) -> Result<()> {
        Err(S_FALSE_ERR.into())
    }
    fn OnStateChange(&self, _: Ref<IShellView>, change: u32) -> Result<()> {
        if change == CDBOSC_SELCHANGE {
            self.app.selection_changed(self.id);
        }
        Ok(())
    }
    fn IncludeObject(&self, _: Ref<IShellView>, _: *const ITEMIDLIST) -> Result<()> {
        Ok(())
    }
}
impl ICommDlgBrowser2_Impl for Host_Impl {
    fn Notify(&self, _: Ref<IShellView>, _: u32) -> Result<()> {
        Err(S_FALSE_ERR.into())
    }
    fn GetDefaultMenuText(&self, _: Ref<IShellView>, _: PWSTR, _: i32) -> Result<()> {
        Err(S_FALSE_ERR.into())
    }
    fn GetViewFlags(&self) -> Result<u32> {
        Ok(0)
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

pub fn view_theme(theme: &Theme, view: HWND) {
    if theme.dark {
        theme.apply_control(view);
    }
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
