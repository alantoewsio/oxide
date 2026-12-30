//! A text document tab: a menu bar, the editor (a RichEdit control, as in
//! Windows Notepad), a find bar and a status bar, all in one child window
//! that fills the tab's area under the tab strip.
//!
//! Unsaved work is kept in the data folder ("ghost" files) every second, so
//! a closed window or a crash loses nothing when the editor is set to
//! continue the previous session.
use crate::gfx::*;
use crate::menu::{self, Item, Menu};
use crate::settings::{self as cfg};
use crate::shell::data_dir;
use crate::text::{self, Encoding, Eol, Style};
use crate::window::App;
use crate::{assoc, session, spell};
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::LibraryLoader::*;
use windows::Win32::UI::Controls::Dialogs::*;
use windows::Win32::UI::Controls::RichEdit::*;
use windows::Win32::UI::Controls::*;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

const MENU_H: f32 = 40.0;
const BAR_H: f32 = 44.0;
const STATUS_H: f32 = 30.0;
const T_STATUS: usize = 1;
const T_GHOST: usize = 2;
const T_STYLE: usize = 3;
const WM_OUTSIDE: u32 = WM_APP + 1;
const EDIT_ID: usize = 10;
const FIND_ID: usize = 11;
const REPLACE_ID: usize = 12;

/// Extensions the editor registers for and opens in a tab by default.
pub const TEXT_TYPES: &[&str] = &["txt", "log", "ini", "inf", "ps1", "psd1", "psm1", "scp", "wtx"];
pub const MARKDOWN_TYPES: &[&str] = &["md", "markdown"];

