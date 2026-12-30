//! Reads archives through 7-Zip's library, `7z.dll`, which lies beside
//! `oxide.exe`. Only the extracting process loads it (mod.rs), so a damaged
//! archive that upsets it can't take a window down.
#![allow(non_snake_case)]
use std::ffi::c_void;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};
use windows::Win32::Foundation::*;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::LibraryLoader::*;
use windows::core::*;
use windows_core::{implement, interface};

// ----- the parts of 7-Zip's interfaces that extracting needs (its IArchive.h, IStream.h and IPassword.h) -----

#[interface("23170F69-40C1-278A-0000-000300010000")]
unsafe trait ISequentialInStream: IUnknown {
    unsafe fn Read(&self, data: *mut c_void, size: u32, done: *mut u32) -> HRESULT;
}
#[interface("23170F69-40C1-278A-0000-000300030000")]
unsafe trait IInStream: ISequentialInStream {
    unsafe fn Seek(&self, offset: i64, origin: u32, position: *mut u64) -> HRESULT;
}
#[interface("23170F69-40C1-278A-0000-000300020000")]
unsafe trait ISequentialOutStream: IUnknown {
    unsafe fn Write(&self, data: *const c_void, size: u32, done: *mut u32) -> HRESULT;
}
#[interface("23170F69-40C1-278A-0000-000500100000")]
unsafe trait ICryptoGetTextPassword: IUnknown {
    unsafe fn CryptoGetTextPassword(&self, password: *mut *mut u16) -> HRESULT;
}
#[interface("23170F69-40C1-278A-0000-000600100000")]
unsafe trait IArchiveOpenCallback: IUnknown {
    unsafe fn SetTotal(&self, files: *const u64, bytes: *const u64) -> HRESULT;
    unsafe fn SetCompleted(&self, files: *const u64, bytes: *const u64) -> HRESULT;
}
#[interface("23170F69-40C1-278A-0000-000600300000")]
unsafe trait IArchiveOpenVolumeCallback: IUnknown {
    unsafe fn GetProperty(&self, id: u32, value: *mut Prop) -> HRESULT;
    unsafe fn GetStream(&self, name: *const u16, stream: *mut *mut c_void) -> HRESULT;
}
#[interface("23170F69-40C1-278A-0000-000000050000")]
unsafe trait IProgress: IUnknown {
    unsafe fn SetTotal(&self, total: u64) -> HRESULT;
    unsafe fn SetCompleted(&self, done: *const u64) -> HRESULT;
}
#[interface("23170F69-40C1-278A-0000-000600200000")]
unsafe trait IArchiveExtractCallback: IProgress {
    unsafe fn GetStream(&self, index: u32, stream: *mut *mut c_void, mode: i32) -> HRESULT;
    unsafe fn PrepareOperation(&self, mode: i32) -> HRESULT;
    unsafe fn SetOperationResult(&self, result: i32) -> HRESULT;
}
#[interface("23170F69-40C1-278A-0000-000600600000")]
unsafe trait IInArchive: IUnknown {
    unsafe fn Open(&self, stream: *mut c_void, scan: *const u64, callback: *mut c_void) -> HRESULT;
    unsafe fn Close(&self) -> HRESULT;
    unsafe fn GetNumberOfItems(&self, n: *mut u32) -> HRESULT;
    unsafe fn GetProperty(&self, index: u32, id: u32, value: *mut Prop) -> HRESULT;
    unsafe fn Extract(&self, indices: *const u32, n: u32, test: i32, callback: *mut c_void) -> HRESULT;
}

/// A PROPVARIANT, for the few types 7-Zip uses.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Prop {
    vt: u16,
    pad: [u16; 3],
    v: u64,
    more: u64,
}
impl Prop {
    const EMPTY: Prop = Prop { vt: 0, pad: [0; 3], v: 0, more: 0 };
    fn text(self) -> Option<String> {
        // Freed with the BSTR.
        (self.vt == 8).then(|| String::from_utf16_lossy(&unsafe { BSTR::from_raw(self.v as *const u16) }))
    }
    fn number(self) -> Option<u64> {
        match self.vt {
            17 => Some(self.v & 0xff),
            18 => Some(self.v & 0xffff),
            19 | 22 | 23 => Some(self.v & 0xffff_ffff),
            20 | 21 | 64 => Some(self.v),
            _ => None,
        }
    }
    fn truth(self) -> bool {
        self.vt == 11 && self.v & 0xffff != 0
    }
}
const PATH: u32 = 3;
const NAME: u32 = 4;
const IS_DIR: u32 = 6;
const SIZE: u32 = 7;
const ATTRIB: u32 = 9;
const MTIME: u32 = 12;
const ENCRYPTED: u32 = 15;

