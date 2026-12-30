//! Tests Oxide as the default terminal without making it that: this program
//! stands in for the part of Windows that hands a console over
//! (OpenConsole.exe). It starts its own Oxide, with a scratch data folder and
//! a class of its own, and changes no settings.
//!
//!   cargo build; cargo run --example handoff_client              cmd.exe in a tab
//!   cargo build; cargo run --example handoff_client -- pwsh      another program
//!   cargo build; cargo run --example handoff_client -- --check   the checks
#[path = "../src/term/handoff/com.rs"]
#[allow(non_snake_case, dead_code)]
mod com;

use com::*;
use std::ffi::c_void;
use std::io::{BufRead, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::*;
use windows::Win32::Storage::Packaging::Appx::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Console::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

type Any<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn main() -> Any<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let [a, log] = args.as_slice()
        && a == "--probe"
    {
        return probe(log);
    }
    unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok()? };
    if args.first().is_some_and(|a| a == "--check") {
        return check();
    }
    let mut oxide = Oxide::start(false)?;
    let what = if args.is_empty() { "cmd.exe".to_string() } else { args.join(" ") };
    let s = Handed::over(&what)?;
    println!("client: {what} is in an Oxide tab. Close Oxide to end.");
    s.host_ended(INFINITE);
    println!("client: session ended with {:?}", s.code());
    oxide.child.wait()?;
    Ok(())
}

// ----- the console session -----

#[repr(C)]
struct UnicodeString(u16, u16, *const u16);
#[repr(C)]
struct Attributes(u32, HANDLE, *const UnicodeString, u32, *const c_void, *const c_void);
#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtOpenFile(h: *mut HANDLE, access: u32, a: *const Attributes, io: *mut [usize; 2], share: u32, options: u32) -> NTSTATUS;
}
/// src/server/DeviceHandle.cpp.
fn condrv(name: &str, parent: HANDLE, access: u32, options: u32) -> Result<HANDLE> {
    let w: Vec<u16> = name.encode_utf16().collect();
    let n = UnicodeString(w.len() as u16 * 2, w.len() as u16 * 2, w.as_ptr());
    let a = Attributes(size_of::<Attributes>() as u32, parent, &n, 0x40, std::ptr::null(), std::ptr::null());
    let mut h = HANDLE::default();
    unsafe { NtOpenFile(&mut h, access, &a, &mut [0; 2], 7, options).ok()? };
    Ok(h)
}
fn inherit(h: HANDLE) -> Result<()> {
    unsafe { SetHandleInformation(h, HANDLE_FLAG_INHERIT.0, HANDLE_FLAG_INHERIT) }
}
/// The folder of the installed Windows Terminal.
fn windows_terminal() -> Result<String> {
    unsafe {
        let family = w!("Microsoft.WindowsTerminal_8wekyb3d8bbwe");
        let (mut n, mut len) = (0, 0);
        let _ = GetPackagesByPackageFamily(family, &mut n, None, &mut len, None);
        let mut names = vec![PWSTR::null(); n as usize];
        let mut text = vec![0u16; len as usize];
        GetPackagesByPackageFamily(family, &mut n, Some(names.as_mut_ptr()), &mut len, Some(PWSTR(text.as_mut_ptr()))).ok()?;
        let name = names.first().ok_or_else(|| Error::from(ERROR_NOT_FOUND))?;
        let mut len = 0;
        let _ = GetPackagePathByFullName(PCWSTR(name.0), &mut len, None);
        let mut path = vec![0u16; len as usize];
        GetPackagePathByFullName(PCWSTR(name.0), &mut len, Some(PWSTR(path.as_mut_ptr()))).ok()?;
        Ok(String::from_utf16_lossy(&path[..len.saturating_sub(1) as usize]))
    }
}

