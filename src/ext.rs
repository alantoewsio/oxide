//! Explorer commands implemented by other components: the built-in
//! CommandStore handlers and packaged (MSIX) context menu extensions.
//!
//! Every handler is queried on its own thread. A slow or hung extension can
//! only delay its own entry, never the menu.
use crate::gfx::Image;
use crate::menu::{Icon, Item, LateItem};
use crate::shell::*;
use std::cell::{OnceCell, RefCell};
use std::rc::Rc;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::Sender;
use windows::Win32::Foundation::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Registry::*;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

/// A packaged verb: the item type it applies to and its COM class.
#[derive(Clone, Debug, PartialEq)]
pub struct Verb {
    pub item_type: String,
    pub clsid: GUID,
}
static VERBS: OnceLock<Vec<Verb>> = OnceLock::new();

pub fn reg_subkeys(root: HKEY, path: &str) -> Vec<String> {
    let mut out = vec![];
    let mut k = HKEY::default();
    unsafe {
        if RegOpenKeyExW(root, &HSTRING::from(path), None, KEY_READ, &mut k).is_err() {
            return out;
        }
        let mut b = [0u16; 512];
        for i in 0.. {
            let mut n = b.len() as u32;
            if RegEnumKeyExW(k, i, Some(PWSTR(b.as_mut_ptr())), &mut n, None, None, None, None).is_err() {
                break;
            }
            out.push(String::from_utf16_lossy(&b[..n as usize]));
        }
        let _ = RegCloseKey(k);
    }
    out
}
pub fn reg_string(root: HKEY, path: &str, name: &str) -> Option<String> {
    let mut b = [0u16; 1024];
    let mut n = size_of_val(&b) as u32;
    unsafe {
        let r = RegGetValueW(root, &HSTRING::from(path), &HSTRING::from(name), RRF_RT_REG_SZ, None, Some(b.as_mut_ptr() as _), Some(&mut n));
        r.ok().ok()?;
    }
    Some(String::from_utf16_lossy(&b[..(n as usize / 2).saturating_sub(1)]))
}

fn attr<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let mut from = 0;
    while let Some(i) = tag[from..].find(name) {
        let s = from + i;
        let rest = tag[s + name.len()..].trim_start();
        if tag[..s].ends_with(|c: char| c.is_whitespace())
            && let Some(v) = rest.strip_prefix('=')
        {
            let v = v.trim_start();
            let q = v.chars().next().filter(|q| matches!(q, '"' | '\''))?;
            return v[1..].split(q).next();
        }
        from = s + name.len();
    }
    None
}

/// Finds the FileExplorerContextMenus verbs in an AppxManifest.
fn parse_manifest(xml: &str) -> Vec<Verb> {
    let mut out = vec![];
    let mut ty = String::new();
    let mut inside = false;
    for tag in xml.split('<').skip(1) {
        let tag = tag.split('>').next().unwrap_or("");
        let closing = tag.starts_with('/');
        let name = tag.trim_start_matches('/').split(|c: char| c.is_whitespace() || c == '/').next().unwrap_or("");
        match name.rsplit(':').next().unwrap_or("") {
            "FileExplorerContextMenus" => inside = !closing,
            "ItemType" if inside && !closing => ty = attr(tag, "Type").unwrap_or("").to_lowercase(),
            "Verb" if inside && !closing => {
                if let Some(clsid) = attr(tag, "Clsid").and_then(parse_guid) {
                    out.push(Verb { item_type: ty.clone(), clsid });
                }
            }
            _ => {}
        }
    }
    out
}

fn parse_guid(s: &str) -> Option<GUID> {
    let hex: String = s.chars().filter(|c| c.is_ascii_hexdigit()).collect();
    let shape_ok = s.trim_matches(['{', '}']).len() == 36 && hex.len() == 32;
    if shape_ok { u128::from_str_radix(&hex, 16).ok().map(GUID::from_u128) } else { None }
}

/// Scans the installed packages once. Started in the background at launch.
pub fn verbs() -> &'static [Verb] {
    VERBS.get_or_init(|| {
        let base = r"Local Settings\Software\Microsoft\Windows\CurrentVersion\AppModel\Repository\Packages";
        let store = expand(r"%ProgramFiles%\WindowsApps");
        let mut out: Vec<Verb> = vec![];
        for p in reg_subkeys(HKEY_CLASSES_ROOT, base) {
            let Some(root) = reg_string(HKEY_CLASSES_ROOT, &format!(r"{base}\{p}"), "PackageRootFolder") else { continue };
            // Packages with an external location (VS Code, PowerToys) register
            // that folder; their manifest stays in WindowsApps.
            let raw = std::fs::read(format!(r"{root}\AppxManifest.xml")).or_else(|_| std::fs::read(format!(r"{store}\{p}\AppxManifest.xml")));
            let Ok(raw) = raw else { continue };
            for v in parse_manifest(&String::from_utf8_lossy(&raw)) {
                if !out.contains(&v) {
                    out.push(v);
                }
            }
        }
        out
    })
}

