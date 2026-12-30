//! Processes: one sample per tick for the numbers that move, and what stays
//! the same (names, publisher, icon, user) looked up once per process on a
//! thread of its own, so slow files never delay a sample.
use super::nt::{self, Raw};
use crate::gfx::Image;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, mpsc};
use windows::Win32::Foundation::*;
use windows::Win32::Security::*;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::Storage::Packaging::Appx::*;
use windows::Win32::System::SystemInformation::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::HiDpi::*;
use windows::core::*;

/// What does not change while a process lives. Empty text means Windows did
/// not allow Oxide to read it.
#[derive(Default)]
pub struct Info {
    pub path: String,
    pub cmdline: String,
    pub description: String,
    pub publisher: String,
    pub user: String,
    pub domain: String,
    pub package: String,
    pub aumid: String,
    pub arch: &'static str,
    pub platform: &'static str,
    pub elevated: &'static str,
    pub dep: &'static str,
    pub shadow: &'static str,
    pub xfg: &'static str,
    pub dpi: &'static str,
    pub os: &'static str,
    pub isolation: &'static str,
    pub icon: Option<Arc<Image>>,
    /// Windows shuts down when it ends.
    pub critical: bool,
}

#[derive(Clone)]
pub struct Proc {
    pub pid: u32,
    pub parent: u32,
    pub name: String,
    pub start: i64,
    pub session: u32,
    pub info: Arc<Info>,
    pub cpu: f64,
    pub cpu_time: u64,
    pub cycle: f64,
    pub ws: u64,
    pub ws_peak: u64,
    pub ws_delta: i64,
    pub private: u64,
    pub commit: u64,
    pub paged: u64,
    pub nonpaged: u64,
    pub faults: u32,
    pub faults_delta: i64,
    pub prio: i32,
    pub handles: u32,
    pub threads: u32,
    pub user_obj: u32,
    pub gdi_obj: u32,
    /// Reads, writes and other: operations, then bytes.
    pub io: [u64; 6],
    pub disk: f64,
    pub net: f64,
    pub gpu: f64,
    pub gpu_engine: String,
    pub gpu_dedicated: u64,
    pub gpu_shared: u64,
    pub npu: f64,
    pub npu_engine: String,
    pub npu_dedicated: u64,
    pub npu_shared: u64,
    pub power: f64,
    pub power_trend: f64,
    pub suspended: bool,
    pub eco: bool,
    pub hung: bool,
    pub virt: &'static str,
    pub job: Option<u32>,
}
impl Proc {
    /// Name shown on the Processes page: the file's description if it has one.
    pub fn title(&self) -> String {
        match self.pid {
            0 => "System Idle Process".into(),
            INTERRUPTS => "System interrupts".into(),
            _ if self.info.description.is_empty() => self.name.clone(),
            _ => self.info.description.clone(),
        }
    }
    pub fn status(&self) -> &'static str {
        match () {
            _ if self.hung => "Not responding",
            _ if self.suspended => "Suspended",
            _ if self.eco => "Efficiency mode",
            _ => "",
        }
    }
    pub fn active_private(&self) -> u64 {
        // A suspended packaged app counts as using none.
        if self.suspended && !self.info.package.is_empty() { 0 } else { self.private }
    }
}

/// Stand-in process number of the "System interrupts" row.
pub const INTERRUPTS: u32 = u32::MAX;

struct Old {
    start: i64,
    time: u64,
    cycles: u64,
    ws: u64,
    faults: u32,
    disk: u64,
    net: u64,
    trend: f64,
}

type Cache = Arc<Mutex<HashMap<(u32, i64), Arc<Info>>>>;

pub struct Procs {
    buf: Vec<u64>,
    old: HashMap<u32, Old>,
    cache: Cache,
    asked: HashSet<(u32, i64)>,
    ask: mpsc::Sender<(u32, i64, String)>,
    empty: Arc<Info>,
    cpus: f64,
    /// Whether the kernel gives the full records (administrators only).
    full: bool,
    interrupts: u64,
}

