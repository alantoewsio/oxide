//! What shows extractions in a window: the panel at the right, where the
//! details pane is, and the progress ring in the command bar.
use super::{Job, State, broadcast, combined, leader, list, message, remove, size, start};
use crate::gfx::*;
use crate::taskman::dialogs::{self, Form};
use crate::term::page::colors;
use crate::theme::Theme;
use crate::uia;
use crate::window::{App, WM_PRESS};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ChildStdin;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::Controls::*;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

pub const WIDTH: f32 = 320.0;
const HEAD: f32 = 44.0;
const GAP: f32 = 8.0;
const CARD_HEAD: f32 = 56.0;
const GRAPH: f32 = 88.0;
const LINE: f32 = 18.0;
/// The panel stays this long after the last archive, so that it can be seen.
const LINGER: Duration = Duration::from_millis(1200);

fn red(t: &Theme) -> C {
    if t.dark { C(0xffff6b6b) } else { C(0xffc42b1c) }
}
fn green(t: &Theme) -> C {
    if t.dark { C(0xff6ccb5f) } else { C(0xff0f7b0f) }
}

/// Jobs go by a number here, which stays theirs whatever happens to the list.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Hit {
    Close,
    Clear,
    Name(u32),
    Expand(u32),
    Remove(u32),
}
impl Hit {
    fn key(self) -> usize {
        match self {
            Hit::Close => 1,
            Hit::Clear => 2,
            Hit::Name(n) => 4 + n as usize * 4,
            Hit::Expand(n) => 5 + n as usize * 4,
            Hit::Remove(n) => 6 + n as usize * 4,
        }
    }
    fn from_key(k: usize) -> Option<Hit> {
        let n = (k / 4).wrapping_sub(1) as u32;
        Some(match (k, k % 4) {
            (1, _) => Hit::Close,
            (2, _) => Hit::Clear,
            (4.., 0) => Hit::Name(n),
            (4.., 1) => Hit::Expand(n),
            (4.., 2) => Hit::Remove(n),
            _ => return None,
        })
    }
}

struct Card {
    n: u32,
    job: Job,
    r: R,
    /// The error below it, broken into lines.
    error: Vec<String>,
}

#[derive(Default)]
pub struct Panel {
    hwnd: Cell<HWND>,
    open: Cell<bool>,
    jobs: RefCell<Vec<Job>>,
    numbers: RefCell<HashMap<String, u32>>,
    expanded: RefCell<HashSet<u32>>,
    /// Where passwords go, for the jobs this window started.
    pipes: RefCell<HashMap<String, ChildStdin>>,
    close_at: Cell<Option<Instant>>,
    hot: Cell<Option<Hit>>,
    pressed: Cell<Option<Hit>>,
    scroll: Cell<f32>,
    ring: RefCell<Ring>,
}

