//! Oxide as the default terminal (experimental, off unless switched on under
//! Settings, Terminal, Startup). A console program that starts without a
//! console gets one from Windows, which hands it to OpenConsole.exe, which
//! calls `ITerminalHandoff3` on the registered terminal. Oxide answers with
//! two pipes and shows the session in a tab of the newest window.
//!
//! Every window is its own process, so whichever one COM calls passes the
//! session on. With no window open, COM starts `oxide.exe -Embedding`.
//! See docs/research/default-terminal.md; examples/handoff_client.rs tests it.
#[allow(non_snake_case)]
mod com;
pub mod reg;

use crate::session::log;
use crate::settings as cfg;
use alacritty_terminal::event::{OnResize, WindowSize};
use alacritty_terminal::tty::{ChildEvent, EventedPty, EventedReadWrite, PTY_CHILD_EVENT_TOKEN, PTY_READ_WRITE_TOKEN};
use super::Spec;
use com::*;
use polling::os::iocp::{CompletionPacket, PollerIocpExt};
use polling::{Event, PollMode, Poller};
use std::collections::VecDeque;
use std::fs::File;
use std::io::{self, ErrorKind, Read, Write};
use std::os::windows::io::{AsRawHandle, FromRawHandle, IntoRawHandle, OwnedHandle};
use std::os::windows::process::ExitStatusExt;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Condvar, LazyLock, Mutex, MutexGuard};
use std::time::Duration;
use windows::Win32::Foundation::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::Pipes::CreatePipe;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

/// Posted to the window when a session waits to be shown. WPARAM is its number.
pub const WM_ADOPT: u32 = WM_APP + 60;

/// WM_COPYDATA from the Oxide window COM called: handles, already ours.
const COPY_SESSION: usize = 0x4F58_4457;

static NEXT: AtomicU32 = AtomicU32::new(1);
static DESK: Mutex<Desk> = Mutex::new(Desk { window: 0, waiting: vec![], passed_on: false });
static ARRIVED: Condvar = Condvar::new();

/// Sessions between their arrival and their tab.
struct Desk {
    /// This process's window, once it takes sessions.
    window: isize,
    waiting: Vec<(u32, Session)>,
    /// Another window took one (`first` waits for either).
    passed_on: bool,
}

/// Started by a test (README, "Stability"): its own class and registry key,
/// and nothing of this PC's settings is touched.
pub fn test() -> bool {
    static T: LazyLock<bool> = LazyLock::new(|| std::env::var_os(TEST_VAR).is_some());
    *T
}
fn class() -> GUID {
    if test() { TEST_CLSID } else { CLSID }
}
/// Marks windows that take sessions, for the other processes.
fn mark() -> PCWSTR {
    if test() { w!("Oxide.HandoffTest") } else { w!("Oxide.Handoff") }
}

/// During the checks, a key somebody really typed because the new window took
/// the focus. It is noted and left out, so it cannot spoil the result.
pub fn real_key(l: LPARAM) -> bool {
    let real = test() && l.0 >> 16 & 0xff != 0 && std::env::var(TEST_VAR).is_ok_and(|v| v == "check");
    if real {
        log("handoff: a real key was typed");
    }
    real
}

// ----- receiving -----

/// A session handed over, before a tab has it.
pub struct Session {
    input: File,
    output: File,
    signal: File,
    /// Keeps the console alive until the tab is attached.
    reference: OwnedHandle,
    client: OwnedHandle,
}
impl Session {
    /// The program the console was made for.
    pub fn pid(&self) -> u32 {
        unsafe { GetProcessId(HANDLE(self.client.as_raw_handle())) }
    }
    fn handles(self) -> [OwnedHandle; 5] {
        [self.input.into(), self.output.into(), self.signal.into(), self.reference, self.client]
    }
    fn from_handles([input, output, signal, reference, client]: [OwnedHandle; 5]) -> Session {
        Session { input: input.into(), output: output.into(), signal: signal.into(), reference, client }
    }
}

