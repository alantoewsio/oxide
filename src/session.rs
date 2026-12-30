//! Saved windows, crash recovery and the log file.
//!
//! Every window keeps a file of its own in `open\` in the data folder:
//! where it is, its tabs and the process it belongs to. A window that is
//! closed for good deletes its file. Files whose process is gone are what was
//! open when Oxide was last closed; the first process to start takes them all
//! (`claim`) and brings the windows back.
use crate::shell::*;
use crate::window::Panes;
use std::cell::RefCell;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime};
use windows::Win32::Foundation::*;
use windows::Win32::System::Diagnostics::Debug::*;
use windows::Win32::System::LibraryLoader::*;
use windows::Win32::System::Threading::*;
use windows::core::{HSTRING, PCWSTR};

#[derive(Clone, Debug, PartialEq)]
pub struct State {
    pub rect: Option<RECT>,
    pub maximized: bool,
    pub panes: Panes,
    pub active: usize,
    pub tabs: Vec<String>,
    /// How often this window was brought back without lasting 10 seconds.
    pub tries: u32,
}
impl Default for State {
    fn default() -> State {
        State { rect: None, maximized: false, panes: Panes { nav: true, details: false, preview: false }, active: 0, tabs: vec![], tries: 0 }
    }
}

impl State {
    fn write(&self) -> String {
        let b = |b: bool| b as u8;
        let r = self.rect.unwrap_or_default();
        let mut s = format!("rect={},{},{},{}\nmax={}\n", r.left, r.top, r.right, r.bottom, b(self.maximized));
        s += &format!("nav={}\ndetails={}\npreview={}\nactive={}\n", b(self.panes.nav), b(self.panes.details), b(self.panes.preview), self.active);
        if self.tries > 0 {
            s += &format!("tries={}\n", self.tries);
        }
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
                "tries" => o.tries = v.parse().unwrap_or(0),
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
/// Saves this window, and its place and panes for the next new one.
pub fn save(s: &State) {
    write_aside(&data_dir().join("session.txt"), s.write());
    if let Some(id) = ID.get() {
        write_aside(&file(id), format!("owner={}\n{}", owner(), s.write()));
    }
}
/// Written aside and renamed, so a crash cannot leave half a file.
pub fn write_aside(to: &Path, text: impl AsRef<[u8]>) -> bool {
    let tmp = to.with_extension(format!("{}.tmp", std::process::id()));
    let r = std::fs::write(&tmp, text).and_then(|_| std::fs::rename(&tmp, to));
    if let Err(e) = &r {
        let _ = std::fs::remove_file(&tmp);
        log(&format!("could not write {}: {e}", to.display()));
    }
    r.is_ok()
}

// ----- the windows that were open -----

static ID: OnceLock<String> = OnceLock::new();

pub fn windows_dir() -> PathBuf {
    let d = data_dir().join("open");
    let _ = std::fs::create_dir_all(&d);
    d
}
fn file(id: &str) -> PathBuf {
    windows_dir().join(format!("{id}.txt"))
}
/// A process as `pid:start time`, so that a number used again is not mistaken
/// for the process that had it before.
pub fn owner() -> String {
    if RELEASED.load(Ordering::SeqCst) {
        return String::new();
    }
    static ME: OnceLock<String> = OnceLock::new();
    ME.get_or_init(|| {
        let pid = std::process::id();
        format!("{pid}:{}", born(pid).unwrap_or(0))
    })
    .clone()
}
static RELEASED: AtomicBool = AtomicBool::new(false);
/// The window closes: what is written from now on belongs to nobody. The
/// process may live on for a while, and a new start must not wait for that.
pub fn release() {
    RELEASED.store(true, Ordering::SeqCst);
}
fn born(pid: u32) -> std::result::Result<u64, windows::core::Error> {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid)?;
        let (mut c, mut e, mut k, mut u) = Default::default();
        let mut code = 0;
        let r = GetProcessTimes(h, &mut c, &mut e, &mut k, &mut u);
        let _ = GetExitCodeProcess(h, &mut code);
        let _ = CloseHandle(h);
        r?;
        if code != 259 {
            return Err(ERROR_NOT_FOUND.into());
        }
        Ok((c.dwHighDateTime as u64) << 32 | c.dwLowDateTime as u64)
    }
}
/// Whether the process that wrote `owner` still runs.
pub fn alive(owner: &str) -> bool {
    let (pid, start) = owner.split_once(':').unwrap_or((owner, ""));
    let Some(pid) = pid.parse().ok().filter(|p| *p != 0) else { return false };
    match born(pid) {
        Ok(t) => start.parse().map_or(true, |s: u64| s == 0 || s == t),
        // One that runs as administrator may not let itself be looked at.
        Err(e) => e.code() == ERROR_ACCESS_DENIED.to_hresult(),
    }
}

