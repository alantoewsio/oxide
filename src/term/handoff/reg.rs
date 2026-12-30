//! Whether Windows hands new consoles to Oxide, and changing that. Everything
//! is per user (HKCU). Windows reads a pair of classes: a console host, which
//! is always the installed Windows Terminal's here, and a terminal.
use super::test;
use crate::settings as cfg;
use windows::Win32::Foundation::*;
use windows::Win32::Storage::Packaging::Appx::GetPackagesByPackageFamily;
use windows::Win32::System::Registry::*;
use windows::core::*;

/// OpenConsole of release builds of Windows Terminal.
const CONSOLE: &str = "{2EACA947-7F5F-4CFA-BA87-8F7FBEEFBE69}";
const WINDOWS_TERMINAL: &str = "{E12CFF52-A866-4C77-9A90-F570A7AA2C6B}";
const CONHOST: &str = "{B23D10C0-E52E-411E-9D5B-C09FDF709C7D}";
const UNSET: &str = "{00000000-0000-0000-0000-000000000000}";
/// The first Windows Terminal that calls ITerminalHandoff3.
const NEEDS: (u32, u32) = (1, 22);
const NAMES: [&str; 2] = ["DelegationConsole", "DelegationTerminal"];

#[derive(Debug, PartialEq, Clone, Copy)]
pub enum Status {
    /// New consoles come to this copy of Oxide.
    Ours,
    /// They go elsewhere: who has them now.
    Not(&'static str),
    /// Windows Terminal is missing or too old, so Oxide can't get them.
    NoWindowsTerminal,
}

/// The tests work on a key of their own instead of the real ones.
fn root() -> &'static str {
    if test() { r"Software\Oxide handoff test\" } else { "" }
}
fn startup() -> String {
    format!(r"{}Console\%%Startup", root())
}
fn class() -> String {
    format!(r"{}Software\Classes\CLSID\{{{:?}}}", root(), super::class())
}
fn ours() -> String {
    format!("{{{:?}}}", super::class())
}
fn command() -> String {
    format!("\"{}\"", std::env::current_exe().unwrap_or_default().display())
}

fn read(key: &str, name: Option<&str>) -> Option<String> {
    let (key, name) = (HSTRING::from(key), name.map(HSTRING::from));
    let mut b = [0u16; 1024];
    let mut n = size_of_val(&b) as u32;
    let r = unsafe { RegGetValueW(HKEY_CURRENT_USER, &key, name.as_ref().map_or(PCWSTR::null(), |n| PCWSTR(n.as_ptr())), RRF_RT_REG_SZ, None, Some(b.as_mut_ptr() as _), Some(&mut n)) };
    r.is_ok().then(|| String::from_utf16_lossy(&b[..(n as usize / 2).saturating_sub(1)]))
}
fn write(key: &str, name: Option<&str>, value: &str) -> Result<()> {
    let (key, name) = (HSTRING::from(key), name.map(HSTRING::from));
    let v: Vec<u16> = value.encode_utf16().chain([0]).collect();
    unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, &key, name.as_ref().map_or(PCWSTR::null(), |n| PCWSTR(n.as_ptr())), REG_SZ.0, Some(v.as_ptr() as _), v.len() as u32 * 2).ok() }
}
fn remove(key: &str, name: &str) -> Result<()> {
    match unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, &HSTRING::from(key), &HSTRING::from(name)) } {
        ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => Ok(()),
        r => r.ok(),
    }
}
fn same(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

/// "Microsoft.WindowsTerminal_1.25.3521.0_x64__8wekyb3d8bbwe" to (1, 25).
fn version(package: &str) -> Option<(u32, u32)> {
    let mut v = package.split('_').nth(1)?.split('.');
    Some((v.next()?.parse().ok()?, v.next()?.parse().ok()?))
}
fn has_windows_terminal() -> bool {
    unsafe {
        let family = w!("Microsoft.WindowsTerminal_8wekyb3d8bbwe");
        let (mut n, mut len) = (0, 0);
        let _ = GetPackagesByPackageFamily(family, &mut n, None, &mut len, None);
        if n == 0 {
            return false;
        }
        let mut names = vec![PWSTR::null(); n as usize];
        let mut text = vec![0u16; len as usize];
        GetPackagesByPackageFamily(family, &mut n, Some(names.as_mut_ptr()), &mut len, Some(PWSTR(text.as_mut_ptr()))).is_ok()
            && names.iter().take(n as usize).filter_map(|p| p.to_string().ok()).filter_map(|p| version(&p)).any(|v| v >= NEEDS)
    }
}

pub fn status() -> Status {
    if !has_windows_terminal() {
        return Status::NoWindowsTerminal;
    }
    let [console, terminal] = NAMES.map(|n| read(&startup(), Some(n)).unwrap_or(UNSET.into()));
    // As Windows reads the pair: one half missing means neither counts.
    if same(&console, UNSET) || same(&terminal, UNSET) {
        return Status::Not("Windows chooses the terminal");
    }
    if same(&console, CONHOST) || same(&terminal, CONHOST) {
        return Status::Not("Windows Console Host has them");
    }
    if same(&terminal, &ours()) {
        let here = read(&format!(r"{}\LocalServer32", class()), None).is_some_and(|c| same(&c, &command()));
        return match (here, same(&console, CONSOLE)) {
            (true, true) => Status::Ours,
            (false, _) => Status::Not("another copy of Oxide has them"),
            _ => Status::Not("its registration is incomplete"),
        };
    }
    Status::Not(if same(&terminal, WINDOWS_TERMINAL) { "Windows Terminal has them" } else { "another terminal has them" })
}

/// Makes this copy of Oxide the default terminal and notes what was before.
pub fn register() -> Result<()> {
    let before = NAMES.map(|n| read(&startup(), Some(n)));
    if !before[1].as_ref().is_some_and(|t| same(t, &ours())) {
        cfg::set_quietly(cfg::DEFAULT_TERMINAL_BEFORE, &before.map(|v| v.unwrap_or("-".into())).join("|"));
    }
    // The class first, so Windows never finds the pair without it.
    write(&class(), None, "Oxide terminal")?;
    write(&format!(r"{}\LocalServer32", class()), None, &command())?;
    write(&startup(), Some(NAMES[0]), CONSOLE)?;
    write(&startup(), Some(NAMES[1]), &ours())
}

/// Puts back what was there before, unless something else took over since.
pub fn unregister() -> Result<()> {
    if read(&startup(), Some(NAMES[1])).is_some_and(|t| same(&t, &ours())) {
        let before = cfg::get(cfg::DEFAULT_TERMINAL_BEFORE);
        let old = before.split_once('|').unwrap_or((UNSET, UNSET));
        // The terminal first: from then on Oxide gets no more consoles.
        for (n, v) in [(NAMES[1], old.1), (NAMES[0], old.0)] {
            if v == "-" { remove(&startup(), n)? } else { write(&startup(), Some(n), v)? }
        }
    }
    cfg::set_quietly(cfg::DEFAULT_TERMINAL_BEFORE, "");
    match unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(class())) } {
        ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => Ok(()),
        r => r.ok(),
    }
}

/// For uninstalling: another copy's registration is left alone.
pub fn unregister_this_copy() {
    if read(&format!(r"{}\LocalServer32", class()), None).is_some_and(|c| same(&c, &command()))
        && let Err(e) = unregister()
    {
        crate::session::log(&format!("default terminal: {e}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reads_package_versions() {
        assert_eq!(version("Microsoft.WindowsTerminal_1.25.3521.0_x64__8wekyb3d8bbwe"), Some((1, 25)));
        assert!(version("Microsoft.WindowsTerminal_1.21.3231.0_x64__8wekyb3d8bbwe") < Some(NEEDS));
        assert_eq!(version("nonsense"), None);
    }
}
