//! "Extract here (smart)", after the Files app (docs/evidence.md): an archive
//! whose content is one folder is extracted beside the archive, anything else
//! into a new folder named after it.
//!
//! Every archive is extracted by a process of its own (`oxide.exe --extract`),
//! so closing the window doesn't stop it and a damaged archive can't take the
//! window down. What it does is kept in a small file, `extract\<id>.job` in
//! the data folder, which all windows read: that is how they show the same.
pub mod panel;
mod sevenzip;

use crate::settings as cfg;
use crate::shell::data_dir;
use sevenzip::Fail;
use std::io::BufRead;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};
use windows::Win32::Foundation::*;
use windows::Win32::System::Diagnostics::Debug::{SEM_FAILCRITICALERRORS, SEM_NOOPENFILEERRORBOX, SetErrorMode};
use windows::Win32::System::Threading::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

/// What the Files app extracts.
const TYPES: [&str; 14] = [".zip", ".msix", ".appx", ".msixbundle", ".appxbundle", ".7z", ".rar", ".tar", ".mcpack", ".mcworld", ".mrpack", ".jar", ".gz", ".lzh"];
/// `ext` as context.rs has it: lower case, with the dot.
pub fn is_archive(ext: &str) -> bool {
    TYPES.contains(&ext)
}
/// Archives worked on at the same time; more wait their turn.
const AT_ONCE: i32 = 4;

// ----- the record of one extraction -----

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum State {
    #[default]
    Waiting,
    /// Needs a password from the window that started it.
    Password,
    Running,
    Done,
    Failed,
}
const STATES: [(State, &str); 5] = [(State::Waiting, "waiting"), (State::Password, "password"), (State::Running, "running"), (State::Done, "done"), (State::Failed, "failed")];

#[derive(Clone, PartialEq, Debug, Default)]
pub struct Job {
    /// Sorts by the time it was started.
    pub id: String,
    pub state: State,
    pub archive: String,
    /// The folder the content ends up in, once known.
    pub folder: String,
    /// Uncompressed size; until that is known, the archive's own.
    pub total: u64,
    pub fraction: f64,
    pub files: u64,
    pub files_done: u64,
    /// The file being written.
    pub name: String,
    /// Bytes per second.
    pub speed: f64,
    pub error: String,
    /// The graph: percent done and the speed then.
    pub points: Vec<(f32, f32)>,
}
impl Job {
    pub fn active(&self) -> bool {
        matches!(self.state, State::Waiting | State::Password | State::Running)
    }
    pub fn title(&self) -> String {
        Path::new(&self.archive).file_name().map_or(self.archive.clone(), |n| n.to_string_lossy().to_string())
    }
    fn write(&self) -> String {
        let line = |s: &str| s.replace(['\r', '\n'], " ");
        let state = STATES.iter().find(|s| s.0 == self.state).map_or("", |s| s.1);
        let points: Vec<String> = self.points.iter().map(|p| format!("{:.1}:{:.0}", p.0, p.1)).collect();
        format!(
            "state={state}\narchive={}\nfolder={}\ntotal={}\nfraction={}\nfiles={}\ndone={}\nname={}\nspeed={:.0}\nerror={}\npoints={}\n",
            line(&self.archive), line(&self.folder), self.total, self.fraction, self.files, self.files_done, line(&self.name), self.speed, line(&self.error), points.join(";")
        )
    }
    fn read(id: &str, s: &str) -> Job {
        let mut o = Job { id: id.into(), ..Default::default() };
        for (k, v) in s.lines().filter_map(|l| l.split_once('=')) {
            match k {
                "state" => o.state = STATES.iter().find(|s| s.1 == v).map_or(State::Failed, |s| s.0),
                "archive" => o.archive = v.into(),
                "folder" => o.folder = v.into(),
                "total" => o.total = v.parse().unwrap_or(0),
                "fraction" => o.fraction = v.parse().ok().filter(|f: &f64| f.is_finite()).unwrap_or(0.0).clamp(0.0, 1.0),
                "files" => o.files = v.parse().unwrap_or(0),
                "done" => o.files_done = v.parse().unwrap_or(0),
                "name" => o.name = v.into(),
                "speed" => o.speed = v.parse().ok().filter(|f: &f64| f.is_finite()).unwrap_or(0.0),
                "error" => o.error = v.into(),
                "points" => o.points = v.split(';').filter_map(|p| p.split_once(':')).filter_map(|(x, y)| Some((x.parse().ok()?, y.parse().ok()?))).collect(),
                _ => {}
            }
        }
        o
    }
}

