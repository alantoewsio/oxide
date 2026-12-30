//! Oxide as the app for text and Markdown files: registration (per user, in
//! HKCU only), the check after an update, the "New Tab" entry in File
//! Explorer's context menu, handing files to a running window, and web
//! searches through the default browser.
//!
//! Oxide never writes the protected UserChoice keys. Becoming the default
//! goes through Windows' own Default apps page, as Windows requires.
use crate::doc::{MARKDOWN_TYPES, TEXT_TYPES};
use crate::session;
use crate::settings::{self as cfg};
use std::path::{Path, PathBuf};
use windows::Win32::Foundation::*;
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::Registry::*;
use windows::Win32::UI::Controls::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

/// Tag of the WM_COPYDATA message that carries files to open.
pub const COPY_OPEN: usize = 0x4F58_4454;
/// The same for places: folders and `oxide:` tabs.
const COPY_PLACES: usize = 0x4F58_4455;
/// Asks for the tab that has a folder open.
const COPY_SHOW: usize = 0x4F58_4456;
pub const PROG_TEXT: &str = "Oxide.Text";
pub const PROG_MARKDOWN: &str = "Oxide.Markdown";
pub const PROG_NEW_TAB: &str = "Oxide.NewTab";
const CAPS: &str = r"Software\Oxide\Capabilities";

fn exe() -> String {
    std::env::current_exe().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default()
}
fn types() -> impl Iterator<Item = (&'static str, &'static str)> {
    TEXT_TYPES.iter().map(|e| (*e, PROG_TEXT)).chain(MARKDOWN_TYPES.iter().map(|e| (*e, PROG_MARKDOWN)))
}

fn set(key: &str, name: Option<&str>, value: &str) {
    unsafe {
        let mut h = HKEY::default();
        if RegCreateKeyExW(HKEY_CURRENT_USER, &HSTRING::from(key), None, None, REG_OPTION_NON_VOLATILE, KEY_SET_VALUE, None, &mut h, None).is_err() {
            session::log(&format!("registry: could not create {key}"));
            return;
        }
        let v: Vec<u16> = value.encode_utf16().chain([0]).collect();
        let bytes = std::slice::from_raw_parts(v.as_ptr() as *const u8, v.len() * 2);
        let n = name.map(HSTRING::from);
        let _ = RegSetValueExW(h, n.as_ref().map_or(PCWSTR::null(), |n| PCWSTR(n.as_ptr())), None, REG_SZ, Some(bytes));
        let _ = RegCloseKey(h);
    }
}
fn set_none(key: &str, name: &str) {
    unsafe {
        let mut h = HKEY::default();
        if RegCreateKeyExW(HKEY_CURRENT_USER, &HSTRING::from(key), None, None, REG_OPTION_NON_VOLATILE, KEY_SET_VALUE, None, &mut h, None).is_ok() {
            let _ = RegSetValueExW(h, &HSTRING::from(name), None, REG_NONE, None);
            let _ = RegCloseKey(h);
        }
    }
}
fn delete_tree(key: &str) {
    unsafe {
        let _ = RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(key));
        let _ = RegDeleteKeyW(HKEY_CURRENT_USER, &HSTRING::from(key));
    }
}
fn delete_value(key: &str, name: &str) {
    unsafe {
        let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, &HSTRING::from(key), &HSTRING::from(name));
    }
}