/// A handler plus the path to one of its subcommands.
#[derive(Clone)]
pub struct Command {
    pub clsid: GUID,
    pub path: Vec<usize>,
    pub packaged: bool,
}
impl Command {
    pub fn builtin(clsid: u128) -> Command {
        Command { clsid: GUID::from_u128(clsid), path: vec![], packaged: false }
    }
}

struct Found {
    title: String,
    icon: Option<Image>,
    disabled: bool,
    cmd: Command,
    subs: Vec<Found>,
}

pub fn array(items: &[Pidl]) -> Result<IShellItemArray> {
    let v: Vec<*const ITEMIDLIST> = items.iter().map(|p| p.ptr()).collect();
    unsafe { SHCreateShellItemArrayFromIDLists(&v) }
}

fn subcommands(c: &IExplorerCommand) -> Vec<IExplorerCommand> {
    let mut out = vec![];
    unsafe {
        if let Ok(e) = c.EnumSubCommands() {
            let mut one = [None];
            while out.len() < 64 && e.Next(&mut one, None) == S_OK {
                match one[0].take() {
                    Some(c) => out.push(c),
                    None => break,
                }
            }
        }
    }
    out
}

fn describe(c: &IExplorerCommand, arr: &IShellItemArray, cmd: Command, depth: u32) -> Option<Found> {
    unsafe {
        let state = c.GetState(arr, true).unwrap_or(0);
        if state & ECS_HIDDEN.0 as u32 != 0 {
            return None;
        }
        let title = indirect(&take(c.GetTitle(arr).ok()?));
        if title.is_empty() {
            return None;
        }
        let icon = c.GetIcon(arr).ok().map(take).filter(|s| !s.is_empty()).and_then(|s| icon_at(&s, 32));
        let has_subs = c.GetFlags().unwrap_or(0) & ECF_HASSUBCOMMANDS.0 as u32 != 0;
        let mut subs = vec![];
        if has_subs && depth < 3 {
            for (i, s) in subcommands(c).into_iter().enumerate() {
                let mut cmd = cmd.clone();
                cmd.path.push(i);
                subs.extend(describe(&s, arr, cmd, depth + 1));
            }
        }
        if has_subs && subs.is_empty() {
            return None;
        }
        Some(Found { title, icon, disabled: state & ECS_DISABLED.0 as u32 != 0, cmd, subs })
    }
}

fn create(cmd: &Command) -> Result<IExplorerCommand> {
    unsafe {
        // Packaged extensions normally offer a surrogate process. Preferring it
        // keeps their faults out of this window.
        let mut c: IExplorerCommand = match CoCreateInstance(&cmd.clsid, None, CLSCTX_LOCAL_SERVER) {
            Ok(c) if cmd.packaged => c,
            _ => CoCreateInstance(&cmd.clsid, None, CLSCTX_INPROC_SERVER)?,
        };
        for &i in &cmd.path {
            c = subcommands(&c).into_iter().nth(i).ok_or_else(|| Error::from(E_FAIL))?;
        }
        Ok(c)
    }
}

fn to_item(f: Found, items: Rc<Vec<Pidl>>, glyph: Option<char>) -> Item {
    let icon = match (f.icon, glyph) {
        (_, Some(g)) => Icon::Glyph(g),
        (Some(i), _) => Icon::Image(Rc::new(i)),
        _ => Icon::None,
    };
    let mut it = Item { text: f.title.replace('&', ""), icon, disabled: f.disabled, ..Default::default() };
    if f.subs.is_empty() {
        let cmd = f.cmd;
        it.act = Some(Rc::new(move || run(cmd.clone(), items.to_vec())));
    } else {
        let subs = RefCell::new(f.subs);
        let made: OnceCell<Vec<Item>> = OnceCell::new();
        it.sub = Some(Rc::new(move || {
            made.get_or_init(|| subs.take().into_iter().map(|s| to_item(s, items.clone(), None)).collect()).clone()
        }));
    }
    it
}

