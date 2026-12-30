//! A terminal tab. ConPTY and the VT emulation come from alacritty_terminal;
//! profiles, colours, keys and behaviour follow Windows Terminal, and the
//! text is drawn with Direct2D and DirectWrite as Windows Terminal draws it.
pub mod config;
pub mod handoff;
pub mod json;
pub mod keep;
pub mod keys;
pub mod page;
pub mod pwsh;
pub mod run;

use crate::window::App;
use alacritty_terminal::event::{Event, EventListener, WindowSize};
use alacritty_terminal::event_loop::{EventLoop, EventLoopSender, Msg};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::{Config as TermConfig, Term, TermMode};
use alacritty_terminal::tty;
use alacritty_terminal::vte::ansi::{Color, CursorShape, CursorStyle, NamedColor, Processor, Rgb};
use config::{Profile, Scheme};
use keys::Mods;
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::DataExchange::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::*;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

/// Posted by the terminal's threads when there is something new to show.
const WM_TERM: u32 = WM_APP + 40;
const T_BLINK: usize = 1;
const T_KEEP: usize = 2;

/// What a terminal tab runs. Saved with the session, except for one-off
/// commands such as an installer.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Spec {
    /// A profile GUID or name; none means the default profile.
    pub profile: Option<String>,
    pub dir: Option<String>,
    /// Replaces the profile's command line.
    pub command: Option<String>,
    pub title: Option<String>,
    /// What the tab had when it was last open (keep.rs).
    pub keep: Option<String>,
    /// A console session Windows handed over (handoff/mod.rs).
    pub adopt: Option<u32>,
}
impl Spec {
    /// Neither saved with the session nor started again.
    fn one_off(&self) -> bool {
        self.command.is_some() || self.adopt.is_some()
    }
    pub const PREFIX: &'static str = "oxide:terminal";
    pub fn session(&self) -> Option<String> {
        if self.one_off() {
            return None;
        }
        let keep = self.keep.as_ref().map(|k| format!("#{k}")).unwrap_or_default();
        Some(format!("{}{keep}|{}|{}", Spec::PREFIX, self.profile.as_deref().unwrap_or(""), self.dir.as_deref().unwrap_or("")))
    }
    pub fn parse(s: &str) -> Option<Spec> {
        let rest = s.strip_prefix(Spec::PREFIX)?;
        let (keep, rest) = match rest.strip_prefix('#') {
            Some(r) => r.split_once('|').unwrap_or((r, "")),
            None => ("", rest.strip_prefix('|').unwrap_or(rest)),
        };
        let mut parts = rest.splitn(2, '|');
        let some = |s: Option<&str>| s.filter(|s| !s.is_empty()).map(str::to_string);
        Some(Spec { profile: some(parts.next()), dir: some(parts.next()), keep: Some(keep.to_string()).filter(|k| keep::valid(k)), ..Default::default() })
    }
}

#[derive(Clone)]
struct Proxy {
    hwnd: isize,
    tx: Sender<Event>,
    pending: Arc<AtomicBool>,
}
impl EventListener for Proxy {
    fn send_event(&self, e: Event) {
        if !matches!(e, Event::Wakeup | Event::MouseCursorDirty | Event::CursorBlinkingChange) {
            let _ = self.tx.send(e);
        }
        if !self.pending.swap(true, Ordering::SeqCst) {
            unsafe {
                let _ = PostMessageW(Some(HWND(self.hwnd as _)), WM_TERM, WPARAM(0), LPARAM(0));
            }
        }
    }
}

struct Size {
    cols: usize,
    lines: usize,
}
impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.lines
    }
    fn screen_lines(&self) -> usize {
        self.lines
    }
    fn columns(&self) -> usize {
        self.cols
    }
}

struct Fonts {
    formats: [IDWriteTextFormat; 4],
    cw: f32,
    ch: f32,
}

#[derive(Clone, Copy)]
struct Click {
    at: Instant,
    pos: (i32, i32),
    count: u8,
}

pub struct Terminal {
    hwnd: Cell<HWND>,
    app: &'static App,
    tab: u32,
    pub spec: Spec,
    pub profile: RefCell<Profile>,
    scheme: RefCell<Scheme>,
    term: Arc<FairMutex<Term<Proxy>>>,
    proxy: Proxy,
    events: Receiver<Event>,
    tx: RefCell<Option<EventLoopSender>>,
    fonts: RefCell<Option<Fonts>>,
    grid: Cell<(usize, usize)>,
    zoom: Cell<f32>,
    title: RefCell<String>,
    exited: Cell<bool>,
    focused: Cell<bool>,
    blink: Cell<bool>,
    skip_char: Cell<bool>,
    high: Cell<u16>,
    dragging: Cell<bool>,
    click: Cell<Option<Click>>,
    rt: RefCell<Option<(ID2D1HwndRenderTarget, ID2D1SolidColorBrush)>>,
    /// The shell, and what kind it is.
    pid: Cell<u32>,
    shell: Cell<run::Shell>,
    told: Arc<Mutex<keep::Told>>,
    /// The shell's folder when last seen.
    dir: RefCell<Option<String>>,
    keep: RefCell<Option<String>>,
    /// Variables that were changed before the last restart.
    back: RefCell<keep::Changes>,
    /// The environment at the first prompt; what differs later was changed.
    base: RefCell<Option<BTreeMap<String, String>>>,
    /// Something was shown since the contents were saved.
    fresh: Cell<bool>,
    kept_at: Cell<Instant>,
    /// Brought back, and nothing typed yet.
    untouched: Cell<bool>,
    /// The old text shows above the new shell, which starts on an empty
    /// screen: the size of the history then, and how far the view is moved.
    above: Cell<Option<(usize, usize)>>,
}