/// Registers Oxide for its file types, for this user. Safe to repeat.
pub fn register() {
    let exe = exe();
    let open = format!("\"{exe}\" \"%1\"");
    let tab = format!("\"{exe}\" --tab \"%1\"");
    let icon = format!("\"{exe}\",0");
    let note = format!("\"{exe}\",-{}", crate::window::ICON_NOTE);
    let classes = r"Software\Classes";
    for (prog, name) in [(PROG_TEXT, "Text document"), (PROG_MARKDOWN, "Markdown document")] {
        let k = format!(r"{classes}\{prog}");
        set(&k, None, name);
        set(&k, Some("FriendlyTypeName"), name);
        set(&format!(r"{k}\DefaultIcon"), None, &note);
        set(&format!(r"{k}\shell\open"), Some("FriendlyAppName"), "Oxide");
        set(&format!(r"{k}\shell\open\command"), None, &open);
    }
    // The command behind "New Tab". Windows lists one "Open with" entry per
    // program (checked with --assoc-report), so this ProgID is not offered
    // there as a second entry; the context-menu verb below uses its command.
    let k = format!(r"{classes}\{PROG_NEW_TAB}");
    set(&k, None, "New Tab");
    set(&k, Some("FriendlyTypeName"), "Text document");
    set(&format!(r"{k}\DefaultIcon"), None, &icon);
    set(&format!(r"{k}\shell\open"), Some("FriendlyAppName"), "New Tab");
    set(&format!(r"{k}\shell\open\command"), None, &tab);
    set(&format!(r"{k}\Application"), Some("ApplicationName"), "New Tab");

    let app = format!(r"{classes}\Applications\{}", Path::new(&exe).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or("oxide.exe".into()));
    set(&app, Some("FriendlyAppName"), "Oxide");
    set(&format!(r"{app}\shell\open\command"), None, &open);
    set(&format!(r"{app}\DefaultIcon"), None, &icon);

    set(CAPS, Some("ApplicationName"), "Oxide");
    set(CAPS, Some("ApplicationDescription"), "File explorer and text editor");
    for (ext, prog) in types() {
        set_none(&format!(r"{classes}\.{ext}\OpenWithProgids"), prog);
        set_none(&format!(r"{app}\SupportedTypes"), &format!(".{ext}"));
        set(&format!(r"{CAPS}\FileAssociations"), Some(&format!(".{ext}")), prog);
        // The classic menu ("Show more options"): New Tab at the very top.
        let v = format!(r"{classes}\SystemFileAssociations\.{ext}\shell\{PROG_NEW_TAB}");
        set(&v, Some("MUIVerb"), "New Tab");
        set(&v, Some("Position"), "Top");
        set(&v, Some("Icon"), &icon);
        set(&format!(r"{v}\command"), None, &tab);
    }
    set(r"Software\RegisteredApplications", Some("Oxide"), CAPS);
    notify();
    session::log("registered file types");
}

pub fn unregister() {
    let classes = r"Software\Classes";
    for p in [PROG_TEXT, PROG_MARKDOWN, PROG_NEW_TAB] {
        delete_tree(&format!(r"{classes}\{p}"));
    }
    for (ext, prog) in types() {
        delete_value(&format!(r"{classes}\.{ext}\OpenWithProgids"), prog);
        delete_value(&format!(r"{classes}\.{ext}\OpenWithProgids"), PROG_NEW_TAB);
        delete_tree(&format!(r"{classes}\SystemFileAssociations\.{ext}\shell\{PROG_NEW_TAB}"));
    }
    let exe = exe();
    if let Some(n) = Path::new(&exe).file_name() {
        delete_tree(&format!(r"{classes}\Applications\{}", n.to_string_lossy()));
    }
    delete_tree(r"Software\Oxide");
    delete_value(r"Software\RegisteredApplications", "Oxide");
    notify();
    session::log("unregistered file types");
}
fn notify() {
    unsafe {
        SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None);
    }
}

/// The ProgID that opens a type now, as File Explorer would use it.
pub fn current_default(ext: &str) -> Option<String> {
    unsafe {
        let r: IApplicationAssociationRegistration =
            windows::Win32::System::Com::CoCreateInstance(&ApplicationAssociationRegistration, None, windows::Win32::System::Com::CLSCTX_INPROC_SERVER).ok()?;
        let p = r.QueryCurrentDefault(&HSTRING::from(format!(".{ext}")), AT_FILEEXTENSION, AL_EFFECTIVE).ok()?;
        Some(crate::shell::take(p))
    }
}
fn is_ours(prog: &str) -> bool {
    let p = prog.to_ascii_lowercase();
    p.starts_with("oxide.") || p.contains("oxide.exe")
}
pub fn is_default() -> bool {
    ["txt", "md"].iter().all(|e| current_default(e).is_some_and(|p| is_ours(&p)))
}
/// One line for the settings page.
pub fn default_status() -> &'static str {
    if is_default() { "Oxide opens them now." } else { "Another app opens them now." }
}