pub fn ext_of(p: &Path) -> String {
    p.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default()
}
pub fn is_supported(p: &Path) -> bool {
    let e = ext_of(p);
    TEXT_TYPES.contains(&e.as_str()) || MARKDOWN_TYPES.contains(&e.as_str())
}
pub fn is_markdown(p: &Path) -> bool {
    MARKDOWN_TYPES.contains(&ext_of(p).as_str())
}
/// A quick look at the start of a file: text has no NUL bytes, unless it is
/// UTF-16 with a byte order mark.
pub fn looks_like_text(p: &Path) -> bool {
    use std::io::Read;
    let mut b = vec![0u8; 8192];
    let Ok(n) = std::fs::File::open(p).and_then(|mut f| f.read(&mut b)) else { return true };
    let b = &b[..n];
    b.starts_with(&[0xFF, 0xFE]) || b.starts_with(&[0xFE, 0xFF]) || !b.contains(&0)
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Bar {
    None,
    Find,
    Replace,
    GoTo,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Hot {
    Menu(u8),
    Headings,
    Lists,
    Bold,
    Italic,
    Strike,
    Link,
    Table,
    Clear,
    Gear,
    Expand,
    Prev,
    Next,
    Options,
    CloseBar,
    Replace,
    ReplaceAll,
    GoTo,
}

struct Spot {
    r: R,
    id: Hot,
    tip: &'static str,
}

/// What a new document tab starts from.
#[derive(Default, Clone)]
pub struct Spec {
    pub path: Option<PathBuf>,
    pub markdown: bool,
    /// Adopts saved unsaved work instead of reading the file.
    pub ghost: Option<String>,
}

pub struct Doc {
    app: &'static App,
    pub tab: u32,
    hwnd: Cell<HWND>,
    edit: Cell<HWND>,
    find_box: Cell<HWND>,
    replace_box: Cell<HWND>,
    tom: RefCell<Option<ITextDocument>>,
    pub path: RefCell<Option<PathBuf>>,
    pub enc: Cell<Encoding>,
    pub eol: Cell<Eol>,
    pub markdown: Cell<bool>,
    /// View > Markdown: styled (true) or plain syntax.
    pub formatted: Cell<bool>,
    pub ghost: RefCell<String>,
    dirty: Cell<bool>,
    /// The file as it was when read or saved: when changed, and its size.
    disk: Cell<Option<(u64, u64)>>,
    /// The file changed while its unsaved work was waiting; said once.
    outside: Cell<bool>,
    /// Closed for good, or handed to another window: nothing more is saved.
    gone: Cell<bool>,
    busy: Cell<bool>,
    bar: Cell<Bar>,
    match_case: Cell<bool>,
    wrap_around: Cell<bool>,
    spots: RefCell<Vec<Spot>>,
    hot: Cell<Option<Hot>>,
    caret_line: Cell<usize>,
    spans: RefCell<Vec<text::Span>>,
    zoom: Cell<u32>,
    /// Text to put in the editor once it exists.
    pending: RefCell<Option<String>>,
    caret: Cell<(i32, i32)>,
}

thread_local! {
    static DOCS: RefCell<Vec<Weak<Doc>>> = const { RefCell::new(vec![]) };
    static CLASS: Cell<bool> = const { Cell::new(false) };
    static MARGINS: Cell<RECT> = const { Cell::new(RECT { left: 750, top: 1000, right: 750, bottom: 1000 }) };
}
fn doc_of(h: HWND) -> Option<Rc<Doc>> {
    DOCS.with(|d| d.borrow().iter().filter_map(Weak::upgrade).find(|x| x.hwnd.get() == h || x.edit.get() == h || x.find_box.get() == h || x.replace_box.get() == h))
}
pub fn all() -> Vec<Rc<Doc>> {
    DOCS.with(|d| d.borrow().iter().filter_map(Weak::upgrade).collect())
}

fn ghost_dir() -> PathBuf {
    let d = data_dir().join("docs");
    let _ = std::fs::create_dir_all(&d);
    d
}
fn new_ghost_id() -> String {
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    format!("{:x}-{:x}", t, std::process::id())
}

impl Doc {
    /// Reads the document. Fails when the file can't be read.
    pub fn new(app: &'static App, tab: u32, spec: Spec) -> std::result::Result<Rc<Doc>, String> {
        let d = Rc::new(Doc {
            app,
            tab,
            hwnd: Cell::default(),
            edit: Cell::default(),
            find_box: Cell::default(),
            replace_box: Cell::default(),
            tom: RefCell::new(None),
            path: RefCell::new(spec.path.clone()),
            enc: Cell::new(Encoding::Utf8),
            eol: Cell::new(Eol::Crlf),
            markdown: Cell::new(spec.markdown || spec.path.as_deref().is_some_and(is_markdown)),
            formatted: Cell::new(cfg::on(cfg::FORMATTING)),
            ghost: RefCell::new(spec.ghost.clone().unwrap_or_else(new_ghost_id)),
            dirty: Cell::new(false),
            disk: Cell::new(None),
            outside: Cell::new(false),
            gone: Cell::new(false),
            busy: Cell::new(false),
            bar: Cell::new(Bar::None),
            match_case: Cell::new(false),
            wrap_around: Cell::new(true),
            spots: Default::default(),
            hot: Cell::new(None),
            caret_line: Cell::new(usize::MAX),
            spans: Default::default(),
            zoom: Cell::new(100),
            pending: RefCell::new(None),
            caret: Cell::new((0, 0)),
        });
        if let Some(g) = &spec.ghost {
            d.load_ghost(g)?;
        } else if let Some(p) = &spec.path {
            d.disk.set(stamp(p));
            let bytes = std::fs::read(p).map_err(|e| format!("Oxide couldn't open {}.\n\n{e}", p.display()))?;
            let (s, enc) = text::decode(&bytes);
            d.enc.set(enc);
            d.eol.set(text::detect_eol(&s));
            *d.pending.borrow_mut() = Some(text::to_editor(&s));
            remember_recent(p);
        } else {
            *d.pending.borrow_mut() = Some(String::new());
        }
        DOCS.with(|x| x.borrow_mut().push(Rc::downgrade(&d)));
        Ok(d)
    }

    pub fn title(&self) -> String {
        match &*self.path.borrow() {
            Some(p) => p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
            None if self.markdown.get() => "Untitled.md".into(),
            None => "Untitled".into(),
        }
    }
    pub fn dirty(&self) -> bool {
        self.dirty.get()
    }
    pub fn hwnd(&self) -> HWND {
        self.hwnd.get()
    }
    fn scale(&self) -> f32 {
        unsafe { GetDpiForWindow(self.app.hwnd()).max(96) as f32 / 96.0 }
    }
    fn size(&self) -> (f32, f32) {
        let mut r = RECT::default();
        unsafe {
            let _ = GetClientRect(self.hwnd(), &mut r);
        }
        let s = self.scale();
        (r.right as f32 / s, r.bottom as f32 / s)
    }

    // ----- window -----

    /// Builds the window on first show.
    pub fn ensure(self: &Rc<Self>, rc: RECT) -> Result<()> {
        if !self.hwnd().is_invalid() {
            return Ok(());
        }
        unsafe {
            let inst = GetModuleHandleW(None)?;
            if !CLASS.get() {
                let _ = LoadLibraryW(w!("Msftedit.dll"));
                let wc = WNDCLASSEXW {
                    cbSize: size_of::<WNDCLASSEXW>() as u32,
                    style: CS_DBLCLKS,
                    lpfnWndProc: Some(doc_proc),
                    hInstance: inst.into(),
                    hCursor: LoadCursorW(None, IDC_ARROW)?,
                    lpszClassName: w!("OxideDoc"),
                    ..Default::default()
                };
                RegisterClassExW(&wc);
                CLASS.set(true);
            }
            let h = CreateWindowExW(
                Default::default(),
                w!("OxideDoc"),
                None,
                WS_CHILD | WS_CLIPCHILDREN,
                rc.left,
                rc.top,
                rc.right - rc.left,
                rc.bottom - rc.top,
                Some(self.app.hwnd()),
                None,
                Some(inst.into()),
                None,
            )?;
            self.hwnd.set(h);
            let style = WS_CHILD | WS_VISIBLE | WS_VSCROLL | WS_HSCROLL | WINDOW_STYLE((ES_MULTILINE | ES_AUTOVSCROLL | ES_AUTOHSCROLL | ES_NOHIDESEL | ES_WANTRETURN) as u32);
            let e = CreateWindowExW(Default::default(), MSFTEDIT_CLASS, None, style, 0, 0, 10, 10, Some(h), Some(HMENU(EDIT_ID as _)), Some(inst.into()), None)?;
            self.edit.set(e);
            let mode = if self.markdown.get() { TM_RICHTEXT } else { TM_PLAINTEXT };
            SendMessageW(e, EM_SETTEXTMODE, Some(WPARAM((mode.0 | TM_MULTILEVELUNDO.0 | TM_MULTICODEPAGE.0) as usize)), None);
            SendMessageW(e, EM_EXLIMITTEXT, None, Some(LPARAM(0x7FFF_FFFE)));
            SendMessageW(e, EM_SETEVENTMASK, None, Some(LPARAM((ENM_CHANGE | ENM_SELCHANGE | ENM_SCROLL) as isize)));
            SendMessageW(e, EM_SETEDITSTYLEEX, Some(WPARAM(0)), Some(LPARAM((SES_EX_NOMATH | SES_EX_NOTABLE) as isize)));
            let _ = SetWindowSubclass(e, Some(edit_proc), 1, 0);
            let field = |id: usize| CreateWindowExW(Default::default(), w!("EDIT"), None, WS_CHILD | WINDOW_STYLE(ES_AUTOHSCROLL as u32), 0, 0, 10, 10, Some(h), Some(HMENU(id as _)), Some(inst.into()), None);
            self.find_box.set(field(FIND_ID)?);
            self.replace_box.set(field(REPLACE_ID)?);
            let _ = SendMessageW(self.find_box.get(), EM_SETCUEBANNER, Some(WPARAM(0)), Some(LPARAM(w!("Find").as_ptr() as isize)));
            let _ = SendMessageW(self.replace_box.get(), EM_SETCUEBANNER, Some(WPARAM(0)), Some(LPARAM(w!("Replace").as_ptr() as isize)));
            let mut ole: Option<IUnknown> = None;
            SendMessageW(e, EM_GETOLEINTERFACE, None, Some(LPARAM(&mut ole as *mut _ as isize)));
            *self.tom.borrow_mut() = ole.and_then(|o| o.cast().ok());
        }
        let text = self.pending.borrow_mut().take().unwrap_or_default();
        self.set_text(&text);
        let (a, b) = self.caret.get();
        self.select(a, b);
        unsafe {
            SendMessageW(self.edit.get(), EM_SCROLLCARET, None, None);
        }
        self.apply_settings();
        self.layout();
        if self.outside.get() {
            unsafe {
                let _ = PostMessageW(Some(self.hwnd()), WM_OUTSIDE, WPARAM(0), LPARAM(0));
            }
        }
        Ok(())
    }
    pub fn destroy(&self) {
        let h = self.hwnd.replace(HWND::default());
        *self.tom.borrow_mut() = None;
        if !h.is_invalid() {
            // Keep the words for the next `ensure`.
            *self.pending.borrow_mut() = Some(self.text());
            self.caret.set(self.selection());
            unsafe {
                let _ = DestroyWindow(h);
            }
        }
        self.edit.set(HWND::default());
    }
    pub fn set_rect(&self, rc: RECT) {
        if !self.hwnd().is_invalid() {
            unsafe {
                let _ = MoveWindow(self.hwnd(), rc.left, rc.top, rc.right - rc.left, rc.bottom - rc.top, true);
            }
        }
    }
    pub fn show(&self, on: bool) {
        unsafe {
            let _ = ShowWindow(self.hwnd(), if on { SW_SHOW } else { SW_HIDE });
        }
    }
    pub fn focus(&self) {
        unsafe {
            let f = GetFocus();
            if f != self.find_box.get() && f != self.replace_box.get() {
                let _ = SetFocus(Some(self.edit.get()));
            }
        }
    }
    pub fn owns(&self, h: HWND) -> bool {
        !self.hwnd().is_invalid() && (h == self.hwnd() || unsafe { IsChild(self.hwnd(), h) }.as_bool())
    }

    fn top_h(&self) -> f32 {
        MENU_H + if self.bar.get() == Bar::None { 0.0 } else { BAR_H }
    }
    fn status_on(&self) -> bool {
        cfg::on(cfg::STATUS_BAR)
    }
    fn layout(&self) {
        let (w, h) = self.size();
        let s = self.scale();
        let top = self.top_h();
        let bottom = if self.status_on() { STATUS_H } else { 0.0 };
        let place = |hw: HWND, r: R, show: bool| {
            let p = r.px(s);
            unsafe {
                let _ = MoveWindow(hw, p.left, p.top, p.right - p.left, p.bottom - p.top, true);
                let _ = ShowWindow(hw, if show { SW_SHOW } else { SW_HIDE });
            }
        };
        place(self.edit.get(), R::new(0.0, top, w, (h - top - bottom).max(1.0)), true);
        let bar = self.bar.get();
        let fw = (w - 380.0).clamp(120.0, 360.0);
        place(self.find_box.get(), R::new(52.0, MENU_H + 13.0, fw - 16.0, 18.0), bar != Bar::None);
        place(self.replace_box.get(), R::new(52.0 + fw + 120.0, MENU_H + 13.0, (fw - 16.0).min(w - fw - 300.0).max(60.0), 18.0), bar == Bar::Replace);
        unsafe {
            let m = (8.0 * s) as usize;
            SendMessageW(self.edit.get(), EM_SETMARGINS, Some(WPARAM((EC_LEFTMARGIN | EC_RIGHTMARGIN) as usize)), Some(LPARAM((m | m << 16) as isize)));
        }
        self.rebuild();
        self.repaint();
    }
    fn repaint(&self) {
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd()), None, false);
        }
    }

    // ----- settings -----

    /// Font, colours, wrapping, spelling: from Oxide's settings.
    pub fn apply_settings(&self) {
        let e = self.edit.get();
        if e.is_invalid() {
            return;
        }
        let t = self.app.theme.get();
        unsafe {
            SendMessageW(e, EM_SETBKGNDCOLOR, Some(WPARAM(0)), Some(LPARAM(t.cmd.colorref().0 as isize)));
            t.apply_control(e);
            for f in [self.find_box.get(), self.replace_box.get()] {
                t.apply_control(f);
                SendMessageW(f, WM_SETFONT, Some(WPARAM(self.app.ui_font().0 as usize)), Some(LPARAM(1)));
            }
            SendMessageW(e, EM_SETTARGETDEVICE, Some(WPARAM(0)), Some(LPARAM(if cfg::on(cfg::WRAP) { 0 } else { 1 })));
            // Text services first: RichEdit's spell checking runs through them.
            SendMessageW(e, EM_SETEDITSTYLE, Some(WPARAM(if self.spell_on() { SES_USECTF as usize } else { 0 })), Some(LPARAM(SES_USECTF as isize)));
            let lang = SendMessageW(e, EM_GETLANGOPTIONS, None, None).0 as u32;
            let lang = if self.spell_on() { lang | IMF_SPELLCHECKING } else { lang & !IMF_SPELLCHECKING };
            SendMessageW(e, EM_SETLANGOPTIONS, None, Some(LPARAM(lang as isize)));
        }
        let mut f = self.base_format();
        unsafe {
            SendMessageW(e, EM_SETCHARFORMAT, Some(WPARAM(SCF_DEFAULT as usize)), Some(LPARAM(&mut f as *mut _ as isize)));
        }
        self.restyle(true);
        self.layout();
    }
    pub fn spell_on(&self) -> bool {
        if !cfg::on(cfg::SPELL) {
            return false;
        }
        let ext = match &*self.path.borrow() {
            Some(p) => ext_of(p),
            None if self.markdown.get() => "md".into(),
            None => "txt".into(),
        };
        cfg::SPELL_TYPES.iter().any(|(k, _, exts)| exts.contains(&ext.as_str()) && cfg::on(k))
    }
    fn styled(&self) -> bool {
        self.markdown.get() && self.formatted.get() && cfg::on(cfg::FORMATTING)
    }

    fn base_format(&self) -> CHARFORMAT2W {
        let t = self.app.theme.get();
        let (weight, italic) = font_style(&cfg::get(cfg::STYLE));
        let size: f32 = cfg::get(cfg::SIZE).parse().unwrap_or(11.0);
        let mut f = CHARFORMAT2W::default();
        f.Base.cbSize = size_of::<CHARFORMAT2W>() as u32;
        f.Base.dwMask = CFM_FACE | CFM_SIZE | CFM_COLOR | CFM_BOLD | CFM_ITALIC | CFM_WEIGHT | CFM_STRIKEOUT | CFM_UNDERLINE | CFM_HIDDEN | CFM_BACKCOLOR;
        f.Base.dwEffects = if italic { CFE_ITALIC } else { CFE_EFFECTS(0) } | CFE_AUTOBACKCOLOR;
        f.Base.yHeight = (size * 20.0) as i32;
        f.Base.crTextColor = t.text.colorref();
        f.wWeight = weight;
        let face: Vec<u16> = cfg::get(cfg::FONT).encode_utf16().take(31).collect();
        f.Base.szFaceName[..face.len()].copy_from_slice(&face);
        f
    }

    // ----- text -----

    pub fn text(&self) -> String {
        let e = self.edit.get();
        if e.is_invalid() {
            return self.pending.borrow().clone().unwrap_or_default();
        }
        unsafe {
            let gl = GETTEXTLENGTHEX { flags: GTL_PRECISE | GTL_NUMCHARS, codepage: 1200 };
            let n = SendMessageW(e, EM_GETTEXTLENGTHEX, Some(WPARAM(&gl as *const _ as usize)), None).0.max(0) as usize;
            let mut b = vec![0u16; n + 1];
            let gt = GETTEXTEX { cb: ((n + 1) * 2) as u32, flags: GT_DEFAULT, codepage: 1200, ..Default::default() };
            let got = SendMessageW(e, EM_GETTEXTEX, Some(WPARAM(&gt as *const _ as usize)), Some(LPARAM(b.as_mut_ptr() as isize))).0.max(0) as usize;
            String::from_utf16_lossy(&b[..got.min(n)])
        }
    }
    fn set_text(&self, s: &str) {
        let u: Vec<u16> = s.encode_utf16().chain([0]).collect();
        self.busy.set(true);
        unsafe {
            let st = SETTEXTEX { flags: ST_DEFAULT, codepage: 1200 };
            SendMessageW(self.edit.get(), EM_SETTEXTEX, Some(WPARAM(&st as *const _ as usize)), Some(LPARAM(u.as_ptr() as isize)));
            SendMessageW(self.edit.get(), EM_EMPTYUNDOBUFFER, None, None);
        }
        self.busy.set(false);
    }
    fn selection(&self) -> (i32, i32) {
        let mut r = CHARRANGE::default();
        unsafe {
            SendMessageW(self.edit.get(), EM_EXGETSEL, None, Some(LPARAM(&mut r as *mut _ as isize)));
        }
        (r.cpMin, r.cpMax)
    }
    fn select(&self, a: i32, b: i32) {
        let r = CHARRANGE { cpMin: a, cpMax: b };
        unsafe {
            SendMessageW(self.edit.get(), EM_EXSETSEL, None, Some(LPARAM(&r as *const _ as isize)));
        }
    }
    fn selected_text(&self) -> String {
        let (a, b) = self.selection();
        let u: Vec<u16> = self.text().encode_utf16().collect();
        let (a, b) = (a.max(0) as usize, (b.max(0) as usize).min(u.len()));
        if a >= b { String::new() } else { String::from_utf16_lossy(&u[a..b]) }
    }
    /// Replaces the selection as one undoable step.
    fn replace_selection(&self, s: &str) {
        let u: Vec<u16> = s.encode_utf16().chain([0]).collect();
        unsafe {
            SendMessageW(self.edit.get(), EM_REPLACESEL, Some(WPARAM(1)), Some(LPARAM(u.as_ptr() as isize)));
        }
    }
    fn send(&self, m: u32) {
        unsafe {
            SendMessageW(self.edit.get(), m, None, None);
        }
    }

    fn changed(&self) {
        if self.busy.get() {
            return;
        }
        if !self.dirty.replace(true) {
            self.app.doc_changed(self.tab);
        }
        unsafe {
            SetTimer(Some(self.hwnd()), T_GHOST, 1000, None);
            if self.styled() {
                SetTimer(Some(self.hwnd()), T_STYLE, 120, None);
            }
        }
        self.status_soon();
    }
    fn status_soon(&self) {
        unsafe {
            SetTimer(Some(self.hwnd()), T_STATUS, 40, None);
        }
    }
    fn selection_changed(&self) {
        self.status_soon();
        if self.styled() {
            let (a, _) = self.selection();
            let line = unsafe { SendMessageW(self.edit.get(), EM_EXLINEFROMCHAR, None, Some(LPARAM(a as isize))).0 as usize };
            if line != self.caret_line.get() {
                self.restyle(false);
            }
        }
    }

    // ----- Markdown styling -----

    /// Paints Markdown styling over the text without touching undo or the
    /// saved state. `full` re-reads the text; otherwise only marker
    /// visibility around the caret line changes.
    fn restyle(&self, full: bool) {
        let e = self.edit.get();
        if e.is_invalid() || !self.markdown.get() {
            return;
        }
        let styled = self.styled();
        let tom = self.tom.borrow().clone();
        self.busy.set(true);
        unsafe {
            if let Some(t) = &tom {
                let _ = t.Undo(tomSuspend.0);
                let _ = t.Freeze();
            }
            let sel = self.selection();
            let mut pos = POINT::default();
            SendMessageW(e, EM_GETSCROLLPOS, None, Some(LPARAM(&mut pos as *mut _ as isize)));
            let caret = SendMessageW(e, EM_EXLINEFROMCHAR, None, Some(LPARAM(sel.0 as isize))).0 as usize;
            let old_line = self.caret_line.replace(caret);
            let base = self.base_format();
            let fmt = |a: usize, b: usize, f: &CHARFORMAT2W| {
                self.select(a as i32, b as i32);
                SendMessageW(e, EM_SETCHARFORMAT, Some(WPARAM(SCF_SELECTION as usize)), Some(LPARAM(f as *const _ as isize)));
            };
            if full {
                let text = self.text();
                fmt(0, text.encode_utf16().count() + 1, &base);
                *self.spans.borrow_mut() = if styled && text.len() < 2_000_000 { text::markdown(&text) } else { vec![] };
                for s in self.spans.borrow().iter() {
                    fmt(s.start, s.end, &self.span_format(&base, s.style, s.line == caret));
                }
            } else {
                for s in self.spans.borrow().iter().filter(|s| s.style == Style::Marker && (s.line == caret || s.line == old_line)) {
                    fmt(s.start, s.end, &self.span_format(&base, s.style, s.line == caret));
                }
            }
            self.select(sel.0, sel.1);
            SendMessageW(e, EM_SETSCROLLPOS, None, Some(LPARAM(&pos as *const _ as isize)));
            if let Some(t) = &tom {
                let _ = t.Unfreeze();
                let _ = t.Undo(tomResume.0);
            }
        }
        self.busy.set(false);
    }
    fn span_format(&self, base: &CHARFORMAT2W, s: Style, caret_line: bool) -> CHARFORMAT2W {
        let t = self.app.theme.get();
        let mut f = *base;
        let size = base.Base.yHeight;
        let face = |f: &mut CHARFORMAT2W, name: &str| {
            let u: Vec<u16> = name.encode_utf16().chain([0]).collect();
            f.Base.szFaceName = [0; 32];
            f.Base.szFaceName[..u.len()].copy_from_slice(&u);
        };
        match s {
            Style::Heading(n) => {
                f.wWeight = 700;
                f.Base.dwEffects |= CFE_BOLD;
                f.Base.yHeight = size * [0, 20, 16, 13, 11, 10, 10][n as usize] / 10;
            }
            Style::Bold => {
                f.wWeight = 700;
                f.Base.dwEffects |= CFE_BOLD;
            }
            Style::Italic => f.Base.dwEffects |= CFE_ITALIC,
            Style::Strike => f.Base.dwEffects |= CFE_STRIKEOUT,
            Style::Code | Style::CodeBlock => {
                face(&mut f, "Consolas");
                f.Base.dwEffects &= !CFE_AUTOBACKCOLOR;
                f.crBackColor = t.code().colorref();
            }
            Style::Link => {
                f.Base.crTextColor = t.accent.colorref();
                f.Base.dwEffects |= CFE_UNDERLINE;
            }
            Style::Quote => {
                f.Base.crTextColor = t.dim.colorref();
                f.Base.dwEffects |= CFE_ITALIC;
            }
            Style::ListMarker => f.Base.crTextColor = t.accent.colorref(),
            Style::Marker => {
                f.Base.crTextColor = t.disabled.colorref();
                if !caret_line {
                    f.Base.dwEffects |= CFE_HIDDEN;
                }
            }
        }
        f
    }

    // ----- Markdown editing (the formatting toolbar) -----

    /// Puts `mark` around the selection, or takes it away if already there.
    fn wrap(&self, mark: &str) {
        let sel = self.selected_text();
        let n = mark.encode_utf16().count() as i32;
        let (a, _) = self.selection();
        if sel.len() > 2 * mark.len() && sel.starts_with(mark) && sel.ends_with(mark) {
            let inner = &sel[mark.len()..sel.len() - mark.len()];
            self.replace_selection(inner);
            self.select(a, a + inner.encode_utf16().count() as i32);
        } else {
            self.replace_selection(&format!("{mark}{sel}{mark}"));
            let len = sel.encode_utf16().count() as i32;
            self.select(a + n, a + n + len);
        }
    }
    /// Applies a line prefix ("# ", "- ", "1. ") to every selected line.
    fn line_prefix(&self, prefix: impl Fn(usize) -> String) {
        let text = self.text();
        let u: Vec<u16> = text.encode_utf16().collect();
        let (a, b) = self.selection();
        let start = u[..(a.max(0) as usize).min(u.len())].iter().rposition(|c| *c == 13).map_or(0, |i| i + 1);
        let end = u[(b.max(0) as usize).min(u.len())..].iter().position(|c| *c == 13).map_or(u.len(), |i| i + b as usize);
        let lines = String::from_utf16_lossy(&u[start..end]);
        let out: Vec<String> = lines
            .split('\r')
            .enumerate()
            .map(|(i, l)| {
                let bare = strip_block(l);
                format!("{}{bare}", prefix(i))
            })
            .collect();
        self.select(start as i32, end as i32);
        let joined = out.join("\r");
        self.replace_selection(&joined);
        self.select(start as i32, start as i32 + joined.encode_utf16().count() as i32);
    }
    fn link(&self) {
        let sel = self.selected_text();
        let (a, _) = self.selection();
        let label = if sel.is_empty() { "link".to_string() } else { sel };
        let n = label.encode_utf16().count() as i32;
        self.replace_selection(&format!("[{label}](https://)"));
        self.select(a + n + 3, a + n + 11);
    }
    fn table(&self, cols: usize, rows: usize) {
        let row = |c: &str| format!("|{}", format!(" {c} |").repeat(cols));
        let mut t = vec![row("   "), format!("|{}", " --- |".repeat(cols))];
        t.extend((0..rows).map(|_| row("   ")));
        self.replace_selection(&format!("\r{}\r", t.join("\r")));
    }
    fn clear_formatting(&self) {
        let sel = self.selected_text();
        if sel.is_empty() {
            return;
        }
        let (a, _) = self.selection();
        let plain: Vec<String> = sel.split('\r').map(text::plain_line).collect();
        let s = plain.join("\r");
        self.replace_selection(&s);
        self.select(a, a + s.encode_utf16().count() as i32);
    }

    // ----- files -----

    /// Saves to the current file, or asks for one. Returns false if cancelled or failed.
    pub fn save(&self) -> bool {
        let path = self.path.borrow().clone();
        match path {
            Some(p) => self.write_to(&p, self.enc.get()),
            None => self.save_as(),
        }
    }
    pub fn save_as(&self) -> bool {
        let Some((p, enc)) = self.ask_save_path() else { return false };
        if !self.write_to(&p, enc) {
            return false;
        }
        let md = is_markdown(&p);
        *self.path.borrow_mut() = Some(p.clone());
        remember_recent(&p);
        if md != self.markdown.get() && !self.markdown.get() {
            // A text tab saved as Markdown keeps plain styling until reopened.
        }
        self.app.doc_changed(self.tab);
        self.apply_settings();
        true
    }
    fn write_to(&self, p: &Path, enc: Encoding) -> bool {
        let own = self.path.borrow().as_ref().is_some_and(|q| q == p);
        if own && changed_since(p, self.disk.get()) && !ask_overwrite(self.app.hwnd(), p) {
            return false;
        }
        if !write_file(self.app.hwnd(), p, &self.text(), enc, self.eol.get()) {
            return false;
        }
        self.disk.set(stamp(p));
        self.enc.set(enc);
        self.dirty.set(false);
        self.save_ghost();
        self.app.doc_changed(self.tab);
        self.status_soon();
        true
    }
    fn ask_save_path(&self) -> Option<(PathBuf, Encoding)> {
        let dir = self.path.borrow().as_ref().and_then(|p| p.parent().map(Path::to_path_buf));
        ask_path(self.app.hwnd(), self.markdown.get(), &self.title(), dir.as_deref(), self.enc.get())
    }

    /// Asks about unsaved changes. False means the user cancelled.
    pub fn confirm_close(&self) -> bool {
        if !self.dirty.get() {
            return true;
        }
        self.app.activate_tab(self.tab);
        match ask_save(self.app.hwnd(), &self.title()) {
            Answer::Save => self.save(),
            Answer::DontSave => true,
            Answer::Cancel => false,
        }
    }

    // ----- unsaved work -----

    /// Writes the document beside the settings, so that no close, crash or
    /// restart loses it. False if that failed.
    pub fn save_ghost(&self) -> bool {
        if self.gone.get() {
            return true;
        }
        // An empty, untitled, untouched tab is not worth bringing back.
        if !self.kept() {
            self.drop_ghost();
            return true;
        }
        let g = self.ghost.borrow().clone();
        let dir = ghost_dir();
        let path = self.path.borrow().as_ref().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
        let (a, b) = if self.edit.get().is_invalid() { self.caret.get() } else { self.selection() };
        let disk = self.disk.get().map(|d| format!("{},{}", d.0, d.1)).unwrap_or_default();
        let meta = format!(
            "owner={}\npath={path}\nenc={}\neol={}\nmd={}\nformatted={}\ndirty={}\ncaret={a},{b}\ndisk={disk}\n",
            session::owner(),
            self.enc.get().key(),
            self.eol.get().key(),
            self.markdown.get() as u8,
            self.formatted.get() as u8,
            self.dirty.get() as u8,
        );
        let keep_text = self.dirty.get() || self.path.borrow().is_none();
        let text = dir.join(format!("{g}.txt"));
        let mut ok = true;
        if keep_text {
            ok = session::write_aside(&text, self.text());
        } else {
            let _ = std::fs::remove_file(text);
        }
        ok & session::write_aside(&dir.join(format!("{g}.meta")), meta)
    }
    /// Whether there is anything in the tab to bring back.
    pub fn kept(&self) -> bool {
        !self.gone.get() && (self.path.borrow().is_some() || !self.text().is_empty())
    }
    /// The close dialog saved the document as it was when `mark` was taken.
    /// What was typed since stays unsaved.
    pub fn saved_as(&self, p: &Path, enc: Encoding, mark: u64) {
        *self.path.borrow_mut() = Some(p.to_path_buf());
        self.enc.set(enc);
        self.disk.set(stamp(p));
        self.dirty.set(mark_of(&self.text()) != mark);
        remember_recent(p);
        self.save_ghost();
        self.app.doc_changed(self.tab);
    }
    /// The tab is closed for good: its saved unsaved work goes too.
    pub fn discard(&self) {
        self.drop_ghost();
        self.gone.set(true);
    }
    /// Another window takes the document over; keep its files as they are.
    pub fn hand_over(&self) {
        self.save_ghost();
        self.gone.set(true);
    }
    pub fn drop_ghost(&self) {
        let g = self.ghost.borrow().clone();
        let dir = ghost_dir();
        let _ = std::fs::remove_file(dir.join(format!("{g}.txt")));
        let _ = std::fs::remove_file(dir.join(format!("{g}.meta")));
    }
    fn load_ghost(&self, g: &str) -> std::result::Result<(), String> {
        let dir = ghost_dir();
        // The name may come from the command line.
        if !g.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-') {
            return Err(format!("no such document: {g}"));
        }
        let meta = std::fs::read_to_string(dir.join(format!("{g}.meta"))).map_err(|e| e.to_string())?;
        let get = |k: &str| meta.lines().find_map(|l| l.strip_prefix(&format!("{k}="))).unwrap_or("").to_string();
        let path = Some(get("path")).filter(|p| !p.is_empty()).map(PathBuf::from);
        *self.path.borrow_mut() = path.clone();
        self.enc.set(Encoding::from_key(&get("enc")));
        self.eol.set(Eol::from_key(&get("eol")));
        self.markdown.set(get("md") == "1");
        self.formatted.set(get("formatted") != "0");
        let dirty = get("dirty") == "1";
        let caret: Vec<i32> = get("caret").split(',').filter_map(|n| n.parse().ok()).collect();
        if let [a, b] = caret[..] {
            self.caret.set((a, b));
        }
        let saved = std::fs::read_to_string(dir.join(format!("{g}.txt"))).ok();
        let text = match (saved, &path) {
            (Some(s), _) => s,
            (None, Some(p)) => {
                let (s, enc) = text::decode(&std::fs::read(p).map_err(|e| e.to_string())?);
                self.enc.set(enc);
                text::to_editor(&s)
            }
            (None, None) => String::new(),
        };
        self.dirty.set(dirty || (path.is_none() && !text.is_empty()));
        if let Some(p) = &path {
            let was = get("disk").split_once(',').and_then(|(a, b)| Some((a.parse().ok()?, b.parse().ok()?)));
            self.outside.set(dirty && changed_since(p, was));
            // Until it is saved, the file as it was then is what counts.
            self.disk.set(if dirty { was } else { stamp(p) });
        }
        *self.pending.borrow_mut() = Some(text);
        Ok(())
    }

    // ----- find, replace, go to -----

    fn open_bar(&self, b: Bar) {
        self.bar.set(b);
        let sel = self.selected_text();
        if b != Bar::GoTo && !sel.is_empty() && !sel.contains('\r') {
            unsafe {
                let _ = SetWindowTextW(self.find_box.get(), &HSTRING::from(sel));
            }
        }
        if b == Bar::GoTo {
            let (a, _) = self.selection();
            let u: Vec<u16> = self.text().encode_utf16().collect();
            let (line, _) = text::line_col(&u, a.max(0) as usize);
            unsafe {
                let _ = SetWindowTextW(self.find_box.get(), &HSTRING::from(line.to_string()));
                SendMessageW(self.find_box.get(), EM_SETCUEBANNER, Some(WPARAM(0)), Some(LPARAM(w!("Line number").as_ptr() as isize)));
            }
        } else {
            unsafe {
                SendMessageW(self.find_box.get(), EM_SETCUEBANNER, Some(WPARAM(0)), Some(LPARAM(w!("Find").as_ptr() as isize)));
            }
        }
        self.layout();
        unsafe {
            let _ = SetFocus(Some(self.find_box.get()));
            SendMessageW(self.find_box.get(), EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(-1)));
        }
    }
    fn close_bar(&self) {
        self.bar.set(Bar::None);
        self.layout();
        unsafe {
            let _ = SetFocus(Some(self.edit.get()));
        }
    }
    fn find_text(&self) -> String {
        window_text(self.find_box.get())
    }
    /// Selects the next match. False when there is none.
    pub fn find(&self, down: bool) -> bool {
        let q = self.find_text();
        if q.is_empty() {
            self.open_bar(Bar::Find);
            return false;
        }
        let u: Vec<u16> = q.encode_utf16().chain([0]).collect();
        let (a, b) = self.selection();
        let flags = if down { FR_DOWN } else { FINDREPLACE_FLAGS(0) } | if self.match_case.get() { FR_MATCHCASE } else { FINDREPLACE_FLAGS(0) };
        let run = |from: i32, to: i32| {
            let mut ft = FINDTEXTEXW { chrg: CHARRANGE { cpMin: from, cpMax: to }, lpstrText: PCWSTR(u.as_ptr()), chrgText: CHARRANGE::default() };
            let r = unsafe { SendMessageW(self.edit.get(), EM_FINDTEXTEXW, Some(WPARAM(flags.0 as usize)), Some(LPARAM(&mut ft as *mut _ as isize))) };
            (r.0 >= 0).then_some(ft.chrgText)
        };
        let hit = if down { run(b, -1) } else { run(a, 0) };
        let hit = hit.or_else(|| {
            if !self.wrap_around.get() {
                return None;
            }
            if down { run(0, -1) } else { run(i32::MAX, 0).or_else(|| run(self.text().encode_utf16().count() as i32, 0)) }
        });
        match hit {
            Some(r) => {
                self.select(r.cpMin, r.cpMax);
                unsafe {
                    SendMessageW(self.edit.get(), EM_SCROLLCARET, None, None);
                }
                true
            }
            None => {
                unsafe {
                    let _ = windows::Win32::System::Diagnostics::Debug::MessageBeep(MB_OK);
                }
                false
            }
        }
    }
    fn replace_one(&self) {
        let q = self.find_text();
        let sel = self.selected_text();
        let same = if self.match_case.get() { sel == q } else { sel.to_lowercase() == q.to_lowercase() };
        if !q.is_empty() && same {
            self.replace_selection(&window_text(self.replace_box.get()));
        }
        self.find(true);
    }
    fn replace_all(&self) {
        let q = self.find_text();
        if q.is_empty() {
            return;
        }
        let with = window_text(self.replace_box.get());
        self.select(0, 0);
        let saved_wrap = self.wrap_around.replace(false);
        let mut n = 0;
        while self.find_quiet(&q) {
            self.replace_selection(&with);
            n += 1;
            if n > 1_000_000 {
                break;
            }
        }
        self.wrap_around.set(saved_wrap);
        let _ = n;
    }
    fn find_quiet(&self, q: &str) -> bool {
        let u: Vec<u16> = q.encode_utf16().chain([0]).collect();
        let (_, b) = self.selection();
        let flags = FR_DOWN | if self.match_case.get() { FR_MATCHCASE } else { FINDREPLACE_FLAGS(0) };
        let mut ft = FINDTEXTEXW { chrg: CHARRANGE { cpMin: b, cpMax: -1 }, lpstrText: PCWSTR(u.as_ptr()), chrgText: CHARRANGE::default() };
        let r = unsafe { SendMessageW(self.edit.get(), EM_FINDTEXTEXW, Some(WPARAM(flags.0 as usize)), Some(LPARAM(&mut ft as *mut _ as isize))) };
        if r.0 < 0 {
            return false;
        }
        self.select(ft.chrgText.cpMin, ft.chrgText.cpMax);
        true
    }
    fn go_to(&self) {
        let n: usize = self.find_text().trim().parse().unwrap_or(0);
        let u: Vec<u16> = self.text().encode_utf16().collect();
        match text::line_start(&u, n) {
            Some(p) => {
                self.close_bar();
                self.select(p as i32, p as i32);
                unsafe {
                    SendMessageW(self.edit.get(), EM_SCROLLCARET, None, None);
                }
            }
            None => {
                let m = HSTRING::from("The line number is beyond the total number of lines.");
                unsafe {
                    MessageBoxW(Some(self.app.hwnd()), &m, w!("Oxide - Go to line"), MB_OK | MB_ICONINFORMATION);
                }
            }
        }
    }

    // ----- commands -----

    fn zoom_by(&self, d: i32) {
        let z = if d == 0 { 100 } else { (self.zoom.get() as i32 + d).clamp(10, 500) as u32 };
        self.zoom.set(z);
        unsafe {
            SendMessageW(self.edit.get(), EM_SETZOOM, Some(WPARAM(z as usize)), Some(LPARAM(100)));
        }
        self.status_soon();
    }
    fn read_zoom(&self) {
        let (mut n, mut d) = (0i32, 0i32);
        unsafe {
            SendMessageW(self.edit.get(), EM_GETZOOM, Some(WPARAM(&mut n as *mut _ as usize)), Some(LPARAM(&mut d as *mut _ as isize)));
        }
        self.zoom.set(if n > 0 && d > 0 { (n * 100 / d) as u32 } else { 100 });
    }
    fn time_date(&self) {
        unsafe {
            let mut t = [0u16; 64];
            let mut d = [0u16; 64];
            let n = windows::Win32::Globalization::GetTimeFormatEx(None, windows::Win32::Globalization::TIME_NOSECONDS, None, None, Some(&mut t));
            let m = windows::Win32::Globalization::GetDateFormatEx(None, windows::Win32::Globalization::DATE_SHORTDATE, None, None, Some(&mut d), None);
            let s = format!("{} {}", String::from_utf16_lossy(&t[..(n.max(1) - 1) as usize]), String::from_utf16_lossy(&d[..(m.max(1) - 1) as usize]));
            self.replace_selection(&s);
        }
    }
    fn web(&self, define: bool) {
        let q = self.selected_text();
        let q = q.trim();
        if !q.is_empty() {
            assoc::web_search(self.app.hwnd(), &if define { format!("define {q}") } else { q.to_string() });
        }
    }
    fn print(&self) {
        print(self.app.hwnd(), &self.title(), &self.text());
    }

    fn file_items(self: &Rc<Self>) -> Vec<Item> {
        let a = self.app;
        let d = self.clone();
        let (d1, d2, d3) = (d.clone(), d.clone(), d.clone());
        let mut v = vec![
            Item::new("New tab", '\u{E710}', move || a.open_doc(Spec::default(), true)).accel("Ctrl+N"),
            Item::new("New window", '\u{E78B}', || session::spawn_editor()).accel("Ctrl+Shift+N"),
            Item::new("New Markdown tab", '\u{E70B}', move || a.open_doc(Spec { markdown: true, ..Default::default() }, true)),
            Item::new("Open", '\u{E8E5}', move || a.open_dialog()).accel("Ctrl+O"),
        ];
        if cfg::on(cfg::RECENT) {
            v.push(Item::submenu("Recent", '\u{E81C}', move || recent_items(a)));
        }
        v.extend([
            Item::sep(),
            Item::new("Save", '\u{E74E}', move || {
                d1.save();
            })
            .accel("Ctrl+S"),
            Item::new("Save as", '\u{E792}', move || {
                d2.save_as();
            })
            .accel("Ctrl+Shift+S"),
            Item::new("Save all", '\0', move || a.save_all_docs()).accel("Ctrl+Alt+S"),
            Item::sep(),
            Item::new("Page setup", '\0', move || page_setup(a.hwnd())),
            Item::new("Print", '\u{E749}', move || d3.print()).accel("Ctrl+P"),
            Item::sep(),
            Item::new("Close tab", '\0', move || a.close_tab(d.tab)).accel("Ctrl+W"),
            Item::new("Close window", '\0', move || a.close_window()).accel("Ctrl+Shift+W"),
            Item::new("Exit", '\0', move || a.close_window()),
        ]);
        v
    }
    fn edit_items(self: &Rc<Self>) -> Vec<Item> {
        let has_sel = {
            let (a, b) = self.selection();
            a != b
        };
        let can_undo = unsafe { SendMessageW(self.edit.get(), EM_CANUNDO, None, None).0 != 0 };
        let can_paste = unsafe { windows::Win32::System::DataExchange::IsClipboardFormatAvailable(13).is_ok() };
        let s = self.clone();
        let msg = move |m: u32| {
            let s = s.clone();
            move || s.send(m)
        };
        let d = self.clone();
        let act = move |f: fn(&Doc)| {
            let d = d.clone();
            move || f(&d)
        };
        let mut v = vec![
            Item::new("Undo", '\u{E7A7}', msg(EM_UNDO)).accel("Ctrl+Z").enabled(can_undo),
            Item::sep(),
            Item::new("Cut", '\u{E8C6}', msg(WM_CUT)).accel("Ctrl+X").enabled(has_sel),
            Item::new("Copy", '\u{E8C8}', msg(WM_COPY)).accel("Ctrl+C").enabled(has_sel),
            Item::new("Paste", '\u{E77F}', act(|d| d.paste())).accel("Ctrl+V").enabled(can_paste),
            Item::new("Delete", '\u{E74D}', msg(WM_CLEAR)).accel("Del").enabled(has_sel),
        ];
        if self.markdown.get() {
            v.push(Item::new("Clear formatting", '\0', act(|d| d.clear_formatting())).accel("Ctrl+Space").enabled(has_sel));
        }
        v.extend([
            Item::sep(),
            Item::new("Search the web", '\u{E721}', act(|d| d.web(false))).accel("Ctrl+E").enabled(has_sel),
            Item::new("Define", '\u{E82D}', act(|d| d.web(true))).enabled(has_sel),
            Item::sep(),
            Item::new("Find", '\u{E721}', act(|d| d.open_bar(Bar::Find))).accel("Ctrl+F"),
            Item::new("Find next", '\0', act(|d| {
                d.find(true);
            }))
            .accel("F3"),
            Item::new("Find previous", '\0', act(|d| {
                d.find(false);
            }))
            .accel("Shift+F3"),
            Item::new("Replace", '\0', act(|d| d.open_bar(Bar::Replace))).accel("Ctrl+H"),
            Item::new("Go to", '\0', act(|d| d.open_bar(Bar::GoTo))).accel("Ctrl+G"),
            Item::sep(),
            Item::new("Select all", '\u{E8B3}', act(|d| d.select(0, -1))).accel("Ctrl+A"),
            Item::new("Time/Date", '\0', act(|d| d.time_date())).accel("F5"),
            Item::sep(),
            Item::new("Font", '\u{E8D2}', {
                let a = self.app;
                move || a.open_settings(Some(crate::term::page::Pg::Editor))
            }),
        ]);
        v
    }
    fn view_items(self: &Rc<Self>) -> Vec<Item> {
        let d = self.clone();
        let z = |n: i32| {
            let d = d.clone();
            move || d.zoom_by(n)
        };
        let zoom = vec![
            Item::new("Zoom in", '\u{E8A3}', z(10)).accel("Ctrl+Plus"),
            Item::new("Zoom out", '\u{E71F}', z(-10)).accel("Ctrl+Minus"),
            Item::new("Restore default zoom", '\0', z(0)).accel("Ctrl+0"),
        ];
        let mut v = vec![
            Item::submenu("Zoom", '\u{E8A3}', move || zoom.clone()),
            Item::new("Status bar", '\0', || cfg::set_bool(cfg::STATUS_BAR, !cfg::on(cfg::STATUS_BAR))).tick(cfg::on(cfg::STATUS_BAR)),
            Item::new("Word wrap", '\0', || cfg::set_bool(cfg::WRAP, !cfg::on(cfg::WRAP))).tick(cfg::on(cfg::WRAP)),
        ];
        if self.markdown.get() {
            let (a, b) = (self.clone(), self.clone());
            let f = self.formatted.get() && cfg::on(cfg::FORMATTING);
            let items = vec![
                Item::new("Formatted", '\0', move || {
                    a.formatted.set(true);
                    if !cfg::on(cfg::FORMATTING) {
                        cfg::set_bool(cfg::FORMATTING, true);
                    }
                    a.apply_settings();
                })
                .radio(f),
                Item::new("Syntax", '\0', move || {
                    b.formatted.set(false);
                    b.apply_settings();
                })
                .radio(!f),
            ];
            v.push(Item::submenu("Markdown", '\0', move || items.clone()));
        }
        v
    }
    fn paste(&self) {
        unsafe {
            // Only text: styled text from elsewhere would not survive saving.
            SendMessageW(self.edit.get(), EM_PASTESPECIAL, Some(WPARAM(13)), None);
        }
    }

    fn open_menu(self: &Rc<Self>, which: u8, keyboard: bool) {
        let at = Hot::Menu(which);
        let items = match which {
            0 => self.file_items(),
            1 => self.edit_items(),
            _ => self.view_items(),
        };
        self.drop_down(at, items, keyboard);
    }
    fn drop_down(&self, at: Hot, items: Vec<Item>, keyboard: bool) {
        let r = self.spots.borrow().iter().find(|s| s.id == at).map(|s| s.r);
        let Some(r) = r else { return };
        let rc = r.px(self.scale());
        let mut pts = [POINT { x: rc.left, y: rc.top }, POINT { x: rc.right, y: rc.bottom }];
        unsafe {
            MapWindowPoints(Some(self.hwnd()), None, &mut pts);
        }
        let under = Some(RECT { left: pts[0].x, top: pts[0].y, right: pts[1].x, bottom: pts[1].y });
        menu::show(&self.app.gfx, self.app.theme.get(), self.app.hwnd(), Menu { items, under, min_width: 220.0, ..Default::default() }, pts[0], keyboard);
        self.hot.set(None);
        self.repaint();
        self.focus();
    }
    fn press(self: &Rc<Self>, h: Hot) {
        match h {
            Hot::Menu(i) => self.open_menu(i, false),
            Hot::Headings => {
                let mut items: Vec<Item> = (1..=6)
                    .map(|n| {
                        let d = self.clone();
                        Item::new(format!("Heading {n}"), '\0', move || d.line_prefix(move |_| format!("{} ", "#".repeat(n))))
                    })
                    .collect();
                let d = self.clone();
                items.push(Item::sep());
                items.push(Item::new("Body text", '\0', move || d.line_prefix(|_| String::new())));
                self.drop_down(h, items, false);
            }
            Hot::Lists => {
                let (a, b, c) = (self.clone(), self.clone(), self.clone());
                let items = vec![
                    Item::new("Bulleted list", '\u{E8FD}', move || a.line_prefix(|_| "- ".into())),
                    Item::new("Numbered list", '\u{F0E3}', move || b.line_prefix(|i| format!("{}. ", i + 1))),
                    Item::new("Task list", '\u{E73A}', move || c.line_prefix(|_| "- [ ] ".into())),
                ];
                self.drop_down(h, items, false);
            }
            Hot::Bold => self.wrap("**"),
            Hot::Italic => self.wrap("*"),
            Hot::Strike => self.wrap("~~"),
            Hot::Link => self.link(),
            Hot::Table => {
                let items = [(2, 2), (3, 3), (4, 4), (3, 5)]
                    .into_iter()
                    .map(|(c, r)| {
                        let d = self.clone();
                        Item::new(format!("{c} × {r} table"), '\0', move || d.table(c, r))
                    })
                    .collect();
                self.drop_down(h, items, false);
            }
            Hot::Clear => self.clear_formatting(),
            Hot::Gear => self.app.open_settings(Some(crate::term::page::Pg::Editor)),
            Hot::Expand => {
                let b = if self.bar.get() == Bar::Replace { Bar::Find } else { Bar::Replace };
                self.bar.set(b);
                self.layout();
            }
            Hot::Prev => {
                self.find(false);
            }
            Hot::Next => {
                self.find(true);
            }
            Hot::Options => {
                let (a, b) = (self.clone(), self.clone());
                let items = vec![
                    Item::new("Match case", '\0', move || a.match_case.set(!a.match_case.get())).tick(self.match_case.get()),
                    Item::new("Wrap around", '\0', move || b.wrap_around.set(!b.wrap_around.get())).tick(self.wrap_around.get()),
                ];
                self.drop_down(h, items, false);
            }
            Hot::CloseBar => self.close_bar(),
            Hot::Replace => self.replace_one(),
            Hot::ReplaceAll => self.replace_all(),
            Hot::GoTo => self.go_to(),
        }
        if !matches!(h, Hot::Menu(_) | Hot::Gear) && self.bar.get() == Bar::None {
            self.focus();
        }
    }

    /// Keyboard shortcuts while the document has the focus. True when used.
    pub fn translate(self: &Rc<Self>, m: &MSG) -> bool {
        if !matches!(m.message, WM_KEYDOWN | WM_SYSKEYDOWN) || !self.owns(m.hwnd) {
            return false;
        }
        let down = |k: VIRTUAL_KEY| unsafe { GetKeyState(k.0 as i32) } < 0;
        let (ctrl, shift, alt) = (down(VK_CONTROL), down(VK_SHIFT), down(VK_MENU));
        let k = VIRTUAL_KEY(m.wParam.0 as u16);
        let ch = k.0 as u8 as char;
        let in_bar = m.hwnd == self.find_box.get() || m.hwnd == self.replace_box.get();
        if in_bar {
            match k {
                VK_RETURN if self.bar.get() == Bar::GoTo => self.go_to(),
                VK_RETURN if m.hwnd == self.replace_box.get() => self.replace_one(),
                VK_RETURN => {
                    self.find(!shift);
                }
                VK_ESCAPE => self.close_bar(),
                VK_TAB => unsafe {
                    let other = if m.hwnd == self.find_box.get() && self.bar.get() == Bar::Replace { self.replace_box.get() } else { self.edit.get() };
                    let _ = SetFocus(Some(other));
                },
                _ if ctrl && matches!(ch, 'A' | 'C' | 'V' | 'X' | 'Z') => return false,
                _ if !ctrl && !alt && !matches!(k, VK_F3 | VK_F10) => return false,
                _ => return self.shortcut(k, ctrl, shift, alt),
            }
            return true;
        }
        self.shortcut(k, ctrl, shift, alt)
    }
    fn shortcut(self: &Rc<Self>, k: VIRTUAL_KEY, ctrl: bool, shift: bool, alt: bool) -> bool {
        let ch = k.0 as u8 as char;
        let a = self.app;
        let md = self.markdown.get();
        match (ctrl, shift, alt) {
            (true, false, false) => match k {
                VK_OEM_PLUS | VK_ADD => self.zoom_by(10),
                VK_OEM_MINUS | VK_SUBTRACT => self.zoom_by(-10),
                VK_SPACE if md => self.clear_formatting(),
                _ => match ch {
                    'N' | 'T' => a.open_doc(Spec::default(), true),
                    'O' => a.open_dialog(),
                    'S' => {
                        self.save();
                    }
                    'P' => self.print(),
                    'E' => self.web(false),
                    'F' => self.open_bar(Bar::Find),
                    'H' => self.open_bar(Bar::Replace),
                    'G' => self.open_bar(Bar::GoTo),
                    '0' => self.zoom_by(0),
                    'V' => self.paste(),
                    'B' if md => self.wrap("**"),
                    'I' if md => self.wrap("*"),
                    'K' if md => self.link(),
                    // The editor's own shortcuts for alignment, underline and
                    // the like would change text that is saved as plain.
                    'B' | 'I' | 'K' | 'L' | 'R' | 'J' | 'U' | 'D' | 'Q' | 'M' => {}
                    'A' | 'C' | 'X' | 'Y' | 'Z' => return false,
                    _ => return false,
                },
            },
            (true, true, false) => match ch {
                'N' => session::spawn_editor(),
                'S' => {
                    self.save_as();
                }
                'W' => a.close_window(),
                'X' if md => self.wrap("~~"),
                'T' => return false, // reopen closed tab
                'A' | 'L' | 'X' | '7' | '8' => {}
                _ if matches!(k, VK_OEM_PERIOD | VK_OEM_COMMA | VK_OEM_PLUS) => {}
                _ => return false,
            },
            (true, false, true) if ch == 'S' => a.save_all_docs(),
            (false, false, true) => match ch {
                'F' => self.open_menu(0, true),
                'E' => self.open_menu(1, true),
                'V' => self.open_menu(2, true),
                _ => return false,
            },
            (false, false, false) => match k {
                VK_F3 => {
                    self.find(true);
                }
                VK_F5 => self.time_date(),
                VK_F10 => self.open_menu(0, true),
                VK_ESCAPE if self.bar.get() != Bar::None => self.close_bar(),
                _ => return false,
            },
            (false, true, false) if k == VK_F3 => {
                self.find(false);
            }
            _ => return false,
        }
        true
    }

    // ----- painting -----

    fn rebuild(&self) {
        let (w, h) = self.size();
        let mut v = vec![];
        let mut x = 6.0;
        for (i, name) in ["File", "Edit", "View"].iter().enumerate() {
            let tw = self.app.gfx.text_width(name, Font::Body) + 20.0;
            v.push(Spot { r: R::new(x, 4.0, tw, 32.0), id: Hot::Menu(i as u8), tip: "" });
            x += tw + 2.0;
        }
        if self.styled() {
            x += 16.0;
            for (id, wd, tip) in [
                (Hot::Headings, 56.0, "Headings"),
                (Hot::Lists, 56.0, "Lists"),
                (Hot::Bold, 32.0, "Bold (Ctrl+B)"),
                (Hot::Italic, 32.0, "Italic (Ctrl+I)"),
                (Hot::Strike, 32.0, "Strikethrough (Ctrl+Shift+X)"),
                (Hot::Link, 32.0, "Link (Ctrl+K)"),
                (Hot::Table, 56.0, "Table"),
                (Hot::Clear, 32.0, "Clear formatting (Ctrl+Space)"),
            ] {
                if x + wd < w - 50.0 {
                    v.push(Spot { r: R::new(x, 4.0, wd, 32.0), id, tip });
                }
                x += wd;
            }
        }
        v.push(Spot { r: R::new(w - 40.0, 4.0, 32.0, 32.0), id: Hot::Gear, tip: "Settings" });
        let bar = self.bar.get();
        if bar != Bar::None {
            let y = MENU_H + 6.0;
            let fw = (w - 380.0).clamp(120.0, 360.0);
            if bar != Bar::GoTo {
                v.push(Spot { r: R::new(6.0, y, 32.0, 32.0), id: Hot::Expand, tip: "Toggle replace" });
            }
            let mut x = 44.0 + fw + 4.0;
            if bar == Bar::GoTo {
                v.push(Spot { r: R::new(x, y, 80.0, 32.0), id: Hot::GoTo, tip: "Go to" });
            } else {
                for (id, tip) in [(Hot::Prev, "Find previous (Shift+F3)"), (Hot::Next, "Find next (F3)"), (Hot::Options, "Options")] {
                    v.push(Spot { r: R::new(x, y, 32.0, 32.0), id, tip });
                    x += 34.0;
                }
            }
            if bar == Bar::Replace {
                let rx = 44.0 + fw + 120.0 + (fw - 16.0).min(w - fw - 300.0).max(60.0) + 16.0;
                v.push(Spot { r: R::new(rx, y, 72.0, 32.0), id: Hot::Replace, tip: "Replace" });
                v.push(Spot { r: R::new(rx + 76.0, y, 92.0, 32.0), id: Hot::ReplaceAll, tip: "Replace all" });
            }
            v.push(Spot { r: R::new(w - 40.0, y, 32.0, 32.0), id: Hot::CloseBar, tip: "Close (Esc)" });
        }
        let _ = h;
        *self.spots.borrow_mut() = v;
    }
    fn hit(&self, x: f32, y: f32) -> Option<Hot> {
        self.spots.borrow().iter().find(|s| s.r.has(x, y)).map(|s| s.id)
    }

    fn paint(&self, dc: HDC) {
        let (w, h) = self.size();
        let s = self.scale();
        let t = self.app.theme.get();
        let top = self.top_h();
        let _ = self.app.gfx.paint(dc, R::new(0.0, 0.0, w, top), s, |p| self.draw_top(p, &t, w));
        if self.status_on() {
            let _ = self.app.gfx.paint(dc, R::new(0.0, h - STATUS_H, w, STATUS_H), s, |p| self.draw_status(p, &t, w, h));
        }
    }
    fn draw_top(&self, p: &Painter, t: &crate::theme::Theme, w: f32) {
        p.fill(R::new(0.0, 0.0, w, self.top_h()), t.nav);
        p.fill(R::new(0.0, self.top_h() - 1.0, w, 1.0), t.line);
        let fw = (w - 380.0).clamp(120.0, 360.0);
        let bar = self.bar.get();
        if bar != Bar::None {
            p.fill(R::new(0.0, MENU_H, w, 1.0), t.line);
            p.round(R::new(44.0, MENU_H + 6.0, fw, 32.0), 4.0, t.field);
            if bar == Bar::Replace {
                let rw = (fw - 16.0).min(w - fw - 300.0).max(60.0) + 16.0;
                p.round(R::new(44.0 + fw + 112.0, MENU_H + 6.0, rw, 32.0), 4.0, t.field);
            }
        }
        for s in self.spots.borrow().iter() {
            let r = s.r;
            if self.hot.get() == Some(s.id) {
                p.round(r, 4.0, t.hover);
            }
            let tick = |on: bool| if on { t.press } else { C(0) };
            match s.id {
                Hot::Menu(i) => p.text(["File", "Edit", "View"][i as usize], r, Font::Body, t.text, true),
                Hot::Headings => {
                    p.text("H", R::new(r.x + 4.0, r.y, 24.0, r.h), Font::Bold, t.text, true);
                    p.glyph_small('\u{E70D}', R::new(r.x + 30.0, r.y + 1.0, 18.0, r.h), t.dim);
                }
                Hot::Lists => {
                    p.glyph('\u{E8FD}', R::new(r.x + 4.0, r.y, 24.0, r.h), t.text);
                    p.glyph_small('\u{E70D}', R::new(r.x + 30.0, r.y + 1.0, 18.0, r.h), t.dim);
                }
                Hot::Table => {
                    p.glyph('\u{E80A}', R::new(r.x + 4.0, r.y, 24.0, r.h), t.text);
                    p.glyph_small('\u{E70D}', R::new(r.x + 30.0, r.y + 1.0, 18.0, r.h), t.dim);
                }
                Hot::Bold => p.glyph('\u{E8DD}', r, t.text),
                Hot::Italic => p.glyph('\u{E8DB}', r, t.text),
                Hot::Strike => {
                    p.text("S", r, Font::Body, t.text, true);
                    p.line(r.x + 10.0, r.y + 16.5, r.x + 22.0, r.y + 16.5, t.text, 1.0);
                }
                Hot::Link => p.glyph('\u{E71B}', r, t.text),
                Hot::Clear => p.glyph('\u{E894}', r, t.text),
                Hot::Gear => p.glyph('\u{E713}', r, t.text),
                Hot::Expand => p.glyph_small(if bar == Bar::Replace { '\u{E70D}' } else { '\u{E76C}' }, r, t.text),
                Hot::Prev => p.glyph('\u{E74A}', r, t.text),
                Hot::Next => p.glyph('\u{E74B}', r, t.text),
                Hot::Options => {
                    p.round(r, 4.0, tick(self.match_case.get()));
                    p.glyph('\u{E712}', r, t.text);
                }
                Hot::CloseBar => p.glyph_small('\u{E8BB}', r, t.text),
                Hot::Replace => {
                    p.outline(r, 4.0, t.line, 1.0);
                    p.text("Replace", r, Font::Body, t.text, true);
                }
                Hot::ReplaceAll => {
                    p.outline(r, 4.0, t.line, 1.0);
                    p.text("Replace all", r, Font::Body, t.text, true);
                }
                Hot::GoTo => {
                    p.round(r, 4.0, t.accent);
                    p.text("Go to", r, Font::Body, if t.dark { C(0xff000000) } else { C(0xffffffff) }, true);
                }
            }
        }
        if bar == Bar::GoTo {
            p.text("Line", R::new(8.0, MENU_H + 6.0, 34.0, 32.0), Font::Body, t.dim, false);
        }
    }
    fn draw_status(&self, p: &Painter, t: &crate::theme::Theme, w: f32, h: f32) {
        let y = h - STATUS_H;
        p.fill(R::new(0.0, y, w, STATUS_H), t.nav);
        p.fill(R::new(0.0, y, w, 1.0), t.line);
        let text = self.text();
        let u: Vec<u16> = text.encode_utf16().collect();
        let (a, b) = self.selection();
        let (line, col) = text::line_col(&u, a.max(0) as usize);
        let count = |s: &[u16]| String::from_utf16_lossy(s).chars().filter(|c| *c != '\r').count();
        let total = count(&u);
        let chars = if a != b {
            let (x, y) = ((a.min(b).max(0) as usize).min(u.len()), (a.max(b).max(0) as usize).min(u.len()));
            format!("{} of {total} characters", count(&u[x..y]))
        } else if total == 1 {
            "1 character".to_string()
        } else {
            format!("{total} characters")
        };
        let left = [format!("Ln {line}, Col {col}"), chars, if self.markdown.get() { "Markdown".into() } else { "Plain text".into() }];
        let mut x = 16.0;
        for s in left {
            let tw = self.app.gfx.text_width(&s, Font::Small) + 24.0;
            p.text(&s, R::new(x, y, tw, STATUS_H), Font::Small, t.dim, false);
            x += tw;
        }
        let right = [format!("{}%", self.zoom.get()), self.eol.get().name().to_string(), self.enc.get().name().to_string()];
        let mut x = w - 16.0;
        for s in right.iter().rev() {
            let tw = self.app.gfx.text_width(s, Font::Small) + 8.0;
            x -= tw;
            p.text(s, R::new(x, y, tw, STATUS_H), Font::Small, t.dim, false);
            x -= 20.0;
            p.fill(R::new(x + 10.0, y + 9.0, 1.0, 12.0), t.line);
        }
    }

    /// The editor's right-click menu, with spelling suggestions first.
    fn context_menu(self: &Rc<Self>, at: POINT) {
        let mut items = vec![];
        if self.spell_on()
            && let Some((start, word)) = self.word_at(at)
            && let Some(sp) = spell::checker()
            && sp.is_wrong(&word)
        {
            for s in sp.suggest(&word).into_iter().take(5) {
                let d = self.clone();
                let n = word.encode_utf16().count() as i32;
                items.push(Item::new(s.clone(), '\0', move || {
                    d.select(start, start + n);
                    d.replace_selection(&s);
                }));
            }
            let w2 = word.clone();
            let d = self.clone();
            items.push(Item::new("Add to dictionary", '\u{E710}', move || {
                if let Some(sp) = spell::checker() {
                    sp.add(&w2);
                }
                d.apply_settings();
            }));
            let d = self.clone();
            items.push(Item::new("Ignore", '\0', move || {
                if let Some(sp) = spell::checker() {
                    sp.ignore(&word);
                }
                d.apply_settings();
            }));
            items.push(Item::sep());
        }
        let mut rest = self.edit_items();
        rest.retain(|i| !i.text.starts_with("Find") && !matches!(i.text.as_str(), "Replace" | "Go to" | "Time/Date" | "Font"));
        while rest.last().is_some_and(|i| i.sep) {
            rest.pop();
        }
        items.extend(rest);
        menu::show(&self.app.gfx, self.app.theme.get(), self.app.hwnd(), Menu { items, min_width: 220.0, ..Default::default() }, at, false);
    }
    /// The word under a screen point, with its position.
    fn word_at(&self, at: POINT) -> Option<(i32, String)> {
        let mut p = [at];
        unsafe {
            MapWindowPoints(None, Some(self.edit.get()), &mut p);
        }
        let pt = POINTL { x: p[0].x, y: p[0].y };
        let cp = unsafe { SendMessageW(self.edit.get(), EM_CHARFROMPOS, None, Some(LPARAM(&pt as *const _ as isize))).0 } as usize;
        let u: Vec<u16> = self.text().encode_utf16().collect();
        let word = |c: u16| char::from_u32(c as u32).is_some_and(|c| c.is_alphanumeric() || c == '\'');
        if cp >= u.len() || !word(u[cp]) {
            return None;
        }
        let a = u[..cp].iter().rposition(|c| !word(*c)).map_or(0, |i| i + 1);
        let b = u[cp..].iter().position(|c| !word(*c)).map_or(u.len(), |i| i + cp);
        Some((a as i32, String::from_utf16_lossy(&u[a..b])))
    }
    /// Replaces the word before the caret if the spelling list has an
    /// automatic correction for it.
    fn autocorrect(&self) {
        if !cfg::on(cfg::AUTOCORRECT) || !self.spell_on() {
            return;
        }
        let Some(sp) = spell::checker() else { return };
        let (a, b) = self.selection();
        if a != b || a < 2 {
            return;
        }
        let u: Vec<u16> = self.text().encode_utf16().collect();
        let end = (a as usize - 1).min(u.len());
        let word = |c: u16| char::from_u32(c as u32).is_some_and(|c| c.is_alphanumeric() || c == '\'');
        let start = u[..end].iter().rposition(|c| !word(*c)).map_or(0, |i| i + 1);
        if start >= end {
            return;
        }
        let w = String::from_utf16_lossy(&u[start..end]);
        if let Some(fix) = sp.auto_correction(&w) {
            self.select(start as i32, end as i32);
            self.replace_selection(&fix);
            let d = fix.encode_utf16().count() as i32 - (end - start) as i32;
            self.select(a + d, a + d);
        }
    }
}

