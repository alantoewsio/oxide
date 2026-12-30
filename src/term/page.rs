//! The Settings tab: its menu, Oxide's own pages (Editor, File browsing and
//! Task Manager,
//! drawn by prefs.rs inside this window), Windows Terminal's settings pages
//! (Startup, Interaction, Color schemes, Actions, Profiles), and a page that
//! installs and updates PowerShell. Terminal values are shown as the terminal
//! uses them; changes go to Oxide's layer (term/config.rs).
use crate::gfx::*;
use crate::menu::{self, Item, Menu};
use crate::prefs::{Prefs, Section};
use crate::term::config::{self, Profile, SCHEME_KEYS, Scope, Settings, color, color_text};
use crate::settings as cfg;
use crate::term::handoff::reg::{self, Status};
use crate::term::{Spec, pwsh};
use crate::theme::Theme;
use crate::window::App;
use serde_json::Value;
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::*;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

const NAV_W: f32 = 280.0;
const WM_PWSH: u32 = WM_APP + 41;

#[derive(Clone, Debug, PartialEq)]
pub enum Pg {
    Editor,
    Browsing,
    TaskManager,
    Startup,
    Interaction,
    Schemes,
    Scheme(String),
    Actions,
    Defaults,
    Profile(String),
    PowerShell,
    About,
}
impl Pg {
    pub fn parse(s: &str) -> Pg {
        match s {
            "browsing" => Pg::Browsing,
            "taskmgr" => Pg::TaskManager,
            "startup" => Pg::Startup,
            "interaction" => Pg::Interaction,
            "schemes" => Pg::Schemes,
            "actions" => Pg::Actions,
            "defaults" => Pg::Defaults,
            "powershell" => Pg::PowerShell,
            "about" => Pg::About,
            s if s.starts_with('{') => Pg::Profile(s.to_string()),
            _ => Pg::Editor,
        }
    }
    /// The page of Oxide's own settings (prefs.rs) it is, if any.
    fn section(&self) -> Option<Section> {
        match self {
            Pg::Editor => Some(Section::Editor),
            Pg::Browsing => Some(Section::Browsing),
            Pg::TaskManager => Some(Section::TaskManager),
            Pg::About => Some(Section::About),
            _ => None,
        }
    }
}

type Act = Rc<dyn Fn()>;
type Setter = Rc<dyn Fn(String)>;

enum Kind {
    Header,
    Note,
    Toggle { on: bool, set: Rc<dyn Fn(bool)> },
    Choice { shown: String, items: Rc<dyn Fn() -> Vec<Item>> },
    Text { value: String, set: Rc<dyn Fn(String)> },
    Button { text: String, enabled: bool, act: Act },
    Scheme { colors: Vec<u32> },
    Keys { keys: String },
}
struct Row {
    label: String,
    help: String,
    kind: Kind,
    reset: Option<Act>,
    swatch: Option<u32>,
    /// A small outlined word after the label.
    tag: Option<&'static str>,
    warn: bool,
}
impl Row {
    fn new(label: impl Into<String>, kind: Kind) -> Row {
        Row { label: label.into(), help: String::new(), kind, reset: None, swatch: None, tag: None, warn: false }
    }
    fn help(mut self, h: impl Into<String>) -> Row {
        self.help = h.into();
        self
    }
    fn tag(mut self, t: &'static str) -> Row {
        self.tag = Some(t);
        self
    }
    fn warn(mut self) -> Row {
        self.warn = true;
        self
    }
    fn height(&self) -> f32 {
        match self.kind {
            Kind::Header => 44.0,
            Kind::Note => 20.0 * self.label.lines().count().max(1) as f32 + 16.0,
            Kind::Keys { .. } => 44.0,
            _ if self.help.is_empty() => 52.0,
            _ => 64.0,
        }
    }
}

