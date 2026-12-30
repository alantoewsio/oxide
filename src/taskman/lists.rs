//! The slower lists: windows, services, users, startup apps and app history.
use super::nt::{self, Key, Raw};
use super::proc::{Version, dos_path};
use crate::gfx::Image;
use crate::shell::Pidl;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Security::*;
use windows::Win32::Storage::Packaging::Appx::*;
use windows::Win32::System::Registry::*;
use windows::Win32::System::RemoteDesktop::*;
use windows::Win32::System::Services::*;
use windows::Win32::System::SystemInformation::*;
use windows::Win32::System::Time::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

// ----- windows -----

#[derive(Clone, Debug)]
pub struct Win {
    pub hwnd: isize,
    pub pid: u32,
    pub title: String,
    pub hung: bool,
}
/// The windows a person would call open: what the taskbar shows.
pub fn windows() -> Vec<Win> {
    unsafe extern "system" fn each(h: HWND, l: LPARAM) -> BOOL {
        unsafe {
            (*(l.0 as *mut Vec<HWND>)).push(h);
        }
        TRUE
    }
    let mut all: Vec<HWND> = vec![];
    let mut v = vec![];
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&mut all as *mut _ as isize));
        for h in all {
            if !IsWindowVisible(h).as_bool() {
                continue;
            }
            let ex = WINDOW_EX_STYLE(GetWindowLongPtrW(h, GWL_EXSTYLE) as u32);
            let owned = GetWindow(h, GW_OWNER).is_ok_and(|o| !o.is_invalid());
            if ex.contains(WS_EX_TOOLWINDOW) || owned && !ex.contains(WS_EX_APPWINDOW) {
                continue;
            }
            let mut t = [0u16; 512];
            // Reads the title the window manager keeps, so a hung window can't block.
            let n = InternalGetWindowText(h, &mut t);
            if n <= 0 {
                continue;
            }
            let mut c = [0u16; 64];
            let cn = GetClassNameW(h, &mut c) as usize;
            let class = String::from_utf16_lossy(&c[..cn]);
            let mut cloak = 0u32;
            let _ = DwmGetWindowAttribute(h, DWMWA_CLOAKED, &mut cloak as *mut _ as _, 4);
            let frame = class == "ApplicationFrameWindow";
            // Windows on other desktops are cloaked by the shell, but still open.
            if class == "Progman" || cloak & 1 != 0 || cloak != 0 && frame {
                continue;
            }
            let mut pid = 0;
            GetWindowThreadProcessId(h, Some(&mut pid));
            if frame {
                // The app itself owns the window inside the frame.
                match FindWindowExW(Some(h), None, w!("Windows.UI.Core.CoreWindow"), None) {
                    Ok(core) => {
                        GetWindowThreadProcessId(core, Some(&mut pid));
                    }
                    Err(_) => continue,
                }
            }
            v.push(Win { hwnd: h.0 as isize, pid, title: String::from_utf16_lossy(&t[..n as usize]), hung: IsHungAppWindow(h).as_bool() });
        }
    }
    v
}

// ----- services -----

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Service {
    pub name: String,
    pub display: String,
    pub pid: u32,
    pub state: u32,
    pub accepts: u32,
    pub group: String,
}
impl Service {
    pub fn status(&self) -> &'static str {
        match self.state {
            1 => "Stopped",
            2 => "Starting",
            3 => "Stopping",
            4 => "Running",
            5 => "Continuing",
            6 => "Pausing",
            7 => "Paused",
            _ => "",
        }
    }
}
/// `groups` keeps each service's group, which only its registry key has.
pub fn services(groups: &mut HashMap<String, String>) -> Vec<Service> {
    let mut v = vec![];
    unsafe {
        let Ok(m) = OpenSCManagerW(None, None, SC_MANAGER_ENUMERATE_SERVICE) else { return v };
        let (mut need, mut n) = (0, 0);
        let mut b = vec![0u64; 1 << 15];
        for _ in 0..4 {
            let bytes = std::slice::from_raw_parts_mut(b.as_mut_ptr() as *mut u8, b.len() * 8);
            let r = EnumServicesStatusExW(m, SC_ENUM_PROCESS_INFO, SERVICE_WIN32, SERVICE_STATE_ALL, Some(bytes), &mut need, &mut n, None, None);
            if r.is_ok() {
                break;
            }
            n = 0;
            b = vec![0u64; b.len() + need as usize / 8 + 1024];
        }
        let list = std::slice::from_raw_parts(b.as_ptr() as *const ENUM_SERVICE_STATUS_PROCESSW, n as usize);
        for s in list {
            let name = s.lpServiceName.to_string().unwrap_or_default();
            let group = groups.entry(name.clone()).or_insert_with(|| group_of(&name)).clone();
            let p = &s.ServiceStatusProcess;
            v.push(Service { display: s.lpDisplayName.to_string().unwrap_or_default(), pid: p.dwProcessId, state: p.dwCurrentState.0, accepts: p.dwControlsAccepted, group, name });
        }
        let _ = CloseServiceHandle(m);
    }
    v
}
fn group_of(name: &str) -> String {
    let img = Key::open(HKEY_LOCAL_MACHINE, &format!(r"SYSTEM\CurrentControlSet\Services\{name}")).and_then(|k| k.text("ImagePath")).unwrap_or_default();
    let low = img.to_lowercase();
    match low.find(" -k ") {
        Some(i) if low.contains("svchost") => img[i + 4..].split_whitespace().next().unwrap_or("").to_string(),
        _ => String::new(),
    }
}

