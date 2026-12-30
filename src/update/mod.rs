//! Updates: asks GitHub for the newest release, shares the answer between
//! Oxide's windows, and installs it with the release's own installer.
//!
//! The network is Windows' own curl.exe, as for the PowerShell page. The
//! windows, each a process, share `updates\latest.json` in the data folder.
//!
//! Installing: a copy of this program (the helper) starts the installer but
//! holds it at its first instruction, so Oxide knows that it can run. Then
//! every window closes, the helper lets the installer go on, waits for it,
//! and starts Oxide again, the old one if the installer failed.
pub mod notes;
pub mod page;

use crate::settings as cfg;
use crate::shell::data_dir;
use crate::term::pwsh::newer;
use crate::window::App;
use serde_json::{Value, json};
use std::io::{BufRead, Read};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime};
use windows::Win32::Foundation::*;
use windows::Win32::Globalization::*;
use windows::Win32::Security::Cryptography::*;
use windows::Win32::System::Threading::*;
use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const PROJECT: &str = "https://github.com/alantoewsio/oxide";
const ASSETS: &str = "https://github.com/alantoewsio/oxide/releases/download/";
const LATEST: &str = "https://api.github.com/repos/alantoewsio/oxide/releases/latest";
const NO_WINDOW: u32 = 0x0800_0000;
const HOUR: u64 = 3600;