/// Asks one handler for its entry and sends it to the open menu.
pub fn query(cmd: Command, items: Vec<Pidl>, tag: u32, seq: u32, glyph: Option<char>, late: &Sender<LateItem>) {
    let tx = late.clone();
    let _ = std::thread::Builder::new().name("oxide-ext".into()).spawn(move || unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        let found = (|| {
            let arr = array(&items).ok()?;
            describe(&create(&cmd).ok()?, &arr, cmd, 0)
        })();
        if let Some(f) = found {
            let _ = tx.send(Box::new(move || Item { tag, seq, ..to_item(f, Rc::new(items), glyph) }));
        }
        CoUninitialize();
    });
}

/// Runs a command on its own thread, which then stays alive for a while to
/// serve windows or asynchronous work the command may have started.
pub fn run(cmd: Command, items: Vec<Pidl>) {
    RUNNING.fetch_add(1, Ordering::SeqCst);
    let job = std::thread::Builder::new().name("oxide-invoke".into()).spawn(move || unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        if let (Ok(arr), Ok(c)) = (array(&items), create(&cmd)) {
            let _ = AllowSetForegroundWindow(ASFW_ANY);
            let _ = c.Invoke(&arr, None);
            let quiet = SetTimer(None, 0, 5000, None);
            let mut m = MSG::default();
            while GetMessageW(&mut m, None, 0, 0).as_bool() {
                if m.message == WM_TIMER && m.hwnd.is_invalid() && m.wParam.0 == quiet && !has_windows() {
                    break;
                }
                let _ = TranslateMessage(&m);
                DispatchMessageW(&m);
            }
        }
        CoUninitialize();
        RUNNING.fetch_sub(1, Ordering::SeqCst);
    });
    if job.is_err() {
        RUNNING.fetch_sub(1, Ordering::SeqCst);
    }
}
static RUNNING: AtomicUsize = AtomicUsize::new(0);
/// True while a command is still working; the process waits for it on exit.
pub fn busy() -> bool {
    RUNNING.load(Ordering::SeqCst) > 0
}

fn has_windows() -> bool {
    unsafe extern "system" fn visit(h: HWND, l: LPARAM) -> BOOL {
        unsafe {
            if IsWindowVisible(h).as_bool() {
                *(l.0 as *mut bool) = true;
            }
        }
        TRUE
    }
    let mut any = false;
    unsafe {
        let _ = EnumThreadWindows(GetCurrentThreadId(), Some(visit), LPARAM(&mut any as *mut _ as isize));
    }
    any
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reads_manifest_verbs() {
        let xml = r#"<Package><desktop4:Extension Category="windows.fileExplorerContextMenus">
          <desktop4:FileExplorerContextMenus>
            <desktop5:ItemType Type="Directory"><desktop5:Verb Id="A" Clsid="9F156763-7844-4DC4-B2B1-901F640F5155" /></desktop5:ItemType>
            <desktop4:ItemType Type=".TXT"><desktop4:Verb Clsid="{CA6CC9F1-867A-481E-951E-A28C5E4F01EA}" Id="B"/></desktop4:ItemType>
          </desktop4:FileExplorerContextMenus></desktop4:Extension>
          <uap:ItemType Type="x"/><Verb Clsid="9F156763-7844-4DC4-B2B1-901F640F5155"/></Package>"#;
        let v = parse_manifest(xml);
        assert_eq!(v.len(), 2);
        assert_eq!(v[0].item_type, "directory");
        assert_eq!(v[1].item_type, ".txt");
        assert_eq!(v[1].clsid, GUID::from_u128(0xCA6CC9F1_867A_481E_951E_A28C5E4F01EA));
    }
    #[test]
    fn tolerates_bad_manifests() {
        assert!(parse_manifest("").is_empty());
        assert!(parse_manifest("<a:FileExplorerContextMenus><a:Verb Clsid='nope'/><a:Verb/><a:Verb Clsid=").is_empty());
    }
    /// Lists what this computer's extensions answer:
    /// `cargo test installed -- --ignored --nocapture`
    #[test]
    #[ignore = "depends on the installed apps"]
    fn installed() {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let file = array(&[Pidl::parse(r"C:\Windows\win.ini").unwrap()]).unwrap();
            for v in verbs() {
                let local = CoCreateInstance::<_, IExplorerCommand>(&v.clsid, None, CLSCTX_LOCAL_SERVER).map(|_| ()).map_err(|e| e.code().0);
                let c = Command { clsid: v.clsid, path: vec![], packaged: true };
                let r = create(&c).map(|c| (c.GetState(&file, true), c.GetTitle(&file).map(|t| take(t))));
                println!("{:22} {:?} local {local:x?} -> {r:x?}", v.item_type, v.clsid);
            }
        }
    }
}