/// `[in]` handles are closed when the call returns, so keep copies.
fn keep(h: HANDLE) -> Result<OwnedHandle> {
    unsafe {
        let mut o = HANDLE::default();
        DuplicateHandle(GetCurrentProcess(), h, GetCurrentProcess(), &mut o, 0, false, DUPLICATE_SAME_ACCESS)?;
        Ok(OwnedHandle::from_raw_handle(o.0))
    }
}
fn pipe() -> Result<(OwnedHandle, OwnedHandle)> {
    let (mut r, mut w) = Default::default();
    unsafe {
        CreatePipe(&mut r, &mut w, None, 128 * 1024)?;
        Ok((OwnedHandle::from_raw_handle(r.0), OwnedHandle::from_raw_handle(w.0)))
    }
}

#[implement(ITerminalHandoff3)]
struct Receiver;
impl ITerminalHandoff3_Impl for Receiver_Impl {
    unsafe fn EstablishPtyHandoff(&self, input: *mut HANDLE, output: *mut HANDLE, signal: HANDLE, reference: HANDLE, _server: HANDLE, client: HANDLE, _info: *const StartupInfo) -> HRESULT {
        if input.is_null() || output.is_null() {
            return E_POINTER;
        }
        let r = (|| unsafe {
            let (their_in, our_in) = pipe()?;
            let (our_out, their_out) = pipe()?;
            let s = Session { input: our_in.into(), output: our_out.into(), signal: keep(signal)?.into(), reference: keep(reference)?, client: keep(client)? };
            place(s)?;
            // COM sends these to the caller and closes our copies.
            *input = HANDLE(their_in.into_raw_handle());
            *output = HANDLE(their_out.into_raw_handle());
            Ok(())
        })();
        if let Err(e) = &r {
            log(&format!("default terminal: refused a session: {e}"));
        }
        r.into()
    }
}

#[implement(IClassFactory)]
struct Factory;
impl IClassFactory_Impl for Factory_Impl {
    fn CreateInstance(&self, outer: Ref<IUnknown>, iid: *const GUID, object: *mut *mut std::ffi::c_void) -> Result<()> {
        if !outer.is_null() {
            return Err(CLASS_E_NOAGGREGATION.into());
        }
        let r: IUnknown = Receiver.into();
        unsafe { r.query(iid, object).ok() }
    }
    fn LockServer(&self, _: BOOL) -> Result<()> {
        Ok(())
    }
}