fn strip_block(l: &str) -> &str {
    let t = l.trim_start_matches('#').trim_start();
    let t = if l.starts_with('#') { t } else { l };
    for p in ["- [ ] ", "- [x] ", "- ", "* ", "+ "] {
        if let Some(r) = t.strip_prefix(p) {
            return r;
        }
    }
    let d = t.bytes().take_while(|b| b.is_ascii_digit()).count();
    if d > 0 && t[d..].starts_with(". ") {
        return &t[d + 2..];
    }
    t
}

fn font_style(s: &str) -> (u16, bool) {
    let l = s.to_ascii_lowercase();
    let weight = [("thin", 100), ("extralight", 200), ("light", 300), ("semilight", 350), ("medium", 500), ("semibold", 600), ("bold", 700), ("extrabold", 800), ("black", 900)]
        .iter()
        .find(|(n, _)| l.replace(' ', "").contains(n) && !(n == &"bold" && l.replace(' ', "").contains("semibold")))
        .map_or(400, |(_, w)| *w);
    (weight, l.contains("italic") || l.contains("oblique"))
}

fn window_text(h: HWND) -> String {
    let mut b = vec![0u16; unsafe { GetWindowTextLengthW(h) } as usize + 1];
    let n = unsafe { GetWindowTextW(h, &mut b) } as usize;
    String::from_utf16_lossy(&b[..n])
}
fn take(p: PWSTR) -> String {
    crate::shell::take(p)
}

