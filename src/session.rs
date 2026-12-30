//! Saved window state, crash recovery and the log file.
use crate::shell::*;
use crate::window::Panes;
use std::cell::RefCell;
use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime};
use windows::Win32::Foundation::*;
use windows::Win32::System::Diagnostics::Debug::*;
use windows::Win32::System::LibraryLoader::*;
use windows::core::PCWSTR;

#[derive(Clone, Debug, PartialEq)]
pub struct State {
    pub rect: Option<RECT>,
    pub maximized: bool,
    pub panes: Panes,
    pub active: usize,
    pub tabs: Vec<String>,
}
impl Default for State {
    fn default() -> State {
        State { rect: None, maximized: false, panes: Panes { nav: true, details: false, preview: false }, active: 0, tabs: vec![] }
    }
}

impl State {
    fn write(&self) -> String {
        let b = |b: bool| b as u8;
        let r = self.rect.unwrap_or_default();
        let mut s = format!("rect={},{},{},{}\nmax={}\n", r.left, r.top, r.right, r.bottom, b(self.maximized));
        s += &format!("nav={}\ndetails={}\npreview={}\nactive={}\n", b(self.panes.nav), b(self.panes.details), b(self.panes.preview), self.active);
        for t in &self.tabs {
            s += &format!("tab={t}\n");
        }
        s
    }
    /// Unknown or damaged lines are ignored, so a bad file never blocks startup.
    fn read(s: &str) -> State {
        let mut o = State::default();
        for (k, v) in s.lines().filter_map(|l| l.split_once('=')) {
            let on = v == "1";
            match k {
                "rect" => {
                    let n: Vec<i32> = v.split(',').filter_map(|n| n.parse().ok()).collect();
                    if let [left, top, right, bottom] = n[..]
                        && right > left
                        && bottom > top
                    {
                        o.rect = Some(RECT { left, top, right, bottom });
                    }
                }
                "max" => o.maximized = on,
                "nav" => o.panes.nav = on,
                "details" => o.panes.details = on,
                "preview" => o.panes.preview = on,
                "active" => o.active = v.parse().unwrap_or(0),
                "tab" if !v.is_empty() => o.tabs.push(v.to_string()),
                _ => {}
            }
        }
        o
    }
}

pub fn load() -> State {
    std::fs::read_to_string(data_dir().join("session.txt")).map(|s| State::read(&s)).unwrap_or_default()
}
pub fn save(s: &State) {
    // Written aside and renamed, so a crash cannot leave half a file.
    let (d, text) = (data_dir(), s.write());
    let tmp = d.join(format!("session.{}.tmp", std::process::id()));
    if std::fs::write(&tmp, text).and_then(|_| std::fs::rename(&tmp, d.join("session.txt"))).is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    if let Ok(mut r) = RECOVER.lock() {
        *r = s.tabs.clone();
    }
}

