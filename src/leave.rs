//! Closing a window, all of Oxide, or restarting for an update: one dialog
//! for the programs still running in terminals and the documents with unsaved
//! changes, and a bar while Oxide waits for programs to finish.
//!
//! Every window is its own process. The one that was asked to close leads: it
//! has the others write down their documents (doc.rs keeps them in the data
//! folder anyway) and what runs in their terminals, shows it all, and tells
//! each window what to do.
use crate::doc::{self, Kept};
use crate::gfx::*;
use crate::settings as cfg;
use crate::taskman::dialogs::{on_accent, wrap};
use crate::term::page::colors;
use crate::text::Encoding;
use crate::uia;
use crate::window::App;
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Why {
    /// This window, for good; others stay open.
    Window,
    /// All of Oxide. Everything open comes back at the next start.
    App,
    /// All of Oxide, to install an update.
    Update,
}

// ----- between windows -----

/// The message windows send each other; `wParam` is one of these.
pub fn message() -> u32 {
    unsafe { RegisterWindowMessageW(w!("Oxide.Leave")) }
}
/// Save every document's unsaved work and every terminal's state. 1 if all went well.
pub const PREPARE: usize = 1;
/// Write down what runs in the terminals, for `running`.
pub const RUNNING: usize = 2;
/// Close, and come back at the next start.
pub const LEAVE: usize = 3;
/// End terminal tab `lParam`, but keep it with the session.
pub const PARK: usize = 4;
/// Oxide stays open after all: ended tabs come back.
pub const UNPARK: usize = 5;
/// WM_COPYDATA from the leading window: a document was saved or discarded.
const COPY_DOC: usize = 0x4f58_4c56;

/// None if the window can't be asked: it hangs, or runs as administrator.
pub fn ask(app: &'static App, h: HWND, what: usize, arg: isize) -> Option<isize> {
    if h == app.hwnd() {
        return Some(app.leave_asked(what, arg));
    }
    let mut r = 0;
    let ok = unsafe { SendMessageTimeoutW(h, message(), WPARAM(what), LPARAM(arg), SMTO_ABORTIFHUNG, 8000, Some(&mut r)) };
    (ok.0 != 0).then_some(r as isize)
}
fn pid_of(h: HWND) -> u32 {
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
    pid
}
fn tell_doc(app: &'static App, h: HWND, text: &str) {
    if h == app.hwnd() {
        return doc_told(text);
    }
    let u: Vec<u16> = text.encode_utf16().collect();
    let c = COPYDATASTRUCT { dwData: COPY_DOC, cbData: (u.len() * 2) as u32, lpData: u.as_ptr() as _ };
    unsafe {
        SendMessageTimeoutW(h, WM_COPYDATA, WPARAM(0), LPARAM(&c as *const _ as isize), SMTO_ABORTIFHUNG, 8000, None);
    }
}
/// Reads a WM_COPYDATA message from `tell_doc`.
pub fn received(l: LPARAM) -> bool {
    unsafe {
        let c = &*(l.0 as *const COPYDATASTRUCT);
        if c.dwData != COPY_DOC || c.lpData.is_null() {
            return false;
        }
        doc_told(&String::from_utf16_lossy(std::slice::from_raw_parts(c.lpData as *const u16, c.cbData as usize / 2)));
    }
    true
}
fn doc_told(text: &str) {
    let v: Vec<&str> = text.split('\n').collect();
    let find = |g: &str| doc::all().into_iter().find(|d| *d.ghost.borrow() == g);
    match v[..] {
        ["discard", g] => {
            if let Some(d) = find(g) {
                d.discard();
            }
        }
        ["saved", g, path, enc, mark] => {
            if let Some(d) = find(g) {
                d.saved_as(Path::new(path), Encoding::from_key(enc), mark.parse().unwrap_or(0));
            }
        }
        _ => {}
    }
}

/// A terminal tab with programs in it.
#[derive(Clone, Debug, PartialEq)]
pub struct Running {
    pub hwnd: isize,
    pub tab: u32,
    pub title: String,
    pub programs: String,
}
fn running_file(pid: u32) -> PathBuf {
    crate::session::windows_dir().join(format!("{pid}.run"))
}
/// Writes down what runs in this window's terminals.
pub fn write_running(v: &[(u32, String, Vec<String>)]) {
    let clean = |s: &str| s.replace(['\t', '\n', '\r'], " ");
    let s: String = v.iter().map(|r| format!("{}\t{}\t{}\n", r.0, clean(&r.1), clean(&r.2.join(", ")))).collect();
    crate::session::write_aside(&running_file(std::process::id()), s);
}
fn read_running(s: &str, h: HWND) -> Vec<Running> {
    s.lines()
        .filter_map(|l| {
            let mut p = l.splitn(3, '\t');
            Some(Running { hwnd: h.0 as isize, tab: p.next()?.parse().ok()?, title: p.next()?.into(), programs: p.next()?.into() })
        })
        .collect()
}
/// What runs in these windows. Windows that don't answer count as idle.
fn running(app: &'static App, wins: &[HWND]) -> Vec<Running> {
    let mut v = vec![];
    for h in wins {
        if ask(app, *h, RUNNING, 0).is_some() {
            let f = running_file(pid_of(*h));
            v.extend(read_running(&std::fs::read_to_string(&f).unwrap_or_default(), *h));
            let _ = std::fs::remove_file(f);
        }
    }
    v
}

// ----- what is decided -----

#[derive(Clone, Debug)]
enum Fate {
    /// Where to, and whether the name is only Oxide's proposal.
    Save(PathBuf, bool),
    Discard,
    Later,
}
#[derive(Clone)]
struct Pick {
    hwnd: isize,
    kept: Kept,
    fate: Fate,
}
struct Plan {
    why: Why,
    windows: Vec<isize>,
    docs: Vec<Pick>,
    waits: Vec<Running>,
    /// What to do once every window is ready to go; false keeps Oxide open.
    then: Option<Box<dyn FnOnce() -> bool>>,
    cancelled: Option<Box<dyn FnOnce()>>,
}

thread_local! {
    static PLAN: RefCell<Option<Plan>> = const { RefCell::new(None) };
    static OPEN: RefCell<Option<Rc<Dlg>>> = const { RefCell::new(None) };
    static BAR: Cell<HWND> = const { Cell::new(HWND(std::ptr::null_mut())) };
    static BAR_SPOTS: RefCell<Vec<Spot>> = const { RefCell::new(vec![]) };
    static BAR_HOT: Cell<Option<At>> = const { Cell::new(None) };
}