pub enum Answer {
    Save,
    DontSave,
    Cancel,
}
/// "Do you want to save changes to …?" with Save, Don't save and Cancel.
pub fn ask_save(owner: HWND, name: &str) -> Answer {
    let main = HSTRING::from(format!("Do you want to save changes to {name}?"));
    let buttons = [TASKDIALOG_BUTTON { nButtonID: 100, pszButtonText: w!("Save") }, TASKDIALOG_BUTTON { nButtonID: 101, pszButtonText: w!("Don't save") }];
    let cfg = TASKDIALOGCONFIG {
        cbSize: size_of::<TASKDIALOGCONFIG>() as u32,
        hwndParent: owner,
        dwFlags: TDF_POSITION_RELATIVE_TO_WINDOW | TDF_ALLOW_DIALOG_CANCELLATION,
        dwCommonButtons: TDCBF_CANCEL_BUTTON,
        pszWindowTitle: w!("Oxide"),
        pszMainInstruction: PCWSTR(main.as_ptr()),
        cButtons: 2,
        pButtons: buttons.as_ptr(),
        nDefaultButton: 100,
        ..Default::default()
    };
    let mut pressed = 0;
    let r = unsafe { TaskDialogIndirect(&cfg, Some(&mut pressed), None, None) };
    if r.is_err() {
        let m = HSTRING::from(format!("Do you want to save changes to {name}?"));
        return match unsafe { MessageBoxW(Some(owner), &m, w!("Oxide"), MB_YESNOCANCEL | MB_ICONWARNING) } {
            IDYES => Answer::Save,
            IDNO => Answer::DontSave,
            _ => Answer::Cancel,
        };
    }
    match pressed {
        100 => Answer::Save,
        101 => Answer::DontSave,
        _ => Answer::Cancel,
    }
}