// ----- users -----

#[derive(Clone, Debug, Default)]
pub struct Session {
    pub id: u32,
    pub user: String,
    pub domain: String,
    pub client: String,
    pub station: String,
    pub state: i32,
    /// This is the session Oxide runs in.
    pub own: bool,
}
impl Session {
    #[allow(non_upper_case_globals)]
    pub fn status(&self) -> &'static str {
        match WTS_CONNECTSTATE_CLASS(self.state) {
            WTSDisconnected => "Disconnected",
            WTSShadow => "Shadowing",
            WTSConnected | WTSConnectQuery => "Waiting for user",
            WTSDown | WTSReset => "Disabled",
            WTSInit => "Busy",
            _ => "",
        }
    }
}
pub fn sessions() -> Vec<Session> {
    let mut v = vec![];
    unsafe {
        let mut own = 0;
        let _ = ProcessIdToSessionId(std::process::id(), &mut own);
        let (mut p, mut n) = (std::ptr::null_mut(), 0);
        if WTSEnumerateSessionsW(None, 0, 1, &mut p, &mut n).is_err() {
            return v;
        }
        for s in std::slice::from_raw_parts(p, n as usize) {
            let text = |c: WTS_INFO_CLASS| {
                let (mut b, mut len) = (PWSTR::null(), 0);
                if WTSQuerySessionInformationW(None, s.SessionId, c, &mut b, &mut len).is_err() || b.is_null() {
                    return String::new();
                }
                let t = b.to_string().unwrap_or_default();
                WTSFreeMemory(b.0 as _);
                t
            };
            let user = text(WTSUserName);
            if user.is_empty() {
                continue;
            }
            v.push(Session { id: s.SessionId, user, domain: text(WTSDomainName), client: text(WTSClientName), station: s.pWinStationName.to_string().unwrap_or_default(), state: s.State.0, own: s.SessionId == own });
        }
        WTSFreeMemory(p as _);
    }
    v
}

// ----- startup apps -----

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Source {
    Registry,
    Folder,
    /// A packaged app's startup task: its key under the user's app data.
    Task,
}
#[derive(Clone)]
pub struct Startup {
    pub name: String,
    pub publisher: String,
    pub command: String,
    pub path: String,
    pub source: Source,
    pub enabled: bool,
    /// Set by policy, so it can't be changed here.
    pub locked: bool,
    pub icon: Option<Arc<Image>>,
    pub disabled_at: Option<u64>,
    /// Where Windows keeps whether it is enabled.
    pub machine: bool,
    pub key: String,
    pub value: String,
    pub use_: Option<Measured>,
}
/// What an app did at the last start of Windows.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Measured {
    pub disk: u64,
    /// Milliseconds.
    pub cpu: u64,
    pub children: Vec<(String, u64, u64)>,
}
impl Startup {
    pub fn impact(&self) -> &'static str {
        match &self.use_ {
            _ if !self.enabled => "None",
            None => "Not measured",
            Some(m) => impact(m.disk, m.cpu),
        }
    }
}
/// Microsoft's published limits: 1 s or 3 MB is high, 300 ms or 300 KB medium.
fn impact(disk: u64, cpu: u64) -> &'static str {
    match () {
        _ if cpu > 1000 || disk > 3 << 20 => "High",
        _ if cpu >= 300 || disk >= 300 << 10 => "Medium",
        _ => "Low",
    }
}
const APPROVED: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved";
const TASKS: &str = r"Software\Classes\Local Settings\Software\Microsoft\Windows\CurrentVersion\AppModel\SystemAppData";