impl Procs {
    pub fn new(changed: impl Fn() + Send + 'static) -> Procs {
        let cache: Cache = Default::default();
        let (ask, rx) = mpsc::channel::<(u32, i64, String)>();
        let c = cache.clone();
        let _ = std::thread::Builder::new().name("oxide-procinfo".into()).spawn(move || {
            unsafe {
                let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_APARTMENTTHREADED);
            }
            let mut files = Files::default();
            while let Ok(first) = rx.recv() {
                let mut next = Some(first);
                while let Some((pid, start, name)) = next.take() {
                    let i = Arc::new(files.info(pid, &name));
                    if let Ok(mut c) = c.lock() {
                        c.insert((pid, start), i);
                    }
                    next = rx.try_recv().ok();
                }
                changed();
            }
        });
        let mut si = SYSTEM_INFO::default();
        unsafe { GetSystemInfo(&mut si) };
        let cpus = unsafe { GetActiveProcessorCount(ALL_PROCESSOR_GROUPS) }.max(1) as f64;
        Procs { buf: vec![], old: HashMap::new(), cache, asked: HashSet::new(), ask, empty: Default::default(), cpus, full: nt::elevated(), interrupts: 0 }
    }

    /// `secs` is the time since the last call; 0 on the first one.
    pub fn sample(&mut self, secs: f64, interrupt_time: u64) -> Vec<Proc> {
        let mut len = None;
        if self.full {
            len = nt::system(148, &mut self.buf);
            self.full = len.is_some();
        }
        let len = match len.or_else(|| nt::system(5, &mut self.buf)) {
            Some(l) => l,
            None => return vec![],
        };
        let raw = Raw(nt::bytes(&self.buf, len));
        let thread = if self.full { 136 } else { 80 };
        let mut out = vec![];
        let mut at = 0;
        let (mut seen, mut cycles_all) = (HashMap::new(), 0f64);
        let cache = self.cache.lock().map(|c| c.clone()).unwrap_or_default();
        loop {
            // Each record's strings point into the whole buffer.
            let p = raw.from(at);
            let next = p.u32(0) as usize;
            let threads = p.u32(4);
            let pid = p.u64(80) as u32;
            let start = p.u64(32) as i64;
            let name = {
                let n = p.u16(56) as usize;
                let off = (p.u64(64) as usize).wrapping_sub(raw.0.as_ptr() as usize);
                raw.0.get(off..off.saturating_add(n)).map(nt::wide).unwrap_or_default()
            };
            let name = match pid {
                0 => "System Idle Process".to_string(),
                _ if name.is_empty() => format!("Process {pid}"),
                _ => name,
            };
            let time = p.u64(40) + p.u64(48);
            let cycles = p.u64(24);
            let ws = p.u64(144);
            let faults = p.u32(128);
            let io = [p.u64(208), p.u64(216), p.u64(224), p.u64(232), p.u64(240), p.u64(248)];
            let mut waiting = threads > 0 && pid > 4;
            for t in 0..threads as usize {
                let o = 256 + t * thread;
                waiting &= p.u32(o + 68) == 5 && p.u32(o + 72) == 5;
            }
            let h = if pid > 4 { nt::open(pid, PROCESS_QUERY_LIMITED_INFORMATION).ok() } else { None };
            let ext = p.from(256 + threads as usize * thread);
            let (disk, net, job) = if self.full {
                (ext.u64(0) + ext.u64(8), ext.u64(64 + 88), Some(ext.u32(352)).filter(|j| *j != 0))
            } else {
                (io[3] + io[4], h.as_ref().map_or(0, |h| energy_net(h.0)), None)
            };
            let old = self.old.get(&pid).filter(|o| o.start == start);
            let rate = |now: u64, was: Option<u64>| match was {
                Some(w) if secs > 0.0 => now.saturating_sub(w) as f64 / secs,
                _ => 0.0,
            };
            let cpu = (rate(time, old.map(|o| o.time)) / 1e7 / self.cpus * 100.0).clamp(0.0, 100.0);
            let cycle = old.map_or(0.0, |o| cycles.saturating_sub(o.cycles) as f64);
            cycles_all += cycle;
            let info = cache.get(&(pid, start)).cloned().unwrap_or_else(|| {
                if self.asked.insert((pid, start)) {
                    let _ = self.ask.send((pid, start, name.clone()));
                }
                self.empty.clone()
            });
            let eco = h.as_ref().is_some_and(|h| throttled(h.0));
            let virt = h.as_ref().map_or("", |h| virtualization(h.0));
            let (user_obj, gdi_obj) = h.as_ref().map_or((0, 0), |h| unsafe { (GetGuiResources(h.0, GR_USEROBJECTS), GetGuiResources(h.0, GR_GDIOBJECTS)) });
            out.push(Proc {
                pid,
                parent: p.u64(88) as u32,
                name,
                start,
                session: p.u32(100),
                info,
                cpu,
                cpu_time: time,
                cycle,
                ws,
                ws_peak: p.u64(136),
                ws_delta: old.map_or(0, |o| ws as i64 - o.ws as i64),
                private: p.u64(8),
                commit: p.u64(184),
                paged: p.u64(160),
                nonpaged: p.u64(176),
                faults,
                faults_delta: old.map_or(0, |o| faults.wrapping_sub(o.faults) as i64),
                prio: p.u32(72) as i32,
                handles: p.u32(96),
                threads,
                user_obj,
                gdi_obj,
                io,
                disk: rate(disk, old.map(|o| o.disk)),
                net: rate(net, old.map(|o| o.net)),
                gpu: 0.0,
                gpu_engine: String::new(),
                gpu_dedicated: 0,
                gpu_shared: 0,
                npu: 0.0,
                npu_engine: String::new(),
                npu_dedicated: 0,
                npu_shared: 0,
                power: 0.0,
                power_trend: old.map_or(0.0, |o| o.trend),
                suspended: waiting,
                eco,
                hung: false,
                virt,
                job,
            });
            seen.insert(pid, Old { start, time, cycles, ws, faults, disk, net, trend: old.map_or(0.0, |o| o.trend) });
            if next == 0 {
                break;
            }
            at += next;
        }
        for p in &mut out {
            p.cycle = if cycles_all > 0.0 { p.cycle / cycles_all * 100.0 } else { 0.0 };
        }
        // Interrupts are not a process; Task Manager lists their time as one.
        let icpu = if secs > 0.0 && self.interrupts > 0 { interrupt_time.saturating_sub(self.interrupts) as f64 / secs / 1e7 / self.cpus * 100.0 } else { 0.0 };
        self.interrupts = interrupt_time;
        if let Some(idle) = out.first().cloned().filter(|p| p.pid == 0) {
            out.push(Proc { pid: INTERRUPTS, name: "System interrupts".into(), cpu: icpu.min(100.0), cpu_time: interrupt_time, private: 0, ws: 0, threads: 0, cycle: 0.0, commit: 0, faults: 0, handles: 0, ..idle });
        }
        self.old = seen;
        let live: HashSet<(u32, i64)> = out.iter().map(|p| (p.pid, p.start)).collect();
        if self.asked.len() > live.len() + 64 {
            self.asked.retain(|k| live.contains(k));
            if let Ok(mut c) = self.cache.lock() {
                c.retain(|k, _| live.contains(k));
            }
        }
        out
    }

    /// Oxide's estimate of power use from processor, disk and graphics load.
    pub fn power(&mut self, procs: &mut [Proc]) {
        for p in procs.iter_mut().filter(|p| p.pid != 0) {
            p.power = p.cpu * 2.0 + p.gpu + p.disk / 1e6 * 0.1;
            p.power_trend = p.power_trend * 0.97 + p.power * 0.03;
            if let Some(o) = self.old.get_mut(&p.pid) {
                o.trend = p.power_trend;
            }
        }
    }
}