thread_local! {
    static ALL: RefCell<Vec<(isize, Weak<Terminal>)>> = const { RefCell::new(vec![]) };
    static D2D: RefCell<Option<(ID2D1Factory, IDWriteFactory)>> = const { RefCell::new(None) };
}
fn factories() -> Result<(ID2D1Factory, IDWriteFactory)> {
    D2D.with(|f| {
        if let Some(x) = &*f.borrow() {
            return Ok(x.clone());
        }
        let x = unsafe { (D2D1CreateFactory::<ID2D1Factory>(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?, DWriteCreateFactory::<IDWriteFactory>(DWRITE_FACTORY_TYPE_SHARED)?) };
        *f.borrow_mut() = Some(x.clone());
        Ok(x)
    })
}
fn find(h: HWND) -> Option<Rc<Terminal>> {
    ALL.with(|a| a.borrow().iter().find(|x| x.0 == h.0 as isize).and_then(|x| x.1.upgrade()))
}
/// True for the window of a terminal tab.
pub fn is_terminal(h: HWND) -> bool {
    ALL.with(|a| a.borrow().iter().any(|x| x.0 == h.0 as isize))
}

fn pack(c: Rgb) -> u32 {
    (c.r as u32) << 16 | (c.g as u32) << 8 | c.b as u32
}
fn unpack(c: u32) -> Rgb {
    Rgb { r: (c >> 16) as u8, g: (c >> 8) as u8, b: c as u8 }
}
fn d2d(c: u32) -> D2D1_COLOR_F {
    let f = |s: u32| ((c >> s) & 255) as f32 / 255.0;
    D2D1_COLOR_F { r: f(16), g: f(8), b: f(0), a: 1.0 }
}
fn dim(c: u32) -> u32 {
    let f = |s: u32| (((c >> s) & 255) * 2 / 3) << s;
    f(16) | f(8) | f(0)
}
/// The 256-colour palette beyond the scheme's 16.
fn indexed(i: u8) -> u32 {
    match i {
        16..=231 => {
            let n = i - 16;
            let v = |x: u8| if x == 0 { 0 } else { 55 + 40 * x as u32 };
            v(n / 36) << 16 | v(n / 6 % 6) << 8 | v(n % 6)
        }
        _ => {
            let g = 8 + 10 * (i.saturating_sub(232)) as u32;
            g << 16 | g << 8 | g
        }
    }
}

pub fn clipboard_text(h: HWND) -> Option<String> {
    unsafe {
        OpenClipboard(Some(h)).ok()?;
        let r = (|| {
            let g = GetClipboardData(13).ok()?;
            let p = GlobalLock(HGLOBAL(g.0)) as *const u16;
            if p.is_null() {
                return None;
            }
            let mut n = 0;
            while *p.add(n) != 0 {
                n += 1;
            }
            let s = String::from_utf16_lossy(std::slice::from_raw_parts(p, n));
            let _ = GlobalUnlock(HGLOBAL(g.0));
            Some(s)
        })();
        let _ = CloseClipboard();
        r
    }
}

impl Terminal {
    /// Creates the window and starts the shell.
    pub fn open(app: &'static App, tab: u32, spec: Spec, parent: HWND, rc: RECT) -> Result<Rc<Terminal>> {
        let s = config::current();
        let profile = spec.profile.as_deref().and_then(|p| s.profile(p)).cloned().unwrap_or_else(|| s.default_profile());
        let scheme = scheme_for(&s, &profile);
        let hwnd = unsafe {
            let inst = GetModuleHandleW(None)?;
            let wc = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(wndproc),
                hInstance: inst.into(),
                hCursor: LoadCursorW(None, IDC_IBEAM)?,
                lpszClassName: w!("OxideTerminal"),
                ..Default::default()
            };
            RegisterClassExW(&wc);
            let style = WS_CHILD | WS_CLIPSIBLINGS;
            CreateWindowExW(Default::default(), w!("OxideTerminal"), w!("Terminal"), style, rc.left, rc.top, rc.right - rc.left, rc.bottom - rc.top, Some(parent), None, Some(inst.into()), None)?
        };
        let (tx, events) = channel();
        let proxy = Proxy { hwnd: hwnd.0 as isize, tx, pending: Arc::new(AtomicBool::new(false)) };
        let cfg = term_config(&s, &profile);
        let term = Term::new(cfg, &Size { cols: 80, lines: 24 }, proxy.clone());
        let title = spec.title.clone().or_else(|| profile.str("tabTitle").map(str::to_string)).unwrap_or_else(|| profile.name.clone());
        let (dir, keep) = (spec.dir.clone(), spec.keep.clone());
        let t = Rc::new(Terminal {
            hwnd: Cell::new(hwnd),
            app,
            tab,
            spec,
            profile: RefCell::new(profile),
            scheme: RefCell::new(scheme),
            term: Arc::new(FairMutex::new(term)),
            proxy,
            events,
            tx: RefCell::new(None),
            fonts: RefCell::new(None),
            grid: Cell::new((80, 24)),
            zoom: Cell::new(1.0),
            title: RefCell::new(title),
            exited: Cell::new(false),
            focused: Cell::new(false),
            blink: Cell::new(true),
            skip_char: Cell::new(false),
            high: Cell::new(0),
            dragging: Cell::new(false),
            click: Cell::new(None),
            rt: RefCell::new(None),
            pid: Cell::new(0),
            shell: Cell::new(run::Shell::Other),
            told: Default::default(),
            dir: RefCell::new(dir),
            keep: RefCell::new(keep),
            back: Default::default(),
            base: Default::default(),
            fresh: Cell::new(false),
            kept_at: Cell::new(Instant::now()),
            untouched: Cell::new(false),
            above: Cell::new(None),
        });
        ALL.with(|a| a.borrow_mut().push((hwnd.0 as isize, Rc::downgrade(&t))));
        t.layout();
        t.bring_back();
        unsafe {
            SetTimer(Some(hwnd), T_KEEP, 2000, None);
        }
        if let Err(e) = t.spawn() {
            t.feed(&if t.spec.adopt.is_some() { "[this console has ended]\r\n".to_string() } else { format!("\x1b[0m[error {:#010x} when launching `{}']\r\n{}\r\n", e.raw_os_error().unwrap_or(0), t.command(), e) });
            t.exited.set(true);
        }
        Ok(t)
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd.get()
    }
    pub fn title(&self) -> String {
        self.title.borrow().clone()
    }
    /// The colour of the terminal's background, which its tab takes on.
    pub fn background(&self) -> u32 {
        let t = self.term.lock();
        t.colors()[NamedColor::Background].map(pack).unwrap_or(self.scheme.borrow().bg)
    }
    fn scale(&self) -> f32 {
        unsafe { GetDpiForWindow(self.hwnd()).max(96) as f32 / 96.0 }
    }
    fn command(&self) -> String {
        self.spec.command.clone().unwrap_or_else(|| self.profile.borrow().commandline())
    }

    /// Shows a session that is already there instead of a new one.
    fn adopt(&self, id: u32) -> std::io::Result<()> {
        let s = handoff::take(id).ok_or(std::io::ErrorKind::NotFound)?;
        let (cols, lines) = self.grid.get();
        // Closing the tab asks first while its program runs.
        self.pid.set(s.pid());
        if handoff::test() {
            crate::session::log(&format!("handoff: session {id} in tab {} window {} grid {cols}x{lines}", self.tab, self.hwnd().0 as usize));
        }
        let el = EventLoop::new(self.term.clone(), self.proxy.clone(), s.attach(self.window_size(), self.app.hwnd())?, true, false)?;
        *self.tx.borrow_mut() = Some(el.channel());
        el.spawn();
        Ok(())
    }
    /// What the tab showed when its session ended, for the test.
    fn record_end(&self, id: u32, code: Option<i32>) {
        let t = self.term.lock();
        let from = Point::new(Line(-(t.grid().history_size() as i32)), Column(0));
        let text = t.bounds_to_string(from, Point::new(Line(t.screen_lines() as i32 - 1), Column(t.columns() - 1)));
        let _ = std::fs::write(crate::shell::data_dir().join(format!("handoff-{id}.txt")), text);
        crate::session::log(&format!("handoff: session {id} ended with {code:?}"));
    }

    fn spawn(&self) -> std::io::Result<()> {
        if let Some(id) = self.spec.adopt {
            return self.adopt(id);
        }
        let p = self.profile.borrow().clone();
        let mut cmd = self.command();
        let mut dir = self.dir.borrow().clone().or_else(|| p.starting_directory());
        let shell = run::shell_of(&cmd);
        let wsl = shell == run::Shell::Wsl;
        if dir.as_deref() == Some("~") {
            if wsl {
                cmd += " --cd ~";
            }
            dir = None;
        }
        let dir = dir.map(std::path::PathBuf::from).filter(|d| d.is_dir());
        let mut env = std::collections::HashMap::new();
        env.insert("WT_SESSION".to_string(), config::new_guid().trim_matches(['{', '}']).to_string());
        env.insert("WT_PROFILE_ID".to_string(), p.guid.clone());
        // One-off commands run as they are.
        if self.spec.command.is_none() {
            keep::hook(shell, &mut cmd, &mut env, &self.back.borrow(), self.spec.keep.is_some());
        }
        let opts = tty::Options { shell: Some(tty::Shell::new(cmd, vec![])), working_directory: dir, drain_on_exit: true, env, escape_args: false };
        let pty = tty::new(&opts, self.window_size(), 0)?;
        self.pid.set(pty.child_watcher().pid().map_or(0, |p| p.get()));
        self.shell.set(shell);
        *self.told.lock().unwrap() = Default::default();
        *self.base.borrow_mut() = None;
        let el = EventLoop::new(self.term.clone(), self.proxy.clone(), keep::Tap::new(pty, self.told.clone()), true, false)?;
        *self.tx.borrow_mut() = Some(el.channel());
        self.exited.set(false);
        el.spawn();
        Ok(())
    }

    /// Shows text as if the program had written it.
    fn feed(&self, s: &str) {
        let mut t = self.term.lock();
        let mut p: Processor = Processor::new();
        p.advance(&mut *t, s.as_bytes());
        drop(t);
        self.invalidate();
    }

    // ----- closing and coming back -----

    /// The programs that would end with this tab. In WSL only one that has
    /// the whole screen can be seen.
    pub fn programs(&self) -> Vec<String> {
        if self.pid.get() == 0 || self.exited.get() {
            return vec![];
        }
        if self.shell.get() == run::Shell::Wsl {
            let full = self.term.lock().mode().contains(TermMode::ALT_SCREEN);
            return if full { vec!["a full-screen program".into()] } else { vec![] };
        }
        run::programs(self.pid.get(), self.shell.get() == run::Shell::Other)
    }
    /// How the tab opens again: with the folder the shell is in now.
    pub fn spec_now(&self) -> Spec {
        if self.spec.one_off() {
            return self.spec.clone();
        }
        let told = self.told.lock().unwrap().dir.clone();
        let quiet = self.pid.get() == 0 || self.exited.get() || matches!(self.shell.get(), run::Shell::PowerShell | run::Shell::Pwsh | run::Shell::Wsl);
        let seen = told.or_else(|| if quiet { None } else { run::inside(self.pid.get()).map(|i| i.0) });
        if seen.is_some() {
            *self.dir.borrow_mut() = seen;
        }
        let guid = self.profile.borrow().guid.clone();
        Spec { profile: Some(guid).filter(|g| !g.is_empty()).or(self.spec.profile.clone()), dir: self.dir.borrow().clone(), keep: self.keep.borrow().clone(), title: self.spec.title.clone(), command: None, adopt: None }
    }
    /// Saves the text and the changed variables for the next start.
    pub fn keep(&self) {
        // After `end` it was saved already.
        if self.spec.one_off() || self.ended() {
            return;
        }
        if !crate::settings::on(crate::settings::TERM_KEEP) {
            if let Some(id) = self.keep.take() {
                keep::forget(&id);
            }
            return;
        }
        self.fresh.set(false);
        self.kept_at.set(Instant::now());
        // Nothing was done since it came back: no need for a second prompt.
        if self.untouched.get() {
            return;
        }
        let mut env = self.back.borrow().clone();
        if let Some(base) = &*self.base.borrow()
            && !self.exited.get()
            && let Some((_, now)) = run::inside(self.pid.get())
        {
            env.extend(now.iter().filter(|(k, v)| base.get(*k) != Some(v)).map(|(k, v)| (k.clone(), Some(v.clone()))));
            env.extend(base.keys().filter(|k| !now.contains_key(*k)).map(|k| (k.clone(), None)));
        }
        let id = self.keep.borrow_mut().get_or_insert_with(crate::session::new_id).clone();
        let text = keep::dump(&mut self.term.lock());
        keep::save(&id, &keep::Kept { text, env });
    }
    /// Every two seconds; a crash loses at most the last ten.
    fn keep_soon(&self) {
        if self.pid.get() == 0 || self.spec.one_off() {
            return;
        }
        if self.base.borrow().is_none() && self.shell.get() == run::Shell::Cmd && self.programs().is_empty() {
            *self.base.borrow_mut() = run::inside(self.pid.get()).map(|i| i.1);
        }
        if self.fresh.get() && self.kept_at.get().elapsed() >= Duration::from_secs(10) {
            self.keep();
            self.app.tab_changed_any();
        }
    }
    /// Ends the shell before the window closes, and says so.
    pub fn end(&self) {
        self.keep();
        if let Some(tx) = self.tx.borrow_mut().take() {
            let _ = tx.send(Msg::Shutdown);
        }
        self.exited.set(true);
        self.pid.set(0);
        self.feed("\x1b[0m\r\n[ended, because Oxide is about to close]\r\n");
    }
    pub fn ended(&self) -> bool {
        self.pid.get() == 0 && self.exited.get()
    }
    fn bring_back(&self) {
        let id = self.keep.borrow().clone().filter(|_| crate::settings::on(crate::settings::TERM_KEEP));
        let Some(k) = id.and_then(|id| keep::load(&id)) else { return };
        *self.back.borrow_mut() = k.env;
        self.untouched.set(true);
        if k.text.is_empty() {
            return;
        }
        self.feed(&k.text);
        // All of it moves above the screen: the new shell believes that its
        // screen is empty.
        let (row, lines) = {
            let t = self.term.lock();
            let c = t.grid().cursor.point;
            (c.line.0 as usize + (c.column.0 > 0) as usize, t.screen_lines())
        };
        self.feed(&format!("\x1b[0m\x1b[{lines};1H{}\x1b[H", "\n".repeat(row)));
        let hist = self.term.lock().grid().history_size();
        self.above.set(Some((hist, 0)));
        self.show_above(true);
    }
    /// Keeps the old text in view right above the new shell's, until that
    /// fills the screen or clears it. Unless `force`, a user who has scrolled
    /// is left alone.
    fn show_above(&self, force: bool) {
        let Some((hist, at)) = self.above.get() else { return };
        let mut t = self.term.lock();
        let now = t.grid().display_offset();
        if t.mode().contains(TermMode::ALT_SCREEN) || t.grid().history_size() != hist {
            self.above.set(None);
            if now == at || force {
                t.scroll_display(Scroll::Bottom);
            }
            return;
        }
        if now != at && !force {
            return;
        }
        let (rows, cols) = (t.screen_lines() as i32, t.columns());
        let used = (0..rows).rev().find(|l| (0..cols).any(|c| !matches!(t.grid()[Line(*l)][Column(c)].c, ' ' | '\0'))).unwrap_or(0).max(t.grid().cursor.point.line.0);
        let want = hist.min((rows - 1 - used).max(0) as usize);
        // Scrolling sends an event, which leads here again.
        if want != now {
            t.scroll_display(Scroll::Delta(want as i32 - now as i32));
        }
        self.above.set(Some((hist, want)));
    }

    pub fn send(&self, bytes: Vec<u8>) {
        if bytes.is_empty() {
            return;
        }
        if let Some(tx) = &*self.tx.borrow() {
            let _ = tx.send(Msg::Input(bytes.into()));
        }
    }
    /// Typing returns to the newest output and ends a selection.
    fn typed(&self, bytes: Vec<u8>) {
        self.untouched.set(false);
        {
            let mut t = self.term.lock();
            if self.profile.borrow().flag("snapOnInput") {
                t.scroll_display(Scroll::Bottom);
            }
            t.selection = None;
        }
        self.show_above(true);
        self.blink.set(true);
        self.restart_blink();
        self.send(bytes);
        self.invalidate();
    }

    pub fn destroy(&self) {
        if let Some(tx) = self.tx.borrow_mut().take() {
            let _ = tx.send(Msg::Shutdown);
        }
        let h = self.hwnd.replace(HWND::default());
        ALL.with(|a| a.borrow_mut().retain(|x| x.0 != h.0 as isize));
        unsafe {
            let _ = DestroyWindow(h);
        }
    }

    /// Takes new settings, for example from the settings page.
    pub fn settings_changed(&self) {
        let s = config::current();
        let guid = self.profile.borrow().guid.clone();
        if let Some(p) = s.profile(&guid) {
            *self.profile.borrow_mut() = p.clone();
        }
        *self.scheme.borrow_mut() = scheme_for(&s, &self.profile.borrow());
        self.term.lock().set_options(term_config(&s, &self.profile.borrow()));
        *self.fonts.borrow_mut() = None;
        self.layout();
        self.invalidate();
    }

    fn invalidate(&self) {
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd()), None, false);
        }
    }

    // ----- size -----

    fn fonts(&self) -> Result<std::cell::Ref<'_, Fonts>> {
        if self.fonts.borrow().is_none() {
            let f = make_fonts(&self.profile.borrow(), self.scale() * self.zoom.get())?;
            *self.fonts.borrow_mut() = Some(f);
        }
        Ok(std::cell::Ref::map(self.fonts.borrow(), |f| f.as_ref().unwrap()))
    }
    fn padding(&self) -> [f32; 4] {
        let s = self.scale();
        self.profile.borrow().padding().map(|p| p * s)
    }
    fn cell(&self) -> (f32, f32) {
        self.fonts().map(|f| (f.cw, f.ch)).unwrap_or((8.0, 16.0))
    }
    fn window_size(&self) -> WindowSize {
        let (cols, lines) = self.grid.get();
        let (cw, ch) = self.cell();
        WindowSize { num_lines: lines as u16, num_cols: cols as u16, cell_width: cw as u16, cell_height: ch as u16 }
    }
    fn layout(&self) {
        let mut r = RECT::default();
        unsafe {
            let _ = GetClientRect(self.hwnd(), &mut r);
        }
        if let Some((rt, _)) = &*self.rt.borrow() {
            unsafe {
                let _ = rt.Resize(&D2D_SIZE_U { width: r.right as u32, height: r.bottom as u32 });
            }
        }
        if r.right <= 0 || r.bottom <= 0 {
            return;
        }
        let (cw, ch) = self.cell();
        let p = self.padding();
        let cols = (((r.right as f32 - p[0] - p[2]) / cw).floor() as usize).max(2);
        let lines = (((r.bottom as f32 - p[1] - p[3]) / ch).floor() as usize).max(1);
        if (cols, lines) != self.grid.get() {
            self.grid.set((cols, lines));
            self.term.lock().resize(Size { cols, lines });
            if self.above.take().is_some() {
                self.term.lock().scroll_display(Scroll::Bottom);
            }
            if let Some(tx) = &*self.tx.borrow() {
                let _ = tx.send(Msg::Resize(self.window_size()));
            }
        }
        self.invalidate();
    }
    pub fn zoom(&self, d: f32) {
        self.zoom.set(if d == 0.0 { 1.0 } else { (self.zoom.get() + d).clamp(0.3, 6.0) });
        *self.fonts.borrow_mut() = None;
        self.layout();
    }
    pub fn scroll(&self, s: Scroll) {
        self.term.lock().scroll_display(s);
        self.invalidate();
    }

    // ----- clipboard -----

    pub fn has_selection(&self) -> bool {
        self.term.lock().selection.as_ref().is_some_and(|s| !s.is_empty())
    }
    pub fn copy(&self) -> bool {
        let text = {
            let mut t = self.term.lock();
            let s = t.selection_to_string();
            t.selection = None;
            s
        };
        self.invalidate();
        match text.filter(|s| !s.is_empty()) {
            Some(s) => {
                crate::context::set_clipboard(self.hwnd(), &s);
                true
            }
            None => false,
        }
    }
    pub fn paste(&self) {
        let Some(text) = clipboard_text(self.hwnd()) else { return };
        let s = config::current();
        let bracketed = self.term.lock().mode().contains(TermMode::BRACKETED_PASTE);
        let lines = text.trim_end().contains('\n');
        if lines && !bracketed && s.globals.get("warning.multiLinePaste").and_then(serde_json::Value::as_bool).unwrap_or(true) {
            let m = w!("You are about to paste text that contains multiple lines. If you paste this text into your shell, it may result in the unexpected execution of commands.\n\nDo you wish to continue?");
            if unsafe { MessageBoxW(Some(self.app.hwnd()), m, w!("Warning"), MB_YESNO | MB_ICONWARNING) } != IDYES {
                return;
            }
        }
        self.typed(keys::paste_bytes(&text, bracketed, s.flag("trimPaste")));
    }
    pub fn select_all(&self) {
        let mut t = self.term.lock();
        let (cols, lines, hist) = (t.columns(), t.screen_lines(), t.grid().history_size());
        let mut sel = Selection::new(SelectionType::Simple, Point::new(Line(-(hist as i32)), Column(0)), Side::Left);
        sel.update(Point::new(Line(lines as i32 - 1), Column(cols - 1)), Side::Right);
        t.selection = Some(sel);
        drop(t);
        self.invalidate();
    }

    // ----- events from the terminal threads -----

    fn pump(&self) {
        self.proxy.pending.store(false, Ordering::SeqCst);
        while let Ok(e) = self.events.try_recv() {
            match e {
                Event::Title(t) => {
                    let p = self.profile.borrow();
                    if !p.flag("suppressApplicationTitle") && p.str("tabTitle").is_none() && self.spec.title.is_none() {
                        drop(p);
                        *self.title.borrow_mut() = t;
                        self.app.tab_changed(self.tab);
                    }
                }
                Event::ResetTitle => {
                    let n = self.profile.borrow().name.clone();
                    *self.title.borrow_mut() = n;
                    self.app.tab_changed(self.tab);
                }
                Event::ClipboardStore(_, s) => crate::context::set_clipboard(self.hwnd(), &s),
                Event::ClipboardLoad(_, f) => {
                    if let Some(t) = clipboard_text(self.hwnd()) {
                        self.send(f(&t).into_bytes());
                    }
                }
                Event::ColorRequest(i, f) => {
                    let c = self.palette(i);
                    self.send(f(unpack(c)).into_bytes());
                }
                Event::PtyWrite(s) => self.send(s.into_bytes()),
                Event::TextAreaSizeRequest(f) => self.send(f(self.window_size()).into_bytes()),
                Event::Bell => self.bell(),
                Event::ChildExit(status) => self.child_exit(status.code()),
                Event::Exit if !self.exited.get() => self.child_exit(None),
                _ => {}
            }
        }
        self.fresh.set(true);
        // The first prompt: the user's profile has run.
        if self.base.borrow().is_none() && matches!(self.shell.get(), run::Shell::PowerShell | run::Shell::Pwsh) && self.told.lock().unwrap().prompts > 0 {
            *self.base.borrow_mut() = run::inside(self.pid.get()).map(|i| i.1);
        }
        self.show_above(false);
        self.invalidate();
    }
    fn child_exit(&self, code: Option<i32>) {
        if self.exited.replace(true) {
            return;
        }
        self.tx.borrow_mut().take();
        if let Some(id) = self.spec.adopt.filter(|_| handoff::test()) {
            self.record_end(id, code);
        }
        let close = match self.profile.borrow().close_on_exit() {
            "always" => true,
            "never" => false,
            _ => code == Some(0) || self.spec.command.is_none() && code.is_none(),
        };
        if close && self.spec.command.is_none() {
            self.app.close_tab_soon(self.tab);
            return;
        }
        let c = code.unwrap_or(0);
        let again = if self.spec.adopt.is_some() { "" } else { ", or press Enter to restart" };
        self.feed(&format!(
            "\x1b[0m\r\n[process exited with code {c} ({:#010x})]\r\nYou can now close this terminal with Ctrl+D{again}.\r\n",
            c as u32
        ));
        self.app.tab_changed(self.tab);
    }
    fn bell(&self) {
        let style = self.profile.borrow().bell().to_string();
        unsafe {
            if style == "audible" || style == "all" {
                let _ = windows::Win32::System::Diagnostics::Debug::MessageBeep(MB_OK);
            }
            if style != "audible" && style != "none" {
                let f = FLASHWINFO { cbSize: size_of::<FLASHWINFO>() as u32, hwnd: self.app.hwnd(), dwFlags: FLASHW_TRAY | FLASHW_TIMERNOFG, uCount: 0, dwTimeout: 0 };
                let _ = FlashWindowEx(&f);
            }
        }
    }
    fn palette(&self, i: usize) -> u32 {
        let t = self.term.lock();
        if let Some(c) = t.colors()[i] {
            return pack(c);
        }
        let s = self.scheme.borrow();
        match i {
            0..16 => s.ansi[i],
            16..256 => indexed(i as u8),
            256 => s.fg,
            257 => s.bg,
            258 => s.cursor,
            259..267 => dim(s.ansi[i - 259]),
            267 => s.fg,
            268 => dim(s.fg),
            _ => s.fg,
        }
    }

    // ----- keyboard -----

    fn mods() -> Mods {
        let down = |k: VIRTUAL_KEY| unsafe { GetKeyState(k.0 as i32) } < 0;
        Mods { shift: down(VK_SHIFT), alt: down(VK_MENU), ctrl: down(VK_CONTROL) }
    }
    fn key_down(&self, key: u16) -> bool {
        let m = Terminal::mods();
        if self.exited.get() && self.tx.borrow().is_none() && self.spec.command.is_none() {
            if self.spec.adopt.is_none() && key == keys::vk::RETURN && !m.ctrl && !m.alt {
                self.skip_char.set(true);
                self.feed("\r\n");
                if self.spawn().is_err() {
                    self.exited.set(true);
                }
                return true;
            }
            if key == b'D' as u16 && m.ctrl {
                self.skip_char.set(true);
                self.app.close_tab_soon(self.tab);
                return true;
            }
        }
        let app_cursor = self.term.lock().mode().contains(TermMode::APP_CURSOR);
        match keys::special(key, m, app_cursor) {
            Some(b) => {
                self.skip_char.set(matches!(key, keys::vk::TAB | keys::vk::SPACE));
                self.typed(b);
                true
            }
            None => false,
        }
    }
    fn char_in(&self, unit: u16, alt: bool) {
        if self.skip_char.replace(false) {
            return;
        }
        if (0xD800..0xDC00).contains(&unit) {
            self.high.set(unit);
            return;
        }
        let c = if (0xDC00..0xE000).contains(&unit) {
            char::decode_utf16([self.high.replace(0), unit]).next().and_then(|r| r.ok())
        } else {
            char::from_u32(unit as u32)
        };
        if let Some(c) = c {
            if self.exited.get() && self.tx.borrow().is_none() {
                return;
            }
            self.typed(keys::char_bytes(c, Terminal::mods().ctrl, alt));
        }
    }

    // ----- mouse -----

    /// The cell under a client point, and which half of it.
    fn cell_at(&self, x: i32, y: i32) -> (Point, Side, usize, usize) {
        let (cw, ch) = self.cell();
        let p = self.padding();
        let (cols, lines) = self.grid.get();
        let fx = (x as f32 - p[0]) / cw;
        let col = (fx.max(0.0) as usize).min(cols - 1);
        let row = (((y as f32 - p[1]) / ch).max(0.0) as usize).min(lines - 1);
        let side = if fx - fx.floor() < 0.5 { Side::Left } else { Side::Right };
        let off = self.term.lock().grid().display_offset() as i32;
        (Point::new(Line(row as i32 - off), Column(col)), side, col, row)
    }
    /// Reports the mouse to a program that asked for it. Shift keeps the
    /// mouse for selecting, as in Windows Terminal.
    fn report(&self, button: u8, motion: bool, press: bool, x: i32, y: i32) -> bool {
        let m = Terminal::mods();
        let mode = *self.term.lock().mode();
        let wants = if motion { mode.intersects(TermMode::MOUSE_DRAG | TermMode::MOUSE_MOTION) } else { mode.intersects(TermMode::MOUSE_MODE) };
        if !wants || m.shift {
            return false;
        }
        let (_, _, col, row) = self.cell_at(x, y);
        if let Some(b) = keys::mouse(button, m, motion, col, row, press, mode.contains(TermMode::SGR_MOUSE)) {
            self.send(b);
        }
        true
    }
    fn mouse_down(&self, x: i32, y: i32) {
        unsafe {
            let _ = SetFocus(Some(self.hwnd()));
            SetCapture(self.hwnd());
        }
        if self.report(0, false, true, x, y) {
            return;
        }
        let now = Instant::now();
        let dbl = Duration::from_millis(unsafe { GetDoubleClickTime() } as u64);
        let count = match self.click.get() {
            Some(c) if now - c.at < dbl && (c.pos.0 - x).abs() < 4 && (c.pos.1 - y).abs() < 4 => c.count % 3 + 1,
            _ => 1,
        };
        self.click.set(Some(Click { at: now, pos: (x, y), count }));
        let (pt, side, _, _) = self.cell_at(x, y);
        let mut t = self.term.lock();
        if Terminal::mods().shift
            && let Some(s) = t.selection.as_mut()
        {
            s.update(pt, side);
        } else {
            let ty = match count {
                2 => SelectionType::Semantic,
                3 => SelectionType::Lines,
                _ => SelectionType::Simple,
            };
            t.selection = Some(Selection::new(ty, pt, side));
        }
        drop(t);
        self.dragging.set(true);
        self.invalidate();
    }
    fn mouse_move(&self, x: i32, y: i32, buttons: bool) {
        if buttons && self.report(32, true, true, x, y) {
            return;
        }
        if !self.dragging.get() {
            return;
        }
        let (pt, side, _, row) = self.cell_at(x, y);
        let (_, lines) = self.grid.get();
        {
            let mut t = self.term.lock();
            // Dragging past an edge scrolls.
            if y < 0 {
                t.scroll_display(Scroll::Delta(1));
            } else if row + 1 >= lines && y as f32 > self.padding()[1] + lines as f32 * self.cell().1 {
                t.scroll_display(Scroll::Delta(-1));
            }
            if let Some(s) = t.selection.as_mut() {
                s.update(pt, side);
            }
        }
        self.invalidate();
    }
    fn mouse_up(&self, x: i32, y: i32) {
        unsafe {
            let _ = ReleaseCapture();
        }
        if self.report(0, false, false, x, y) {
            return;
        }
        if self.dragging.replace(false) {
            let mut t = self.term.lock();
            if t.selection.as_ref().is_some_and(|s| s.is_empty()) {
                t.selection = None;
            }
            drop(t);
            if config::current().flag("copyOnSelect") && self.has_selection() {
                let s = self.term.lock().selection_to_string();
                if let Some(s) = s {
                    crate::context::set_clipboard(self.hwnd(), &s);
                }
            }
            self.invalidate();
        }
    }
    /// Right click copies a selection, or pastes, as in Windows Terminal.
    fn right_click(&self, x: i32, y: i32) {
        if self.report(2, false, true, x, y) {
            self.report(2, false, false, x, y);
            return;
        }
        if !self.copy() {
            self.paste();
        }
    }
    fn wheel(&self, delta: i16, x: i32, y: i32) {
        let m = Terminal::mods();
        if m.ctrl {
            self.zoom(if delta > 0 { 0.1 } else { -0.1 });
            return;
        }
        let up = delta > 0;
        let mut pt = POINT { x, y };
        unsafe {
            let _ = ScreenToClient(self.hwnd(), &mut pt);
        }
        if self.report(if up { 64 } else { 65 }, false, true, pt.x, pt.y) {
            return;
        }
        let lines = (delta as i32).abs() * 3 / 120;
        let mode = *self.term.lock().mode();
        if mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL) {
            let k = if mode.contains(TermMode::APP_CURSOR) { if up { "\x1bOA" } else { "\x1bOB" } } else if up { "\x1b[A" } else { "\x1b[B" };
            self.send(k.repeat(lines.max(1) as usize).into_bytes());
            return;
        }
        self.scroll(Scroll::Delta(if up { lines.max(1) } else { -lines.max(1) }));
    }

    fn restart_blink(&self) {
        unsafe {
            let ms = GetCaretBlinkTime();
            if self.focused.get() && ms != u32::MAX {
                SetTimer(Some(self.hwnd()), T_BLINK, ms.max(100), None);
            } else {
                let _ = KillTimer(Some(self.hwnd()), T_BLINK);
            }
        }
    }
    fn set_focus(&self, on: bool) {
        self.focused.set(on);
        self.blink.set(true);
        self.restart_blink();
        let report = {
            let mut t = self.term.lock();
            t.is_focused = on;
            t.mode().contains(TermMode::FOCUS_IN_OUT)
        };
        if report {
            self.send(if on { b"\x1b[I".to_vec() } else { b"\x1b[O".to_vec() });
        }
        self.invalidate();
    }

    // ----- painting -----

    fn target(&self) -> Result<(ID2D1HwndRenderTarget, ID2D1SolidColorBrush)> {
        if let Some(x) = &*self.rt.borrow() {
            return Ok(x.clone());
        }
        let (f, _) = factories()?;
        let mut r = RECT::default();
        unsafe {
            let _ = GetClientRect(self.hwnd(), &mut r);
        }
        let props = D2D1_RENDER_TARGET_PROPERTIES { dpiX: 96.0, dpiY: 96.0, ..Default::default() };
        let hp = D2D1_HWND_RENDER_TARGET_PROPERTIES {
            hwnd: self.hwnd(),
            pixelSize: D2D_SIZE_U { width: r.right.max(1) as u32, height: r.bottom.max(1) as u32 },
            presentOptions: D2D1_PRESENT_OPTIONS_NONE,
        };
        let rt = unsafe { f.CreateHwndRenderTarget(&props, &hp)? };
        let b = unsafe { rt.CreateSolidColorBrush(&d2d(0xffffff), None)? };
        *self.rt.borrow_mut() = Some((rt.clone(), b.clone()));
        Ok((rt, b))
    }

    fn paint(&self) -> Result<()> {
        let (rt, brush) = self.target()?;
        let fonts = self.fonts()?;
        let (cw, ch) = (fonts.cw, fonts.ch);
        let pad = self.padding();
        let scheme = self.scheme.borrow().clone();
        let (bright_bold, bold_weight, aa) = {
            let p = self.profile.borrow();
            (p.bright_bold(), p.bold_weight(), p.antialiasing().to_string())
        };
        let focused = self.focused.get();
        let fill = |r: D2D_RECT_F, c: u32| unsafe {
            brush.SetColor(&d2d(c));
            rt.FillRectangle(&r, &brush);
        };
        let rect = |x0: f32, y0: f32, x1: f32, y1: f32| D2D_RECT_F { left: x0.round(), top: y0.round(), right: x1.round(), bottom: y1.round() };

        let t = self.term.lock();
        let content = t.renderable_content();
        let colors = content.colors;
        let named = |n: usize| -> u32 {
            if let Some(c) = colors[n] {
                return pack(c);
            }
            match n {
                0..16 => scheme.ansi[n],
                256 | 267 => scheme.fg,
                257 => scheme.bg,
                258 => scheme.cursor,
                259..267 => dim(scheme.ansi[n - 259]),
                _ => dim(scheme.fg),
            }
        };
        let resolve = |c: Color| -> u32 {
            match c {
                Color::Spec(rgb) => pack(rgb),
                Color::Named(n) => named(n as usize),
                Color::Indexed(i) if i < 16 => named(i as usize),
                Color::Indexed(i) => colors[i as usize].map(pack).unwrap_or_else(|| indexed(i)),
            }
        };
        let bg0 = named(257);
        let sel_bg = scheme.selection;
        let (cols, lines) = (t.columns(), t.screen_lines());
        let offset = content.display_offset;
        let cursor = content.cursor;
        let cursor_row = cursor.point.line.0 + offset as i32;
        let style = t.cursor_style();
        let sel = content.selection;

        struct Cl {
            text: String,
            fg: u32,
            bg: u32,
            flags: Flags,
        }
        let mut rows: Vec<Vec<Cl>> = (0..lines).map(|_| Vec::with_capacity(cols)).collect();
        for ind in content.display_iter {
            let row = ind.point.line.0 + offset as i32;
            if row < 0 || row as usize >= lines {
                continue;
            }
            let cell = ind.cell;
            let mut fg = match cell.fg {
                Color::Named(n) if bright_bold && cell.flags.contains(Flags::BOLD) && (n as usize) < 8 => named(n as usize + 8),
                Color::Indexed(i) if bright_bold && cell.flags.contains(Flags::BOLD) && i < 8 => named(i as usize + 8),
                c => resolve(c),
            };
            let mut bg = resolve(cell.bg);
            if cell.flags.contains(Flags::INVERSE) {
                std::mem::swap(&mut fg, &mut bg);
            }
            if cell.flags.contains(Flags::DIM) {
                fg = dim(fg);
            }
            if sel.is_some_and(|s| s.contains(ind.point)) {
                bg = sel_bg;
                fg = if luma(sel_bg) > 140 { 0x000000 } else { 0xffffff };
            }
            let mut text = String::new();
            text.push(if cell.c == '\0' { ' ' } else { cell.c });
            if let Some(z) = cell.zerowidth() {
                text.extend(z);
            }
            rows[row as usize].push(Cl { text, fg, bg, flags: cell.flags });
        }

        unsafe {
            rt.BeginDraw();
            rt.SetAntialiasMode(D2D1_ANTIALIAS_MODE_ALIASED);
            rt.SetTextAntialiasMode(match aa.as_str() {
                "cleartype" => D2D1_TEXT_ANTIALIAS_MODE_CLEARTYPE,
                "aliased" => D2D1_TEXT_ANTIALIAS_MODE_ALIASED,
                _ => D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
            });
            rt.Clear(Some(&d2d(bg0)));
        }
        let block = focused && matches!(style.shape, CursorShape::Block);
        for (r, cells) in rows.iter().enumerate() {
            let y = pad[1] + r as f32 * ch;
            let x_of = |c: usize| pad[0] + c as f32 * cw;
            // Backgrounds, merged into runs.
            let mut c = 0;
            while c < cells.len() {
                let bg = cells[c].bg;
                let start = c;
                while c < cells.len() && cells[c].bg == bg {
                    c += 1;
                }
                if bg != bg0 {
                    fill(rect(x_of(start), y, x_of(c), y + ch), bg);
                }
            }
            let cursor_col = (cursor_row == r as i32 && block).then_some(cursor.point.column.0);
            if let Some(cc) = cursor_col
                && self.blink.get()
            {
                let wide = cells.get(cc).is_some_and(|x| x.flags.contains(Flags::WIDE_CHAR));
                fill(rect(x_of(cc), y, x_of(cc + 1 + wide as usize), y + ch), scheme.cursor);
            }
            // Text, in runs of one colour and style.
            let mut c = 0;
            while c < cells.len() {
                let cl = &cells[c];
                if cl.flags.contains(Flags::WIDE_CHAR_SPACER) || cl.flags.contains(Flags::HIDDEN) {
                    c += 1;
                    continue;
                }
                let style_of = |f: Flags| (f.contains(Flags::BOLD) && bold_weight) as usize + 2 * f.contains(Flags::ITALIC) as usize;
                let at_cursor = |i: usize| cursor_col == Some(i) && self.blink.get();
                let (fg, st) = (cl.fg, style_of(cl.flags));
                let start = c;
                let mut text = String::new();
                let mut width = 0;
                loop {
                    let x = &cells[c];
                    text.push_str(&x.text);
                    let w = if x.flags.contains(Flags::WIDE_CHAR) { 2 } else { 1 };
                    width += w;
                    c += w;
                    if w == 2 || at_cursor(c - w) || c >= cells.len() {
                        break;
                    }
                    let n = &cells[c];
                    if n.fg != fg || style_of(n.flags) != st || n.flags.intersects(Flags::WIDE_CHAR | Flags::WIDE_CHAR_SPACER | Flags::HIDDEN) || at_cursor(c) {
                        break;
                    }
                }
                let color = if at_cursor(start) { cells.get(start).map_or(bg0, |x| x.bg) } else { fg };
                if text.trim().is_empty() {
                    continue;
                }
                let u: Vec<u16> = text.encode_utf16().collect();
                let r = D2D_RECT_F { left: x_of(start), top: y, right: x_of(start + width) + cw * 4.0, bottom: y + ch };
                unsafe {
                    brush.SetColor(&d2d(color));
                    rt.DrawText(&u, &fonts.formats[st], &r, &brush, D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT, DWRITE_MEASURING_MODE_NATURAL);
                }
                // Lines under and through the text.
                let f = cells[start].flags;
                let line = (ch / 16.0).max(1.0).round();
                if f.intersects(Flags::ALL_UNDERLINES) {
                    fill(rect(x_of(start), y + ch - 2.0 * line, x_of(start + width), y + ch - line), color);
                    if f.contains(Flags::DOUBLE_UNDERLINE) {
                        fill(rect(x_of(start), y + ch - 4.0 * line, x_of(start + width), y + ch - 3.0 * line), color);
                    }
                }
                if f.contains(Flags::STRIKEOUT) {
                    fill(rect(x_of(start), y + ch / 2.0, x_of(start + width), y + ch / 2.0 + line), color);
                }
            }
            // Other cursor shapes are drawn over the text.
            if cursor_row == r as i32 && !block && style.shape != CursorShape::Hidden && (self.blink.get() || !focused) {
                let x0 = x_of(cursor.point.column.0);
                let x1 = x0 + cw;
                let th = (self.scale() * 1.5).round().max(1.0);
                let shape = if focused { self.profile.borrow().cursor_shape().to_string() } else { "emptyBox".into() };
                let cc = scheme.cursor;
                match shape.as_str() {
                    "underscore" => fill(rect(x0, y + ch - th, x1, y + ch), cc),
                    "doubleUnderscore" => {
                        fill(rect(x0, y + ch - th, x1, y + ch), cc);
                        fill(rect(x0, y + ch - 3.0 * th, x1, y + ch - 2.0 * th), cc);
                    }
                    "vintage" => fill(rect(x0, y + ch * 0.75, x1, y + ch), cc),
                    "emptyBox" | "filledBox" => {
                        fill(rect(x0, y, x1, y + th), cc);
                        fill(rect(x0, y + ch - th, x1, y + ch), cc);
                        fill(rect(x0, y, x0 + th, y + ch), cc);
                        fill(rect(x1 - th, y, x1, y + ch), cc);
                    }
                    _ => fill(rect(x0, y, x0 + th, y + ch), cc),
                }
            }
        }
        // A scroll indicator while looking back through the history.
        let hist = t.grid().history_size();
        if offset > 0 && hist > 0 && self.above.get().is_none_or(|a| a.1 != offset) {
            let mut r = RECT::default();
            unsafe {
                let _ = GetClientRect(self.hwnd(), &mut r);
            }
            let h = r.bottom as f32;
            let total = (hist + lines) as f32;
            let th = (h * lines as f32 / total).max(24.0);
            let top = (h - th) * (1.0 - offset as f32 / hist as f32);
            let w = 4.0 * self.scale();
            let c = if luma(bg0) > 128 { 0x808080 } else { 0x9a9a9a };
            unsafe {
                rt.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
                brush.SetColor(&d2d(c));
                let rr = D2D1_ROUNDED_RECT { rect: D2D_RECT_F { left: r.right as f32 - w - 3.0, top, right: r.right as f32 - 3.0, bottom: top + th }, radiusX: w / 2.0, radiusY: w / 2.0 };
                rt.FillRoundedRectangle(&rr, &brush);
            }
        }
        drop(t);
        let r = unsafe { rt.EndDraw(None, None) };
        if r.is_err() {
            *self.rt.borrow_mut() = None;
        }
        r
    }
}