/// Runs on a worker with COM started: it reads icons and shortcuts.
pub fn startup() -> Vec<Startup> {
    let mut v = vec![];
    let measured = measurements();
    let approved = |machine: bool, sub: &str, name: &str| {
        let root = if machine { HKEY_LOCAL_MACHINE } else { HKEY_CURRENT_USER };
        let d = Key::open(root, &format!(r"{APPROVED}\{sub}")).and_then(|k| k.data(name)).unwrap_or_default();
        let r = Raw(&d);
        let off = r.u8(0) & 1 != 0;
        (!off, Some(r.u64(4)).filter(|t| off && *t != 0))
    };
    let mut add = |name: String, command: String, source: Source, machine: bool, sub: &str, value: String| {
        let path = program(&command);
        let (enabled, disabled_at) = approved(machine, sub, &value);
        let ver = Version::open(&path);
        let title = ver.as_ref().map(|v| v.get("FileDescription")).filter(|t| !t.is_empty()).unwrap_or(name);
        let use_ = measured.iter().find(|m| m.0.eq_ignore_ascii_case(&path)).map(|m| m.1.clone());
        v.push(Startup {
            name: title,
            publisher: ver.map(|v| v.get("CompanyName")).unwrap_or_default(),
            icon: Pidl::parse(&path).ok().and_then(|p| p.small_icon()).map(Arc::new),
            command,
            path,
            source,
            enabled,
            locked: false,
            disabled_at,
            machine,
            key: format!(r"{APPROVED}\{sub}"),
            value,
            use_,
        });
    };
    for (machine, key, sub) in [
        (false, r"Software\Microsoft\Windows\CurrentVersion\Run", "Run"),
        (true, r"SOFTWARE\Microsoft\Windows\CurrentVersion\Run", "Run"),
        (true, r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Run", "Run32"),
    ] {
        let Some(k) = Key::open(if machine { HKEY_LOCAL_MACHINE } else { HKEY_CURRENT_USER }, key) else { continue };
        for n in k.names() {
            let c = crate::shell::expand(&k.text(&n).unwrap_or_default());
            if !n.is_empty() && !c.is_empty() {
                add(n.clone(), c, Source::Registry, machine, sub, n);
            }
        }
    }
    for (machine, var) in [(false, "APPDATA"), (true, "ProgramData")] {
        let dir = std::path::Path::new(&std::env::var(var).unwrap_or_default()).join(r"Microsoft\Windows\Start Menu\Programs\Startup");
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let file = e.file_name().to_string_lossy().into_owned();
            if file.eq_ignore_ascii_case("desktop.ini") {
                continue;
            }
            let p = e.path();
            let target = shortcut(&p).unwrap_or_else(|| format!("\"{}\"", p.display()));
            let stem = p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| file.clone());
            add(stem, target, Source::Folder, machine, "StartupFolder", file);
        }
    }
    for fam in Key::open(HKEY_CURRENT_USER, TASKS).map(|k| k.keys()).unwrap_or_default() {
        let base = format!(r"{TASKS}\{fam}");
        for task in Key::open(HKEY_CURRENT_USER, &base).map(|k| k.keys()).unwrap_or_default() {
            let key = format!(r"{base}\{task}");
            let Some(k) = Key::open(HKEY_CURRENT_USER, &key) else { continue };
            // 0 off, 1 off by the user, 2 on, 3 off by policy, 4 on by policy.
            let Some(state) = k.num("State") else { continue };
            let Some((title, publisher, icon, aumid)) = app_of_family(&fam) else { continue };
            v.push(Startup {
                name: title,
                publisher,
                command: String::new(),
                path: aumid,
                source: Source::Task,
                enabled: state == 2 || state == 4,
                locked: state > 2,
                icon,
                disabled_at: k.num("LastDisabledTime").filter(|t| *t != 0).map(|t| (t + 11644473600) * 10_000_000),
                machine: false,
                key,
                value: "State".into(),
                use_: None,
            });
        }
    }
    v
}
/// Turns a startup app on or off, the way Windows records it.
pub fn set_startup(s: &Startup, on: bool) -> Result<()> {
    let root = if s.machine { HKEY_LOCAL_MACHINE } else { HKEY_CURRENT_USER };
    if s.source == Source::Task {
        return nt::write_dword(root, &s.key, &s.value, if on { 2 } else { 1 });
    }
    nt::write_binary(root, &s.key, &s.value, &approval(on, now()))
}
fn approval(on: bool, time: u64) -> [u8; 12] {
    let mut b = [0u8; 12];
    b[0] = if on { 2 } else { 3 };
    if !on {
        b[4..].copy_from_slice(&time.to_le_bytes());
    }
    b
}
/// The program in a command line: quoted, or the shortest path that exists.
pub fn program(cmd: &str) -> String {
    let c = cmd.trim();
    if let Some(r) = c.strip_prefix('"') {
        return r.split('"').next().unwrap_or("").to_string();
    }
    let ends = c.char_indices().filter(|(_, ch)| *ch == ' ').map(|(i, _)| i).chain([c.len()]);
    for i in ends {
        for p in [c[..i].to_string(), format!("{}.exe", &c[..i])] {
            if std::path::Path::new(&p).is_file() {
                return p;
            }
        }
    }
    c.split(' ').next().unwrap_or("").to_string()
}
fn shortcut(p: &std::path::Path) -> Option<String> {
    use windows::Win32::System::Com::*;
    use windows::Win32::UI::Shell::*;
    if !p.extension().is_some_and(|e| e.eq_ignore_ascii_case("lnk")) {
        return None;
    }
    unsafe {
        let l: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        l.cast::<IPersistFile>().ok()?.Load(&HSTRING::from(p.as_os_str()), STGM_READ).ok()?;
        let (mut t, mut a) = ([0u16; 1024], [0u16; 2048]);
        l.GetPath(&mut t, std::ptr::null_mut(), SLGP_UNCPRIORITY.0 as u32).ok()?;
        let _ = l.GetArguments(&mut a);
        let t = nt::from_wide(&t);
        (!t.is_empty()).then(|| format!("\"{t}\" {}", nt::from_wide(&a)).trim().to_string())
    }
}
/// Title, publisher, icon and app ID of an installed package's first app.
fn app_of_family(fam: &str) -> Option<(String, String, Option<Arc<Image>>, String)> {
    unsafe {
        let f = HSTRING::from(fam);
        let (mut n, mut len) = (0, 0);
        let _ = GetPackagesByPackageFamily(&f, &mut n, None, &mut len, None);
        if n == 0 {
            return None;
        }
        let (mut names, mut b) = (vec![PWSTR::null(); n as usize], vec![0u16; len as usize]);
        if GetPackagesByPackageFamily(&f, &mut n, Some(names.as_mut_ptr()), &mut len, Some(PWSTR(b.as_mut_ptr()))) != ERROR_SUCCESS {
            return None;
        }
        let full = names.first()?.to_string().ok()?;
        let (title, icon, aumid) = packaged(&full)?;
        Some((title, manifest_text(&full, "PublisherDisplayName").unwrap_or_default(), icon, aumid))
    }
}
/// A text from a package's manifest, such as `PublisherDisplayName`.
fn manifest_text(full: &str, tag: &str) -> Option<String> {
    let f = HSTRING::from(full);
    let (mut n, mut b) = (520u32, [0u16; 520]);
    if unsafe { GetPackagePathByFullName(&f, &mut n, Some(PWSTR(b.as_mut_ptr()))) } != ERROR_SUCCESS {
        return None;
    }
    let x = std::fs::read_to_string(std::path::Path::new(&nt::from_wide(&b)).join("AppxManifest.xml")).ok()?;
    let t = x.split_once(&format!("<{tag}>"))?.1.split('<').next()?.trim().replace("&amp;", "&");
    let Some(res) = t.strip_prefix("ms-resource:") else { return (!t.is_empty()).then_some(t) };
    // The text is in the package's resources, under its own name.
    let name = full.split('_').next()?;
    let path = if res.starts_with("//") { res.to_string() } else if res.contains('/') { format!("//{name}/{}", res.trim_start_matches('/')) } else { format!("//{name}/Resources/{res}") };
    let mut out = [0u16; 512];
    unsafe { windows::Win32::UI::Shell::SHLoadIndirectString(&HSTRING::from(format!("@{{{full}?ms-resource:{path}}}")), &mut out, None) }.ok()?;
    Some(nt::from_wide(&out)).filter(|t| !t.is_empty())
}
fn packaged(full: &str) -> Option<(String, Option<Arc<Image>>, String)> {
    unsafe {
        let mut r = std::ptr::null_mut();
        if OpenPackageInfoByFullName(&HSTRING::from(full), None, &mut r) != ERROR_SUCCESS {
            return None;
        }
        let (mut n, mut c) = (0, 0);
        let _ = GetPackageApplicationIds(r, &mut n, None, Some(&mut c));
        let mut b = vec![0u64; n as usize / 8 + 1];
        let ok = GetPackageApplicationIds(r, &mut n, Some(b.as_mut_ptr() as _), Some(&mut c)) == ERROR_SUCCESS;
        let ids: Vec<String> = if ok { std::slice::from_raw_parts(b.as_ptr() as *const PWSTR, c as usize).iter().filter_map(|p| p.to_string().ok()).collect() } else { vec![] };
        let _ = ClosePackageInfo(r);
        // The first of its apps that Start lists.
        ids.into_iter().find_map(|id| {
            let p = Pidl::parse(&format!("shell:AppsFolder\\{id}")).ok()?;
            // Parts of Windows have a stand-in app with a name nobody should see.
            let title = id.ends_with("!PackageMetadata").then(|| manifest_text(full, "DisplayName")).flatten();
            Some((title.unwrap_or_else(|| p.title()), p.small_icon().map(Arc::new), id))
        })
    }
}