/// Network bytes since the process started, from its energy record.
fn energy_net(h: HANDLE) -> u64 {
    let (mut b, mut n) = ([0u64; 34], 0);
    let r = unsafe { nt::NtQueryInformationProcess(h, 76, b.as_mut_ptr() as _, 272, &mut n) };
    if r >= 0 { b[11] } else { 0 }
}
/// Efficiency mode: slowed execution speed and low priority.
fn throttled(h: HANDLE) -> bool {
    unsafe {
        let mut s = PROCESS_POWER_THROTTLING_STATE { Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION, ..Default::default() };
        let ok = GetProcessInformation(h, ProcessPowerThrottling, &mut s as *mut _ as _, size_of_val(&s) as u32).is_ok();
        ok && s.StateMask & PROCESS_POWER_THROTTLING_EXECUTION_SPEED != 0 && GetPriorityClass(h) == IDLE_PRIORITY_CLASS.0
    }
}
fn token(h: HANDLE) -> Option<nt::Proc> {
    let mut t = HANDLE::default();
    unsafe { OpenProcessToken(h, TOKEN_QUERY, &mut t) }.ok().map(|_| nt::Proc(t))
}
fn token_u32(t: HANDLE, c: TOKEN_INFORMATION_CLASS) -> Option<u32> {
    let (mut v, mut n) = (0u32, 0);
    unsafe { GetTokenInformation(t, c, Some(&mut v as *mut _ as _), 4, &mut n) }.ok().map(|_| v)
}
fn virtualization(h: HANDLE) -> &'static str {
    let Some(t) = token(h) else { return "" };
    match (token_u32(t.0, TokenVirtualizationAllowed), token_u32(t.0, TokenVirtualizationEnabled)) {
        (Some(0), _) => "Not allowed",
        (Some(_), Some(0)) => "Disabled",
        (Some(_), Some(_)) => "Enabled",
        _ => "",
    }
}

