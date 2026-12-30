//! Thin, safe-ish wrappers over the Windows shell: item ID lists, names,
//! icons, and the helper threads that keep slow locations off the UI thread.
use crate::gfx::Image;
use std::path::PathBuf;
use windows::Win32::Foundation::*;
use windows::Win32::Storage::FileSystem::FILE_FLAGS_AND_ATTRIBUTES;
use windows::Win32::System::Com::*;
use windows::Win32::System::Environment::ExpandEnvironmentStringsW;
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::{HICON, PostMessageW};
use windows::core::*;

pub const HOME: &str = "shell:::{F874310E-B6B7-47DC-BC84-B9E6B38F5903}";
pub const THIS_PC: &str = "shell:::{20D04FE0-3AEA-1069-A2D8-08002B30309D}";
pub const RECYCLE_BIN: &str = "::{645FF040-5081-101B-9F08-00AA002F954E}";

/// An owned absolute item ID list. It is plain memory, so moving it between
/// threads is sound.
pub struct Pidl(*mut ITEMIDLIST);
unsafe impl Send for Pidl {}
impl Pidl {
    /// Takes ownership of a CoTaskMem allocation.
    pub unsafe fn own(p: *mut ITEMIDLIST) -> Option<Pidl> {
        (!p.is_null()).then_some(Pidl(p))
    }
    pub unsafe fn copy(p: *const ITEMIDLIST) -> Option<Pidl> {
        if p.is_null() { None } else { unsafe { Pidl::own(ILClone(p)) } }
    }
    pub fn ptr(&self) -> *const ITEMIDLIST {
        self.0
    }
    pub fn of(item: &IShellItem) -> Option<Pidl> {
        unsafe { Pidl::own(SHGetIDListFromObject(item).ok()?) }
    }
    pub fn item(&self) -> Result<IShellItem> {
        unsafe { SHCreateItemFromIDList(self.0) }
    }
    pub fn name(&self, kind: SIGDN) -> Option<String> {
        unsafe { SHGetNameFromIDList(self.0, kind).ok().map(take) }
    }
    pub fn title(&self) -> String {
        self.name(SIGDN_NORMALDISPLAY).unwrap_or_default()
    }
    pub fn parsing(&self) -> String {
        self.name(SIGDN_DESKTOPABSOLUTEPARSING).unwrap_or_default()
    }
    pub fn path(&self) -> Option<String> {
        self.name(SIGDN_FILESYSPATH)
    }
    pub fn is_root(&self) -> bool {
        unsafe { (*self.0).mkid.cb == 0 }
    }
    pub fn parent(&self) -> Option<Pidl> {
        if self.is_root() {
            return None;
        }
        let p = self.clone();
        unsafe {
            let _ = ILRemoveLastID(Some(p.0));
        }
        Some(p)
    }
    pub fn same(&self, o: &Pidl) -> bool {
        unsafe { ILIsEqual(self.0, o.0).as_bool() }
    }
    pub fn parse(s: &str) -> Result<Pidl> {
        let mut p = std::ptr::null_mut();
        unsafe {
            SHParseDisplayName(&HSTRING::from(s), None, &mut p, 0, None)?;
            Pidl::own(p).ok_or_else(|| E_FAIL.into())
        }
    }
    /// Finds a special folder by the name shown to the user, such as "This PC".
    pub fn named(name: &str) -> Option<Pidl> {
        const CONTROL_PANEL: &str = "::{26EE0668-A00A-44D7-9371-BEB064C98683}";
        const NETWORK: &str = "::{F02C1A0D-BE21-4350-88B0-7367FC96EF3C}";
        let known = [HOME, THIS_PC, RECYCLE_BIN, CONTROL_PANEL, NETWORK, "shell:Desktop", "shell:Downloads", "shell:Personal"];
        let more = ["shell:My Pictures", "shell:My Music", "shell:My Video", "shell:Libraries"];
        known.iter().chain(&more).filter_map(|s| Pidl::parse(s).ok()).find(|p| p.title().eq_ignore_ascii_case(name))
    }
    pub fn small_icon(&self) -> Option<Image> {
        self.icon(SHGFI_SMALLICON)
    }
    fn icon(&self, size: SHGFI_FLAGS) -> Option<Image> {
        let mut fi = SHFILEINFOW::default();
        unsafe {
            SHGetFileInfoW(
                PCWSTR(self.0 as _),
                FILE_FLAGS_AND_ATTRIBUTES(0),
                Some(&mut fi),
                size_of::<SHFILEINFOW>() as u32,
                SHGFI_PIDL | SHGFI_ICON | size | SHGFI_ADDOVERLAYS,
            );
        }
        Image::from_icon(fi.hIcon)
    }
}
impl Clone for Pidl {
    fn clone(&self) -> Self {
        unsafe { Pidl(ILClone(self.0)) }
    }
}
impl Drop for Pidl {
    fn drop(&mut self) {
        unsafe { CoTaskMemFree(Some(self.0 as _)) }
    }
}

