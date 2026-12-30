//! Right-click menus and the commands behind them. The entries, their order
//! and their verbs follow what Explorer shows (docs/evidence.md).
//!
//! Only cheap checks run before the menu appears. Classic shell extensions
//! are loaded by "Show more options", packaged ones arrive late (ext.rs).
use crate::ext::{self, Command, verbs};
use crate::extract;
use crate::gfx::Image;
use crate::menu::{self, Item, LateItem, Menu};
use crate::session;
use crate::shell::*;
use crate::tab::{Tab, cmd};
use crate::window::{App, can_paste, current_view};
use std::rc::Rc;
use std::sync::mpsc::channel;
use windows::Win32::Foundation::*;
use windows::Win32::NetworkManagement::WNet::*;
use windows::Win32::Storage::EnhancedStorage::*;
use windows::Win32::Graphics::Gdi::MapWindowPoints;
use windows::Win32::System::Com::*;
use windows::Win32::System::DataExchange::*;
use windows::Win32::System::Memory::*;
use windows::Win32::System::SystemServices::*;
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

const COMPRESS_TO: u128 = 0x7AE6900F_6EB0_44A2_9CA1_DB2F7EF352AF;
const SEND_TO_PHONE: u128 = 0x2F788D0F_1317_441B_86D2_4725301BD49D;
const MODERN_SHARE: u128 = 0xE2BF9676_5F8F_435C_97EB_11607A5BEDF7;
const NEW_MENU: GUID = GUID::from_u128(0xD969A300_E7FF_11D0_A93B_00A0C90F2719);

/// Ctrl+Shift+1 to 8, in Explorer's order.
pub const VIEWS: [(FOLDERVIEWMODE, i32); 8] = [
    (FVM_ICON, 256),
    (FVM_ICON, 96),
    (FVM_ICON, 48),
    (FVM_SMALLICON, 16),
    (FVM_LIST, 16),
    (FVM_DETAILS, 16),
    (FVM_TILE, 48),
    (FVM_CONTENT, 32),
];
const VIEW_NAMES: [(&str, char); 8] = [
    ("Extra large icons", '\u{E739}'),
    ("Large icons", '\u{E91B}'),
    ("Medium icons", '\u{E80A}'),
    ("Small icons", '\u{E71D}'),
    ("List", '\u{E8A9}'),
    ("Details", '\u{E8FD}'),
    ("Tiles", '\u{E8C0}'),
    ("Content", '\u{E8A1}'),
];

// ----- facts about items -----

#[derive(Default, Clone, Copy, Debug)]
pub struct Attributes {
    pub all_files_on_disk: bool,
    pub can_move: bool,
    pub can_rename: bool,
}
fn attrs(i: &IShellItem) -> SFGAO_FLAGS {
    let mask = SFGAO_FOLDER | SFGAO_STREAM | SFGAO_FILESYSTEM | SFGAO_CANMOVE | SFGAO_CANRENAME;
    unsafe { i.GetAttributes(mask).unwrap_or_default() }
}
/// A real folder. ZIP files count as both folder and stream, so they are not.
pub fn is_folder(i: &IShellItem) -> bool {
    let a = attrs(i);
    a.contains(SFGAO_FOLDER) && !a.contains(SFGAO_STREAM)
}
pub fn attributes(items: &[IShellItem]) -> Attributes {
    let all: Vec<_> = items.iter().map(attrs).collect();
    let every = |f| !all.is_empty() && all.iter().all(|a| a.contains(f));
    Attributes {
        all_files_on_disk: every(SFGAO_FILESYSTEM),
        can_move: every(SFGAO_CANMOVE),
        can_rename: every(SFGAO_CANRENAME),
    }
}
pub fn is_image(path: &str) -> bool {
    let ext = path.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    ["jpg", "jpeg", "png", "bmp", "gif", "tif", "tiff", "jfif", "dib", "wdp", "webp"].contains(&ext.as_str())
}
fn extension(path: &str) -> String {
    let name = path.rsplit('\\').next().unwrap_or("");
    name.rfind('.').map(|i| name[i..].to_ascii_lowercase()).unwrap_or_default()
}
/// Folders inside `p`, for the breadcrumb menus. Runs on a worker thread.
pub fn subfolders(p: &Pidl) -> Vec<(String, Pidl, Option<Image>)> {
    let mut out = vec![];
    unsafe {
        let Ok(e) = p.item().and_then(|i| i.BindToHandler::<_, IEnumShellItems>(None, &BHID_EnumItems)) else { return out };
        loop {
            let mut one = [None];
            if e.Next(&mut one, None).is_err() {
                break;
            }
            let Some(i) = one[0].take() else { break };
            if is_folder(&i)
                && let Some(p) = Pidl::of(&i)
            {
                out.push((p.title(), p, None));
            }
            if out.len() >= 1000 {
                break;
            }
        }
    }
    out.sort_by(|a, b| unsafe { StrCmpLogicalW(&HSTRING::from(&a.0), &HSTRING::from(&b.0)) }.cmp(&0));
    for x in out.iter_mut().take(200) {
        x.2 = x.1.small_icon();
    }
    out
}