pub fn log(m: &str) {
    let p = data_dir().join("oxide.log");
    if std::fs::metadata(&p).is_ok_and(|m| m.len() > 1 << 20) {
        let _ = std::fs::rename(&p, p.with_extension("old.log"));
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(p) {
        let t = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let _ = writeln!(f, "{t} [{}] {m}", std::process::id());
    }
}

/// Where new tabs and windows start.
pub fn home() -> windows::core::Result<Pidl> {
    if crate::settings::is("browse.start", "thispc") {
        return Pidl::parse(THIS_PC).or_else(|_| Pidl::parse(HOME));
    }
    Pidl::parse(HOME).or_else(|_| Pidl::parse(THIS_PC))
}

/// Opens another window. Each window is its own process, so a misbehaving
/// shell extension can only take down the window that loaded it.
pub fn spawn(place: &str) {
    if let Ok(exe) = std::env::current_exe() {
        let _ = std::process::Command::new(exe).arg(place).spawn();
    }
}

/// A window with only this tab: it leaves unsaved work of earlier windows alone.
pub fn spawn_window(place: &str) {
    if let Ok(exe) = std::env::current_exe() {
        let _ = std::process::Command::new(exe).args(["--new-window", place]).spawn();
    }
}

/// A window of its own for an empty document.
pub fn spawn_editor() {
    if let Ok(exe) = std::env::current_exe() {
        let _ = std::process::Command::new(exe).args(["--new-window", "--new"]).spawn();
    }
}
/// A window of its own that takes over a document's unsaved work.
pub fn spawn_ghost(ghost: &str) {
    if let Ok(exe) = std::env::current_exe() {
        let _ = std::process::Command::new(exe).args(["--new-window", "--ghost", ghost]).spawn();
    }
}
pub fn clear_closed() {
    CLOSED.with(|c| c.borrow_mut().clear());
}

thread_local! {
    static CLOSED: RefCell<Vec<String>> = const { RefCell::new(vec![]) };
}
pub fn remember_closed(p: &str) {
    CLOSED.with(|c| c.borrow_mut().push(p.to_string()));
}
pub fn take_closed() -> Option<String> {
    CLOSED.with(|c| c.borrow_mut().pop())
}
pub fn has_closed() -> bool {
    CLOSED.with(|c| !c.borrow().is_empty())
}

static RECOVER: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(vec![]);
static CRASHED: AtomicBool = AtomicBool::new(false);
static START: std::sync::OnceLock<SystemTime> = std::sync::OnceLock::new();

/// Reopens the same tabs once if this process dies, and records why. A window
/// that dies within 10 seconds is not reopened, so it cannot loop.
pub fn guard() {
    let _ = START.set(SystemTime::now());
    std::panic::set_hook(Box::new(|i| {
        log(&format!("panic: {i}"));
        recover();
    }));
    unsafe {
        SetUnhandledExceptionFilter(Some(on_crash));
    }
}
unsafe extern "system" fn on_crash(p: *const EXCEPTION_POINTERS) -> i32 {
    unsafe {
        if let Some(r) = p.as_ref().and_then(|p| p.ExceptionRecord.as_ref()) {
            let at = r.ExceptionAddress as usize;
            let mut m = HMODULE::default();
            let mut name = [0u16; 260];
            let flags = GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT;
            let n = match GetModuleHandleExW(flags, PCWSTR(at as _), &mut m) {
                Ok(()) => GetModuleFileNameW(Some(m), &mut name) as usize,
                Err(_) => 0,
            };
            let name = if n > 0 { String::from_utf16_lossy(&name[..n]) } else { "no loaded module".into() };
            let thread = std::thread::current();
            let thread = thread.name().unwrap_or("not ours");
            let info = &r.ExceptionInformation[..2];
            log(&format!("crash: {:#x} at {at:#x} in {name}+{:#x} info {info:x?} thread: {thread}", r.ExceptionCode.0, at.wrapping_sub(m.0 as usize)));
        }
    }
    recover();
    // Last, because walking a damaged stack may itself fail.
    log(&format!("stack:\n{}", std::backtrace::Backtrace::force_capture()));
    0 // EXCEPTION_CONTINUE_SEARCH: Windows still gets its error report.
}
fn recover() {
    if CRASHED.swap(true, Ordering::SeqCst) {
        return;
    }
    let up = START.get().and_then(|s| s.elapsed().ok()).unwrap_or_default();
    if up < Duration::from_secs(10) {
        return;
    }
    let tabs = RECOVER.try_lock().map(|t| t.clone()).unwrap_or_default();
    if let Ok(exe) = std::env::current_exe() {
        let _ = std::process::Command::new(exe).args(tabs).spawn();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn state_round_trips() {
        let s = State {
            rect: Some(RECT { left: -5, top: 1, right: 900, bottom: 700 }),
            maximized: true,
            panes: Panes { nav: false, details: true, preview: false },
            active: 1,
            tabs: vec![r"C:\a=b".into(), "::{20D04FE0-3AEA-1069-A2D8-08002B30309D}".into()],
        };
        assert_eq!(State::read(&s.write()), s);
    }
    #[test]
    fn damaged_state_is_survivable() {
        assert_eq!(State::read("rect=1,2\n\0\u{fffd}=\nactive=x\nrect=9,9,1,1\nnonsense"), State::default());
    }
}