/// State that belongs to the UI thread inside a COM object. COM keeps calls on
/// that thread (the objects are not agile); this checks it instead of trusting
/// it, which is what makes the `Send` and `Sync` promises below true.
pub struct Sta<T> {
    owner: std::thread::ThreadId,
    value: std::mem::ManuallyDrop<T>,
}
unsafe impl<T> Send for Sta<T> {}
unsafe impl<T> Sync for Sta<T> {}
impl<T> Sta<T> {
    pub fn new(value: T) -> Sta<T> {
        Sta { owner: std::thread::current().id(), value: std::mem::ManuallyDrop::new(value) }
    }
}
impl<T> std::ops::Deref for Sta<T> {
    type Target = T;
    fn deref(&self) -> &T {
        assert_eq!(self.owner, std::thread::current().id(), "UI object used from another thread");
        &self.value
    }
}
impl<T> Drop for Sta<T> {
    fn drop(&mut self) {
        // Released on a foreign thread: leaking is safe, dropping is not.
        if self.owner == std::thread::current().id() {
            unsafe { std::mem::ManuallyDrop::drop(&mut self.value) }
        }
    }
}

/// Converts and frees a CoTaskMem string.
pub fn take(p: PWSTR) -> String {
    if p.is_null() {
        return String::new();
    }
    unsafe {
        let s = String::from_utf16_lossy(p.as_wide());
        CoTaskMemFree(Some(p.0 as _));
        s
    }
}

pub fn expand(s: &str) -> String {
    let h = HSTRING::from(s);
    unsafe {
        let n = ExpandEnvironmentStringsW(&h, None);
        let mut b = vec![0u16; n as usize + 1];
        let n = ExpandEnvironmentStringsW(&h, Some(&mut b)) as usize;
        String::from_utf16_lossy(&b[..n.saturating_sub(1)])
    }
}

/// Resolves "@file.dll,-123" resource strings; other text passes through.
pub fn indirect(s: &str) -> String {
    if !s.starts_with('@') {
        return s.to_string();
    }
    let mut b = [0u16; 512];
    unsafe {
        match SHLoadIndirectString(&HSTRING::from(s), &mut b, None) {
            Ok(()) => String::from_utf16_lossy(&b[..b.iter().position(|c| *c == 0).unwrap_or(0)]),
            Err(_) => String::new(),
        }
    }
}

/// Loads an icon from an "path,index" location string.
pub fn icon_at(loc: &str, size: u32) -> Option<Image> {
    let loc = expand(loc.trim_start_matches('@'));
    let (file, idx) = match loc.rsplit_once(',') {
        Some((f, i)) if i.trim().parse::<i32>().is_ok() => (f.to_string(), i.trim().parse().unwrap()),
        _ => (loc, 0),
    };
    let mut h = HICON::default();
    unsafe {
        SHDefExtractIconW(&HSTRING::from(file.trim_matches('"')), idx, 0, Some(&mut h), None, size).ok().ok()?;
    }
    Image::from_icon(h)
}

/// What the user typed in the address bar, normalised for the shell parser.
pub fn clean_address(s: &str) -> String {
    let s = expand(s.trim().trim_matches('"'));
    // "C:" means the drive's root here, not the process's current directory.
    if s.len() == 2 && s.ends_with(':') { s + "\\" } else { s }
}

/// Runs `job` on its own COM thread and posts its boxed result to `hwnd`.
/// The UI never waits, so an unreachable network path cannot freeze it.
pub fn background<T: Send + 'static>(hwnd: HWND, msg: u32, job: impl FnOnce() -> T + Send + 'static) {
    let h = hwnd.0 as isize;
    let _ = std::thread::Builder::new().name("oxide-worker".into()).spawn(move || unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        let p = Box::into_raw(Box::new(job()));
        if PostMessageW(Some(HWND(h as _)), msg, WPARAM(0), LPARAM(p as isize)).is_err() {
            drop(Box::from_raw(p));
        }
        CoUninitialize();
    });
}

/// Oxide runs with a data folder of its own, for a test or a trial. Such a
/// copy leaves what belongs to all of Windows alone: file types, the taskbar
/// button's menu.
pub fn apart() -> bool {
    std::env::var_os("OXIDE_DATA_DIR").is_some()
}
pub fn data_dir() -> PathBuf {
    let d = PathBuf::from(std::env::var_os("OXIDE_DATA_DIR").unwrap_or_else(|| {
        let mut p = PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_default());
        p.push("Oxide");
        p.into()
    }));
    let _ = std::fs::create_dir_all(&d);
    d
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn addresses() {
        assert_eq!(clean_address(" \"C:\\a b\" "), "C:\\a b");
        assert_eq!(clean_address("c:"), "c:\\");
        assert!(!clean_address("%SystemRoot%").contains('%'));
    }
    #[test]
    fn pidl_parents_and_equality() {
        let w = Pidl::parse("C:\\Windows\\System32").unwrap();
        let p = w.parent().unwrap();
        assert!(p.path().unwrap().eq_ignore_ascii_case("C:\\Windows"));
        assert!(p.same(&Pidl::parse("C:\\Windows").unwrap()));
        assert!(Pidl::parse("C:\\no such folder here").is_err());
        let (mut n, mut c) = (0, Some(w));
        while let Some(x) = c { n += 1; c = x.parent(); }
        assert_eq!(n, 5); // Desktop, This PC, C:, Windows, System32
    }
}