impl Panel {
    pub fn create(&self, parent: HWND) -> Result<()> {
        unsafe {
            let inst = GetModuleHandleW(None)?;
            let wc = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(wndproc),
                hInstance: inst.into(),
                hCursor: LoadCursorW(None, IDC_ARROW)?,
                lpszClassName: w!("OxideExtract"),
                ..Default::default()
            };
            RegisterClassExW(&wc);
            let h = CreateWindowExW(Default::default(), w!("OxideExtract"), w!("Extraction"), WS_CHILD | WS_CLIPSIBLINGS, 0, 0, 10, 10, Some(parent), None, Some(inst.into()), None)?;
            self.hwnd.set(h);
            let _ = ChangeWindowMessageFilterEx(parent, message(), MSGFLT_ALLOW, None);
        }
        // What other windows are extracting shows here from the start.
        *self.jobs.borrow_mut() = list(&[]);
        self.number();
        self.open.set(self.active() > 0);
        Ok(())
    }
    pub fn hwnd(&self) -> HWND {
        self.hwnd.get()
    }
    pub fn is_open(&self) -> bool {
        self.open.get()
    }
    /// Shows or hides it in this window.
    pub fn set_open(&self, on: bool) {
        self.open.set(on);
        self.close_at.set(None);
    }
    /// Whether there is anything the ring stands for.
    pub fn any(&self) -> bool {
        !self.jobs.borrow().is_empty()
    }
    pub fn active(&self) -> usize {
        self.jobs.borrow().iter().filter(|j| j.active()).count()
    }
    fn failed(&self) -> usize {
        self.jobs.borrow().iter().filter(|j| j.state == State::Failed).count()
    }
    /// Whether to look again soon.
    pub fn busy(&self) -> bool {
        self.active() > 0 || self.close_at.get().is_some()
    }
    pub fn repaint(&self) {
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd()), None, false);
        }
    }
    /// Numbers new jobs; true if there were any.
    fn number(&self) -> bool {
        let mut m = self.numbers.borrow_mut();
        let before = m.len();
        for j in self.jobs.borrow().iter().rev() {
            let n = m.len() as u32;
            m.entry(j.id.clone()).or_insert(n);
        }
        m.len() > before
    }
    fn job(&self, n: u32) -> Option<Job> {
        let m = self.numbers.borrow();
        self.jobs.borrow().iter().find(|j| m.get(&j.id) == Some(&n)).cloned()
    }

    /// Reads the records again and decides whether the panel is open.
    pub fn refresh(&self) {
        let was = self.active() > 0;
        let new = list(&self.jobs.borrow());
        self.pipes.borrow_mut().retain(|id, _| new.iter().any(|j| j.id == *id && j.active()));
        *self.jobs.borrow_mut() = new;
        let added = self.number();
        if added {
            self.open.set(true);
            self.close_at.set(None);
        }
        let quiet = self.active() == 0 && self.failed() == 0;
        if quiet && (was || added) {
            self.close_at.set(Some(Instant::now() + LINGER));
        }
        if self.close_at.get().is_some_and(|t| Instant::now() >= t) {
            self.close_at.set(None);
            if quiet {
                self.open.set(false);
            }
        }
        if !self.any() {
            self.open.set(false);
            self.close_at.set(None);
        }
        self.repaint();
    }
    pub fn start(&self, archives: &[PathBuf]) {
        self.pipes.borrow_mut().extend(start(archives));
    }

    // ----- passwords -----

    /// Whether a job of this window waits for one.
    pub fn wants_password(&self) -> bool {
        !dialogs::is_open() && self.waiting().is_some()
    }
    fn waiting(&self) -> Option<Job> {
        let p = self.pipes.borrow();
        self.jobs.borrow().iter().rev().find(|j| j.state == State::Password && p.contains_key(&j.id)).cloned()
    }
    pub fn ask_password(&self, app: &'static App) {
        if dialogs::is_open() {
            return;
        }
        let Some(j) = self.waiting() else { return };
        let Some(mut pipe) = self.pipes.borrow_mut().remove(&j.id) else { return };
        let a = dialogs::ask(
            app,
            Form {
                title: "Extract archive".into(),
                head: "This archive needs a password".into(),
                text: j.title(),
                edits: vec![("Archive password".into(), String::new(), true)],
                buttons: vec!["Extract".into(), "Cancel".into()],
                ..Default::default()
            },
        );
        if a.button == Some(0) {
            let _ = pipe.write_all(format!("{}\n", a.edits.first().cloned().unwrap_or_default()).as_bytes());
        }
        // Closing the pipe without a password cancels the extraction.
    }

    // ----- layout -----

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
    /// The cards from the top, and the height of all.
    fn cards(&self, g: &Gfx, w: f32) -> (Vec<Card>, f32) {
        let m = self.numbers.borrow();
        let ex = self.expanded.borrow();
        let mut y = HEAD - self.scroll.get();
        let mut v = vec![];
        for j in self.jobs.borrow().iter() {
            let n = m.get(&j.id).copied().unwrap_or(0);
            let h = CARD_HEAD
                + match j.state {
                    State::Running if ex.contains(&n) => GRAPH + 8.0 + 4.0 * LINE + 10.0,
                    State::Running => GRAPH + 8.0 + LINE + 10.0,
                    _ => 0.0,
                };
            let error = if j.state == State::Failed { wrap(g, &j.error, w - 24.0 - 20.0) } else { vec![] };
            v.push(Card { n, job: j.clone(), r: R::new(12.0, y, w - 24.0, h), error });
            let e = &v[v.len() - 1];
            y += h + e.error_h() + GAP;
        }
        (v, y + self.scroll.get() + 4.0)
    }
    fn clamp_scroll(&self, g: &Gfx) {
        let (w, h) = self.size();
        let max = (self.cards(g, w).1 - h).max(0.0);
        self.scroll.set(self.scroll.get().clamp(0.0, max));
    }
    fn spots(&self, g: &Gfx) -> Vec<(R, Hit, String)> {
        let (w, h) = self.size();
        let mut v = vec![];
        for c in self.cards(g, w).0 {
            let r = c.r;
            let title = c.job.title();
            let tw = g.text_width(&title, Font::Bold).min(c.name_w());
            v.push((R::new(r.x + 48.0, r.y + 8.0, tw, 20.0), Hit::Name(c.n), title.clone()));
            if c.job.state == State::Running {
                let open = self.expanded.borrow().contains(&c.n);
                v.push((R::new(r.x + r.w - 62.0, r.y + 12.0, 28.0, 28.0), Hit::Expand(c.n), format!("{} details of {title}", if open { "Hide" } else { "Show" })));
            }
            v.push((R::new(r.x + r.w - 34.0, r.y + 12.0, 28.0, 28.0), Hit::Remove(c.n), format!("{} {title}", if c.job.active() { "Cancel and remove" } else { "Remove" })));
        }
        // Cards scroll away under the heading.
        v.retain(|s| s.0.y + s.0.h > HEAD && s.0.y < h);
        for s in &mut v {
            let cut = (HEAD - s.0.y).max(0.0);
            s.0.y += cut;
            s.0.h -= cut;
        }
        if self.jobs.borrow().iter().any(|j| !j.active()) {
            let cw = g.text_width("Clear", Font::Body);
            v.push((R::new(w - 52.0 - cw, 12.0, cw, 22.0), Hit::Clear, "Clear".into()));
        }
        v.push((R::new(w - 40.0, 9.0, 28.0, 28.0), Hit::Close, "Close".into()));
        v
    }
    fn hit(&self, g: &Gfx, x: f32, y: f32) -> Option<Hit> {
        self.spots(g).iter().find(|s| s.0.has(x, y)).map(|s| s.1)
    }

    fn press(&self, app: &'static App, h: Hit) {
        match h {
            Hit::Close => app.show_extractions(false),
            Hit::Clear => {
                for j in self.jobs.borrow().iter().filter(|j| !j.active()) {
                    remove(j);
                }
                broadcast();
            }
            Hit::Remove(n) => {
                if let Some(j) = self.job(n) {
                    remove(&j);
                    broadcast();
                }
            }
            Hit::Expand(n) => {
                let mut e = self.expanded.borrow_mut();
                if !e.remove(&n) {
                    e.insert(n);
                }
            }
            Hit::Name(n) => {
                if let Some(j) = self.job(n) {
                    let parent = Path::new(&j.archive).parent().map(|p| p.display().to_string()).unwrap_or_default();
                    app.show_folder(if Path::new(&j.folder).is_dir() { &j.folder } else { &parent });
                }
            }
        }
        self.clamp_scroll(&app.gfx);
        self.repaint();
    }

    // ----- painting -----

    fn paint(&self, app: &App, dc: HDC) {
        let t = app.theme.get();
        self.clamp_scroll(&app.gfx);
        let (w, h) = self.size();
        let (cards, all) = self.cards(&app.gfx, w);
        let spots = self.spots(&app.gfx);
        let r = app.gfx.paint(dc, R::new(0.0, 0.0, w, h), self.scale(), |p| {
            let (bg, card, line) = colors(&t);
            p.fill(R::new(0.0, 0.0, w, h), bg);
            p.clip(R::new(0.0, HEAD, w, (h - HEAD).max(0.0)), || {
                for c in cards.iter().filter(|c| c.r.y < h && c.r.y + c.r.h + c.error_h() > HEAD) {
                    p.round(c.r, 6.0, card);
                    p.outline(c.r, 6.0, line, 1.0);
                    self.draw_card(p, &t, c);
                }
            });
            if all > h {
                let (track, len) = (h - HEAD, (h - HEAD) * h / all);
                p.round(R::new(w - 6.0, HEAD + self.scroll.get() / (all - h).max(1.0) * (track - len), 3.0, len), 1.5, t.dim.fade(0.6));
            }
            p.text("Extraction", R::new(16.0, 8.0, w - 130.0, 30.0), Font::Subtitle, t.text, false);
            p.fill(R::new(0.0, 0.0, 1.0, h), t.line);
            for (r, hit, name) in &spots {
                let hot = self.hot.get() == Some(*hit);
                let back = |c| {
                    if hot {
                        p.round(*r, 4.0, if self.pressed.get() == Some(*hit) { t.press } else { t.hover });
                    }
                    c
                };
                match hit {
                    Hit::Clear => {
                        p.text(name, R::new(r.x, r.y, r.w + 2.0, r.h), Font::Body, t.accent, false);
                        if hot {
                            p.fill(R::new(r.x, r.y + r.h - 4.0, r.w, 1.0), t.accent);
                        }
                    }
                    Hit::Close => p.glyph_small('\u{E8BB}', *r, back(t.text)),
                    Hit::Remove(_) | Hit::Expand(_) => {
                        let up = matches!(hit, Hit::Expand(n) if self.expanded.borrow().contains(n));
                        let g = if matches!(hit, Hit::Remove(_)) { '\u{E8BB}' } else if up { '\u{E70E}' } else { '\u{E70D}' };
                        p.clip(R::new(0.0, HEAD, w, h), || p.glyph_small(g, *r, back(t.text)));
                    }
                    Hit::Name(_) => {
                        if hot && r.y > HEAD {
                            p.fill(R::new(r.x, r.y + r.h - 2.0, r.w, 1.0), t.accent);
                        }
                    }
                }
            }
        });
        if let Err(e) = r {
            crate::session::log(&format!("extraction panel: {e}"));
        }
    }
    fn draw_card(&self, p: &Painter, t: &Theme, c: &Card) {
        let (r, j) = (c.r, &c.job);
        let pc = (j.fraction * 100.0).min(100.0);
        let (g, color) = match j.state {
            State::Done => ('\u{E73E}', green(t)),
            State::Failed => ('\u{E8BB}', red(t)),
            _ => ('\u{E896}', t.accent),
        };
        let dot = R::new(r.x + 8.0, r.y + 12.0, 32.0, 32.0);
        p.round(dot, 16.0, color.fade(0.14));
        if j.active() { p.glyph(g, dot, color) } else { p.glyph_small(g, dot, color) };
        p.text(&j.title(), R::new(r.x + 48.0, r.y + 8.0, c.name_w(), 20.0), Font::Bold, t.accent, false);
        let to = Path::new(&j.folder).file_name().map_or(j.folder.clone(), |n| n.to_string_lossy().to_string());
        let sub = match j.state {
            State::Waiting => "Waiting...".to_string(),
            State::Password => "Waiting for the password...".to_string(),
            State::Running if j.folder.is_empty() => "Reading the archive...".to_string(),
            State::Running => format!("Extracting to \"{to}\" ({pc:.0}%)"),
            State::Done => format!("Extracted to \"{to}\""),
            State::Failed => "Error extracting".to_string(),
        };
        p.text(&sub, R::new(r.x + 48.0, r.y + 28.0, c.name_w(), 20.0), Font::Small, t.dim, false);
        if j.state == State::Running {
            let g = R::new(r.x + 10.0, r.y + CARD_HEAD, r.w - 20.0, GRAPH);
            graph(p, t, g, j);
            let x = R::new(g.x, g.y + GRAPH + 8.0, g.w, LINE);
            let row = |i: usize, s: String| p.text(&s, R::new(x.x, x.y + i as f32 * LINE, x.w, LINE), Font::Small, if i == 0 { t.text } else { t.dim }, false);
            let done = j.fraction * j.total as f64;
            row(0, format!("{} of {} processed", size(done), size(j.total as f64)));
            if self.expanded.borrow().contains(&c.n) {
                row(1, format!("Name: {}", j.name));
                row(2, format!("Time remaining: {}", remaining(j.total as f64 - done, j.speed)));
                row(3, format!("Items remaining: {} of {}", j.files.saturating_sub(j.files_done), j.files));
            }
        }
        if !c.error.is_empty() {
            let e = R::new(r.x, r.y + r.h + 4.0, r.w, c.error_h() - 4.0);
            p.round(e, 6.0, red(t).fade(0.12));
            p.outline(e, 6.0, red(t).fade(0.45), 1.0);
            for (i, l) in c.error.iter().enumerate() {
                p.text(l, R::new(e.x + 10.0, e.y + 7.0 + i as f32 * LINE, e.w - 20.0, LINE), Font::Small, red(t), false);
            }
        }
    }

    // ----- the ring -----

    /// Moves the ring on. True while it is changing, and wants another frame.
    pub fn step_ring(&self) -> bool {
        self.ring.borrow_mut().step(&self.jobs.borrow(), Instant::now())
    }
    /// What the ring says, for its tooltip and screen readers.
    pub fn ring_name(&self) -> String {
        let (a, f) = (self.active(), self.failed());
        let failed = if f > 0 { format!("{f} failed") } else { String::new() };
        match (a, f) {
            (0, 0) => "Extraction finished".into(),
            (0, _) => format!("Extraction: {failed}"),
            _ => {
                let pc = combined(&self.jobs.borrow()) * 100.0;
                format!("Extracting {a} archive{}, {pc:.0}%{}{failed}", if a == 1 { "" } else { "s" }, if f > 0 { ", " } else { "" })
            }
        }
    }
    pub fn draw_ring(&self, p: &Painter, r: R, t: &Theme, text: C) {
        let (active, failed) = (self.active(), self.failed());
        let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
        let k = self.ring.borrow();
        let track = text.fade(0.14);
        if active > 0 && failed > 0 {
            // Around the ring, not over it.
            for (w, a) in [(4.0, 0.16), (2.5, 0.22), (1.0, 0.30)] {
                p.arc(cx, cy, OUTER + 1.5 + w / 2.0, 1.0, red(t).fade(a), w);
            }
        }
        p.arc(cx, cy, OUTER, 1.0, track, 3.0);
        p.arc(cx, cy, OUTER, k.outer, if active == 0 && failed > 0 { red(t) } else { t.accent }, 3.0);
        if k.leader.is_some() {
            let m = k.merge * k.merge * (3.0 - 2.0 * k.merge);
            let (rad, w, a) = (INNER + (OUTER - INNER) * m, 2.5 + 0.5 * m, 1.0 - m);
            p.arc(cx, cy, rad, 1.0, track.fade(a), w);
            p.arc(cx, cy, rad, k.inner, t.accent.fade(a * 0.8), w);
            let glow = k.glow() * a;
            if glow > 0.0 {
                // On a light background white needs an edge to be seen.
                if !t.dark {
                    p.arc(cx, cy, rad, 1.0, C(0xff707070).fade(glow * 0.7), w + 1.5);
                }
                p.arc(cx, cy, rad, 1.0, C(0xffffffff).fade(glow), w);
            }
        }
        match (active, failed) {
            (0, 0) => p.glyph_small('\u{E73E}', r, t.accent),
            (0, n) => p.text(&n.min(99).to_string(), r, Font::Small, red(t), true),
            (n, _) => p.text(&n.min(99).to_string(), r, Font::Small, text, true),
        }
    }
}

