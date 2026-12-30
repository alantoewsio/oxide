//! Turns samples into the rows and cells of each page.
use super::hw::Sys;
use super::lists::{AppUse, Service, Session, Source, Startup, Win};
use super::proc::{INTERRUPTS, Proc};
use super::table::*;
use crate::settings as cfg;
use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Tp {
    Processes,
    Performance,
    History,
    Startup,
    Users,
    Details,
    Services,
}
pub const PAGES: [(Tp, &str, &str, char); 7] = [
    (Tp::Processes, "processes", "Processes", '\u{ECAA}'),
    (Tp::Performance, "performance", "Performance", '\u{E9D9}'),
    (Tp::History, "history", "App history", '\u{E81C}'),
    (Tp::Startup, "startup", "Startup apps", '\u{EC4A}'),
    (Tp::Users, "users", "Users", '\u{E716}'),
    (Tp::Details, "details", "Details", '\u{E8FD}'),
    (Tp::Services, "services", "Services", '\u{EA86}'),
];
impl Tp {
    pub fn parse(s: &str) -> Option<Tp> {
        PAGES.iter().find(|p| p.1 == s).map(|p| p.0)
    }
    pub fn start() -> Tp {
        Tp::parse(&cfg::get("task.start")).unwrap_or(Tp::Processes)
    }
    pub fn info(self) -> (&'static str, &'static str) {
        PAGES.iter().find(|p| p.0 == self).map_or(("", ""), |p| (p.1, p.2))
    }
    pub fn columns(self) -> Option<&'static [ColDef]> {
        Some(match self {
            Tp::Processes => &PROCESSES,
            Tp::Performance => return None,
            Tp::History => &HISTORY,
            Tp::Startup => &STARTUP,
            Tp::Users => &USERS,
            Tp::Details => &DETAILS,
            Tp::Services => &SERVICES,
        })
    }
    /// Pages whose headings show the totals above the names.
    pub fn totals(self) -> bool {
        matches!(self, Tp::Processes | Tp::Users)
    }
    pub fn setting(self) -> &'static str {
        match self {
            Tp::Processes => "task.columns.processes",
            Tp::History => "task.columns.history",
            Tp::Startup => "task.columns.startup",
            Tp::Users => "task.columns.users",
            Tp::Details => "task.columns.details",
            _ => "task.columns.services",
        }
    }
}