/// Windows' Default apps page, at Oxide's entry. Windows asks the user there.
pub fn open_default_apps() {
    let ok = unsafe { ShellExecuteW(None, w!("open"), w!("ms-settings:defaultapps?registeredAppUser=Oxide"), None, None, SW_SHOWNORMAL) };
    if (ok.0 as isize) <= 32 {
        unsafe {
            let _ = ShellExecuteW(None, w!("open"), w!("ms-settings:defaultapps"), None, None, SW_SHOWNORMAL);
        }
    }
}

/// What identifies this build: a new build, or the exe moved, means "updated".
fn build_stamp() -> String {
    let exe = exe();
    let t = std::fs::metadata(&exe).and_then(|m| m.modified()).ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs());
    format!("{}|{exe}|{t}", env!("CARGO_PKG_VERSION"))
}

/// Once per build: refresh the registration and, if another app opens text
/// or Markdown files, offer to change that in Windows Settings.
pub fn check_after_update(owner: HWND) {
    let stamp = build_stamp();
    if crate::shell::apart() || cfg::get(cfg::CHECKED_BUILD) == stamp {
        return;
    }
    cfg::set_quietly(cfg::CHECKED_BUILD, &stamp);
    register();
    if is_default() {
        return;
    }
    let buttons = [TASKDIALOG_BUTTON { nButtonID: 100, pszButtonText: w!("Choose in Settings") }, TASKDIALOG_BUTTON { nButtonID: 101, pszButtonText: w!("Not now") }];
    let c = TASKDIALOGCONFIG {
        cbSize: size_of::<TASKDIALOGCONFIG>() as u32,
        hwndParent: owner,
        dwFlags: TDF_POSITION_RELATIVE_TO_WINDOW | TDF_ALLOW_DIALOG_CANCELLATION,
        pszWindowTitle: w!("Oxide"),
        pszMainInstruction: w!("Open text and Markdown files with Oxide?"),
        pszContent: w!("Another app opens .txt and .md files now. Windows lets you choose Oxide on its Default apps page. Oxide asks again only after its next update."),
        cButtons: 2,
        pButtons: buttons.as_ptr(),
        nDefaultButton: 100,
        ..Default::default()
    };
    let mut pressed = 0;
    if unsafe { TaskDialogIndirect(&c, Some(&mut pressed), None, None) }.is_ok() && pressed == 100 {
        open_default_apps();
    }
}

/// Lists the handlers Windows offers for a type: run with --assoc-report.
pub fn report() -> String {
    let mut s = String::new();
    for ext in ["txt", "md", "log", "ini"] {
        s += &format!(".{ext}: default {:?}\n", current_default(ext));
        unsafe {
            if let Ok(e) = SHAssocEnumHandlers(&HSTRING::from(format!(".{ext}")), ASSOC_FILTER_NONE) {
                loop {
                    let mut h = [None];
                    let mut got = 0;
                    if e.Next(&mut h, Some(&mut got)).is_err() || got == 0 {
                        break;
                    }
                    let Some(h) = h[0].take() else { break };
                    let name = h.GetName().map(crate::shell::take).unwrap_or_default();
                    let ui = h.GetUIName().map(crate::shell::take).unwrap_or_default();
                    let rec = h.IsRecommended() == S_OK;
                    s += &format!("  {ui} | {name} | recommended={rec}\n");
                }
            }
        }
    }
    s
}