/// Windows' own record of the last starts; only administrators may read it.
fn measurements() -> Vec<(String, Measured)> {
    let dir = crate::shell::expand(r"%SystemRoot%\System32\WDI\LogFiles\StartupInfo");
    let newest = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().to_lowercase().ends_with(".xml"))
        .max_by_key(|e| e.metadata().and_then(|m| m.modified()).ok());
    newest.and_then(|e| std::fs::read(e.path()).ok()).map(|b| parse_measurements(&if b.starts_with(&[0xff, 0xfe]) { nt::wide(&b[2..]) } else { String::from_utf8_lossy(&b).into_owned() })).unwrap_or_default()
}
fn parse_measurements(x: &str) -> Vec<(String, Measured)> {
    let attr = |s: &str, k: &str| s.split_once(&format!("{k}=\"")).and_then(|r| r.1.split('"').next()).unwrap_or("").replace("&amp;", "&");
    let tag = |s: &str, k: &str| s.split_once(&format!("<{k}")).and_then(|r| r.1.split_once('>')).and_then(|r| r.1.split('<').next()).and_then(|t| t.trim().parse::<u64>().ok()).unwrap_or(0);
    let all: Vec<(String, u64, u64, u64, u64)> =
        x.split("<Process ").skip(1).map(|s| (attr(s, "Name"), attr(s, "PID").parse().unwrap_or(0), tag(s, "ParentPID"), tag(s, "DiskUsage"), tag(s, "CpuUsage") / 1000)).collect();
    all.iter()
        .map(|p| {
            // Programs it started count towards it.
            let mut from = vec![p.1];
            let mut kids: Vec<(String, u64, u64)> = vec![];
            let mut seen = HashSet::from([p.1]);
            while let Some(id) = from.pop() {
                for c in all.iter().filter(|c| c.2 == id) {
                    if seen.insert(c.1) {
                        from.push(c.1);
                        kids.push((c.0.clone(), c.3, c.4));
                    }
                }
            }
            let disk = p.3 + kids.iter().map(|k| k.1).sum::<u64>();
            let cpu = p.4 + kids.iter().map(|k| k.2).sum::<u64>();
            (p.0.clone(), Measured { disk, cpu, children: kids })
        })
        .collect()
}
/// Seconds the firmware took at the last start.
pub fn bios_time() -> Option<f64> {
    let k = Key::open(HKEY_LOCAL_MACHINE, r"SYSTEM\CurrentControlSet\Control\Session Manager\Power")?;
    k.num("FwPOSTTime").filter(|t| *t > 0).map(|t| t as f64 / 1000.0)
}