/// "DOMAIN" and "name" of an account.
pub fn account(sid: PSID) -> Option<(String, String)> {
    let (mut n, mut d) = ([0u16; 256], [0u16; 256]);
    let (mut nl, mut dl, mut u) = (256, 256, SID_NAME_USE::default());
    unsafe { LookupAccountSidW(None, sid, Some(PWSTR(n.as_mut_ptr())), &mut nl, Some(PWSTR(d.as_mut_ptr())), &mut dl, &mut u) }.ok()?;
    Some((nt::from_wide(&d), nt::from_wide(&n)))
}

#[derive(Clone, Default)]
struct FileInfo {
    description: String,
    publisher: String,
    os: &'static str,
    icon: Option<Arc<Image>>,
}
#[derive(Default)]
struct Files {
    seen: HashMap<String, FileInfo>,
}

impl Files {
    fn info(&mut self, pid: u32, name: &str) -> Info {
        let mut i = Info::default();
        if pid <= 4 {
            i.user = "SYSTEM".into();
            i.critical = true;
            i.isolation = "";
            i.platform = "64 bit";
            i.arch = native().1;
            i.path = crate::shell::expand(r"%SystemRoot%\System32\ntoskrnl.exe");
            let f = self.file(&i.path.clone(), "");
            i.description = if pid == 4 { "System".into() } else { "System Idle Process".into() };
            i.publisher = f.publisher;
            i.icon = f.icon;
            return i;
        }
        i.path = image_path(pid);
        if let Ok(h) = nt::open(pid, PROCESS_QUERY_LIMITED_INFORMATION) {
            let h = h.0;
            i.cmdline = command_line(h);
            i.package = package(h, false);
            i.aumid = package(h, true);
            unsafe {
                let (mut m, mut nat) = (IMAGE_FILE_MACHINE::default(), IMAGE_FILE_MACHINE::default());
                if IsWow64Process2(h, &mut m, Some(&mut nat)).is_ok() {
                    i.platform = if m == IMAGE_FILE_MACHINE_UNKNOWN { "64 bit" } else { "32 bit" };
                    let mut mi = PROCESS_MACHINE_INFORMATION::default();
                    let own = GetProcessInformation(h, ProcessMachineTypeInfo, &mut mi as *mut _ as _, size_of_val(&mi) as u32).is_ok().then_some(mi.ProcessMachine);
                    i.arch = machine(own.unwrap_or(if m == IMAGE_FILE_MACHINE_UNKNOWN { nat } else { m }), nat);
                }
                let mut b = BOOL::default();
                i.critical = IsProcessCritical(h, &mut b).is_ok() && b.as_bool();
                let dep = policy(h, ProcessDEPPolicy);
                i.dep = match dep {
                    _ if i.platform == "64 bit" => "Enabled",
                    Some(d) => if d & 1 != 0 { "Enabled" } else { "Disabled" },
                    None => "",
                };
                i.shadow = match policy(h, ProcessUserShadowStackPolicy) {
                    Some(p) if p & 1 == 0 && p & 2 != 0 => "Compatible modules only (audit mode)",
                    Some(p) if p & 1 == 0 => "Disabled",
                    Some(p) if p & 16 != 0 => "All modules",
                    Some(_) => "Compatible modules only",
                    None => "",
                };
                i.xfg = match policy(h, ProcessControlFlowGuardPolicy) {
                    Some(p) if p & 8 != 0 => "Enabled",
                    Some(p) if p & 16 != 0 => "Enabled (audit mode)",
                    Some(_) => "Disabled",
                    None => "",
                };
                i.dpi = dpi(h);
            }
            if let Some(t) = token(h) {
                if let Some((d, n)) = token_user(t.0) {
                    i.domain = d;
                    i.user = n;
                }
                i.elevated = match token_u32(t.0, TokenElevation) {
                    Some(0) => "No",
                    Some(_) => "Yes",
                    None => "",
                };
                let container = token_u32(t.0, TokenIsAppContainer).is_some_and(|v| v != 0);
                i.isolation = match container {
                    true if !i.package.is_empty() => "UWP",
                    true => "AppContainer",
                    false => "",
                };
            }
        }
        let f = self.file(&i.path.clone(), &i.aumid.clone());
        i.description = f.description;
        i.publisher = f.publisher;
        i.icon = f.icon;
        i.os = f.os;
        if name.eq_ignore_ascii_case("svchost.exe") {
            i.description = host_title(&i.cmdline);
        }
        i
    }
    fn file(&mut self, path: &str, aumid: &str) -> FileInfo {
        let key = format!("{}|{aumid}", path.to_lowercase());
        if let Some(f) = self.seen.get(&key) {
            return f.clone();
        }
        let mut f = FileInfo::default();
        if !path.is_empty() {
            let v = Version::open(path);
            f.description = v.as_ref().map(|v| v.get("FileDescription")).unwrap_or_default();
            f.publisher = v.as_ref().map(|v| v.get("CompanyName")).unwrap_or_default();
            f.os = os_context(path);
        }
        if !aumid.is_empty()
            && let Ok(p) = crate::shell::Pidl::parse(&format!("shell:AppsFolder\\{aumid}"))
        {
            let t = p.title();
            if !t.is_empty() {
                f.description = t;
            }
            f.icon = p.small_icon().map(Arc::new);
        }
        if f.icon.is_none() && !path.is_empty() {
            f.icon = crate::shell::Pidl::parse(path).ok().and_then(|p| p.small_icon()).map(Arc::new);
        }
        self.seen.insert(key, f.clone());
        f
    }
}