/// What another Oxide process hands over.
pub enum Incoming {
    File(PathBuf),
    /// Whatever `Start::parse` reads.
    Place(String),
}
/// Gives files to the most recently used Oxide window. False if none took them.
pub fn forward(paths: &[PathBuf]) -> bool {
    hand_over(COPY_OPEN, paths.iter().map(|p| format!("{}\n", p.display())).collect())
}
/// The same for places. Relative folders are resolved here, where they were typed.
pub fn forward_places(places: &[String]) -> bool {
    let full = |p: &String| if Path::new(p).is_dir() { std::path::absolute(p).map_or(p.clone(), |a| a.display().to_string()) } else { p.clone() };
    hand_over(COPY_PLACES, places.iter().map(|p| full(p) + "\n").collect())
}
fn hand_over(tag: usize, text: String) -> bool {
    let u: Vec<u16> = text.encode_utf16().collect();
    let cds = COPYDATASTRUCT { dwData: tag, cbData: (u.len() * 2) as u32, lpData: u.as_ptr() as _ };
    for h in cfg::windows() {
        unsafe {
            let mut pid = 0;
            GetWindowThreadProcessId(h, Some(&mut pid));
            if pid == std::process::id() {
                continue;
            }
            let _ = AllowSetForegroundWindow(pid);
            let mut r = 0usize;
            let ok = SendMessageTimeoutW(h, WM_COPYDATA, WPARAM(0), LPARAM(&cds as *const _ as isize), SMTO_ABORTIFHUNG, 5000, Some(&mut r));
            if ok.0 != 0 && r == 1 {
                return true;
            }
        }
    }
    false
}
/// Asks the other Oxide windows whether one has this folder open; that one
/// comes forward with it.
pub fn show_elsewhere(folder: &str) -> bool {
    hand_over(COPY_SHOW, folder.into())
}
/// Reads a WM_COPYDATA message from `show_elsewhere`.
pub fn asked_to_show(l: LPARAM) -> Option<String> {
    unsafe {
        let c = &*(l.0 as *const COPYDATASTRUCT);
        (c.dwData == COPY_SHOW && !c.lpData.is_null()).then(|| String::from_utf16_lossy(std::slice::from_raw_parts(c.lpData as *const u16, c.cbData as usize / 2)))
    }
}
/// Reads a WM_COPYDATA message from `forward` or `forward_places`.
pub fn received(l: LPARAM) -> Option<Vec<Incoming>> {
    unsafe {
        let c = &*(l.0 as *const COPYDATASTRUCT);
        if c.lpData.is_null() {
            return None;
        }
        let read: fn(&str) -> Incoming = match c.dwData {
            COPY_OPEN => |l| Incoming::File(l.into()),
            COPY_PLACES => |l| Incoming::Place(l.into()),
            _ => return None,
        };
        let u = std::slice::from_raw_parts(c.lpData as *const u16, c.cbData as usize / 2);
        Some(String::from_utf16_lossy(u).lines().filter(|l| !l.is_empty()).map(read).collect())
    }
}

// ----- web search -----

enum Browser {
    Firefox(String),
    Chromium(String),
    Other,
}
fn default_browser() -> Browser {
    unsafe {
        let mut n = 0u32;
        let _ = AssocQueryStringW(ASSOCF_NONE, ASSOCSTR_EXECUTABLE, w!("https"), w!("open"), None, &mut n);
        if n == 0 {
            return Browser::Other;
        }
        let mut b = vec![0u16; n as usize];
        if AssocQueryStringW(ASSOCF_NONE, ASSOCSTR_EXECUTABLE, w!("https"), w!("open"), Some(PWSTR(b.as_mut_ptr())), &mut n).is_err() {
            return Browser::Other;
        }
        let exe = String::from_utf16_lossy(&b[..(n as usize).saturating_sub(1)]);
        let name = Path::new(&exe).file_name().map(|n| n.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
        match name.as_str() {
            "firefox.exe" | "librewolf.exe" | "waterfox.exe" | "floorp.exe" | "zen.exe" => Browser::Firefox(exe),
            "chrome.exe" | "msedge.exe" | "brave.exe" | "vivaldi.exe" | "opera.exe" | "chromium.exe" => Browser::Chromium(exe),
            _ => Browser::Other,
        }
    }
}

/// Searches the web for `q`: with the default browser's own search engine
/// when it can be asked for one, otherwise with the engine chosen in settings.
pub fn web_search(_owner: HWND, q: &str) {
    let q = q.replace(['\r', '\n'], " ");
    if cfg::is(cfg::SEARCH_MODE, "browser") {
        let started = match default_browser() {
            // Firefox: "-search" uses the browser's default engine.
            Browser::Firefox(exe) => std::process::Command::new(exe).arg("-search").arg(&q).spawn().is_ok(),
            // Chromium browsers treat "? words" as a search with their default engine.
            Browser::Chromium(exe) => std::process::Command::new(exe).arg(format!("? {q}")).spawn().is_ok(),
            Browser::Other => false,
        };
        if started {
            return;
        }
    }
    let url = HSTRING::from(cfg::search_url(&q));
    unsafe {
        let _ = ShellExecuteW(None, w!("open"), &url, None, None, SW_SHOWNORMAL);
    }
}
