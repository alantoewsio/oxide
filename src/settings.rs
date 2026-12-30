//! Oxide's own settings, kept in `settings.txt` in the data folder. Nothing
//! here reads or writes Windows Explorer's or Notepad's settings: every value
//! starts from a built-in default (the documented Windows default where the
//! option mirrors one of Explorer's) and changes only through Oxide.
//!
//! Each window is its own process, so a change is written to disk at once and
//! every other Oxide window is told to reload.
use crate::shell::data_dir;
use std::cell::RefCell;
use std::collections::BTreeMap;
use windows::Win32::Foundation::*;
use windows::Win32::System::SystemInformation::GetTickCount64;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

/// One option: its key in the file and the value it has until changed.
pub struct Def {
    pub key: &'static str,
    pub default: &'static str,
}
const fn d(key: &'static str, default: &'static str) -> Def {
    Def { key, default }
}

pub const THEME: &str = "app.theme";
pub const FONT: &str = "editor.font";
pub const STYLE: &str = "editor.style";
pub const SIZE: &str = "editor.size";
pub const WRAP: &str = "editor.wrap";
pub const FORMATTING: &str = "editor.formatting";
pub const OPEN: &str = "editor.open";
pub const STARTUP: &str = "editor.startup";
/// Terminals come back with their text and environment.
pub const TERM_KEEP: &str = "terminal.restore";
/// Oxide looks for updates by itself.
pub const UPDATE_AUTO: &str = "update.auto";
/// A version the user doesn't want.
pub const UPDATE_SKIP: &str = "update.skip";
pub const RECENT: &str = "editor.recent";
pub const SPELL: &str = "editor.spell";
pub const AUTOCORRECT: &str = "editor.autocorrect";
pub const STATUS_BAR: &str = "editor.statusbar";
pub const SEARCH_MODE: &str = "search.mode";
pub const SEARCH_ENGINE: &str = "search.engine";
pub const SEARCH_CUSTOM: &str = "search.custom";
pub const CHECKED_BUILD: &str = "oxide.checkedbuild";
/// Oxide as the default terminal, and what was before it.
pub const DEFAULT_TERMINAL: &str = "terminal.default";
pub const DEFAULT_TERMINAL_BEFORE: &str = "terminal.default.before";
pub const BAG: &str = "browse.bag";
pub const VIEW_MODE: &str = "browse.viewmode";

/// Spell checking per kind of file, as Notepad offers it.
pub const SPELL_TYPES: [(&str, &str, &[&str]); 5] = [
    ("editor.spell.txt", ".txt", &["txt"]),
    ("editor.spell.md", ".md / .markdown", &["md", "markdown"]),
    ("editor.spell.srt", ".srt / .ass", &["srt", "ass"]),
    ("editor.spell.lrc", ".lrc", &["lrc"]),
    ("editor.spell.lic", ".lic", &["lic"]),
];