/// This process is window `id`, or a new one.
pub fn become_window(id: Option<String>) {
    let _ = ID.set(id.unwrap_or_else(new_id));
}
pub fn new_id() -> String {
    let t = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    format!("{t:x}-{:x}", std::process::id())
}
/// The window won't come back: it was closed for good.
pub fn forget() {
    if let Some(id) = ID.get() {
        let _ = std::fs::remove_file(file(id));
    }
}
/// A window's saved state. Its file is ours from now on.
pub fn take(id: &str) -> Option<State> {
    // The name comes from the command line.
    if !id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-') {
        return None;
    }
    let s = State::read(&std::fs::read_to_string(file(id)).ok()?);
    own(id, &s);
    Some(s)
}
fn own(id: &str, s: &State) {
    write_aside(&file(id), format!("owner={}\n{}", owner(), s.write()));
}

/// Every saved window: its id, whether its process is alive, and its state,
/// the one saved last first.
fn saved() -> Vec<(String, bool, State)> {
    let mut v: Vec<_> = std::fs::read_dir(windows_dir())
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "txt"))
        .filter_map(|e| {
            let id = e.path().file_stem()?.to_string_lossy().into_owned();
            let s = std::fs::read_to_string(e.path()).ok()?;
            let who = s.lines().find_map(|l| l.strip_prefix("owner=")).unwrap_or("").to_string();
            let at = e.metadata().and_then(|m| m.modified()).ok()?;
            Some((at, (id, alive(&who), State::read(&s))))
        })
        .collect();
    v.sort_by_key(|x| std::cmp::Reverse(x.0));
    v.into_iter().map(|x| x.1).collect()
}

/// What the last session left.
#[derive(Default)]
pub struct Last {
    /// No other Oxide window is open: this start brings the session back.
    pub first: bool,
    /// Windows to open again, by id; their files belong to this process now.
    pub windows: Vec<(String, State)>,
}
/// Makes this process a window and, if it is the only one, takes over the
/// windows of the last session. One process at a time does this, so two that
/// start together don't both bring them back.
///
/// With `separate` this process is a new window all the same, and every
/// window of the last session gets a process of its own.
pub fn claim(separate: bool) -> Last {
    unsafe {
        let lock = CreateMutexW(None, false, &HSTRING::from(format!("Local\\Oxide.Claim.{:x}", crate::settings::home_mark()))).ok();
        if let Some(l) = lock {
            WaitForSingleObject(l, 10_000);
        }
        let all = saved();
        let first = !all.iter().any(|w| w.1) && crate::settings::windows().is_empty();
        let mut windows = vec![];
        if first {
            for (id, _, mut s) in all {
                if s.tabs.is_empty() {
                    let _ = std::fs::remove_file(file(&id));
                    continue;
                }
                s.tries += 1;
                if s.tries > 2 {
                    // It keeps dying: only documents, which hold unsaved work.
                    log(&format!("window {id} did not last, so only its documents come back"));
                    s.tabs.retain(|t| t.starts_with(DOC));
                    s.active = 0;
                }
                own(&id, &s);
                windows.push((id, s));
            }
        }
        // Seen by the next process before this one has a window.
        let id = windows.first().filter(|_| !separate).map(|w| w.0.clone());
        let new = id.is_none();
        become_window(id);
        if new && let Some(id) = ID.get() {
            own(id, &State::default());
        }
        if let Some(l) = lock {
            let _ = ReleaseMutex(l);
            let _ = CloseHandle(l);
        }
        Last { first, windows }
    }
}
/// Deletes a claimed window that is not to be opened.
pub fn drop_window(id: &str) {
    if ID.get().is_none_or(|me| me != id) {
        let _ = std::fs::remove_file(file(id));
    }
}
/// Opens a saved window in a process of its own.
pub fn spawn_saved(id: &str) {
    if let Ok(exe) = std::env::current_exe() {
        let _ = std::process::Command::new(exe).args(["--window", id]).spawn();
    }
}
/// A saved tab that is a document: `doc:` and the name of its files.
pub const DOC: &str = "doc:";
/// How long this process has run.
pub fn uptime() -> Duration {
    START.get().and_then(|s| s.elapsed().ok()).unwrap_or_default()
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

static CRASHED: AtomicBool = AtomicBool::new(false);
static START: OnceLock<SystemTime> = OnceLock::new();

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
    if uptime() < Duration::from_secs(10) {
        return;
    }
    if let Some(id) = ID.get().filter(|id| file(id).exists()) {
        spawn_saved(id);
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
            tries: 1,
            tabs: vec![r"C:\a=b".into(), "::{20D04FE0-3AEA-1069-A2D8-08002B30309D}".into()],
        };
        assert_eq!(State::read(&s.write()), s);
    }
    #[test]
    fn a_process_knows_its_owner() {
        assert!(alive(&owner()));
        assert!(alive(&std::process::id().to_string()));
        assert!(!alive(&format!("{}:1", std::process::id())), "same number, another start");
        assert!(!alive("") && !alive("0:0") && !alive("x"));
    }
    #[test]
    fn damaged_state_is_survivable() {
        assert_eq!(State::read("rect=1,2\n\0\u{fffd}=\nactive=x\nrect=9,9,1,1\nnonsense"), State::default());
    }
}
