//! Task Manager as a tab: the pages, columns, order, groups and menus of
//! Windows 11's own (docs/evidence.md), with Oxide's window around them.
mod actions;
pub mod dialogs;
mod hw;
mod lists;
pub mod nt;
pub mod page;
mod perf;
mod proc;
mod table;
mod tray;
mod view;

pub use page::Page;
pub use view::{PAGES, Tp};

use hw::{Hw, Pc};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use view::{Data, Snap};
use windows::Win32::Foundation::*;
use windows::Win32::System::Com::*;
use windows::Win32::UI::WindowsAndMessaging::*;

/// Tells the page that its outbox holds something.
pub const WM_NEWS: u32 = WM_APP + 42;

pub enum News {
    Pc(Box<Pc>),
    Data(Box<Data>),
    Startup(Vec<lists::Startup>, Option<f64>),
    History(Vec<lists::AppUse>),
    /// Something to tell: a heading, a text and a file it is about.
    Said(String, String, Option<String>),
    /// An action went through; read everything again.
    Done,
}
/// What other threads leave for the page. Only the page's window handle goes
/// with it, so a closed page costs nothing.
#[derive(Clone)]
pub struct Outbox {
    items: Arc<Mutex<Vec<News>>>,
    hwnd: isize,
}
impl Outbox {
    fn new(h: HWND) -> Outbox {
        Outbox { items: Default::default(), hwnd: h.0 as isize }
    }
    fn put(&self, n: News) {
        if let Ok(mut v) = self.items.lock() {
            v.push(n);
        }
        unsafe {
            let _ = PostMessageW(Some(HWND(self.hwnd as _)), WM_NEWS, WPARAM(0), LPARAM(0));
        }
    }
    fn take(&self) -> Vec<News> {
        self.items.lock().map(|mut v| std::mem::take(&mut *v)).unwrap_or_default()
    }
    /// Runs slow work on a thread of its own; its news goes to the page.
    fn work(&self, job: impl FnOnce() -> News + Send + 'static) {
        let o = self.clone();
        let _ = std::thread::Builder::new().name("oxide-taskman-job".into()).spawn(move || {
            unsafe {
                let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            }
            o.put(job());
        });
    }
}

pub enum Ctl {
    /// Seconds between samples, or none while paused.
    Period(Option<f64>),
    Now,
    /// Names and icons of new processes were found.
    Named,
    Stop,
}
/// The time between samples at the update speed set.
pub fn period() -> Option<f64> {
    match crate::settings::get("task.speed").as_str() {
        "high" => Some(0.5),
        "low" => Some(4.0),
        "paused" => None,
        _ => Some(1.0),
    }
}
/// Starts the thread that looks at the PC again and again.
fn sampler(out: Outbox, mut period: Option<f64>) -> Sender<Ctl> {
    let (tx, rx) = channel();
    let named = tx.clone();
    let _ = std::thread::Builder::new().name("oxide-taskman".into()).spawn(move || {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        run(&out, &rx, named, &mut period);
    });
    tx
}
fn run(out: &Outbox, rx: &Receiver<Ctl>, named: Sender<Ctl>, period: &mut Option<f64>) {
    let mut hw = Hw::new();
    let mut procs = proc::Procs::new(move || {
        let _ = named.send(Ctl::Named);
    });
    let mut groups = Default::default();
    let (mut last, mut interrupts, mut count) = (Instant::now(), 0, 0u32);
    out.put(News::Pc(Box::new(hw.pc.clone())));
    loop {
        let secs = if count == 0 { 0.0 } else { last.elapsed().as_secs_f64() };
        last = Instant::now();
        out.put(News::Data(Box::new(Data::new(look(&mut hw, &mut procs, &mut groups, secs, &mut interrupts)))));
        count += 1;
        // Rates need two samples, so the second one comes early.
        let wait = if count == 1 { Some(0.5) } else { *period };
        let mut due = wait.map(|w| last + Duration::from_secs_f64(w));
        loop {
            let m = match due {
                Some(d) => rx.recv_timeout(d.saturating_duration_since(Instant::now())),
                None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
            };
            match m {
                Err(RecvTimeoutError::Timeout) => break,
                Err(RecvTimeoutError::Disconnected) | Ok(Ctl::Stop) => return,
                Ok(Ctl::Period(p)) => {
                    *period = p;
                    due = p.map(|w| last + Duration::from_secs_f64(w));
                }
                // Not at once: too short a time gives wild rates.
                Ok(Ctl::Now) => due = Some(last + Duration::from_millis(250)),
                Ok(Ctl::Named) if due.is_none() => due = Some(last + Duration::from_millis(250)),
                Ok(Ctl::Named) => {}
            }
        }
    }
}
fn look(hw: &mut Hw, procs: &mut proc::Procs, groups: &mut std::collections::HashMap<String, String>, secs: f64, interrupts: &mut u64) -> Snap {
    let mut ps = procs.sample(secs, *interrupts);
    let sys = hw.sample(secs, &mut ps);
    *interrupts = sys.interrupt_time;
    procs.power(&mut ps);
    let wins = lists::windows();
    for w in wins.iter().filter(|w| w.hung) {
        if let Some(p) = ps.iter_mut().find(|p| p.pid == w.pid) {
            p.hung = true;
        }
    }
    Snap { procs: ps, sys, wins, services: lists::services(groups), sessions: lists::sessions(), base_ghz: hw.pc.base_ghz }
}