/// The path of any process, even one Oxide may not open.
pub fn image_path(pid: u32) -> String {
    let mut b = [0u16; 1024];
    if let Ok(h) = nt::open(pid, PROCESS_QUERY_LIMITED_INFORMATION) {
        let mut n = b.len() as u32;
        if unsafe { QueryFullProcessImageNameW(h.0, PROCESS_NAME_WIN32, PWSTR(b.as_mut_ptr()), &mut n) }.is_ok() {
            return String::from_utf16_lossy(&b[..n as usize]);
        }
    }
    #[repr(C)]
    struct Id {
        pid: usize,
        len: u16,
        max: u16,
        buf: *mut u16,
    }
    let mut q = Id { pid: pid as usize, len: 0, max: 2046, buf: b.as_mut_ptr() };
    let mut n = 0;
    let r = unsafe { nt::NtQuerySystemInformation(88, &mut q as *mut _ as _, size_of::<Id>() as u32, &mut n) };
    if r < 0 {
        return String::new();
    }
    dos_path(&String::from_utf16_lossy(&b[..q.len as usize / 2]))
}
/// `\Device\HarddiskVolume4\x` as `C:\x`.
pub fn dos_path(p: &str) -> String {
    thread_local! {
        static DRIVES: std::cell::RefCell<Vec<(String, String)>> = const { std::cell::RefCell::new(vec![]) };
    }
    let find = |d: &[(String, String)]| d.iter().find_map(|(dev, letter)| p.get(..dev.len()).filter(|x| x.eq_ignore_ascii_case(dev) && p[dev.len()..].starts_with('\\')).map(|_| format!("{letter}{}", &p[dev.len()..])));
    if !p.starts_with(r"\Device\") && !p.starts_with(r"\device\") {
        let root = std::env::var("SystemRoot").unwrap_or_default();
        return p.strip_prefix(r"\SystemRoot").map_or(p.trim_start_matches(r"\??\").to_string(), |r| root + r);
    }
    DRIVES.with(|d| {
        if let Some(r) = find(&d.borrow()) {
            return r;
        }
        *d.borrow_mut() = (b'A'..=b'Z')
            .filter_map(|c| {
                let letter = format!("{}:", c as char);
                let mut b = [0u16; 512];
                let n = unsafe { QueryDosDeviceW(&HSTRING::from(&letter), Some(&mut b)) };
                (n > 0).then(|| (nt::from_wide(&b), letter))
            })
            .collect();
        find(&d.borrow()).unwrap_or(p.to_string())
    })
}
fn command_line(h: HANDLE) -> String {
    let mut n = 0;
    unsafe {
        nt::NtQueryInformationProcess(h, 60, std::ptr::null_mut(), 0, &mut n);
        if n == 0 || n > 1 << 17 {
            return String::new();
        }
        let mut b = vec![0u64; n as usize / 8 + 2];
        let len = (b.len() * 8) as u32;
        if nt::NtQueryInformationProcess(h, 60, b.as_mut_ptr() as _, len, &mut n) < 0 {
            return String::new();
        }
        Raw(nt::bytes(&b, len as usize)).ustr(0)
    }
}
fn package(h: HANDLE, app: bool) -> String {
    let (mut b, mut n) = ([0u16; 512], 512u32);
    let p = Some(PWSTR(b.as_mut_ptr()));
    let r = unsafe { if app { GetApplicationUserModelId(h, &mut n, p) } else { GetPackageFullName(h, &mut n, p) } };
    if r == ERROR_SUCCESS { nt::from_wide(&b) } else { String::new() }
}
fn token_user(t: HANDLE) -> Option<(String, String)> {
    let (mut b, mut n) = ([0u64; 32], 0);
    unsafe {
        GetTokenInformation(t, TokenUser, Some(b.as_mut_ptr() as _), 256, &mut n).ok()?;
        account((*(b.as_ptr() as *const TOKEN_USER)).User.Sid)
    }
}
fn policy(h: HANDLE, p: PROCESS_MITIGATION_POLICY) -> Option<u32> {
    // The DEP answer has a second member; the others are one set of flags.
    let mut v = [0u32; 2];
    let n = if p == ProcessDEPPolicy { 8 } else { 4 };
    unsafe { GetProcessMitigationPolicy(h, p, v.as_mut_ptr() as _, n) }.ok().map(|_| v[0])
}
fn dpi(h: HANDLE) -> &'static str {
    unsafe {
        let c = GetDpiAwarenessContextForProcess(h);
        let is = |x| AreDpiAwarenessContextsEqual(c, x).as_bool();
        match () {
            _ if c.0.is_null() => "Unavailable",
            _ if is(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) => "Per-Monitor (v2)",
            _ if is(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE) => "Per-Monitor",
            _ if is(DPI_AWARENESS_CONTEXT_UNAWARE_GDISCALED) => "Unaware (GDI Scaled)",
            _ if is(DPI_AWARENESS_CONTEXT_SYSTEM_AWARE) => "System",
            _ => "Unaware",
        }
    }
}
fn native() -> (IMAGE_FILE_MACHINE, &'static str) {
    let (mut m, mut n) = (IMAGE_FILE_MACHINE::default(), IMAGE_FILE_MACHINE::default());
    unsafe {
        let _ = IsWow64Process2(GetCurrentProcess(), &mut m, Some(&mut n));
    }
    (n, machine(n, n))
}
fn machine(m: IMAGE_FILE_MACHINE, native: IMAGE_FILE_MACHINE) -> &'static str {
    let arm = native == IMAGE_FILE_MACHINE_ARM64;
    match m {
        IMAGE_FILE_MACHINE_I386 if arm => "Arm64 (x86 compatible)",
        IMAGE_FILE_MACHINE_I386 => "x86",
        IMAGE_FILE_MACHINE_AMD64 if arm => "Arm64 (x64 compatible)",
        IMAGE_FILE_MACHINE_AMD64 => "x64",
        IMAGE_FILE_MACHINE_ARM64 => "Arm64",
        IMAGE_FILE_MACHINE_ARMNT => "Arm",
        _ => "",
    }
}