/// The user closed a window, chose Exit, or asked for an update. `then` runs
/// when nothing is in the way any more, just before the windows close.
pub fn begin(app: &'static App, why: Why, then: Option<Box<dyn FnOnce() -> bool>>, cancelled: Option<Box<dyn FnOnce()>>) {
    if OPEN.with(|o| o.borrow().is_some()) || crate::taskman::dialogs::is_open() {
        return;
    }
    // Asked again while waiting: the new question replaces the old answer.
    drop_plan(app);
    let mut windows = vec![app.hwnd()];
    if why != Why::Window {
        windows.extend(cfg::windows().into_iter().filter(|h| *h != app.hwnd()));
    }
    let mut stuck = 0;
    windows.retain(|h| match ask(app, *h, PREPARE, 0) {
        Some(_) => true,
        None => {
            stuck += 1;
            false
        }
    });
    if stuck > 0 {
        let what = "An Oxide window runs as administrator or doesn't respond, so Oxide can't close it from here.";
        if why == Why::Update {
            crate::taskman::dialogs::ask(app, crate::taskman::dialogs::Form {
                title: "Oxide".into(),
                head: "Close the other window first".into(),
                text: format!("{what}\n\nClose that window, then press Update again. The update hasn't been installed."),
                buttons: vec!["OK".into()],
                ..Default::default()
            });
            if let Some(c) = cancelled {
                c();
            }
            return;
        }
        crate::session::log(what);
    }
    let run = running(app, &windows);
    // An update never asks about documents: all of them wait for later.
    let docs = if why == Why::Update { vec![] } else { unsaved(&windows) };
    let windows: Vec<isize> = windows.iter().map(|h| h.0 as isize).collect();
    let (docs, waits) = if run.is_empty() && docs.is_empty() {
        (vec![], vec![])
    } else {
        match show(app, why, run, docs) {
            Some(x) => x,
            None => {
                if let Some(c) = cancelled {
                    c();
                }
                return;
            }
        }
    };
    let (mut wait, mut end) = (vec![], vec![]);
    for (r, w) in waits {
        if w { wait.push(r) } else { end.push(r) }
    }
    for r in &end {
        ask(app, HWND(r.hwnd as _), PARK, r.tab as isize);
    }
    let waiting = !wait.is_empty();
    PLAN.with(|p| *p.borrow_mut() = Some(Plan { why, windows, docs, waits: wait, then, cancelled }));
    if waiting {
        app.leave_bar_changed();
        app.leave_tick_soon();
    } else {
        finish(app);
    }
}
/// The unsaved documents of these windows.
fn unsaved(windows: &[HWND]) -> Vec<(isize, Kept)> {
    let pids: Vec<(u32, isize)> = windows.iter().map(|h| (pid_of(*h), h.0 as isize)).collect();
    Kept::all()
        .into_iter()
        .filter(|k| k.dirty)
        .filter_map(|k| {
            let pid: u32 = k.owner.split(':').next()?.parse().ok()?;
            Some((pids.iter().find(|p| p.0 == pid)?.1, k))
        })
        .collect()
}
/// Forgets the plan; ended tabs come back.
fn drop_plan(app: &'static App) -> Option<Plan> {
    let p = PLAN.with(|p| p.borrow_mut().take())?;
    for h in &p.windows {
        ask(app, HWND(*h as _), UNPARK, 0);
    }
    app.leave_bar_changed();
    Some(p)
}
fn cancel(app: &'static App) {
    if let Some(c) = drop_plan(app).and_then(|p| p.cancelled) {
        c();
    }
}

/// Every second while waiting: have the programs finished?
pub fn tick(app: &'static App) {
    let wins = PLAN.with(|p| {
        let mut p = p.borrow_mut();
        let p = p.as_mut()?;
        // Windows opened since close too.
        if p.why != Why::Window {
            let new: Vec<isize> = cfg::windows().iter().map(|h| h.0 as isize).filter(|h| !p.windows.contains(h)).collect();
            p.windows.extend(new);
        }
        Some(p.windows.clone())
    });
    let Some(wins) = wins else { return };
    let wins: Vec<HWND> = wins.into_iter().map(|h| HWND(h as _)).filter(|h| unsafe { IsWindow(Some(*h)) }.as_bool()).collect();
    let now = running(app, &wins);
    let mut done = vec![];
    let left = PLAN.with(|p| {
        let mut p = p.borrow_mut();
        let Some(p) = p.as_mut() else { return 0 };
        p.waits.retain_mut(|w| match now.iter().find(|r| (r.hwnd, r.tab) == (w.hwnd, w.tab)) {
            Some(r) => {
                w.programs = r.programs.clone();
                true
            }
            None => {
                done.push(w.clone());
                false
            }
        });
        // What was started since is waited for as well.
        for r in &now {
            if !p.waits.iter().any(|w| (r.hwnd, r.tab) == (w.hwnd, w.tab)) {
                p.waits.push(r.clone());
            }
        }
        p.waits.len()
    });
    for r in done {
        ask(app, HWND(r.hwnd as _), PARK, r.tab as isize);
    }
    if left == 0 {
        finish(app);
    } else {
        repaint(BAR.get());
        app.leave_tick_soon();
    }
}