// ----- app history -----

#[derive(Clone, Default)]
pub struct AppUse {
    pub name: String,
    /// Path, or app ID of a packaged app.
    pub path: String,
    pub packaged: bool,
    pub icon: Option<Arc<Image>>,
    /// Seconds.
    pub cpu: f64,
    pub metered: u64,
    pub unmetered: u64,
    pub notifications: u64,
    pub down: u64,
    pub up: u64,
}
impl AppUse {
    pub fn network(&self) -> u64 {
        self.metered + self.unmetered
    }
}
pub fn now() -> u64 {
    let f = unsafe { GetSystemTimeAsFileTime() };
    (f.dwHighDateTime as u64) << 32 | f.dwLowDateTime as u64
}
pub fn system_time(t: u64) -> SYSTEMTIME {
    let f = FILETIME { dwLowDateTime: t as u32, dwHighDateTime: (t >> 32) as u32 };
    let mut s = SYSTEMTIME::default();
    unsafe {
        let _ = FileTimeToSystemTime(&f, &mut s);
    }
    s
}
fn own_sid() -> Vec<u8> {
    use windows::Win32::System::Threading::*;
    unsafe {
        let mut t = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut t).is_err() {
            return vec![];
        }
        let (mut b, mut n) = ([0u64; 32], 0);
        let r = GetTokenInformation(t, TokenUser, Some(b.as_mut_ptr() as _), 256, &mut n);
        let _ = CloseHandle(t);
        if r.is_err() {
            return vec![];
        }
        let sid = (*(b.as_ptr() as *const TOKEN_USER)).User.Sid;
        std::slice::from_raw_parts(sid.0 as *const u8, GetLengthSid(sid) as usize).to_vec()
    }
}