pub const DEFS: &[Def] = &[
    d(THEME, "system"),
    d(FONT, "Consolas"),
    d(STYLE, "Regular"),
    d(SIZE, "11"),
    d(WRAP, "1"),
    d(FORMATTING, "1"),
    d(OPEN, "tab"),
    d(STARTUP, "continue"),
    d(TERM_KEEP, "1"),
    d(UPDATE_AUTO, "1"),
    d(UPDATE_SKIP, ""),
    d(RECENT, "1"),
    d(SPELL, "1"),
    d("editor.spell.txt", "1"),
    d("editor.spell.md", "1"),
    d("editor.spell.srt", "1"),
    d("editor.spell.lrc", "1"),
    d("editor.spell.lic", "1"),
    d(AUTOCORRECT, "1"),
    d(STATUS_BAR, "1"),
    d(SEARCH_MODE, "browser"),
    d(SEARCH_ENGINE, "duckduckgo"),
    d(SEARCH_CUSTOM, "https://www.example.com/search?q=%s"),
    // File browsing: General
    d("browse.start", "home"),
    d("browse.window", "same"),
    d("browse.click", "double"),
    d("browse.underline", "point"),
    d("browse.recentfiles", "1"),
    d("browse.frequent", "1"),
    // File browsing: View, Files and Folders
    d("view.iconsonly", "0"),
    d("view.compact", "0"),
    d("view.thumbicon", "1"),
    d("view.tipsize", "1"),
    d("view.fullpath", "0"),
    d("view.hidden", "hide"),
    d("view.hideempty", "1"),
    d("view.hideext", "1"),
    d("view.hidemerge", "1"),
    d("view.hideprotected", "1"),
    d("view.separate", "0"),
    d("view.restore", "0"),
    d("view.letters", "1"),
    d("view.ntfscolor", "0"),
    d("view.popup", "1"),
    d("view.previewhandlers", "1"),
    d("view.statusbar", "1"),
    d("view.syncnotify", "1"),
    d("view.sharingwizard", "1"),
    d("view.typing", "select"),
    // File browsing: View, Navigation pane
    d("nav.availability", "0"),
    d("nav.expand", "0"),
    d("nav.allfolders", "0"),
    d("nav.libraries", "0"),
    d("nav.network", "1"),
    d("nav.thispc", "1"),
    // File browsing: Search
    d("search.noindex", "0"),
    d("search.sysdirs", "1"),
    d("search.compressed", "0"),
    d("search.contents", "0"),
    // Task Manager: its settings page
    d("task.start", "processes"),
    d("task.speed", "normal"),
    d("task.ontop", "0"),
    d("task.minimize", "1"),
    d("task.hide", "0"),
    d("task.fullname", "0"),
    d("task.allhistory", "0"),
    d("task.askeco", "1"),
    d("task.dump.abort", "1"),
    d("task.dump.hypervisor", "0"),
    d("task.dump.nonessential", "0"),
    d("task.dump.user", "0"),
    // Task Manager: how its pages are arranged
    d("task.group", "1"),
    d("task.memory", "values"),
    d("task.disk", "values"),
    d("task.network", "values"),
    d("task.kernel", "0"),
    d("task.cpugraph", "overall"),
    d("task.gpugraph", "multiple"),
    d("task.graphs", "1"),
    d("task.nav", "1"),
    d("task.columns.processes", ""),
    d("task.columns.history", ""),
    d("task.columns.startup", ""),
    d("task.columns.users", ""),
    d("task.columns.details", ""),
    d("task.columns.services", ""),
    // When the app history was last cleared, not a preference
    d("taskhistory.since", ""),
    d(DEFAULT_TERMINAL, "0"),
    d(DEFAULT_TERMINAL_BEFORE, ""),
    d(BAG, "0"),
    d(VIEW_MODE, ""),
    d(CHECKED_BUILD, ""),
];

pub fn default_of(key: &str) -> &'static str {
    DEFS.iter().find(|d| d.key == key).map_or("", |d| d.default)
}

thread_local! {
    static VALUES: RefCell<BTreeMap<String, String>> = RefCell::new(read_file());
}

fn path() -> std::path::PathBuf {
    data_dir().join("settings.txt")
}
fn read_file() -> BTreeMap<String, String> {
    parse(&std::fs::read_to_string(path()).unwrap_or_default())
}
/// Unknown or damaged lines are kept out, so a bad file never blocks startup.
fn parse(s: &str) -> BTreeMap<String, String> {
    s.lines()
        .filter_map(|l| l.split_once('='))
        .filter(|(k, _)| DEFS.iter().any(|d| d.key == *k))
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}
fn write(m: &BTreeMap<String, String>) -> String {
    m.iter().filter(|(k, v)| default_of(k) != v.as_str()).map(|(k, v)| format!("{k}={v}\n")).collect()
}

pub fn get(key: &str) -> String {
    VALUES.with(|v| v.borrow().get(key).cloned()).unwrap_or_else(|| default_of(key).to_string())
}
pub fn on(key: &str) -> bool {
    get(key) == "1"
}
pub fn is(key: &str, value: &str) -> bool {
    get(key) == value
}

/// Changes one value, saves it and tells the other windows.
pub fn set(key: &str, value: &str) {
    set_quietly(key, value);
    broadcast();
}
/// Saves without telling other windows: for Oxide's own bookkeeping.
pub fn set_quietly(key: &str, value: &str) {
    // Read again first, so a change another window just made is kept.
    let mut m = read_file();
    if value == default_of(key) {
        m.remove(key);
    } else {
        m.insert(key.to_string(), value.to_string());
    }
    let (dir, text) = (data_dir(), write(&m));
    let tmp = dir.join(format!("settings.{}.tmp", std::process::id()));
    if std::fs::write(&tmp, text).and_then(|_| std::fs::rename(&tmp, path())).is_err() {
        let _ = std::fs::remove_file(&tmp);
        crate::session::log("could not save settings");
    }
    VALUES.with(|v| *v.borrow_mut() = m);
}
pub fn set_bool(key: &str, on: bool) {
    set(key, if on { "1" } else { "0" });
}
/// Puts every key of a section back to its default.
pub fn restore(prefix: &[&str]) {
    let mut m = read_file();
    m.retain(|k, _| !prefix.iter().any(|p| k.starts_with(p)));
    let _ = std::fs::write(path(), write(&m));
    VALUES.with(|v| *v.borrow_mut() = m);
    broadcast();
}
pub fn reload() {
    VALUES.with(|v| *v.borrow_mut() = read_file());
}