const CPU_TIP: &str = "Total processor utilization across all cores";
const MEM_TIP: &str = "Physical memory in use by active processes";
const GPU_TIP: &str = "Highest utilization across all GPU engines";
const NPU_TIP: &str = "Highest utilization across all NPU engines";
const DISK_TIP: &str = "Total utilization across all physical drives";
const NET_TIP: &str = "Network utilization on the current primary network";
static PROCESSES: [ColDef; 18] = [
    col("name", "Name", 330.0, false, true, ""),
    col("type", "Type", 150.0, false, false, ""),
    col("status", "Status", 110.0, false, true, "Process execution status"),
    col("publisher", "Publisher", 150.0, false, false, ""),
    col("pid", "PID", 60.0, true, false, "Process ID"),
    col("exe", "Process name", 200.0, false, false, ""),
    col("cmdline", "Command line", 744.0, false, false, "Full command line specified to create the process"),
    col("cpu", "CPU", 73.0, true, true, CPU_TIP),
    col("mem", "Memory", 84.0, true, true, MEM_TIP),
    col("disk", "Disk", 73.0, true, true, DISK_TIP),
    col("net", "Network", 73.0, true, true, NET_TIP),
    col("gpu", "GPU", 73.0, true, true, GPU_TIP),
    col("gpueng", "GPU engine", 200.0, false, true, "Most utilized GPU engine"),
    col("npu", "NPU", 73.0, true, false, NPU_TIP),
    col("npueng", "NPU engine", 200.0, false, false, "Most utilized NPU engine"),
    col("power", "Power usage", 100.0, false, false, "CPU, Disk, and GPU impact on power consumption"),
    col("trend", "Power usage trend", 125.0, false, false, "CPU, Disk, and GPU impact on power consumption over time"),
    col("isolation", "Isolation", 120.0, false, false, "Isolation technology protecting apps and improving the security of your PC"),
];
static USERS: [ColDef; 13] = [
    col("name", "User", 330.0, false, true, ""),
    col("id", "ID", 45.0, true, false, ""),
    col("session", "Session", 100.0, false, false, ""),
    col("client", "Client name", 100.0, false, false, ""),
    col("status", "Status", 120.0, false, true, ""),
    col("cpu", "CPU", 73.0, true, true, CPU_TIP),
    col("mem", "Memory", 84.0, true, true, MEM_TIP),
    col("disk", "Disk", 73.0, true, true, DISK_TIP),
    col("net", "Network", 73.0, true, true, NET_TIP),
    col("gpu", "GPU", 73.0, true, false, GPU_TIP),
    col("gpueng", "GPU engine", 200.0, false, false, "Most utilized GPU engine"),
    col("npu", "NPU", 73.0, true, false, NPU_TIP),
    col("npueng", "NPU engine", 200.0, false, false, "Most utilized NPU engine"),
];
static HISTORY: [ColDef; 8] = [
    col("name", "Name", 320.0, false, true, ""),
    col("cpu", "CPU time", 107.0, true, true, "Amount of time spent by the CPU executing instructions"),
    col("net", "Network", 107.0, true, true, "Amount of network activity, including downloads and uploads"),
    col("metered", "Metered network", 125.0, true, false, "Network activity over a metered network connection"),
    col("notify", "Notifications", 107.0, true, true, "Total network usage for notifications"),
    col("unmetered", "Non-metered network", 160.0, true, false, "Amount of network activity over a non-metered connection"),
    col("down", "Downloads", 125.0, true, false, "Download activity by the application"),
    col("up", "Uploads", 125.0, true, false, "Upload activity by the application"),
];
static STARTUP: [ColDef; 10] = [
    col("name", "Name", 300.0, false, true, ""),
    col("publisher", "Publisher", 200.0, false, true, ""),
    col("status", "Status", 100.0, false, true, ""),
    col("impact", "Startup impact", 120.0, false, true, "How much the app slowed down the last start of Windows"),
    col("type", "Startup type", 100.0, false, false, "Where the app is set to start"),
    col("disk", "Disk I/O at startup", 130.0, true, false, ""),
    col("cpu", "CPU at startup", 110.0, true, false, ""),
    col("running", "Running now", 100.0, false, false, ""),
    col("disabled", "Disabled time", 140.0, false, false, ""),
    col("cmdline", "Command line", 260.0, false, false, ""),
];
static SERVICES: [ColDef; 5] = [
    col("name", "Name", 230.0, false, true, "Service name"),
    col("pid", "PID", 60.0, true, true, "Service process ID"),
    col("desc", "Description", 320.0, false, true, "Description of the service"),
    col("status", "Status", 90.0, false, true, "Service status"),
    col("group", "Group", 230.0, false, true, "Service group"),
];
/// In the order of Task Manager's own column table.
static DETAILS: [ColDef; 56] = [
    col("name", "Name", 230.0, false, true, "Name of the process"),
    col("package", "Package name", 200.0, false, false, ""),
    col("pid", "PID", 60.0, true, true, "Process ID"),
    col("status", "Status", 110.0, false, true, "Process execution status"),
    col("user", "User name", 120.0, false, true, "User account under which the process is running"),
    col("session", "Session ID", 80.0, true, false, ""),
    col("job", "Job object ID", 95.0, true, false, "Job object in which the process is running"),
    col("cpu", "CPU", 50.0, true, true, CPU_TIP),
    col("cpuutil", "CPU utility", 80.0, true, false, CPU_TIP),
    col("cputime", "CPU time", 80.0, true, false, "Total processor time, in seconds, used by a process since it started"),
    col("cycle", "Cycle", 60.0, true, false, "Current percent of CPU cycle time consumption by the process"),
    col("ws", "Working set (memory)", 145.0, true, false, "Amount of physical memory currently in use by the process"),
    col("wspeak", "Peak working set (memory)", 175.0, true, false, "Maximum amount of physical memory used by the process"),
    col("wsdelta", "Working set delta (memory)", 180.0, true, false, "Change in working set usage by the process"),
    col("mem", "Memory (active private working set)", 225.0, true, true, "Amount of physical memory in use by the process that can't be used by other processes (excludes suspended UWP processes)"),
    col("private", "Memory (private working set)", 185.0, true, false, "Amount of physical memory in use by the process that cannot be used by other processes"),
    col("sharedws", "Memory (shared working set)", 185.0, true, false, "Amount of physical memory in use by the process that can be shared with other processes"),
    col("commit", "Commit size", 95.0, true, false, "Amount of virtual memory reserved by the operating system for the process"),
    col("paged", "Paged pool", 85.0, true, false, "Amount of pageable kernel memory allocated by the kernel or drivers on behalf of the process"),
    col("nonpaged", "NP pool", 75.0, true, false, "Amount of non-pageable kernel memory allocated by the kernel or drivers on behalf of the process"),
    col("faults", "Page faults", 90.0, true, false, "Number of page faults generated by the process since it was started"),
    col("pfdelta", "PF Delta", 75.0, true, false, "Change in the number of page faults in the process since the last update"),
    col("prio", "Base priority", 95.0, false, false, "Ranking that determines the order in which threads of a process are scheduled"),
    col("handles", "Handles", 70.0, true, false, "Current number of handles open by the process"),
    col("threads", "Threads", 70.0, true, false, "Number of active threads"),
    col("userobj", "User objects", 95.0, true, false, "Number of window manager objects (windows, menus, cursors, keyboard layouts, monitors, etc.) used by the process"),
    col("gdiobj", "GDI objects", 90.0, true, false, "Number of GDI objects used by the process"),
    col("ioread", "I/O reads", 85.0, true, false, "Number of read I/O operations generated by the process since it was started"),
    col("iowrite", "I/O writes", 85.0, true, false, "Number of write I/O operations generated by the process since it was started"),
    col("ioother", "I/O other", 85.0, true, false, "Number of non-read/non-write I/O operations (for instance, control functions) generated by the process since it was started"),
    col("iorbytes", "I/O read bytes", 115.0, true, false, "Total number of bytes read by the process in I/O operations"),
    col("iowbytes", "I/O write bytes", 115.0, true, false, "Total number of bytes written by the process in I/O operations"),
    col("ioobytes", "I/O other bytes", 115.0, true, false, "Total number of bytes read by the process in I/O operations other than read/write (for instance, control functions)"),
    col("path", "Image path name", 300.0, false, false, "Path of the executable file"),
    col("cmdline", "Command line", 400.0, false, false, "Full command line specified to create the process"),
    col("os", "Operating system context", 165.0, false, false, "Operating system context in which the process is running"),
    col("platform", "Platform", 80.0, false, false, "Platform (32 bit or 64 bit) on which the process is running"),
    col("arch", "Architecture", 90.0, false, true, "Architecture on which the process is running"),
    col("elevated", "Elevated", 75.0, false, false, "Specifies whether the process is running elevated or not"),
    col("virt", "UAC virtualization", 125.0, false, false, "Specifies whether User Account Control (UAC) virtualization is enabled, disabled, or not allowed in the process"),
    col("desc", "Description", 300.0, false, true, "Description of the process"),
    col("dep", "Data execution prevention", 175.0, false, false, "Specifies whether Data Execution Prevention (a security feature) enabled or disabled for the process"),
    col("enterprise", "Enterprise context", 130.0, false, false, ""),
    col("dpi", "DPI Awareness", 135.0, false, false, "Default mode for how the application interacts with high DPI displays"),
    col("throttle", "Power throttling", 115.0, false, false, "Specifies whether the process is power throttled"),
    col("gpu", "GPU", 55.0, true, false, GPU_TIP),
    col("gpueng", "GPU engine", 150.0, false, false, "Most utilized GPU engine"),
    col("gpuded", "Dedicated GPU memory", 155.0, true, false, "Total amount of GPU dedicated graphics memory in use (across all GPUs) by the process"),
    col("gpushared", "Shared GPU memory", 140.0, true, false, "Total amount of system memory in use (across all GPUs) by the process"),
    col("shadow", "Hardware-enforced Stack Protection", 235.0, false, false, "Specifies the status of Hardware-enforced Stack Protection (a security feature using shadow stacks) for the process"),
    col("xfg", "Extended Control Flow Guard", 185.0, false, false, "Specifies the status of Extended Control Flow Guard (XFG, a security feature) for the process"),
    col("isolation", "Isolation", 90.0, false, false, "Isolation technology protecting apps and improving the security of your PC"),
    col("npu", "NPU", 55.0, true, false, NPU_TIP),
    col("npueng", "NPU engine", 150.0, false, false, "Most utilized NPU engine"),
    col("npuded", "Dedicated NPU memory", 155.0, true, false, "Total amount of NPU dedicated memory in use (across all NPUs) by the process"),
    col("npushared", "Shared NPU memory", 140.0, true, false, "Total amount of shared system memory in use for NPU (across all NPUs) by the process"),
];