// ----- running things -----

/// Shows why a command failed, unless the user cancelled it.
pub fn report(a: &App, r: Result<()>) {
    if let Err(e) = r {
        let cancelled = e.code() == ERROR_CANCELLED.to_hresult() || e.code() == E_ABORT || e.code().0 == 0x80270000u32 as i32;
        if !cancelled {
            session::log(&format!("command: {e}"));
            let m = HSTRING::from(format!("Oxide couldn't do that.\n\n{}", e.message()));
            unsafe {
                MessageBoxW(Some(a.hwnd()), &m, w!("Oxide"), MB_OK | MB_ICONWARNING);
            }
        }
    }
}
pub fn verb_on(h: HWND, p: &Pidl, verb: &str) -> Result<()> {
    let v = HSTRING::from(verb);
    let mut i = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_INVOKEIDLIST,
        hwnd: h,
        lpVerb: if verb.is_empty() { PCWSTR::null() } else { PCWSTR(v.as_ptr()) },
        nShow: SW_SHOWNORMAL.0,
        lpIDList: p.ptr() as _,
        ..Default::default()
    };
    unsafe { ShellExecuteExW(&mut i) }
}
pub fn open_file(h: HWND, p: &Pidl) {
    // The shell reports its own errors here.
    let _ = verb_on(h, p, "");
}
pub fn run(h: HWND, file: &str, args: &str, dir: Option<&str>) -> bool {
    let (f, a, d) = (HSTRING::from(file), HSTRING::from(args), HSTRING::from(dir.unwrap_or("")));
    let mut i = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_FLAG_NO_UI,
        hwnd: h,
        lpFile: PCWSTR(f.as_ptr()),
        lpParameters: PCWSTR(a.as_ptr()),
        lpDirectory: PCWSTR(d.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    unsafe { ShellExecuteExW(&mut i).is_ok() }
}
pub fn set_clipboard(h: HWND, s: &str) {
    let u: Vec<u16> = s.encode_utf16().chain([0]).collect();
    unsafe {
        if OpenClipboard(Some(h)).is_err() {
            return;
        }
        let _ = EmptyClipboard();
        if let Ok(g) = GlobalAlloc(GMEM_MOVEABLE, u.len() * 2) {
            let p = GlobalLock(g) as *mut u16;
            if !p.is_null() {
                p.copy_from_nonoverlapping(u.as_ptr(), u.len());
                let _ = GlobalUnlock(g);
                if SetClipboardData(13, Some(HANDLE(g.0))).is_err() {
                    let _ = GlobalFree(Some(g));
                }
            }
        }
        let _ = CloseClipboard();
    }
}
pub fn copy_paths(a: &App, t: &Tab) {
    let mut v: Vec<String> = t.selected(u32::MAX).iter().filter_map(|i| Pidl::of(i)?.path()).collect();
    if v.is_empty() {
        v.extend(t.place.borrow().path());
    }
    if !v.is_empty() {
        set_clipboard(a.hwnd(), &v.iter().map(|p| format!("\"{p}\"")).collect::<Vec<_>>().join("\r\n"));
    }
}
pub fn properties(a: &App, t: &Tab) {
    let r = if t.counts().1 > 0 { t.verb("properties") } else { verb_on(a.hwnd(), &t.place.borrow(), "properties") };
    report(a, r);
}
pub fn select_none(t: &Tab) {
    if let Some(v) = t.folder_view() {
        unsafe {
            let _ = v.SelectItem(-1, SVSI_DESELECTOTHERS.0 as u32);
        }
    }
}
pub fn empty_bin(a: &App) {
    unsafe {
        // Windows asks for confirmation itself.
        let _ = SHEmptyRecycleBinW(Some(a.hwnd()), None, 0);
    }
}
pub fn network_drive(h: HWND, connect: bool) {
    unsafe {
        let _ = if connect { WNetConnectionDialog(h, RESOURCETYPE_DISK.0) } else { WNetDisconnectDialog(Some(h), RESOURCETYPE_DISK.0) };
    }
}
pub fn share(_: &App, t: &Tab) {
    let items = pidls(t);
    if !items.is_empty() {
        ext::run(Command::builtin(MODERN_SHARE), items);
    }
}
fn pidls(t: &Tab) -> Vec<Pidl> {
    t.selected(u32::MAX).iter().filter_map(Pidl::of).collect()
}

/// The folder's own context menu, connected to the view so that new items
/// get selected and renamed.
fn background_menu(t: &Tab) -> Result<IContextMenu> {
    unsafe {
        let v = t.shell_view().ok_or_else(|| Error::from(E_FAIL))?;
        let m: IContextMenu = v.GetItemObject(SVGIO_BACKGROUND)?;
        let _ = IUnknown_SetSite(&m, &v);
        Ok(m)
    }
}
pub fn new_folder(t: &Tab) -> Result<()> {
    unsafe {
        let m = background_menu(t)?;
        let h = OwnedMenu::new()?;
        m.QueryContextMenu(h.0, 0, 1, 0x7fff, CMF_NORMAL).ok()?;
        invoke(&m, 0, Some("NewFolder"), t)
    }
}

struct OwnedMenu(HMENU);
impl OwnedMenu {
    fn new() -> Result<OwnedMenu> {
        unsafe { Ok(OwnedMenu(CreatePopupMenu()?)) }
    }
}
impl Drop for OwnedMenu {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyMenu(self.0);
        }
    }
}
fn invoke(m: &IContextMenu, offset: u32, verb: Option<&str>, t: &Tab) -> Result<()> {
    let a = verb.map(|v| std::ffi::CString::new(v).unwrap_or_default());
    let w = verb.map(HSTRING::from);
    let i = CMINVOKECOMMANDINFOEX {
        cbSize: size_of::<CMINVOKECOMMANDINFOEX>() as u32,
        fMask: 0x4000, // CMIC_MASK_UNICODE
        hwnd: t.window().unwrap_or_default(),
        lpVerb: a.as_ref().map_or(PCSTR(offset as usize as _), |a| PCSTR(a.as_ptr() as _)),
        lpVerbW: w.as_ref().map_or(PCWSTR(offset as usize as _), |w| PCWSTR(w.as_ptr())),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    unsafe { m.InvokeCommand(&i as *const _ as *const CMINVOKECOMMANDINFO) }
}

// ----- submenus shared with the command bar -----

/// Folder, Shortcut and the registered document types, from the shell's own
/// "New" menu handler.
pub fn new_items(a: &'static App, t: &Rc<Tab>) -> Vec<Item> {
    match new_menu(a, t) {
        Ok(v) if !v.is_empty() => v,
        _ => {
            let t = t.clone();
            let on = t.place.borrow().path().is_some();
            vec![Item::new("Folder", '\u{E8B7}', move || report(a, new_folder(&t))).enabled(on)]
        }
    }
}
fn new_menu(a: &'static App, t: &Rc<Tab>) -> Result<Vec<Item>> {
    unsafe {
        let m: IContextMenu = CoCreateInstance(&NEW_MENU, None, CLSCTX_INPROC_SERVER)?;
        m.cast::<IShellExtInit>()?.Initialize(Some(t.place.borrow().ptr()), None, None)?;
        if let Some(v) = t.shell_view() {
            let _ = IUnknown_SetSite(&m, &v);
        }
        let h = Rc::new(OwnedMenu::new()?);
        m.QueryContextMenu(h.0, 0, 1, 0x7fff, CMF_NORMAL).ok()?;
        let sub = GetSubMenu(h.0, 0);
        if sub.is_invalid() {
            return Ok(vec![]);
        }
        let m3: IContextMenu3 = m.cast()?;
        m3.HandleMenuMsg2(WM_INITMENUPOPUP, WPARAM(sub.0 as usize), LPARAM(0), None)?;
        let mut out = vec![];
        for i in 0..GetMenuItemCount(Some(sub)).max(0) as u32 {
            let mut text = [0u16; 260];
            let mut mi = MENUITEMINFOW {
                cbSize: size_of::<MENUITEMINFOW>() as u32,
                fMask: MIIM_STRING | MIIM_ID | MIIM_FTYPE | MIIM_BITMAP | MIIM_STATE,
                dwTypeData: PWSTR(text.as_mut_ptr()),
                cch: 259,
                ..Default::default()
            };
            if GetMenuItemInfoW(sub, i, true, &mut mi).is_err() {
                continue;
            }
            if mi.fType.contains(MFT_SEPARATOR) {
                out.push(Item::sep());
                continue;
            }
            let title = String::from_utf16_lossy(&text[..mi.cch as usize]);
            if title.is_empty() {
                continue;
            }
            let (m, keep, t, id) = (m.clone(), h.clone(), t.clone(), mi.wID - 1);
            let act = move || {
                let _alive = &keep;
                report(a, invoke(&m, id, None, &t));
            };
            let icon = Image::from_hbitmap(mi.hbmpItem).map_or(menu::Icon::None, |i| menu::Icon::Image(Rc::new(i)));
            let glyph = match out.len() {
                0 => '\u{E8B7}',
                1 => '\u{E71B}',
                _ => '\u{E8A5}',
            };
            let mut it = Item::new(title, glyph, act).enabled(!mi.fState.contains(MFS_DISABLED));
            if !matches!(icon, menu::Icon::None) {
                it.icon = icon;
            }
            out.push(it);
        }
        Ok(out)
    }
}

/// Visible columns as (name, key).
fn columns(t: &Tab) -> Vec<(String, PROPERTYKEY)> {
    let Some(cm) = t.folder_view().and_then(|v| v.cast::<IColumnManager>().ok()) else { return vec![] };
    unsafe {
        let n = cm.GetColumnCount(CM_ENUM_VISIBLE).unwrap_or(0) as usize;
        let mut k = vec![PROPERTYKEY::default(); n];
        if n == 0 || cm.GetColumns(CM_ENUM_VISIBLE, &mut k).is_err() {
            return vec![];
        }
        k.into_iter()
            .map(|k| {
                let mut i = CM_COLUMNINFO { cbSize: size_of::<CM_COLUMNINFO>() as u32, dwMask: CM_MASK_NAME.0 as u32, ..Default::default() };
                let _ = cm.GetColumnInfo(&k, &mut i);
                let w = i.wszName;
                let n = w.iter().position(|c| *c == 0).unwrap_or(w.len());
                (String::from_utf16_lossy(&w[..n]), k)
            })
            .filter(|x| !x.0.is_empty())
            .collect()
    }
}
fn same_key(a: &PROPERTYKEY, b: &PROPERTYKEY) -> bool {
    a.fmtid == b.fmtid && a.pid == b.pid
}

pub fn sort_items(t: &Rc<Tab>) -> Vec<Item> {
    let Some(v) = t.folder_view() else { return vec![] };
    let mut cur = [SORTCOLUMN { propkey: PKEY_ItemNameDisplay, direction: SORT_ASCENDING }];
    unsafe {
        let _ = v.GetSortColumns(&mut cur);
    }
    let cur = cur[0];
    let set = |k: PROPERTYKEY, d: SORTDIRECTION| {
        let v = v.clone();
        move || unsafe {
            let _ = v.SetSortColumns(&[SORTCOLUMN { propkey: k, direction: d }]);
        }
    };
    let mut out: Vec<Item> =
        columns(t).into_iter().map(|(n, k)| Item::new(n, '\0', set(k, cur.direction)).radio(same_key(&k, &cur.propkey))).collect();
    let t = t.clone();
    out.push(Item::new("More...", '\0', move || t.view_command(cmd::COLUMNS)).radio(false));
    out.push(Item::sep());
    let up = cur.direction == SORT_ASCENDING;
    out.push(Item::new("Ascending", '\0', set(cur.propkey, SORT_ASCENDING)).radio(up));
    out.push(Item::new("Descending", '\0', set(cur.propkey, SORT_DESCENDING)).radio(!up));
    out
}
pub fn group_items(t: &Rc<Tab>) -> Vec<Item> {
    let Some(v) = t.folder_view() else { return vec![] };
    let (mut key, mut asc) = (PROPERTYKEY::default(), BOOL(1));
    unsafe {
        let _ = v.GetGroupBy(&mut key, Some(&mut asc));
    }
    let grouped = key.pid != 0;
    let up = asc.as_bool();
    let set = |k: PROPERTYKEY, up: bool| {
        let v = v.clone();
        move || unsafe {
            let _ = v.SetGroupBy(&k, up);
        }
    };
    let mut out: Vec<Item> = columns(t).into_iter().map(|(n, k)| Item::new(n, '\0', set(k, up)).radio(same_key(&k, &key))).collect();
    out.push(Item::new("(None)", '\0', set(PROPERTYKEY::default(), true)).radio(!grouped));
    out.push(Item::sep());
    out.push(Item::new("Ascending", '\0', set(key, true)).radio(grouped && up).enabled(grouped));
    out.push(Item::new("Descending", '\0', set(key, false)).radio(grouped && !up).enabled(grouped));
    if grouped {
        out.push(Item::sep());
        let (x, y) = (t.clone(), t.clone());
        out.push(Item::new("Expand all groups", '\0', move || x.view_command(cmd::EXPAND_GROUPS)).radio(false));
        out.push(Item::new("Collapse all groups", '\0', move || y.view_command(cmd::COLLAPSE_GROUPS)).radio(false));
    }
    out
}
pub fn view_items(a: &'static App, t: &Tab) -> Vec<Item> {
    let (m, s) = current_view(t);
    let icons = m == FVM_ICON || m == FVM_THUMBNAIL || m == FVM_THUMBSTRIP;
    let hit = |i: usize| match i {
        0 => icons && s > 96,
        1 => icons && s > 48 && s <= 96,
        2 => icons && s <= 48,
        _ => VIEWS[i].0 == m,
    };
    VIEW_NAMES
        .iter()
        .enumerate()
        .map(|(i, (n, g))| Item::new(*n, *g, move || a.set_view(VIEWS[i].0, VIEWS[i].1)).radio(hit(i)))
        .collect()
}

/// Explorer's global view settings. They are shared with Explorer, exactly as
/// its own "Show" menu does, so they change only when the user picks one.
fn setting(mask: u32) -> bool {
    let mut s = SHELLSTATEA::default();
    unsafe {
        SHGetSetSettings(Some(&mut s), SSF_MASK(mask), false);
    }
    let words = unsafe { std::slice::from_raw_parts(&s as *const _ as *const u8, size_of::<SHELLSTATEA>()) };
    let bits = u32::from_le_bytes(words[..4].try_into().unwrap());
    bits & if mask == SSF_SHOWALLOBJECTS.0 { 1 } else { 2 } != 0
}
fn toggle_setting(a: &'static App, mask: u32) {
    let on = !setting(mask);
    let mut s = SHELLSTATEA::default();
    let bit = if mask == SSF_SHOWALLOBJECTS.0 { 1u32 } else { 2 };
    unsafe {
        if on {
            *(&mut s as *mut _ as *mut [u8; 4]) = bit.to_le_bytes();
        }
        SHGetSetSettings(Some(&mut s), SSF_MASK(mask), true);
    }
    if let Some(t) = a.current() {
        t.view_command(cmd::REFRESH);
    }
}
pub fn show_items(a: &'static App) -> Vec<Item> {
    let p = a.panes.get();
    let flag = |f: u32| a.current().and_then(|t| t.folder_view()).is_some_and(|v| unsafe { v.GetCurrentFolderFlags().unwrap_or(0) } & f != 0);
    let checks = FWF_AUTOCHECKSELECT.0 as u32;
    let on = flag(checks);
    vec![
        Item::new("Navigation pane", '\u{E8A0}', move || a.set_panes(crate::window::Panes { nav: !p.nav, ..p })).tick(p.nav),
        Item::new("Item check boxes", '\u{E73A}', move || {
            if let Some(v) = a.current().and_then(|t| t.folder_view()) {
                unsafe {
                    let _ = v.SetCurrentFolderFlags(checks, if on { 0 } else { checks });
                }
            }
        })
        .tick(on),
        Item::new("File name extensions", '\u{E8A5}', move || toggle_setting(a, SSF_SHOWEXTENSIONS.0)).tick(setting(SSF_SHOWEXTENSIONS.0)),
        Item::new("Hidden items", '\u{E7B3}', move || toggle_setting(a, SSF_SHOWALLOBJECTS.0)).tick(setting(SSF_SHOWALLOBJECTS.0)),
    ]
}

fn open_with(a: &'static App, t: &Rc<Tab>, ext: &str) -> Vec<Item> {
    let mut out = vec![];
    unsafe {
        if let Ok(e) = SHAssocEnumHandlers(&HSTRING::from(ext), ASSOC_FILTER_RECOMMENDED) {
            while out.len() < 20 {
                let mut one = [None];
                if e.Next(&mut one, None).is_err() {
                    break;
                }
                let Some(h) = one[0].take() else { break };
                let Ok(name) = h.GetUIName().map(take) else { continue };
                let (mut p, mut i) = (PWSTR::null(), 0);
                let icon = h.GetIconLocation(&mut p, &mut i).ok().and_then(|_| icon_at(&format!("{},{i}", indirect(&take(p))), 32));
                let t = t.clone();
                let mut it = Item::new(name.replace('&', "&&"), '\0', move || {
                    let r = t.selection().ok_or_else(|| Error::from(E_FAIL)).and_then(|s| {
                        let d: IDataObject = s.BindToHandler(None, &BHID_DataObject)?;
                        h.Invoke(&d)
                    });
                    report(a, r);
                });
                if let Some(i) = icon {
                    it.icon = menu::Icon::Image(Rc::new(i));
                }
                out.push(it);
            }
        }
    }
    if !out.is_empty() {
        out.push(Item::sep());
    }
    let t = t.clone();
    out.push(Item::new("Choose another app", '\u{E7AC}', move || report(a, t.verb("openas"))));
    out
}

// ----- the right-click menu -----

/// True when the pointer is over a column or group header, which keep the
/// menus of the hosted view.
fn over_header(pt: POINT) -> bool {
    unsafe {
        let (mut acc, mut child) = (None, windows::Win32::System::Variant::VARIANT::default());
        if AccessibleObjectFromPoint(pt, &mut acc, &mut child).is_err() {
            return false;
        }
        let role = acc.and_then(|a| a.get_accRole(&child).ok()).and_then(|v| i32::try_from(&v).ok()).unwrap_or(0);
        [ROLE_SYSTEM_COLUMNHEADER, ROLE_SYSTEM_GROUPING, ROLE_SYSTEM_SPLITBUTTON].contains(&(role as u32))
    }
}

/// Shows Oxide's menu for a right click in the file view. Returns false when
/// the hosted view should show its own menu instead.
pub fn show(a: &'static App, t: &Rc<Tab>, w: WPARAM, l: LPARAM) -> bool {
    let keyboard = l.0 == -1;
    let mut at = POINT { x: (l.0 & 0xffff) as i16 as i32, y: (l.0 >> 16 & 0xffff) as i16 as i32 };
    unsafe {
        if GetKeyState(VK_SHIFT.0 as i32) < 0 || (!keyboard && over_header(at)) {
            return false; // Shift+right click means the classic menu.
        }
    }
    if keyboard {
        at = focused_item(t);
    }
    let sel = t.selected(u32::MAX);
    let (tx, rx) = channel::<LateItem>();
    let mut m = if sel.is_empty() {
        folder_menu(a, t, &tx)
    } else {
        let at = attributes(&sel);
        if !at.all_files_on_disk && !in_bin(t) {
            return false; // Control Panel, printers and the like.
        }
        selection_menu(a, t, &sel, at, &tx)
    };
    drop(tx);
    if !in_bin(t) || sel.is_empty() {
        let t = t.clone();
        m.items.push(Item::sep().tag(EXT).mark());
        m.items.push(
            Item::new("Show more options", '\u{E712}', move || {
                a.bypass_menu.set(true);
                let p = (at.y as u32) << 16 | (at.x as u32 & 0xffff);
                unsafe {
                    SendMessageW(t.view.get(), WM_CONTEXTMENU, Some(w), Some(LPARAM(p as i32 as isize)));
                }
                a.bypass_menu.set(false);
            })
            .accel("Shift+F10"),
        );
    }
    m.late = Some(rx);
    m.min_width = 315.0;
    menu::show(&a.gfx, a.theme.get(), a.hwnd(), m, at, keyboard);
    a.focus_soon();
    true
}

const SHARING: u32 = 1;
const COMPRESS: u32 = 2;
const EXT: u32 = 3;

fn in_bin(t: &Tab) -> bool {
    t.place.borrow().parsing().eq_ignore_ascii_case(RECYCLE_BIN)
}

/// Screen position for a menu opened from the keyboard.
fn focused_item(t: &Tab) -> POINT {
    let mut p = [POINT { x: 40, y: 40 }];
    unsafe {
        if let Some(v) = t.folder_view()
            && let Ok(i) = v.GetFocusedItem()
            && let Ok(id) = v.Item(i)
        {
            if let Some(id) = Pidl::own(id)
                && let Ok(q) = v.GetItemPosition(id.ptr())
            {
                p[0] = POINT { x: q.x + 24, y: q.y + 24 };
            }
        }
        MapWindowPoints(Some(t.view.get()), None, &mut p);
        let mut r = RECT::default();
        let _ = GetWindowRect(t.view.get(), &mut r);
        POINT { x: p[0].x.clamp(r.left, r.right), y: p[0].y.clamp(r.top, r.bottom) }
    }
}

fn selection_menu(a: &'static App, t: &Rc<Tab>, sel: &[IShellItem], at: Attributes, tx: &std::sync::mpsc::Sender<LateItem>) -> Menu {
    let view = |id: usize| {
        let t = t.clone();
        move || t.view_command(id)
    };
    let verb = |v: &'static str| {
        let t = t.clone();
        move || report(a, t.verb(v))
    };
    let mut top = vec![
        Item::new("Cut", '\u{E8C6}', view(cmd::CUT)).enabled(at.can_move),
        Item::new("Copy", '\u{E8C8}', view(cmd::COPY)),
    ];
    if in_bin(t) {
        top.push(Item::new("Delete", '\u{E74D}', view(cmd::DELETE)));
        let items = vec![
            Item::new("Restore", '\u{E7A7}', verb("undelete")),
            Item::sep(),
            Item::new("Properties", '\u{E90F}', verb("properties")).accel("Alt+Enter"),
        ];
        return Menu { top, items, ..Default::default() };
    }
    let items: Vec<Pidl> = sel.iter().filter_map(Pidl::of).collect();
    let one = items.len() == 1;
    let path = items.first().and_then(|p| p.path()).unwrap_or_default();
    let drive = path.len() == 3 && path.ends_with(":\\");
    let folder = is_folder(&sel[0]);
    let folders = sel.iter().take(64).all(is_folder);
    let ext = if folder { String::new() } else { extension(&path) };
    let same_type = sel.iter().take(64).all(|i| !is_folder(i) && Pidl::of(i).and_then(|p| p.path()).is_some_and(|p| extension(&p) == ext));
    let container = folder || ext == ".zip";

    if at.can_rename {
        top.push(Item::new("Rename", '\u{E8AC}', move || a.rename()));
    }
    if !folders {
        let t = t.clone();
        top.push(Item::new("Share", '\u{E72D}', move || share(a, &t)));
    }
    if at.can_move {
        top.push(Item::new("Delete", '\u{E74D}', view(cmd::DELETE)));
    }

    let mut v = vec![];
    let first = items[0].clone();
    {
        let (t, items) = (t.clone(), items.clone());
        v.push(
            Item::new("Open", if folder { '\u{E838}' } else { '\u{E8E5}' }, move || {
                if one && folder {
                    a.go(&items[0]);
                } else {
                    report(a, t.verb("open"));
                }
            })
            .accel("Enter"),
        );
    }
    if !folder && same_type {
        let (t, e) = (t.clone(), ext.clone());
        v.push(Item::submenu("Open with", '\u{E7AC}', move || open_with(a, &t, &e)));
    }
    if [".exe", ".msi", ".bat", ".cmd", ".com", ".lnk"].contains(&ext.as_str()) && one {
        v.push(Item::new("Run as administrator", '\u{E7EF}', verb("runas")));
    }
    if [".ttf", ".otf", ".ttc", ".inf"].contains(&ext.as_str()) {
        v.push(Item::new("Install", '\u{E896}', verb("install")));
    }
    if one && container {
        let (p, q) = (first.clone(), first.clone());
        v.push(Item::new("Open in new tab", '\u{E8A7}', move || a.open_tab(p.clone(), true)));
        v.push(Item::new("Open in new window", '\u{E78B}', move || session::spawn(&q.parsing())));
    }
    if !folder && !container && ext != ".lnk" && sel.iter().take(64).all(|i| !is_folder(i)) {
        // Any file can be opened in Oxide's editor; binary files are asked about.
        let paths: Vec<std::path::PathBuf> = items.iter().filter_map(|p| p.path()).map(std::path::PathBuf::from).collect();
        v.push(Item::new("Open in new tab", '\u{E8A7}', move || {
            for p in &paths {
                a.open_doc(crate::doc::Spec { path: Some(p.clone()), ..Default::default() }, true);
            }
        }));
    }
    if ext == ".lnk" && one {
        v.push(Item::new("Open file location", '\u{E838}', verb("opencontaining")));
    }
    // Late entries land in front of the next item; see `mark` below.
    let mark_share = v.len();
    if !folders {
        // Explorer's own handler for this entry ({9ad244df-...}) crashes when it
        // runs outside explorer.exe, so the entry opens the share sheet itself.
        let t = t.clone();
        v.push(Item::new("Share with", '\u{E72D}', move || share(a, &t)));
    }
    if one && is_image(&path) {
        v.push(Item::new("Set as desktop background", '\u{E91B}', verb("setdesktopwallpaper")));
    }
    if !folder && sel.len() <= 64 && same_type && is_image(&path) {
        v.push(Item::new("Rotate right", '\u{E7AD}', verb("rotate90")));
        v.push(Item::new("Rotate left", '\u{E7A7}', verb("rotate270")));
    }
    if ext == ".zip" {
        v.push(Item::new("Extract All...", '\u{E8B7}', verb("extract")));
    }
    // Any mix of archives will do, as in the Files app.
    let paths = || sel.iter().zip(&items).map(|(i, p)| p.path().filter(|p| !is_folder(i) && extract::is_archive(&extension(p))).map(std::path::PathBuf::from));
    if sel.len() == items.len()
        && let Some(paths) = paths().collect::<Option<Vec<_>>>()
    {
        v.push(Item::new("Extract here (smart)", '\u{F012}', move || a.extract(&paths)));
    }
    if one && folder {
        v.push(Item::new("Pin to Quick access", '\u{E718}', verb("pintohome")));
    }
    if one && (container || ext == ".exe") {
        v.push(Item::new("Pin to Start", '\u{E840}', verb("PinToStartScreen")));
    }
    if one && !folder {
        v.push(Item::new("Add to Favorites", '\u{E734}', verb("pintohomefile")));
    }
    if drive {
        v.push(Item::new("Format...", '\u{EDA2}', verb("format")));
    }
    let copy = {
        let t = t.clone();
        Item::new("Copy as path", '\u{E8C8}', move || copy_paths(a, &t)).accel("Ctrl+Shift+C").tag(COMPRESS).mark()
    };
    v.push(copy);
    if v[mark_share].tag == 0 {
        let m = v[mark_share].clone();
        v[mark_share] = m.tag(SHARING).mark();
    }
    v.push(Item::new("Properties", '\u{E90F}', verb("properties")).accel("Alt+Enter"));

    if !drive {
        ext::query(Command::builtin(COMPRESS_TO), items.clone(), COMPRESS, 0, Some('\u{F012}'), tx);
    }
    if !folders {
        ext::query(Command::builtin(SEND_TO_PHONE), items.clone(), SHARING, 0, Some('\u{E8EA}'), tx);
    }
    let kinds: Vec<&str> = match () {
        _ if drive => vec!["drive"],
        _ if folders => vec!["directory"],
        _ if same_type => vec!["*", &ext],
        _ => vec!["*"],
    };
    if one && folder && !path.is_empty() {
        open_in_terminal(path.clone(), tx);
    }
    packaged(&kinds, &items, tx);
    Menu { top, items: v, ..Default::default() }
}