/// Gives a session to the newest window that takes them: this process's own
/// or another's. Without any, it waits here for the window being opened.
fn place(mut s: Session) -> Result<()> {
    let own = DESK.lock().unwrap().window;
    for h in cfg::windows() {
        if unsafe { GetPropW(h, mark()) }.is_invalid() {
            continue;
        }
        if h.0 as isize == own {
            break;
        }
        s = match pass_on(h, s) {
            Ok(()) => {
                DESK.lock().unwrap().passed_on = true;
                ARRIVED.notify_all();
                return Ok(());
            }
            Err(s) => s,
        };
    }
    keep_here(s)
}
fn keep_here(s: Session) -> Result<()> {
    let mut d = DESK.lock().unwrap();
    let id = NEXT.fetch_add(1, Ordering::SeqCst);
    d.waiting.push((id, s));
    if d.window != 0
        && let Err(e) = unsafe { PostMessageW(Some(HWND(d.window as _)), WM_ADOPT, WPARAM(id as usize), LPARAM(0)) }
    {
        // The window has just closed. Windows opens its own console instead.
        d.waiting.retain(|w| w.0 != id);
        return Err(e);
    }
    ARRIVED.notify_all();
    Ok(())
}
/// Moves a session to another window's process, or gives it back.
fn pass_on(h: HWND, s: Session) -> std::result::Result<(), Session> {
    unsafe {
        let mut pid = 0;
        GetWindowThreadProcessId(h, Some(&mut pid));
        let Ok(p) = OpenProcess(PROCESS_DUP_HANDLE, false, pid) else { return Err(s) };
        let p = OwnedHandle::from_raw_handle(p.0);
        let there = HANDLE(p.as_raw_handle());
        let ours = s.handles();
        let mut theirs = [0u64; 5];
        let mut ok = true;
        for (o, t) in ours.iter().zip(&mut theirs) {
            let mut n = HANDLE::default();
            ok = ok && DuplicateHandle(GetCurrentProcess(), HANDLE(o.as_raw_handle()), there, &mut n, 0, false, DUPLICATE_SAME_ACCESS).is_ok();
            *t = n.0 as u64;
        }
        if ok {
            let _ = AllowSetForegroundWindow(pid);
            let c = COPYDATASTRUCT { dwData: COPY_SESSION, cbData: size_of_val(&theirs) as u32, lpData: theirs.as_ptr() as _ };
            let mut r = 0usize;
            // Only a hung window times out.
            let sent = SendMessageTimeoutW(h, WM_COPYDATA, WPARAM(0), LPARAM(&c as *const _ as isize), SMTO_ABORTIFHUNG | SMTO_NOTIMEOUTIFNOTHUNG, 2000, Some(&mut r));
            if sent.0 != 0 && r == 1 {
                return Ok(());
            }
        }
        // Closed over there too: a window that wakes up later finds no handles
        // (`received` checks) and doesn't take the session a second time.
        for t in theirs.into_iter().filter(|t| *t != 0) {
            let _ = DuplicateHandle(there, HANDLE(t as _), HANDLE::default(), std::ptr::null_mut(), 0, false, DUPLICATE_CLOSE_SOURCE);
        }
        Err(Session::from_handles(ours))
    }
}
/// The other end of `pass_on`. True if the message was one and was taken.
pub fn received(l: LPARAM) -> bool {
    let h = unsafe {
        let c = &*(l.0 as *const COPYDATASTRUCT);
        if c.dwData != COPY_SESSION || c.cbData as usize != size_of::<[u64; 5]>() || DESK.lock().unwrap().window == 0 {
            return false;
        }
        std::ptr::read_unaligned(c.lpData as *const [u64; 5])
    };
    if h.iter().any(|h| unsafe { GetHandleInformation(HANDLE(*h as _), &mut 0).is_err() }) {
        return false;
    }
    // From here the handles are ours, whatever happens to the session.
    let s = Session::from_handles(h.map(|h| unsafe { OwnedHandle::from_raw_handle(h as _) }));
    if let Err(e) = keep_here(s) {
        log(&format!("default terminal: {e}"));
    }
    true
}

/// The thread that is registered with COM while sessions are wanted.
static COM: LazyLock<Sender<bool>> = LazyLock::new(|| {
    let (tx, rx) = channel::<bool>();
    let _ = std::thread::Builder::new().name("oxide-handoff".into()).spawn(move || unsafe {
        if let Err(e) = CoInitializeEx(None, COINIT_MULTITHREADED).ok() {
            return log(&format!("default terminal: {e}"));
        }
        let mut cookie = None;
        for on in rx {
            match (on, cookie.take()) {
                (true, None) => {
                    let f: IClassFactory = Factory.into();
                    match CoRegisterClassObject(&class(), &f, CLSCTX_LOCAL_SERVER, REGCLS_MULTIPLEUSE) {
                        Ok(c) => {
                            cookie = Some(c);
                            if test() {
                                log("handoff: ready");
                            }
                        }
                        Err(e) => log(&format!("default terminal: {e}")),
                    }
                }
                (true, c) => cookie = c,
                (false, Some(c)) => {
                    let _ = CoRevokeClassObject(c);
                }
                (false, None) => {}
            }
        }
    });
    tx
});
fn listen(on: bool) {
    let _ = COM.send(on);
}