// ----- samples -----

/// One look at the PC.
#[derive(Default)]
pub struct Snap {
    pub procs: Vec<Proc>,
    pub sys: Sys,
    pub wins: Vec<Win>,
    pub services: Vec<Service>,
    pub sessions: Vec<Session>,
    pub base_ghz: f64,
}
/// A process with the ones that belong to it.
#[derive(Clone, Debug, PartialEq)]
pub struct Family {
    pub lead: u32,
    /// All members, the lead first.
    pub pids: Vec<u32>,
    /// 0 app, 1 background process, 2 Windows process.
    pub kind: u8,
}
/// A sample with what the pages look up in it.
#[derive(Default)]
pub struct Data {
    pub snap: Snap,
    pub by_pid: HashMap<u32, usize>,
    pub families: Vec<Family>,
    pub fam_of: HashMap<u32, usize>,
}
impl Data {
    pub fn new(snap: Snap) -> Data {
        let by_pid: HashMap<u32, usize> = snap.procs.iter().enumerate().map(|(i, p)| (p.pid, i)).collect();
        let families = families(&snap.procs, &by_pid, &snap.wins);
        let fam_of = families.iter().enumerate().flat_map(|(i, f)| f.pids.iter().map(move |p| (*p, i))).collect();
        Data { snap, by_pid, families, fam_of }
    }
    pub fn proc(&self, pid: u32) -> Option<&Proc> {
        self.by_pid.get(&pid).map(|i| &self.snap.procs[*i])
    }
    pub fn family(&self, lead: u32) -> Option<&Family> {
        self.fam_of.get(&lead).map(|i| &self.families[*i])
    }
    pub fn wins(&self, pid: u32) -> impl Iterator<Item = &Win> {
        self.snap.wins.iter().filter(move |w| w.pid == pid)
    }
    pub fn hosted(&self, pid: u32) -> Vec<&Service> {
        if pid == 0 { vec![] } else { self.snap.services.iter().filter(|s| s.pid == pid).collect() }
    }
}

/// Console hosts belong to the program whose window they are.
const HELPERS: [&str; 2] = ["conhost.exe", "openconsole.exe"];
fn families(procs: &[Proc], by: &HashMap<u32, usize>, wins: &[Win]) -> Vec<Family> {
    let joins = |p: &Proc| -> Option<u32> {
        let q = &procs[*by.get(&p.parent)?];
        if q.pid == p.pid || q.start > p.start || p.pid <= 4 || q.pid <= 4 {
            return None;
        }
        let (a, b) = (&p.info, &q.info);
        let svc = p.name.eq_ignore_ascii_case("svchost.exe") || q.name.eq_ignore_ascii_case("svchost.exe");
        let same = !a.path.is_empty() && a.path.eq_ignore_ascii_case(&b.path) || !a.package.is_empty() && a.package == b.package;
        let helper = HELPERS.iter().any(|h| p.name.eq_ignore_ascii_case(h));
        (same && !svc || helper && !q.name.eq_ignore_ascii_case("svchost.exe")).then_some(q.pid)
    };
    let up: HashMap<u32, u32> = procs.iter().filter_map(|p| Some((p.pid, joins(p)?))).collect();
    let root = |mut pid: u32| {
        // Start times only go up, so this ends; the count is a safeguard.
        for _ in 0..64 {
            match up.get(&pid) {
                Some(p) => pid = *p,
                None => break,
            }
        }
        pid
    };
    let mut at: HashMap<u32, usize> = HashMap::new();
    let mut v: Vec<Family> = vec![];
    for p in procs.iter().filter(|p| p.pid != 0) {
        let r = root(p.pid);
        let i = *at.entry(r).or_insert_with(|| {
            v.push(Family { lead: r, pids: vec![r], kind: 1 });
            v.len() - 1
        });
        if p.pid != r {
            v[i].pids.push(p.pid);
        }
    }
    let open: HashSet<u32> = wins.iter().map(|w| w.pid).collect();
    for f in &mut v {
        let p = by.get(&f.lead).map(|i| &procs[*i]);
        f.kind = match p {
            _ if f.pids.iter().any(|p| open.contains(p)) => 0,
            Some(p) if is_windows(p) => 2,
            _ => 1,
        };
    }
    v
}

/// Task Manager's own list of Windows processes.
const WINDOWS: [&str; 33] = [
    "msmpeng.exe", "ism.exe", "dwm.exe", "lsass.exe", "consent.exe", "userinit.exe", "wininit.exe", "wudfhost.exe", "sihost.exe", "ctfmon.exe", "smss.exe", "searchhost.exe", "runtimebroker.exe",
    "textinputhost.exe", "tabtip.exe", "logonui.exe", "explorer.exe", "taskmgr.exe", "services.exe", "systemsettings.exe", "securityhealthservice.exe", "csrss.exe", "applicationframehost.exe",
    "fontdrvhost.exe", "lockapp.exe", "startmenuexperiencehost.exe", "nissrv.exe", "shellexperiencehost.exe", "spoolsv.exe", "sgrmbroker.exe", "winlogon.exe", "msmpengcp.exe", "ntoskrnl.exe",
];
/// Service hosts on it, by group and, if only some count, service.
const HOSTS: [(&str, &str); 20] = [
    ("networkservice", "termservice lanmanworkstation "),
    ("rpcss", ""),
    ("wbiosvcgroup", "wbiosrvc"),
    ("netsvcs", "sens profsvc appinfo tokenbroker themes shellhwdetection usermanager"),
    ("localsystemnetworkrestricted", "ngcsvc "),
    ("securenetsvcs", "appinfo"),
    ("dcomlaunch", "lsm "),
    ("localservice", "npsmsvc fontcache eventsystem"),
    ("netprofm", "netprofm"),
    ("appmodel", "staterepository"),
    ("localservicenetworkrestricted", "dhcp ngcctnrsvc winhttpautoproxysvc eventlog rmsvc "),
    ("udksvcgroup", "udkusersvc"),
    ("clipboardsvcgroup", "cbdhsvc"),
    ("unistacksvcgroup", "cdpusersvc wpnuserservice"),
    ("camera", "frameserver"),
    ("osprivacy", "camsvc"),
    ("localservicenonetworkfirewall", " "),
    ("cameramonitor", ""),
    ("localservicenonetwork", " "),
    ("wsappx", "appxsvc"),

];
fn is_windows(p: &Proc) -> bool {
    if p.pid == 4 || p.pid == INTERRUPTS {
        return true;
    }
    let n = p.name.to_lowercase();
    if n != "svchost.exe" {
        // Pseudo processes such as Registry have no file.
        return WINDOWS.contains(&n.as_str()) || !n.ends_with(".exe") && p.info.path.is_empty();
    }
    let c = p.info.cmdline.to_lowercase();
    let word = |flag: &str| c.split_once(flag).and_then(|(_, r)| r.split_whitespace().next()).unwrap_or("");
    let (group, service) = (word(" -k "), word(" -s "));
    // A trailing space in the list means the group counts without a service.
    HOSTS.iter().any(|(g, s)| !g.is_empty() && *g == group && if service.is_empty() { s.is_empty() || s.ends_with(' ') } else { s.is_empty() || s.split_whitespace().any(|x| x == service) })
}