// ----- streams -----

fn code(e: &std::io::Error) -> HRESULT {
    e.raw_os_error().map_or(E_FAIL, |c| WIN32_ERROR(c as u32).to_hresult())
}

#[implement(IInStream, ISequentialInStream)]
struct Input(Mutex<File>);
impl ISequentialInStream_Impl for Input_Impl {
    unsafe fn Read(&self, data: *mut c_void, size: u32, done: *mut u32) -> HRESULT {
        let buf = if size == 0 { &mut [][..] } else { unsafe { std::slice::from_raw_parts_mut(data as *mut u8, size as usize) } };
        let r = self.0.lock().unwrap().read(buf);
        let n = *r.as_ref().unwrap_or(&0) as u32;
        if !done.is_null() {
            unsafe { *done = n };
        }
        r.map_or_else(|e| code(&e), |_| S_OK)
    }
}
impl IInStream_Impl for Input_Impl {
    unsafe fn Seek(&self, offset: i64, origin: u32, position: *mut u64) -> HRESULT {
        let to = match origin {
            0 => SeekFrom::Start(offset as u64),
            1 => SeekFrom::Current(offset),
            2 => SeekFrom::End(offset),
            _ => return E_INVALIDARG,
        };
        match self.0.lock().unwrap().seek(to) {
            Ok(p) => {
                if !position.is_null() {
                    unsafe { *position = p };
                }
                S_OK
            }
            Err(e) => code(&e),
        }
    }
}
fn input(p: &Path) -> std::io::Result<IInStream> {
    Ok(Input(Mutex::new(File::open(p)?)).into())
}

/// One file being written. The callback keeps a hold on it to finish it.
#[implement(ISequentialOutStream)]
struct Output(Arc<Mutex<Run>>, Arc<Mutex<File>>);
impl ISequentialOutStream_Impl for Output_Impl {
    unsafe fn Write(&self, data: *const c_void, size: u32, done: *mut u32) -> HRESULT {
        let buf = if size == 0 { &[][..] } else { unsafe { std::slice::from_raw_parts(data as *const u8, size as usize) } };
        if let Err(e) = self.1.lock().unwrap().write_all(buf) {
            self.0.lock().unwrap().io = Some(e.to_string());
            return code(&e);
        }
        if !done.is_null() {
            unsafe { *done = size };
        }
        S_OK
    }
}

// ----- opening -----

#[derive(Debug, PartialEq)]
pub enum Fail {
    /// The archive is encrypted and no password was given.
    Password,
    Cancelled,
    Error(String),
}
fn failed<T>(s: impl Into<String>) -> std::result::Result<T, Fail> {
    Err(Fail::Error(s.into()))
}

/// Hands out the password, or notes that one is missing.
fn give(password: &Option<String>, asked: &Mutex<bool>, out: *mut *mut u16) -> HRESULT {
    match password {
        Some(p) => {
            unsafe { *out = BSTR::from(p.as_str()).into_raw() as *mut u16 };
            S_OK
        }
        None => {
            *asked.lock().unwrap() = true;
            E_ABORT
        }
    }
}

