//! The taskbar button's right-click menu (its jump list): a tab of each kind.
//! Every entry runs `oxide.exe --tab <place>`, which hands the tab to the
//! most recently active window or, without one, opens a window for it.
use crate::session;
use crate::window::{ICON_FILES, ICON_NOTE, ICON_TASKMAN, ICON_TERMINAL};
use windows::Win32::Storage::EnhancedStorage::PKEY_Title;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::*;
use windows::Win32::UI::Shell::Common::{IObjectArray, IObjectCollection};
use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;
use windows::Win32::UI::Shell::*;
use windows::core::*;

/// Ties windows, the Start menu shortcut and the jump list together.
pub const APP_ID: PCWSTR = w!("Oxide.FileExplorer");

/// Title, place, tooltip and icon (its number in this program).
const ENTRIES: [(&str, &str, &str, usize); 4] = [
    ("New files", "oxide:home", "Browse files and folders", ICON_FILES),
    ("New note", "oxide:note", "Write an empty document", ICON_NOTE),
    ("New terminal", "oxide:terminal", "Open the default terminal profile", ICON_TERMINAL),
    ("Task Manager", "oxide:taskmgr", "Show the Task Manager", ICON_TASKMAN),
];

/// Writes the menu, on a thread of its own: Windows keeps it on disk, and no
/// window waits for that.
pub fn refresh() {
    if crate::shell::apart() {
        return;
    }
    let _ = std::thread::Builder::new().name("oxide-jump-list".into()).spawn(|| unsafe {
        if CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_err() {
            return;
        }
        if let Err(e) = write() {
            session::log(&format!("jump list: {e}"));
        }
        CoUninitialize();
    });
}
fn write() -> Result<()> {
    let exe = std::env::current_exe().map_err(|_| Error::from_thread())?;
    let exe = HSTRING::from(exe.as_os_str());
    unsafe {
        let tasks: IObjectCollection = CoCreateInstance(&EnumerableObjectCollection, None, CLSCTX_INPROC_SERVER)?;
        for (title, place, tip, icon) in ENTRIES {
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            link.SetPath(&exe)?;
            link.SetArguments(&HSTRING::from(format!("--tab {place}")))?;
            link.SetDescription(&HSTRING::from(tip))?;
            if let Ok(home) = std::env::var("USERPROFILE") {
                link.SetWorkingDirectory(&HSTRING::from(home))?;
            }
            link.SetIconLocation(&exe, -(icon as i32))?;
            let store: IPropertyStore = link.cast()?;
            store.SetValue(&PKEY_Title, &PROPVARIANT::from(title))?;
            store.Commit()?;
            tasks.AddObject(&link)?;
        }
        let list: ICustomDestinationList = CoCreateInstance(&DestinationList, None, CLSCTX_INPROC_SERVER)?;
        list.SetAppID(APP_ID)?;
        let mut slots = 0;
        let _removed: IObjectArray = list.BeginList(&mut slots)?;
        list.AddUserTasks(&tasks)?;
        list.CommitList()
    }
}
/// Takes the menu away again, when Oxide is uninstalled.
pub fn remove() {
    unsafe {
        if let Ok(list) = CoCreateInstance::<_, ICustomDestinationList>(&DestinationList, None, CLSCTX_INPROC_SERVER) {
            let _ = list.DeleteList(APP_ID);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::window::Start;
    #[test]
    fn every_entry_opens_its_kind_of_tab() {
        let kinds = ENTRIES.map(|e| match Start::parse(e.1) {
            Some(Start::Folder(_)) => "folder",
            Some(Start::Doc(s)) if s.path.is_none() && s.ghost.is_none() => "note",
            Some(Start::Terminal(_)) => "terminal",
            Some(Start::TaskMan(_)) => "taskmgr",
            _ => "none",
        });
        assert_eq!(kinds, ["folder", "note", "terminal", "taskmgr"]);
    }
}