const OUTER: f32 = 14.0;
const INNER: f32 = 10.0;
const RISE: f32 = 0.12;
const FALL: f32 = 0.35;
const MERGE: f32 = 0.3;

#[derive(Default)]
struct Ring {
    /// Shown progress of everything, which follows the real one smoothly.
    outer: f32,
    /// The same for the archive that is furthest.
    inner: f32,
    leader: Option<String>,
    /// 0 while the inner ring is on its own, 1 once it is part of the outer.
    merge: f32,
    pulse: Option<Instant>,
    active: bool,
    last: Option<Instant>,
}
impl Ring {
    fn step(&mut self, jobs: &[Job], now: Instant) -> bool {
        let dt = self.last.replace(now).map_or(0.0, |l| now.saturating_duration_since(l).as_secs_f32()).min(0.2);
        let active = jobs.iter().any(|j| j.active());
        let target = if active { combined(jobs) as f32 } else { 1.0 };
        if active && !self.active {
            self.outer = target; // A new batch starts afresh.
        }
        self.active = active;
        let near = 1.0 - (-dt * 12.0).exp();
        let follow = |v: &mut f32, to: f32| {
            *v = if (to - *v).abs() < 0.003 { to } else { *v + (to - *v) * near };
            *v != to
        };
        let mut moving = follow(&mut self.outer, target);
        match leader(jobs, self.leader.as_deref()) {
            Some(l) => {
                let to = l.fraction as f32;
                match &self.leader {
                    None => {
                        (self.inner, self.merge) = (to, 1.0);
                        self.leader = Some(l.id.clone());
                    }
                    Some(old) if *old != l.id => {
                        self.leader = Some(l.id.clone());
                        self.pulse = Some(now);
                    }
                    _ => {}
                }
                self.merge = (self.merge - dt / MERGE).max(0.0);
                match self.pulse.map(|p| now.saturating_duration_since(p).as_secs_f32()) {
                    // The old value stays until the white covers it.
                    Some(s) if s < RISE => {}
                    Some(s) => {
                        self.inner = to;
                        if s >= RISE + FALL {
                            self.pulse = None;
                        }
                    }
                    None => moving |= follow(&mut self.inner, to),
                }
                moving |= self.merge > 0.0 || self.pulse.is_some();
            }
            None if self.leader.is_some() => {
                follow(&mut self.inner, target);
                self.merge += dt / MERGE;
                moving = true;
                if self.merge >= 1.0 {
                    (self.leader, self.merge, self.pulse) = (None, 1.0, None);
                }
            }
            None => {}
        }
        moving
    }
    /// How white the inner ring is.
    fn glow(&self) -> f32 {
        let (Some(p), Some(l)) = (self.pulse, self.last) else { return 0.0 };
        let s = l.saturating_duration_since(p).as_secs_f32();
        if s < RISE { s / RISE } else { (1.0 - (s - RISE) / FALL).max(0.0) }
    }
}