/// Nothing is in the way: save what was ticked and close.
fn finish(app: &'static App) {
    let Some(plan) = PLAN.with(|p| p.borrow_mut().take()) else { return };
    let owner = app.hwnd();
    // Everything as it is now, also what was typed while waiting.
    let mut ready = plan.windows.iter().all(|h| !unsafe { IsWindow(Some(HWND(*h as _))) }.as_bool() || ask(app, HWND(*h as _), PREPARE, 0) == Some(1));
    if !ready {
        let m = HSTRING::from(format!("Oxide couldn't write your unsaved work to {}, so it stays open.\n\nThe disk may be full.", crate::shell::data_dir().display()));
        unsafe {
            MessageBoxW(Some(owner), &m, w!("Oxide"), MB_OK | MB_ICONERROR);
        }
    }
    if ready {
        let now = Kept::all();
        for d in &plan.docs {
            let h = HWND(d.hwnd as _);
            let mark = doc::mark_of(&d.kept.text);
            match &d.fate {
                Fate::Later => {}
                // Edited since it was given up: that is kept for later.
                Fate::Discard => {
                    if now.iter().any(|k| k.ghost == d.kept.ghost && doc::mark_of(&k.text) == mark) {
                        tell_doc(app, h, &format!("discard\n{}", d.kept.ghost));
                    }
                }
                Fate::Save(p, proposed) => {
                    let p = if *proposed { free(p, &[]) } else { p.clone() };
                    let own = d.kept.path.as_deref() == Some(&p);
                    if own && d.kept.changed && !doc::ask_overwrite(owner, &p) || !doc::write_file(owner, &p, &d.kept.text, d.kept.enc, d.kept.eol) {
                        ready = false;
                        break;
                    }
                    tell_doc(app, h, &format!("saved\n{}\n{}\n{}\n{mark}", d.kept.ghost, p.display(), d.kept.enc.key()));
                }
            }
        }
    }
    let go = ready && plan.then.is_none_or(|f| f());
    if !go {
        for h in &plan.windows {
            ask(app, HWND(*h as _), UNPARK, 0);
        }
        app.leave_bar_changed();
        if let Some(c) = plan.cancelled {
            c();
        }
        return;
    }
    let others: Vec<HWND> = plan.windows.iter().map(|h| HWND(*h as _)).filter(|h| *h != owner).collect();
    for h in others {
        ask(app, h, LEAVE, 0);
    }
    app.depart(plan.why != Why::Window);
}

// ----- names for documents that have none -----