// ----- text -----

pub fn commas(n: u64) -> String {
    let s = n.to_string();
    let mut o = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            o.push(',');
        }
        o.push(c);
    }
    o
}
fn decimals(v: f64) -> String {
    // One decimal, without ".0", and with thousands separated.
    let r = (v * 10.0).round() / 10.0;
    let (whole, part) = (r.trunc() as u64, ((r.fract() * 10.0).round() as u64) % 10);
    if part == 0 { commas(whole) } else { format!("{}.{part}", commas(whole)) }
}
pub fn percent(v: f64) -> String {
    format!("{}%", decimals(v))
}
fn megabytes(b: f64) -> String {
    let m = b / 1048576.0;
    // Something is never shown as nothing.
    if b > 0.0 && m < 0.1 { "0.1 MB".into() } else { format!("{}.{} MB", commas((m * 10.0).round() as u64 / 10), (m * 10.0).round() as u64 % 10) }
}
fn disk_rate(v: f64) -> String {
    let m = v / 1048576.0;
    if v > 0.0 && m < 0.1 { "0.1 MB/s".into() } else { format!("{} MB/s", decimals(m)) }
}
fn net_rate(bytes: f64) -> String {
    let m = bytes * 8.0 / 1e6;
    if bytes > 125.0 && m < 0.1 { "0.1 Mbps".into() } else { format!("{} Mbps", decimals(m)) }
}
fn kilobytes(b: u64) -> String {
    format!("{} K", commas(b.div_ceil(1024)))
}
pub fn clock(secs: u64) -> String {
    format!("{}:{:02}:{:02}", secs / 3600, secs / 60 % 60, secs % 60)
}
fn power(v: f64) -> &'static str {
    match v {
        v if v < 1.0 => "Very low",
        v if v < 5.0 => "Low",
        v if v < 15.0 => "Moderate",
        v if v < 40.0 => "High",
        _ => "Very high",
    }
}
/// Date and time as Windows is set to show them.
pub fn date(t: u64, with_time: bool) -> String {
    use windows::Win32::Globalization::*;
    use windows::Win32::System::Time::SystemTimeToTzSpecificLocalTime;
    let utc = super::lists::system_time(t);
    let mut l = Default::default();
    let (mut d, mut c) = ([0u16; 80], [0u16; 80]);
    unsafe {
        let _ = SystemTimeToTzSpecificLocalTime(None, &utc, &mut l);
        GetDateFormatEx(None, DATE_SHORTDATE, Some(&l), None, Some(&mut d), None);
        GetTimeFormatEx(None, TIME_NOSECONDS, Some(&l), None, Some(&mut c));
    }
    let d = super::nt::from_wide(&d);
    if with_time { format!("{d} {}", super::nt::from_wide(&c)) } else { d }
}

// ----- cells -----