/// Version strings of a program file.
pub struct Version {
    data: Vec<u8>,
    lang: String,
}
impl Version {
    pub fn open(path: &str) -> Option<Version> {
        let p = HSTRING::from(path);
        unsafe {
            let n = GetFileVersionInfoSizeW(&p, None);
            if n == 0 {
                return None;
            }
            let mut data = vec![0u8; n as usize];
            GetFileVersionInfoW(&p, None, n, data.as_mut_ptr() as _).ok()?;
            let (mut q, mut len) = (std::ptr::null_mut(), 0);
            let mut lang = "040904b0".to_string();
            if VerQueryValueW(data.as_ptr() as _, w!("\\VarFileInfo\\Translation"), &mut q, &mut len).as_bool() && len >= 4 {
                let t = q as *const u16;
                lang = format!("{:04x}{:04x}", *t, *t.add(1));
            }
            Some(Version { data, lang })
        }
    }
    pub fn get(&self, key: &str) -> String {
        for lang in [self.lang.as_str(), "040904b0", "040904e4", "000004b0"] {
            let (mut q, mut len) = (std::ptr::null_mut(), 0);
            let k = HSTRING::from(format!("\\StringFileInfo\\{lang}\\{key}"));
            unsafe {
                if VerQueryValueW(self.data.as_ptr() as _, &k, &mut q, &mut len).as_bool() && len > 0 {
                    let s = nt::from_wide(std::slice::from_raw_parts(q as *const u16, len as usize));
                    if !s.trim().is_empty() {
                        return s.trim().to_string();
                    }
                }
            }
        }
        String::new()
    }
}