/// For tests: another address to ask instead of GitHub.
fn test_url() -> Option<String> {
    std::env::var("OXIDE_UPDATE_URL").ok().filter(|u| !u.is_empty())
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Release {
    pub version: String,
    pub title: String,
    pub notes: String,
    /// The release's page on GitHub.
    pub page: String,
    /// When it was published, as GitHub writes it.
    pub date: String,
    pub url: String,
    pub size: u64,
    /// SHA-256 of the installer, in lower case.
    pub sha: String,
}
impl Release {
    /// Reads GitHub's answer. None for one without a version.
    fn read(v: &Value) -> Option<Release> {
        let s = |v: &Value| v.as_str().unwrap_or("").to_string();
        let version = v["tag_name"].as_str()?.trim_start_matches(['v', 'V']).to_string();
        // It becomes part of file names.
        if version.is_empty() || !version.bytes().all(|b| b.is_ascii_alphanumeric() || b".-+".contains(&b)) || v["draft"] == true || v["prerelease"] == true {
            return None;
        }
        let asset = v["assets"].as_array().and_then(|a| a.iter().find(|a| a["name"].as_str().is_some_and(|n| n.ends_with("-setup.exe")))).cloned().unwrap_or_default();
        let title = Some(s(&v["name"])).filter(|t| !t.trim().is_empty()).unwrap_or_else(|| format!("Oxide {version}"));
        Some(Release {
            title,
            notes: s(&v["body"]),
            page: s(&v["html_url"]),
            date: s(&v["published_at"]),
            url: s(&asset["browser_download_url"]),
            size: asset["size"].as_u64().unwrap_or(0),
            sha: s(&asset["digest"]).strip_prefix("sha256:").unwrap_or("").to_ascii_lowercase(),
            version,
        })
    }
    pub fn day(&self) -> Option<String> {
        let n: Vec<u16> = self.date.get(..10)?.split('-').filter_map(|p| p.parse().ok()).collect();
        let [y, m, d] = n[..] else { return None };
        let t = SYSTEMTIME { wYear: y, wMonth: m, wDay: d, ..Default::default() };
        date_text(&t, DATE_LONGDATE)
    }
}

// ----- what the windows share -----

fn dir() -> PathBuf {
    let d = data_dir().join("updates");
    let _ = std::fs::create_dir_all(&d);
    d
}
fn now() -> u64 {
    SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}
/// The last answer: when it came, and the release, if there is one.
fn last() -> (u64, Option<Release>) {
    let v: Value = std::fs::read(dir().join("latest.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    let s = |k: &str| v[k].as_str().unwrap_or("").to_string();
    let r = Release { version: s("version"), title: s("title"), notes: s("notes"), page: s("page"), date: s("date"), url: s("url"), size: v["size"].as_u64().unwrap_or(0), sha: s("sha") };
    (v["checked"].as_u64().unwrap_or(0), Some(r).filter(|r| !r.version.is_empty()))
}
fn remember(r: Option<&Release>) {
    let mut v = json!({ "checked": now() });
    if let Some(r) = r {
        v = json!({ "checked": now(), "version": r.version, "title": r.title, "notes": r.notes, "page": r.page, "date": r.date, "url": r.url, "size": r.size, "sha": r.sha });
    }
    crate::session::write_aside(&dir().join("latest.json"), v.to_string());
}
/// A release newer than this program.
pub fn available() -> Option<Release> {
    last().1.filter(|r| newer(&r.version, VERSION))
}
fn closed_file() -> PathBuf {
    dir().join("closed.txt")
}
/// The release the tab is shown for: not one that was skipped, nor one whose
/// tab was closed since Oxide started.
pub fn shown() -> Option<Release> {
    let r = available()?;
    let closed = std::fs::read_to_string(closed_file()).is_ok_and(|c| c.trim() == r.version);
    (!closed && !cfg::is(cfg::UPDATE_SKIP, &r.version)).then_some(r)
}
/// The windows tell each other that something here changed.
pub fn message() -> u32 {
    unsafe { RegisterWindowMessageW(w!("Oxide.Update")) }
}
fn tell_all() {
    for h in cfg::windows() {
        unsafe {
            let _ = PostMessageW(Some(h), message(), WPARAM(0), LPARAM(0));
        }
    }
}
/// The tab goes away in every window, until Oxide starts again.
pub fn close() {
    if let Some(r) = available() {
        crate::session::write_aside(&closed_file(), &r.version);
    }
    tell_all();
}
/// The tab doesn't come back before there is a newer release.
pub fn skip() {
    if let Some(r) = available() {
        cfg::set(cfg::UPDATE_SKIP, &r.version);
    }
    tell_all();
}
/// The tab may show again, though it was closed or its version skipped.
pub fn bring_back() {
    let _ = std::fs::remove_file(closed_file());
    if !cfg::is(cfg::UPDATE_SKIP, "") {
        cfg::set(cfg::UPDATE_SKIP, "");
    }
    tell_all();
}
/// Oxide starts with no other window open.
pub fn fresh_start() {
    let _ = std::fs::remove_file(closed_file());
    // Installers and helpers of earlier updates. One may still be at work.
    for e in std::fs::read_dir(dir()).into_iter().flatten().flatten() {
        if e.path().extension().is_some_and(|x| x == "exe" || x == "part") {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

// ----- asking -----

static CHECKING: AtomicBool = AtomicBool::new(false);
static FAILED: Mutex<Option<String>> = Mutex::new(None);

/// The installer puts its uninstaller beside the program.
pub fn installed() -> bool {
    std::env::current_exe().is_ok_and(|e| e.with_file_name("unins000.exe").is_file())
}
fn automatic() -> bool {
    cfg::on(cfg::UPDATE_AUTO) && (installed() || std::env::var_os("OXIDE_UPDATE_CHECK").is_some_and(|v| v == "1"))
}
/// Whether to ask by itself. A launch does unless the answer is less than an
/// hour old, and a running window once a day. After a failure an hour passes.
fn due(launch: bool, now: u64, checked: u64, tried: u64) -> bool {
    // A time ahead of the clock says nothing.
    let age = |t: u64| if t > now { u64::MAX } else { now - t };
    age(checked) >= if launch { HOUR } else { 24 * HOUR } && age(tried) >= if launch { 60 } else { HOUR }
}
/// Called when a window opens and every few minutes after.
pub fn maybe_check(launch: bool) {
    let mark = dir().join("tried.txt");
    let tried = std::fs::read_to_string(&mark).ok().and_then(|s| s.trim().parse().ok()).unwrap_or(0);
    if automatic() && due(launch, now(), last().0, tried) {
        // Other windows see that this one is asking.
        crate::session::write_aside(&mark, now().to_string());
        check(false);
    }
}
/// "Check now": says what went wrong, and brings back a tab that was closed
/// or a version that was skipped.
pub fn check_now() {
    check(true);
}
fn check(by_hand: bool) {
    if CHECKING.swap(true, Ordering::SeqCst) {
        return;
    }
    let _ = std::thread::Builder::new().name("oxide-update".into()).spawn(move || {
        let r = ask();
        let mut failed = None;
        match &r {
            Ok(r) => {
                remember(r.as_ref());
                if by_hand && r.is_some() {
                    bring_back();
                }
            }
            Err(e) if by_hand => failed = Some(e.clone()),
            Err(e) => crate::session::log(&format!("looking for updates: {e}")),
        }
        if let Ok(mut f) = FAILED.lock() {
            *f = failed;
        }
        CHECKING.store(false, Ordering::SeqCst);
        tell_all();
    });
    tell_all();
}
fn curl() -> Command {
    let mut c = Command::new(crate::shell::expand(r"%SystemRoot%\System32\curl.exe"));
    c.creation_flags(NO_WINDOW).stdin(Stdio::null()).args(["-s", "-L", "-H", "User-Agent: Oxide"]);
    if test_url().is_none() {
        c.args(["--proto", "=https"]);
    }
    c
}
fn ask() -> std::result::Result<Option<Release>, String> {
    let url = test_url().unwrap_or_else(|| LATEST.into());
    let out = curl().args(["--max-time", "20", "-H", "Accept: application/vnd.github+json", "-w", "\n%{http_code}", &url]).output().map_err(|e| e.to_string())?;
    let text = String::from_utf8_lossy(&out.stdout);
    let (body, code) = text.rsplit_once('\n').unwrap_or(("", &text));
    match code.trim() {
        "200" => {}
        "404" => return Ok(None),
        "403" | "429" => return Err("GitHub answers no more questions from this network for now. Try again in an hour.".into()),
        "000" | "" => return Err("Couldn't reach GitHub. Check your internet connection.".into()),
        c => return Err(format!("GitHub answered with error {c}.")),
    }
    let v: Value = serde_json::from_str(body).map_err(|_| "GitHub's answer couldn't be read.".to_string())?;
    Release::read(&v).map(Some).ok_or_else(|| "GitHub's answer had no version in it.".into())
}

/// For the About page: a line on where things stand, and one below it.
pub fn status() -> (String, String) {
    let (checked, _) = last();
    let when = if checked == 0 { "Not checked yet".to_string() } else { format!("Last checked: {}", when(checked)) };
    if CHECKING.load(Ordering::SeqCst) {
        return ("Checking for updates...".into(), when);
    }
    if let Some(e) = FAILED.lock().ok().and_then(|f| f.clone()) {
        return ("Couldn't check for updates".into(), e);
    }
    let head = match available() {
        Some(r) => format!("Oxide {} is available", r.version),
        None if checked == 0 => "Updates".into(),
        None => "Oxide is up to date".into(),
    };
    (head, when)
}
fn date_text(t: &SYSTEMTIME, how: ENUM_DATE_FORMATS_FLAGS) -> Option<String> {
    let mut b = [0u16; 128];
    let n = unsafe { GetDateFormatEx(PCWSTR::null(), how, Some(t), None, Some(&mut b), None) };
    (n > 1).then(|| String::from_utf16_lossy(&b[..n as usize - 1]))
}
/// A moment in local time, as Windows writes it.
fn when(unix: u64) -> String {
    let f = (unix + 11_644_473_600) * 10_000_000;
    let f = FILETIME { dwLowDateTime: f as u32, dwHighDateTime: (f >> 32) as u32 };
    let (mut utc, mut t) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    let mut b = [0u16; 64];
    unsafe {
        let _ = FileTimeToSystemTime(&f, &mut utc);
        let _ = SystemTimeToTzSpecificLocalTime(None, &utc, &mut t);
        let n = GetTimeFormatEx(PCWSTR::null(), TIME_NOSECONDS, Some(&t), None, Some(&mut b)).max(1);
        format!("{}, {}", date_text(&t, DATE_SHORTDATE).unwrap_or_default(), String::from_utf16_lossy(&b[..n as usize - 1]))
    }
}

// ----- downloading -----

/// A download by curl. Its progress is the size of the file so far.
pub struct Download {
    child: std::process::Child,
    part: PathBuf,
    release: Release,
}
impl Download {
    pub fn start(r: &Release) -> std::result::Result<Download, String> {
        if r.url.is_empty() {
            return Err("This release has no installer.".into());
        }
        if test_url().is_none() && !r.url.starts_with(ASSETS) {
            return Err("The installer isn't on Oxide's own page, so Oxide won't download it.".into());
        }
        if r.sha.len() != 64 {
            return Err("GitHub gave no checksum for the installer, so it can't be verified.".into());
        }
        let part = dir().join(format!("oxide-{}-{}.part", r.version, std::process::id()));
        let _ = std::fs::remove_file(&part);
        let child = curl()
            .args(["-f", "--connect-timeout", "20", "--speed-limit", "1", "--speed-time", "60", "-o"])
            .arg(&part)
            .arg(&r.url)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| e.to_string())?;
        Ok(Download { child, part, release: r.clone() })
    }
    /// 0 to 1.
    pub fn progress(&self) -> f32 {
        let n = std::fs::metadata(&self.part).map_or(0, |m| m.len());
        (n as f64 / self.release.size.max(1) as f64).clamp(0.0, 1.0) as f32
    }
    /// Once done: the verified installer, or what went wrong.
    pub fn finished(&mut self) -> Option<std::result::Result<PathBuf, String>> {
        let status = match self.child.try_wait() {
            Ok(None) => return None,
            Ok(Some(s)) => s,
            Err(e) => return Some(Err(e.to_string())),
        };
        if !status.success() {
            return Some(Err(format!("The download didn't finish (curl error {}).", status.code().unwrap_or(-1))));
        }
        let b = match std::fs::read(&self.part) {
            Ok(b) => b,
            Err(e) => return Some(Err(e.to_string())),
        };
        if sha256(&b).as_deref() != Some(&self.release.sha) {
            return Some(Err("The downloaded installer doesn't match the checksum on GitHub, so Oxide won't run it.".into()));
        }
        let to = dir().join(format!("oxide-{}-setup-{}.exe", self.release.version, std::process::id()));
        Some(std::fs::rename(&self.part, &to).map(|_| to).map_err(|e| e.to_string()))
    }
}
impl Drop for Download {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_file(&self.part);
    }
}
fn sha256(b: &[u8]) -> Option<String> {
    let mut h = [0u8; 32];
    unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, b, &mut h) }.ok().ok()?;
    Some(h.iter().map(|b| format!("{b:02x}")).collect())
}

// ----- installing -----

/// The version that `setup` was downloaded for has been verified. Starts the
/// installer, which then waits until every Oxide process has gone.
pub fn install(setup: &Path) -> std::result::Result<(), String> {
    // Between the download and now the file could have been swapped.
    let sha = std::fs::read(setup).ok().and_then(|b| sha256(&b));
    if sha.is_none() || sha != available().map(|r| r.sha) {
        return Err("The downloaded installer has changed, so Oxide won't run it.".into());
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let helper = dir().join(format!("oxide-update-{}.exe", std::process::id()));
    std::fs::copy(&exe, &helper).map_err(|e| e.to_string())?;
    let mut pids: Vec<u32> = cfg::windows()
        .into_iter()
        .map(|h| {
            let mut p = 0;
            unsafe { GetWindowThreadProcessId(h, Some(&mut p)) };
            p
        })
        .collect();
    pids.push(std::process::id());
    let mut c = Command::new(&helper);
    c.arg(HELPER).arg(setup).arg(&exe).args(pids.iter().map(u32::to_string)).current_dir(dir());
    let mut child = c.creation_flags(NO_WINDOW).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().map_err(|e| format!("The installer couldn't be started: {e}"))?;
    let mut line = String::new();
    if let Some(o) = child.stdout.take() {
        // Ends when the helper does, so this can't wait for ever.
        let _ = std::io::BufReader::new(o.take(4096)).read_line(&mut line);
    }
    match line.trim() {
        "started" => Ok(()),
        "" => Err("The installer couldn't be started.".into()),
        e => Err(format!("The installer couldn't be started: {e}")),
    }
}

/// The first argument of the helper: `--apply-update <installer> <oxide.exe>`
/// and the processes to wait for.
pub const HELPER: &str = "--apply-update";
/// Tells the old Oxide that the installer failed, and with which code.
pub const UPDATE_FAILED: &str = "--update-failed";

pub fn helper(args: &[String]) {
    let [setup, exe, pids @ ..] = args else { return };
    // Opened now, while the numbers surely mean these processes.
    let wait: Vec<(u32, HANDLE)> = pids.iter().filter_map(|p| p.parse().ok()).filter_map(|p: u32| Some((p, unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, p) }.ok()?))).collect();
    let child = Command::new(setup)
        .args(["/SILENT", "/SUPPRESSMSGBOXES", "/NORESTART"])
        .arg(format!("/LOG={}", dir().join("setup.log").display()))
        .creation_flags(CREATE_SUSPENDED.0)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    let mut child = match child {
        Ok(c) => c,
        Err(e) => return println!("{e}"),
    };
    println!("started");
    for (pid, h) in wait {
        gone(pid, h);
    }
    let code = {
        use std::os::windows::io::AsRawHandle;
        unsafe {
            let _ = crate::taskman::nt::NtResumeProcess(HANDLE(child.as_raw_handle()));
        }
        child.wait().ok().and_then(|s| s.code()).unwrap_or(-1)
    };
    let mut c = Command::new(if code == 0 { target(exe) } else { exe.into() });
    if code != 0 {
        c.args([UPDATE_FAILED, &code.to_string()]);
    }
    if let Err(e) = c.current_dir(data_dir()).spawn() {
        crate::session::log(&format!("after the update: {e}"));
    }
}
/// Waits for a process to end. Oxide lives on after its window while Windows
/// copies files for it, however long that takes; one that shows nothing for
/// two minutes hangs, and the installer deals with it.
fn gone(pid: u32, h: HANDLE) {
    let mut quiet = 0;
    while quiet < 120 && unsafe { WaitForSingleObject(h, 1000) } == WAIT_TIMEOUT {
        quiet = if shows_window(pid) { 0 } else { quiet + 1 };
    }
    unsafe {
        let _ = CloseHandle(h);
    }
}
fn shows_window(pid: u32) -> bool {
    unsafe extern "system" fn each(h: HWND, l: LPARAM) -> BOOL {
        unsafe {
            let want = &mut *(l.0 as *mut (u32, bool));
            let mut p = 0;
            GetWindowThreadProcessId(h, Some(&mut p));
            if p == want.0 && IsWindowVisible(h).as_bool() {
                want.1 = true;
                return false.into();
            }
        }
        true.into()
    }
    let mut x = (pid, false);
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&mut x as *mut _ as isize));
    }
    x.1
}
/// What to start after installing: this program if it is the installed one,
/// or else the one that was just installed.
fn target(exe: &str) -> PathBuf {
    let me = PathBuf::from(exe);
    if me.with_file_name("unins000.exe").is_file() {
        return me;
    }
    std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join(r"Programs\Oxide\oxide.exe")).filter(|p| p.is_file() && test_url().is_none()).unwrap_or(me)
}
/// Oxide was started again because the installer failed.
pub fn report_failure(app: &'static App, code: &str) {
    crate::session::log(&format!("the installer ended with code {code}"));
    crate::taskman::dialogs::ask(app, crate::taskman::dialogs::Form {
        title: "Oxide".into(),
        head: "The update couldn't be installed".into(),
        text: format!("The installer ended with code {code}, so this is still Oxide {VERSION}. Your windows are as you left them.\n\nWhat the installer did:\n{}", dir().join("setup.log").display()),
        buttons: vec!["OK".into()],
        ..Default::default()
    });
}
/// How often a running window looks whether a day has passed.
pub const EVERY: Duration = Duration::from_secs(600);

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reads_githubs_answer() {
        let mut v = json!({
            "tag_name": "v0.3.0", "name": "", "body": "# New", "html_url": "https://x/r", "published_at": "2027-01-03T10:00:00Z", "draft": false, "prerelease": false,
            "assets": [{ "name": "notes.txt" }, { "name": "oxide-0.3.0-setup.exe", "browser_download_url": "https://x/s.exe", "size": 12, "digest": "sha256:ABCD" }]
        });
        let r = Release::read(&v).unwrap();
        assert_eq!((r.version.as_str(), r.title.as_str(), r.url.as_str(), r.size, r.sha.as_str()), ("0.3.0", "Oxide 0.3.0", "https://x/s.exe", 12, "abcd"));
        assert!(r.day().unwrap().contains("2027"));
        v["prerelease"] = true.into();
        assert_eq!(Release::read(&v), None);
        assert_eq!(Release::read(&json!({ "tag_name": "..\\x" })), None);
        assert_eq!(Release::read(&json!({ "message": "Not Found" })), None);
    }
    #[test]
    fn asks_once_a_day_and_after_an_hour_when_started() {
        let n = 1_000_000;
        assert!(due(true, n, 0, 0));
        assert!(due(true, n, n - HOUR, 0));
        assert!(!due(true, n, n - HOUR + 1, 0));
        assert!(!due(true, n, 0, n - 10), "another window is asking");
        assert!(!due(false, n, n - 23 * HOUR, 0));
        assert!(due(false, n, n - 24 * HOUR, 0));
        assert!(!due(false, n, 0, n - 60), "it failed a minute ago");
        assert!(due(true, n, n + 500, n + 500), "the clock was set back");
    }
    #[test]
    fn checksums() {
        assert_eq!(sha256(b"abc").unwrap(), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    }
    #[test]
    fn moments_are_written() {
        assert!(when(1_767_225_600 + 86_400).contains(':'));
    }
}