/// The editor ends lines with a lone carriage return.
fn lines(text: &str) -> impl Iterator<Item = &str> {
    text.split(['\r', '\n'])
}
/// A file name from the first words of a text.
pub fn name_from(text: &str) -> Option<String> {
    let line = lines(text).map(|l| l.trim_start_matches(['#', '>', '*', '-', '+', '=', '_', ' ', '\t', '`'])).map(str::trim).find(|l| l.chars().any(char::is_alphanumeric))?;
    let mut s = String::new();
    for w in line.split_whitespace() {
        let w: String = w.chars().filter(|c| !c.is_control() && !r#"<>:"/\|?*`[]"#.contains(*c)).collect();
        if w.is_empty() {
            continue;
        }
        if !s.is_empty() && s.chars().count() + 1 + w.chars().count() > 48 {
            break;
        }
        if !s.is_empty() {
            s.push(' ');
        }
        s.extend(w.chars().take(48));
    }
    let s = s.trim_end_matches(['.', ' ', ',', ';']).trim_start_matches('.').to_string();
    if s.is_empty() {
        return None;
    }
    let base = s.split('.').next().unwrap_or("").trim().to_ascii_uppercase();
    let device = matches!(base.as_str(), "CON" | "PRN" | "AUX" | "NUL") || base.len() == 4 && (base.starts_with("COM") || base.starts_with("LPT")) && base.ends_with(|c: char| c.is_ascii_digit());
    Some(if device { format!("_{s}") } else { s })
}
/// The path, or with " (2)" and so on if it is taken.
fn free(p: &Path, taken: &[PathBuf]) -> PathBuf {
    let used = |q: &Path| q.exists() || taken.iter().any(|t| t.to_string_lossy().eq_ignore_ascii_case(&q.to_string_lossy()));
    if !used(p) {
        return p.to_path_buf();
    }
    // Not with_extension: "Version 1.2" has no extension to replace.
    let name = p.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let (stem, ext) = name.rsplit_once('.').unwrap_or((&name, ""));
    (2..).map(|n| p.with_file_name(format!("{stem} ({n}).{ext}"))).find(|q| !used(q)).unwrap()
}
fn documents() -> Option<PathBuf> {
    unsafe { SHGetKnownFolderPath(&FOLDERID_Documents, KF_FLAG_DEFAULT, None).ok().map(|p| PathBuf::from(crate::shell::take(p))) }
}

// ----- the dialog -----

const W: f32 = 720.0;
const RUN_H: f32 = 52.0;
const DOC_H: f32 = 96.0;
const RED: C = C(0xffe5484d);

#[derive(Clone, Copy, PartialEq, Debug)]
enum At {
    Wait(usize),
    End(usize),
    All,
    Tick(usize),
    Browse(usize),
    Button(usize),
}
impl At {
    fn key(self) -> usize {
        match self {
            At::Wait(i) => 1000 + i,
            At::End(i) => 2000 + i,
            At::All => 1,
            At::Tick(i) => 3000 + i,
            At::Browse(i) => 4000 + i,
            At::Button(i) => 100 + i,
        }
    }
}
#[derive(Clone)]
struct Spot {
    r: R,
    at: At,
    name: String,
    on: bool,
    enabled: bool,
}
struct Doc {
    hwnd: isize,
    kept: Kept,
    tick: bool,
    path: Option<PathBuf>,
    proposed: bool,
}
#[derive(Clone, Copy, PartialEq, Debug)]
enum Press {
    /// Save what is ticked, and the rest: discard (true) or keep for later.
    Go(bool),
    Cancel,
}
struct Dlg {
    app: &'static App,
    why: Why,
    hwnd: Cell<HWND>,
    run: Vec<Running>,
    wait: RefCell<Vec<bool>>,
    docs: RefCell<Vec<Doc>>,
    spots: RefCell<Vec<Spot>>,
    hot: Cell<Option<At>>,
    focus: Cell<Option<At>>,
    keys: Cell<bool>,
    scroll: Cell<f32>,
    done: Cell<Option<Press>>,
    height: Cell<f32>,
}

/// The buttons for how many of the documents are ticked.
fn buttons(why: Why, ticked: usize, docs: usize, waiting: bool) -> Vec<(&'static str, Press)> {
    let mut v = if docs == 0 {
        vec![(
            match (why, waiting) {
                (Why::Update, true) => "Update when finished",
                (Why::Update, false) => "Update now",
                (_, true) => "Close when finished",
                (_, false) => "Close anyway",
            },
            Press::Go(false),
        )]
    } else if ticked == docs {
        vec![("Save all and close", Press::Go(false))]
    } else if ticked > 0 {
        vec![("Save selected, keep the rest for later", Press::Go(false)), ("Save selected, discard the rest", Press::Go(true))]
    } else {
        vec![("Decide later", Press::Go(false)), ("Discard all and close", Press::Go(true))]
    };
    v.push((if why == Why::Update { "Cancel update" } else { "Cancel" }, Press::Cancel));
    v
}

type Decided = (Vec<Pick>, Vec<(Running, bool)>);
fn show(app: &'static App, why: Why, run: Vec<Running>, docs: Vec<(isize, Kept)>) -> Option<Decided> {
    let mut taken = vec![];
    let folder = documents();
    let docs: Vec<Doc> = docs
        .into_iter()
        .map(|(hwnd, kept)| {
            let mut proposed = false;
            let path = kept.path.clone().or_else(|| {
                let p = folder.as_ref()?.join(format!("{}.{}", name_from(&kept.text)?, if kept.markdown { "md" } else { "txt" }));
                proposed = true;
                Some(free(&p, &taken))
            });
            taken.extend(path.clone());
            Doc { hwnd, kept, tick: true, path, proposed }
        })
        .collect();
    let d = Rc::new(Dlg {
        app,
        why,
        hwnd: Cell::new(app.hwnd()),
        wait: RefCell::new(vec![true; run.len()]),
        run,
        docs: RefCell::new(docs),
        spots: Default::default(),
        hot: Cell::new(None),
        focus: Cell::new(None),
        keys: Cell::new(false),
        scroll: Cell::new(0.0),
        done: Cell::new(None),
        height: Cell::new(0.0),
    });
    d.modal();
    match d.done.get() {
        Some(Press::Go(discard)) => {
            let docs = d.docs.borrow();
            let picks = docs.iter().map(|x| Pick {
                hwnd: x.hwnd,
                kept: x.kept.clone(),
                fate: match &x.path {
                    Some(p) if x.tick => Fate::Save(p.clone(), x.proposed),
                    _ if discard && !x.tick => Fate::Discard,
                    _ => Fate::Later,
                },
            });
            Some((picks.collect(), d.run.iter().cloned().zip(d.wait.borrow().iter().copied()).collect()))
        }
        _ => None,
    }
}

impl Dlg {
    fn scale(&self) -> f32 {
        unsafe { GetDpiForWindow(self.hwnd.get()).max(96) as f32 / 96.0 }
    }
    fn head(&self) -> (&'static str, String) {
        let docs = self.docs.borrow().len();
        let what = match self.why {
            Why::Window => "this window closes",
            Why::App => "Oxide closes",
            Why::Update => "the update can be installed",
        };
        match (self.run.is_empty(), docs) {
            (true, _) => ("Do you want to save your changes?", format!("Choose the files to save before {what}.")),
            (false, 0) => (
                "Programs are still running",
                format!("They have to end before {what}.{}", if self.why == Why::Update { " If you cancel, the update won't be installed." } else { "" }),
            ),
            _ => ("Before you go", format!("Programs are still running, and files have unsaved changes. Decide what happens before {what}.")),
        }
    }
    /// Heights of the heading, of all rows, and of the part of them that shows.
    fn heights(&self) -> (f32, f32, f32) {
        let lines = wrap(&self.app.gfx, &self.head().1, W - 48.0).len() as f32;
        let head = 52.0 + lines * 19.0 + 10.0;
        let docs = self.docs.borrow().len() as f32;
        let mut all = 0.0;
        if !self.run.is_empty() {
            all += 30.0 + self.run.len() as f32 * RUN_H + 8.0;
        }
        if docs > 0.0 {
            all += 36.0 + docs * DOC_H;
        }
        (head, all, all.min(440.0))
    }
    fn total(&self) -> f32 {
        let (head, _, shown) = self.heights();
        head + shown + 12.0 + 68.0
    }
    fn missing(d: &Doc) -> bool {
        d.path.is_none()
    }
    /// Two ticked files may not end up in one.
    fn clash(docs: &[Doc], i: usize) -> bool {
        let same = |a: &Option<PathBuf>, b: &Option<PathBuf>| matches!((a, b), (Some(a), Some(b)) if a.to_string_lossy().eq_ignore_ascii_case(&b.to_string_lossy()));
        docs[i].tick && docs[..i].iter().any(|d| d.tick && same(&d.path, &docs[i].path))
    }
    fn can_save(&self) -> bool {
        let docs = self.docs.borrow();
        !(0..docs.len()).any(|i| docs[i].tick && (Dlg::missing(&docs[i]) || Dlg::clash(&docs, i)))
    }
    fn paint(&self, dc: HDC) {
        let t = self.app.theme.get();
        let (bg, card, line) = colors(&t);
        let (head, all, shown) = self.heights();
        let total = self.total();
        let mut spots: Vec<Spot> = vec![];
        let hot = self.hot.get();
        let focus = self.focus.get().filter(|_| self.keys.get());
        let docs = self.docs.borrow();
        let wait = self.wait.borrow();
        let r = self.app.gfx.paint(dc, R::new(0.0, 0.0, W, total), self.scale(), |p| {
            let ring = |r: R, at: At| {
                if focus == Some(at) {
                    p.outline(R::new(r.x - 2.0, r.y - 2.0, r.w + 4.0, r.h + 4.0), 5.0, t.text, 2.0);
                }
            };
            let check = |b: R, on: bool, part: bool| {
                if on || part {
                    p.round(b, 4.0, t.accent);
                    p.glyph_small(if on { '\u{E73E}' } else { '\u{E738}' }, b, on_accent(t.dark));
                } else {
                    p.outline(b, 4.0, t.dim, 1.0);
                }
            };
            p.fill(R::new(0.0, 0.0, W, total), card);
            let (h, text) = self.head();
            p.text(h, R::new(24.0, 18.0, W - 48.0, 26.0), Font::Subtitle, t.text, false);
            for (i, l) in wrap(&self.app.gfx, &text, W - 48.0).iter().enumerate() {
                p.text(l, R::new(24.0, 48.0 + i as f32 * 19.0, W - 48.0, 19.0), Font::Body, t.text, false);
            }
            let area = R::new(0.0, head, W, shown);
            p.clip(area, || {
                let mut y = head - self.scroll.get();
                let mut add = |r: R, at: At, name: String, on: bool, enabled: bool| {
                    if r.y + r.h > area.y && r.y < area.y + area.h {
                        spots.push(Spot { r, at, name, on, enabled });
                    }
                };
                if !self.run.is_empty() {
                    p.text("Still running", R::new(24.0, y, W - 48.0, 26.0), Font::Bold, t.text, false);
                    y += 30.0;
                    for (i, r) in self.run.iter().enumerate() {
                        let row = R::new(20.0, y, W - 40.0, RUN_H - 6.0);
                        p.round(row, 6.0, bg);
                        p.glyph('\u{E756}', R::new(row.x + 8.0, row.y, 28.0, row.h), t.text);
                        p.text(&r.programs, R::new(row.x + 44.0, row.y + 4.0, row.w - 290.0, 20.0), Font::Bold, t.text, false);
                        p.text(&r.title, R::new(row.x + 44.0, row.y + 23.0, row.w - 290.0, 18.0), Font::Small, t.dim, false);
                        let mut x = row.x + row.w - 238.0;
                        for (at, label, w, on) in [(At::Wait(i), "Wait to finish", 116.0, wait[i]), (At::End(i), "Close now", 108.0, !wait[i])] {
                            let b = R::new(x, row.y + 8.0, w, 30.0);
                            p.round(b, 4.0, if on { t.accent } else { card });
                            if hot == Some(at) {
                                p.round(b, 4.0, t.hover);
                            }
                            if !on {
                                p.outline(b, 4.0, t.line, 1.0);
                            }
                            p.text(label, b, Font::Body, if on { on_accent(t.dark) } else { t.text }, true);
                            ring(b, at);
                            add(b, at, format!("{label}: {} in {}", r.programs, r.title), on, true);
                            x += w + 6.0;
                        }
                        y += RUN_H;
                    }
                    y += 8.0;
                }
                if !docs.is_empty() {
                    let ticked = docs.iter().filter(|d| d.tick).count();
                    let r = R::new(20.0, y, W - 40.0, 30.0);
                    if hot == Some(At::All) {
                        p.round(r, 4.0, t.hover);
                    }
                    let b = R::new(r.x + 10.0, r.y + 6.0, 18.0, 18.0);
                    check(b, ticked == docs.len(), ticked > 0);
                    ring(b, At::All);
                    p.text(&format!("Save {ticked} of {} unsaved files", docs.len()), R::new(b.x + 30.0, r.y, r.w - 60.0, r.h), Font::Bold, t.text, false);
                    add(r, At::All, "Select all files".into(), ticked == docs.len(), true);
                    y += 36.0;
                    for (i, d) in docs.iter().enumerate() {
                        let row = R::new(20.0, y, W - 40.0, DOC_H - 6.0);
                        p.round(row, 6.0, bg);
                        if hot == Some(At::Tick(i)) {
                            p.round(row, 6.0, t.hover);
                        }
                        let b = R::new(row.x + 10.0, row.y + 11.0, 18.0, 18.0);
                        check(b, d.tick, false);
                        ring(b, At::Tick(i));
                        let bad = Dlg::missing(d) || Dlg::clash(&docs, i);
                        let (name, place) = match &d.path {
                            Some(p) => (p.file_name().unwrap_or_default().to_string_lossy().into_owned(), p.parent().map(|x| x.display().to_string()).unwrap_or_default()),
                            None => ("No name yet".into(), "Choose a name and place to save it".into()),
                        };
                        let note = if Dlg::clash(&docs, i) {
                            "Another file above has this name. Choose a different one."
                        } else if d.kept.changed {
                            "The file changed on disk since; Oxide asks before it saves."
                        } else {
                            &place
                        };
                        let tw = row.w - 100.0;
                        p.text(&name, R::new(b.x + 30.0, row.y + 5.0, tw, 20.0), Font::Bold, if bad { warn(t.dark) } else { t.text }, false);
                        p.text(note, R::new(b.x + 30.0, row.y + 23.0, tw, 17.0), Font::Small, if bad { warn(t.dark) } else { t.dim }, false);
                        for (j, l) in preview(&d.kept.text).iter().enumerate() {
                            p.text(l, R::new(b.x + 30.0, row.y + 41.0 + j as f32 * 15.0, tw, 15.0), Font::Small, t.text.fade(0.75), false);
                        }
                        let f = R::new(row.x + row.w - 44.0, row.y + 8.0, 34.0, 32.0);
                        if bad {
                            // A soft red glow: what is missing is chosen here.
                            for g in (1..=7).rev() {
                                let g = g as f32;
                                p.round(R::new(f.x - g, f.y - g, f.w + 2.0 * g, f.h + 2.0 * g), 4.0 + g, RED.fade(0.07));
                            }
                        }
                        p.round(f, 4.0, card);
                        if hot == Some(At::Browse(i)) {
                            p.round(f, 4.0, t.press);
                        }
                        p.outline(f, 4.0, if bad { RED } else { t.line }, 1.0);
                        p.glyph('\u{E838}', f, if bad { warn(t.dark) } else { t.text });
                        ring(f, At::Browse(i));
                        add(row, At::Tick(i), format!("Save {name}, {note}"), d.tick, true);
                        add(f, At::Browse(i), format!("Choose where to save {name}"), false, true);
                        y += DOC_H;
                    }
                }
            });
            if all > shown {
                let h = shown * shown / all;
                p.round(R::new(W - 9.0, head + self.scroll.get() / all * shown, 3.0, h), 1.5, t.dim);
            }
            let top = head + shown + 12.0;
            p.fill(R::new(0.0, top, W, total - top), bg);
            p.fill(R::new(0.0, top, W, 1.0), line);
            let mut x = W - 24.0;
            for (i, (label, what)) in self.buttons().iter().enumerate().rev() {
                let w = (p.g.text_width(label, Font::Body) + 32.0).max(104.0);
                x -= w;
                let r = R::new(x, top + 18.0, w, 32.0);
                x -= 8.0;
                let at = At::Button(i);
                let on = *what == Press::Cancel || self.can_save();
                let first = i == 0 && on;
                p.round(r, 4.0, if first { t.accent } else { card });
                if hot == Some(at) && on {
                    p.round(r, 4.0, t.hover);
                }
                if !first {
                    p.outline(r, 4.0, t.line, 1.0);
                }
                p.text(label, r, Font::Body, if first { on_accent(t.dark) } else if on { t.text } else { t.disabled }, true);
                ring(r, at);
                spots.push(Spot { r, at, name: label.to_string(), on: false, enabled: on });
            }
        });
        if let Err(e) = r {
            crate::session::log(&format!("close dialog: {e}"));
        }
        *self.spots.borrow_mut() = spots;
    }
    fn buttons(&self) -> Vec<(&'static str, Press)> {
        let docs = self.docs.borrow();
        buttons(self.why, docs.iter().filter(|d| d.tick).count(), docs.len(), self.wait.borrow().iter().any(|w| *w))
    }
    fn press(&self, at: At) {
        match at {
            At::Wait(i) | At::End(i) => {
                if let Some(w) = self.wait.borrow_mut().get_mut(i) {
                    *w = matches!(at, At::Wait(_));
                }
            }
            At::All => {
                let mut d = self.docs.borrow_mut();
                let on = !d.iter().all(|d| d.tick);
                d.iter_mut().for_each(|d| d.tick = on);
            }
            At::Tick(i) => {
                if let Some(d) = self.docs.borrow_mut().get_mut(i) {
                    d.tick = !d.tick;
                }
            }
            At::Browse(i) => self.browse(i),
            At::Button(i) => {
                if let Some((_, what)) = self.buttons().get(i).copied()
                    && (what == Press::Cancel || self.can_save())
                {
                    self.done.set(Some(what));
                }
            }
        }
        repaint(self.hwnd.get());
    }
    fn browse(&self, i: usize) {
        let (md, name, dir, enc) = {
            let docs = self.docs.borrow();
            let Some(d) = docs.get(i) else { return };
            let name = d.path.as_ref().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned());
            let dir = d.path.as_ref().and_then(|p| p.parent().map(Path::to_path_buf)).or_else(documents);
            (d.kept.markdown, name.unwrap_or_default(), dir, d.kept.enc)
        };
        if let Some((p, enc)) = doc::ask_path(self.hwnd.get(), md, &name, dir.as_deref(), enc)
            && let Some(d) = self.docs.borrow_mut().get_mut(i)
        {
            (d.path, d.kept.enc, d.proposed, d.tick) = (Some(p), enc, false, true);
        }
    }
    /// Everything the keyboard stops at, in order, also what is scrolled away.
    fn stops(&self) -> Vec<At> {
        let mut v: Vec<At> = (0..self.run.len()).flat_map(|i| [At::Wait(i), At::End(i)]).collect();
        let n = self.docs.borrow().len();
        if n > 0 {
            v.push(At::All);
            v.extend((0..n).flat_map(|i| [At::Tick(i), At::Browse(i)]));
        }
        v.extend((0..self.buttons().len()).map(At::Button));
        v
    }
    fn key(&self, k: VIRTUAL_KEY) -> bool {
        let stops = self.stops();
        let i = self.focus.get().and_then(|f| stops.iter().position(|s| *s == f)).unwrap_or(0);
        let go = |i: usize| {
            self.focus.set(stops.get(i).copied());
            self.keys.set(true);
            self.reveal();
        };
        let back = unsafe { GetKeyState(VK_SHIFT.0 as i32) } < 0;
        match k {
            VK_ESCAPE => self.done.set(Some(Press::Cancel)),
            VK_TAB if back => go((i + stops.len() - 1) % stops.len()),
            VK_TAB | VK_DOWN | VK_RIGHT => go((i + 1) % stops.len()),
            VK_UP | VK_LEFT => go((i + stops.len() - 1) % stops.len()),
            VK_SPACE | VK_RETURN => {
                if let Some(f) = self.focus.get() {
                    self.press(f);
                }
            }
            _ => return false,
        }
        repaint(self.hwnd.get());
        true
    }
    fn reveal(&self) {
        let run = if self.run.is_empty() { 0.0 } else { 38.0 + self.run.len() as f32 * RUN_H };
        let (top, h) = match self.focus.get() {
            Some(At::Wait(i) | At::End(i)) => (30.0 + i as f32 * RUN_H, RUN_H),
            Some(At::All) => (run, 36.0),
            Some(At::Tick(i) | At::Browse(i)) => (run + 36.0 + i as f32 * DOC_H, DOC_H),
            _ => return,
        };
        let shown = self.heights().2;
        self.scroll.set(self.scroll.get().min(top).max(top + h - shown));
    }
    fn scroll_by(&self, d: f32) {
        let (_, all, shown) = self.heights();
        self.scroll.set((self.scroll.get() + d).clamp(0.0, (all - shown).max(0.0)));
        repaint(self.hwnd.get());
    }
    fn modal(self: &Rc<Self>) {
        crate::menu::dismiss();
        let owner = self.app.hwnd();
        unsafe {
            if IsIconic(owner).as_bool() {
                let _ = ShowWindow(owner, SW_RESTORE);
            }
            let Ok(inst) = GetModuleHandleW(None) else { return };
            let wc = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(dlg_proc),
                hInstance: inst.into(),
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                lpszClassName: w!("OxideLeave"),
                ..Default::default()
            };
            RegisterClassExW(&wc);
            let s = self.scale();
            self.height.set(self.total());
            let style = WS_POPUP | WS_CAPTION | WS_SYSMENU;
            let mut rc = RECT { left: 0, top: 0, right: (W * s).round() as i32, bottom: (self.total() * s).round() as i32 };
            let _ = AdjustWindowRectExForDpi(&mut rc, style, false, WS_EX_DLGMODALFRAME, (s * 96.0) as u32);
            let (w, h) = (rc.right - rc.left, rc.bottom - rc.top);
            let mut o = RECT::default();
            let _ = GetWindowRect(owner, &mut o);
            let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
            let _ = GetMonitorInfoW(MonitorFromWindow(owner, MONITOR_DEFAULTTONEAREST), &mut mi);
            let a = mi.rcWork;
            let x = ((o.left + o.right - w) / 2).min(a.right - w).max(a.left);
            let y = ((o.top + o.bottom - h) / 2).min(a.bottom - h).max(a.top);
            let title = if self.why == Why::Update { w!("Update Oxide") } else { w!("Close Oxide") };
            let Ok(hwnd) = CreateWindowExW(WS_EX_DLGMODALFRAME, w!("OxideLeave"), title, style, x, y, w, h, Some(owner), None, Some(inst.into()), None) else { return };
            self.hwnd.set(hwnd);
            self.focus.set(Some(At::Button(0)));
            OPEN.with(|d| *d.borrow_mut() = Some(self.clone()));
            self.app.theme.get().apply_window(hwnd);
            let _ = EnableWindow(owner, false);
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetForegroundWindow(hwnd);
            let mut m = MSG::default();
            while self.done.get().is_none() && IsWindow(Some(hwnd)).as_bool() {
                match GetMessageW(&mut m, None, 0, 0).0 {
                    0 => {
                        PostQuitMessage(m.wParam.0 as i32);
                        break;
                    }
                    -1 => break,
                    _ => {}
                }
                if m.hwnd == hwnd && m.message == WM_KEYDOWN && self.key(VIRTUAL_KEY(m.wParam.0 as u16)) {
                    continue;
                }
                let _ = TranslateMessage(&m);
                DispatchMessageW(&m);
            }
            let _ = EnableWindow(owner, true);
            let _ = DestroyWindow(hwnd);
            OPEN.with(|d| *d.borrow_mut() = None);
            self.app.focus_soon();
        }
    }
}
fn warn(dark: bool) -> C {
    if dark { C(0xffff9ea1) } else { C(0xffb3261e) }
}
/// The first lines with something in them.
fn preview(text: &str) -> Vec<String> {
    lines(text).map(str::trim).filter(|l| !l.is_empty()).take(3).map(|l| l.chars().take(140).collect::<String>().replace('\t', " ")).collect()
}
fn repaint(h: HWND) {
    if !h.is_invalid() {
        unsafe {
            let _ = InvalidateRect(Some(h), None, false);
        }
    }
}
fn pos(h: HWND, l: LPARAM) -> (f32, f32) {
    let s = unsafe { GetDpiForWindow(h) }.max(96) as f32 / 96.0;
    ((l.0 & 0xffff) as i16 as f32 / s, (l.0 >> 16 & 0xffff) as i16 as f32 / s)
}
fn track(h: HWND) {
    let mut t = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: h, dwHoverTime: 0 };
    unsafe {
        let _ = TrackMouseEvent(&mut t);
    }
}
fn hit(spots: &[Spot], x: f32, y: f32) -> Option<At> {
    spots.iter().rev().find(|s| s.r.has(x, y)).map(|s| s.at)
}