/// Finds the other parts of an archive split into volumes, and the password
/// for one whose list of files is encrypted.
#[implement(IArchiveOpenCallback, IArchiveOpenVolumeCallback, ICryptoGetTextPassword)]
struct Opening {
    path: Mutex<PathBuf>,
    password: Option<String>,
    asked: Arc<Mutex<bool>>,
}
impl IArchiveOpenCallback_Impl for Opening_Impl {
    unsafe fn SetTotal(&self, _: *const u64, _: *const u64) -> HRESULT {
        S_OK
    }
    unsafe fn SetCompleted(&self, _: *const u64, _: *const u64) -> HRESULT {
        S_OK
    }
}
impl IArchiveOpenVolumeCallback_Impl for Opening_Impl {
    unsafe fn GetProperty(&self, id: u32, value: *mut Prop) -> HRESULT {
        let mut v = Prop::EMPTY;
        if id == NAME {
            let name = self.path.lock().unwrap().file_name().unwrap_or_default().to_string_lossy().to_string();
            v.vt = 8;
            v.v = BSTR::from(name).into_raw() as u64;
        }
        unsafe { *value = v };
        S_OK
    }
    unsafe fn GetStream(&self, name: *const u16, stream: *mut *mut c_void) -> HRESULT {
        unsafe {
            *stream = std::ptr::null_mut();
            let name = PCWSTR(name).to_string().unwrap_or_default();
            // Only a neighbour: the name comes from the archive.
            if name.is_empty() || name.contains(['\\', '/', ':']) || name == ".." {
                return S_FALSE;
            }
            let p = self.path.lock().unwrap().with_file_name(name);
            match input(&p) {
                Ok(s) => {
                    *stream = s.into_raw();
                    S_OK
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => S_FALSE,
                Err(e) => code(&e),
            }
        }
    }
}
impl ICryptoGetTextPassword_Impl for Opening_Impl {
    unsafe fn CryptoGetTextPassword(&self, password: *mut *mut u16) -> HRESULT {
        give(&self.password, &self.asked, password)
    }
}

type CreateObject = unsafe extern "system" fn(*const GUID, *const GUID, *mut *mut c_void) -> HRESULT;
fn library() -> std::result::Result<CreateObject, Fail> {
    let dll = std::env::current_exe().map(|p| p.with_file_name("7z.dll")).unwrap_or_default();
    // Tests run from a folder below the program's.
    let dll = if dll.exists() { dll } else { dll.parent().and_then(Path::parent).map(|p| p.join("7z.dll")).filter(|p| cfg!(test) && p.exists()).unwrap_or(dll) };
    unsafe {
        let m = LoadLibraryExW(&HSTRING::from(dll.as_os_str()), None, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32);
        let Ok(m) = m else { return failed("7z.dll, which reads archives, is missing beside oxide.exe. Install Oxide again.") };
        match GetProcAddress(m, s!("CreateObject")) {
            Some(f) => Ok(std::mem::transmute::<unsafe extern "system" fn() -> isize, CreateObject>(f)),
            None => failed("7z.dll can't be used."),
        }
    }
}

const ZIP: u8 = 0x01;
const RAR: u8 = 0x03;
const LZH: u8 = 0x06;
const SEVEN: u8 = 0x07;
const RAR5: u8 = 0xcc;
const TAR: u8 = 0xee;
const GZIP: u8 = 0xef;
fn formats(p: &Path) -> Vec<u8> {
    let ext = p.extension().unwrap_or_default().to_string_lossy().to_ascii_lowercase();
    let mut v = match ext.as_str() {
        "7z" => vec![SEVEN],
        "rar" => vec![RAR5, RAR],
        "tar" => vec![TAR],
        "gz" => vec![GZIP],
        "lzh" => vec![LZH],
        _ => vec![ZIP],
    };
    // Some archives carry another kind's extension.
    for f in [ZIP, SEVEN, RAR5, RAR, GZIP, TAR, LZH] {
        if !v.contains(&f) {
            v.push(f);
        }
    }
    v
}

pub struct Entry {
    /// Path in the archive, in safe segments.
    pub path: Vec<String>,
    pub dir: bool,
    pub size: u64,
    attrib: u32,
    time: Option<SystemTime>,
    encrypted: bool,
}
pub struct Archive {
    arc: IInArchive,
    pub entries: Vec<Entry>,
    pub encrypted: bool,
}
impl Drop for Archive {
    fn drop(&mut self) {
        unsafe {
            let _ = self.arc.Close();
        }
    }
}

/// An entry's path as names Windows can keep. None if it leads out of the
/// archive's own folder.
fn segments(path: &str) -> Option<Vec<String>> {
    let mut v = vec![];
    for s in path.split(['\\', '/']).filter(|s| !s.is_empty() && *s != ".") {
        if s == ".." {
            return None;
        }
        v.push(safe_name(s));
    }
    Some(v)
}
fn safe_name(s: &str) -> String {
    let mut o: String = s.chars().map(|c| if c < ' ' || "<>:\"|?*".contains(c) { '_' } else { c }).collect();
    if o.ends_with(['.', ' ']) {
        o.pop();
        o.push('_');
    }
    let stem = o.split('.').next().unwrap_or("").trim_end().to_ascii_uppercase();
    let numbered = stem.strip_prefix("COM").or(stem.strip_prefix("LPT")).is_some_and(|n| n.chars().count() == 1 && "123456789¹²³".contains(n));
    if numbered || ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"].contains(&stem.as_str()) {
        o.insert(0, '_');
    }
    o
}