fn luma(c: u32) -> u32 {
    (((c >> 16) & 255) * 299 + ((c >> 8) & 255) * 587 + (c & 255) * 114) / 1000
}

fn scheme_for(s: &config::Settings, p: &Profile) -> Scheme {
    let mut sc = s.scheme(p.color_scheme());
    for (k, slot) in [("foreground", &mut sc.fg), ("background", &mut sc.bg), ("cursorColor", &mut sc.cursor), ("selectionBackground", &mut sc.selection)] {
        if let Some(c) = p.s.get(k).and_then(config::color) {
            *slot = c;
        }
    }
    sc
}

fn term_config(s: &config::Settings, p: &Profile) -> TermConfig {
    let shape = match p.cursor_shape() {
        "filledBox" => CursorShape::Block,
        "underscore" | "doubleUnderscore" => CursorShape::Underline,
        "emptyBox" => CursorShape::HollowBlock,
        _ => CursorShape::Beam,
    };
    let words = s.text("wordDelimiters");
    TermConfig {
        scrolling_history: p.history(),
        default_cursor_style: CursorStyle { shape, blinking: true },
        semantic_escape_chars: if words.is_empty() { TermConfig::default().semantic_escape_chars } else { words },
        ..Default::default()
    }
}

/// Text formats for the four styles and the cell size, in pixels.
fn make_fonts(p: &Profile, scale: f32) -> Result<Fonts> {
    let (_, dw) = factories()?;
    let mut face = p.font_face();
    unsafe {
        let mut coll = None;
        dw.GetSystemFontCollection(&mut coll, false)?;
        if let Some(c) = coll {
            let (mut i, mut found) = (0, BOOL(0));
            let _ = c.FindFamilyName(&HSTRING::from(&face), &mut i, &mut found);
            if !found.as_bool() {
                face = "Consolas".into();
            }
        }
    }
    let px = p.font_size() * 96.0 / 72.0 * scale;
    let name = HSTRING::from(&face);
    let make = |w: DWRITE_FONT_WEIGHT, s: DWRITE_FONT_STYLE| unsafe { dw.CreateTextFormat(&name, None, w, s, DWRITE_FONT_STRETCH_NORMAL, px, w!("")) };
    let normal = make(DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_STYLE_NORMAL)?;
    let (cw, ch, base) = unsafe {
        let sample: Vec<u16> = "0".repeat(100).encode_utf16().collect();
        let l = dw.CreateTextLayout(&sample, &normal, 1e6, 1e6)?;
        let mut m = DWRITE_TEXT_METRICS::default();
        l.GetMetrics(&mut m)?;
        let mut lm = [DWRITE_LINE_METRICS::default()];
        let mut n = 0;
        let _ = l.GetLineMetrics(Some(&mut lm), &mut n);
        (m.widthIncludingTrailingWhitespace / 100.0, lm[0].height.ceil().max(1.0), lm[0].baseline)
    };
    let formats = [
        normal,
        make(DWRITE_FONT_WEIGHT_BOLD, DWRITE_FONT_STYLE_NORMAL)?,
        make(DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_STYLE_ITALIC)?,
        make(DWRITE_FONT_WEIGHT_BOLD, DWRITE_FONT_STYLE_ITALIC)?,
    ];
    for f in &formats {
        unsafe {
            f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
            f.SetLineSpacing(DWRITE_LINE_SPACING_METHOD_UNIFORM, ch, base.round())?;
        }
    }
    Ok(Fonts { formats, cw, ch })
}