struct Nav {
    label: String,
    glyph: char,
    icon: Option<Rc<Image>>,
    pg: Option<Pg>,
    act: Option<Act>,
    header: bool,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Hit {
    Nav(usize),
    Control(usize),
    Reset(usize),
}

#[derive(Default, Clone)]
struct PwshState {
    installed: Option<pwsh::Installed>,
    latest: Option<std::result::Result<String, String>>,
    checking: bool,
}

pub struct Page {
    hwnd: Cell<HWND>,
    app: &'static App,
    pg: RefCell<Pg>,
    rows: RefCell<Vec<Row>>,
    nav: RefCell<Vec<Nav>>,
    spots: RefCell<Vec<(R, Hit)>>,
    scroll: Cell<f32>,
    nav_scroll: Cell<f32>,
    hot: Cell<Option<Hit>>,
    edit: Cell<HWND>,
    editing: RefCell<Option<Setter>>,
    edit_brush: Cell<HBRUSH>,
    edit_font: Cell<HFONT>,
    pwsh: RefCell<PwshState>,
    /// Editor and File browsing, shown to the right of the menu.
    prefs: RefCell<Option<Rc<Prefs>>>,
}

thread_local! {
    static PAGE: RefCell<Weak<Page>> = const { RefCell::new(Weak::new()) };
}
fn page() -> Option<Rc<Page>> {
    PAGE.with(|p| p.borrow().upgrade())
}

/// Shows changes made elsewhere: in another window, or by another program.
pub fn refresh() {
    if let Some(p) = page().filter(|p| *p.pg.borrow() == Pg::Startup) {
        p.rebuild();
    }
}
/// For what is new or needs attention.
fn orange(t: &Theme) -> C {
    if t.dark { C(0xffffa44b) } else { C(0xffc75b00) }
}

/// The page's background, which its tab takes on.
pub fn background(t: &Theme) -> C {
    colors(t).0
}
/// Background, card and line colours of the pages.
pub fn colors(t: &Theme) -> (C, C, C) {
    if t.dark { (C(0xff202020), C(0xff2b2b2b), C(0xff1d1d1d)) } else { (C(0xfff3f3f3), C(0xfffbfbfb), C(0xffe5e5e5)) }
}

impl Page {
    pub fn open(app: &'static App, pg: Pg, parent: HWND, rc: RECT) -> Result<Rc<Page>> {
        let hwnd = unsafe {
            let inst = GetModuleHandleW(None)?;
            let wc = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(wndproc),
                hInstance: inst.into(),
                hCursor: LoadCursorW(None, IDC_ARROW)?,
                lpszClassName: w!("OxideSettings"),
                ..Default::default()
            };
            RegisterClassExW(&wc);
            let style = WS_CHILD | WS_CLIPCHILDREN | WS_CLIPSIBLINGS;
            CreateWindowExW(Default::default(), w!("OxideSettings"), w!("Settings"), style, rc.left, rc.top, rc.right - rc.left, rc.bottom - rc.top, Some(parent), None, Some(inst.into()), None)?
        };
        let edit = unsafe {
            let style = WS_CHILD | WS_TABSTOP | WINDOW_STYLE(ES_AUTOHSCROLL as u32);
            CreateWindowExW(Default::default(), w!("EDIT"), None, style, 0, 0, 10, 10, Some(hwnd), None, None, None)?
        };
        unsafe {
            let _ = SetWindowSubclass(edit, Some(edit_proc), 1, 0);
        }
        let p = Rc::new(Page {
            hwnd: Cell::new(hwnd),
            app,
            pg: RefCell::new(pg),
            rows: Default::default(),
            nav: Default::default(),
            spots: Default::default(),
            scroll: Cell::new(0.0),
            nav_scroll: Cell::new(0.0),
            hot: Cell::new(None),
            edit: Cell::new(edit),
            editing: RefCell::new(None),
            edit_brush: Cell::new(HBRUSH::default()),
            edit_font: Cell::new(HFONT::default()),
            pwsh: Default::default(),
            prefs: RefCell::new(None),
        });
        PAGE.with(|x| *x.borrow_mut() = Rc::downgrade(&p));
        p.style_edit();
        p.rebuild();
        Ok(p)
    }
    pub fn hwnd(&self) -> HWND {
        self.hwnd.get()
    }
    pub fn session(&self) -> String {
        Page::session_of(&self.pg.borrow())
    }
    pub fn session_of(pg: &Pg) -> String {
        let id = match pg {
            Pg::Startup => "startup".into(),
            Pg::Interaction => "interaction".into(),
            Pg::Schemes | Pg::Scheme(_) => "schemes".into(),
            Pg::Actions => "actions".into(),
            Pg::Defaults => "defaults".into(),
            Pg::PowerShell => "powershell".into(),
            Pg::Profile(g) => g.clone(),
            Pg::Editor => "editor".into(),
            Pg::Browsing => "browsing".into(),
            Pg::TaskManager => "taskmgr".into(),
            Pg::About => "about".into(),
        };
        format!("oxide:settings|{id}")
    }
    pub fn destroy(&self) {
        // Not in the condition: the window asks for it while it goes away.
        let prefs = self.prefs.borrow_mut().take();
        if let Some(p) = prefs {
            p.destroy();
        }
        unsafe {
            let _ = DestroyWindow(self.hwnd.replace(HWND::default()));
            let _ = DeleteObject(self.edit_brush.get().into());
            let _ = DeleteObject(self.edit_font.get().into());
        }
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
    pub fn theme_changed(&self) {
        self.style_edit();
        self.repaint();
    }
    fn style_edit(&self) {
        let t = self.app.theme.get();
        let s = self.scale();
        unsafe {
            let px = -(12.5 * s).round() as i32;
            let f = CreateFontW(px, 0, 0, 0, 400, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, CLEARTYPE_QUALITY, 0, w!("Segoe UI Variable Text"));
            SendMessageW(self.edit.get(), WM_SETFONT, Some(WPARAM(f.0 as usize)), Some(LPARAM(1)));
            let _ = DeleteObject(self.edit_font.replace(f).into());
            let _ = DeleteObject(self.edit_brush.replace(CreateSolidBrush(t.field.colorref())).into());
        }
        t.apply_control(self.edit.get());
    }

    pub fn show_page(&self, pg: Pg) {
        self.end_edit(true);
        *self.pg.borrow_mut() = pg;
        self.scroll.set(0.0);
        self.rebuild();
        self.app.tab_changed_any();
    }

    fn repaint(&self) {
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd()), None, false);
        }
    }

    // ----- what the pages contain -----

    /// After a change: reread the settings and tell open terminals.
    fn changed(&self) {
        self.app.terminal_settings_changed();
        self.rebuild();
    }

    fn rebuild(&self) {
        let s = config::current();
        *self.nav.borrow_mut() = self.nav_items(&s);
        let pg = self.pg.borrow().clone();
        let rows = match &pg {
            Pg::Editor | Pg::Browsing | Pg::TaskManager | Pg::About => vec![],
            Pg::Startup => self.startup_rows(&s),
            Pg::Interaction => self.interaction_rows(&s),
            Pg::Schemes => self.scheme_list(&s),
            Pg::Scheme(n) => self.scheme_rows(&s, n),
            Pg::Actions => actions_rows(),
            Pg::Defaults => self.profile_rows(&s, None),
            Pg::Profile(g) => match s.profile(g) {
                Some(p) => self.profile_rows(&s, Some(p.clone())),
                None => vec![Row::new("This profile no longer exists.", Kind::Note)],
            },
            Pg::PowerShell => self.pwsh_rows(),
        };
        *self.rows.borrow_mut() = rows;
        self.sync_prefs();
        self.repaint();
    }

    /// Shows Oxide's own page for Editor and File browsing, hides it otherwise.
    fn sync_prefs(&self) {
        let section = self.pg.borrow().section();
        let Some(sec) = section else {
            if let Some(p) = &*self.prefs.borrow() {
                p.show(false);
            }
            return;
        };
        let p = self.prefs.borrow_mut().get_or_insert_with(|| Prefs::new(self.app, sec)).clone();
        let rc = self.prefs_rect();
        if let Err(e) = p.ensure(self.hwnd(), rc) {
            crate::session::log(&format!("settings: {e}"));
            return;
        }
        if p.section.get() != sec {
            p.select(sec);
        }
        p.set_rect(rc);
        p.show(true);
    }
    fn prefs_rect(&self) -> RECT {
        let mut r = RECT::default();
        unsafe {
            let _ = GetClientRect(self.hwnd(), &mut r);
        }
        r.left = (NAV_W * self.scale()).round() as i32;
        r
    }
    /// Oxide's own page, when it is the one shown.
    fn shown_prefs(&self) -> Option<Rc<Prefs>> {
        self.pg.borrow().section()?;
        self.prefs.borrow().clone()
    }

    fn nav_items(&'_ self, s: &Settings) -> Vec<Nav> {
        let n = |label: &str, glyph: char, pg: Pg| Nav { label: label.into(), glyph, icon: None, pg: Some(pg), act: None, header: false };
        let head = |label: &str| Nav { label: label.into(), glyph: '\0', icon: None, pg: None, act: None, header: true };
        let mut v = vec![
            n("Editor", '\u{E70F}', Pg::Editor),
            n("File browsing", '\u{EC50}', Pg::Browsing),
            n("Task Manager", '\u{E9D9}', Pg::TaskManager),
            head("Terminal"),
            n("Startup", '\u{E7B5}', Pg::Startup),
            n("Interaction", '\u{E7C9}', Pg::Interaction),
            n("Color schemes", '\u{E790}', Pg::Schemes),
            n("Actions", '\u{E765}', Pg::Actions),
            n("PowerShell", '\u{E756}', Pg::PowerShell),
            head("Profiles"),
            n("Defaults", '\u{E81E}', Pg::Defaults),
        ];
        for p in &s.profiles {
            let icon = s.icon_file(p).and_then(|f| Image::from_file(&f)).map(Rc::new);
            v.push(Nav { label: p.name.clone(), glyph: '\u{E756}', icon, pg: Some(Pg::Profile(p.guid.clone())), act: None, header: false });
        }
        let app = self.app;
        v.push(Nav {
            label: "Add a new profile".into(),
            glyph: '\u{E710}',
            icon: None,
            pg: None,
            act: Some(Rc::new(move || {
                let g = config::add_profile();
                app.terminal_settings_changed();
                if let Some(p) = page() {
                    p.show_page(Pg::Profile(g));
                }
            })),
            header: false,
        });
        v.push(Nav {
            label: "Open JSON file".into(),
            glyph: '\u{E943}',
            icon: None,
            pg: None,
            act: Some(Rc::new(move || {
                let f = config::ensure_overlay();
                crate::context::run(app.hwnd(), &f.to_string_lossy(), "", None);
            })),
            header: false,
        });
        v.push(n("About", '\u{E946}', Pg::About));
        v
    }

    /// Rows bound to one setting in Oxide's layer.
    fn toggle(&self, s: &Settings, scope: Scope, key: &'static str, label: &str, on: bool) -> Row {
        let sc = scope.clone();
        let mut r = Row::new(
            label,
            Kind::Toggle {
                on,
                set: Rc::new(move |v| {
                    config::set(&sc, key, Some(Value::Bool(v)));
                    if let Some(p) = page() {
                        p.changed();
                    }
                }),
            },
        );
        r.reset = self.reset(s, scope, key);
        r
    }
    fn text(&self, s: &Settings, scope: Scope, key: &'static str, label: &str, value: String, number: bool) -> Row {
        let sc = scope.clone();
        let mut r = Row::new(
            label,
            Kind::Text {
                value,
                set: Rc::new(move |v: String| {
                    let v = v.trim().to_string();
                    let val = if number {
                        match v.parse::<f64>() {
                            Ok(n) if n.fract() == 0.0 => Value::from(n as i64),
                            Ok(n) => Value::from(n),
                            Err(_) => return,
                        }
                    } else {
                        Value::String(v)
                    };
                    config::set(&sc, key, Some(val));
                    if let Some(p) = page() {
                        p.changed();
                    }
                }),
            },
        );
        r.reset = self.reset(s, scope, key);
        r
    }
    fn choice(&self, s: &Settings, scope: Scope, key: &'static str, label: &str, current: &str, options: Vec<(String, Value)>) -> Row {
        let shown = options.iter().find(|o| o.1.as_str().map_or(o.1 == current, |v| v == current)).map_or(current.to_string(), |o| o.0.clone());
        let sc = scope.clone();
        let cur = current.to_string();
        let items = Rc::new(move || {
            options
                .iter()
                .map(|(n, v)| {
                    let (sc, v2) = (sc.clone(), v.clone());
                    let on = v.as_str().map_or(*v == cur, |x| x == cur);
                    Item::new(n.replace('&', "&&"), '\0', move || {
                        config::set(&sc, key, Some(v2.clone()));
                        if let Some(p) = page() {
                            p.changed();
                        }
                    })
                    .radio(on)
                })
                .collect()
        });
        let mut r = Row::new(label, Kind::Choice { shown, items });
        r.reset = self.reset(s, scope, key);
        r
    }
    fn reset(&self, s: &Settings, scope: Scope, key: &'static str) -> Option<Act> {
        config::overridden(s, &scope, key).then(|| {
            Rc::new(move || {
                config::set(&scope, key, None);
                if let Some(p) = page() {
                    p.changed();
                }
            }) as Act
        })
    }

    fn startup_rows(&self, s: &Settings) -> Vec<Row> {
        let opts: Vec<(String, Value)> = s.visible().map(|p| (p.name.clone(), Value::String(p.guid.clone()))).collect();
        let def = s.default_profile().guid;
        let a = self.app;
        let mut v = vec![
            self.choice(s, Scope::Global, "defaultProfile", "Default profile", &def, opts).help("The profile that opens when you open a terminal"),
            Row::new(
                "Restore terminal contents",
                Kind::Toggle {
                    on: crate::settings::on(crate::settings::TERM_KEEP),
                    set: Rc::new(|v| {
                        crate::settings::set_bool(crate::settings::TERM_KEEP, v);
                        if let Some(p) = page() {
                            p.changed();
                        }
                    }),
                },
            )
            .help("Reopened terminals show their earlier text and get their environment back. It is kept encrypted for your account"),
        ];
        v.extend(self.default_terminal_rows());
        v.push(Row::new("Settings", Kind::Header));
        match &s.wt_file {
            Some(f) => {
                v.push(Row::new(format!("Profiles and colors come from Windows Terminal's settings:\n{}", f.display()), Kind::Note));
                let f = f.clone();
                v.push(Row::new(
                    "Windows Terminal's settings file",
                    Kind::Button { text: "Open".into(), enabled: true, act: Rc::new(move || { crate::context::run(a.hwnd(), &f.to_string_lossy(), "", None); }) },
                ));
            }
            None => v.push(Row::new("Windows Terminal's settings weren't found, so Oxide uses Windows Terminal's built-in profiles.", Kind::Note)),
        }
        v.push(Row::new(format!("Changes made here are saved by Oxide, on top of those settings:\n{}", config::overlay_path().display()), Kind::Note));
        v
    }

    /// Oxide as the default terminal: the setting, and whether Windows agrees.
    fn default_terminal_rows(&self) -> Vec<Row> {
        let a = self.app;
        let on = cfg::on(cfg::DEFAULT_TERMINAL);
        let failed = move |r: Result<()>| {
            if let Err(e) = r {
                crate::session::log(&format!("default terminal: {e}"));
                crate::context::report(a, Err(e));
            }
        };
        let set = Rc::new(move |on: bool| {
            // Off gives the consoles back; on only asks for them below.
            if !on {
                failed(reg::unregister());
            }
            cfg::set_bool(cfg::DEFAULT_TERMINAL, on);
        });
        let mut v = vec![
            Row::new("Use Oxide as the default terminal", Kind::Toggle { on, set })
                .tag("Experimental")
                .help("Programs that would open a console window open a terminal tab here instead"),
        ];
        if !on {
            return v;
        }
        v.push(match reg::status() {
            Status::Ours => Row::new("Oxide is the default terminal. Programs run as administrator still open in their own window.", Kind::Note),
            Status::Not(who) => Row::new(
                "Oxide isn't the default terminal yet",
                Kind::Button {
                    text: "Make default".into(),
                    enabled: true,
                    act: Rc::new(move || {
                        failed(reg::register());
                        refresh();
                    }),
                },
            )
            .warn()
            .help(format!("New consoles don't open here: {who}")),
            Status::NoWindowsTerminal => Row::new(
                "Windows Terminal 1.22 or newer is needed",
                Kind::Button {
                    text: "Get it".into(),
                    enabled: true,
                    act: Rc::new(move || {
                        crate::context::run(a.hwnd(), "ms-windows-store://pdp/?ProductId=9N0DX20HK701", "", None);
                    }),
                },
            )
            .warn()
            .help("Oxide receives consoles through a part of it"),
        });
        v
    }

    fn interaction_rows(&self, s: &Settings) -> Vec<Row> {
        vec![
            self.toggle(s, Scope::Global, "copyOnSelect", "Automatically copy selection to clipboard", s.flag("copyOnSelect")),
            self.toggle(s, Scope::Global, "trimPaste", "Remove trailing white-space when pasting", s.flag("trimPaste")),
            self.toggle(s, Scope::Global, "warning.multiLinePaste", "Warn when pasting text that contains multiple lines", s.globals.get("warning.multiLinePaste").and_then(Value::as_bool).unwrap_or(true)),
            self.text(s, Scope::Global, "wordDelimiters", "Word delimiters", s.text("wordDelimiters"), false).help("These symbols end a word when you double-click to select text"),
        ]
    }

    fn scheme_list(&self, s: &Settings) -> Vec<Row> {
        s.schemes
            .iter()
            .map(|sc| {
                let mut colors = vec![sc.bg, sc.fg];
                colors.extend(sc.ansi);
                Row::new(sc.name.clone(), Kind::Scheme { colors })
            })
            .collect()
    }
    fn scheme_rows(&self, s: &Settings, name: &str) -> Vec<Row> {
        let sc = s.scheme(name);
        let scope = Scope::Scheme(sc.name.clone());
        let mut v = vec![Row::new("Colors", Kind::Header)];
        let named = [("foreground", "Foreground", sc.fg), ("background", "Background", sc.bg), ("cursorColor", "Cursor color", sc.cursor), ("selectionBackground", "Selection background", sc.selection)];
        let labels = ["Black", "Red", "Green", "Yellow", "Blue", "Purple", "Cyan", "White", "Bright black", "Bright red", "Bright green", "Bright yellow", "Bright blue", "Bright purple", "Bright cyan", "Bright white"];
        let keys: Vec<(&'static str, &str, u32)> = named.into_iter().chain(SCHEME_KEYS.iter().zip(labels).zip(sc.ansi).map(|((k, l), c)| (*k, l, c))).collect();
        for (k, label, c) in keys {
            let mut r = self.text(s, scope.clone(), k, label, color_text(c), false);
            if let Kind::Text { set, .. } = &r.kind {
                let set = set.clone();
                // Only valid colours are kept.
                r.kind = Kind::Text { value: color_text(c), set: Rc::new(move |t: String| if color(&Value::String(t.trim().to_string())).is_some() { set(t) }) };
            }
            r.swatch = Some(c);
            v.push(r);
        }
        let n = sc.name.clone();
        v.push(Row::new("", Kind::Header));
        v.push(Row::new(
            "Use for all profiles",
            Kind::Button {
                text: "Set as default".into(),
                enabled: true,
                act: Rc::new(move || {
                    config::set(&Scope::Defaults, "colorScheme", Some(Value::String(n.clone())));
                    if let Some(p) = page() {
                        p.changed();
                    }
                }),
            },
        ));
        v
    }

    fn profile_rows(&self, s: &Settings, p: Option<Profile>) -> Vec<Row> {
        let scope = p.as_ref().map_or(Scope::Defaults, |p| Scope::Profile(p.guid.clone()));
        // The defaults page shows what a profile gets when it sets nothing.
        let shown = p.clone().unwrap_or_else(|| Profile { guid: String::new(), name: "Defaults".into(), source: None, hidden: false, oxide_only: false, s: defaults_view(s) });
        let st = |k: &str| shown.str(k).unwrap_or("").to_string();
        let mut v = vec![];
        if let Some(p) = &p {
            let a = self.app;
            let g = p.guid.clone();
            v.push(Row::new(
                format!("Open a new tab with {}", p.name),
                Kind::Button { text: "Open".into(), enabled: true, act: Rc::new(move || a.open_terminal(Spec { profile: Some(g.clone()), ..Default::default() }, true)) },
            ));
            if let Some(src) = &p.source {
                v.push(Row::new(format!("Windows Terminal made this profile automatically ({src})."), Kind::Note));
            }
        }
        v.push(Row::new("General", Kind::Header));
        if p.is_some() {
            v.push(self.text(s, scope.clone(), "name", "Name", shown.name.clone(), false));
        }
        v.push(self.text(s, scope.clone(), "commandline", "Command line", st("commandline"), false).help("The program that runs in the terminal"));
        v.push(self.text(s, scope.clone(), "startingDirectory", "Starting directory", st("startingDirectory"), false).help("Opening a terminal from a folder starts it there instead"));
        v.push(self.text(s, scope.clone(), "icon", "Icon", st("icon"), false).help("An image file, or ms-appx:/// for one of Windows Terminal's"));
        v.push(self.text(s, scope.clone(), "tabTitle", "Tab title", st("tabTitle"), false).help("Replaces the profile name as the title of new tabs"));
        if p.is_some() {
            v.push(self.toggle(s, scope.clone(), "hidden", "Hide profile from dropdown", shown.hidden));
        }
        v.push(Row::new("Appearance", Kind::Header));
        let schemes: Vec<(String, Value)> = s.schemes.iter().map(|x| (x.name.clone(), Value::String(x.name.clone()))).collect();
        v.push(self.choice(s, scope.clone(), "colorScheme", "Color scheme", shown.color_scheme(), schemes));
        v.push(self.text(s, scope.clone(), "fontFace", "Font face", shown.font_face(), false));
        v.push(self.text(s, scope.clone(), "fontSize", "Font size", trim_num(shown.font_size() as f64), true).help("Size in points"));
        let opt = |pairs: &[(&str, &str)]| pairs.iter().map(|(n, v)| (n.to_string(), Value::String(v.to_string()))).collect::<Vec<_>>();
        v.push(self.choice(
            s,
            scope.clone(),
            "cursorShape",
            "Cursor shape",
            shown.cursor_shape(),
            opt(&[("Bar ( ┃ )", "bar"), ("Underscore ( ▁ )", "underscore"), ("Double underscore ( ‗ )", "doubleUnderscore"), ("Filled box ( █ )", "filledBox"), ("Empty box ( ▯ )", "emptyBox"), ("Vintage ( ▃ )", "vintage")]),
        ));
        v.push(self.text(s, scope.clone(), "padding", "Padding", padding_text(&shown), false).help("Space around the text: left, top, right, bottom"));
        v.push(self.choice(s, scope.clone(), "intenseTextStyle", "Intense text style", shown.str("intenseTextStyle").unwrap_or("bright"), opt(&[("Bright colors", "bright"), ("Bold font", "bold"), ("Bold font with bright colors", "all"), ("None", "none")])));
        v.push(self.choice(s, scope.clone(), "antialiasingMode", "Text antialiasing", shown.antialiasing(), opt(&[("Grayscale", "grayscale"), ("ClearType", "cleartype"), ("Aliased", "aliased")])));
        v.push(Row::new("Advanced", Kind::Header));
        v.push(self.toggle(s, scope.clone(), "suppressApplicationTitle", "Suppress title changes", shown.flag("suppressApplicationTitle")).help("Ignore titles that programs set"));
        v.push(self.toggle(s, scope.clone(), "snapOnInput", "Scroll to input when typing", shown.flag("snapOnInput")));
        v.push(self.text(s, scope.clone(), "historySize", "History size", shown.history().to_string(), true).help("Lines kept above the screen"));
        v.push(self.choice(
            s,
            scope.clone(),
            "closeOnExit",
            "Profile termination behavior",
            shown.close_on_exit(),
            opt(&[("Close when process exits successfully", "automatic"), ("Close when process exits, fails, or crashes", "always"), ("Never close automatically", "never")]),
        ));
        v.push(self.choice(s, scope.clone(), "bellStyle", "Bell notification style", shown.bell(), opt(&[("Audible", "audible"), ("Flash taskbar", "taskbar"), ("Audible and flash", "all"), ("None", "none")])));
        if let Some(p) = p.filter(|p| p.oxide_only) {
            let g = p.guid.clone();
            v.push(Row::new("", Kind::Header));
            v.push(Row::new(
                "Delete this profile",
                Kind::Button {
                    text: "Delete".into(),
                    enabled: true,
                    act: Rc::new(move || {
                        config::delete_profile(&g);
                        if let Some(p) = page() {
                            p.app.terminal_settings_changed();
                            p.show_page(Pg::Defaults);
                        }
                    }),
                },
            ));
        }
        v
    }

    fn pwsh_rows(&self) -> Vec<Row> {
        let st = self.pwsh.borrow().clone();
        if st.installed.is_none() && st.latest.is_none() && !st.checking {
            self.check_pwsh();
        }
        let st = self.pwsh.borrow().clone();
        let a = self.app;
        let mut v = vec![Row::new("PowerShell 7", Kind::Header)];
        let installed = st.installed.clone();
        v.push(Row::new(
            match &installed {
                Some(i) => format!("Installed: PowerShell {}\n{}", i.version, i.exe.display()),
                None => "PowerShell 7 isn't installed. Windows PowerShell 5.1 comes with Windows.".into(),
            },
            Kind::Note,
        ));
        let latest = match &st.latest {
            _ if st.checking => "Checking for the newest version...".to_string(),
            Some(Ok(l)) => format!("Newest version: {l}"),
            Some(Err(e)) => e.clone(),
            None => String::new(),
        };
        v.push(Row::new(latest, Kind::Note));
        let newest = st.latest.as_ref().and_then(|r| r.as_ref().ok()).cloned();
        let update = installed.as_ref().zip(newest.as_ref()).is_some_and(|(i, l)| pwsh::newer(l, &i.version));
        let current = installed.is_some() && !update && newest.is_some();
        let has_winget = pwsh::winget().is_some();
        let (label, text) = match (&installed, update) {
            (None, _) => ("Install PowerShell".to_string(), "Install".to_string()),
            (Some(_), true) => (format!("Update to PowerShell {}", newest.clone().unwrap_or_default()), "Update".to_string()),
            (Some(_), false) => ("PowerShell is up to date".to_string(), "Update".to_string()),
        };
        let help = if has_winget { "Runs winget in a terminal tab, so you can follow it and answer its prompts" } else { "Opens the download page; winget isn't installed" };
        v.push(
            Row::new(
                label,
                Kind::Button {
                    text,
                    enabled: !current || installed.is_none(),
                    act: Rc::new(move || match pwsh::install_command(installed.is_some()) {
                        Some(cmd) => {
                            let title = if installed.is_some() { "Updating PowerShell" } else { "Installing PowerShell" };
                            a.open_terminal(Spec { command: Some(cmd), title: Some(title.into()), ..Default::default() }, true);
                        }
                        None => {
                            crate::context::run(a.hwnd(), pwsh::DOWNLOAD_PAGE, "", None);
                        }
                    }),
                },
            )
            .help(help),
        );
        v.push(Row::new(
            "Check again",
            Kind::Button {
                text: "Check".into(),
                enabled: !st.checking,
                act: Rc::new(move || {
                    if let Some(p) = page() {
                        p.check_pwsh();
                    }
                }),
            },
        ));
        let s = config::current();
        if let Some(p) = s.profiles.iter().find(|p| p.source.as_deref() == Some(config::PWSH_SOURCE) && !p.hidden) {
            let g = p.guid.clone();
            let is_default = s.default_profile().guid == g;
            v.push(Row::new(
                "Open terminals with PowerShell 7",
                Kind::Button {
                    text: if is_default { "It's the default".into() } else { "Make default".into() },
                    enabled: !is_default,
                    act: Rc::new(move || {
                        config::set(&Scope::Global, "defaultProfile", Some(Value::String(g.clone())));
                        if let Some(p) = page() {
                            p.changed();
                        }
                    }),
                },
            ));
        }
        v
    }
    /// Looks up the installed and newest versions on a worker thread.
    fn check_pwsh(&self) {
        self.pwsh.borrow_mut().checking = true;
        let h = self.hwnd().0 as isize;
        let _ = std::thread::Builder::new().name("oxide-pwsh".into()).spawn(move || {
            config::rescan();
            let st = PwshState { installed: pwsh::installed(), latest: Some(pwsh::latest()), checking: false };
            let p = Box::into_raw(Box::new(st));
            unsafe {
                if PostMessageW(Some(HWND(h as _)), WM_PWSH, WPARAM(0), LPARAM(p as isize)).is_err() {
                    drop(Box::from_raw(p));
                }
            }
        });
        self.repaint();
    }

    // ----- layout and painting -----

    fn content_x(&self) -> (f32, f32) {
        let (w, _) = self.size();
        let x = NAV_W + 24.0;
        (x, (w - x - 32.0).clamp(200.0, 1000.0))
    }
    fn control_rect(&self, r: &Row, card: R) -> Option<R> {
        let right = card.x + card.w - 16.0;
        let cy = card.y + (card.h - 32.0) / 2.0;
        Some(match &r.kind {
            Kind::Toggle { .. } => R::new(right - 90.0, cy, 90.0, 32.0),
            Kind::Choice { .. } | Kind::Text { .. } => {
                let w = (card.w * 0.45).clamp(160.0, 320.0);
                R::new(right - w, cy, w, 32.0)
            }
            Kind::Button { text, .. } => {
                let w = self.app.gfx.text_width(text, Font::Body) + 40.0;
                R::new(right - w, cy, w, 32.0)
            }
            Kind::Scheme { .. } => card,
            _ => return None,
        })
    }

    fn layout_spots(&self) -> Vec<(R, Hit, R)> {
        let mut out = vec![];
        let (_, h) = self.size();
        let mut y = 12.0 - self.nav_scroll.get();
        for (i, n) in self.nav.borrow().iter().enumerate() {
            let hh = 36.0;
            if !n.header {
                let r = R::new(8.0, y, NAV_W - 16.0, hh);
                out.push((r, Hit::Nav(i), r));
            }
            y += hh + 2.0;
        }
        let _ = h;
        let (cx, cw) = self.content_x();
        let mut y = 76.0 - self.scroll.get();
        for (i, r) in self.rows.borrow().iter().enumerate() {
            let card = R::new(cx, y, cw, r.height());
            if let Some(c) = self.control_rect(r, card) {
                out.push((c, Hit::Control(i), card));
                if r.reset.is_some() && !matches!(r.kind, Kind::Scheme { .. }) {
                    out.push((R::new(c.x - 36.0, c.y + 2.0, 28.0, 28.0), Hit::Reset(i), card));
                }
            }
            y += r.height() + 4.0;
        }
        out
    }
    fn total_height(&self) -> f32 {
        76.0 + self.rows.borrow().iter().map(|r| r.height() + 4.0).sum::<f32>() + 24.0
    }
    fn nav_height(&self) -> f32 {
        12.0 + self.nav.borrow().len() as f32 * 38.0 + 12.0
    }

    fn paint(&self, dc: HDC) {
        let (w, h) = self.size();
        let t = self.app.theme.get();
        let spots = self.layout_spots();
        *self.spots.borrow_mut() = spots.iter().map(|(r, h, _)| (*r, *h)).collect();
        let r = self.app.gfx.paint(dc, R::new(0.0, 0.0, w, h), self.scale(), |p| self.draw(p, &t, w, h, &spots));
        if let Err(e) = r {
            crate::session::log(&format!("settings paint: {e}"));
        }
    }

    fn draw(&self, p: &Painter, t: &Theme, w: f32, h: f32, spots: &[(R, Hit, R)]) {
        let (bg, card, _) = colors(t);
        p.fill(R::new(0.0, 0.0, w, h), bg);
        let hot = self.hot.get();
        let pg = self.pg.borrow().clone();
        // Navigation.
        let mut y = 12.0 - self.nav_scroll.get();
        for (i, n) in self.nav.borrow().iter().enumerate() {
            if n.header {
                p.text(&n.label, R::new(20.0, y + 8.0, NAV_W - 32.0, 28.0), Font::Bold, t.text, false);
            } else {
                let r = R::new(8.0, y, NAV_W - 16.0, 36.0);
                let on = n.pg.as_ref().is_some_and(|x| *x == pg || matches!((x, &pg), (Pg::Schemes, Pg::Scheme(_))));
                if on {
                    p.round(r, 4.0, t.hover);
                    p.round(R::new(r.x, r.y + 10.0, 3.0, 16.0), 1.5, t.accent);
                } else if hot == Some(Hit::Nav(i)) {
                    p.round(r, 4.0, t.hover);
                }
                match &n.icon {
                    Some(img) => p.image(img, R::new(r.x + 14.0, r.y + 10.0, 16.0, 16.0), 1.0),
                    None => p.glyph(n.glyph, R::new(r.x + 10.0, r.y, 24.0, 36.0), t.text),
                }
                p.text(&n.label, R::new(r.x + 44.0, r.y, r.w - 52.0, 36.0), Font::Body, t.text, false);
            }
            y += 38.0;
        }
        // Page.
        let (cx, cw) = self.content_x();
        p.fill(R::new(NAV_W, 0.0, w - NAV_W, h), bg);
        let title = self.page_title();
        let ty = 20.0 - self.scroll.get();
        if let Pg::Scheme(_) = pg {
            p.text("Color schemes  \u{203A}", R::new(cx, ty, 400.0, 40.0), Font::Title, t.dim, false);
            let off = self.app.gfx.text_width("Color schemes  \u{203A}  ", Font::Title);
            p.text(&title, R::new(cx + off, ty, cw - off, 40.0), Font::Title, t.text, false);
        } else {
            p.text(&title, R::new(cx, ty, cw, 40.0), Font::Title, t.text, false);
        }
        let rows = self.rows.borrow();
        let mut y = 76.0 - self.scroll.get();
        for (i, r) in rows.iter().enumerate() {
            let rc = R::new(cx, y, cw, r.height());
            y += r.height() + 4.0;
            if rc.y + rc.h < 0.0 || rc.y > h {
                continue;
            }
            let ctrl = spots.iter().find(|s| s.1 == Hit::Control(i)).map(|s| s.0);
            let hover = hot == Some(Hit::Control(i));
            match &r.kind {
                Kind::Header => {
                    p.text(&r.label, R::new(rc.x + 2.0, rc.y + 16.0, rc.w, 24.0), Font::Bold, t.text, false);
                    continue;
                }
                Kind::Note => {
                    for (n, line) in r.label.lines().enumerate() {
                        p.text(line, R::new(rc.x + 2.0, rc.y + 8.0 + n as f32 * 20.0, rc.w, 20.0), Font::Body, t.dim, false);
                    }
                    continue;
                }
                _ => {}
            }
            let whole = matches!(r.kind, Kind::Scheme { .. });
            p.round(rc, 6.0, if whole && hover { blend(card, t.hover) } else { card });
            p.outline(rc, 6.0, if t.dark { C(0xff1d1d1d) } else { C(0xffe5e5e5) }, 1.0);
            let mut lx = rc.x + 16.0;
            if let Some(c) = r.swatch {
                p.round(R::new(lx, rc.y + (rc.h - 24.0) / 2.0, 24.0, 24.0), 4.0, C(0xff000000 | c));
                p.outline(R::new(lx, rc.y + (rc.h - 24.0) / 2.0, 24.0, 24.0), 4.0, t.line, 1.0);
                lx += 36.0;
            }
            if r.warn {
                p.outline(rc, 6.0, orange(t), 1.0);
                p.glyph('\u{E7BA}', R::new(lx - 4.0, rc.y, 24.0, rc.h), orange(t));
                lx += 32.0;
            }
            let mut label_w = ctrl.filter(|_| !whole).map_or(rc.w - 32.0, |c| c.x - lx - 44.0);
            let help_w = label_w;
            let ly = if r.help.is_empty() { rc.y + (rc.h - 20.0) / 2.0 } else { rc.y + 12.0 };
            if let Some(tag) = r.tag {
                let tw = self.app.gfx.text_width(tag, Font::Small) + 16.0;
                let x = lx + (self.app.gfx.text_width(&r.label, Font::Body) + 10.0).min(label_w - tw);
                let pill = R::new(x, ly, tw, 20.0);
                p.outline(pill, 10.0, orange(t), 1.0);
                p.text(tag, pill, Font::Small, orange(t), true);
                label_w -= tw + 10.0;
            }
            if r.help.is_empty() {
                p.text(&r.label, R::new(lx, rc.y, label_w, rc.h), Font::Body, t.text, false);
            } else {
                p.text(&r.label, R::new(lx, rc.y + 12.0, label_w, 20.0), Font::Body, t.text, false);
                p.text(&r.help, R::new(lx, rc.y + 33.0, help_w, 18.0), Font::Small, t.dim, false);
            }
            if r.reset.is_some()
                && let Some(c) = ctrl
            {
                let rr = R::new(c.x - 36.0, c.y + 2.0, 28.0, 28.0);
                if hot == Some(Hit::Reset(i)) {
                    p.round(rr, 4.0, t.hover);
                }
                p.glyph('\u{E7A7}', rr, t.dim);
            }
            let Some(c) = ctrl else { continue };
            match &r.kind {
                Kind::Toggle { on, .. } => {
                    let pill = R::new(c.x + c.w - 40.0, c.y + 6.0, 40.0, 20.0);
                    p.text(if *on { "On" } else { "Off" }, R::new(c.x, c.y, c.w - 52.0, c.h), Font::Body, t.text, false);
                    if *on {
                        p.round(pill, 10.0, t.accent);
                        p.round(R::new(pill.x + 23.0, pill.y + 3.0, 14.0, 14.0), 7.0, if t.dark { C(0xff000000) } else { C(0xffffffff) });
                    } else {
                        p.outline(pill, 10.0, t.dim, 1.0);
                        p.round(R::new(pill.x + 4.0, pill.y + 4.0, 12.0, 12.0), 6.0, t.dim);
                    }
                }
                Kind::Choice { shown, .. } => {
                    p.round(c, 4.0, if hover { blend(t.field, t.hover) } else { t.field });
                    p.outline(c, 4.0, t.line, 1.0);
                    p.text(shown, R::new(c.x + 12.0, c.y, c.w - 44.0, c.h), Font::Body, t.text, false);
                    p.glyph_small('\u{E70D}', R::new(c.x + c.w - 32.0, c.y, 24.0, c.h), t.dim);
                }
                Kind::Text { value, .. } => {
                    p.round(c, 4.0, if hover { blend(t.field, t.hover) } else { t.field });
                    p.outline(c, 4.0, t.line, 1.0);
                    p.fill(R::new(c.x + 1.0, c.y + c.h - 2.0, c.w - 2.0, 1.0), t.dim);
                    p.text(value, R::new(c.x + 12.0, c.y, c.w - 24.0, c.h), Font::Body, t.text, false);
                }
                Kind::Button { text, enabled, .. } => {
                    let (fill, fg) = if *enabled { (if hover { blend(t.accent, t.hover) } else { t.accent }, if t.dark { C(0xff000000) } else { C(0xffffffff) }) } else { (t.hover, t.disabled) };
                    p.round(c, 4.0, fill);
                    p.text(text, c, Font::Body, fg, true);
                }
                Kind::Scheme { colors } => {
                    let n = colors.len().min(18);
                    let sw = 18.0;
                    let x0 = rc.x + rc.w - 48.0 - n as f32 * (sw + 2.0);
                    p.round(R::new(x0 - 6.0, rc.y + 10.0, n as f32 * (sw + 2.0) + 10.0, rc.h - 20.0), 4.0, C(0xff000000 | colors[0]));
                    for (k, col) in colors.iter().enumerate().take(n).skip(1) {
                        p.round(R::new(x0 + k as f32 * (sw + 2.0), rc.y + (rc.h - sw) / 2.0, sw, sw), 3.0, C(0xff000000 | col));
                    }
                    p.glyph_small('\u{E76C}', R::new(rc.x + rc.w - 36.0, rc.y, 24.0, rc.h), t.dim);
                }
                Kind::Keys { keys } => {
                    let kw = self.app.gfx.text_width(keys, Font::Small) + 20.0;
                    let kr = R::new(rc.x + rc.w - 16.0 - kw, rc.y + 10.0, kw, rc.h - 20.0);
                    p.round(kr, 4.0, t.hover);
                    p.text(keys, kr, Font::Small, t.text, true);
                }
                _ => {}
            }
        }
        drop(rows);
        // Keys rows have no control; draw them here.
        let rows = self.rows.borrow();
        let mut y = 76.0 - self.scroll.get();
        for r in rows.iter() {
            let rc = R::new(cx, y, cw, r.height());
            y += r.height() + 4.0;
            if let Kind::Keys { keys } = &r.kind {
                p.round(rc, 6.0, card);
                p.text(&r.label, R::new(rc.x + 16.0, rc.y, rc.w * 0.6, rc.h), Font::Body, t.text, false);
                let kw = self.app.gfx.text_width(keys, Font::Small) + 20.0;
                let kr = R::new(rc.x + rc.w - 16.0 - kw, rc.y + 10.0, kw, rc.h - 20.0);
                p.round(kr, 4.0, t.hover);
                p.text(keys, kr, Font::Small, t.text, true);
            }
        }
    }

    fn page_title(&self) -> String {
        match &*self.pg.borrow() {
            Pg::Editor => "Editor".into(),
            Pg::Browsing => "File browsing".into(),
            Pg::TaskManager => "Task Manager".into(),
            Pg::About => "About".into(),
            Pg::Startup => "Startup".into(),
            Pg::Interaction => "Interaction".into(),
            Pg::Schemes => "Color schemes".into(),
            Pg::Scheme(n) => n.clone(),
            Pg::Actions => "Actions".into(),
            Pg::Defaults => "Defaults".into(),
            Pg::PowerShell => "PowerShell".into(),
            Pg::Profile(g) => config::current().profile(g).map_or("Profile".into(), |p| p.name.clone()),
        }
    }

    // ----- input -----

    fn hit(&self, x: f32, y: f32) -> Option<Hit> {
        self.spots.borrow().iter().rev().find(|s| s.0.has(x, y)).map(|s| s.1)
    }
    fn click(&self, x: f32, y: f32) {
        let Some(hit) = self.hit(x, y) else {
            self.end_edit(true);
            return;
        };
        if !matches!(hit, Hit::Control(i) if self.is_text(i)) {
            self.end_edit(true);
        }
        match hit {
            Hit::Nav(i) => {
                let (pg, act) = {
                    let n = self.nav.borrow();
                    (n[i].pg.clone(), n[i].act.clone())
                };
                if let Some(pg) = pg {
                    self.show_page(pg);
                } else if let Some(a) = act {
                    a();
                }
            }
            Hit::Reset(i) => {
                let r = self.rows.borrow().get(i).and_then(|r| r.reset.clone());
                if let Some(r) = r {
                    r();
                }
            }
            Hit::Control(i) => self.press(i),
        }
    }
    fn is_text(&self, i: usize) -> bool {
        self.rows.borrow().get(i).is_some_and(|r| matches!(r.kind, Kind::Text { .. }))
    }
    fn press(&self, i: usize) {
        enum Do {
            Toggle(Rc<dyn Fn(bool)>, bool),
            Choice(Rc<dyn Fn() -> Vec<Item>>),
            Text(Rc<dyn Fn(String)>, String),
            Run(Act),
            Open(Pg),
        }
        let d = {
            let rows = self.rows.borrow();
            let Some(r) = rows.get(i) else { return };
            match &r.kind {
                Kind::Toggle { on, set } => Do::Toggle(set.clone(), !on),
                Kind::Choice { items, .. } => Do::Choice(items.clone()),
                Kind::Text { value, set } => Do::Text(set.clone(), value.clone()),
                Kind::Button { act, enabled: true, .. } => Do::Run(act.clone()),
                Kind::Scheme { .. } => Do::Open(Pg::Scheme(r.label.clone())),
                _ => return,
            }
        };
        match d {
            Do::Toggle(f, v) => {
                f(v);
                self.rebuild();
            }
            Do::Choice(items) => {
                let Some(c) = self.spots.borrow().iter().find(|s| s.1 == Hit::Control(i)).map(|s| s.0) else { return };
                let rc = c.px(self.scale());
                let mut pts = [POINT { x: rc.left, y: rc.top }, POINT { x: rc.right, y: rc.bottom }];
                unsafe {
                    MapWindowPoints(Some(self.hwnd()), None, &mut pts);
                }
                let under = Some(RECT { left: pts[0].x, top: pts[0].y, right: pts[1].x, bottom: pts[1].y });
                let min_width = c.w;
                menu::show(&self.app.gfx, self.app.theme.get(), self.app.hwnd(), Menu { items: items(), under, min_width, ..Default::default() }, pts[0], false);
                self.repaint();
            }
            Do::Text(f, v) => self.begin_edit(i, f, &v),
            Do::Run(a) => a(),
            Do::Open(pg) => self.show_page(pg),
        }
    }

    fn begin_edit(&self, i: usize, f: Rc<dyn Fn(String)>, value: &str) {
        let Some(c) = self.spots.borrow().iter().find(|s| s.1 == Hit::Control(i)).map(|s| s.0) else { return };
        let r = R::new(c.x + 10.0, c.y + 7.0, c.w - 20.0, 18.0).px(self.scale());
        *self.editing.borrow_mut() = Some(f);
        let e = self.edit.get();
        unsafe {
            let _ = SetWindowTextW(e, &HSTRING::from(value));
            let _ = MoveWindow(e, r.left, r.top, r.right - r.left, r.bottom - r.top, true);
            let _ = ShowWindow(e, SW_SHOW);
            let _ = SetFocus(Some(e));
            SendMessageW(e, EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(-1)));
        }
    }
    fn end_edit(&self, keep: bool) {
        let Some(f) = self.editing.borrow_mut().take() else { return };
        let e = self.edit.get();
        let mut b = vec![0u16; unsafe { GetWindowTextLengthW(e) } as usize + 1];
        let n = unsafe { GetWindowTextW(e, &mut b) } as usize;
        unsafe {
            let _ = ShowWindow(e, SW_HIDE);
            let _ = SetFocus(Some(self.hwnd()));
        }
        if keep {
            f(String::from_utf16_lossy(&b[..n]));
        }
        self.rebuild();
    }

    fn wheel(&self, d: f32, x: f32) {
        self.end_edit(true);
        let (_, h) = self.size();
        if x < NAV_W {
            let max = (self.nav_height() - h).max(0.0);
            self.nav_scroll.set((self.nav_scroll.get() - d).clamp(0.0, max));
        } else {
            let max = (self.total_height() - h).max(0.0);
            self.scroll.set((self.scroll.get() - d).clamp(0.0, max));
        }
        self.repaint();
    }
}