// ----- recent files -----

fn recent_path() -> PathBuf {
    data_dir().join("recent.txt")
}
pub fn recent() -> Vec<PathBuf> {
    std::fs::read_to_string(recent_path()).unwrap_or_default().lines().filter(|l| !l.is_empty()).map(PathBuf::from).collect()
}
pub fn remember_recent(p: &Path) {
    if !cfg::on(cfg::RECENT) {
        return;
    }
    let mut v = recent();
    v.retain(|x| !x.as_os_str().eq_ignore_ascii_case(p.as_os_str()));
    v.insert(0, p.to_path_buf());
    v.truncate(20);
    let s: String = v.iter().map(|p| format!("{}\n", p.display())).collect();
    let _ = std::fs::write(recent_path(), s);
}
pub fn clear_recent() {
    let _ = std::fs::remove_file(recent_path());
}
pub fn clear_history() {
    clear_recent();
    session::clear_closed();
}

/// Asks before opening a file that doesn't look like text.
pub fn confirm_binary(owner: HWND, p: &Path) -> bool {
    let m = HSTRING::from(format!("{} doesn't look like a text file. Open it in the editor anyway?\n\nSaving it from the editor may damage it.", p.display()));
    unsafe { MessageBoxW(Some(owner), &m, w!("Oxide"), MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2) == IDYES }
}