/// Starts a program with one process attribute.
fn start(cmd: &str, attribute: usize, value: *const c_void, size: usize, std: [HANDLE; 2], flags: PROCESS_CREATION_FLAGS) -> Result<PROCESS_INFORMATION> {
    unsafe {
        let mut n = 0;
        let _ = InitializeProcThreadAttributeList(None, 1, None, &mut n);
        let mut mem = vec![0usize; n / 8 + 1];
        let list = LPPROC_THREAD_ATTRIBUTE_LIST(mem.as_mut_ptr() as _);
        InitializeProcThreadAttributeList(Some(list), 1, None, &mut n)?;
        UpdateProcThreadAttribute(list, 0, attribute, Some(value), size, None, None)?;
        let mut si = STARTUPINFOEXW { lpAttributeList: list, ..Default::default() };
        si.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
        si.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        (si.StartupInfo.hStdInput, si.StartupInfo.hStdOutput, si.StartupInfo.hStdError) = (std[0], std[1], std[1]);
        let mut c: Vec<u16> = cmd.encode_utf16().chain([0]).collect();
        let mut pi = PROCESS_INFORMATION::default();
        let r = CreateProcessW(None, Some(PWSTR(c.as_mut_ptr())), None, None, std[0] != HANDLE::default(), flags | EXTENDED_STARTUPINFO_PRESENT, None, None, &si.StartupInfo, &mut pi);
        DeleteProcThreadAttributeList(list);
        r.map(|_| pi)
    }
}

/// A session Oxide has accepted.
struct Handed {
    client: PROCESS_INFORMATION,
    host: PROCESS_INFORMATION,
}
impl Handed {
    /// The order is OpenConsole's: the program exists and waits for its
    /// console, the terminal is called, and only then is the console served.
    fn over(cmd: &str) -> Any<Handed> {
        unsafe {
            let server = condrv(r"\Device\ConDrv\Server", HANDLE::default(), GENERIC_ALL.0, 0)?;
            let reference = condrv(r"\Reference", server, GENERIC_READ.0 | GENERIC_WRITE.0 | 0x10_0000, 0x20)?;
            let (mut signal, mut signal_far) = Default::default();
            windows::Win32::System::Pipes::CreatePipe(&mut signal, &mut signal_far, None, 0)?;
            // The PseudoConsole of src/winconpty/winconpty.h, which is what a
            // HPCON points to.
            let pty = [signal_far, reference, GetCurrentProcess()];
            let client = start(cmd, PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE as usize, pty.as_ptr() as _, 8, [HANDLE::default(); 2], CREATE_SUSPENDED)?;

            let r = (|| -> Any<PROCESS_INFORMATION> {
                let t = Instant::now();
                let terminal: ITerminalHandoff3 = CoCreateInstance(&TEST_CLSID, None, CLSCTX_LOCAL_SERVER)?;
                let title = BSTR::from(cmd);
                let info = StartupInfo { title: title.as_ptr(), icon: std::ptr::null(), icon_index: 0, numbers: [0; 8], show: SW_SHOWNORMAL.0 as u16 };
                let (mut input, mut output) = Default::default();
                terminal.EstablishPtyHandoff(&mut input, &mut output, signal_far, reference, GetCurrentProcess(), client.hProcess, &info).ok()?;
                println!("client: accepted after {:?}", t.elapsed());
                let handles = [server, input, output, signal];
                for h in handles {
                    inherit(h)?;
                }
                // Not Oxide's size, to see that Oxide sets it.
                let args = format!("--headless --width 100 --height 20 --signal {:#x} --server {:#x}", signal.0 as usize, server.0 as usize);
                let go = |exe: String| start(&format!("\"{exe}\" {args}"), PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize, handles.as_ptr() as _, size_of_val(&handles), [input, output], CREATE_NO_WINDOW);
                // Windows may refuse to run a packaged OpenConsole directly;
                // the built-in console host speaks the same protocol.
                let host = go(windows_terminal()? + r"\OpenConsole.exe").inspect(|_| println!("client: console host is OpenConsole")).or_else(|e| {
                    println!("client: console host is conhost, as OpenConsole gave: {}", e.message());
                    go(r"C:\Windows\System32\conhost.exe".into())
                })?;
                for h in [input, output] {
                    CloseHandle(h)?;
                }
                Ok(host)
            })();
            if r.is_ok() {
                ResumeThread(client.hThread);
            } else {
                // Windows would open its own console window here.
                let _ = TerminateProcess(client.hProcess, 1);
            }
            for h in [signal, signal_far, reference, server] {
                CloseHandle(h)?;
            }
            Ok(Handed { client, host: r? })
        }
    }
    fn host_ended(&self, ms: u32) -> bool {
        unsafe { WaitForSingleObject(self.host.hProcess, ms) == WAIT_OBJECT_0 }
    }
    fn code(&self) -> Option<u32> {
        let mut c = 0;
        unsafe { (WaitForSingleObject(self.client.hProcess, 0) == WAIT_OBJECT_0 && GetExitCodeProcess(self.client.hProcess, &mut c).is_ok()).then_some(c) }
    }
}

// ----- Oxide -----