impl Card {
    fn name_w(&self) -> f32 {
        self.r.w - 48.0 - if self.job.state == State::Running { 66.0 } else { 38.0 }
    }
    fn error_h(&self) -> f32 {
        if self.error.is_empty() { 0.0 } else { self.error.len() as f32 * LINE + 18.0 }
    }
}
/// Speed over progress, as the Files app draws it: the shape grows to the
/// right with the percentage, the line is the speed now.
fn graph(p: &Painter, t: &Theme, r: R, j: &Job) {
    p.round(r, 4.0, t.accent.fade(0.06));
    let top = j.points.iter().map(|p| p.1).fold(j.speed as f32, f32::max).max(1.0);
    let at = |x: f32, y: f32| (r.x + r.w * x / 100.0, r.y + r.h - y / top * (r.h - 46.0) - 3.0);
    p.clip(r, || {
        if let (Some(f), Some(l)) = (j.points.first(), j.points.last()) {
            let mut v = vec![(r.x, r.y + r.h), (r.x, at(0.0, f.1).1)];
            v.extend(j.points.iter().map(|p| at(p.0, p.1)));
            v.push((at(l.0, 0.0).0, r.y + r.h));
            p.path(&v, t.accent.fade(if t.dark { 0.45 } else { 0.3 }), true, 0.0);
            p.path(&v[1..v.len() - 1], t.accent, false, 1.0);
        }
        let y = at(0.0, j.speed as f32).1;
        p.fill(R::new(r.x, y, r.w, 1.5), t.accent);
    });
    p.outline(r, 4.0, t.dim.fade(0.6), 1.0);
    p.text_right("Speed:", R::new(r.x + 8.0, r.y + 4.0, r.w - 16.0, 14.0), Font::Small, t.dim);
    p.text_right(&format!("{}/s", size(j.speed)), R::new(r.x + 8.0, r.y + 19.0, r.w - 16.0, 18.0), Font::Bold, t.text);
}
fn remaining(bytes: f64, speed: f64) -> String {
    if speed < 1.0 {
        return "Calculating...".into();
    }
    let s = (bytes / speed).ceil().max(1.0) as u64;
    let of = |n: u64, u: &str| format!("{n} {u}{}", if n == 1 { "" } else { "s" });
    match s {
        0..60 => format!("About {}", of(s, "second")),
        60..3600 => format!("About {} and {}", of(s / 60, "minute"), of(s % 60, "second")),
        _ => format!("About {} and {}", of(s / 3600, "hour"), of(s % 3600 / 60, "minute")),
    }
}
/// Breaks text into lines, long file names too.
fn wrap(g: &Gfx, s: &str, w: f32) -> Vec<String> {
    let mut v = vec![];
    let fits = |s: &str| g.text_width(s, Font::Small) <= w;
    for l in dialogs::wrap(g, s, w) {
        let mut line = String::new();
        if !fits(&l) {
            for c in l.chars() {
                line.push(c);
                if !fits(&line) {
                    line.pop();
                    v.push(std::mem::replace(&mut line, c.to_string()));
                }
            }
            v.push(line);
        } else {
            v.push(l);
        }
    }
    v.truncate(12);
    v
}