/// The message every Oxide window gets when another one changed a setting.
pub fn changed_message() -> u32 {
    unsafe { RegisterWindowMessageW(w!("Oxide.SettingsChanged")) }
}
const HOME: PCWSTR = w!("Oxide.Home");
/// Tells data folders apart (`OXIDE_DATA_DIR`): copies of Oxide that keep
/// their things in different places leave each other's windows alone.
pub fn home_mark() -> usize {
    let d = data_dir().to_string_lossy().to_lowercase();
    d.bytes().fold(0x811c9dc5usize, |h, b| (h ^ b as usize).wrapping_mul(0x01000193) & 0x7fff_ffff) | 1
}
/// Marks a new window as one of this data folder's.
pub fn mark_home(h: HWND) {
    unsafe {
        let _ = SetPropW(h, HOME, Some(HANDLE(home_mark() as _)));
    }
}
const ACTIVE: PCWSTR = w!("Oxide.LastActive");
/// Notes on the window itself, for other processes, that it was active now.
pub fn mark_active(h: HWND) {
    unsafe {
        let _ = SetPropW(h, ACTIVE, Some(HANDLE(GetTickCount64() as _)));
    }
}
pub fn unmark_active(h: HWND) {
    unsafe {
        let _ = RemovePropW(h, ACTIVE);
        let _ = RemovePropW(h, HOME);
    }
}
/// All top-level Oxide windows of this data folder, the most recently active first. The z-order
/// alone would not do: minimizing puts a window last, "always on top" first.
pub fn windows() -> Vec<HWND> {
    let mut v = vec![];
    let mut after = None;
    let mine = home_mark();
    unsafe {
        while let Ok(h) = FindWindowExW(None, after, w!("OxideWindow"), None) {
            if GetPropW(h, HOME).0 as usize == mine {
                v.push(h);
            }
            after = Some(h);
        }
        v.sort_by_key(|h| std::cmp::Reverse(GetPropW(*h, ACTIVE).0 as usize));
    }
    v
}
fn broadcast() {
    let msg = changed_message();
    for h in windows() {
        unsafe {
            let _ = PostMessageW(Some(h), msg, WPARAM(0), LPARAM(0));
        }
    }
}

/// The web address a search goes to when the browser's own engine can't be used.
pub fn search_url(query: &str) -> String {
    let template = match get(SEARCH_ENGINE).as_str() {
        "google" => "https://www.google.com/search?q=%s".to_string(),
        "bing" => "https://www.bing.com/search?q=%s".to_string(),
        "brave" => "https://search.brave.com/search?q=%s".to_string(),
        "startpage" => "https://www.startpage.com/do/search?q=%s".to_string(),
        "ecosia" => "https://www.ecosia.org/search?q=%s".to_string(),
        "custom" => get(SEARCH_CUSTOM),
        _ => "https://duckduckgo.com/?q=%s".to_string(),
    };
    let q = encode_query(query);
    if template.contains("%s") { template.replace("%s", &q) } else { template + &q }
}
pub fn encode_query(s: &str) -> String {
    let mut o = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => o.push(b as char),
            b' ' => o.push('+'),
            _ => o += &format!("%{b:02X}"),
        }
    }
    o
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_changes_are_written_and_unknown_keys_dropped() {
        let mut m = parse("editor.wrap=0\nnonsense=1\nbroken\napp.theme=system\n");
        assert_eq!(m.get("editor.wrap").map(String::as_str), Some("0"));
        assert!(!m.contains_key("nonsense"));
        m.insert("editor.size".into(), "11".into()); // the default
        assert_eq!(write(&m), "editor.wrap=0\n");
    }
    /// The switch for Windows' own check boxes is gone.
    #[test]
    fn a_file_with_the_old_check_box_setting_still_loads() {
        let m = parse("browse.click=single\nview.checkboxes=1\nview.hidden=show\n");
        assert_eq!(write(&m), "browse.click=single\nview.hidden=show\n");
    }
    #[test]
    fn every_default_is_unique() {
        for (i, a) in DEFS.iter().enumerate() {
            assert!(DEFS[i + 1..].iter().all(|b| b.key != a.key), "{}", a.key);
        }
        for (k, _, _) in SPELL_TYPES {
            assert!(DEFS.iter().any(|d| d.key == k));
        }
    }
    #[test]
    fn search_queries_are_encoded() {
        assert_eq!(encode_query("a b&c/é"), "a+b%26c%2F%C3%A9");
        assert!(search_url("x y").ends_with("x+y"));
    }
}
