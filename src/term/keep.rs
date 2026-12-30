//! What a terminal tab keeps for the next start: its text with colours, and
//! the environment variables that were changed in it. Its folder is saved
//! with the session. Shells have their prompt tell the current folder; the
//! hook for that is passed when they start, and no profile file is touched.
//!
//! The files are encrypted for this Windows account, because what is on the
//! screen or in the environment may be secret. Closing a tab deletes its file.
use super::run::{Shell, split_command};
use alacritty_terminal::event::{EventListener, OnResize, WindowSize};
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::cell::{Cell, Flags};
use alacritty_terminal::term::{Term, TermMode};
use alacritty_terminal::tty::{ChildEvent, EventedPty, EventedReadWrite, Pty};
use alacritty_terminal::vte::ansi::{Color, NamedColor};
use polling::{Event, PollMode, Poller};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use windows::Win32::Foundation::{HLOCAL, LocalFree};
use windows::Win32::Security::Cryptography::*;
use windows::core::w;

/// Variables that differ from what the shell started with; None: removed.
pub type Changes = BTreeMap<String, Option<String>>;
#[derive(Default, Debug, PartialEq)]
pub struct Kept {
    pub text: String,
    pub env: Changes,
}

// ----- the files -----

fn dir() -> PathBuf {
    let d = crate::shell::data_dir().join("terms");
    let _ = std::fs::create_dir_all(&d);
    d
}
fn file(id: &str) -> PathBuf {
    dir().join(format!("{id}.bin"))
}
pub fn valid(id: &str) -> bool {
    !id.is_empty() && id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
}
pub fn save(id: &str, k: &Kept) {
    let v = json!({ "text": k.text, "env": k.env });
    match crypt(v.to_string().as_bytes(), true) {
        Some(b) => {
            crate::session::write_aside(&file(id), b);
        }
        None => crate::session::log("could not encrypt a terminal's contents, so they aren't kept"),
    }
}
pub fn load(id: &str) -> Option<Kept> {
    let b = crypt(&std::fs::read(file(id)).ok()?, false)?;
    let v: Value = serde_json::from_slice(&b).ok()?;
    let env = v["env"].as_object().map(|o| o.iter().map(|(k, v)| (k.clone(), v.as_str().map(str::to_string))).collect()).unwrap_or_default();
    Some(Kept { text: v["text"].as_str().unwrap_or("").to_string(), env })
}
pub fn forget(id: &str) {
    if valid(id) {
        let _ = std::fs::remove_file(file(id));
    }
}
/// Deletes what no tab refers to. Only when no Oxide window is open.
pub fn sweep(used: &[String]) {
    for e in std::fs::read_dir(dir()).into_iter().flatten().flatten() {
        let id = e.path().file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        if !used.contains(&id) {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// Windows' own encryption with the account's key (DPAPI).
fn crypt(b: &[u8], on: bool) -> Option<Vec<u8>> {
    let i = CRYPT_INTEGER_BLOB { cbData: b.len() as u32, pbData: b.as_ptr() as _ };
    let mut o = CRYPT_INTEGER_BLOB::default();
    unsafe {
        if on {
            CryptProtectData(&i, w!("Oxide terminal"), None, None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut o).ok()?;
        } else {
            CryptUnprotectData(&i, None, None, None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut o).ok()?;
        }
        let v = std::slice::from_raw_parts(o.pbData, o.cbData as usize).to_vec();
        let _ = LocalFree(Some(HLOCAL(o.pbData as _)));
        Some(v)
    }
}

// ----- the text -----

/// The terminal's text and history as a program would print them.
pub fn dump<T: EventListener>(t: &mut Term<T>) -> String {
    if !t.mode().contains(TermMode::ALT_SCREEN) {
        return lines(t);
    }
    // A full-screen program is in front; the text is behind it. Swapping
    // clears the program's screen, so that is put back afterwards.
    let (front, sel) = (t.grid().clone(), t.selection.take());
    t.swap_alt();
    let s = lines(t);
    t.swap_alt();
    *t.grid_mut() = front;
    t.selection = sel;
    s
}
fn blank(c: &Cell) -> bool {
    matches!(c.c, ' ' | '\0') && c.bg == Color::Named(NamedColor::Background) && !c.flags.intersects(Flags::INVERSE | Flags::ALL_UNDERLINES | Flags::STRIKEOUT)
}
fn lines<T>(t: &Term<T>) -> String {
    let g = t.grid();
    let (cols, rows) = (t.columns(), t.screen_lines() as i32);
    let mut out = String::new();
    // Line ends wait, so that empty lines at the end are left out.
    let mut ends = 0;
    let mut style = String::new();
    for l in -(g.history_size() as i32)..rows {
        let row = &g[Line(l)];
        let wrapped = row[Column(cols - 1)].flags.contains(Flags::WRAPLINE);
        let n = if wrapped { cols } else { (0..cols).rev().find(|c| !blank(&row[Column(*c)])).map_or(0, |c| c + 1) };
        if n > 0 {
            (0..std::mem::take(&mut ends)).for_each(|_| out += "\r\n");
        }
        for c in 0..n {
            let cell = &row[Column(c)];
            if cell.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
                continue;
            }
            let s = sgr(cell);
            if s != style {
                out += &format!("\x1b[0{s}m");
                style = s;
            }
            out.push(if cell.c < ' ' { ' ' } else { cell.c });
            out.extend(cell.zerowidth().into_iter().flatten());
        }
        if !wrapped {
            if !style.is_empty() {
                out += "\x1b[0m";
                style.clear();
            }
            ends += 1;
        }
    }
    out
}
fn sgr(c: &Cell) -> String {
    let mut s = String::new();
    for (f, n) in [
        (Flags::BOLD, "1"),
        (Flags::DIM, "2"),
        (Flags::ITALIC, "3"),
        (Flags::UNDERLINE, "4"),
        (Flags::DOUBLE_UNDERLINE, "4:2"),
        (Flags::UNDERCURL, "4:3"),
        (Flags::DOTTED_UNDERLINE, "4:4"),
        (Flags::DASHED_UNDERLINE, "4:5"),
        (Flags::INVERSE, "7"),
        (Flags::HIDDEN, "8"),
        (Flags::STRIKEOUT, "9"),
    ] {
        if c.flags.contains(f) {
            s += &format!(";{n}");
        }
    }
    for (color, base) in [(c.fg, 30), (c.bg, 40)] {
        match color {
            Color::Named(n) if (n as usize) < 8 => s += &format!(";{}", base + n as usize),
            Color::Named(n) if (n as usize) < 16 => s += &format!(";{}", base + 52 + n as usize),
            Color::Named(_) => {}
            Color::Indexed(i) => s += &format!(";{};5;{i}", base + 8),
            Color::Spec(c) => s += &format!(";{};2;{};{};{}", base + 8, c.r, c.g, c.b),
        }
    }
    s
}

// ----- what a shell is started with -----

/// Adds what makes the shell tell its folder, and puts back the variables
/// that were changed in it.
pub fn hook(shell: Shell, cmd: &mut String, env: &mut HashMap<String, String>, back: &Changes, restored: bool) {
    let set = |env: &mut HashMap<String, String>| env.extend(back.iter().filter_map(|(k, v)| Some((k.clone(), v.clone()?))));
    match shell {
        Shell::PowerShell | Shell::Pwsh => {
            if !plain_powershell(split_command(cmd).1) {
                return;
            }
            // After the user's profile has run, or it would undo some of them.
            let v = json!(back).to_string();
            if !back.is_empty() && v.len() < 30_000 {
                env.insert("OXIDE_ENV".into(), v);
            }
            if !cmd.to_ascii_lowercase().contains("-noexit") {
                *cmd += " -NoExit";
            }
            *cmd += &format!(" -Command \"{POWERSHELL}\"");
        }
        Shell::Cmd => {
            set(env);
            let gone: Vec<String> = back.iter().filter(|(k, v)| v.is_none() && !k.contains(['"', '%', '&', '^'])).map(|(k, _)| format!("set \"{k}=\"")).collect();
            if !gone.is_empty() && split_command(cmd).1.trim().is_empty() {
                *cmd += &format!(" /k \"{}\"", gone.join(" & "));
            }
        }
        Shell::Bash | Shell::Wsl => {
            let ours = if shell == Shell::Wsl { WSL } else { BASH };
            let theirs = std::env::var("PROMPT_COMMAND").unwrap_or_default();
            env.insert("PROMPT_COMMAND".into(), if theirs.is_empty() { ours.into() } else { format!("{ours}; {theirs}") });
            if shell == Shell::Wsl {
                let mut list = std::env::var("WSLENV").unwrap_or_default();
                if !list.is_empty() {
                    list.push(':');
                }
                env.insert("WSLENV".into(), list + "PROMPT_COMMAND/u");
            } else if restored {
                // Login shells of MSYS2 go to the home folder without this.
                env.insert("CHERE_INVOKING".into(), "1".into());
            }
        }
        Shell::Other => {}
    }
}
/// Only switches that leave PowerShell at its prompt, so a command can be added.
fn plain_powershell(args: &str) -> bool {
    let mut it = args.split_whitespace();
    while let Some(a) = it.next() {
        match a.to_ascii_lowercase().as_str() {
            "-nologo" | "-nol" | "-noexit" | "-noe" | "-noprofile" | "-nop" | "-login" | "-l" | "-mta" | "-sta" | "-interactive" | "-i" => {}
            "-executionpolicy" | "-ep" | "-ex" => {
                it.next();
            }
            _ => return false,
        }
    }
    true
}
/// The original prompt runs first, so that it still sees `$?`.
const POWERSHELL: &str = "$global:__oxidePrompt=$function:prompt; \
if($env:OXIDE_ENV){try{(ConvertFrom-Json $env:OXIDE_ENV).psobject.Properties|ForEach-Object{[Environment]::SetEnvironmentVariable($_.Name,$_.Value,'Process')}}catch{}; Remove-Item Env:OXIDE_ENV -ErrorAction Ignore}; \
function global:prompt{$p=& $global:__oxidePrompt; try{$l=$ExecutionContext.SessionState.Path.CurrentLocation; if($l.Provider.Name -eq 'FileSystem'){$e=[string][char]27; $Host.UI.Write($e+']9;9;'+$l.ProviderPath+$e+'\\')}}catch{}; $p}";
const BASH: &str = r#"printf '\033]9;9;%s\033\\' "$(pwd -W 2>/dev/null)""#;
const WSL: &str = r#"printf '\033]9;9;//wsl.localhost/%s%s\033\\' "$WSL_DISTRO_NAME" "$PWD""#;

/// A folder as a shell tells it, as Windows writes it.
fn folder(s: &str) -> Option<String> {
    let s = s.trim().trim_matches('"').replace('/', "\\");
    // A drive of this PC as WSL sees it: /mnt/c.
    if let Some(r) = s.strip_prefix(r"\\wsl.localhost\")
        && let Some((_, p)) = r.split_once('\\')
        && let Some(p) = p.strip_prefix(r"mnt\")
        && p.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
        && p.as_bytes().get(1).is_none_or(|c| *c == b'\\')
    {
        return Some(format!("{}:\\{}", p[..1].to_ascii_uppercase(), p[1..].trim_start_matches('\\')));
    }
    (Path::new(&s).is_absolute() && !s.chars().any(char::is_control)).then_some(s)
}

// ----- what the shell tells -----

/// Read from the shell's output on its way to the terminal.
#[derive(Default)]
pub struct Told {
    pub dir: Option<String>,
    /// How many prompts have told a folder.
    pub prompts: usize,
}
#[derive(Default)]
struct Scan {
    esc: bool,
    osc: Option<Vec<u8>>,
}
impl Scan {
    /// Looks for "ESC ] 9 ; 9 ; folder" ended by BEL or ESC \.
    fn feed(&mut self, b: &[u8], told: &Mutex<Told>) {
        for &c in b {
            let esc = std::mem::replace(&mut self.esc, c == 0x1b);
            let ended = c == 7 || esc && c == b'\\';
            match &mut self.osc {
                Some(v) if ended || esc => {
                    if ended
                        && let Some(d) = v.strip_prefix(b"9;9;").and_then(|d| folder(&String::from_utf8_lossy(d)))
                        && let Ok(mut t) = told.lock()
                    {
                        t.dir = Some(d);
                        t.prompts += 1;
                    }
                    self.osc = (esc && c == b']').then(Vec::new);
                }
                Some(v) if c != 0x1b => {
                    v.push(c);
                    if v.len() > 8192 {
                        self.osc = None;
                    }
                }
                Some(_) => {}
                None if esc && c == b']' => self.osc = Some(vec![]),
                None => {}
            }
        }
    }
}

/// The shell's console, with an ear on what it writes.
pub struct Tap {
    pty: Pty,
    scan: Scan,
    told: Arc<Mutex<Told>>,
}
impl Tap {
    pub fn new(pty: Pty, told: Arc<Mutex<Told>>) -> Tap {
        Tap { pty, scan: Scan::default(), told }
    }
}
impl io::Read for Tap {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        let n = self.pty.reader().read(b)?;
        self.scan.feed(&b[..n], &self.told);
        Ok(n)
    }
}
impl EventedReadWrite for Tap {
    type Reader = Tap;
    type Writer = <Pty as EventedReadWrite>::Writer;
    unsafe fn register(&mut self, p: &Arc<Poller>, e: Event, m: PollMode) -> io::Result<()> {
        unsafe { self.pty.register(p, e, m) }
    }
    fn reregister(&mut self, p: &Arc<Poller>, e: Event, m: PollMode) -> io::Result<()> {
        self.pty.reregister(p, e, m)
    }
    fn deregister(&mut self, p: &Arc<Poller>) -> io::Result<()> {
        self.pty.deregister(p)
    }
    fn reader(&mut self) -> &mut Tap {
        self
    }
    fn writer(&mut self) -> &mut Self::Writer {
        self.pty.writer()
    }
}
impl EventedPty for Tap {
    fn next_child_event(&mut self) -> Option<ChildEvent> {
        self.pty.next_child_event()
    }
}
impl OnResize for Tap {
    fn on_resize(&mut self, s: WindowSize) {
        self.pty.on_resize(s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::term::Config;
    use alacritty_terminal::term::test::TermSize;
    use alacritty_terminal::vte::ansi::Processor;
    fn term(cols: usize, s: &str) -> Term<VoidListener> {
        let mut t = Term::new(Config::default(), &TermSize::new(cols, 4), VoidListener);
        let mut p: Processor = Processor::new();
        p.advance(&mut t, s.as_bytes());
        t
    }
    #[test]
    fn text_comes_back_as_it_was() {
        let s = "\x1b[1;31mred\x1b[0m plain \x1b[48;5;27mblue\x1b[0m \x1b[38;2;1;2;3;4mrgb\x1b[0m\r\n\r\n日本 a line that is longer than the screen\r\n\x1b[7m inv \x1b[0m\r\nlast> ";
        let a = dump(&mut term(20, s));
        assert_eq!(dump(&mut term(20, &a)), a);
        assert!(a.contains("日本 a line that is longer than the screen"), "wrapped lines are joined: {a:?}");
        assert!(a.contains("\x1b[0;1;31mred"), "{a:?}");
        assert!(a.ends_with("last>"), "{a:?}");
        // On a wider screen the lines are whole again.
        assert!(dump(&mut term(80, &a)).contains("longer than the screen"));
        assert_eq!(dump(&mut term(20, "")), "");
    }
    #[test]
    fn text_behind_a_full_screen_program() {
        let mut t = term(20, "one\r\ntwo\x1b[?1049h\x1b[Hprogram");
        assert_eq!(dump(&mut t), "one\r\ntwo");
        assert!(t.mode().contains(TermMode::ALT_SCREEN));
        assert_eq!(lines(&t), "program");
    }
    #[test]
    fn encrypted_for_this_account() {
        let c = crypt(b"secret text", true).unwrap();
        assert!(!c.windows(6).any(|w| w == b"secret"));
        assert_eq!(crypt(&c, false).unwrap(), b"secret text");
        assert_eq!(crypt(b"damaged", false), None);
    }
    #[test]
    fn folders_are_heard_in_pieces() {
        let told = Mutex::new(Told::default());
        let mut s = Scan::default();
        for b in b"x\x1b]0;title\x07\x1b]9;9;C:\\a b\x1b\\PS> ".chunks(3) {
            s.feed(b, &told);
        }
        assert_eq!(told.lock().unwrap().dir.as_deref(), Some(r"C:\a b"));
        s.feed(b"\x1b]9;9;C:/x\x07", &told);
        let t = told.into_inner().unwrap();
        assert_eq!((t.dir.as_deref(), t.prompts), (Some(r"C:\x"), 2));
    }
    #[test]
    fn wsl_folders() {
        assert_eq!(folder("//wsl.localhost/Ubuntu/home/me").as_deref(), Some(r"\\wsl.localhost\Ubuntu\home\me"));
        assert_eq!(folder("//wsl.localhost/Ubuntu/mnt/c/Users/me").as_deref(), Some(r"C:\Users\me"));
        assert_eq!(folder("//wsl.localhost/Ubuntu/mnt/c").as_deref(), Some(r"C:\"));
        assert_eq!(folder("//wsl.localhost/Ubuntu/mnt/data").as_deref(), Some(r"\\wsl.localhost\Ubuntu\mnt\data"));
        assert_eq!(folder("relative"), None);
    }
    #[test]
    fn only_plain_shells_get_the_hook() {
        let back = Changes::from([("A".into(), Some("1".into())), ("B".into(), None)]);
        let run = |s, c: &str| {
            let (mut c, mut e) = (c.to_string(), HashMap::new());
            hook(s, &mut c, &mut e, &back, true);
            (c, e)
        };
        let (c, e) = run(Shell::Pwsh, r#""C:\x\pwsh.exe" -NoLogo"#);
        assert!(c.starts_with(r#""C:\x\pwsh.exe" -NoLogo -NoExit -Command "$global"#) && c.matches('"').count() == 4, "{c}");
        assert_eq!(e["OXIDE_ENV"], r#"{"A":"1","B":null}"#);
        assert_eq!(run(Shell::Pwsh, "pwsh -File x.ps1"), ("pwsh -File x.ps1".into(), HashMap::new()));
        let (c, e) = run(Shell::Cmd, "cmd.exe");
        assert_eq!((c.as_str(), e["A"].as_str()), (r#"cmd.exe /k "set "B="""#, "1"));
        assert_eq!(run(Shell::Cmd, "cmd.exe /k x.bat").0, "cmd.exe /k x.bat");
    }
}
