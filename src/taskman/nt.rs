//! The parts of ntdll, gdi32 and srumapi that the Windows metadata leaves out,
//! and small readers for the registry and for variable-length buffers. The
//! layouts are the ones the Windows 10 and 11 kernels use on 64-bit PCs.
use std::ffi::c_void;
use windows::Win32::Foundation::*;
use windows::Win32::System::Registry::*;
use windows::core::*;

#[link(name = "ntdll", kind = "raw-dylib")]
unsafe extern "system" {
    pub fn NtQuerySystemInformation(class: u32, buf: *mut c_void, len: u32, ret: *mut u32) -> i32;
    pub fn NtQuerySystemInformationEx(class: u32, input: *const c_void, input_len: u32, buf: *mut c_void, len: u32, ret: *mut u32) -> i32;
    pub fn NtResumeProcess(h: HANDLE) -> i32;
    pub fn NtQueryInformationProcess(h: HANDLE, class: u32, buf: *mut c_void, len: u32, ret: *mut u32) -> i32;
}
#[link(name = "gdi32", kind = "raw-dylib")]
unsafe extern "system" {
    pub fn D3DKMTOpenAdapterFromLuid(a: *mut OpenLuid) -> i32;
    pub fn D3DKMTQueryAdapterInfo(a: *const AdapterInfo) -> i32;
    pub fn D3DKMTCloseAdapter(h: *const u32) -> i32;
}
#[link(name = "srumapi", kind = "raw-dylib")]
unsafe extern "system" {
    /// kind, start, end (SYSTEMTIME), flags, out: a set of records.
    pub fn SruQueryStats(kind: u32, from: *const SYSTEMTIME, to: *const SYSTEMTIME, flags: u32, out: *mut *mut SruSet) -> u32;
    pub fn SruFreeRecordSet(set: *mut SruSet) -> u32;
}

#[repr(C)]
#[derive(Default)]
pub struct OpenLuid {
    pub luid: LUID,
    pub adapter: u32,
}
#[repr(C)]
pub struct AdapterInfo {
    pub adapter: u32,
    pub kind: u32,
    pub data: *mut c_void,
    pub size: u32,
}

#[repr(C)]
pub struct SruSet {
    pub count: u32,
    pub records: *const SruRecord,
}
#[repr(C)]
pub struct SruRecord {
    pub time: SYSTEMTIME,
    /// 0: a program by path, 1: a service, 2: a package.
    pub app_kind: u32,
    pub app: PCWSTR,
    pub sid_len: u32,
    pub sid: *const u8,
    pub count: u16,
    pub fields: *const SruField,
}
#[repr(C)]
pub struct SruField {
    pub id: u16,
    pub value: u64,
    pub extra: u64,
}

/// Bytes read at fixed offsets; anything out of range reads as zero.
#[derive(Clone, Copy)]
pub struct Raw<'a>(pub &'a [u8]);
impl<'a> Raw<'a> {
    fn get<const N: usize>(&self, at: usize) -> [u8; N] {
        self.0.get(at..at + N).and_then(|b| b.try_into().ok()).unwrap_or([0; N])
    }
    pub fn u8(&self, at: usize) -> u8 {
        self.get::<1>(at)[0]
    }
    pub fn u16(&self, at: usize) -> u16 {
        u16::from_le_bytes(self.get(at))
    }
    pub fn u32(&self, at: usize) -> u32 {
        u32::from_le_bytes(self.get(at))
    }
    pub fn u64(&self, at: usize) -> u64 {
        u64::from_le_bytes(self.get(at))
    }
    pub fn from(&self, at: usize) -> Raw<'a> {
        Raw(self.0.get(at..).unwrap_or(&[]))
    }
    /// A UNICODE_STRING at `at` whose text lies inside this same buffer.
    pub fn ustr(&self, at: usize) -> String {
        let n = self.u16(at) as usize;
        let off = (self.u64(at + 8) as usize).wrapping_sub(self.0.as_ptr() as usize);
        self.0.get(off..off.saturating_add(n)).map(wide).unwrap_or_default()
    }
}
pub fn wide(b: &[u8]) -> String {
    let u: Vec<u16> = b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    from_wide(&u)
}
pub fn from_wide(u: &[u16]) -> String {
    String::from_utf16_lossy(&u[..u.iter().position(|c| *c == 0).unwrap_or(u.len())])
}