/// Use of the PC by each app since `from`, for the signed-in user. Takes a few
/// seconds and needs COM, so it runs on a thread of its own.
pub fn history(from: u64, hz: f64) -> Vec<AppUse> {
    let (a, b) = (system_time(from), system_time(now()));
    let me = own_sid();
    let mut m: HashMap<(u32, String), AppUse> = HashMap::new();
    for kind in 0..3 {
        let mut set = std::ptr::null_mut();
        let r = unsafe { nt::SruQueryStats(kind, &a, &b, 1, &mut set) };
        if r != 0 || set.is_null() {
            crate::session::log(&format!("app history {kind}: error {r}"));
            continue;
        }
        unsafe {
            let s = &*set;
            let recs = if s.records.is_null() { &[] } else { std::slice::from_raw_parts(s.records, s.count as usize) };
            for r in recs {
                let sid = if r.sid.is_null() { &[][..] } else { std::slice::from_raw_parts(r.sid, r.sid_len as usize) };
                if r.app.is_null() || (!me.is_empty() && sid != me.as_slice()) {
                    continue;
                }
                let f = if r.fields.is_null() { &[] } else { std::slice::from_raw_parts(r.fields, r.count as usize) };
                let val = |id: u16| f.iter().find(|x| x.id == id).map_or(0, |x| x.value);
                let u = m.entry((r.app_kind, r.app.to_string().unwrap_or_default().to_lowercase())).or_default();
                match kind {
                    0 => {
                        let (up, down) = (val(3), val(4));
                        u.up += up;
                        u.down += down;
                        *if val(2) & 1 != 0 { &mut u.metered } else { &mut u.unmetered } += up + down;
                    }
                    1 => u.cpu += (val(0) + val(1)) as f64 / hz,
                    _ => u.notifications += val(1),
                }
            }
            nt::SruFreeRecordSet(set);
        }
    }
    // Records name files and package versions; the page lists apps.
    let mut out: HashMap<String, AppUse> = HashMap::new();
    for ((kind, app), u) in m {
        let (id, make): (String, AppUse) = match kind {
            2 => match packaged_family(&app) {
                Some((t, icon, aumid)) => (aumid.to_lowercase(), AppUse { name: t, icon, path: aumid, packaged: true, ..Default::default() }),
                None => ("uninstalled".into(), AppUse { name: "Uninstalled processes".into(), ..Default::default() }),
            },
            0 if app.contains('\\') => {
                let p = dos_path(&app.replacen("\\device\\", "\\Device\\", 1));
                if p.starts_with(r"\Device\Mup") || p.starts_with(r"\Device\mup") {
                    ("remote".into(), AppUse { name: "Remote processes".into(), ..Default::default() })
                } else if !std::path::Path::new(&p).is_file() {
                    ("uninstalled".into(), AppUse { name: "Uninstalled processes".into(), ..Default::default() })
                } else {
                    (p.to_lowercase(), AppUse { path: p, ..Default::default() })
                }
            }
            _ => ("system".into(), AppUse { name: "System".into(), ..Default::default() }),
        };
        let e = out.entry(id).or_insert(make);
        e.cpu += u.cpu;
        e.metered += u.metered;
        e.unmetered += u.unmetered;
        e.notifications += u.notifications;
        e.down += u.down;
        e.up += u.up;
    }
    let mut v: Vec<AppUse> = out.into_values().collect();
    for u in v.iter_mut().filter(|u| u.name.is_empty()) {
        let file = std::path::Path::new(&u.path).file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
        u.name = Version::open(&u.path).map(|v| v.get("FileDescription")).filter(|t| !t.is_empty()).unwrap_or(file);
        u.icon = Pidl::parse(&u.path).ok().and_then(|p| p.small_icon()).map(Arc::new);
    }
    v
}
/// An app by full package name; an older version of an installed app counts
/// as that app.
fn packaged_family(full: &str) -> Option<(String, Option<Arc<Image>>, String)> {
    packaged(full).or_else(|| {
        let mut p = full.split('_');
        let (name, publisher) = (p.next()?, full.rsplit('_').next()?);
        app_of_family(&format!("{name}_{publisher}")).map(|a| (a.0, a.2, a.3))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn commands_give_their_program() {
        assert_eq!(program(r#""C:\Program Files\a b\c.exe" --x "y""#), r"C:\Program Files\a b\c.exe");
        let sys = std::env::var("SystemRoot").unwrap();
        assert_eq!(program(&format!(r"{sys}\system32\cmd.exe /c x")), format!(r"{sys}\system32\cmd.exe"));
        assert_eq!(program("nothere.exe -q"), "nothere.exe");
    }
    #[test]
    fn startup_records() {
        assert_eq!(approval(true, 5), [2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(approval(false, 0x0102)[..6], [3, 0, 0, 0, 2, 1]);
        assert_eq!((impact(0, 0), impact(300 << 10, 0), impact(0, 1001)), ("Low", "Medium", "High"));
        let x = r#"<StartupData><Process Name="C:\a.exe" PID="4"><CommandLine>x</CommandLine><DiskUsage Units="bytes">100</DiskUsage><CpuUsage Units="us">5000</CpuUsage><ParentPID>1</ParentPID></Process><Process Name="C:\b.exe" PID="5"><DiskUsage Units="bytes">50</DiskUsage><CpuUsage Units="us">2000</CpuUsage><ParentPID>4</ParentPID></Process></StartupData>"#;
        let m = parse_measurements(x);
        assert_eq!(m[0], (r"C:\a.exe".into(), Measured { disk: 150, cpu: 7, children: vec![(r"C:\b.exe".into(), 50, 2)] }));
    }
    #[test]
    fn reads_lists() {
        unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_APARTMENTTHREADED);
        }
        let mut g = HashMap::new();
        let s = services(&mut g);
        assert!(s.iter().any(|s| s.name.eq_ignore_ascii_case("RpcSs") && s.pid != 0 && s.status() == "Running" && s.group.eq_ignore_ascii_case("rpcss")));
        let u = sessions();
        assert!(u.iter().any(|u| u.own));
        let st = startup();
        println!("{} services, {} sessions, {} windows, bios {:?}", s.len(), u.len(), windows().len(), bios_time());
        println!("startup: {:?}", st.iter().map(|s| (s.source, s.enabled, s.impact(), s.icon.is_some(), !s.publisher.is_empty())).collect::<Vec<_>>());
        let h = history(now() - 2 * 864_000_000_000, 4.3e9);
        println!("history: {} apps, {} packaged, {} with icons", h.len(), h.iter().filter(|h| h.packaged).count(), h.iter().filter(|h| h.icon.is_some()).count());
        assert!(!h.is_empty());
    }
}