pub fn open(path: &Path, password: &Option<String>) -> std::result::Result<Archive, Fail> {
    let create = library()?;
    if let Err(e) = File::open(path) {
        return failed(e.to_string());
    }
    for (i, f) in formats(path).into_iter().enumerate() {
        let class = GUID::from_u128(0x23170F69_40C1_278A_1000_000110000000 | (f as u128) << 16);
        let mut raw = std::ptr::null_mut();
        unsafe {
            if create(&class, &IInArchive::IID, &mut raw).is_err() || raw.is_null() {
                continue;
            }
            let arc = IInArchive::from_raw(raw);
            let stream = input(path).map_err(|e| Fail::Error(e.to_string()))?;
            let asked = Arc::new(Mutex::new(false));
            let cb: IArchiveOpenCallback = Opening { path: Mutex::new(path.into()), password: password.clone(), asked: asked.clone() }.into();
            // Data may precede an archive of the expected kind, as in
            // self-extracting ones; a guess has to fit from the first byte.
            let scan = if i == 0 { 1u64 << 23 } else { 0 };
            let r = arc.Open(stream.as_raw(), &scan, cb.as_raw());
            if *asked.lock().unwrap() {
                let _ = arc.Close();
                return Err(Fail::Password);
            }
            if r != S_OK {
                let _ = arc.Close();
                continue;
            }
            return list(arc, path);
        }
    }
    if password.is_some() { failed("The password is wrong, or the archive is damaged.") } else { failed("The file is damaged or not an archive that can be read.") }
}
unsafe fn list(arc: IInArchive, path: &Path) -> std::result::Result<Archive, Fail> {
    let mut a = Archive { arc, entries: vec![], encrypted: false };
    let mut n = 0;
    unsafe {
        a.arc.GetNumberOfItems(&mut n).ok().map_err(|e| Fail::Error(e.message()))?;
        for i in 0..n {
            let get = |id| {
                let mut p = Prop::EMPTY;
                let _ = a.arc.GetProperty(i, id, &mut p);
                p
            };
            // A compressed file without a name of its own (.gz) takes the archive's.
            let name = get(PATH).text().filter(|s| !s.is_empty()).unwrap_or_else(|| path.file_stem().unwrap_or_default().to_string_lossy().to_string());
            let Some(p) = segments(&name) else {
                return failed(format!("\"{name}\" would be written outside the folder. Nothing was extracted."));
            };
            let e = Entry {
                path: p,
                dir: get(IS_DIR).truth(),
                size: get(SIZE).number().unwrap_or(0),
                attrib: get(ATTRIB).number().unwrap_or(0) as u32,
                time: get(MTIME).number().and_then(|t| SystemTime::UNIX_EPOCH.checked_add(Duration::from_nanos(t.checked_sub(116444736000000000)?.checked_mul(100)?))),
                encrypted: get(ENCRYPTED).truth(),
            };
            a.encrypted |= e.encrypted;
            a.entries.push(e);
        }
    }
    Ok(a)
}

// ----- extracting -----

pub struct Progress<'a> {
    pub fraction: f64,
    pub files: u64,
    pub name: &'a str,
}
/// Told how far it is; false stops it.
pub type Report = Box<dyn FnMut(Progress) -> bool + Send>;