// ----- one Task Manager for all windows -----

pub fn show_message() -> u32 {
    unsafe { RegisterWindowMessageW(windows::core::w!("Oxide.ShowTaskManager")) }
}
/// `wParam` of a question that brings nothing forward.
pub const ASK: usize = 1000;
/// Whether another Oxide window has the Task Manager. Unless only asked, that
/// window comes forward with the page.
pub fn elsewhere(own: HWND, what: usize) -> bool {
    let msg = show_message();
    crate::settings::windows().into_iter().filter(|h| *h != own).any(|h| unsafe {
        let mut pid = 0;
        GetWindowThreadProcessId(h, Some(&mut pid));
        let _ = AllowSetForegroundWindow(pid);
        let mut r = 0;
        SendMessageTimeoutW(h, msg, WPARAM(what), LPARAM(0), SMTO_ABORTIFHUNG, 1500, Some(&mut r));
        r == 1
    })
}
pub fn page_code(p: Option<Tp>) -> usize {
    p.and_then(|p| PAGES.iter().position(|x| x.0 == p)).map_or(0, |i| i + 1)
}
pub fn page_of(code: usize) -> Option<Tp> {
    PAGES.get(code.wrapping_sub(1)).map(|p| p.0)
}
pub use tray::{WM_TRAY, tray, tray_event};

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn page_codes_round_trip() {
        for (p, ..) in PAGES {
            assert_eq!(page_of(page_code(Some(p))), Some(p));
        }
        assert_eq!((page_of(0), page_code(None), page_of(ASK)), (None, 0, None));
    }
    #[test]
    fn looks_at_this_pc() {
        let (mut hw, mut procs, mut groups, mut i) = (Hw::new(), proc::Procs::new(|| {}), Default::default(), 0);
        look(&mut hw, &mut procs, &mut groups, 0.0, &mut i);
        std::thread::sleep(Duration::from_millis(300));
        let t = Instant::now();
        let d = Data::new(look(&mut hw, &mut procs, &mut groups, 0.3, &mut i));
        println!("a sample takes {:?}", t.elapsed());
        let me = std::process::id();
        assert!(d.proc(me).is_some() && d.family(me).is_some());
        let shown: usize = d.families.iter().map(|f| f.pids.len()).sum();
        assert_eq!(shown, d.snap.procs.iter().filter(|p| p.pid != 0).count(), "every process is in one family");
        for (tp, ..) in PAGES {
            let Some(defs) = tp.columns() else { continue };
            let mut t = table::Table::new(defs, "");
            t.cols.iter_mut().for_each(|c| c.shown = true);
            let c = view::Ctx::new(&d, &[], &[], "");
            let rows = c.rows(tp, &t);
            assert!(matches!(tp, Tp::Startup | Tp::History) || !rows.is_empty(), "{tp:?}");
            for r in rows.iter().take(60) {
                assert!(!c.cell(tp, &r.key, "name").text.is_empty(), "{:?}", r.key);
                t.cols.iter().for_each(|x| drop(c.cell(tp, &r.key, x.def.id)));
            }
        }
    }
}
