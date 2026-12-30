//! What the menus do to processes, services, users and the system.
use super::nt;
use std::ffi::c_void;
use windows::Win32::Foundation::*;
use windows::Win32::Security::*;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::Diagnostics::Debug::*;
use windows::Win32::System::Registry::*;
use windows::Win32::System::RemoteDesktop::*;
use windows::Win32::System::Services::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

pub const PRIORITIES: [(&str, PROCESS_CREATION_FLAGS); 6] = [
    ("&Realtime", REALTIME_PRIORITY_CLASS),
    ("&High", HIGH_PRIORITY_CLASS),
    ("&Above normal", ABOVE_NORMAL_PRIORITY_CLASS),
    ("&Normal", NORMAL_PRIORITY_CLASS),
    ("&Below normal", BELOW_NORMAL_PRIORITY_CLASS),
    ("&Low", IDLE_PRIORITY_CLASS),
];

/// Opens a process, but only if it is still the one that was listed: Windows
/// gives the numbers of ended processes to new ones.
fn same(pid: u32, start: i64, access: PROCESS_ACCESS_RIGHTS) -> Result<nt::Proc> {
    let h = nt::open(pid, access | PROCESS_QUERY_LIMITED_INFORMATION)?;
    let (mut c, mut e, mut k, mut u) = Default::default();
    unsafe { GetProcessTimes(h.0, &mut c, &mut e, &mut k, &mut u)? };
    let t = (c.dwHighDateTime as i64) << 32 | c.dwLowDateTime as i64;
    if start != 0 && t != start {
        return Err(ERROR_INVALID_PARAMETER.into());
    }
    Ok(h)
}
pub fn end(pid: u32, start: i64) -> Result<()> {
    let h = same(pid, start, PROCESS_TERMINATE)?;
    unsafe { TerminateProcess(h.0, 1) }
}
/// Everything `root` started, itself first. A parent's number may have been
/// reused, so only processes younger than their parent count.
pub fn tree(root: u32, all: &[(u32, u32, i64)]) -> Vec<(u32, i64)> {
    let mut v: Vec<(u32, i64)> = all.iter().filter(|p| p.0 == root).map(|p| (p.0, p.2)).collect();
    let mut i = 0;
    while i < v.len() {
        let (pid, start) = v[i];
        for c in all {
            if c.1 == pid && c.0 != pid && c.2 >= start && !v.iter().any(|x| x.0 == c.0) {
                v.push((c.0, c.2));
            }
        }
        i += 1;
    }
    v
}
pub fn priority(pid: u32) -> Option<u32> {
    let h = nt::open(pid, PROCESS_QUERY_LIMITED_INFORMATION).ok()?;
    Some(unsafe { GetPriorityClass(h.0) }).filter(|p| *p != 0)
}
/// Returns whether Windows gave the priority asked for: Realtime becomes High
/// without administrator rights.
pub fn set_priority(pid: u32, start: i64, p: PROCESS_CREATION_FLAGS) -> Result<bool> {
    let h = same(pid, start, PROCESS_SET_INFORMATION)?;
    unsafe {
        SetPriorityClass(h.0, p)?;
        Ok(GetPriorityClass(h.0) == p.0)
    }
}
pub fn set_efficiency(pid: u32, start: i64, on: bool) -> Result<()> {
    let h = same(pid, start, PROCESS_SET_INFORMATION)?;
    let bit = PROCESS_POWER_THROTTLING_EXECUTION_SPEED;
    let s = PROCESS_POWER_THROTTLING_STATE { Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION, ControlMask: if on { bit } else { 0 }, StateMask: if on { bit } else { 0 } };
    unsafe {
        SetProcessInformation(h.0, ProcessPowerThrottling, &s as *const _ as _, size_of_val(&s) as u32)?;
        SetPriorityClass(h.0, if on { IDLE_PRIORITY_CLASS } else { NORMAL_PRIORITY_CLASS })
    }
}
/// The processors a process may use, and those it could.
pub fn affinity(pid: u32) -> Result<(usize, usize)> {
    let h = nt::open(pid, PROCESS_QUERY_LIMITED_INFORMATION)?;
    let (mut p, mut s) = (0, 0);
    unsafe { GetProcessAffinityMask(h.0, &mut p, &mut s)? };
    Ok((p, s))
}
pub fn set_affinity(pid: u32, start: i64, mask: usize) -> Result<()> {
    let h = same(pid, start, PROCESS_SET_INFORMATION)?;
    unsafe { SetProcessAffinityMask(h.0, mask) }
}
pub fn toggle_virtualization(pid: u32, start: i64, on: bool) -> Result<()> {
    let h = same(pid, start, PROCESS_QUERY_LIMITED_INFORMATION)?;
    unsafe {
        let mut t = HANDLE::default();
        OpenProcessToken(h.0, TOKEN_ADJUST_DEFAULT | TOKEN_QUERY, &mut t)?;
        let t = nt::Proc(t);
        let v = on as u32;
        SetTokenInformation(t.0, TokenVirtualizationEnabled, &v as *const u32 as _, 4)
    }
}
/// Writes the process's memory to a file in the user's temporary folder.
pub fn dump(pid: u32, start: i64, name: &str) -> Result<String> {
    let h = same(pid, start, PROCESS_QUERY_INFORMATION | PROCESS_VM_READ | PROCESS_DUP_HANDLE)?;
    let stem = name.rsplit_once('.').map_or(name, |n| n.0);
    let dir = std::env::temp_dir();
    let path = (0..).map(|i| dir.join(if i == 0 { format!("{stem}.DMP") } else { format!("{stem} ({}).DMP", i + 1) })).find(|p| !p.exists()).unwrap_or_default();
    unsafe {
        let f = CreateFileW(&HSTRING::from(path.as_os_str()), GENERIC_WRITE.0, FILE_SHARE_READ, None, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, None)?;
        let kind = MiniDumpWithFullMemory | MiniDumpWithHandleData | MiniDumpWithUnloadedModules | MiniDumpWithFullMemoryInfo | MiniDumpWithThreadInfo;
        let r = MiniDumpWriteDump(h.0, pid, f, kind, None, None, None);
        let _ = CloseHandle(f);
        if r.is_err() {
            // Nothing useful is in it.
            let _ = std::fs::remove_file(&path);
        }
        r?;
    }
    Ok(path.to_string_lossy().into_owned())
}
/// The just-in-time debugger Windows is set up to use.
pub fn debugger() -> Option<String> {
    nt::Key::open(HKEY_LOCAL_MACHINE, r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\AeDebug")?.text("Debugger").filter(|d| !d.trim().is_empty())
}
pub fn debug(pid: u32) -> Result<()> {
    let cmd = debugger().ok_or(Error::from(ERROR_FILE_NOT_FOUND))?;
    // "vsjitdebugger.exe" -p %ld -e %ld -j 0x%p: attach without an event.
    let cmd = cmd.replacen("%ld", &pid.to_string(), 1).replacen("%ld", "0", 1).replace("0x%p", "0").replace("%p", "0");
    launch(&cmd, None)
}
pub fn launch(cmd: &str, dir: Option<&str>) -> Result<()> {
    let mut c: Vec<u16> = cmd.encode_utf16().chain([0]).collect();
    let d = dir.map(HSTRING::from);
    let si = STARTUPINFOW { cb: size_of::<STARTUPINFOW>() as u32, ..Default::default() };
    let mut pi = PROCESS_INFORMATION::default();
    unsafe {
        CreateProcessW(None, Some(PWSTR(c.as_mut_ptr())), None, None, false, PROCESS_CREATION_FLAGS(0), None, d.as_ref().map_or(PCWSTR::null(), |d| PCWSTR(d.as_ptr())), &si, &mut pi)?;
        let _ = CloseHandle(pi.hThread);
        let _ = CloseHandle(pi.hProcess);
    }
    Ok(())
}

fn privilege(name: PCWSTR) -> Result<()> {
    unsafe {
        let mut t = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY, &mut t)?;
        let t = nt::Proc(t);
        let mut p = TOKEN_PRIVILEGES { PrivilegeCount: 1, Privileges: [LUID_AND_ATTRIBUTES { Luid: LUID::default(), Attributes: SE_PRIVILEGE_ENABLED }] };
        LookupPrivilegeValueW(None, name, &mut p.Privileges[0].Luid)?;
        AdjustTokenPrivileges(t.0, false, Some(&p), 0, None, None)?;
        // It succeeds even when the account does not hold the privilege.
        match GetLastError() {
            ERROR_SUCCESS => Ok(()),
            e => Err(e.into()),
        }
    }
}
#[derive(Clone, Copy, Default)]
pub struct LiveDump {
    pub stacks_only: bool,
    pub abort_low_memory: bool,
    pub hypervisor: bool,
    pub nonessential: bool,
    pub user: bool,
}
impl LiveDump {
    /// The kernel's flags and added pages, set the way Task Manager sets them.
    fn bits(self) -> (u32, u32) {
        let f = (self.user as u32) << 2 | (self.abort_low_memory as u32) << 3 | (self.stacks_only as u32) << 4;
        let p = match (self.stacks_only, self.hypervisor, self.nonessential) {
            (true, ..) | (_, false, false) => 0,
            (_, _, true) => 3,
            _ => 1,
        };
        (f, p)
    }
}
/// A dump of the running kernel, which only administrators may take.
pub fn kernel_dump(o: LiveDump) -> Result<String> {
    #[link(name = "ntdll", kind = "raw-dylib")]
    unsafe extern "system" {
        fn NtSystemDebugControl(cmd: u32, i: *const c_void, il: u32, o: *mut c_void, ol: u32, r: *mut u32) -> i32;
    }
    #[repr(C)]
    struct Control {
        version: u32,
        code: u32,
        params: [usize; 4],
        file: HANDLE,
        cancel: HANDLE,
        flags: u32,
        pages: u32,
        selective: *const Selective,
    }
    #[repr(C)]
    struct Selective {
        version: u32,
        size: u32,
        flags: u64,
        reserved: [u64; 4],
    }
    privilege(SE_DEBUG_NAME)?;
    let dir = std::path::PathBuf::from(std::env::var("LOCALAPPDATA").unwrap_or_default()).join(r"Microsoft\Windows\TaskManager\LiveKernelDumps");
    std::fs::create_dir_all(&dir).map_err(|e| Error::from(WIN32_ERROR(e.raw_os_error().unwrap_or(0) as u32)))?;
    let path = dir.join(format!("livedump-{}.dmp", super::lists::now() / 10_000_000));
    let (flags, pages) = o.bits();
    let r = unsafe {
        let f = CreateFileW(&HSTRING::from(path.as_os_str()), GENERIC_WRITE.0 | GENERIC_READ.0, FILE_SHARE_NONE, None, CREATE_NEW, FILE_FLAG_NO_BUFFERING | FILE_FLAG_WRITE_THROUGH, None)?;
        // Only the kernel's thread stacks.
        let sel = Selective { version: 1, size: 0x30, flags: 1, reserved: [0; 4] };
        let selective = if o.stacks_only { &raw const sel } else { std::ptr::null() };
        // 0x161 is LIVE_SYSTEM_DUMP; the first parameter names who asked.
        let c = Control { version: 2, code: 0x161, params: [usize::from_le_bytes(*b"Oxide\0\0\0"), 0, 0, 0], file: f, cancel: HANDLE::default(), flags, pages, selective };
        let mut n = 0;
        let r = NtSystemDebugControl(37, &c as *const _ as _, size_of::<Control>() as u32, std::ptr::null_mut(), 0, &mut n);
        let _ = CloseHandle(f);
        r
    };
    if r < 0 {
        let _ = std::fs::remove_file(&path);
        return Err(NTSTATUS(r).into());
    }
    Ok(path.to_string_lossy().into_owned())
}