struct Open {
    file: Arc<Mutex<File>>,
    path: PathBuf,
    index: usize,
}
struct Run {
    /// Where each entry goes; None for those left out.
    targets: Vec<Option<PathBuf>>,
    names: Vec<String>,
    /// The archive's own mark of coming from the internet, for its files.
    zone: Option<Vec<u8>>,
    total: u64,
    done: u64,
    files: u64,
    name: String,
    open: Option<Open>,
    errors: Vec<String>,
    io: Option<String>,
    cancelled: bool,
    report: Report,
}
impl Run {
    fn tell(&mut self) -> HRESULT {
        let fraction = if self.total > 0 { (self.done as f64 / self.total as f64).min(1.0) } else { 0.0 };
        if !self.cancelled && !(self.report)(Progress { fraction, files: self.files, name: &self.name }) {
            self.cancelled = true;
        }
        if self.cancelled { E_ABORT } else { S_OK }
    }
}

#[implement(IArchiveExtractCallback, IProgress, ICryptoGetTextPassword)]
struct Extracting {
    run: Arc<Mutex<Run>>,
    entries: Arc<Vec<Entry>>,
    password: Option<String>,
    asked: Arc<Mutex<bool>>,
}
impl IProgress_Impl for Extracting_Impl {
    unsafe fn SetTotal(&self, total: u64) -> HRESULT {
        self.run.lock().unwrap().total = total;
        S_OK
    }
    unsafe fn SetCompleted(&self, done: *const u64) -> HRESULT {
        let mut r = self.run.lock().unwrap();
        if let Some(d) = unsafe { done.as_ref() } {
            r.done = *d;
        }
        r.tell()
    }
}
impl IArchiveExtractCallback_Impl for Extracting_Impl {
    unsafe fn GetStream(&self, index: u32, stream: *mut *mut c_void, mode: i32) -> HRESULT {
        unsafe { *stream = std::ptr::null_mut() };
        let mut r = self.run.lock().unwrap();
        let i = index as usize;
        let (Some(Some(path)), Some(e)) = (r.targets.get(i).cloned(), self.entries.get(i)) else { return S_OK };
        if mode != 0 {
            return S_OK; // Read past, as solid archives need it.
        }
        if e.dir {
            return match std::fs::create_dir_all(&path) {
                Ok(()) => S_OK,
                Err(x) => {
                    r.io = Some(x.to_string());
                    code(&x)
                }
            };
        }
        r.name = r.names[i].clone();
        let hr = r.tell();
        if hr.is_err() {
            return hr;
        }
        match path.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|_| File::create(&path)) {
            Ok(f) => {
                let f = Arc::new(Mutex::new(f));
                let s: ISequentialOutStream = Output(self.run.clone(), f.clone()).into();
                r.open = Some(Open { file: f, path, index: i });
                unsafe { *stream = s.into_raw() };
                S_OK
            }
            Err(x) => {
                r.io = Some(format!("{}: {x}", r.name));
                code(&x)
            }
        }
    }
    unsafe fn PrepareOperation(&self, _: i32) -> HRESULT {
        S_OK
    }
    unsafe fn SetOperationResult(&self, result: i32) -> HRESULT {
        let mut r = self.run.lock().unwrap();
        let Some(o) = r.open.take() else { return S_OK };
        let e = &self.entries[o.index];
        if result != 0 {
            let why = match result {
                1 => "its compression method isn't supported",
                _ if result == 9 || e.encrypted => "the password is wrong, or the data is damaged",
                2 => "the data is damaged",
                3 => "the checksum doesn't match, the data is damaged",
                4 => "its data isn't there",
                5 => "the archive ends too early",
                _ => "it couldn't be read",
            };
            let name = r.names[o.index].clone();
            r.errors.push(format!("{name}: {why}"));
            // Damaged files may still be of use; these hold nothing.
            if matches!(result, 1 | 4 | 9) || e.encrypted {
                let _ = std::fs::remove_file(&o.path);
                return S_OK;
            }
        } else {
            r.files += 1;
        }
        if let Some(t) = e.time {
            let _ = o.file.lock().unwrap().set_modified(t);
        }
        drop(o.file);
        if let Some(z) = &r.zone {
            let mut s = o.path.clone().into_os_string();
            s.push(":Zone.Identifier");
            let _ = std::fs::write(s, z).and_then(|_| e.time.map_or(Ok(()), |t| File::options().write(true).open(&o.path)?.set_modified(t)));
        }
        // Read-only, hidden and system; Unix archives keep other things above.
        if e.attrib & 7 != 0 {
            unsafe {
                let _ = SetFileAttributesW(&HSTRING::from(o.path.as_os_str()), FILE_FLAGS_AND_ATTRIBUTES(e.attrib & 0x27));
            }
        }
        r.tell()
    }
}
impl ICryptoGetTextPassword_Impl for Extracting_Impl {
    unsafe fn CryptoGetTextPassword(&self, password: *mut *mut u16) -> HRESULT {
        give(&self.password, &self.asked, password)
    }
}