/// The newest Windows version a program's manifest says it supports.
fn os_context(path: &str) -> &'static str {
    use windows::Win32::System::LibraryLoader::*;
    unsafe {
        let Ok(m) = LoadLibraryExW(&HSTRING::from(path), None, LOAD_LIBRARY_AS_DATAFILE | LOAD_LIBRARY_AS_IMAGE_RESOURCE) else { return "" };
        let text = (|| {
            let r = FindResourceW(Some(m), PCWSTR(1 as _), PCWSTR(24 as _));
            if r.is_invalid() {
                return None;
            }
            let g = LoadResource(Some(m), r).ok()?;
            let p = LockResource(g) as *const u8;
            Some(String::from_utf8_lossy(std::slice::from_raw_parts(p, SizeofResource(Some(m), r) as usize)).to_lowercase())
        })()
        .unwrap_or_default();
        let _ = FreeLibrary(m);
        for (id, name) in [
            ("8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a", "Windows 10"),
            ("1f676c76-80e1-4239-95bb-83d0f6d0da78", "Windows 8.1"),
            ("4a2f28e3-53b9-4441-ba9c-d69d4a4a6e38", "Windows 8"),
            ("35138b9a-5d96-4fbd-8e2d-a2440225f93a", "Windows 7"),
        ] {
            if text.contains(id) {
                return name;
            }
        }
        "Windows Vista"
    }
}