fn dir() -> PathBuf {
    data_dir().join("extract")
}
fn file(id: &str) -> PathBuf {
    dir().join(format!("{id}.job"))
}
/// Its presence takes a job off every list and stops it.
fn stop_file(id: &str) -> PathBuf {
    dir().join(format!("{id}.stop"))
}
fn save(j: &Job) -> std::io::Result<()> {
    let tmp = dir().join(format!("{}.tmp", j.id));
    std::fs::write(&tmp, j.write()).and_then(|_| std::fs::rename(&tmp, file(&j.id))).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}
fn now_ms() -> u64 {
    SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

fn alive_name(id: &str) -> HSTRING {
    HSTRING::from(format!("Local\\Oxide.Extract.{id}"))
}
/// Whether the process working on a job is there. It holds a mutex.
fn alive(id: &str) -> bool {
    unsafe {
        match OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, false, &alive_name(id)) {
            Ok(h) => {
                let _ = CloseHandle(h);
                true
            }
            Err(e) => e.code() != ERROR_FILE_NOT_FOUND.to_hresult(),
        }
    }
}
/// A process takes a moment to start.
fn young(id: &str) -> bool {
    u64::from_str_radix(id.split('-').next().unwrap_or(""), 16).is_ok_and(|t| now_ms().saturating_sub(t) < 15_000)
}

/// All extractions, the newest first. `old` fills in for a record that can't
/// be read at this very moment.
pub fn list(old: &[Job]) -> Vec<Job> {
    let Ok(rd) = std::fs::read_dir(dir()) else { return vec![] };
    let names: Vec<String> = rd.flatten().map(|e| e.file_name().to_string_lossy().to_string()).collect();
    let mut v = vec![];
    for id in names.iter().filter_map(|n| n.strip_suffix(".job")) {
        if names.iter().any(|n| n.strip_suffix(".stop") == Some(id)) {
            if !alive(id) && !young(id) {
                forget(id);
            }
            continue;
        }
        let read = std::fs::read_to_string(file(id)).ok().map(|s| Job::read(id, &s));
        let Some(mut j) = read.or_else(|| old.iter().find(|j| j.id == id).cloned()) else { continue };
        if j.active() && !young(id) && !alive(id) {
            // It may have finished between the two looks.
            match std::fs::read_to_string(file(id)) {
                Ok(s) => j = Job::read(id, &s),
                Err(_) => continue,
            }
            if j.active() {
                j.state = State::Failed;
                j.error = "The extraction stopped unexpectedly.".into();
            }
        }
        v.push(j);
    }
    v.sort_by(|a, b| b.id.cmp(&a.id));
    v
}
fn forget(id: &str) {
    let _ = std::fs::remove_file(file(id));
    let _ = std::fs::remove_file(stop_file(id));
}
/// Takes a job off the list; one that is still at work is stopped.
pub fn remove(j: &Job) {
    if j.active() || alive(&j.id) {
        let _ = std::fs::write(stop_file(&j.id), "");
    } else {
        forget(&j.id);
    }
}
/// The first window starts with a clean list, but for what is still at work.
pub fn sweep() {
    for j in list(&[]).iter().filter(|j| !j.active()) {
        forget(&j.id);
    }
    // Leftovers of processes that were killed while writing.
    for e in std::fs::read_dir(dir()).into_iter().flatten().flatten() {
        let n = e.file_name().to_string_lossy().to_string();
        if n.rsplit_once('.').is_some_and(|(id, x)| matches!(x, "tmp" | "stop") && !file(id).exists() && !young(id)) {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// The message every window gets when an extraction starts, ends or is removed.
pub fn message() -> u32 {
    unsafe { RegisterWindowMessageW(w!("Oxide.Extracting")) }
}
pub fn broadcast() {
    let m = message();
    for h in cfg::windows() {
        unsafe {
            let _ = PostMessageW(Some(h), m, WPARAM(0), LPARAM(0));
        }
    }
}

/// Starts extracting. The pipe is where a password goes; closing it means none.
pub fn start(archives: &[PathBuf]) -> Vec<(String, ChildStdin)> {
    let _ = std::fs::create_dir_all(dir());
    let mut v = vec![];
    let ms = now_ms();
    for (i, a) in archives.iter().enumerate() {
        let id = format!("{ms:012x}-{:08x}-{i:04x}", std::process::id());
        let mut j = Job { id: id.clone(), archive: a.display().to_string(), total: std::fs::metadata(a).map_or(0, |m| m.len()), ..Default::default() };
        let child = save(&j).and_then(|_| std::env::current_exe()).and_then(|exe| {
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            Command::new(exe).args(["--extract", &id]).arg(a).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).creation_flags(CREATE_NO_WINDOW).spawn()
        });
        match child {
            Ok(mut c) => v.extend(c.stdin.take().map(|s| (id, s))),
            Err(e) => {
                crate::session::log(&format!("extract: {e}"));
                j.state = State::Failed;
                j.error = e.to_string();
                let _ = save(&j);
            }
        }
    }
    broadcast();
    v
}

// ----- where things go -----

#[derive(PartialEq, Debug)]
enum Plan {
    /// One folder (true) or one file at the top: it goes beside the archive.
    One(String, bool),
    /// Several: a folder named after the archive.
    Many,
    Empty,
}
fn plan<'a>(entries: impl Iterator<Item = (&'a [String], bool)>) -> Plan {
    let mut p = Plan::Empty;
    for (path, dir) in entries {
        let Some(first) = path.first() else { continue };
        let deep = dir || path.len() > 1;
        match &mut p {
            Plan::Empty => p = Plan::One(first.clone(), deep),
            Plan::One(n, d) if n == first => *d |= deep,
            _ => return Plan::Many,
        }
    }
    p
}
/// Creates `name` in `parent`, or "name (2)" and so on if there is one
/// already: nothing that exists is written over.
fn claim(parent: &Path, name: &str, folder: bool) -> std::io::Result<PathBuf> {
    let (stem, ext) = match name.rfind('.').filter(|i| *i > 0 && !folder) {
        Some(i) => name.split_at(i),
        None => (name, ""),
    };
    let mut n = 1;
    loop {
        let p = parent.join(if n == 1 { name.to_string() } else { format!("{stem} ({n}){ext}") });
        let r = if folder { std::fs::create_dir(&p) } else { std::fs::File::create_new(&p).map(drop) };
        match r {
            Ok(()) => return Ok(p),
            // A folder in the way of a file is reported as "access denied".
            Err(_) if n < 10_000 && std::fs::symlink_metadata(&p).is_ok() => n += 1,
            Err(e) => return Err(e),
        }
    }
}
/// Removes the folders that a failed extraction left empty.
fn prune(p: &Path) {
    for e in std::fs::read_dir(p).into_iter().flatten().flatten() {
        if e.file_type().is_ok_and(|t| t.is_dir()) {
            prune(&e.path());
        }
    }
    let _ = std::fs::remove_dir(p);
}

