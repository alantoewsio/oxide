//! What a terminal's shell is and what runs in it: the programs a close
//! would end, and the shell's folder and environment, read from outside.
use crate::taskman::nt;
use std::collections::BTreeMap;
use std::path::Path;
use windows::Win32::Foundation::*;
use windows::Win32::System::Diagnostics::Debug::ReadProcessMemory;
use windows::Win32::System::Diagnostics::ToolHelp::*;
use windows::Win32::System::Threading::*;
use windows::core::*;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Shell {
    Cmd,
    /// Windows PowerShell 5.1.
    PowerShell,
    /// PowerShell 7.
    Pwsh,
    /// bash for Windows (Git Bash, MSYS2).
    Bash,
    Wsl,
    Other,
}

/// The program at the start of a command line, and the rest. A path with
/// spaces may lack its quotes, as Windows allows.
pub fn split_command(c: &str) -> (String, &str) {
    let c = c.trim_start();
    if let Some(r) = c.strip_prefix('"') {
        let (a, b) = r.split_once('"').unwrap_or((r, ""));
        return (a.to_string(), b);
    }
    for (i, _) in c.match_indices(' ') {
        let p = &c[..i];
        if p.contains(['\\', '/']) && (Path::new(p).is_file() || Path::new(&format!("{p}.exe")).is_file()) {
            return (p.to_string(), &c[i..]);
        }
    }
    let (a, _) = c.split_once(' ').unwrap_or((c, ""));
    (a.to_string(), &c[a.len()..])
}
pub fn stem(p: &str) -> String {
    let n = p.rsplit(['\\', '/']).next().unwrap_or(p).to_ascii_lowercase();
    n.strip_suffix(".exe").map(str::to_string).unwrap_or(n)
}
pub fn shell_of(command: &str) -> Shell {
    match stem(&split_command(command).0).as_str() {
        "cmd" => Shell::Cmd,
        "powershell" => Shell::PowerShell,
        "pwsh" | "pwsh-preview" => Shell::Pwsh,
        "bash" => Shell::Bash,
        "wsl" => Shell::Wsl,
        _ => Shell::Other,
    }
}

/// Programs that are there without anything going on: shells waiting for a
/// command, and what Windows itself puts beside them.
const IDLE: [&str; 15] =
    ["cmd", "powershell", "pwsh", "pwsh-preview", "bash", "sh", "zsh", "fish", "nu", "wsl", "wslhost", "wslrelay", "conhost", "openconsole", "git-bash"];

struct P {
    pid: u32,
    parent: u32,
    name: String,
}
fn processes() -> Vec<P> {
    let mut v = vec![];
    unsafe {
        let Ok(h) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return v };
        let mut e = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut more = Process32FirstW(h, &mut e).is_ok();
        while more {
            v.push(P { pid: e.th32ProcessID, parent: e.th32ParentProcessID, name: nt::from_wide(&e.szExeFile) });
            more = Process32NextW(h, &mut e).is_ok();
        }
        let _ = CloseHandle(h);
    }
    v
}
fn started(pid: u32) -> Option<u64> {
    let h = nt::open(pid, PROCESS_QUERY_LIMITED_INFORMATION).ok()?;
    let (mut c, mut e, mut k, mut u) = Default::default();
    unsafe { GetProcessTimes(h.0, &mut c, &mut e, &mut k, &mut u) }.ok()?;
    Some((c.dwHighDateTime as u64) << 32 | c.dwLowDateTime as u64)
}
/// Whether a program has windows of its own instead of the console.
fn windowed(pid: u32) -> bool {
    let Ok(h) = nt::open(pid, PROCESS_QUERY_LIMITED_INFORMATION) else { return false };
    let mut b = [0u16; 1024];
    let mut n = b.len() as u32;
    if unsafe { QueryFullProcessImageNameW(h.0, PROCESS_NAME_WIN32, PWSTR(b.as_mut_ptr()), &mut n) }.is_err() {
        return false;
    }
    subsystem(Path::new(&String::from_utf16_lossy(&b[..n as usize]))) == Some(2)
}
/// The subsystem in a program's header: 2 for windows, 3 for the console.
fn subsystem(p: &Path) -> Option<u16> {
    use std::io::Read;
    let mut b = vec![];
    std::fs::File::open(p).ok()?.take(4096).read_to_end(&mut b).ok()?;
    let r = nt::Raw(&b);
    let pe = r.u32(0x3c) as usize;
    (r.u32(pe) == 0x4550).then(|| r.u16(pe + 24 + 68))
}