pub struct Ctx<'a> {
    pub d: &'a Data,
    pub startup: &'a [Startup],
    pub history: &'a [AppUse],
    pub mem_pct: bool,
    pub disk_pct: bool,
    pub net_pct: bool,
    pub full_name: bool,
    pub group: bool,
    pub all_history: bool,
    pub filter: String,
}
impl<'a> Ctx<'a> {
    pub fn new(d: &'a Data, startup: &'a [Startup], history: &'a [AppUse], filter: &str) -> Ctx<'a> {
        let pct = |k| cfg::is(k, "percents");
        Ctx {
            d,
            startup,
            history,
            mem_pct: pct("task.memory"),
            disk_pct: pct("task.disk"),
            net_pct: pct("task.network"),
            full_name: cfg::on("task.fullname"),
            group: cfg::on("task.group"),
            all_history: cfg::on("task.allhistory"),
            filter: filter.trim().to_lowercase(),
        }
    }
    fn hit(&self, fields: &[&str]) -> bool {
        self.filter.is_empty() || fields.iter().any(|f| f.to_lowercase().contains(&self.filter))
    }
    fn matches(&self, p: &Proc) -> bool {
        self.filter.is_empty() || self.hit(&[&p.title(), &p.name, &p.info.publisher]) || p.pid != INTERRUPTS && p.pid.to_string().contains(&self.filter)
    }

    /// The use of a resource by some processes, shaded by how much it is.
    fn usage(&self, id: &str, ps: &[&Proc]) -> Option<Cell> {
        let sum = |f: fn(&Proc) -> f64| ps.iter().map(|p| f(p)).sum::<f64>();
        let sys = &self.d.snap.sys;
        let top = |f: fn(&Proc) -> f64| ps.iter().copied().max_by(|a, b| f(a).total_cmp(&f(b)));
        Some(match id {
            "cpu" => {
                let v = sum(|p| p.cpu);
                Cell::heat(v, percent(v), (v / 60.0).sqrt())
            }
            "mem" => {
                let v = sum(|p| p.active_private() as f64);
                let part = v / (sys.mem.total.max(1) as f64);
                Cell::heat(v, if self.mem_pct { percent(part * 100.0) } else { megabytes(v) }, (part * 4.0).sqrt())
            }
            "disk" => {
                let v = sum(|p| p.disk);
                let all: f64 = self.d.snap.procs.iter().map(|p| p.disk).sum();
                let busy = sys.disks.iter().map(|d| d.active).fold(0.0, f64::max);
                Cell::heat(v, if self.disk_pct { percent(if all > 0.0 { v / all * busy } else { 0.0 }) } else { disk_rate(v) }, (v / 200e6).sqrt())
            }
            "net" => {
                let v = sum(|p| p.net);
                let link = sys.nets.iter().map(|n| n.link).max().unwrap_or(0).max(1) as f64;
                Cell::heat(v, if self.net_pct { percent((v * 8.0 / link * 100.0).min(100.0)) } else { net_rate(v) }, (v * 8.0 / 200e6).sqrt())
            }
            "gpu" => {
                let v = sum(|p| p.gpu).min(100.0);
                Cell::heat(v, percent(v), (v / 60.0).sqrt())
            }
            "npu" => {
                let v = sum(|p| p.npu).min(100.0);
                Cell::heat(v, percent(v), (v / 60.0).sqrt())
            }
            "gpueng" => Cell::text(top(|p| p.gpu).map(|p| p.gpu_engine.clone()).unwrap_or_default()),
            "npueng" => Cell::text(top(|p| p.npu).map(|p| p.npu_engine.clone()).unwrap_or_default()),
            "power" => {
                let v = sum(|p| p.power);
                Cell::heat(v, power(v), (v / 60.0).sqrt())
            }
            "trend" => {
                let v = sum(|p| p.power_trend);
                Cell::heat(v, power(v), (v / 60.0).sqrt())
            }
            _ => return None,
        })
    }
    fn members(&self, k: &Key) -> Vec<&'a Proc> {
        match k {
            Key::App(lead) => self.d.family(*lead).map(|f| f.pids.iter().filter_map(|p| self.d.proc(*p)).collect()).unwrap_or_default(),
            Key::Proc(pid) => self.d.proc(*pid).into_iter().collect(),
            Key::User(id) => self.d.snap.procs.iter().filter(|p| p.session == *id && p.pid > 4 && p.pid != INTERRUPTS).collect(),
            _ => vec![],
        }
    }
    /// The process a row stands for.
    pub fn proc(&self, k: &Key) -> Option<&'a Proc> {
        match k {
            Key::App(p) | Key::Proc(p) => self.d.proc(*p),
            _ => None,
        }
    }
    pub fn process_name(&self, p: &Proc) -> String {
        let hosted = self.d.hosted(p.pid);
        match hosted.as_slice() {
            [] => p.title(),
            [one] if p.name.eq_ignore_ascii_case("svchost.exe") => format!("Service Host: {}", one.display),
            [..] => p.title(),
        }
    }
    pub fn user_name(&self, s: &Session) -> String {
        if self.full_name && !s.domain.is_empty() { format!(r"{}\{}", s.domain, s.user) } else { s.user.clone() }
    }

    pub fn cell(&self, tp: Tp, k: &Key, id: &str) -> Cell {
        match tp {
            Tp::Processes | Tp::Users => self.process_cell(k, id),
            Tp::Details => self.proc(k).map(|p| self.detail(p, id)).unwrap_or_default(),
            Tp::Services => self.service_cell(k, id),
            Tp::Startup => self.startup_cell(k, id),
            Tp::History => self.history_cell(k, id),
            Tp::Performance => Cell::default(),
        }
    }
    fn process_cell(&self, k: &Key, id: &str) -> Cell {
        match k {
            Key::Group(g) => {
                let n = self.d.families.iter().filter(|f| f.kind == *g).count();
                return if id == "name" { Cell::text(format!("{} ({n})", ["Apps", "Background processes", "Windows processes"][*g as usize % 3])) } else { Cell::default() };
            }
            Key::Win(h) => {
                let t = self.d.snap.wins.iter().find(|w| w.hwnd == *h);
                return match id {
                    "name" => Cell::text(t.map(|w| w.title.clone()).unwrap_or_default()),
                    "status" if t.is_some_and(|w| w.hung) => Cell::text("Not responding"),
                    _ => Cell::default(),
                };
            }
            Key::Service(n) => {
                let s = self.d.snap.services.iter().find(|s| s.name == *n);
                return if id == "name" { Cell::text(s.map(|s| s.display.clone()).unwrap_or_default()) } else { Cell::default() };
            }
            _ => {}
        }
        let ps = self.members(k);
        if let Some(c) = self.usage(id, &ps) {
            return c;
        }
        if let Key::User(u) = k {
            let Some(s) = self.d.snap.sessions.iter().find(|s| s.id == *u) else { return Cell::default() };
            return match id {
                "name" => Cell::text(format!("{} ({})", self.user_name(s), ps.len())),
                "id" => Cell::num(*u as f64, u.to_string()),
                "session" => Cell::text(&s.station),
                "client" => Cell::text(&s.client),
                "status" => Cell::text(s.status()),
                _ => Cell::default(),
            };
        }
        let Some(p) = self.proc(k) else { return Cell::default() };
        match id {
            "name" if matches!(k, Key::App(_)) && ps.len() > 1 => Cell::text(format!("{} ({})", self.process_name(p), ps.len())),
            "name" => Cell::text(self.process_name(p)),
            "type" => Cell::text(["App", "Background process", "Windows process"][self.d.family(p.pid).map_or(1, |f| f.kind as usize) % 3]),
            "status" => Cell::text(match () {
                _ if ps.iter().any(|p| p.hung) => "Not responding",
                _ if ps.iter().all(|p| p.suspended) => "Suspended",
                _ if ps.iter().any(|p| p.eco) => "Efficiency mode",
                _ => "",
            }),
            "publisher" => Cell::text(&p.info.publisher),
            "pid" if p.pid == INTERRUPTS => Cell::text("-"),
            "pid" => Cell::num(p.pid as f64, p.pid.to_string()),
            "exe" => Cell::text(&p.name),
            "cmdline" => Cell::text(&p.info.cmdline),
            "isolation" => Cell::text(p.info.isolation),
            _ => Cell::default(),
        }
    }
    fn detail(&self, p: &Proc, id: &str) -> Cell {
        let n = |v: u64| Cell::num(v as f64, commas(v));
        let kb = |v: u64| Cell::num(v as f64, kilobytes(v));
        let two = |v: f64| Cell::num(v, format!("{:02}", v.round() as u64));
        let s = |x: &str| Cell::text(x);
        let i = &p.info;
        match id {
            "name" => s(&p.name),
            "package" => s(&i.package),
            "pid" if p.pid == INTERRUPTS => s("-"),
            "pid" => Cell::num(p.pid as f64, p.pid.to_string()),
            "status" => s(match p.status() {
                "" => "Running",
                x => x,
            }),
            "user" if self.full_name && !i.domain.is_empty() => Cell::text(format!(r"{}\{}", i.domain, i.user)),
            "user" => s(&i.user),
            "session" => n(p.session as u64),
            "job" => p.job.map_or(Cell::default(), |j| n(j as u64)),
            "cpu" => two(p.cpu),
            "cpuutil" => {
                let base = self.d.snap.sys.cpu.ghz / self.d.snap.base_ghz.max(0.1);
                two((p.cpu * base).min(100.0))
            }
            "cputime" => Cell::num(p.cpu_time as f64, clock(p.cpu_time / 10_000_000)),
            "cycle" => two(p.cycle),
            "ws" => kb(p.ws),
            "wspeak" => kb(p.ws_peak),
            "wsdelta" => Cell::num(p.ws_delta as f64, format!("{}{}", if p.ws_delta < 0 { "-" } else { "" }, kilobytes(p.ws_delta.unsigned_abs()))),
            "mem" => kb(p.active_private()),
            "private" => kb(p.private),
            "sharedws" => kb(p.ws.saturating_sub(p.private)),
            "commit" => kb(p.commit),
            "paged" => kb(p.paged),
            "nonpaged" => kb(p.nonpaged),
            "faults" => n(p.faults as u64),
            "pfdelta" => n(p.faults_delta.max(0) as u64),
            "prio" => Cell::num(
                -(p.prio as f64),
                match p.prio {
                    _ if p.pid == 0 || p.pid == INTERRUPTS => "N/A",
                    ..=4 => "Low",
                    5..=7 => "Below normal",
                    8..=9 => "Normal",
                    10..=12 => "Above normal",
                    13..=15 => "High",
                    _ => "Realtime",
                },
            ),
            "handles" => n(p.handles as u64),
            "threads" => n(p.threads as u64),
            "userobj" => n(p.user_obj as u64),
            "gdiobj" => n(p.gdi_obj as u64),
            "ioread" => n(p.io[0]),
            "iowrite" => n(p.io[1]),
            "ioother" => n(p.io[2]),
            "iorbytes" => n(p.io[3]),
            "iowbytes" => n(p.io[4]),
            "ioobytes" => n(p.io[5]),
            "path" => s(&i.path),
            "cmdline" => s(&i.cmdline),
            "os" => s(i.os),
            "platform" => s(i.platform),
            "arch" => s(i.arch),
            "elevated" => s(i.elevated),
            "virt" => s(p.virt),
            "desc" if p.pid == 0 => s("Percentage of time the processor is idle"),
            "desc" if p.pid == INTERRUPTS => s("Deferred procedure calls and interrupt service routines"),
            "desc" => s(&i.description),
            "dep" => s(i.dep),
            "dpi" => s(i.dpi),
            "throttle" => s(if p.eco { "Enabled" } else { "Disabled" }),
            "gpu" => two(p.gpu),
            "gpueng" => s(&p.gpu_engine),
            "gpuded" => kb(p.gpu_dedicated),
            "gpushared" => kb(p.gpu_shared),
            "shadow" => s(i.shadow),
            "xfg" => s(i.xfg),
            "isolation" => s(i.isolation),
            "npu" => two(p.npu),
            "npueng" => s(&p.npu_engine),
            "npuded" => kb(p.npu_dedicated),
            "npushared" => kb(p.npu_shared),
            // Windows Information Protection, which Windows 11 no longer has.
            _ => Cell::default(),
        }
    }
    fn service_cell(&self, k: &Key, id: &str) -> Cell {
        let Key::Service(n) = k else { return Cell::default() };
        let Some(s) = self.d.snap.services.iter().find(|s| s.name == *n) else { return Cell::default() };
        match id {
            "name" => Cell::text(&s.name),
            "pid" if s.pid == 0 => Cell::default(),
            "pid" => Cell::num(s.pid as f64, s.pid.to_string()),
            "desc" => Cell::text(&s.display),
            "status" => Cell::text(s.status()),
            "group" => Cell::text(&s.group),
            _ => Cell::default(),
        }
    }
    pub fn startup_of(&self, k: &Key) -> Option<&'a Startup> {
        match k {
            Key::Startup(id) | Key::StartupChild(id, _) => self.startup.iter().find(|s| startup_id(s) == *id),
            _ => None,
        }
    }
    fn startup_cell(&self, k: &Key, id: &str) -> Cell {
        let Some(s) = self.startup_of(k) else { return Cell::default() };
        if let Key::StartupChild(_, i) = k {
            let Some(c) = s.use_.as_ref().and_then(|u| u.children.get(*i)) else { return Cell::default() };
            return match id {
                "name" => Cell::text(c.0.rsplit('\\').next().unwrap_or(&c.0)),
                "disk" => Cell::num(c.1 as f64, megabytes(c.1 as f64)),
                "cpu" => Cell::num(c.2 as f64, format!("{} ms", commas(c.2))),
                _ => Cell::default(),
            };
        }
        match id {
            "name" => Cell::text(&s.name),
            "publisher" => Cell::text(&s.publisher),
            "status" => Cell::text(if s.enabled { "Enabled" } else { "Disabled" }),
            "impact" => {
                let i = s.impact();
                Cell::num(["None", "Not measured", "Low", "Medium", "High"].iter().position(|x| *x == i).unwrap_or(0) as f64, i)
            }
            "type" => Cell::text(match s.source {
                Source::Registry => "Registry",
                Source::Folder => "Folder",
                Source::Task => "App",
            }),
            "disk" => s.use_.as_ref().map_or(Cell::num(-1.0, ""), |u| Cell::num(u.disk as f64, megabytes(u.disk as f64))),
            "cpu" => s.use_.as_ref().map_or(Cell::num(-1.0, ""), |u| Cell::num(u.cpu as f64, format!("{} ms", commas(u.cpu)))),
            "running" => Cell::text(if self.d.snap.procs.iter().any(|p| if s.source == Source::Task { !s.path.is_empty() && p.info.aumid.eq_ignore_ascii_case(&s.path) } else { !s.path.is_empty() && p.info.path.eq_ignore_ascii_case(&s.path) }) { "Running" } else { "" }),
            "disabled" => s.disabled_at.map_or(Cell::default(), |t| Cell::num(t as f64, date(t, true))),
            "cmdline" => Cell::text(&s.command),
            _ => Cell::default(),
        }
    }
    pub fn history_of(&self, k: &Key) -> Option<&'a AppUse> {
        let Key::History(id) = k else { return None };
        self.history.iter().find(|h| history_id(h) == *id)
    }
    fn history_cell(&self, k: &Key, id: &str) -> Cell {
        let Some(h) = self.history_of(k) else { return Cell::default() };
        let b = |v: u64| Cell::heat(v as f64, if v == 0 { "0 MB".to_string() } else { megabytes(v as f64) }, (v as f64 / 2e9).sqrt());
        match id {
            "name" => Cell::text(&h.name),
            "cpu" => Cell::heat(h.cpu, clock(h.cpu as u64), (h.cpu / 7200.0).sqrt()),
            "net" => b(h.network()),
            "metered" => b(h.metered),
            "unmetered" => b(h.unmetered),
            "notify" => b(h.notifications),
            "down" => b(h.down),
            "up" => b(h.up),
            _ => Cell::default(),
        }
    }

    /// The figure over a column's name.
    pub fn total(&self, id: &str) -> Option<String> {
        let s = &self.d.snap.sys;
        let v = match id {
            "cpu" => s.cpu.total as f64,
            "mem" => s.mem.in_use as f64 / s.mem.total.max(1) as f64 * 100.0,
            "disk" => s.disks.iter().map(|d| d.active).fold(0.0, f64::max),
            "net" => s.nets.iter().filter(|n| n.link > 0).map(|n| n.send.max(n.receive) / n.link as f64 * 100.0).fold(0.0, f64::max),
            "gpu" => s.gpus.iter().filter(|g| !g.npu).map(|g| g.util).fold(0.0, f64::max),
            "npu" => s.gpus.iter().filter(|g| g.npu).map(|g| g.util).fold(0.0, f64::max),
            _ => return None,
        };
        Some(format!("{:.0}%", v.min(100.0)))
    }

    // ----- rows -----

    pub fn rows(&self, tp: Tp, t: &Table) -> Vec<Row> {
        let sorted = |mut v: Vec<Key>| {
            t.order(&mut v, |k, id| self.cell(tp, k, id));
            v
        };
        let mut out = vec![];
        match tp {
            Tp::Processes => {
                let fams = |kind: Option<u8>| -> Vec<Key> {
                    self.d.families.iter().filter(|f| kind.is_none_or(|k| f.kind == k) && f.pids.iter().any(|p| self.d.proc(*p).is_some_and(|p| self.matches(p)) || self.d.wins(*p).any(|w| self.hit(&[&w.title])) && !self.filter.is_empty())).map(|f| Key::App(f.lead)).collect()
                };
                if self.group {
                    for g in 0..3 {
                        let v = fams(Some(g));
                        if v.is_empty() {
                            continue;
                        }
                        let open = t.is_open(&Key::Group(g), true);
                        out.push(Row::new(Key::Group(g), 0, Some(open)));
                        if open {
                            sorted(v).into_iter().for_each(|k| self.app_rows(k, t, &mut out));
                        }
                    }
                } else {
                    sorted(fams(None)).into_iter().for_each(|k| self.app_rows(k, t, &mut out));
                }
            }
            Tp::Users => {
                let ids: Vec<Key> = self.d.snap.sessions.iter().map(|s| Key::User(s.id)).collect();
                for k in sorted(ids) {
                    let ps: Vec<Key> = self.members(&k).into_iter().filter(|p| self.matches(p)).map(|p| Key::Proc(p.pid)).collect();
                    let named = self.d.snap.sessions.iter().any(|s| Key::User(s.id) == k && self.hit(&[&s.user]));
                    if ps.is_empty() && !named {
                        continue;
                    }
                    let open = t.is_open(&k, false) || !self.filter.is_empty();
                    out.push(Row::new(k, 0, Some(open)));
                    if open {
                        out.extend(sorted(ps).into_iter().map(|k| Row::new(k, 1, None)));
                    }
                }
            }
            Tp::Details => {
                let v = self.d.snap.procs.iter().filter(|p| self.matches(p)).map(|p| Key::Proc(p.pid)).collect();
                out.extend(sorted(v).into_iter().map(|k| Row::new(k, 0, None)));
            }
            Tp::Services => {
                let v = self.d.snap.services.iter().filter(|s| self.hit(&[&s.name, &s.display]) || s.pid != 0 && s.pid.to_string().contains(&self.filter)).map(|s| Key::Service(s.name.clone())).collect();
                out.extend(sorted(v).into_iter().map(|k| Row::new(k, 0, None)));
            }
            Tp::Startup => {
                for k in sorted(self.startup.iter().filter(|s| self.hit(&[&s.name, &s.publisher])).map(|s| Key::Startup(startup_id(s))).collect()) {
                    let kids = self.startup_of(&k).and_then(|s| s.use_.as_ref()).map_or(0, |u| u.children.len());
                    let open = t.is_open(&k, false);
                    out.push(Row::new(k.clone(), 0, (kids > 0).then_some(open)));
                    if kids > 0 && open && let Key::Startup(id) = &k {
                        out.extend((0..kids).map(|i| Row::new(Key::StartupChild(id.clone(), i), 1, None)));
                    }
                }
            }
            Tp::History => {
                let v = self.history.iter().filter(|h| (self.all_history || h.packaged || h.path.is_empty()) && self.hit(&[&h.name])).map(|h| Key::History(history_id(h))).collect();
                out.extend(sorted(v).into_iter().map(|k| Row::new(k, 0, None)));
            }
            Tp::Performance => {}
        }
        out
    }
    fn app_rows(&self, k: Key, t: &Table, out: &mut Vec<Row>) {
        let Key::App(lead) = k else { return };
        let Some(f) = self.d.family(lead) else { return };
        let below = |pid: u32| -> Vec<Key> {
            let w = self.d.wins(pid).map(|w| Key::Win(w.hwnd));
            w.chain(self.d.hosted(pid).into_iter().map(|s| Key::Service(s.name.clone()))).collect()
        };
        let many = f.pids.len() > 1;
        let can = many || !below(lead).is_empty();
        let open = t.is_open(&k, false);
        out.push(Row::new(k, 0, can.then_some(open)));
        if !can || !open {
            return;
        }
        if !many {
            out.extend(below(lead).into_iter().map(|k| Row::new(k, 1, None)));
            return;
        }
        let mut v: Vec<Key> = f.pids.iter().map(|p| Key::Proc(*p)).collect();
        t.order(&mut v, |k, id| self.process_cell(k, id));
        for k in v {
            let Key::Proc(pid) = k else { continue };
            out.push(Row::new(k, 1, None));
            out.extend(below(pid).into_iter().map(|k| Row::new(k, 2, None)));
        }
    }
}
pub fn startup_id(s: &Startup) -> String {
    format!("{}|{}|{}", s.machine as u8, s.key, s.value)
}
pub fn history_id(h: &AppUse) -> String {
    if h.path.is_empty() { h.name.clone() } else { h.path.to_lowercase() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::taskman::proc::Info;
    use std::sync::Arc;

    fn p(pid: u32, parent: u32, start: i64, name: &str, cpu: f64) -> Proc {
        let info = Info { path: format!(r"C:\{name}"), ..Default::default() };
        let mut b = base();
        (b.pid, b.parent, b.start, b.name, b.cpu, b.info) = (pid, parent, start, name.into(), cpu, Arc::new(info));
        b
    }
    fn base() -> Proc {
        Proc {
            pid: 0, parent: 0, name: String::new(), start: 0, session: 1, info: Default::default(), cpu: 0.0, cpu_time: 0, cycle: 0.0, ws: 0, ws_peak: 0, ws_delta: 0, private: 1 << 20, commit: 0, paged: 0, nonpaged: 0, faults: 0,
            faults_delta: 0, prio: 8, handles: 0, threads: 1, user_obj: 0, gdi_obj: 0, io: [0; 6], disk: 0.0, net: 0.0, gpu: 0.0, gpu_engine: String::new(), gpu_dedicated: 0, gpu_shared: 0, npu: 0.0, npu_engine: String::new(),
            npu_dedicated: 0, npu_shared: 0, power: 0.0, power_trend: 0.0, suspended: false, eco: false, hung: false, virt: "", job: None,
        }
    }
    fn data() -> Data {
        let procs = vec![
            p(10, 1, 1, "browser.exe", 1.0), p(11, 10, 2, "browser.exe", 2.0), p(12, 11, 3, "browser.exe", 4.0),
            p(20, 10, 4, "tool.exe", 9.0), p(21, 20, 5, "conhost.exe", 0.5), p(30, 1, 6, "dwm.exe", 3.0), p(40, 1, 7, "Alpha.exe", 0.0),
        ];
        let wins = vec![Win { hwnd: 7, pid: 11, title: "Page".into(), hung: false }];
        Data::new(Snap { procs, wins, ..Default::default() })
    }

    #[test]
    fn processes_are_grouped_like_task_manager() {
        let d = data();
        let kinds: Vec<(u32, usize, u8)> = d.families.iter().map(|f| (f.lead, f.pids.len(), f.kind)).collect();
        assert_eq!(kinds, [(10, 3, 0), (20, 2, 1), (30, 1, 2), (40, 1, 1)]);
        let c = Ctx::new(&d, &[], &[], "");
        let mut t = Table::new(&PROCESSES, "");
        let rows = c.rows(Tp::Processes, &t);
        assert_eq!(rows.iter().map(|r| r.key.clone()).collect::<Vec<_>>(), [Key::Group(0), Key::App(10), Key::Group(1), Key::App(40), Key::App(20), Key::Group(2), Key::App(30)]);
        assert_eq!(c.cell(Tp::Processes, &Key::App(10), "cpu").num, 7.0);
        assert_eq!(c.cell(Tp::Processes, &Key::App(10), "name").text, "browser.exe (3)");
        assert_eq!(c.cell(Tp::Processes, &Key::Group(1), "name").text, "Background processes (2)");
        t.toggle(&Key::App(10));
        t.toggle(&Key::Group(1));
        t.sort_by("cpu");
        let rows = c.rows(Tp::Processes, &t);
        assert_eq!(rows[1..7].iter().map(|r| (r.key.clone(), r.depth)).collect::<Vec<_>>(), [(Key::App(10), 0), (Key::Proc(12), 1), (Key::Proc(11), 1), (Key::Win(7), 2), (Key::Proc(10), 1), (Key::Group(1), 0)]);
        assert_eq!(rows[7].key, Key::Group(2), "the closed group hides its rows");
    }
    #[test]
    fn search_finds_names_and_numbers() {
        let d = data();
        let t = Table::new(&DETAILS, "");
        let find = |f: &str| Ctx::new(&d, &[], &[], f).rows(Tp::Details, &t).len();
        assert_eq!((find("BROWSER"), find("40"), find("zzz"), find("")), (3, 1, 0, 7));
    }
    #[test]
    fn windows_hosts_follow_the_list() {
        let host = |args: &str| {
            let mut x = p(99, 1, 1, "svchost.exe", 0.0);
            x.info = Arc::new(Info { cmdline: format!(r"C:\Windows\system32\svchost.exe {args}"), ..Default::default() });
            is_windows(&x)
        };
        assert!(host("-k DcomLaunch -p") && host("-k DcomLaunch -p -s LSM") && host("-k RPCSS -p") && host("-k netsvcs -p -s Themes"));
        assert!(!host("-k netsvcs -p -s Schedule") && !host("-k netsvcs -p") && !host("-k LocalService -p"));
    }
    #[test]
    fn values_read_like_task_manager() {
        assert_eq!((percent(0.04), percent(12.34), percent(100.0)), ("0%".into(), "12.3%".into(), "100%".into()));
        assert_eq!((megabytes(0.0), megabytes(10.0), megabytes(1234.56 * 1048576.0)), ("0.0 MB".into(), "0.1 MB".into(), "1,234.6 MB".into()));
        assert_eq!((kilobytes(1025), clock(3725), commas(1234567)), ("2 K".into(), "1:02:05".into(), "1,234,567".into()));
        assert_eq!((disk_rate(1.0), net_rate(1e6), net_rate(0.0)), ("0.1 MB/s".into(), "8 Mbps".into(), "0 Mbps".into()));
    }
    #[test]
    fn every_page_has_a_name_column_first() {
        for (tp, ..) in PAGES {
            if let Some(c) = tp.columns() {
                assert_eq!(c[0].id, "name");
                let mut ids: Vec<_> = c.iter().map(|c| c.id).collect();
                ids.sort();
                ids.dedup();
                assert_eq!(ids.len(), c.len());
            }
            assert_eq!(Tp::parse(tp.info().0), Some(tp));
        }
    }
}