/// The Open dialog, several files at once.
pub fn ask_open(owner: HWND) -> Vec<PathBuf> {
    unsafe {
        let Ok(d) = CoCreateInstance::<_, IFileOpenDialog>(&FileOpenDialog, None, CLSCTX_INPROC_SERVER) else { return vec![] };
        let types = [
            COMDLG_FILTERSPEC { pszName: w!("Text documents (*.txt)"), pszSpec: w!("*.txt") },
            COMDLG_FILTERSPEC { pszName: w!("Markdown (*.md)"), pszSpec: w!("*.md;*.markdown") },
            COMDLG_FILTERSPEC { pszName: w!("All files (*.*)"), pszSpec: w!("*.*") },
        ];
        let _ = d.SetFileTypes(&types);
        let _ = d.SetFileTypeIndex(3);
        if let Ok(o) = d.GetOptions() {
            let _ = d.SetOptions(o | FOS_ALLOWMULTISELECT | FOS_FILEMUSTEXIST);
        }
        if d.Show(Some(owner)).is_err() {
            return vec![];
        }
        let Ok(items) = d.GetResults() else { return vec![] };
        (0..items.GetCount().unwrap_or(0))
            .filter_map(|i| items.GetItemAt(i).ok())
            .filter_map(|i| i.GetDisplayName(SIGDN_FILESYSPATH).ok())
            .map(|p| PathBuf::from(take(p)))
            .collect()
    }
}