unsafe extern "system" fn wndproc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        let Some(t) = find(h) else { return DefWindowProcW(h, m, w, l) };
        let x = (l.0 & 0xffff) as i16 as i32;
        let y = (l.0 >> 16 & 0xffff) as i16 as i32;
        match m {
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                BeginPaint(h, &mut ps);
                if let Err(e) = t.paint() {
                    crate::session::log(&format!("terminal paint: {e}"));
                }
                let _ = EndPaint(h, &ps);
            }
            WM_ERASEBKGND => return LRESULT(1),
            WM_SIZE => t.layout(),
            WM_DPICHANGED_AFTERPARENT => {
                *t.fonts.borrow_mut() = None;
                t.layout();
            }
            WM_TERM => t.pump(),
            WM_TIMER if w.0 == T_BLINK => {
                t.blink.set(!t.blink.get());
                t.invalidate();
            }
            WM_TIMER if w.0 == T_KEEP => t.keep_soon(),
            WM_SETFOCUS => t.set_focus(true),
            WM_KILLFOCUS => t.set_focus(false),
            WM_GETDLGCODE => return LRESULT(DLGC_WANTALLKEYS as isize),
            WM_KEYDOWN => {
                if !t.key_down(w.0 as u16) {
                    return DefWindowProcW(h, m, w, l);
                }
            }
            WM_SYSKEYDOWN => {
                let k = VIRTUAL_KEY(w.0 as u16);
                let root = GetAncestor(h, GA_ROOT);
                match k {
                    VK_F4 => {
                        let _ = PostMessageW(Some(root), WM_SYSCOMMAND, WPARAM(SC_CLOSE as usize), LPARAM(0));
                    }
                    VK_SPACE => {
                        let _ = PostMessageW(Some(root), WM_SYSCOMMAND, WPARAM(SC_KEYMENU as usize), LPARAM(' ' as isize));
                        t.skip_char.set(true);
                    }
                    _ => {
                        t.key_down(k.0);
                    }
                }
            }
            WM_SYSKEYUP => {}
            // The checks post characters without a scan code.
            WM_CHAR if handoff::real_key(l) => {}
            WM_CHAR => t.char_in(w.0 as u16, false),
            WM_SYSCHAR => t.char_in(w.0 as u16, true),
            WM_LBUTTONDOWN => t.mouse_down(x, y),
            WM_MOUSEMOVE => t.mouse_move(x, y, w.0 & 0x13 != 0),
            WM_LBUTTONUP => t.mouse_up(x, y),
            WM_MBUTTONDOWN => {
                let _ = SetFocus(Some(h));
                t.report(1, false, true, x, y);
            }
            WM_MBUTTONUP => {
                t.report(1, false, false, x, y);
            }
            WM_RBUTTONDOWN => {
                let _ = SetFocus(Some(h));
            }
            WM_RBUTTONUP => t.right_click(x, y),
            WM_MOUSEWHEEL => t.wheel((w.0 >> 16) as i16, x, y),
            WM_CAPTURECHANGED => t.dragging.set(false),
            WM_MOUSEACTIVATE => {
                let _ = SetFocus(Some(h));
                return LRESULT(MA_ACTIVATE as isize);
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
    fn specs_round_trip() {
        let s = Spec { profile: Some("{574e775e-4f2a-5b96-ac1e-a2962a402336}".into()), dir: Some(r"C:\a b".into()), ..Default::default() };
        assert_eq!(Spec::parse(&s.session().unwrap()), Some(s));
        assert_eq!(Spec::parse("oxide:terminal"), Some(Spec::default()));
        let d = Spec { dir: Some(r"C:\x".into()), ..Default::default() };
        assert_eq!(Spec::parse(&d.session().unwrap()), Some(d));
        assert_eq!(Spec { command: Some("x".into()), ..Default::default() }.session(), None);
        assert_eq!(Spec::parse(r"C:\Windows"), None);
        let k = Spec { profile: Some("{x}".into()), dir: Some(r"C:\a|b".into()), keep: Some("18f-2a".into()), ..Default::default() };
        assert_eq!(Spec::parse(&k.session().unwrap()), Some(k));
        assert_eq!(Spec::parse(r"oxide:terminal#..\x||").unwrap().keep, None);
    }
    #[test]
    fn palette() {
        assert_eq!(indexed(16), 0);
        assert_eq!(indexed(231), 0xffffff);
        assert_eq!(indexed(196), 0xff0000);
        assert_eq!(indexed(232), 0x080808);
        assert_eq!(dim(0x969696), 0x646464);
    }
}