// ----- wait chains -----

pub struct Chain {
    /// Depth and text of each line; the process behind it, if it isn't the first.
    pub lines: Vec<(usize, String, Option<u32>)>,
    pub text: String,
}
pub fn wait_chain(pid: u32, name: &str, hung: bool, suspended: bool, name_of: impl Fn(u32) -> String) -> Chain {
    let mut lines = vec![];
    let (mut others, mut dead, mut waiting, mut network) = (vec![], false, false, false);
    unsafe {
        let h = OpenThreadWaitChainSession(OPEN_THREAD_WAIT_CHAIN_SESSION_FLAGS(0), None);
        for tid in if h.is_null() { vec![] } else { threads(pid) } {
            let mut nodes = [WAITCHAIN_NODE_INFO::default(); WCT_MAX_NODE_COUNT as usize];
            let (mut n, mut cycle) = (WCT_MAX_NODE_COUNT, BOOL::default());
            if GetThreadWaitChain(h, None, WAIT_CHAIN_THREAD_OPTIONS(WCT_OUT_OF_PROC_FLAG.0 | WCT_NETWORK_IO_FLAG), tid, &mut n, nodes.as_mut_ptr(), &mut cycle).is_err() {
                continue;
            }
            let list = &nodes[..(n as usize).min(nodes.len())];
            let people: Vec<(u32, u32)> = list.iter().filter(|x| x.ObjectType == WctThreadType).map(|x| (x.Anonymous.ThreadObject.ProcessId, x.Anonymous.ThreadObject.ThreadId)).collect();
            network |= list.iter().any(|x| x.ObjectType == WctSocketIoType || x.ObjectType == WctSmbIoType);
            dead |= cycle.as_bool();
            if people.len() < 2 && !cycle.as_bool() {
                continue;
            }
            waiting = true;
            for (d, (p, t)) in people.iter().enumerate() {
                let other = (*p != pid && *p != 0).then_some(*p);
                others.extend(other);
                lines.push((d, format!("{} (PID: {p}) Thread: {t}", if *p == pid { name.to_string() } else { name_of(*p) }), other));
            }
        }
        if !h.is_null() {
            CloseThreadWaitChainSession(h);
        }
    }
    others.sort();
    others.dedup();
    let who = others.first().map(|p| name_of(*p)).unwrap_or_default();
    let text = match () {
        _ if dead && others.is_empty() => format!("{name} is in deadlock. You can end the process to resolve the deadlock immediately, or you can wait to see if the issue resolves itself."),
        _ if dead => format!("{name} is in deadlock with one or more processes. You can end the processes to resolve the deadlock immediately, or you can wait to see if the issue resolves itself."),
        _ if network && !others.is_empty() => format!("{name} is waiting for another process ({who}) to finish network I/O."),
        _ if network => format!("One or more threads of {name} are waiting to finish network I/O."),
        _ if !others.is_empty() => format!("{name} is waiting for another process ({who})."),
        _ if waiting => format!("One or more threads of {name} are in waiting status."),
        _ if suspended => format!("{name} is suspended."),
        _ if hung => format!("{name} is not responding."),
        _ => format!("{name} is running normally."),
    };
    Chain { lines, text }
}
fn threads(pid: u32) -> Vec<u32> {
    let mut buf = vec![];
    let Some(len) = nt::system(5, &mut buf) else { return vec![] };
    let raw = nt::Raw(nt::bytes(&buf, len));
    let mut at = 0;
    loop {
        let p = raw.from(at);
        if p.u64(80) as u32 == pid {
            return (0..p.u32(4) as usize).map(|t| p.u64(256 + t * 80 + 48) as u32).collect();
        }
        match p.u32(0) {
            0 => return vec![],
            n => at += n as usize,
        }
    }
}