fn blend(a: C, over: C) -> C {
    let al = (over.0 >> 24) as f32 / 255.0;
    let ch = |s: u32| {
        let x = ((a.0 >> s) & 255) as f32;
        let y = ((over.0 >> s) & 255) as f32;
        ((x * (1.0 - al) + y * al) as u32) << s
    };
    C(0xff000000 | ch(16) | ch(8) | ch(0))
}
fn trim_num(n: f64) -> String {
    if n.fract() == 0.0 { format!("{}", n as i64) } else { format!("{n}") }
}
fn padding_text(p: &Profile) -> String {
    match p.s.get("padding") {
        Some(Value::String(s)) => s.clone(),
        Some(v) => v.to_string(),
        None => "8, 8, 8, 8".into(),
    }
}
/// What a profile inherits before its own settings: the defaults layer over
/// the built-in values.
fn defaults_view(s: &Settings) -> serde_json::Map<String, Value> {
    let mut m = s.profiles.first().map(|p| p.s.clone()).unwrap_or_default();
    for k in ["name", "guid", "source", "commandline", "icon", "hidden", "tabTitle"] {
        m.remove(k);
    }
    m
}

/// Windows Terminal's default key bindings that Oxide's terminal tabs have.
fn actions_rows() -> Vec<Row> {
    let list = [
        ("Copy text", "Ctrl+Shift+C"),
        ("Copy text (when text is selected)", "Ctrl+C"),
        ("Paste", "Ctrl+Shift+V / Ctrl+V"),
        ("Select all", "Ctrl+Shift+A"),
        ("New tab with the default profile", "Ctrl+Shift+T"),
        ("New tab with profile 1 to 9", "Ctrl+Shift+1 ... 9"),
        ("Duplicate tab", "Ctrl+Shift+D"),
        ("Close tab", "Ctrl+Shift+W"),
        ("Next tab", "Ctrl+Tab"),
        ("Previous tab", "Ctrl+Shift+Tab"),
        ("Switch to tab 1 to 8, last tab", "Ctrl+Alt+1 ... 9"),
        ("Open the new tab dropdown", "Ctrl+Shift+Space"),
        ("Open settings", "Ctrl+,"),
        ("New window", "Ctrl+Shift+N"),
        ("Scroll up one line", "Ctrl+Shift+Up"),
        ("Scroll down one line", "Ctrl+Shift+Down"),
        ("Scroll up one page", "Ctrl+Shift+PgUp"),
        ("Scroll down one page", "Ctrl+Shift+PgDn"),
        ("Scroll to the top", "Ctrl+Shift+Home"),
        ("Scroll to the bottom", "Ctrl+Shift+End"),
        ("Increase font size", "Ctrl+="),
        ("Decrease font size", "Ctrl+-"),
        ("Reset font size", "Ctrl+0"),
        ("Toggle full screen", "F11 / Alt+Enter"),
    ];
    list.iter().map(|(a, k)| Row::new(*a, Kind::Keys { keys: k.to_string() })).collect()
}