// ----- the extracting process -----

/// `oxide.exe --extract <id> <archive>`
pub fn work(id: &str, archive: &str) {
    unsafe {
        let _held = CreateMutexW(None, true, &alive_name(id));
        let shared = Arc::new(Mutex::new(Worker { job: Job { id: id.into(), archive: archive.into(), ..Default::default() }, last: Instant::now(), bytes: 0.0 }));
        if let Ok(s) = std::fs::read_to_string(file(id)) {
            shared.lock().unwrap().job = Job::read(id, &s);
        }
        let _ = SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOOPENFILEERRORBOX);
        let slots = CreateSemaphoreW(None, AT_ONCE, AT_ONCE, w!("Local\\Oxide.Extract.Slots"));
        let mut out = Ok(());
        if let Ok(s) = &slots {
            while WaitForSingleObject(*s, 150) == WAIT_TIMEOUT {
                if stop_file(id).exists() {
                    out = Err(Fail::Cancelled);
                    break;
                }
            }
        }
        if out.is_ok() {
            out = run(&shared, Path::new(archive));
            if let Ok(s) = &slots {
                let _ = ReleaseSemaphore(*s, 1, None);
            }
        }
        let mut w = shared.lock().unwrap();
        match out {
            Err(Fail::Cancelled) => forget(id),
            _ => {
                w.job.speed = 0.0;
                match out {
                    Ok(()) => {
                        w.job.state = State::Done;
                        w.job.fraction = 1.0;
                    }
                    Err(e) => {
                        w.job.state = State::Failed;
                        w.job.error = match e {
                            Fail::Error(s) => s,
                            _ => "The password is wrong.".into(),
                        };
                    }
                }
                // A window may be reading the old record.
                for _ in 0..40 {
                    if save(&w.job).is_ok() {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
                if stop_file(id).exists() {
                    forget(id);
                }
            }
        }
        broadcast();
    }
}

struct Worker {
    job: Job,
    last: Instant,
    /// Bytes at the last sample.
    bytes: f64,
}
impl Worker {
    /// Takes in how far it is; ten times a second it is written down. False
    /// once the extraction is to stop.
    fn progress(&mut self, p: sevenzip::Progress) -> bool {
        let secs = self.last.elapsed().as_secs_f64();
        if secs < 0.1 {
            return true;
        }
        self.last = Instant::now();
        let j = &mut self.job;
        j.fraction = p.fraction;
        j.files_done = p.files;
        j.name = p.name.into();
        let bytes = p.fraction * j.total as f64;
        let now = (bytes - self.bytes).max(0.0) / secs;
        j.speed = if j.speed == 0.0 { now } else { j.speed * 0.7 + now * 0.3 };
        self.bytes = bytes;
        let x = (p.fraction * 100.0) as f32;
        if j.points.last().is_none_or(|l| x - l.0 > 0.5) {
            j.points.push((x, j.speed as f32));
        }
        if stop_file(&j.id).exists() {
            return false;
        }
        let _ = save(j);
        true
    }
}

fn run(w: &Arc<Mutex<Worker>>, archive: &Path) -> std::result::Result<(), Fail> {
    let mut password = None;
    let a = match sevenzip::open(archive, &password) {
        Ok(a) if a.encrypted => {
            drop(a);
            Err(Fail::Password)
        }
        r => r,
    };
    let a = match a {
        Err(Fail::Password) => {
            password = Some(ask_password(w)?);
            sevenzip::open(archive, &password)?
        }
        r => r?,
    };
    let io = |e: std::io::Error| Fail::Error(e.to_string());
    let parent = archive.parent().unwrap_or(Path::new("."));
    let plan = plan(a.entries.iter().map(|e| (e.path.as_slice(), e.dir)));
    let (made, one) = match &plan {
        Plan::Empty => return Ok(()),
        Plan::One(name, folder) => (claim(parent, name, *folder).map_err(io)?, true),
        Plan::Many => (claim(parent, &archive.file_stem().unwrap_or_default().to_string_lossy(), true).map_err(io)?, false),
    };
    let lone_file = matches!(plan, Plan::One(_, false));
    {
        let mut w = w.lock().unwrap();
        let j = &mut w.job;
        j.state = State::Running;
        j.folder = if lone_file { parent } else { &made }.display().to_string();
        let sum = a.entries.iter().map(|e| e.size).sum::<u64>();
        if sum > 0 {
            j.total = sum;
        }
        j.files = a.entries.iter().filter(|e| !e.dir).count() as u64;
        let _ = save(j);
        w.last = Instant::now();
    }
    broadcast();
    let top = made.clone();
    let place = move |path: &[String]| {
        let mut p = top.clone();
        // The top folder may have got another name.
        p.extend(&path[one as usize..]);
        p
    };
    let report = {
        let w = w.clone();
        Box::new(move |p: sevenzip::Progress| w.lock().unwrap().progress(p))
    };
    let (files, out) = sevenzip::extract(a, archive, parent, place, password, report);
    w.lock().unwrap().job.files_done = files;
    if out.is_err() && files == 0 {
        if !lone_file {
            prune(&made);
        } else if std::fs::metadata(&made).is_ok_and(|m| m.len() == 0) {
            let _ = std::fs::remove_file(&made);
        }
    }
    out
}
/// Waits for the window that started this to send the password.
fn ask_password(w: &Arc<Mutex<Worker>>) -> std::result::Result<String, Fail> {
    let set = |s| {
        let mut w = w.lock().unwrap();
        w.job.state = s;
        let _ = save(&w.job);
    };
    set(State::Password);
    broadcast();
    let mut line = String::new();
    let n = std::io::stdin().lock().read_line(&mut line).unwrap_or(0);
    if n == 0 || stop_file(&w.lock().unwrap().job.id).exists() {
        return Err(Fail::Cancelled);
    }
    set(State::Running);
    Ok(line.trim_end_matches(['\r', '\n']).to_string())
}

// ----- what the progress ring shows -----

/// Progress of everything being extracted; large archives count for more.
pub fn combined(jobs: &[Job]) -> f64 {
    let on = || jobs.iter().filter(|j| j.active());
    let all: f64 = on().map(|j| j.total.max(1) as f64).sum();
    if all == 0.0 { 0.0 } else { on().map(|j| j.fraction * j.total.max(1) as f64).sum::<f64>() / all }
}
/// The one that is furthest, while there are several. Two that are level
/// would swap places all the time, so a new one has to be a little ahead.
pub fn leader<'a>(jobs: &'a [Job], now: Option<&str>) -> Option<&'a Job> {
    let on: Vec<&Job> = jobs.iter().filter(|j| j.active()).collect();
    if on.len() < 2 {
        return None;
    }
    let first = on.iter().copied().max_by(|a, b| a.fraction.total_cmp(&b.fraction))?;
    let held = on.iter().copied().find(|j| Some(j.id.as_str()) == now);
    Some(held.filter(|h| first.fraction - h.fraction < 0.01).unwrap_or(first))
}