struct Oxide {
    child: Child,
    data: PathBuf,
}
impl Oxide {
    /// A new data folder, with the setting on.
    fn folder() -> Any<PathBuf> {
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let data = std::env::temp_dir().join(format!("oxide-handoff-test-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&data)?;
        std::fs::write(data.join("settings.txt"), "terminal.default=1\n")?;
        println!("client: Oxide's data folder is {}", data.display());
        Ok(data)
    }
    fn start(check: bool) -> Any<Oxide> {
        Oxide::start_in(Oxide::folder()?, check, "--new-window")
    }
    fn start_in(data: PathBuf, check: bool, arg: &str) -> Any<Oxide> {
        let exe = std::env::current_exe()?.parent().and_then(Path::parent).ok_or("no target folder")?.join("oxide.exe");
        let child = Command::new(&exe)
            .arg(arg)
            .env(TEST_VAR, if check { "check" } else { "1" })
            .env("OXIDE_DATA_DIR", &data)
            .creation_flags(CREATE_NO_WINDOW.0)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("{}: {e}. Run cargo build first.", exe.display()))?;
        let o = Oxide { child, data };
        let ready = format!("[{}] handoff: ready", o.child.id());
        wait("Oxide is ready", 20, || o.log().contains(&ready).then_some(()))?;
        Ok(o)
    }
    /// The process's main window.
    fn window(&self) -> Any<HWND> {
        wait("Oxide's window", 10, || unsafe {
            let mut after = None;
            while let Ok(h) = FindWindowExW(None, after, w!("OxideWindow"), None) {
                let mut pid = 0;
                GetWindowThreadProcessId(h, Some(&mut pid));
                if pid == self.child.id() && IsWindowVisible(h).as_bool() {
                    return Some(h);
                }
                after = Some(h);
            }
            None
        })
    }
    fn tabs(&self) -> usize {
        self.log().matches(&format!("[{}] handoff: session", self.child.id())).count()
    }
    fn log(&self) -> String {
        std::fs::read_to_string(self.data.join("oxide.log")).unwrap_or_default()
    }
    /// Tab number, window and size of a session's tab.
    fn tab(&self, session: u32) -> Any<(u32, HWND, String)> {
        let start = format!("[{}] handoff: session {session} in tab ", self.child.id());
        let l = wait("the tab opens", 10, || self.log().lines().find_map(|l| l.split_once(&start).map(|x| x.1.to_string())))?;
        let w: Vec<&str> = l.split(' ').collect();
        Ok((w[0].parse()?, HWND(w[2].parse::<usize>()? as _), w[4].to_string()))
    }
}
impl Drop for Oxide {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn wait<T>(what: &str, seconds: u64, mut f: impl FnMut() -> Option<T>) -> Any<T> {
    let t = Instant::now();
    loop {
        if let Some(x) = f() {
            return Ok(x);
        }
        if t.elapsed() > Duration::from_secs(seconds) {
            return Err(format!("FAILED: {what}: nothing after {seconds} s").into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

// ----- the program in the console -----

/// Reports what it sees of its console to a file.
fn probe(log: &str) -> Any<()> {
    static LOG: std::sync::Mutex<Option<std::fs::File>> = std::sync::Mutex::new(None);
    fn note(s: String) {
        if let Some(f) = &mut *LOG.lock().unwrap() {
            let _ = writeln!(f, "{s}");
        }
    }
    fn size() -> String {
        unsafe {
            let mut i = CONSOLE_SCREEN_BUFFER_INFO::default();
            let _ = GetConsoleScreenBufferInfo(GetStdHandle(STD_OUTPUT_HANDLE).unwrap_or_default(), &mut i);
            format!("{}x{}", i.srWindow.Right - i.srWindow.Left + 1, i.srWindow.Bottom - i.srWindow.Top + 1)
        }
    }
    unsafe extern "system" fn control(kind: u32) -> BOOL {
        note(format!("control {kind}"));
        false.into()
    }
    *LOG.lock().unwrap() = Some(std::fs::File::create(log)?);
    unsafe { SetConsoleCtrlHandler(Some(control), true)? };
    std::thread::spawn(|| {
        let mut last = String::new();
        loop {
            let s = size();
            if s != last {
                note(format!("size {s}"));
                last = s;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    });
    println!("\x1b[1;32mProbe\x1b[0m {} in a console of {}. Grüße, 世界", std::process::id(), size());
    note("ready".into());
    for l in std::io::stdin().lock().lines() {
        let l = l?;
        note(format!("line {l}"));
        if let Some(c) = l.strip_prefix("exit ") {
            std::process::exit(c.parse()?);
        }
        if l == "flood" {
            let mut o = std::io::stdout().lock();
            for i in 0..FLOOD {
                writeln!(o, "row {i:05} {}", "abcdefghij".repeat(6))?;
            }
        } else {
            println!("echo: {l}");
        }
        note("done".into());
    }
    Ok(())
}
const FLOOD: usize = 5000;

// ----- checks -----

fn type_text(h: HWND, s: &str) {
    for u in s.encode_utf16() {
        unsafe {
            let _ = PostMessageW(Some(h), WM_CHAR, WPARAM(u as usize), LPARAM(1));
        }
    }
}
struct Probe(PathBuf);
impl Probe {
    fn sees(&self, line: &str) -> Any<()> {
        let r = wait(&format!("probe sees \"{line}\""), 10, || std::fs::read_to_string(&self.0).unwrap_or_default().lines().any(|l| l == line).then_some(()));
        match &r {
            Ok(_) => println!("ok      probe: {line}"),
            Err(_) => println!("probe log:\n{}", std::fs::read_to_string(&self.0).unwrap_or_default()),
        }
        r
    }
}
fn expect(what: &str, ok: bool) -> Any<()> {
    println!("{}  {what}", if ok { "ok    " } else { "FAILED" });
    if ok { Ok(()) } else { Err(format!("FAILED: {what}").into()) }
}

fn check() -> Any<()> {
    let mut oxide = Oxide::start(true)?;
    let me = std::env::current_exe()?;
    let run = |n: u32| -> Any<(Handed, Probe)> {
        let p = Probe(oxide.data.join(format!("probe-{n}.txt")));
        Ok((Handed::over(&format!("\"{}\" --probe \"{}\"", me.display(), p.0.display()))?, p))
    };
    let (one, p1) = run(1)?;
    let (_, h1, grid) = oxide.tab(1)?;
    p1.sees("ready")?;
    p1.sees(&format!("size {grid}"))?;
    type_text(h1, "héllo 世界\r");
    p1.sees("line héllo 世界")?;

    let top = unsafe { GetAncestor(h1, GA_ROOT) };
    unsafe { SetWindowPos(top, None, 0, 0, 900, 600, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE)? };
    // The probe must see a size it has not seen, and it must fill the tab.
    let new = wait("a new size", 10, || std::fs::read_to_string(&p1.0).ok()?.lines().filter_map(|l| l.strip_prefix("size ")).last().filter(|s| *s != grid && *s != "100x20").map(str::to_string))?;
    println!("ok      resized {grid} -> {new}");

    // A second session beside the first; each gets its own input.
    let (two, p2) = run(2)?;
    let (tab2, h2, _) = oxide.tab(2)?;
    p2.sees("ready")?;
    type_text(h2, "second\r");
    p2.sees("line second")?;
    type_text(h1, "first\r");
    p1.sees("line first")?;
    expect("the sessions do not mix", !std::fs::read_to_string(&p1.0)?.contains("second"))?;

    let t = Instant::now();
    type_text(h1, "flood\r");
    // Exits right behind the output, which must all arrive first.
    type_text(h1, "exit 7\r");
    p1.sees("line exit 7")?;
    expect("the console host ends with its program", one.host_ended(10_000))?;
    expect("exit code reaches the client", one.code() == Some(7))?;
    wait("exit code reaches the tab", 10, || oxide.log().contains("session 1 ended with Some(7)").then_some(()))?;
    println!("ok      the tab has exit code 7, {FLOOD} rows in {:?}", t.elapsed());
    let screen = std::fs::read_to_string(oxide.data.join("handoff-1.txt"))?;
    let rows: Vec<usize> = screen.lines().filter_map(|l| l.strip_prefix("row ")?.get(..5)?.parse().ok()).collect();
    expect(&format!("every row arrived once and in order ({})", rows.len()), rows.iter().copied().eq(0..FLOOD))?;
    expect("text arrived intact", screen.contains("Grüße, 世界") && screen.contains("echo: héllo 世界"))?;

    // WM_CLOSE_TAB, as the tab's close button posts it. The program still
    // runs, so Oxide asks; Enter is "Close anyway".
    unsafe { PostMessageW(Some(top), WM_APP + 8, WPARAM(tab2 as usize), LPARAM(0))? };
    let ask = wait("Oxide asks before it ends the program", 10, || unsafe {
        let mut after = None;
        while let Ok(h) = FindWindowExW(None, after, w!("OxideTaskDialog"), None) {
            let mut pid = 0;
            GetWindowThreadProcessId(h, Some(&mut pid));
            if pid == oxide.child.id() && IsWindowVisible(h).as_bool() {
                return Some(h);
            }
            after = Some(h);
        }
        None
    })?;
    expect("the program runs on until the answer", two.code().is_none())?;
    unsafe { PostMessageW(Some(ask), WM_KEYDOWN, WPARAM(0x0D), LPARAM(1))? };
    expect("closing the tab ends the console host", two.host_ended(10_000))?;
    expect("and the program", unsafe { WaitForSingleObject(two.client.hProcess, 10_000) } == WAIT_OBJECT_0)?;
    p2.sees("control 2")?;
    expect("Oxide is still running", oxide.child.try_wait()?.is_none())?;

    // Oxide dies with a session open.
    let (three, p3) = run(3)?;
    p3.sees("ready")?;
    oxide.child.kill()?;
    oxide.child.wait()?;
    expect("a session ends when Oxide dies", three.host_ended(10_000))?;
    let t = Instant::now();
    let e = run(4).err();
    expect(&format!("without Oxide the handoff fails in {:?}: {}", t.elapsed(), e.as_ref().map_or(String::new(), |e| e.to_string())), e.is_some())?;
    println!("Real keys left out: {}", oxide.log().matches("a real key").count());
    drop(oxide);
    check_cold()?;
    check_two_windows()?;
    println!("All checks passed.");
    Ok(())
}

/// No window is open, so COM starts one for the session.
fn check_cold() -> Any<()> {
    let data = Oxide::folder()?;
    // A window of the last session, waiting for the next start by the user.
    let saved = "owner=\nactive=0\ntab=C:\\Windows\n";
    std::fs::create_dir_all(data.join("open"))?;
    std::fs::write(data.join(r"open\1-1.txt"), saved)?;
    let mut o = Oxide::start_in(data, true, "-Embedding")?;
    let t = Instant::now();
    let p = Probe(o.data.join("probe.txt"));
    let s = Handed::over(&format!("\"{}\" --probe \"{}\"", std::env::current_exe()?.display(), p.0.display()))?;
    let (_, h, _) = o.tab(1)?;
    p.sees("ready")?;
    println!("ok      a window opened for it, {:?} after the call", t.elapsed());
    type_text(h, "exit 0\r");
    expect("the program ends", s.host_ended(10_000))?;
    wait("the window closes with its only tab", 10, || o.child.try_wait().ok().flatten())?;
    println!("ok      the window closed with its only tab");
    expect("the saved session is untouched", std::fs::read_to_string(o.data.join(r"open\1-1.txt"))? == saved)?;
    expect("and the console's window won't come back", std::fs::read_dir(o.data.join("open"))?.count() == 1)
}

/// COM calls either process; the session belongs in the window used last.
fn check_two_windows() -> Any<()> {
    let one = Oxide::start(true)?;
    let two = Oxide::start_in(one.data.clone(), true, "--new-window")?;
    let me = std::env::current_exe()?;
    let mut n = 0;
    let mut sessions = vec![];
    for (name, to, other) in [("first", &one, &two), ("second", &two, &one), ("first", &one, &two)] {
        // What Oxide notes on its window each time it is activated.
        let latest = windows::Win32::Foundation::HANDLE((unsafe { windows::Win32::System::SystemInformation::GetTickCount64() } + 1000 * (n + 1)) as _);
        unsafe { SetPropW(to.window()?, w!("Oxide.LastActive"), Some(latest))? };
        let before = (to.tabs(), other.tabs());
        n += 1;
        let p = Probe(one.data.join(format!("two-{n}.txt")));
        sessions.push(Handed::over(&format!("\"{}\" --probe \"{}\"", me.display(), p.0.display()))?);
        wait("the tab opens", 10, || (to.tabs() + other.tabs() > before.0 + before.1).then_some(()))?;
        p.sees("ready")?;
        expect(&format!("session {n} is in the {name} window, used last"), (to.tabs(), other.tabs()) == (before.0 + 1, before.1))?;
        let (_, h, _) = to.tab(to.tabs() as u32)?;
        type_text(h, &format!("to {n}\r"));
        p.sees(&format!("line to {n}"))?;
    }
    Ok(())
}