unsafe extern "system" fn dlg_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        let Some(d) = OPEN.with(|d| d.borrow().clone()).filter(|d| d.hwnd.get() == h) else { return DefWindowProcW(h, m, w, l) };
        match m {
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(h, &mut ps);
                d.paint(dc);
                let _ = EndPaint(h, &ps);
            }
            WM_ERASEBKGND => return LRESULT(1),
            WM_MOUSEMOVE => {
                track(h);
                let (x, y) = pos(h, l);
                let now = hit(&d.spots.borrow(), x, y);
                if d.hot.replace(now) != now {
                    repaint(h);
                }
            }
            WM_MOUSELEAVE => {
                d.hot.set(None);
                repaint(h);
            }
            WM_LBUTTONUP => {
                let (x, y) = pos(h, l);
                let at = hit(&d.spots.borrow(), x, y);
                if let Some(at) = at {
                    d.keys.set(false);
                    d.focus.set(Some(at));
                    d.press(at);
                }
            }
            WM_MOUSEWHEEL => d.scroll_by(-((w.0 >> 16) as i16 as f32) / 120.0 * 60.0),
            crate::window::WM_PRESS => {
                if let Some(at) = d.stops().into_iter().find(|a| a.key() == w.0) {
                    d.press(at);
                }
            }
            WM_GETOBJECT => return uia::get_object(h, w, l, uia::Of::Leave).unwrap_or_else(|| DefWindowProcW(h, m, w, l)),
            WM_CLOSE => d.done.set(Some(Press::Cancel)),
            _ => return DefWindowProcW(h, m, w, l),
        }
        LRESULT(0)
    }
}