/// Queries every packaged extension registered for these item types.
fn packaged(kinds: &[&str], items: &[Pidl], tx: &std::sync::mpsc::Sender<LateItem>) {
    // Windows Terminal's "Open in Terminal" is replaced by Oxide's own.
    let mut seen = vec![WT_OPEN_HERE];
    for v in verbs().iter().filter(|v| kinds.contains(&v.item_type.as_str())) {
        if !seen.contains(&v.clsid) {
            seen.push(v.clsid);
            let c = Command { clsid: v.clsid, path: vec![], packaged: true };
            ext::query(c, items.to_vec(), EXT, seen.len() as u32, None, tx);
        }
    }
}

/// Windows Terminal's OpenTerminalHere verb (its AppxManifest.xml).
const WT_OPEN_HERE: GUID = GUID::from_u128(0x9f156763_7844_4dc4_b2b1_901f640f5155);

/// "Open in Terminal": a terminal tab in this folder. It goes with the
/// extension entries, where Explorer shows Windows Terminal's.
fn open_in_terminal(dir: String, tx: &std::sync::mpsc::Sender<LateItem>) {
    let _ = tx.send(Box::new(move || {
        let mut it = Item::new("Open in Terminal", '\u{E756}', move || {
            if let Some(a) = crate::window::app() {
                a.open_terminal(crate::term::Spec { dir: Some(dir.clone()), ..Default::default() }, true);
            }
        });
        if let Some(i) = crate::window::terminal_icon() {
            it.icon = menu::Icon::Image(i);
        }
        it.tag = EXT;
        it.seq = 0;
        it
    }));
}

