//! PowerShell 7 for the settings page: which version is installed, which
//! is the newest release, and the command that installs or updates it.
use super::config::pwsh_installs;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use windows::Win32::Storage::FileSystem::*;
use windows::core::*;

const NO_WINDOW: u32 = 0x0800_0000;
pub const WINGET_ID: &str = "Microsoft.PowerShell";
const RELEASES: &str = "https://api.github.com/repos/PowerShell/PowerShell/releases/latest";
pub const DOWNLOAD_PAGE: &str = "https://aka.ms/powershell-release?tag=stable";

/// The product version of an executable, such as "7.4.6".
pub fn file_version(exe: &Path) -> Option<String> {
    let name = HSTRING::from(exe.as_os_str());
    unsafe {
        let n = GetFileVersionInfoSizeW(&name, None);
        if n == 0 {
            return None;
        }
        let mut buf = vec![0u8; n as usize];
        GetFileVersionInfoW(&name, None, n, buf.as_mut_ptr() as _).ok()?;
        let (mut p, mut len) = (std::ptr::null_mut(), 0u32);
        if !VerQueryValueW(buf.as_ptr() as _, w!("\\"), &mut p, &mut len).as_bool() || p.is_null() {
            return None;
        }
        let f = &*(p as *const VS_FIXEDFILEINFO);
        let v = [f.dwProductVersionMS >> 16, f.dwProductVersionMS & 0xffff, f.dwProductVersionLS >> 16];
        Some(format!("{}.{}.{}", v[0], v[1], v[2]))
    }
}

#[derive(Clone, Debug, Default)]
pub struct Installed {
    pub version: String,
    pub exe: PathBuf,
}
/// The best installed PowerShell 7, as the terminal profiles rank them.
pub fn installed() -> Option<Installed> {
    let p = pwsh_installs().into_iter().find(|p| !p.preview)?;
    let version = file_version(&p.exe).unwrap_or_else(|| p.version.iter().map(u32::to_string).collect::<Vec<_>>().join("."));
    Some(Installed { version, exe: p.exe })
}

/// The newest stable release on GitHub, such as "7.5.4". Asked with the
/// curl.exe that comes with Windows, so Oxide needs no network code.
pub fn latest() -> std::result::Result<String, String> {
    let curl = PathBuf::from(crate::shell::expand(r"%SystemRoot%\System32\curl.exe"));
    let out = std::process::Command::new(curl)
        .args(["-s", "-f", "-L", "--max-time", "15", "-H", "User-Agent: Oxide", "-H", "Accept: application/vnd.github+json", RELEASES])
        .creation_flags(NO_WINDOW)
        .output()
        .map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err("Couldn't reach GitHub to check for the newest version.".into());
    }
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).map_err(|e| e.to_string())?;
    let tag = v["tag_name"].as_str().ok_or("GitHub's answer had no version in it.")?;
    Ok(tag.trim_start_matches(['v', 'V']).to_string())
}

/// True when version `a` is newer than `b` (numeric parts, "7.10" > "7.9").
pub fn newer(a: &str, b: &str) -> bool {
    let parts = |s: &str| s.split(['.', '-']).map(|x| x.parse::<u32>().unwrap_or(0)).collect::<Vec<_>>();
    let (mut x, mut y) = (parts(a), parts(b));
    let n = x.len().max(y.len());
    x.resize(n, 0);
    y.resize(n, 0);
    x > y
}

pub fn winget() -> Option<PathBuf> {
    let local = PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join(r"Microsoft\WindowsApps\winget.exe");
    if local.exists() {
        return Some(local);
    }
    std::env::var_os("PATH").and_then(|p| std::env::split_paths(&p).map(|d| d.join("winget.exe")).find(|f| f.exists()))
}

/// The command line that installs or updates PowerShell, shown in a
/// terminal tab so the user sees its progress and any prompts.
pub fn install_command(update: bool) -> Option<String> {
    let w = winget()?;
    let verb = if update { "upgrade" } else { "install" };
    Some(format!("\"{}\" {verb} --id {WINGET_ID} --exact --source winget", w.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn versions() {
        assert!(newer("7.10.0", "7.9.3"));
        assert!(newer("7.5", "7.4.9"));
        assert!(!newer("7.4.6", "7.4.6"));
        assert!(!newer("7.4", "7.4.0"));
    }
    #[test]
    fn reads_file_versions() {
        let v = file_version(Path::new(&crate::shell::expand(r"%SystemRoot%\System32\cmd.exe"))).unwrap();
        assert!(v.starts_with("10.0."), "{v}");
    }
}