/// The console programs running under the shell `pid`, by name. `root` says
/// the process itself is one too, not a shell.
pub fn programs(pid: u32, root: bool) -> Vec<String> {
    let all = processes();
    let mut found: Vec<String> = vec![];
    let mut add = |n: &str| {
        let n = n.len().checked_sub(4).filter(|i| n.is_char_boundary(*i) && n[*i..].eq_ignore_ascii_case(".exe")).map_or(n, |i| &n[..i]).to_string();
        if !found.contains(&n) {
            found.push(n);
        }
    };
    let mut look = vec![pid];
    let mut seen = vec![pid];
    if let Some(p) = all.iter().find(|p| p.pid == pid).filter(|p| root && !IDLE.contains(&stem(&p.name).as_str())) {
        add(&p.name);
    }
    while let Some(up) = look.pop() {
        let since = started(up);
        for p in all.iter().filter(|p| p.parent == up && p.pid != 0) {
            // A number used again: that parent was another process.
            let ours = !matches!((since, started(p.pid)), (Some(a), Some(b)) if b < a);
            if seen.contains(&p.pid) || !ours || windowed(p.pid) {
                continue;
            }
            seen.push(p.pid);
            look.push(p.pid);
            if !IDLE.contains(&stem(&p.name).as_str()) {
                add(&p.name);
            }
        }
    }
    found
}

/// A process's current folder and environment, out of its own memory. Only
/// 64-bit processes; the layout is the one of 64-bit Windows 10 and 11.
pub fn inside(pid: u32) -> Option<(String, BTreeMap<String, String>)> {
    let h = nt::open(pid, PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ).ok()?;
    let mut wow = BOOL(0);
    unsafe { IsWow64Process(h.0, &mut wow) }.ok()?;
    if wow.as_bool() {
        return None;
    }
    let read = |at: u64, n: usize| {
        let mut b = vec![0u8; n];
        let mut got = 0;
        let ok = at != 0 && unsafe { ReadProcessMemory(h.0, at as _, b.as_mut_ptr() as _, n, Some(&mut got)) }.is_ok();
        (ok && got == n).then_some(b)
    };
    let mut basic = [0u64; 6];
    let mut n = 0;
    if unsafe { nt::NtQueryInformationProcess(h.0, 0, basic.as_mut_ptr() as _, 48, &mut n) } < 0 {
        return None;
    }
    let params = nt::Raw(&read(basic[1] + 0x20, 8)?).u64(0);
    let head = read(params, 0x400)?;
    let head = nt::Raw(&head);
    let dir = nt::wide(&read(head.u64(0x40), head.u16(0x38) as usize)?);
    let env = read(head.u64(0x80), (head.u64(0x3f0) as usize).min(1 << 20))?;
    let text: Vec<u16> = env.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    let vars = text
        .split(|c| *c == 0)
        .take_while(|v| !v.is_empty())
        .filter_map(|v| {
            // "=C:=C:\x" keeps the folder of each drive; it is no variable.
            let v = String::from_utf16_lossy(v);
            v.split_once('=').filter(|x| !x.0.is_empty()).map(|(k, v)| (k.to_string(), v.to_string()))
        })
        .collect();
    let dir = if dir.len() > 3 { dir.trim_end_matches('\\').to_string() } else { dir };
    Some((dir, vars))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::windows::process::CommandExt;
    #[test]
    fn shells_are_known_by_their_command() {
        for (c, s) in [
            (r#""C:\Program Files\PowerShell\7\pwsh.exe" -NoLogo"#, Shell::Pwsh),
            (r"C:\WINDOWS\System32\WindowsPowerShell\v1.0\powershell.exe", Shell::PowerShell),
            (r"C:\Windows\System32\cmd.exe /k x", Shell::Cmd),
            ("wsl.exe -d Ubuntu", Shell::Wsl),
            (r#""C:/Program Files/Git/bin/bash.exe" -i -l"#, Shell::Bash),
            ("python", Shell::Other),
        ] {
            assert_eq!(shell_of(c), s, "{c}");
        }
        assert_eq!(split_command(r#""a b" -x"#), ("a b".to_string(), " -x"));
        assert_eq!(split_command("cmd"), ("cmd".to_string(), ""));
    }
    #[test]
    fn finds_what_runs_in_a_shell() {
        let run = |args: &str| std::process::Command::new("cmd.exe").raw_arg(args).current_dir(r"C:\Windows").env("OXIDE_TEST_VAR", "a=b").creation_flags(0x0800_0000).stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::null()).spawn().unwrap();
        let (mut busy, mut idle) = (run("/c ping -n 30 127.0.0.1"), run("/k"));
        std::thread::sleep(std::time::Duration::from_millis(1200));
        assert_eq!(programs(busy.id(), false), ["PING"].map(String::from));
        assert!(programs(idle.id(), false).is_empty());
        assert!(programs(idle.id(), true).is_empty());
        let (dir, env) = inside(idle.id()).unwrap();
        assert!(dir.eq_ignore_ascii_case(r"C:\Windows"), "{dir}");
        assert_eq!(env.get("OXIDE_TEST_VAR").map(String::as_str), Some("a=b"));
        let _ = std::process::Command::new("taskkill").args(["/f", "/t", "/pid", &busy.id().to_string()]).output();
        let _ = (busy.wait(), idle.kill(), idle.wait());
    }
}