fn folder_menu(a: &'static App, t: &Rc<Tab>, tx: &std::sync::mpsc::Sender<LateItem>) -> Menu {
    let here = t.place.borrow().clone();
    let on_disk = here.path().is_some();
    let mut top = vec![];
    if can_paste() && on_disk {
        let (x, y) = (t.clone(), t.clone());
        top.push(Item::new("Paste", '\u{E77F}', move || x.view_command(cmd::PASTE)));
        top.push(Item::new("Shortcut", '\u{E71B}', move || y.view_command(cmd::PASTE_SHORTCUT)));
    }
    let (v, s, g) = (t.clone(), t.clone(), t.clone());
    let mut items = vec![
        Item::submenu("View", '\u{E71D}', move || view_items(a, &v)),
        Item::submenu("Sort by", '\u{E8CB}', move || sort_items(&s)),
        Item::submenu("Group by", '\u{F168}', move || group_items(&g)),
        Item::sep(),
    ];
    if on_disk {
        let n = t.clone();
        items.push(Item::submenu("New", '\u{E710}', move || new_items(a, &n)));
        if let Some(d) = here.path() {
            open_in_terminal(d, tx);
        }
        packaged(&[r"directory\background"], &[here], tx);
    }
    if in_bin(t) {
        items.push(Item::new("Empty Recycle Bin", '\u{E74D}', move || empty_bin(a)));
    }
    let p = t.clone();
    items.push(Item::new("Properties", '\u{E90F}', move || properties(a, &p)).accel("Alt+Enter"));
    Menu { top, items, ..Default::default() }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn extensions() {
        assert_eq!(extension(r"C:\a.b\file"), "");
        assert_eq!(extension(r"C:\a.b\x.TAR.Gz"), ".gz");
        assert!(is_image("x.JPG") && !is_image("jpg.txt"));
    }
    #[test]
    fn folder_facts() {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        let w = Pidl::parse(r"C:\Windows").unwrap().item().unwrap();
        let f = Pidl::parse(r"C:\Windows\explorer.exe").unwrap();
        assert!(is_folder(&w) && !is_folder(&f.item().unwrap()));
        assert!(attributes(&[w, f.item().unwrap()]).all_files_on_disk);
        assert!(!attributes(&[]).all_files_on_disk);
        assert!(subfolders(&Pidl::parse(r"C:\Windows").unwrap()).iter().any(|x| x.0.eq_ignore_ascii_case("system32")));
    }
    #[test]
    fn settings_match_the_registry() {
        use windows::Win32::System::Registry::HKEY_CURRENT_USER;
        let k = r"Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced";
        let v = |n| crate::theme::reg_dword(HKEY_CURRENT_USER, k, n);
        assert_eq!(setting(SSF_SHOWEXTENSIONS.0), v("HideFileExt") == Some(0));
        assert_eq!(setting(SSF_SHOWALLOBJECTS.0), v("Hidden") == Some(1));
    }
}