// ----- windows -----

pub fn switch_to(h: isize) {
    let h = HWND(h as _);
    unsafe {
        if IsIconic(h).as_bool() {
            let _ = ShowWindowAsync(h, SW_RESTORE);
        }
        let _ = SetForegroundWindow(h);
    }
}
pub fn show_window(h: isize, how: SHOW_WINDOW_CMD) {
    unsafe {
        let _ = ShowWindowAsync(HWND(h as _), how);
    }
}
/// Asks a window to close, as its own Close button would.
pub fn close_window(h: isize) {
    unsafe {
        let _ = PostMessageW(Some(HWND(h as _)), WM_CLOSE, WPARAM(0), LPARAM(0));
    }
}

// ----- services -----

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Svc {
    Start,
    Stop,
    Restart,
}
/// Waits for the service, so it runs on a worker.
pub fn service(name: &str, what: Svc) -> Result<()> {
    struct H(SC_HANDLE);
    impl Drop for H {
        fn drop(&mut self) {
            unsafe {
                let _ = CloseServiceHandle(self.0);
            }
        }
    }
    unsafe {
        let m = H(OpenSCManagerW(None, None, SC_MANAGER_CONNECT)?);
        let want = SERVICE_QUERY_STATUS | if what != Svc::Stop { SERVICE_START } else { 0 } | if what != Svc::Start { SERVICE_STOP } else { 0 };
        let s = H(OpenServiceW(m.0, &HSTRING::from(name), want)?);
        if what != Svc::Start {
            let mut st = SERVICE_STATUS::default();
            ControlService(s.0, SERVICE_CONTROL_STOP, &mut st)?;
            let end = std::time::Instant::now() + std::time::Duration::from_secs(30);
            while QueryServiceStatus(s.0, &mut st).is_ok() && st.dwCurrentState != SERVICE_STOPPED {
                if std::time::Instant::now() > end {
                    return Err(ERROR_SERVICE_REQUEST_TIMEOUT.into());
                }
                std::thread::sleep(std::time::Duration::from_millis(150));
            }
        }
        if what != Svc::Stop {
            StartServiceW(s.0, None)?;
        }
    }
    Ok(())
}

