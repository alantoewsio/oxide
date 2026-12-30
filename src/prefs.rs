//! Oxide's own settings pages, Editor and File browsing: cards laid out like
//! the Settings page of the Windows text editor, shown inside the Settings
//! tab (term/page.rs), which has the menu. Every value lives in Oxide's own
//! settings file (settings.rs); nothing here reads or writes Windows
//! Explorer's settings.
use crate::gfx::*;
use crate::menu::{self, Item, Menu};
use crate::settings::{self as cfg};
use crate::window::App;
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::{Rc, Weak};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::Dialogs::*;
use windows::Win32::UI::Controls::*;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

const TEXT_ID: usize = 20;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Section {
    Editor,
    Browsing,
    TaskManager,
    About,
}

#[derive(Clone)]
enum Act {
    Toggle(&'static str),
    Choice(&'static str, Vec<(String, String)>),
    Radio(&'static str, &'static str),
    Expand(String),
    Run(fn(&'static App)),
}

enum Ctl {
    None,
    Toggle(&'static str),
    Choice(&'static str, Vec<(String, String)>),
    Button(&'static str, fn(&'static App)),
    Text,
    Sample,
}

struct Card {
    glyph: char,
    title: String,
    desc: String,
    ctl: Ctl,
    /// Radio buttons shown when the card is open.
    radios: Option<(&'static str, Vec<(&'static str, &'static str)>)>,
    kids: Vec<Card>,
}
fn card(glyph: char, title: &str, desc: &str, ctl: Ctl) -> Card {
    Card { glyph, title: title.into(), desc: desc.into(), ctl, radios: None, kids: vec![] }
}
fn radios(glyph: char, title: &str, desc: &str, key: &'static str, options: &[(&'static str, &'static str)]) -> Card {
    Card { radios: Some((key, options.to_vec())), ..card(glyph, title, desc, Ctl::None) }
}
fn toggle(title: &str, desc: &str, key: &'static str) -> Card {
    card('\0', title, desc, Ctl::Toggle(key))
}
/// A File Explorer option Oxide keeps but can't apply to Explorer's own view.
const STORED: &str = "Kept for Oxide; the hosted file view doesn't use it yet";

enum Block {
    Head(&'static str),
    Card(Card),
    /// Oxide's icon, name and version.
    Banner,
}

const BANNER_H: f32 = 76.0;

struct Spot {
    r: R,
    act: Act,
}

pub struct Prefs {
    app: &'static App,
    hwnd: Cell<HWND>,
    text: Cell<HWND>,
    pub section: Cell<Section>,
    open: RefCell<HashSet<String>>,
    scroll: Cell<f32>,
    height: Cell<f32>,
    spots: RefCell<Vec<Spot>>,
    hot: Cell<Option<usize>>,
    fonts: RefCell<Vec<String>>,
}

thread_local! {
    static ALL: RefCell<Vec<Weak<Prefs>>> = const { RefCell::new(vec![]) };
    static CLASS: Cell<bool> = const { Cell::new(false) };
}
fn of(h: HWND) -> Option<Rc<Prefs>> {
    ALL.with(|a| a.borrow().iter().filter_map(Weak::upgrade).find(|p| p.hwnd.get() == h || p.text.get() == h))
}
pub fn all() -> Vec<Rc<Prefs>> {
    ALL.with(|a| a.borrow().iter().filter_map(Weak::upgrade).collect())
}

impl Prefs {
    pub fn new(app: &'static App, section: Section) -> Rc<Prefs> {
        let p = Rc::new(Prefs {
            app,
            hwnd: Cell::default(),
            text: Cell::default(),
            section: Cell::new(section),
            open: Default::default(),
            scroll: Cell::new(0.0),
            height: Cell::new(0.0),
            spots: Default::default(),
            hot: Cell::new(None),
            fonts: Default::default(),
        });
        ALL.with(|a| a.borrow_mut().push(Rc::downgrade(&p)));
        p
    }
    pub fn hwnd(&self) -> HWND {
        self.hwnd.get()
    }
    pub fn ensure(&self, parent: HWND, rc: RECT) -> Result<()> {
        if !self.hwnd().is_invalid() {
            return Ok(());
        }
        unsafe {
            let inst = GetModuleHandleW(None)?;
            if !CLASS.get() {
                let wc = WNDCLASSEXW {
                    cbSize: size_of::<WNDCLASSEXW>() as u32,
                    lpfnWndProc: Some(proc),
                    hInstance: inst.into(),
                    hCursor: LoadCursorW(None, IDC_ARROW)?,
                    lpszClassName: w!("OxidePrefs"),
                    ..Default::default()
                };
                RegisterClassExW(&wc);
                CLASS.set(true);
            }
            let h = CreateWindowExW(
                Default::default(),
                w!("OxidePrefs"),
                None,
                WS_CHILD | WS_CLIPCHILDREN,
                rc.left,
                rc.top,
                rc.right - rc.left,
                rc.bottom - rc.top,
                Some(parent),
                None,
                Some(inst.into()),
                None,
            )?;
            self.hwnd.set(h);
            let e = CreateWindowExW(Default::default(), w!("EDIT"), None, WS_CHILD | WINDOW_STYLE(ES_AUTOHSCROLL as u32), 0, 0, 10, 10, Some(h), Some(HMENU(TEXT_ID as _)), Some(inst.into()), None)?;
            self.text.set(e);
            let _ = SetWindowSubclass(e, Some(text_proc), 1, 0);
        }
        self.apply_theme();
        Ok(())
    }
    pub fn destroy(&self) {
        let h = self.hwnd.replace(HWND::default());
        if !h.is_invalid() {
            unsafe {
                let _ = DestroyWindow(h);
            }
        }
        self.text.set(HWND::default());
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
            if GetFocus() != self.text.get() {
                let _ = SetFocus(Some(self.hwnd()));
            }
        }
    }
    pub fn select(&self, s: Section) {
        self.section.set(s);
        self.scroll.set(0.0);
        self.refresh();
    }
    /// Called after any setting changed, here or in another window.
    pub fn refresh(&self) {
        let e = self.text.get();
        if !e.is_invalid() && unsafe { GetFocus() } != e {
            unsafe {
                let _ = SetWindowTextW(e, &HSTRING::from(cfg::get(cfg::SEARCH_CUSTOM)));
            }
        }
        self.layout_text();
        self.repaint();
    }
    pub fn apply_theme(&self) {
        let t = self.app.theme.get();
        let e = self.text.get();
        t.apply_control(e);
        unsafe {
            SendMessageW(e, WM_SETFONT, Some(WPARAM(self.app.ui_font().0 as usize)), Some(LPARAM(1)));
            let _ = SetWindowTextW(e, &HSTRING::from(cfg::get(cfg::SEARCH_CUSTOM)));
        }
        self.refresh();
    }
    fn repaint(&self) {
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd()), None, false);
        }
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

    // ----- content -----

    fn fonts(&self) -> Vec<String> {
        if self.fonts.borrow().is_empty() {
            *self.fonts.borrow_mut() = installed_fonts();
        }
        self.fonts.borrow().clone()
    }
    fn blocks(&self) -> Vec<Block> {
        match self.section.get() {
            Section::Editor => self.editor(),
            Section::Browsing => browsing(),
            Section::TaskManager => task_manager(),
            Section::About => about(),
        }
    }
    fn editor(&self) -> Vec<Block> {
        let installed = self.fonts();
        let mut families: Vec<String> = [
            "Consolas", "Cascadia Code", "Cascadia Mono", "Courier New", "Lucida Console", "Segoe UI", "Arial", "Calibri", "Cambria", "Georgia", "Tahoma",
            "Times New Roman", "Verdana",
        ]
        .iter()
        .map(|s| s.to_string())
        .filter(|f| installed.iter().any(|i| i.eq_ignore_ascii_case(f)))
        .collect();
        let cur = cfg::get(cfg::FONT);
        if !families.iter().any(|f| f.eq_ignore_ascii_case(&cur)) {
            families.insert(0, cur);
        }
        let pairs = |v: &[&str]| v.iter().map(|s| (s.to_string(), s.to_string())).collect::<Vec<_>>();
        let sizes: Vec<String> = [8, 9, 10, 11, 12, 14, 16, 18, 20, 22, 24, 26, 28, 36, 48, 72].iter().map(|n| n.to_string()).collect();
        let mut font = card('\u{E8D2}', "Font", "", Ctl::None);
        font.kids = vec![
            card('\0', "Family", "", Ctl::Choice(cfg::FONT, families.iter().map(|f| (f.clone(), f.clone())).collect())),
            card('\0', "Style", "", Ctl::Choice(cfg::STYLE, pairs(&["Regular", "Italic", "Bold", "Bold Italic", "Light", "Semibold"]))),
            card('\0', "Size", "", Ctl::Choice(cfg::SIZE, sizes.iter().map(|s| (s.clone(), s.clone())).collect())),
            card('\0', "More fonts", "Pick any installed font", Ctl::Button("Choose font", choose_font)),
            card('\0', "", "", Ctl::Sample),
        ];
        let mut spell = card('\u{F87B}', "Spell check", "Underline misspelled words", Ctl::Toggle(cfg::SPELL));
        spell.kids = cfg::SPELL_TYPES.iter().map(|(k, label, _)| toggle(label, "", k)).collect();
        let engines = vec![
            ("duckduckgo".to_string(), "DuckDuckGo".to_string()),
            ("google".into(), "Google".into()),
            ("bing".into(), "Bing".into()),
            ("brave".into(), "Brave Search".into()),
            ("startpage".into(), "Startpage".into()),
            ("ecosia".into(), "Ecosia".into()),
            ("custom".into(), "Custom address".into()),
        ];
        let mut v = vec![
            Block::Head("Appearance"),
            theme_card(),
            Block::Head("Text formatting"),
            Block::Card(font),
            Block::Card(card('\u{E751}', "Word wrap", "Fit text within window by default", Ctl::Toggle(cfg::WRAP))),
            Block::Card(card('\u{E8D2}', "Formatting", "Show Markdown files with headings, bold, lists and links formatted", Ctl::Toggle(cfg::FORMATTING))),
            Block::Card(card('\u{E9F5}', "Status bar", "Show line, column, characters and encoding below the text", Ctl::Toggle(cfg::STATUS_BAR))),
            Block::Head("Opening files"),
            Block::Card(radios(
                '\u{E8E5}',
                "Opening files",
                "Choose where your files are opened",
                cfg::OPEN,
                &[("tab", "Open in a new tab"), ("window", "Open in a new window")],
            )),
            Block::Card(radios(
                '\u{E768}',
                "When Oxide starts",
                "Unsaved changes always come back, whatever you choose",
                cfg::STARTUP,
                &[("continue", "Reopen everything"), ("new", "Start fresh, but still reopen unsaved changes")],
            )),
            Block::Card(card('\u{E81C}', "Recent files", "Show recently opened files in the File menu", Ctl::Toggle(cfg::RECENT))),
            Block::Card(card(
                '\u{E7AC}',
                "Default app",
                &format!("Make Oxide the app that opens text and Markdown files. {}", crate::assoc::default_status()),
                Ctl::Button("Choose default apps", |_| crate::assoc::open_default_apps()),
            )),
            Block::Head("Spelling"),
            Block::Card(spell),
            Block::Card(card('\u{E8FB}', "Autocorrect", "Typos are automatically corrected when spell check is turned on", Ctl::Toggle(cfg::AUTOCORRECT))),
            Block::Head("Web search"),
            Block::Card(card(
                '\u{E721}',
                "Search the web",
                "Used by Search the web and Define in the Edit menu",
                Ctl::Choice(
                    cfg::SEARCH_MODE,
                    vec![("browser".into(), "Use my default browser's search engine".into()), ("engine".into(), "Always use the search engine below".into())],
                ),
            )),
            Block::Card(card('\u{E774}', "Search engine", "Used when the browser's own engine can't be reached", Ctl::Choice(cfg::SEARCH_ENGINE, engines))),
        ];
        if cfg::is(cfg::SEARCH_ENGINE, "custom") {
            v.push(Block::Card(card('\u{E71B}', "Custom search address", "%s stands for the words searched for", Ctl::Text)));
        }
        v.extend([
            Block::Head("Reset"),
            Block::Card(card('\u{E777}', "Restore defaults", "Put every Editor setting back as it was", Ctl::Button("Restore", |_| cfg::restore(&["app.", "editor.", "search.mode", "search.engine", "search.custom"])))),
        ]);
        v
    }

    // ----- layout -----

    /// Lays out the page; when `p` is given, paints it too.
    fn walk(&self, p: Option<&Painter>) -> Vec<Spot> {
        let (w, h) = self.size();
        let t = self.app.theme.get();
        let mut spots = vec![];
        let (bg, card_bg, _) = crate::term::page::colors(&t);
        if let Some(p) = p {
            p.fill(R::new(0.0, 0.0, w, h), bg);
        }
        let x0 = 24.0;
        let cw = (w - x0 - 32.0).clamp(300.0, 1000.0);
        let mut y = 20.0 - self.scroll.get();
        let title = match self.section.get() {
            Section::Editor => "Editor",
            Section::Browsing => "File browsing",
            Section::TaskManager => "Task Manager",
            Section::About => "About",
        };
        if let Some(p) = p {
            p.text(title, R::new(x0, y, cw, 40.0), Font::Title, t.text, false);
        }
        y += 56.0;
        let open = self.open.borrow().clone();
        for b in self.blocks() {
            match b {
                Block::Banner => {
                    if let Some(p) = p {
                        if let Some(i) = crate::window::own_icon_at(crate::window::ICON_OXIDE, 128) {
                            p.image(&i, R::new(x0, y, 64.0, 64.0), 1.0);
                        }
                        p.text("Oxide", R::new(x0 + 84.0, y + 4.0, cw - 84.0, 32.0), Font::Subtitle, t.text, false);
                        p.text(&format!("Version {}. File explorer, text editor and terminal for Windows 11.", crate::update::VERSION), R::new(x0 + 84.0, y + 34.0, cw - 84.0, 22.0), Font::Body, t.dim, false);
                    }
                    y += BANNER_H;
                }
                Block::Head(s) => {
                    y += 14.0;
                    if let Some(p) = p {
                        p.text(s, R::new(x0, y, cw, 28.0), Font::Bold, t.text, false);
                    }
                    y += 32.0;
                }
                Block::Card(c) => {
                    let expandable = c.radios.is_some() || !c.kids.is_empty();
                    let is_open = expandable && open.contains(&c.title);
                    let h = if c.desc.is_empty() { 52.0 } else { 68.0 };
                    let r = R::new(x0, y, cw, h);
                    let kid_h: f32 = if is_open { c.radios.as_ref().map_or(0.0, |r| r.1.len() as f32 * 44.0 + 12.0) + c.kids.iter().map(|k| if k.desc.is_empty() { 52.0 } else { 64.0 }).sum::<f32>() } else { 0.0 };
                    if let Some(p) = p {
                        p.round(R::new(r.x, r.y, r.w, r.h + kid_h), 6.0, card_bg);
                        p.outline(R::new(r.x, r.y, r.w, r.h + kid_h), 6.0, t.line, 1.0);
                        if expandable && self.hot.get() == Some(spots.len()) {
                            p.round(r, 6.0, t.hover);
                        }
                        self.draw_card(p, &c, r, &t, is_open, expandable);
                    }
                    if expandable {
                        spots.push(Spot { r, act: Act::Expand(c.title.clone()) });
                    }
                    self.control_spot(&c.ctl, r, &mut spots, p, &t);
                    y += h;
                    if is_open {
                        if let Some((key, opts)) = &c.radios {
                            y += 6.0;
                            for (v, label) in opts {
                                let rr = R::new(x0 + 1.0, y, cw - 2.0, 44.0);
                                if let Some(p) = p {
                                    if self.hot.get() == Some(spots.len()) {
                                        p.fill(rr, t.hover);
                                    }
                                    radio(p, &t, R::new(x0 + 56.0, y + 12.0, 20.0, 20.0), cfg::is(key, v));
                                    p.text(label, R::new(x0 + 88.0, y, cw - 100.0, 44.0), Font::Body, t.text, false);
                                }
                                spots.push(Spot { r: rr, act: Act::Radio(key, v) });
                                y += 44.0;
                            }
                            y += 6.0;
                        }
                        for k in &c.kids {
                            let kh = if k.desc.is_empty() { 52.0 } else { 64.0 };
                            let kr = R::new(x0, y, cw, kh);
                            if let Some(p) = p {
                                p.fill(R::new(x0 + 1.0, y, cw - 2.0, 1.0), t.line);
                                if let Ctl::Sample = k.ctl {
                                    let (weight, italic) = style_of(&cfg::get(cfg::STYLE));
                                    let size: f32 = cfg::get(cfg::SIZE).parse().unwrap_or(11.0);
                                    p.text_in(
                                        "The quick brown fox jumps over the lazy dog.",
                                        R::new(x0 + 56.0, y, cw - 72.0, kh),
                                        &cfg::get(cfg::FONT),
                                        (size * 96.0 / 72.0).min(40.0),
                                        weight,
                                        italic,
                                        t.text,
                                    );
                                } else {
                                    p.text(&k.title, R::new(x0 + 56.0, y + if k.desc.is_empty() { 0.0 } else { 10.0 }, cw / 2.0, if k.desc.is_empty() { kh } else { 22.0 }), Font::Body, t.text, false);
                                    if !k.desc.is_empty() {
                                        p.text(&k.desc, R::new(x0 + 56.0, y + 32.0, cw / 2.0, 20.0), Font::Small, t.dim, false);
                                    }
                                }
                            }
                            self.control_spot(&k.ctl, kr, &mut spots, p, &t);
                            y += kh;
                        }
                    }
                    y += 4.0;
                }
            }
        }
        self.height.set(y + self.scroll.get() + 40.0);
        if let Some(p) = p {
            let total = self.height.get();
            if total > h {
                let bar = (h * h / total).max(30.0);
                let at = self.scroll.get() / (total - h) * (h - bar);
                p.round(R::new(w - 6.0, at, 3.0, bar), 1.5, t.disabled);
            }
        }
        spots
    }
    fn draw_card(&self, p: &Painter, c: &Card, r: R, t: &crate::theme::Theme, open: bool, expandable: bool) {
        if c.glyph != '\0' {
            p.glyph(c.glyph, R::new(r.x + 16.0, r.y, 24.0, r.h), t.text);
        }
        let right = self.control_width(&c.ctl) + if expandable { 48.0 } else { 16.0 };
        let tw = r.w - 56.0 - right - 8.0;
        if c.desc.is_empty() {
            p.text(&c.title, R::new(r.x + 56.0, r.y, tw, r.h), Font::Body, t.text, false);
        } else {
            p.text(&c.title, R::new(r.x + 56.0, r.y + 12.0, tw, 22.0), Font::Body, t.text, false);
            p.text(&c.desc, R::new(r.x + 56.0, r.y + 34.0, tw, 20.0), Font::Small, t.dim, false);
        }
        if expandable {
            let g = if open { '\u{E70E}' } else { '\u{E70D}' };
            p.glyph_small(g, R::new(r.x + r.w - 40.0, r.y, 24.0, r.h), t.text);
            if let Some((key, opts)) = &c.radios
                && !open
            {
                let cur = cfg::get(key);
                let label = opts.iter().find(|o| o.0 == cur).map_or("", |o| o.1);
                let lw = self.app.gfx.text_width(label, Font::Body) + 8.0;
                p.text(label, R::new(r.x + r.w - 48.0 - lw, r.y, lw, r.h), Font::Body, t.dim, false);
            }
        }
    }
    fn control_width(&self, c: &Ctl) -> f32 {
        match c {
            Ctl::Toggle(_) => 90.0,
            Ctl::Choice(..) => 240.0,
            Ctl::Button(label, _) => self.app.gfx.text_width(label, Font::Body) + 32.0,
            Ctl::Text => 360.0,
            _ => 0.0,
        }
    }
    fn control_spot(&self, c: &Ctl, row: R, spots: &mut Vec<Spot>, p: Option<&Painter>, t: &crate::theme::Theme) {
        let cw = self.control_width(c);
        let x = row.x + row.w - 16.0 - cw;
        let r = R::new(x, row.y + (row.h - 32.0) / 2.0, cw, 32.0);
        let hot = self.hot.get() == Some(spots.len());
        match c {
            Ctl::Toggle(key) => {
                let on = cfg::on(key);
                if let Some(p) = p {
                    p.text(if on { "On" } else { "Off" }, R::new(r.x, r.y, 40.0, 32.0), Font::Body, t.text, false);
                    let k = R::new(r.x + 50.0, r.y + 6.0, 40.0, 20.0);
                    if on {
                        p.round(k, 10.0, t.accent);
                        p.round(R::new(k.x + 23.0, k.y + 3.0, 14.0, 14.0), 7.0, if t.dark { C(0xff000000) } else { C(0xffffffff) });
                    } else {
                        if hot {
                            p.round(k, 10.0, t.hover);
                        }
                        p.outline(R::new(k.x + 0.5, k.y + 0.5, k.w - 1.0, k.h - 1.0), 9.5, t.dim, 1.0);
                        p.round(R::new(k.x + 4.0, k.y + 5.0, 10.0, 10.0), 5.0, t.dim);
                    }
                }
                spots.push(Spot { r, act: Act::Toggle(key) });
            }
            Ctl::Choice(key, opts) => {
                if let Some(p) = p {
                    p.round(r, 4.0, if hot { t.press } else { t.field });
                    p.outline(r, 4.0, t.line, 1.0);
                    let cur = cfg::get(key);
                    let label = opts.iter().find(|o| o.0 == cur).map_or(cur.as_str(), |o| o.1.as_str());
                    p.text(label, R::new(r.x + 12.0, r.y, r.w - 40.0, r.h), Font::Body, t.text, false);
                    p.glyph_small('\u{E70D}', R::new(r.x + r.w - 28.0, r.y, 20.0, r.h), t.dim);
                }
                spots.push(Spot { r, act: Act::Choice(key, opts.clone()) });
            }
            Ctl::Button(label, f) => {
                if let Some(p) = p {
                    p.round(r, 4.0, if hot { t.press } else { t.field });
                    p.outline(r, 4.0, t.line, 1.0);
                    p.text(label, r, Font::Body, t.text, true);
                }
                spots.push(Spot { r, act: Act::Run(*f) });
            }
            Ctl::Text => {
                if let Some(p) = p {
                    p.round(r, 4.0, t.field);
                    p.outline(r, 4.0, t.line, 1.0);
                }
            }
            _ => {}
        }
    }
    /// The one text box on the page follows its card when scrolled.
    fn layout_text(&self) {
        let e = self.text.get();
        if e.is_invalid() {
            return;
        }
        let (w, _) = self.size();
        let x0 = 24.0;
        let cw = (w - x0 - 32.0).clamp(300.0, 1000.0);
        let mut y = 20.0 - self.scroll.get() + 56.0;
        let open = self.open.borrow().clone();
        let mut found = None;
        for b in self.blocks() {
            match b {
                Block::Head(_) => y += 46.0,
                Block::Banner => y += BANNER_H,
                Block::Card(c) => {
                    let h = if c.desc.is_empty() { 52.0 } else { 68.0 };
                    if let Ctl::Text = c.ctl {
                        found = Some(R::new(x0 + cw - 16.0 - 360.0 + 10.0, y + (h - 32.0) / 2.0 + 7.0, 340.0, 18.0));
                    }
                    y += h;
                    if (c.radios.is_some() || !c.kids.is_empty()) && open.contains(&c.title) {
                        y += c.radios.as_ref().map_or(0.0, |r| r.1.len() as f32 * 44.0 + 12.0);
                        y += c.kids.iter().map(|k| if k.desc.is_empty() { 52.0 } else { 64.0 }).sum::<f32>();
                    }
                    y += 4.0;
                }
            }
        }
        unsafe {
            match found {
                Some(r) => {
                    let p = r.px(self.scale());
                    let _ = MoveWindow(e, p.left, p.top, p.right - p.left, p.bottom - p.top, true);
                    let _ = ShowWindow(e, SW_SHOW);
                }
                None => {
                    let _ = ShowWindow(e, SW_HIDE);
                }
            }
        }
    }
    fn scroll_by(&self, d: f32) {
        let (_, h) = self.size();
        let max = (self.height.get() - h).max(0.0);
        self.scroll.set((self.scroll.get() + d).clamp(0.0, max));
        self.layout_text();
        self.repaint();
    }

    fn hit(&self, x: f32, y: f32) -> Option<usize> {
        // Controls are added after the card they sit on, so the last match wins.
        self.spots.borrow().iter().rposition(|s| s.r.has(x, y))
    }
    fn press(&self, i: usize) {
        let Some(act) = self.spots.borrow().get(i).map(|s| s.act.clone()) else { return };
        match act {
            Act::Toggle(k) => cfg::set_bool(k, !cfg::on(k)),
            Act::Radio(k, v) => cfg::set(k, v),
            Act::Expand(id) => {
                let mut o = self.open.borrow_mut();
                if !o.remove(&id) {
                    o.insert(id);
                }
                drop(o);
                self.refresh();
            }
            Act::Run(f) => f(self.app),
            Act::Choice(k, opts) => {
                let r = self.spots.borrow()[i].r.px(self.scale());
                let mut pts = [POINT { x: r.left, y: r.bottom }, POINT { x: r.right, y: r.bottom }];
                unsafe {
                    MapWindowPoints(Some(self.hwnd()), None, &mut pts);
                }
                let cur = cfg::get(k);
                let items = opts.into_iter().map(|(v, label)| { let on = cur == v; Item::new(label, '\0', move || cfg::set(k, &v)).radio(on) }).collect();
                let under = Some(RECT { left: pts[0].x, top: pts[0].y - (r.bottom - r.top), right: pts[1].x, bottom: pts[1].y });
                let min_width = (r.right - r.left) as f32 / self.scale();
                menu::show(&self.app.gfx, self.app.theme.get(), self.app.hwnd(), Menu { items, under, min_width, ..Default::default() }, pts[0], false);
            }
        }
        self.refresh();
    }
}

/// The theme of all of Oxide, on each page whose original app has one.
fn theme_card() -> Block {
    Block::Card(radios(
        '\u{E790}',
        "App theme",
        "Select which app theme to display",
        cfg::THEME,
        &[("light", "Light"), ("dark", "Dark"), ("system", "Use system setting")],
    ))
}
fn about() -> Vec<Block> {
    let (head, text) = crate::update::status();
    let new = crate::update::available().is_some();
    let mut v = vec![Block::Banner, Block::Head("Updates"), Block::Card(card('\u{E895}', &head, &text, Ctl::Button("Check now", |_| crate::update::check_now())))];
    if new {
        v.push(Block::Card(card('\u{E896}', "Install the update", "Every Oxide window closes for it, and opens again as you left it", Ctl::Button("Update", |a| a.update_now()))));
    }
    v.push(Block::Card(card(
        '\u{E823}',
        "Check for updates automatically",
        if crate::update::installed() { "When Oxide starts, and once a day while it runs" } else { "This copy wasn't installed with the installer, so it checks only when you ask" },
        Ctl::Toggle(cfg::UPDATE_AUTO),
    )));
    v.extend([
        Block::Head("Links"),
        Block::Card(card('\u{E774}', "Oxide on GitHub", crate::update::PROJECT, Ctl::Button("Open", |a| crate::update::page::open(a, crate::update::PROJECT)))),
        Block::Card(card('\u{E8A5}', "Licence", "MIT licence, Copyright (c) 2026 Alan Toews", Ctl::Button("Open", |a| beside(a, "LICENSE.txt", "blob/master/LICENSE")))),
        Block::Card(card('\u{E8A5}', "Third-party notices", "The open-source software in Oxide, with its licences", Ctl::Button("Open", |a| beside(a, "THIRD-PARTY-NOTICES.txt", "releases")))),
    ]);
    v
}
/// A file the installer puts beside the program; other copies have it on GitHub.
fn beside(a: &'static App, name: &str, online: &str) {
    match std::env::current_exe().map(|e| e.with_file_name(name)) {
        Ok(p) if p.is_file() => a.open_doc(crate::doc::Spec { path: Some(p), ..Default::default() }, true),
        _ => crate::update::page::open(a, &format!("{}/{online}", crate::update::PROJECT)),
    }
}


/// Task Manager's settings page. Its theme is Oxide's own; the rest is kept
/// under `task.`.
fn task_manager() -> Vec<Block> {
    let mut window = card('\u{E737}', "Window management", "Specify default Task Manager window behavior", Ctl::None);
    window.kids = vec![
        toggle("Always on top", "While the Task Manager tab is in front", "task.ontop"),
        toggle("Minimize on use", "Minimize Oxide when Switch to is used", "task.minimize"),
        toggle("Hide when minimized", "Leave only an icon in the notification area", "task.hide"),
    ];
    let mut other = card('\u{E712}', "Other options", "", Ctl::None);
    other.kids = vec![
        toggle("Show full account name", "", "task.fullname"),
        toggle("Show history for all processes", "", "task.allhistory"),
        toggle("Ask me before applying Efficiency mode", "", "task.askeco"),
    ];
    let mut dump = card('\u{E9F5}', "Live kernel memory dump options", "Specify what a live kernel memory dump file contains", Ctl::None);
    dump.kids = vec![
        toggle("Abort if insufficient memory", "", "task.dump.abort"),
        toggle("Capture Hypervisor pages", "", "task.dump.hypervisor"),
    ];
    if cfg::on("task.dump.hypervisor") {
        dump.kids.push(toggle("Include nonessential hypervisor pages", "", "task.dump.nonessential"));
    }
    dump.kids.push(toggle("Capture user pages", "", "task.dump.user"));
    dump.kids.push(card('\0', "About live kernel memory dumps", "", Ctl::Button("Learn more", |a| {
        crate::context::run(a.hwnd(), "https://go.microsoft.com/fwlink/?linkid=2289845", "", None);
    })));
    let pages = crate::taskman::PAGES.iter().map(|p| (p.1.to_string(), p.2.to_string())).collect();
    let speeds = [("high", "High"), ("normal", "Normal"), ("low", "Low"), ("paused", "Paused")];
    vec![
        Block::Head("Appearance"),
        theme_card(),
        Block::Head("General"),
        Block::Card(card('\u{E80F}', "Default start page", "Specify which page is visible when launching Task Manager", Ctl::Choice("task.start", pages))),
        Block::Card(card(
            '\u{E916}',
            "Real time update speed",
            "Choose how often to update the system resource usage report",
            Ctl::Choice("task.speed", speeds.iter().map(|s| (s.0.into(), s.1.into())).collect()),
        )),
        Block::Card(window),
        Block::Card(other),
        Block::Head("Advanced options"),
        Block::Card(dump),
        Block::Head("Feedback"),
        Block::Card(card('\u{ED15}', "Give feedback", "Tell Microsoft about Windows' own Task Manager", Ctl::Button("Open Feedback Hub", |a| {
            crate::context::run(a.hwnd(), "feedback-hub:", "", None);
        }))),
        Block::Head("Reset"),
        Block::Card(card('\u{E777}', "Restore defaults", "Put every Task Manager setting back as it was, with its columns and views", Ctl::Button("Restore", |_| cfg::restore(&["task."])))),
    ]
}

fn browsing() -> Vec<Block> {
    let mut v = vec![
        Block::Head("General"),
        Block::Card(card(
            '\u{E80F}',
            "Open new windows and tabs to",
            "Where a new Oxide window or tab starts",
            Ctl::Choice("browse.start", vec![("home".into(), "Home".into()), ("thispc".into(), "This PC".into())]),
        )),
        Block::Card(radios(
            '\u{E8B7}',
            "Browse folders",
            "Where a folder opens when you open it",
            "browse.window",
            &[("same", "Open each folder in the same window"), ("new", "Open each folder in its own window")],
        )),
        Block::Card(radios(
            '\u{E7C9}',
            "Click items as follows",
            "Open items with one click or two",
            "browse.click",
            &[("single", "Single-click to open an item (point to select)"), ("double", "Double-click to open an item (single-click to select)")],
        )),
    ];
    if cfg::is("browse.click", "single") {
        v.push(Block::Card(radios(
            '\0',
            "Underline icon titles",
            STORED,
            "browse.underline",
            &[("always", "Underline icon titles consistent with my browser"), ("point", "Underline icon titles only when I point at them")],
        )));
    }
    v.extend([
        Block::Head("Privacy"),
        Block::Card(toggle("Show recently used files", STORED, "browse.recentfiles")),
        Block::Card(toggle("Show frequently used folders", STORED, "browse.frequent")),
        Block::Card(card('\u{E74D}', "Clear Oxide history", "Recently closed tabs and the editor's recent files", Ctl::Button("Clear", |_| crate::doc::clear_history()))),
        Block::Head("Folder views"),
        Block::Card(card(
            '\u{E8A9}',
            "Reset folders",
            "Forget the view, sort and columns Oxide remembered for each folder",
            Ctl::Button("Reset folders", |a| {
                let n: u32 = cfg::get(cfg::BAG).parse().unwrap_or(0);
                cfg::set(cfg::BAG, &(n + 1).to_string());
                a.reload_folders();
            }),
        )),
        Block::Head("Files and folders"),
    ]);
    let applied = "";
    for (title, key, desc) in [
        ("Always show icons, never thumbnails", "view.iconsonly", STORED),
        ("Decrease space between items (compact view)", "view.compact", STORED),
        ("Display file icon on thumbnails", "view.thumbicon", STORED),
        ("Display file size information in folder tips", "view.tipsize", STORED),
        ("Display the full path in the title bar", "view.fullpath", applied),
    ] {
        v.push(Block::Card(toggle(title, desc, key)));
    }
    v.push(Block::Card(radios(
        '\0',
        "Hidden files and folders",
        "",
        "view.hidden",
        &[("hide", "Don't show hidden files, folders, or drives"), ("show", "Show hidden files, folders, and drives")],
    )));
    for (title, key, desc) in [
        ("Hide empty drives", "view.hideempty", STORED),
        ("Hide extensions for known file types", "view.hideext", STORED),
        ("Hide folder merge conflicts", "view.hidemerge", STORED),
        ("Hide protected operating system files", "view.hideprotected", applied),
        ("Launch folder windows in a separate process", "view.separate", "Oxide always opens each window in its own process"),
        ("Restore previous folder windows at logon", "view.restore", STORED),
        ("Show drive letters", "view.letters", STORED),
        ("Show encrypted or compressed NTFS files in color", "view.ntfscolor", STORED),
        ("Show pop-up description for folder and desktop items", "view.popup", STORED),
        ("Show preview handlers in preview pane", "view.previewhandlers", STORED),
        ("Show status bar", "view.statusbar", STORED),
        ("Show sync provider notifications", "view.syncnotify", STORED),
        ("Use check boxes to select items", "view.checkboxes", applied),
        ("Use Sharing Wizard", "view.sharingwizard", STORED),
    ] {
        v.push(Block::Card(toggle(title, desc, key)));
    }
    v.push(Block::Card(radios(
        '\0',
        "When typing into list view",
        STORED,
        "view.typing",
        &[("search", "Automatically type into the Search Box"), ("select", "Select the typed item in the view")],
    )));
    v.push(Block::Head("Navigation pane"));
    for (title, key) in [
        ("Always show availability status", "nav.availability"),
        ("Expand to open folder", "nav.expand"),
        ("Show all folders", "nav.allfolders"),
        ("Show libraries", "nav.libraries"),
        ("Show Network", "nav.network"),
        ("Show This PC", "nav.thispc"),
    ] {
        v.push(Block::Card(toggle(title, STORED, key)));
    }
    v.push(Block::Head("Search"));
    for (title, key) in [
        ("Don't use the index when searching in file folders for system files", "search.noindex"),
        ("Include system directories", "search.sysdirs"),
        ("Include compressed files (ZIP, CAB...)", "search.compressed"),
        ("Always search file names and contents", "search.contents"),
    ] {
        v.push(Block::Card(toggle(title, STORED, key)));
    }
    v.push(Block::Head("Defaults"));
    v.push(Block::Card(card(
        '\u{E777}',
        "Restore defaults",
        "Put every File browsing setting back as it was",
        Ctl::Button("Restore", |a| {
            cfg::restore(&["browse.start", "browse.window", "browse.click", "browse.underline", "browse.recent", "browse.frequent", "view.", "nav.", "search.noindex", "search.sysdirs", "search.compressed", "search.contents"]);
            a.reload_folders();
        }),
    )));
    v
}

fn radio(p: &Painter, t: &crate::theme::Theme, r: R, on: bool) {
    if on {
        p.round(r, r.w / 2.0, t.accent);
        p.round(R::new(r.x + 5.0, r.y + 5.0, r.w - 10.0, r.h - 10.0), (r.w - 10.0) / 2.0, if t.dark { C(0xff000000) } else { C(0xffffffff) });
    } else {
        p.outline(R::new(r.x + 0.5, r.y + 0.5, r.w - 1.0, r.h - 1.0), r.w / 2.0 - 0.5, t.dim, 1.0);
    }
}

pub fn style_of(s: &str) -> (u16, bool) {
    let l = s.to_ascii_lowercase().replace(' ', "");
    let weight = if l.contains("semibold") {
        600
    } else if l.contains("bold") {
        700
    } else if l.contains("light") {
        300
    } else {
        400
    };
    (weight, l.contains("italic"))
}

fn installed_fonts() -> Vec<String> {
    unsafe extern "system" fn each(lf: *const LOGFONTW, _: *const TEXTMETRICW, _: u32, l: LPARAM) -> i32 {
        unsafe {
            let v = &mut *(l.0 as *mut Vec<String>);
            let f = &(*lf).lfFaceName;
            let n = f.iter().position(|c| *c == 0).unwrap_or(f.len());
            let name = String::from_utf16_lossy(&f[..n]);
            if !name.starts_with('@') && !v.contains(&name) {
                v.push(name);
            }
        }
        1
    }
    let mut v: Vec<String> = vec![];
    unsafe {
        let dc = GetDC(None);
        let lf = LOGFONTW { lfCharSet: DEFAULT_CHARSET, ..Default::default() };
        EnumFontFamiliesExW(dc, &lf, Some(each), LPARAM(&mut v as *mut _ as isize), 0);
        ReleaseDC(None, dc);
    }
    v
}

/// The system font dialog, for fonts the short list leaves out.
fn choose_font(a: &'static App) {
    unsafe {
        let mut lf = LOGFONTW::default();
        let face: Vec<u16> = cfg::get(cfg::FONT).encode_utf16().take(31).collect();
        lf.lfFaceName[..face.len()].copy_from_slice(&face);
        let (weight, italic) = style_of(&cfg::get(cfg::STYLE));
        lf.lfWeight = weight as i32;
        lf.lfItalic = italic as u8;
        let size: f32 = cfg::get(cfg::SIZE).parse().unwrap_or(11.0);
        let dc = GetDC(None);
        lf.lfHeight = -(size * GetDeviceCaps(Some(dc), LOGPIXELSY) as f32 / 72.0).round() as i32;
        ReleaseDC(None, dc);
        let mut cf = CHOOSEFONTW {
            lStructSize: size_of::<CHOOSEFONTW>() as u32,
            hwndOwner: a.hwnd(),
            lpLogFont: &mut lf,
            Flags: CF_SCREENFONTS | CF_INITTOLOGFONTSTRUCT | CF_NOVERTFONTS,
            ..Default::default()
        };
        if ChooseFontW(&mut cf).as_bool() {
            let n = lf.lfFaceName.iter().position(|c| *c == 0).unwrap_or(32);
            cfg::set_quietly(cfg::FONT, &String::from_utf16_lossy(&lf.lfFaceName[..n]));
            cfg::set_quietly(cfg::SIZE, &((cf.iPointSize as f32 / 10.0).round() as i32).max(1).to_string());
            let style = match (lf.lfWeight >= 600, lf.lfItalic != 0) {
                (true, true) => "Bold Italic",
                (true, false) => "Bold",
                (false, true) => "Italic",
                _ => "Regular",
            };
            cfg::set(cfg::STYLE, style);
        }
    }
}

unsafe extern "system" fn text_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM, _: usize, _: usize) -> LRESULT {
    unsafe {
        if m == WM_KILLFOCUS || (m == WM_KEYDOWN && w.0 == VK_RETURN.0 as usize) {
            let mut b = vec![0u16; GetWindowTextLengthW(h) as usize + 1];
            let n = GetWindowTextW(h, &mut b) as usize;
            let v = String::from_utf16_lossy(&b[..n]);
            if v != cfg::get(cfg::SEARCH_CUSTOM) {
                cfg::set(cfg::SEARCH_CUSTOM, v.trim());
            }
        }
        if m == WM_NCDESTROY {
            let _ = RemoveWindowSubclass(h, Some(text_proc), 1);
        }
        DefSubclassProc(h, m, w, l)
    }
}

unsafe extern "system" fn proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        let Some(p) = of(h) else { return DefWindowProcW(h, m, w, l) };
        let pos = |l: LPARAM| {
            let s = p.scale();
            ((l.0 & 0xffff) as i16 as f32 / s, (l.0 >> 16 & 0xffff) as i16 as f32 / s)
        };
        match m {
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(h, &mut ps);
                let (w, ht) = p.size();
                let mut spots = vec![];
                let _ = p.app.gfx.paint(dc, R::new(0.0, 0.0, w, ht), p.scale(), |g| spots = p.walk(Some(g)));
                *p.spots.borrow_mut() = spots;
                let _ = EndPaint(h, &ps);
            }
            WM_ERASEBKGND => return LRESULT(1),
            WM_SIZE => {
                p.scroll_by(0.0);
            }
            WM_MOUSEWHEEL => {
                let d = (w.0 >> 16) as i16 as f32;
                p.scroll_by(-d / 120.0 * 80.0);
            }
            WM_KEYDOWN => {
                let (_, ht) = p.size();
                match VIRTUAL_KEY(w.0 as u16) {
                    VK_DOWN => p.scroll_by(40.0),
                    VK_UP => p.scroll_by(-40.0),
                    VK_NEXT => p.scroll_by(ht - 40.0),
                    VK_PRIOR => p.scroll_by(-(ht - 40.0)),
                    VK_HOME => p.scroll_by(-1e9),
                    VK_END => p.scroll_by(1e9),
                    _ => return DefWindowProcW(h, m, w, l),
                }
            }
            WM_MOUSEMOVE => {
                let mut tme = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: h, dwHoverTime: 0 };
                let _ = TrackMouseEvent(&mut tme);
                let (x, y) = pos(l);
                let hit = p.hit(x, y);
                if hit != p.hot.get() {
                    p.hot.set(hit);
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
                let (x, y) = pos(l);
                if let Some(i) = p.hit(x, y) {
                    p.press(i);
                }
            }
            WM_CTLCOLOREDIT => {
                let t = p.app.theme.get();
                let dc = HDC(w.0 as _);
                SetTextColor(dc, t.text.colorref());
                SetBkColor(dc, t.field.colorref());
                return LRESULT(p.app.field_brush().0 as isize);
            }
            WM_GETDLGCODE => return LRESULT(DLGC_WANTARROWS as isize),
            _ => return DefWindowProcW(h, m, w, l),
        }
        LRESULT(0)
    }
}