/// "Service Host: Local System" and so on, by the group in the command line.
fn host_title(cmd: &str) -> String {
    let c = cmd.to_lowercase();
    let word = |flag: &str| c.split_once(flag).and_then(|(_, r)| r.split_whitespace().next()).unwrap_or("").to_string();
    let g = word(" -k ");
    let name = match g.as_str() {
        "" => return "Service Host".into(),
        "axinstsvgroup" => "ActiveX Installer",
        "bthsvcs" => "Bluetooth Support",
        "dcomlaunch" => "DCOM Server Process Launcher",
        "defragsvc" => "Disk Defragmenter",
        "imgsvc" => "Windows Image Acquisition (WIA)",
        "localservice" => "Local Service",
        "localserviceandnoimpersonation" => "Local Service (No Impersonation)",
        "localservicenetworkrestricted" => "Local Service (Network Restricted)",
        "localservicenonetwork" | "localservicenonetworkfirewall" => "Local Service (No Network)",
        "localservicepeernet" => "Local Service (Peer Networking)",
        "localsystemnetworkrestricted" => "Local System (Network Restricted)",
        "netsvcs" | "localsystem" => "Local System",
        "networkservice" => "Network Service",
        "networkserviceandnoimpersonation" => "Network Service (No Impersonation)",
        "networkservicenetworkrestricted" => "Network Service (Network Restricted)",
        "peerdist" => "BranchCache",
        "regsvc" => "Remote Registry",
        "rpcss" => "Remote Procedure Call",
        "sdrsvc" => "Windows Backup",
        "secsvcs" => "Windows Defender",
        "swprv" => "Microsoft Software Shadow Copy Provider",
        "wbiosvcgroup" => "Windows Biometric",
        "wcssvc" => "Windows Color System",
        "wersvcgroup" => "Windows Error Reporting",
        "icservice" => "Virtual Machine Heartbeat",
        "apphost" => "IIS Application Host Helper Service",
        "iissvcs" => "Internet Information Service",
        "print" => "Printer Services",
        "srmsvcs" => "File Server Resource Manager",
        "gpsvcgroup" => "Group Policy",
        "unistacksvcgroup" => "Unistack Service Group",
        "utcsvc" => "UtcSvc",
        "appmodel" | "wsappx" => "Windows App Management",
        _ => return format!("Service Host: {}", cmd.split(" -k ").nth(1).and_then(|r| r.split_whitespace().next()).unwrap_or(&g)),
    };
    format!("Service Host: {name}")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn samples_this_process() {
        let mut p = Procs::new(|| {});
        p.sample(0.0, 0);
        let end = std::time::Instant::now() + std::time::Duration::from_millis(120);
        while std::time::Instant::now() < end {}
        let me = std::process::id();
        let mut got = None;
        for _ in 0..200 {
            let v = p.sample(0.12, 0);
            got = v.into_iter().find(|x| x.pid == me);
            if got.as_ref().is_some_and(|g| !g.info.path.is_empty()) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        let g = got.expect("this process");
        assert!(g.ws > 0 && g.threads > 0 && g.handles > 0 && g.private > 0, "{} {} {}", g.ws, g.threads, g.private);
        assert_eq!(g.info.path.to_lowercase(), std::env::current_exe().unwrap().to_string_lossy().to_lowercase());
        assert!(!g.info.user.is_empty() && !g.info.cmdline.is_empty() && g.info.platform == "64 bit");
        assert!(!g.suspended && !g.eco);
    }
    #[test]
    fn service_hosts_are_named_by_group() {
        assert_eq!(host_title(r"C:\WINDOWS\system32\svchost.exe -k netsvcs -p -s Themes"), "Service Host: Local System");
        assert_eq!(host_title(r"svchost.exe -k DcomLaunch -p"), "Service Host: DCOM Server Process Launcher");
        assert_eq!(host_title(r"svchost.exe -k OddGroup -s X"), "Service Host: OddGroup");
        assert_eq!(host_title(""), "Service Host");
    }
    #[test]
    fn device_paths_become_drive_paths() {
        assert_eq!(dos_path(r"\??\C:\x.exe"), r"C:\x.exe");
        assert!(dos_path(r"\SystemRoot\System32\smss.exe").to_lowercase().ends_with(r"windows\system32\smss.exe"));
        assert_eq!(dos_path(r"\Device\NoSuchVolume\x"), r"\Device\NoSuchVolume\x");
    }
}