// ----- users -----

pub fn disconnect(id: u32) -> Result<()> {
    unsafe { WTSDisconnectSession(None, id, false) }
}
pub fn sign_off(id: u32) -> Result<()> {
    unsafe { WTSLogoffSession(None, id, false) }
}
pub fn connect(id: u32, password: &str) -> Result<()> {
    unsafe { WTSConnectSessionW(id, WTS_CURRENT_SESSION, &HSTRING::from(password), true) }
}
pub fn message(id: u32, title: &str, text: &str) -> Result<()> {
    let (t, m) = (HSTRING::from(title), HSTRING::from(text));
    let mut r = MESSAGEBOX_RESULT::default();
    unsafe { WTSSendMessageW(None, id, &t, t.len() as u32 * 2, &m, m.len() as u32 * 2, MB_OK | MB_ICONINFORMATION, 0, &mut r, false) }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn trees_skip_reused_numbers() {
        // pid, parent, start
        let all = [(1, 0, 10), (2, 1, 20), (3, 2, 30), (4, 1, 5), (5, 9, 50)];
        assert_eq!(tree(1, &all), vec![(1, 10), (2, 20), (3, 30)]);
        assert!(tree(77, &all).is_empty());
    }
    #[test]
    fn live_dump_flags() {
        assert_eq!(LiveDump::default().bits(), (0, 0));
        let all = LiveDump { stacks_only: false, abort_low_memory: true, hypervisor: true, nonessential: true, user: true };
        assert_eq!(all.bits(), (4 | 8, 3));
        assert_eq!(LiveDump { nonessential: false, ..all }.bits().1, 1);
        assert_eq!(LiveDump { stacks_only: true, ..all }.bits(), (4 | 8 | 16, 0));
    }
    /// Works on a process of its own, which it ends.
    #[test]
    fn controls_a_process() {
        use std::os::windows::process::CommandExt;
        let mut c = std::process::Command::new("ping").args(["-n", "60", "127.0.0.1"]).stdout(std::process::Stdio::null()).creation_flags(0x08000000).spawn().unwrap();
        let pid = c.id();
        assert_eq!(priority(pid), Some(NORMAL_PRIORITY_CLASS.0));
        assert!(set_priority(pid, 0, BELOW_NORMAL_PRIORITY_CLASS).unwrap());
        assert_eq!(priority(pid), Some(BELOW_NORMAL_PRIORITY_CLASS.0));
        let (own, all) = affinity(pid).unwrap();
        assert_eq!(own, all);
        set_affinity(pid, 0, 1).unwrap();
        assert_eq!(affinity(pid).unwrap().0, 1);
        set_efficiency(pid, 0, true).unwrap();
        assert_eq!(priority(pid), Some(IDLE_PRIORITY_CLASS.0));
        set_efficiency(pid, 0, false).unwrap();
        assert_eq!(priority(pid), Some(NORMAL_PRIORITY_CLASS.0));
        let w = wait_chain(pid, "ping", false, false, |p| p.to_string());
        assert!(w.text.contains("ping"));
        let f = dump(pid, 0, "oxide-test-ping.exe").unwrap();
        assert!(std::fs::metadata(&f).unwrap().len() > 100_000);
        std::fs::remove_file(f).unwrap();
        assert!(end(pid, 12345).is_err(), "another start time is another process");
        end(pid, 0).unwrap();
        assert_eq!(c.wait().unwrap().code(), Some(1));
    }
}