unsafe extern "system" fn edit_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM, _: usize, _: usize) -> LRESULT {
    unsafe {
        match m {
            WM_KEYDOWN if w.0 == VK_RETURN.0 as usize || w.0 == VK_ESCAPE.0 as usize => {
                if let Some(p) = page() {
                    p.end_edit(w.0 == VK_RETURN.0 as usize);
                }
                return LRESULT(0);
            }
            WM_CHAR if w.0 == 13 || w.0 == 27 => return LRESULT(0),
            WM_KILLFOCUS => {
                if let Some(p) = page() {
                    let r = DefSubclassProc(h, m, w, l);
                    if p.editing.borrow().is_some() {
                        p.end_edit(true);
                    }
                    return r;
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
                if let Some(x) = p.shown_prefs() {
                    x.set_rect(p.prefs_rect());
                }
                p.repaint();
            }
            WM_MOUSEMOVE => {
                let (x, y) = pos();
                let mut tme = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: h, dwHoverTime: 0 };
                let _ = TrackMouseEvent(&mut tme);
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
            // Oxide's own pages take the keys while they are shown.
            WM_SETFOCUS => {
                if let Some(x) = p.shown_prefs() {
                    x.focus();
                }
                // Back from Windows Terminal's settings, for example.
                if cfg::on(cfg::DEFAULT_TERMINAL) {
                    refresh();
                }
            }
            WM_LBUTTONUP => {
                let (x, y) = pos();
                p.click(x, y);
            }
            WM_MOUSEWHEEL => {
                let mut pt = POINT { x: (l.0 & 0xffff) as i16 as i32, y: (l.0 >> 16 & 0xffff) as i16 as i32 };
                let _ = ScreenToClient(h, &mut pt);
                if pt.x as f32 / s >= NAV_W
                    && let Some(x) = p.shown_prefs()
                {
                    SendMessageW(x.hwnd(), WM_MOUSEWHEEL, Some(w), Some(l));
                    return LRESULT(0);
                }
                p.wheel((w.0 >> 16) as i16 as f32 / 120.0 * 64.0, pt.x as f32 / s);
            }
            WM_CTLCOLOREDIT => {
                let t = p.app.theme.get();
                let dc = HDC(w.0 as _);
                SetTextColor(dc, t.text.colorref());
                SetBkColor(dc, t.field.colorref());
                return LRESULT(p.edit_brush.get().0 as isize);
            }
            WM_PWSH => {
                let st = *Box::from_raw(l.0 as *mut PwshState);
                *p.pwsh.borrow_mut() = st;
                p.app.terminal_settings_changed();
                p.rebuild();
            }
            _ => return DefWindowProcW(h, m, w, l),
        }
        LRESULT(0)
    }
}