// ----- the bar while waiting -----

pub const BAR_H: f32 = 48.0;
/// The bar shows: Oxide waits for programs.
pub fn waiting() -> bool {
    PLAN.with(|p| p.borrow().as_ref().is_some_and(|p| !p.waits.is_empty()))
}
fn bar_text() -> (String, bool) {
    PLAN.with(|p| {
        let p = p.borrow();
        let Some(p) = p.as_ref() else { return (String::new(), false) };
        let mut names: Vec<&str> = p.waits.iter().flat_map(|w| w.programs.split(", ")).collect();
        names.sort();
        names.dedup();
        let verb = if names.len() == 1 { "finishes" } else { "finish" };
        let list = if names.len() > 3 { format!("{} and {} more", names[..3].join(", "), names.len() - 3) } else { names.join(", ") };
        let update = p.why == Why::Update;
        let s = match p.why {
            Why::Update => format!("Oxide will update when {list} {verb}. If you cancel, the update won't be installed."),
            Why::App => format!("Oxide will close when {list} {verb}."),
            Why::Window => format!("This window will close when {list} {verb}."),
        };
        (s, update)
    })
}
/// Puts the bar at `rc` in the window, or takes it away.
pub fn place_bar(app: &'static App, rc: RECT, on: bool) {
    unsafe {
        let mut h = BAR.get();
        if !on || !waiting() {
            if !h.is_invalid() {
                let _ = DestroyWindow(BAR.replace(HWND::default()));
            }
            return;
        }
        if h.is_invalid() {
            let Ok(inst) = GetModuleHandleW(None) else { return };
            let wc = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(bar_proc),
                hInstance: inst.into(),
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                lpszClassName: w!("OxideLeaveBar"),
                ..Default::default()
            };
            RegisterClassExW(&wc);
            h = CreateWindowExW(Default::default(), w!("OxideLeaveBar"), w!("Waiting"), WS_CHILD | WS_CLIPSIBLINGS, 0, 0, 10, 10, Some(app.hwnd()), None, Some(inst.into()), None).unwrap_or_default();
            BAR.set(h);
        }
        let _ = SetWindowPos(h, Some(HWND_TOP), rc.left, rc.top, rc.right - rc.left, rc.bottom - rc.top, SWP_NOACTIVATE | SWP_SHOWWINDOW);
        repaint(h);
    }
}
fn paint_bar(app: &'static App, h: HWND, dc: HDC) {
    let t = app.theme.get();
    let mut rc = RECT::default();
    unsafe {
        let _ = GetClientRect(h, &mut rc);
    }
    let s = unsafe { GetDpiForWindow(h) }.max(96) as f32 / 96.0;
    let w = rc.right as f32 / s;
    let (text, update) = bar_text();
    let mut spots = vec![];
    let _ = app.gfx.paint(dc, R::new(0.0, 0.0, w, BAR_H), s, |p| {
        p.fill(R::new(0.0, 0.0, w, BAR_H), t.nav);
        p.fill(R::new(0.0, 0.0, w, 1.0), t.line);
        let mut x = w - 16.0;
        for (i, label) in [if update { "Update now" } else { "Close now" }, if update { "Cancel update" } else { "Cancel" }].iter().enumerate().rev() {
            let bw = p.g.text_width(label, Font::Body) + 32.0;
            x -= bw;
            let r = R::new(x, 9.0, bw, 30.0);
            x -= 8.0;
            p.round(r, 4.0, t.field);
            if BAR_HOT.get() == Some(At::Button(i)) {
                p.round(r, 4.0, t.press);
            }
            p.outline(r, 4.0, t.line, 1.0);
            p.text(label, r, Font::Body, t.text, true);
            spots.push(Spot { r, at: At::Button(i), name: label.to_string(), on: false, enabled: true });
        }
        p.glyph('\u{E916}', R::new(12.0, 0.0, 28.0, BAR_H), t.accent);
        p.text(&text, R::new(48.0, 0.0, x - 48.0, BAR_H), Font::Body, t.text, false);
    });
    BAR_SPOTS.with(|b| *b.borrow_mut() = spots);
}
fn press_bar(app: &'static App, i: usize) {
    if i == 1 {
        return cancel(app);
    }
    // Closing now ends the programs with their tabs.
    let ends = PLAN.with(|p| p.borrow_mut().as_mut().map(|p| std::mem::take(&mut p.waits)).unwrap_or_default());
    for r in ends {
        ask(app, HWND(r.hwnd as _), PARK, r.tab as isize);
    }
    finish(app);
}
unsafe extern "system" fn bar_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        let Some(app) = crate::window::app() else { return DefWindowProcW(h, m, w, l) };
        let at = |l: LPARAM| {
            let (x, y) = pos(h, l);
            BAR_SPOTS.with(|s| hit(&s.borrow(), x, y))
        };
        match m {
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(h, &mut ps);
                paint_bar(app, h, dc);
                let _ = EndPaint(h, &ps);
            }
            WM_ERASEBKGND => return LRESULT(1),
            WM_MOUSEMOVE => {
                track(h);
                let now = at(l);
                if BAR_HOT.replace(now) != now {
                    repaint(h);
                }
            }
            WM_MOUSELEAVE => {
                BAR_HOT.set(None);
                repaint(h);
            }
            WM_LBUTTONUP => {
                if let Some(At::Button(i)) = at(l) {
                    press_bar(app, i);
                }
            }
            crate::window::WM_PRESS => press_bar(app, w.0.wrapping_sub(100).min(1)),
            WM_GETOBJECT => return uia::get_object(h, w, l, uia::Of::LeaveBar).unwrap_or_else(|| DefWindowProcW(h, m, w, l)),
            _ => return DefWindowProcW(h, m, w, l),
        }
        LRESULT(0)
    }
}