/// Follows the setting: takes sessions for this window, or stops doing so.
/// Windows never hands consoles to an elevated process here, and an elevated
/// one can't be passed any, so those windows stay out of it.
pub fn sync(window: HWND) {
    let mut d = DESK.lock().unwrap();
    let was = d.window != 0;
    let on = cfg::on(cfg::DEFAULT_TERMINAL) && !crate::taskman::nt::elevated();
    unsafe {
        if !was {
            // Arrived while the window was being opened (`first`).
            for w in &d.waiting {
                let _ = PostMessageW(Some(window), WM_ADOPT, WPARAM(w.0 as usize), LPARAM(0));
            }
        }
        if on {
            d.window = window.0 as isize;
            let _ = SetPropW(window, mark(), Some(HANDLE(1 as _)));
        } else {
            d.window = 0;
            let _ = RemovePropW(window, mark());
        }
    }
    drop(d);
    listen(on);
}
/// The window is going away: later sessions go elsewhere.
pub fn stop(window: HWND) {
    unsafe {
        let _ = RemovePropW(window, mark());
    }
    listen(false);
}

/// COM started this process with `-Embedding`: the session it came with, or
/// none if another window took it or nothing came.
pub fn first() -> Option<Spec> {
    listen(true);
    let d = ARRIVED.wait_timeout_while(DESK.lock().unwrap(), Duration::from_secs(30), |d| d.waiting.is_empty() && !d.passed_on).unwrap().0;
    if let Some(w) = d.waiting.first() {
        let id = w.0;
        return Some(Spec { adopt: Some(id), ..Default::default() });
    }
    drop(d);
    // Let the call that passed it on return before the process ends.
    listen(false);
    std::thread::sleep(Duration::from_secs(1));
    None
}

pub fn take(id: u32) -> Option<Session> {
    let mut d = DESK.lock().unwrap();
    let i = d.waiting.iter().position(|x| x.0 == id)?;
    Some(d.waiting.remove(i).1)
}

// ----- the session as alacritty_terminal's event loop sees it -----

/// Output kept for the event loop before the console host has to wait.
const FULL: usize = 1 << 20;

#[derive(Default)]
struct Out {
    data: VecDeque<u8>,
    /// The last program has left the console.
    ended: bool,
    /// The tab is gone: read on, but keep nothing.
    dropped: bool,
    poller: Option<Arc<Poller>>,
}
impl Out {
    fn tell(&self, e: Event) {
        if let Some(p) = &self.poller {
            let _ = p.post(CompletionPacket::new(e));
        }
    }
    /// Output comes first; the end is only told once all of it was read.
    fn tell_state(&self) {
        if !self.data.is_empty() {
            self.tell(Event::readable(PTY_READ_WRITE_TOKEN));
        } else if self.ended {
            self.tell(Event::readable(PTY_CHILD_EVENT_TOKEN));
        }
    }
}
#[derive(Default)]
struct Shared {
    out: Mutex<Out>,
    room: Condvar,
}
impl Shared {
    fn lock(&self) -> MutexGuard<'_, Out> {
        self.out.lock().unwrap()
    }
}