/// Paths that may be longer than 260 characters.
fn long(p: &Path) -> PathBuf {
    let s = p.to_string_lossy();
    match s.strip_prefix(r"\\") {
        Some(_) if s.starts_with(r"\\?\") => p.into(),
        Some(rest) => format!(r"\\?\UNC\{rest}").into(),
        None => format!(r"\\?\{s}").into(),
    }
}

/// Extracts everything. `place` turns an entry's path into the one below `to`.
/// Returns the number of files written with the outcome.
pub fn extract(mut a: Archive, archive: &Path, to: &Path, place: impl Fn(&[String]) -> PathBuf, password: Option<String>, report: Report) -> (u64, std::result::Result<(), Fail>) {
    let to = long(to);
    let entries = Arc::new(std::mem::take(&mut a.entries));
    let zone = std::fs::read(format!("{}:Zone.Identifier", archive.display())).ok();
    let run = Arc::new(Mutex::new(Run {
        targets: entries.iter().map(|e| (!e.path.is_empty()).then(|| to.join(place(&e.path)))).collect(),
        names: entries.iter().map(|e| e.path.join("\\")).collect(),
        zone,
        total: 0,
        done: 0,
        files: 0,
        name: String::new(),
        open: None,
        errors: vec![],
        io: None,
        cancelled: false,
        report,
    }));
    let asked = Arc::new(Mutex::new(false));
    let cb: IArchiveExtractCallback = Extracting { run: run.clone(), entries: entries.clone(), password, asked: asked.clone() }.into();
    let hr = unsafe { a.arc.Extract(std::ptr::null(), u32::MAX, 0, cb.as_raw()) };
    drop(cb);
    let mut r = run.lock().unwrap();
    // Whatever was being written when it stopped is not whole.
    if let Some(o) = r.open.take() {
        drop(o.file);
        let _ = std::fs::remove_file(&o.path);
    }
    let files = r.files;
    let out = if r.cancelled {
        Err(Fail::Cancelled)
    } else if *asked.lock().unwrap() {
        Err(Fail::Password)
    } else if let Some(io) = r.io.take() {
        failed(io)
    } else if let Some(first) = r.errors.first() {
        failed(match r.errors.len() {
            1 => first.clone(),
            n => format!("{n} files couldn't be extracted. {first}"),
        })
    } else {
        hr.ok().map_err(|e| Fail::Error(e.message()))
    };
    (files, out)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn names_stay_inside_and_fit_windows() {
        let s = |p: &str| segments(p).map(|v| v.join("|"));
        assert_eq!(s("./a/b.txt").as_deref(), Some("a|b.txt"));
        assert_eq!(s(r"\\a\\b").as_deref(), Some("a|b"));
        assert_eq!(s("C:/x").as_deref(), Some("C_|x"));
        assert_eq!(s("a/../../x"), None);
        assert_eq!(s("a/f.txt:ads").as_deref(), Some("a|f.txt_ads"));
        assert_eq!((safe_name("nul.txt"), safe_name("com1"), safe_name("comet"), safe_name("a. ")), ("_nul.txt".into(), "_com1".into(), "comet".into(), "a._".into()));
    }
    #[test]
    fn long_paths() {
        assert_eq!(long(Path::new(r"C:\a")), Path::new(r"\\?\C:\a"));
        assert_eq!(long(Path::new(r"\\srv\s")), Path::new(r"\\?\UNC\srv\s"));
    }
}