/// Calls NtQuerySystemInformation with a buffer that grows until it fits. The
/// buffer is made of u64 so every structure in it is aligned.
pub fn system(class: u32, buf: &mut Vec<u64>) -> Option<usize> {
    if buf.is_empty() {
        buf.resize(1 << 13, 0);
    }
    for _ in 0..12 {
        let mut n = 0;
        let r = unsafe { NtQuerySystemInformation(class, buf.as_mut_ptr() as _, (buf.len() * 8) as u32, &mut n) };
        if r >= 0 {
            return Some((n as usize).min(buf.len() * 8));
        }
        // STATUS_INFO_LENGTH_MISMATCH, STATUS_BUFFER_TOO_SMALL
        if r as u32 != 0xC0000004 && r as u32 != 0xC0000023 {
            return None;
        }
        let want = (n as usize / 8 + 4096).max(buf.len() * 2);
        buf.resize(want, 0);
    }
    None
}
pub fn bytes(buf: &[u64], len: usize) -> &[u8] {
    unsafe { std::slice::from_raw_parts(buf.as_ptr() as *const u8, len.min(buf.len() * 8)) }
}

/// An open registry key, closed when dropped.
pub struct Key(HKEY);
impl Drop for Key {
    fn drop(&mut self) {
        unsafe {
            let _ = RegCloseKey(self.0);
        }
    }
}
impl Key {
    pub fn open(root: HKEY, path: &str) -> Option<Key> {
        let mut k = HKEY::default();
        unsafe { RegOpenKeyExW(root, &HSTRING::from(path), None, KEY_READ, &mut k) }.is_ok().then_some(Key(k))
    }
    pub fn keys(&self) -> Vec<String> {
        let mut v = vec![];
        let mut b = [0u16; 256];
        for i in 0.. {
            let mut n = b.len() as u32;
            if unsafe { RegEnumKeyExW(self.0, i, Some(PWSTR(b.as_mut_ptr())), &mut n, None, None, None, None) }.is_err() {
                break;
            }
            v.push(String::from_utf16_lossy(&b[..n as usize]));
        }
        v
    }
    pub fn names(&self) -> Vec<String> {
        let mut v = vec![];
        let mut b = vec![0u16; 16384];
        for i in 0.. {
            let mut n = b.len() as u32;
            if unsafe { RegEnumValueW(self.0, i, Some(PWSTR(b.as_mut_ptr())), &mut n, None, None, None, None) }.is_err() {
                break;
            }
            v.push(String::from_utf16_lossy(&b[..n as usize]));
        }
        v
    }
    pub fn data(&self, name: &str) -> Option<Vec<u8>> {
        let (name, mut n) = (HSTRING::from(name), 0u32);
        unsafe {
            if RegQueryValueExW(self.0, &name, None, None, None, Some(&mut n)).is_err() {
                return None;
            }
            let mut b = vec![0u8; n as usize];
            if RegQueryValueExW(self.0, &name, None, None, Some(b.as_mut_ptr()), Some(&mut n)).is_err() {
                return None;
            }
            b.truncate(n as usize);
            Some(b)
        }
    }
    pub fn text(&self, name: &str) -> Option<String> {
        self.data(name).map(|b| wide(&b))
    }
    pub fn num(&self, name: &str) -> Option<u64> {
        let b = self.data(name)?;
        match b.len() {
            4 => Some(Raw(&b).u32(0) as u64),
            8 => Some(Raw(&b).u64(0)),
            _ => None,
        }
    }
}
/// Writes a binary value, creating the key if needed.
pub fn write_binary(root: HKEY, path: &str, name: &str, data: &[u8]) -> Result<()> {
    unsafe { RegSetKeyValueW(root, &HSTRING::from(path), &HSTRING::from(name), REG_BINARY.0, Some(data.as_ptr() as _), data.len() as u32).ok() }
}
pub fn write_dword(root: HKEY, path: &str, name: &str, v: u32) -> Result<()> {
    unsafe { RegSetKeyValueW(root, &HSTRING::from(path), &HSTRING::from(name), REG_DWORD.0, Some(&v as *const u32 as _), 4).ok() }
}

/// A process handle, closed when dropped.
pub struct Proc(pub HANDLE);
impl Drop for Proc {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}
pub fn open(pid: u32, access: windows::Win32::System::Threading::PROCESS_ACCESS_RIGHTS) -> Result<Proc> {
    unsafe { windows::Win32::System::Threading::OpenProcess(access, false, pid).map(Proc) }
}

pub fn elevated() -> bool {
    use windows::Win32::Security::*;
    use windows::Win32::System::Threading::*;
    unsafe {
        let mut t = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut t).is_err() {
            return false;
        }
        let (mut e, mut n) = (TOKEN_ELEVATION::default(), 0);
        let r = GetTokenInformation(t, TokenElevation, Some(&mut e as *mut _ as _), size_of::<TOKEN_ELEVATION>() as u32, &mut n);
        let _ = CloseHandle(t);
        r.is_ok() && e.TokenIsElevated != 0
    }
}