/// What the accessibility tree reports for the dialog and the bar.
pub fn elements(h: HWND, bar: bool) -> Vec<uia::El> {
    let spots = if bar { BAR_SPOTS.with(|s| s.borrow().clone()) } else { OPEN.with(|d| d.borrow().as_ref().map(|d| d.spots.borrow().clone())).unwrap_or_default() };
    let mut o = [POINT::default()];
    let s = unsafe {
        MapWindowPoints(Some(h), None, &mut o);
        GetDpiForWindow(h).max(96) as f32 / 96.0
    };
    spots
        .into_iter()
        .map(|x| {
            let r = x.r.px(s);
            uia::El {
                name: x.name,
                key: x.at.key(),
                kind: if matches!(x.at, At::All | At::Tick(_)) { UIA_CheckBoxControlTypeId } else { UIA_ButtonControlTypeId },
                rect: RECT { left: r.left + o[0].x, right: r.right + o[0].x, top: r.top + o[0].y, bottom: r.bottom + o[0].y },
                enabled: x.enabled,
                checked: x.on,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn names_come_from_the_first_words() {
        let n = |s: &str| name_from(s);
        assert_eq!(n("\n\n# Shopping list\nmilk").as_deref(), Some("Shopping list"));
        assert_eq!(n("# To do\rmilk").as_deref(), Some("To do"));
        assert_eq!(n("- [ ] call: Bob / Eve?").as_deref(), Some("call Bob Eve"));
        assert_eq!(n("CON\n").as_deref(), Some("_CON"));
        assert_eq!(n("com1.txt").as_deref(), Some("_com1.txt"));
        assert_eq!(n("..."), None);
        assert_eq!(n(" \r\n\t"), None);
        assert!(n(&"word ".repeat(40)).unwrap().chars().count() <= 48);
        assert_eq!(n(&"x".repeat(300)).unwrap().len(), 48);
    }
    #[test]
    fn taken_names_get_a_number() {
        let d = std::env::temp_dir().join(format!("oxide-names-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("a.b.txt"), "").unwrap();
        assert_eq!(free(&d.join("a.b.txt"), &[]), d.join("a.b (2).txt"));
        assert_eq!(free(&d.join("c.txt"), &[d.join("C.TXT")]), d.join("c (2).txt"));
        std::fs::remove_dir_all(d).unwrap();
    }
    #[test]
    fn buttons_say_what_they_do() {
        let b = |t, n| buttons(Why::App, t, n, false).into_iter().map(|b| b.1).collect::<Vec<_>>();
        assert_eq!(b(2, 2), [Press::Go(false), Press::Cancel]);
        assert_eq!(b(1, 2), [Press::Go(false), Press::Go(true), Press::Cancel]);
        assert_eq!(b(0, 2), [Press::Go(false), Press::Go(true), Press::Cancel]);
        assert_eq!(buttons(Why::App, 0, 2, false)[0].0, "Decide later");
        assert_eq!(buttons(Why::Update, 0, 0, true).last().unwrap().0, "Cancel update");
    }
    #[test]
    fn running_programs_are_read_back() {
        let h = HWND(7 as _);
        let r = read_running("3\tC:\\a - cmd\tnode, ping\nbad\n", h);
        assert_eq!(r, [Running { hwnd: 7, tab: 3, title: "C:\\a - cmd".into(), programs: "node, ping".into() }]);
    }
}