/// What the accessibility tree reports for the panel.
pub fn elements() -> Vec<uia::El> {
    let Some(a) = crate::window::app() else { return vec![] };
    let p = a.extracts();
    let mut o = [POINT::default()];
    unsafe {
        MapWindowPoints(Some(p.hwnd()), None, &mut o);
    }
    let s = p.scale();
    let el = |r: R, name: String, key, kind| {
        let r = r.px(s);
        uia::El { name, key, kind, rect: RECT { left: r.left + o[0].x, right: r.right + o[0].x, top: r.top + o[0].y, bottom: r.bottom + o[0].y }, enabled: true, checked: false }
    };
    p.spots(&a.gfx).into_iter().map(|(r, h, n)| el(r, n, h.key(), if matches!(h, Hit::Name(_) | Hit::Clear) { UIA_HyperlinkControlTypeId } else { UIA_ButtonControlTypeId })).collect()
}

unsafe extern "system" fn wndproc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        let Some(a) = crate::window::app().filter(|a| a.extracts().hwnd() == h) else { return DefWindowProcW(h, m, w, l) };
        let p = a.extracts();
        let s = p.scale();
        let hit = || p.hit(&a.gfx, (l.0 & 0xffff) as i16 as f32 / s, (l.0 >> 16 & 0xffff) as i16 as f32 / s);
        match m {
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(h, &mut ps);
                p.paint(a, dc);
                let _ = EndPaint(h, &ps);
            }
            WM_ERASEBKGND => return LRESULT(1),
            WM_SIZE => p.repaint(),
            WM_MOUSEMOVE => {
                let mut tme = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: h, dwHoverTime: 0 };
                let _ = TrackMouseEvent(&mut tme);
                let x = hit();
                if x != p.hot.get() {
                    p.hot.set(x);
                    p.repaint();
                }
            }
            WM_MOUSELEAVE => {
                p.hot.set(None);
                p.repaint();
            }
            WM_SETCURSOR if matches!(p.hot.get(), Some(Hit::Name(_) | Hit::Clear)) => {
                SetCursor(LoadCursorW(None, IDC_HAND).ok());
                return LRESULT(1);
            }
            WM_LBUTTONDOWN => {
                p.pressed.set(hit());
                SetCapture(h);
                p.repaint();
            }
            WM_LBUTTONUP => {
                let was = p.pressed.take();
                let _ = ReleaseCapture();
                if let Some(x) = hit().filter(|x| Some(*x) == was) {
                    p.press(a, x);
                }
                p.repaint();
            }
            WM_CAPTURECHANGED => p.pressed.set(None),
            WM_MOUSEWHEEL => {
                p.scroll.set(p.scroll.get() - (w.0 >> 16) as i16 as f32 / 120.0 * 64.0);
                p.clamp_scroll(&a.gfx);
                p.repaint();
            }
            WM_PRESS => {
                if let Some(x) = Hit::from_key(w.0) {
                    p.press(a, x);
                }
            }
            WM_GETOBJECT => {
                return uia::get_object(h, w, l, uia::Of::Extraction).unwrap_or_else(|| DefWindowProcW(h, m, w, l));
            }
            _ => return DefWindowProcW(h, m, w, l),
        }
        LRESULT(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn job(id: &str, fraction: f64) -> Job {
        Job { id: id.into(), state: State::Running, total: 100, fraction, ..Default::default() }
    }
    #[test]
    fn element_keys_round_trip() {
        for h in [Hit::Close, Hit::Clear, Hit::Name(0), Hit::Expand(0), Hit::Remove(0), Hit::Name(9), Hit::Remove(9)] {
            assert_eq!(Hit::from_key(h.key()), Some(h));
        }
        assert_eq!((Hit::from_key(0), Hit::from_key(3), Hit::from_key(7)), (None, None, None));
    }
    /// Runs the ring for a while; returns the whitest it got.
    fn run(r: &mut Ring, jobs: &[Job], t: &mut Instant, ms: u64) -> f32 {
        (0..ms / 10).fold(0.0, |m, _| {
            *t += Duration::from_millis(10);
            r.step(jobs, *t);
            r.glow().max(m)
        })
    }
    #[test]
    fn the_inner_ring_comes_pulses_and_goes() {
        let (mut r, mut t) = (Ring::default(), Instant::now());
        let mut v = vec![job("a", 0.5)];
        assert_eq!(run(&mut r, &v, &mut t, 1000), 0.0);
        assert!(r.leader.is_none() && r.outer == 0.5);
        // A second one: the inner ring comes out without a pulse.
        v.push(job("b", 0.1));
        assert_eq!(run(&mut r, &v, &mut t, 1000), 0.0);
        assert!(r.leader.as_deref() == Some("a") && r.merge == 0.0 && r.inner == 0.5 && r.outer == 0.3);
        // It overtakes: white, then its progress.
        v[1].fraction = 0.8;
        assert!(run(&mut r, &v, &mut t, 100) > 0.5);
        assert_eq!(r.inner, 0.5);
        assert!(run(&mut r, &v, &mut t, 900) > 0.95);
        assert!(r.inner == 0.8 && r.glow() == 0.0 && r.pulse.is_none());
        // Only one left: the inner ring goes into the outer one.
        v.remove(1);
        run(&mut r, &v, &mut t, 100);
        assert!(r.leader.is_some() && r.merge > 0.0 && r.merge < 1.0);
        run(&mut r, &v, &mut t, 900);
        assert!(r.leader.is_none() && r.outer == 0.5);
        assert!(!r.step(&v, t));
    }
    #[test]
    fn times() {
        assert_eq!(remaining(10.0, 0.0), "Calculating...");
        assert_eq!(remaining(100.0, 100.0), "About 1 second");
        assert_eq!(remaining(6100.0, 100.0), "About 1 minute and 1 second");
    }
}