/// A document as its files in the data folder have it, whichever window
/// it is in.
#[derive(Clone, Debug)]
pub struct Kept {
    pub ghost: String,
    pub owner: String,
    pub path: Option<PathBuf>,
    pub enc: Encoding,
    pub eol: Eol,
    pub markdown: bool,
    pub dirty: bool,
    pub text: String,
    /// The file is no longer as it was when read.
    pub changed: bool,
}
impl Kept {
    fn read(g: &str) -> Option<Kept> {
        let dir = ghost_dir();
        let meta = std::fs::read_to_string(dir.join(format!("{g}.meta"))).ok()?;
        let get = |k: &str| meta.lines().find_map(|l| l.strip_prefix(k)?.strip_prefix('=')).unwrap_or("");
        let path = Some(get("path")).filter(|p| !p.is_empty()).map(PathBuf::from);
        let was = get("disk").split_once(',').and_then(|(a, b)| Some((a.parse().ok()?, b.parse().ok()?)));
        // Version 0.1.0 wrote only the number of the process.
        let owner = Some(get("owner")).filter(|o| !o.is_empty()).unwrap_or(get("pid")).to_string();
        let text = std::fs::read_to_string(dir.join(format!("{g}.txt"))).unwrap_or_default();
        Some(Kept {
            ghost: g.to_string(),
            owner,
            enc: Encoding::from_key(get("enc")),
            eol: Eol::from_key(get("eol")),
            markdown: get("md") == "1",
            dirty: if path.is_some() { get("dirty") == "1" } else { !text.is_empty() },
            changed: path.as_deref().is_some_and(|p| changed_since(p, was)),
            path,
            text,
        })
    }
    pub fn all() -> Vec<Kept> {
        let mut v: Vec<Kept> = std::fs::read_dir(ghost_dir())
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x == "meta"))
            .filter_map(|e| Kept::read(&e.path().file_stem()?.to_string_lossy()))
            .collect();
        v.sort_by(|a, b| a.ghost.cmp(&b.ghost));
        v
    }
    pub fn delete(&self) {
        for x in ["txt", "meta"] {
            let _ = std::fs::remove_file(ghost_dir().join(format!("{}.{x}", self.ghost)));
        }
    }
}
/// Tells one text from another, to see whether it was edited meanwhile.
pub fn mark_of(s: &str) -> u64 {
    s.bytes().fold(0xcbf29ce484222325, |h, b| (h ^ b as u64).wrapping_mul(0x100000001b3))
}

/// Documents of windows that are gone and that no window brings back: unsaved
/// work "for later" from windows closed for good. Called once per session, by
/// the process that claimed it; files without unsaved work are cleared away.
pub fn leftovers(listed: &[String]) -> Vec<String> {
    let mut found = vec![];
    for k in Kept::all() {
        if listed.contains(&k.ghost) || session::alive(&k.owner) {
            continue;
        }
        if k.dirty {
            found.push(k.ghost);
        } else {
            k.delete();
        }
    }
    found
}
/// Of these documents, the ones with unsaved work.
pub fn unsaved(ghosts: Vec<String>) -> Vec<String> {
    let (keep, drop): (Vec<Kept>, Vec<Kept>) = ghosts.iter().filter_map(|g| Kept::read(g)).partition(|k| k.dirty);
    drop.iter().for_each(Kept::delete);
    keep.into_iter().map(|k| k.ghost).collect()
}