pub struct Reader(Arc<Shared>);
impl Read for Reader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let mut o = self.0.lock();
        if o.data.is_empty() {
            return Err(ErrorKind::WouldBlock.into());
        }
        let n = o.data.read(buf)?;
        o.tell_state();
        self.0.room.notify_one();
        Ok(n)
    }
}
pub struct Writer(Sender<Vec<u8>>);
impl Write for Writer {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.send(buf.to_vec()).map_err(|_| ErrorKind::BrokenPipe)?;
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// A pseudoconsole this process did not create. Dropping it closes the signal
/// pipe, which ends the console host and the programs in it.
pub struct Adopted {
    reader: Reader,
    writer: Writer,
    signal: File,
    client: OwnedHandle,
}
impl Session {
    pub fn attach(self, size: WindowSize, window: HWND) -> io::Result<Adopted> {
        let Session { mut input, mut output, signal, reference, client, .. } = self;
        let shared = Arc::new(Shared::default());
        let s = shared.clone();
        std::thread::Builder::new().name("handoff output".into()).spawn(move || {
            let mut buf = vec![0u8; 64 * 1024];
            loop {
                let n = output.read(&mut buf).unwrap_or(0);
                let mut o = s.room.wait_while(s.lock(), |o| o.data.len() >= FULL && !o.dropped).unwrap();
                if n == 0 {
                    o.ended = true;
                    return o.tell_state();
                }
                if !o.dropped {
                    o.data.extend(&buf[..n]);
                    o.tell_state();
                }
            }
        })?;
        let (tx, rx) = channel::<Vec<u8>>();
        std::thread::Builder::new().name("handoff input".into()).spawn(move || {
            for b in rx {
                if input.write_all(&b).is_err() {
                    return;
                }
            }
        })?;
        let mut a = Adopted { reader: Reader(shared), writer: Writer(tx), signal, client };
        // As Windows Terminal does: size, owner window, visible.
        a.on_resize(size);
        let mut owner = 3u16.to_le_bytes().to_vec();
        owner.extend((window.0 as u64).to_le_bytes());
        a.signal.write_all(&owner)?;
        a.tell(&[1, 1])?;
        // From here the console ends with its last program.
        drop(reference);
        Ok(a)
    }
}
impl Adopted {
    /// The signals of microsoft/terminal's src/winconpty/winconpty.h.
    fn tell(&mut self, words: &[u16]) -> io::Result<()> {
        self.signal.write_all(&words.iter().flat_map(|w| w.to_le_bytes()).collect::<Vec<_>>())
    }
}
impl Drop for Adopted {
    fn drop(&mut self) {
        let mut o = self.reader.0.lock();
        o.dropped = true;
        o.data.clear();
        o.poller = None;
        self.reader.0.room.notify_one();
    }
}
impl EventedReadWrite for Adopted {
    type Reader = Reader;
    type Writer = Writer;
    unsafe fn register(&mut self, p: &Arc<Poller>, e: Event, m: PollMode) -> io::Result<()> {
        self.reader.0.lock().poller = Some(p.clone());
        self.reregister(p, e, m)
    }
    fn reregister(&mut self, _: &Arc<Poller>, e: Event, _: PollMode) -> io::Result<()> {
        let o = self.reader.0.lock();
        o.tell_state();
        // The writer always has room.
        if e.writable {
            o.tell(Event::writable(PTY_READ_WRITE_TOKEN));
        }
        Ok(())
    }
    fn deregister(&mut self, _: &Arc<Poller>) -> io::Result<()> {
        self.reader.0.lock().poller = None;
        Ok(())
    }
    fn reader(&mut self) -> &mut Reader {
        &mut self.reader
    }
    fn writer(&mut self) -> &mut Writer {
        &mut self.writer
    }
}
impl EventedPty for Adopted {
    fn next_child_event(&mut self) -> Option<ChildEvent> {
        let o = self.reader.0.lock();
        if !o.ended || !o.data.is_empty() {
            return None;
        }
        drop(o);
        // The console closed because its programs left, so this is brief.
        let h = HANDLE(self.client.as_raw_handle());
        let mut code = 0;
        let known = unsafe { WaitForSingleObject(h, 1000) == WAIT_OBJECT_0 && GetExitCodeProcess(h, &mut code).is_ok() };
        Some(ChildEvent::Exited(known.then(|| std::process::ExitStatus::from_raw(code))))
    }
}
impl OnResize for Adopted {
    fn on_resize(&mut self, s: WindowSize) {
        let _ = self.tell(&[8, s.num_cols, s.num_lines]);
    }
}