pub fn size(v: f64) -> String {
    let mut v = v.max(0.0);
    for u in ["B", "KB", "MB", "GB"] {
        if v < 1000.0 {
            return if u == "B" || v >= 100.0 { format!("{v:.0} {u}") } else if v >= 10.0 { format!("{v:.1} {u}") } else { format!("{v:.2} {u}") };
        }
        v /= 1024.0;
    }
    format!("{v:.2} TB")
}

#[cfg(test)]
mod tests {
    use super::*;
    fn job(id: &str, state: State, total: u64, fraction: f64) -> Job {
        Job { id: id.into(), state, total, fraction, ..Default::default() }
    }
    fn plan_of(paths: &[(&str, bool)]) -> Plan {
        let v: Vec<(Vec<String>, bool)> = paths.iter().map(|(p, d)| (p.split('/').filter(|s| !s.is_empty()).map(String::from).collect(), *d)).collect();
        plan(v.iter().map(|(p, d)| (p.as_slice(), *d)))
    }
    #[test]
    fn one_folder_at_the_top_needs_no_other() {
        assert_eq!(plan_of(&[("a/x", false), ("a/b/y", false)]), Plan::One("a".into(), true));
        assert_eq!(plan_of(&[("a", true)]), Plan::One("a".into(), true));
        assert_eq!(plan_of(&[("a", false)]), Plan::One("a".into(), false));
        assert_eq!(plan_of(&[("a/x", false), ("b", false)]), Plan::Many);
        assert_eq!(plan_of(&[("", true), ("a/x", false)]), Plan::One("a".into(), true));
        assert_eq!(plan_of(&[]), Plan::Empty);
    }
    #[test]
    fn records_round_trip() {
        let j = Job { archive: r"C:\a=b.zip".into(), folder: r"C:\a".into(), files: 3, files_done: 1, name: "x\\y".into(), speed: 12.0, error: "no".into(), points: vec![(0.5, 10.0), (1.5, 20.0)], ..job("1", State::Failed, 9, 0.25) };
        assert_eq!(Job::read("1", &j.write()), j);
        assert_eq!(Job::read("1", "fraction=NaN\nstate=?\njunk").state, State::Failed);
    }
    #[test]
    fn large_archives_count_for_more() {
        let v = [job("1", State::Running, 900, 0.1), job("2", State::Running, 100, 0.9), job("3", State::Failed, 5000, 0.5)];
        assert!((combined(&v) - 0.18).abs() < 1e-9);
        assert_eq!(combined(&v[2..]), 0.0);
    }
    #[test]
    fn the_furthest_leads() {
        let mut v = vec![job("1", State::Running, 1, 0.5), job("2", State::Running, 1, 0.505), job("3", State::Done, 1, 1.0)];
        assert_eq!(leader(&v, None).unwrap().id, "2");
        assert_eq!(leader(&v, Some("1")).unwrap().id, "1");
        v[1].fraction = 0.52;
        assert_eq!(leader(&v, Some("1")).unwrap().id, "2");
        v[1].state = State::Done;
        assert!(leader(&v, Some("2")).is_none());
    }
    #[test]
    fn sizes() {
        assert_eq!((size(0.0), size(2048.0), size(64.0 * 1048576.0), size(1010.0)), ("0 B".into(), "2.00 KB".into(), "64.0 MB".into(), "0.99 KB".into()));
    }
    #[test]
    fn nothing_is_written_over() {
        let d = std::env::temp_dir().join(format!("oxide-claim-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let name = |f| claim(&d, "a.b", f).unwrap().file_name().unwrap().to_string_lossy().to_string();
        assert_eq!([name(true), name(true), name(false), name(false)], ["a.b", "a.b (2)", "a (2).b", "a (3).b"]);
        std::fs::remove_dir_all(&d).unwrap();
    }
}