/// When a file was last changed, and its size.
fn stamp(p: &Path) -> Option<(u64, u64)> {
    let m = std::fs::metadata(p).ok()?;
    let t = m.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?;
    Some((t.as_nanos() as u64, m.len()))
}
/// Whether a file is no longer as it was when read. One that is gone can be
/// written again without asking.
fn changed_since(p: &Path, was: Option<(u64, u64)>) -> bool {
    was.is_some() && stamp(p).is_some_and(|now| Some(now) != was)
}
pub fn ask_overwrite(owner: HWND, p: &Path) -> bool {
    let m = HSTRING::from(format!("{} was changed by another program since Oxide read it.\n\nSave your version over it?", p.display()));
    unsafe { MessageBoxW(Some(owner), &m, w!("Oxide"), MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2) == IDYES }
}
/// Writes the editor's text to a file, asking or telling about what is in the way.
pub fn write_file(owner: HWND, p: &Path, text: &str, enc: Encoding, eol: Eol) -> bool {
    let s = text::from_editor(text, eol);
    if text::loses_characters(&s, enc) {
        let m = HSTRING::from("This file contains characters that ANSI can't hold. They will be lost. Save anyway?");
        if unsafe { MessageBoxW(Some(owner), &m, w!("Oxide"), MB_YESNO | MB_ICONWARNING) } != IDYES {
            return false;
        }
    }
    let tmp = p.with_extension(format!("{}.oxide-tmp", ext_of(p)));
    let r = std::fs::write(&tmp, text::encode(&s, enc)).and_then(|_| std::fs::rename(&tmp, p));
    if let Err(e) = r {
        let _ = std::fs::remove_file(&tmp);
        // A file that can't be replaced (in use, or a link) is written in place.
        if let Err(e2) = std::fs::write(p, text::encode(&s, enc)) {
            let m = HSTRING::from(format!("Oxide couldn't save {}.\n\n{e2}\n({e})", p.display()));
            unsafe {
                MessageBoxW(Some(owner), &m, w!("Oxide"), MB_OK | MB_ICONERROR);
            }
            return false;
        }
    }
    true
}
/// The Save As dialog, with the encodings.
pub fn ask_path(owner: HWND, md: bool, name: &str, dir: Option<&Path>, now: Encoding) -> Option<(PathBuf, Encoding)> {
    unsafe {
        let d: IFileSaveDialog = CoCreateInstance(&FileSaveDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let types = [
            COMDLG_FILTERSPEC { pszName: w!("Text documents (*.txt)"), pszSpec: w!("*.txt") },
            COMDLG_FILTERSPEC { pszName: w!("Markdown (*.md)"), pszSpec: w!("*.md;*.markdown") },
            COMDLG_FILTERSPEC { pszName: w!("All files (*.*)"), pszSpec: w!("*.*") },
        ];
        let _ = d.SetFileTypes(&types);
        let _ = d.SetFileTypeIndex(if md { 2 } else { 1 });
        let _ = d.SetDefaultExtension(if md { w!("md") } else { w!("txt") });
        let name = HSTRING::from(name);
        let _ = d.SetFileName(&name);
        if let Some(dir) = dir
            && let Ok(item) = SHCreateItemFromParsingName::<_, _, IShellItem>(&HSTRING::from(dir.as_os_str()), None)
        {
            let _ = d.SetFolder(&item);
        }
        let c: Option<IFileDialogCustomize> = d.cast().ok();
        if let Some(c) = &c {
            let _ = c.StartVisualGroup(1, w!("Encoding:"));
            let _ = c.AddComboBox(2);
            for (i, e) in text::ENCODINGS.iter().enumerate() {
                let _ = c.AddControlItem(2, 10 + i as u32, &HSTRING::from(e.name()));
            }
            let cur = text::ENCODINGS.iter().position(|e| *e == now).unwrap_or(0);
            let _ = c.SetSelectedControlItem(2, 10 + cur as u32);
            let _ = c.EndVisualGroup();
        }
        d.Show(Some(owner)).ok()?;
        let item = d.GetResult().ok()?;
        let p = take(item.GetDisplayName(SIGDN_FILESYSPATH).ok()?);
        let enc = c.and_then(|c| c.GetSelectedControlItem(2).ok()).and_then(|i| text::ENCODINGS.get(i.wrapping_sub(10) as usize).copied()).unwrap_or(now);
        Some((PathBuf::from(p), enc))
    }
}

fn recent_items(a: &'static App) -> Vec<Item> {
    let mut v: Vec<Item> = recent()
        .into_iter()
        .map(|p| {
            let label = p.display().to_string().replace('&', "&&");
            Item::new(label, '\0', move || a.open_doc(Spec { path: Some(p.clone()), ..Default::default() }, true))
        })
        .collect();
    if !v.is_empty() {
        v.push(Item::sep());
        v.push(Item::new("Clear recent list", '\0', clear_recent));
    }
    v
}

// ----- printing -----

fn page_setup(owner: HWND) {
    let mut ps = PAGESETUPDLGW {
        lStructSize: size_of::<PAGESETUPDLGW>() as u32,
        hwndOwner: owner,
        Flags: PSD_INTHOUSANDTHSOFINCHES | PSD_MARGINS,
        rtMargin: MARGINS.get(),
        ..Default::default()
    };
    if unsafe { PageSetupDlgW(&mut ps) }.as_bool() {
        MARGINS.set(ps.rtMargin);
    }
}

/// Prints plain text in the editor's font, black on white whatever the theme.
fn print(owner: HWND, title: &str, body: &str) {
    unsafe {
        let mut pd = PRINTDLGW {
            lStructSize: size_of::<PRINTDLGW>() as u32,
            hwndOwner: owner,
            Flags: PD_RETURNDC | PD_NOPAGENUMS | PD_NOSELECTION | PD_USEDEVMODECOPIESANDCOLLATE,
            nCopies: 1,
            ..Default::default()
        };
        if !PrintDlgW(&mut pd).as_bool() || pd.hDC.is_invalid() {
            return;
        }
        let dc = pd.hDC;
        let Ok(inst) = GetModuleHandleW(None) else { return };
        let Ok(e) = CreateWindowExW(Default::default(), MSFTEDIT_CLASS, None, WINDOW_STYLE((ES_MULTILINE) as u32), 0, 0, 100, 100, None, None, Some(inst.into()), None) else {
            return;
        };
        SendMessageW(e, EM_SETTEXTMODE, Some(WPARAM(TM_PLAINTEXT.0 as usize)), None);
        let u: Vec<u16> = body.encode_utf16().chain([0]).collect();
        let st = SETTEXTEX { flags: ST_DEFAULT, codepage: 1200 };
        SendMessageW(e, EM_SETTEXTEX, Some(WPARAM(&st as *const _ as usize)), Some(LPARAM(u.as_ptr() as isize)));
        let mut f = CHARFORMAT2W::default();
        f.Base.cbSize = size_of::<CHARFORMAT2W>() as u32;
        f.Base.dwMask = CFM_FACE | CFM_SIZE | CFM_COLOR;
        f.Base.yHeight = (cfg::get(cfg::SIZE).parse::<f32>().unwrap_or(11.0) * 20.0) as i32;
        let face: Vec<u16> = cfg::get(cfg::FONT).encode_utf16().take(31).collect();
        f.Base.szFaceName[..face.len()].copy_from_slice(&face);
        SendMessageW(e, EM_SETCHARFORMAT, Some(WPARAM(SCF_ALL as usize)), Some(LPARAM(&f as *const _ as isize)));
        let twips = |px: i32, dpi: i32| px * 1440 / dpi.max(1);
        let (dx, dy) = (GetDeviceCaps(Some(dc), LOGPIXELSX), GetDeviceCaps(Some(dc), LOGPIXELSY));
        let (w, h) = (twips(GetDeviceCaps(Some(dc), PHYSICALWIDTH), dx), twips(GetDeviceCaps(Some(dc), PHYSICALHEIGHT), dy));
        let (ox, oy) = (twips(GetDeviceCaps(Some(dc), PHYSICALOFFSETX), dx), twips(GetDeviceCaps(Some(dc), PHYSICALOFFSETY), dy));
        let m = MARGINS.get();
        let thou = |v: i32| v * 1440 / 1000;
        let page = RECT { left: 0, top: 0, right: w, bottom: h };
        let area = RECT { left: thou(m.left) - ox, top: thou(m.top) - oy, right: w - thou(m.right) - ox, bottom: h - thou(m.bottom) - oy };
        let name = HSTRING::from(title);
        let di = windows::Win32::Storage::Xps::DOCINFOW { cbSize: size_of::<windows::Win32::Storage::Xps::DOCINFOW>() as i32, lpszDocName: PCWSTR(name.as_ptr()), ..Default::default() };
        if windows::Win32::Storage::Xps::StartDocW(dc, &di) > 0 {
            let total = u.len() as i32 - 1;
            let mut cp = 0;
            while cp < total || cp == 0 {
                windows::Win32::Storage::Xps::StartPage(dc);
                let fr = FORMATRANGE { hdc: dc, hdcTarget: dc, rc: area, rcPage: page, chrg: CHARRANGE { cpMin: cp, cpMax: -1 } };
                let next = SendMessageW(e, EM_FORMATRANGE, Some(WPARAM(1)), Some(LPARAM(&fr as *const _ as isize))).0 as i32;
                windows::Win32::Storage::Xps::EndPage(dc);
                if next <= cp {
                    break;
                }
                cp = next;
            }
            SendMessageW(e, EM_FORMATRANGE, Some(WPARAM(0)), None);
            windows::Win32::Storage::Xps::EndDoc(dc);
        }
        let _ = DestroyWindow(e);
        let _ = DeleteDC(dc);
    }
}

// ----- window procedures -----

unsafe extern "system" fn edit_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM, _: usize, _: usize) -> LRESULT {
    unsafe {
        match m {
            WM_CONTEXTMENU => {
                if let Some(d) = doc_of(h) {
                    let mut at = POINT { x: (l.0 & 0xffff) as i16 as i32, y: (l.0 >> 16 & 0xffff) as i16 as i32 };
                    if l.0 == -1 {
                        let _ = GetCaretPos(&mut at);
                        let mut p = [at];
                        MapWindowPoints(Some(h), None, &mut p);
                        at = p[0];
                    }
                    d.context_menu(at);
                }
                return LRESULT(0);
            }
            WM_PASTE => {
                if let Some(d) = doc_of(h)
                    && d.markdown.get()
                {
                    d.paste();
                    return LRESULT(0);
                }
            }
            WM_CHAR => {
                let r = DefSubclassProc(h, m, w, l);
                let c = char::from_u32(w.0 as u32).unwrap_or('\0');
                if (c == ' ' || c.is_ascii_punctuation() || c == '\r')
                    && c != '\''
                    && let Some(d) = doc_of(h)
                {
                    d.autocorrect();
                }
                return r;
            }
            WM_MOUSEWHEEL => {
                let r = DefSubclassProc(h, m, w, l);
                if GetKeyState(VK_CONTROL.0 as i32) < 0
                    && let Some(d) = doc_of(h)
                {
                    d.read_zoom();
                    d.status_soon();
                }
                return r;
            }
            WM_SETFOCUS => {
                if let Some(d) = doc_of(h) {
                    d.app.doc_focused(d.tab);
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

unsafe extern "system" fn doc_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        let Some(d) = doc_of(h) else { return DefWindowProcW(h, m, w, l) };
        let pos = |l: LPARAM| {
            let s = d.scale();
            ((l.0 & 0xffff) as i16 as f32 / s, (l.0 >> 16 & 0xffff) as i16 as f32 / s)
        };
        match m {
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(h, &mut ps);
                d.paint(dc);
                let _ = EndPaint(h, &ps);
            }
            WM_ERASEBKGND => return LRESULT(1),
            WM_SIZE => d.layout(),
            WM_OUTSIDE => {
                if d.outside.replace(false) {
                    let m = HSTRING::from(format!("{} changed on disk while your unsaved changes were waiting.\n\nThis tab has your version. Oxide asks before it saves over the file.", d.title()));
                    MessageBoxW(Some(d.app.hwnd()), &m, w!("Oxide"), MB_OK | MB_ICONINFORMATION);
                }
            }
            WM_MOUSEMOVE => {
                let mut tme = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: h, dwHoverTime: 0 };
                let _ = TrackMouseEvent(&mut tme);
                let (x, y) = pos(l);
                let hit = d.hit(x, y);
                if hit != d.hot.get() {
                    d.hot.set(hit);
                    let tip = hit.and_then(|id| d.spots.borrow().iter().find(|s| s.id == id).map(|s| s.tip)).unwrap_or("");
                    d.app.show_tip(tip);
                    d.repaint();
                }
            }
            WM_MOUSELEAVE => {
                d.hot.set(None);
                d.repaint();
            }
            WM_LBUTTONUP => {
                let (x, y) = pos(l);
                if let Some(hit) = d.hit(x, y) {
                    d.press(hit);
                }
            }
            WM_COMMAND => {
                let code = (w.0 >> 16) as u32;
                let id = w.0 & 0xffff;
                if id == EDIT_ID && code == EN_CHANGE {
                    d.changed();
                }
            }
            WM_NOTIFY => {
                let n = &*(l.0 as *const NMHDR);
                if n.idFrom == EDIT_ID && n.code == EN_SELCHANGE {
                    d.selection_changed();
                }
            }
            WM_CTLCOLOREDIT => {
                let t = d.app.theme.get();
                let dc = HDC(w.0 as _);
                SetTextColor(dc, t.text.colorref());
                SetBkColor(dc, t.field.colorref());
                return LRESULT(d.app.field_brush().0 as isize);
            }
            WM_TIMER => {
                let _ = KillTimer(Some(h), w.0);
                match w.0 {
                    T_STATUS => {
                        let s = d.scale();
                        let (wd, ht) = d.size();
                        let r = R::new(0.0, ht - STATUS_H, wd, STATUS_H).px(s);
                        let _ = InvalidateRect(Some(h), Some(&r), false);
                    }
                    T_GHOST => {
                        d.save_ghost();
                    }
                    T_STYLE => d.restyle(true),
                    _ => {}
                }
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
    fn styles_and_types() {
        assert_eq!(font_style("Regular"), (400, false));
        assert_eq!(font_style("Bold Italic"), (700, true));
        assert_eq!(font_style("Semibold"), (600, false));
        assert!(is_supported(Path::new("a.TXT")) && is_markdown(Path::new("b.md")) && !is_supported(Path::new("c.rs")));
        assert_eq!(strip_block("## Title"), "Title");
        assert_eq!(strip_block("12. x"), "x");
        assert_eq!(strip_block("- [ ] y"), "y");
    }
}
