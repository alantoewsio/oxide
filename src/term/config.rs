//! Terminal settings, read the way Windows Terminal reads its own: its
//! defaults, the profiles its generators make (PowerShell, WSL, Visual
//! Studio), fragments installed by other apps, and the user's settings.json.
//!
//! Oxide never writes Windows Terminal's file. Changes made on Oxide's
//! settings page go to `terminal.json` in Oxide's data folder, which has the
//! same layout and is laid over the user's settings (docs/evidence.md).
use super::json;
use crate::ext::{reg_string, reg_subkeys};
use crate::shell::{data_dir, expand};
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use windows::Win32::System::Registry::{HKEY_CLASSES_ROOT, HKEY_CURRENT_USER};

/// Namespaces of Windows Terminal's v5 profile GUIDs. The legacy one names
/// the built-in profiles, the runtime one those of generators and fragments.
const LEGACY_NS: u128 = 0x2bde4a90_d05f_401c_9492_e40884ead1d8;
const RUNTIME_NS: u128 = 0xf65ddb7e_706b_4499_8a50_40313caf510a;
/// Schemes and built-in profiles from Windows Terminal 1.25 (MIT licence),
/// for computers without it.
const EMBEDDED: &str = include_str!("../../assets/terminal-defaults.json");

pub const PWSH_SOURCE: &str = "Windows.Terminal.PowershellCore";
const WSL_SOURCE: &str = "Windows.Terminal.Wsl";
const VS_SOURCE: &str = "Windows.Terminal.VisualStudio";

// ----- GUIDs -----

fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476, 0xC3D2E1F0];
    let mut m = data.to_vec();
    m.push(0x80);
    while m.len() % 64 != 56 {
        m.push(0);
    }
    m.extend((data.len() as u64 * 8).to_be_bytes());
    for c in m.chunks(64) {
        let mut w = [0u32; 80];
        for i in 0..16 {
            w[i] = u32::from_be_bytes(c[i * 4..i * 4 + 4].try_into().unwrap());
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = h;
        for (i, w) in w.iter().enumerate() {
            let (f, k) = match i {
                0..20 => ((b & c) | (!b & d), 0x5A827999),
                20..40 => (b ^ c ^ d, 0x6ED9EBA1),
                40..60 => ((b & c) | (b & d) | (c & d), 0x8F1BBCDC),
                _ => (b ^ c ^ d, 0xCA62C1D6),
            };
            let t = a.rotate_left(5).wrapping_add(f).wrapping_add(e).wrapping_add(k).wrapping_add(*w);
            (e, d, c, b, a) = (d, c, b.rotate_left(30), a, t);
        }
        for (x, y) in h.iter_mut().zip([a, b, c, d, e]) {
            *x = x.wrapping_add(y);
        }
    }
    let mut out = [0u8; 20];
    for (i, x) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&x.to_be_bytes());
    }
    out
}

/// RFC 4122 version 5 UUID of a UTF-16 name, as Windows Terminal makes them.
fn v5(ns: [u8; 16], name: &str) -> [u8; 16] {
    let mut data = ns.to_vec();
    data.extend(name.encode_utf16().flat_map(u16::to_le_bytes));
    let mut g = [0u8; 16];
    g.copy_from_slice(&sha1(&data)[..16]);
    g[6] = (g[6] & 0x0f) | 0x50;
    g[8] = (g[8] & 0x3f) | 0x80;
    g
}
fn guid_text(g: [u8; 16]) -> String {
    let h: String = g.iter().map(|b| format!("{b:02x}")).collect();
    format!("{{{}-{}-{}-{}-{}}}", &h[0..8], &h[8..12], &h[12..16], &h[16..20], &h[20..])
}
/// The GUID Windows Terminal gives a profile that has none of its own.
pub fn profile_guid(source: Option<&str>, name: &str) -> String {
    match source {
        Some(s) => guid_text(v5(v5(RUNTIME_NS.to_be_bytes(), s), name)),
        None => guid_text(v5(LEGACY_NS.to_be_bytes(), name)),
    }
}
pub fn norm_guid(s: &str) -> String {
    format!("{{{}}}", s.trim().trim_matches(['{', '}']).to_ascii_lowercase())
}
pub fn new_guid() -> String {
    let g = unsafe { windows::Win32::System::Com::CoCreateGuid() }.unwrap_or_default();
    norm_guid(&format!("{g:?}"))
}

// ----- colour schemes -----

pub const SCHEME_KEYS: [&str; 16] = [
    "black", "red", "green", "yellow", "blue", "purple", "cyan", "white", "brightBlack", "brightRed", "brightGreen", "brightYellow",
    "brightBlue", "brightPurple", "brightCyan", "brightWhite",
];

/// "#RRGGBB" (also "#RGB" and "#RRGGBBAA") as 0xRRGGBB.
pub fn color(v: &Value) -> Option<u32> {
    let s = v.as_str()?.trim().strip_prefix('#')?;
    let n = u32::from_str_radix(s, 16).ok()?;
    match s.len() {
        6 => Some(n),
        8 => Some(n >> 8),
        3 => Some(((n >> 8) & 15) * 0x110000 + ((n >> 4) & 15) * 0x1100 + (n & 15) * 0x11),
        _ => None,
    }
}
pub fn color_text(c: u32) -> String {
    format!("#{c:06X}")
}

#[derive(Clone, Debug, PartialEq)]
pub struct Scheme {
    pub name: String,
    pub fg: u32,
    pub bg: u32,
    pub cursor: u32,
    pub selection: u32,
    pub ansi: [u32; 16],
}
impl Scheme {
    fn from(m: &Map<String, Value>) -> Option<Scheme> {
        let get = |k: &str, d: u32| m.get(k).and_then(color).unwrap_or(d);
        let campbell = CAMPBELL;
        let mut ansi = campbell.ansi;
        for (i, k) in SCHEME_KEYS.iter().enumerate() {
            ansi[i] = get(k, ansi[i]);
        }
        Some(Scheme {
            name: m.get("name")?.as_str()?.to_string(),
            fg: get("foreground", campbell.fg),
            bg: get("background", campbell.bg),
            cursor: get("cursorColor", 0xffffff),
            selection: get("selectionBackground", 0xffffff),
            ansi,
        })
    }
}
const CAMPBELL: Scheme = Scheme {
    name: String::new(),
    fg: 0xCCCCCC,
    bg: 0x0C0C0C,
    cursor: 0xFFFFFF,
    selection: 0xFFFFFF,
    ansi: [
        0x0C0C0C, 0xC50F1F, 0x13A10E, 0xC19C00, 0x0037DA, 0x881798, 0x3A96DD, 0xCCCCCC, 0x767676, 0xE74856, 0x16C60C, 0xF9F1A5, 0x3B78FF,
        0xB4009E, 0x61D6D6, 0xF2F2F2,
    ],
};

// ----- profiles -----

#[derive(Clone, Debug)]
pub struct Profile {
    pub guid: String,
    pub name: String,
    pub source: Option<String>,
    pub hidden: bool,
    /// Made on Oxide's settings page; Windows Terminal does not know it.
    pub oxide_only: bool,
    /// Every setting after inheritance.
    pub s: Map<String, Value>,
}
impl Profile {
    pub fn str(&self, k: &str) -> Option<&str> {
        self.s.get(k)?.as_str().filter(|s| !s.is_empty())
    }
    pub fn num(&self, k: &str) -> Option<f64> {
        self.s.get(k)?.as_f64()
    }
    pub fn flag(&self, k: &str) -> bool {
        self.s.get(k).and_then(Value::as_bool).unwrap_or(false)
    }
    pub fn commandline(&self) -> String {
        expand(self.str("commandline").unwrap_or(r"%SystemRoot%\System32\cmd.exe"))
    }
    /// None means the directory Oxide itself runs in.
    pub fn starting_directory(&self) -> Option<String> {
        self.str("startingDirectory").map(expand)
    }
    pub fn font_face(&self) -> String {
        self.str("fontFace").unwrap_or("Cascadia Mono").split(',').next().unwrap_or("").trim().to_string()
    }
    pub fn font_size(&self) -> f32 {
        (self.num("fontSize").unwrap_or(12.0) as f32).clamp(1.0, 128.0)
    }
    pub fn bold_weight(&self) -> bool {
        matches!(self.str("intenseTextStyle"), Some("bold" | "all"))
    }
    pub fn bright_bold(&self) -> bool {
        !matches!(self.str("intenseTextStyle"), Some("bold" | "none"))
    }
    /// Left, top, right, bottom.
    pub fn padding(&self) -> [f32; 4] {
        let v: Vec<f32> = match self.s.get("padding") {
            Some(Value::Number(n)) => vec![n.as_f64().unwrap_or(8.0) as f32],
            Some(Value::String(s)) => s.split(',').filter_map(|x| x.trim().parse().ok()).collect(),
            _ => vec![],
        };
        match v[..] {
            [a] => [a; 4],
            [a, b] => [a, b, a, b],
            [a, b, c, d] => [a, b, c, d],
            _ => [8.0; 4],
        }
    }
    pub fn history(&self) -> usize {
        self.num("historySize").unwrap_or(9001.0).clamp(0.0, 1_000_000.0) as usize
    }
    pub fn color_scheme(&self) -> &str {
        match self.s.get("colorScheme") {
            Some(Value::String(s)) => s,
            // Windows Terminal also accepts {"dark": ..., "light": ...}.
            Some(Value::Object(o)) => o.get("dark").and_then(Value::as_str).unwrap_or("Campbell"),
            _ => "Campbell",
        }
    }
    pub fn cursor_shape(&self) -> &str {
        self.str("cursorShape").unwrap_or("bar")
    }
    pub fn close_on_exit(&self) -> &str {
        match self.s.get("closeOnExit") {
            Some(Value::Bool(true)) => "always",
            Some(Value::Bool(false)) => "never",
            _ => self.str("closeOnExit").unwrap_or("automatic"),
        }
    }
    pub fn bell(&self) -> &str {
        match self.s.get("bellStyle") {
            Some(Value::Array(a)) => a.first().and_then(Value::as_str).unwrap_or("none"),
            _ => self.str("bellStyle").unwrap_or("audible"),
        }
    }
    pub fn antialiasing(&self) -> &str {
        self.str("antialiasingMode").unwrap_or("grayscale")
    }
}

/// Values a profile has when nothing else sets them.
fn base_profile() -> Map<String, Value> {
    let v = json!({
        "fontFace": "Cascadia Mono", "fontSize": 12, "colorScheme": "Campbell", "cursorShape": "bar",
        "padding": "8, 8, 8, 8", "historySize": 9001, "closeOnExit": "automatic", "antialiasingMode": "grayscale",
        "startingDirectory": "%USERPROFILE%", "bellStyle": "audible", "snapOnInput": true,
        "suppressApplicationTitle": false, "intenseTextStyle": "bright", "hidden": false
    });
    v.as_object().cloned().unwrap_or_default()
}
fn base_globals() -> Map<String, Value> {
    let v = json!({
        "copyOnSelect": false, "trimPaste": true, "warning.multiLinePaste": true,
        "wordDelimiters": " /\\()\"'-.,:;<>~!@#$%^&*|+=[]{}~?\u{2502}",
    });
    v.as_object().cloned().unwrap_or_default()
}

/// Newer files nest font settings ("font": {"face": ...}); Oxide uses the
/// older flat names, which Windows Terminal also reads.
fn flatten(mut m: Map<String, Value>) -> Map<String, Value> {
    if let Some(Value::Object(f)) = m.remove("font") {
        for (k, name) in [("face", "fontFace"), ("size", "fontSize"), ("weight", "fontWeight")] {
            if let Some(v) = f.get(k) {
                m.entry(name).or_insert(v.clone());
            }
        }
    }
    if let Some(g) = m.get("guid").and_then(Value::as_str) {
        let g = norm_guid(g);
        m.insert("guid".into(), Value::String(g));
    }
    m
}
fn layer(into: &mut Map<String, Value>, from: &Map<String, Value>) {
    for (k, v) in from {
        into.insert(k.clone(), v.clone());
    }
}

// ----- the documents -----

/// Normalises "profiles" to {"defaults": {}, "list": []}.
fn split_profiles(doc: &Value) -> (Map<String, Value>, Vec<Map<String, Value>>) {
    let flat = |a: &Vec<Value>| a.iter().filter_map(|p| p.as_object().cloned()).map(flatten).collect();
    match doc.get("profiles") {
        Some(Value::Array(a)) => (Map::new(), flat(a)),
        Some(Value::Object(o)) => (
            o.get("defaults").and_then(Value::as_object).cloned().map(flatten).unwrap_or_default(),
            o.get("list").and_then(Value::as_array).map(flat).unwrap_or_default(),
        ),
        _ => (Map::new(), vec![]),
    }
}
fn same_profile(a: &Map<String, Value>, b: &Map<String, Value>) -> bool {
    match (a.get("guid").and_then(Value::as_str), b.get("guid").and_then(Value::as_str)) {
        (Some(x), Some(y)) => norm_guid(x) == norm_guid(y),
        (None, None) => a.get("name").is_some() && a.get("name") == b.get("name"),
        _ => false,
    }
}

fn wt_install() -> Option<PathBuf> {
    let base = r"Local Settings\Software\Microsoft\Windows\CurrentVersion\AppModel\Repository\Packages";
    let keys = reg_subkeys(HKEY_CLASSES_ROOT, base);
    for family in ["Microsoft.WindowsTerminal_", "Microsoft.WindowsTerminalPreview_"] {
        let mut found: Vec<(Vec<u32>, PathBuf)> = keys
            .iter()
            .filter(|k| k.starts_with(family))
            .filter_map(|k| {
                let root = PathBuf::from(reg_string(HKEY_CLASSES_ROOT, &format!(r"{base}\{k}"), "PackageRootFolder")?);
                let ver = k[family.len()..].split('_').next()?.split('.').filter_map(|n| n.parse().ok()).collect();
                root.join("defaults.json").exists().then_some((ver, root))
            })
            .collect();
        found.sort();
        if let Some((_, r)) = found.pop() {
            return Some(r);
        }
    }
    None
}
/// The user's Windows Terminal settings.json: the packaged release, then
/// Preview, then an unpackaged copy.
pub fn wt_user_file() -> Option<PathBuf> {
    let local = PathBuf::from(std::env::var_os("LOCALAPPDATA")?);
    [
        local.join(r"Packages\Microsoft.WindowsTerminal_8wekyb3d8bbwe\LocalState\settings.json"),
        local.join(r"Packages\Microsoft.WindowsTerminalPreview_8wekyb3d8bbwe\LocalState\settings.json"),
        local.join(r"Microsoft\Windows Terminal\settings.json"),
    ]
    .into_iter()
    .find(|p| p.exists())
}
pub fn overlay_path() -> PathBuf {
    data_dir().join("terminal.json")
}

// ----- profile generators -----

/// A PowerShell 7 installation.
#[derive(Clone, Debug)]
pub struct PwshInstall {
    pub exe: PathBuf,
    pub preview: bool,
    pub kind: &'static str,
    pub x86: bool,
    pub version: Vec<u32>,
}
/// Every PowerShell 7 installation, best first, as Windows Terminal ranks
/// them: stable before preview, newest first, traditional installs first.
pub fn pwsh_installs() -> Vec<PwshInstall> {
    let mut out = vec![];
    let env = |k: &str| std::env::var_os(k).map(PathBuf::from);
    for (root, x86) in [(env("ProgramFiles"), false), (env("ProgramFiles(x86)"), true)] {
        let Some(root) = root.map(|r| r.join("PowerShell")) else { continue };
        let Ok(dirs) = std::fs::read_dir(&root) else { continue };
        for d in dirs.flatten() {
            let name = d.file_name().to_string_lossy().to_string();
            let exe = d.path().join("pwsh.exe");
            if exe.exists() {
                let version = name.split(['-', '.']).filter_map(|n| n.parse().ok()).collect();
                out.push(PwshInstall { exe, preview: name.contains("preview"), kind: "traditional", x86, version });
            }
        }
    }
    if let Some(l) = env("LOCALAPPDATA") {
        for (pkg, preview) in [("Microsoft.PowerShell_8wekyb3d8bbwe", false), ("Microsoft.PowerShellPreview_8wekyb3d8bbwe", true)] {
            let exe = l.join(r"Microsoft\WindowsApps").join(pkg).join("pwsh.exe");
            if exe.exists() {
                out.push(PwshInstall { exe, preview, kind: "store", x86: false, version: vec![7] });
            }
        }
    }
    if let Some(h) = env("USERPROFILE") {
        for (p, kind) in [(r".dotnet\tools\pwsh.exe", "dotnet"), (r"scoop\shims\pwsh.exe", "scoop")] {
            let exe = h.join(p);
            if exe.exists() {
                out.push(PwshInstall { exe, preview: false, kind, x86: false, version: vec![7] });
            }
        }
    }
    let rank = |k: &str| ["traditional", "store", "dotnet", "scoop"].iter().position(|x| *x == k).unwrap_or(9);
    out.sort_by(|a, b| a.preview.cmp(&b.preview).then(b.version.cmp(&a.version)).then(rank(a.kind).cmp(&rank(b.kind))).then(a.x86.cmp(&b.x86)));
    out
}
fn quote(p: &Path) -> String {
    let s = p.to_string_lossy();
    if s.contains(' ') { format!("\"{s}\"") } else { s.to_string() }
}
fn pwsh_profiles() -> Vec<Map<String, Value>> {
    let mut out = vec![];
    for (i, p) in pwsh_installs().into_iter().enumerate() {
        let major = p.version.first().copied().unwrap_or(7);
        let mut name = if i == 0 { "PowerShell".to_string() } else { format!("PowerShell {major}") };
        if i > 0 {
            if p.preview {
                name += " Preview";
            }
            if p.x86 {
                name += " (x86)";
            }
            if p.kind != "traditional" {
                name += &format!(" ({})", p.kind);
            }
        }
        // The best one keeps the GUID it had when it was called "PowerShell Core".
        let guid = if i == 0 { profile_guid(None, "PowerShell Core") } else { profile_guid(Some(PWSH_SOURCE), &name) };
        if out.iter().any(|m: &Map<String, Value>| m["guid"] == guid) {
            continue;
        }
        let icon = if p.preview { "ms-appx:///ProfileIcons/pwsh-preview.png" } else { "ms-appx:///ProfileIcons/pwsh.png" };
        let v = json!({ "guid": guid, "name": name, "source": PWSH_SOURCE, "commandline": quote(&p.exe), "icon": icon });
        out.extend(v.as_object().cloned());
    }
    out
}
fn wsl_profiles() -> Vec<Map<String, Value>> {
    let key = r"Software\Microsoft\Windows\CurrentVersion\Lxss";
    let mut out = vec![];
    for d in reg_subkeys(HKEY_CURRENT_USER, key) {
        let Some(name) = reg_string(HKEY_CURRENT_USER, &format!(r"{key}\{d}"), "DistributionName") else { continue };
        if name.starts_with("docker-desktop") || name.starts_with("rancher-desktop") {
            continue;
        }
        let v = json!({
            "guid": profile_guid(Some(WSL_SOURCE), &name), "name": name, "source": WSL_SOURCE,
            "commandline": format!("wsl.exe -d {name}"), "startingDirectory": "~",
            "icon": "ms-appx:///ProfileIcons/{9acb9455-ca41-5af7-950f-6bca1bc9722f}.png",
        });
        out.extend(v.as_object().cloned());
    }
    out
}
fn hidden_command(exe: &Path, args: &[&str]) -> Option<String> {
    use std::os::windows::process::CommandExt;
    let o = std::process::Command::new(exe).args(args).creation_flags(0x0800_0000).output().ok()?;
    Some(String::from_utf8_lossy(&o.stdout).into_owned())
}
fn vs_profiles() -> Vec<Map<String, Value>> {
    let Some(pf) = std::env::var_os("ProgramFiles(x86)") else { return vec![] };
    let vswhere = PathBuf::from(pf).join(r"Microsoft Visual Studio\Installer\vswhere.exe");
    if !vswhere.exists() {
        return vec![];
    }
    let Some(list) = hidden_command(&vswhere, &["-format", "json", "-prerelease", "-utf8"]).and_then(|s| json::parse(&s)) else { return vec![] };
    let mut out = vec![];
    for i in list.as_array().into_iter().flatten() {
        let (Some(id), Some(path)) = (i["instanceId"].as_str(), i["installationPath"].as_str()) else { continue };
        let year = i["catalog"]["productLineVersion"].as_str().unwrap_or("");
        if year < "2019" {
            continue;
        }
        let tools = Path::new(path).join(r"Common7\Tools");
        if tools.join("VsDevCmd.bat").exists() {
            let v = json!({
                "guid": profile_guid(Some(VS_SOURCE), &format!("VsDevCmd{id}")), "name": format!("Developer Command Prompt for VS {year}"),
                "source": VS_SOURCE, "icon": "ms-appx:///ProfileIcons/vs-cmd.png",
                "commandline": format!("cmd.exe /k \"{}\" -startdir=none", tools.join("VsDevCmd.bat").display()),
            });
            out.extend(v.as_object().cloned());
        }
        let dll = tools.join("Microsoft.VisualStudio.DevShell.dll");
        if dll.exists() {
            let cmd = format!("powershell.exe -NoExit -Command \"&{{Import-Module \"\"\"{}\"\"\"; Enter-VsDevShell {id} -SkipAutomaticLocation}}\"", dll.display());
            let v = json!({
                "guid": profile_guid(Some(VS_SOURCE), &format!("VsDevShell{id}")), "name": format!("Developer PowerShell for VS {year}"),
                "source": VS_SOURCE, "icon": "ms-appx:///ProfileIcons/vs-powershell.png", "commandline": cmd,
            });
            out.extend(v.as_object().cloned());
        }
    }
    out
}

/// Profiles and schemes that other apps install for Windows Terminal.
#[derive(Clone, Default)]
struct Fragments {
    profiles: Vec<Map<String, Value>>,
    updates: Vec<Map<String, Value>>,
    schemes: Vec<Map<String, Value>>,
}
fn fragments() -> Fragments {
    let mut f = Fragments::default();
    let roots = [std::env::var_os("ProgramData"), std::env::var_os("LOCALAPPDATA")];
    for root in roots.into_iter().flatten() {
        let dir = PathBuf::from(root).join(r"Microsoft\Windows Terminal\Fragments");
        let Ok(apps) = std::fs::read_dir(dir) else { continue };
        for app in apps.flatten() {
            let source = app.file_name().to_string_lossy().to_string();
            let Ok(files) = std::fs::read_dir(app.path()) else { continue };
            for file in files.flatten().filter(|f| f.path().extension().is_some_and(|e| e.eq_ignore_ascii_case("json"))) {
                let Some(doc) = json::read(&file.path()) else { continue };
                for p in doc["profiles"].as_array().into_iter().flatten().filter_map(Value::as_object) {
                    let mut p = flatten(p.clone());
                    if let Some(u) = p.remove("updates").and_then(|u| u.as_str().map(norm_guid)) {
                        p.insert("guid".into(), Value::String(u));
                        f.updates.push(p);
                        continue;
                    }
                    let Some(name) = p.get("name").and_then(Value::as_str).map(str::to_string) else { continue };
                    p.entry("guid").or_insert_with(|| Value::String(profile_guid(Some(&source), &name)));
                    p.insert("source".into(), Value::String(source.clone()));
                    f.profiles.push(p);
                }
                f.schemes.extend(doc["schemes"].as_array().into_iter().flatten().filter_map(Value::as_object).cloned());
            }
        }
    }
    f
}

#[derive(Clone, Default)]
struct Generated {
    profiles: Vec<Map<String, Value>>,
    fragments: Fragments,
}
fn generate() -> Generated {
    let mut profiles = pwsh_profiles();
    profiles.extend(wsl_profiles());
    profiles.extend(vs_profiles());
    Generated { profiles, fragments: fragments() }
}

// ----- the merged settings -----

pub struct Settings {
    pub globals: Map<String, Value>,
    /// Key bindings from the user's own settings, as (keys, command).
    pub binds: Vec<(String, String)>,
    pub profiles: Vec<Profile>,
    pub schemes: Vec<Scheme>,
    /// Windows Terminal's install folder, for its icons and defaults.
    pub wt_root: Option<PathBuf>,
    /// The user's Windows Terminal settings.json, if there is one.
    pub wt_file: Option<PathBuf>,
    /// Oxide's own layer, as it is on disk.
    pub overlay: Value,
}

impl Settings {
    fn load(g: &Generated) -> Settings {
        let wt_root = wt_install();
        let defaults = wt_root.as_ref().and_then(|r| json::read(&r.join("defaults.json"))).or_else(|| json::parse(EMBEDDED)).unwrap_or(json!({}));
        let wt_file = wt_user_file();
        let user = wt_file.as_deref().and_then(json::read).unwrap_or(json!({}));
        let overlay = json::read(&overlay_path()).unwrap_or(json!({}));
        Settings { wt_root, wt_file, ..Settings::load_from(&defaults, &user, &overlay, g) }
    }

    fn load_from(defaults: &Value, user: &Value, overlay: &Value, g: &Generated) -> Settings {
        let (defaults, user) = (defaults.clone(), user.clone());
        let overlay = overlay.clone();
        let skip = ["profiles", "schemes", "actions", "keybindings", "themes", "newTabMenu", "$help", "$schema"];
        let mut globals = base_globals();
        for doc in [&defaults, &user, &overlay] {
            for (k, v) in doc.as_object().into_iter().flatten().filter(|(k, _)| !skip.contains(&k.as_str())) {
                globals.insert(k.clone(), v.clone());
            }
        }

        let mut schemes: Vec<Map<String, Value>> = vec![];
        let scheme_lists = [&defaults["schemes"], &user["schemes"], &overlay["schemes"]];
        let frag = g.fragments.schemes.iter().cloned();
        let all = scheme_lists.iter().take(1).flat_map(|l| l.as_array().into_iter().flatten().filter_map(Value::as_object).cloned()).chain(frag).chain(
            scheme_lists[1..].iter().flat_map(|l| l.as_array().into_iter().flatten().filter_map(Value::as_object).cloned()),
        );
        for s in all {
            match schemes.iter_mut().find(|x| x.get("name").is_some() && x.get("name") == s.get("name")) {
                Some(x) => layer(x, &s),
                None => schemes.push(s),
            }
        }

        // Profiles that exist without the user: built in, generated, from fragments.
        let disabled: Vec<String> = globals.get("disabledProfileSources").and_then(Value::as_array).into_iter().flatten().filter_map(|v| v.as_str().map(str::to_string)).collect();
        let (_, inbox) = split_profiles(&defaults);
        let mut bases: Vec<Map<String, Value>> = inbox;
        let generated = g.profiles.iter().chain(&g.fragments.profiles);
        bases.extend(generated.filter(|p| !p.get("source").and_then(Value::as_str).is_some_and(|s| disabled.iter().any(|d| d == s))).cloned());
        for u in &g.fragments.updates {
            if let Some(b) = bases.iter_mut().find(|b| same_profile(b, u)) {
                layer(b, u);
            }
        }

        let (wt_defaults, wt_list) = split_profiles(&user);
        let (ox_defaults, ox_list) = split_profiles(&overlay);
        let mut user_defaults = wt_defaults;
        layer(&mut user_defaults, &ox_defaults);
        let mut list = wt_list;
        let mut oxide_only = vec![];
        for o in ox_list {
            match list.iter_mut().find(|p| same_profile(p, &o)) {
                Some(p) => layer(p, &o),
                None => {
                    oxide_only.extend(o.get("guid").and_then(Value::as_str).map(norm_guid));
                    list.push(o);
                }
            }
        }

        let mut used = vec![false; bases.len()];
        let mut profiles = vec![];
        let make = |base: Option<&Map<String, Value>>, entry: Option<&Map<String, Value>>| {
            let mut s = base_profile();
            if let Some(b) = base {
                layer(&mut s, b);
            }
            layer(&mut s, &user_defaults);
            if let Some(e) = entry {
                layer(&mut s, e);
            }
            let name = s.get("name").and_then(Value::as_str).unwrap_or("Profile").to_string();
            let source = s.get("source").and_then(Value::as_str).map(str::to_string);
            let guid = s.get("guid").and_then(Value::as_str).map(norm_guid).unwrap_or_else(|| profile_guid(None, &name));
            s.insert("guid".into(), Value::String(guid.clone()));
            let hidden = s.get("hidden").and_then(Value::as_bool).unwrap_or(false);
            Profile { oxide_only: oxide_only.contains(&guid), guid, name, source, hidden, s }
        };
        for e in &list {
            match bases.iter().position(|b| same_profile(b, e)) {
                Some(i) if !used[i] => {
                    used[i] = true;
                    profiles.push(make(Some(&bases[i]), Some(e)));
                }
                Some(_) => {}
                // A generated profile whose program is gone stays in the
                // user's file but is not shown, as in Windows Terminal.
                None if e.get("source").is_some() => {}
                None => profiles.push(make(None, Some(e))),
            }
        }
        for (i, b) in bases.iter().enumerate() {
            if !used[i] {
                profiles.push(make(Some(b), None));
            }
        }
        let binds = bindings(&[&user, &overlay]);
        Settings { globals, binds, profiles, schemes: schemes.iter().filter_map(Scheme::from).collect(), wt_root: None, wt_file: None, overlay }
    }

    /// The command a key chord runs, such as "paste" for "ctrl+v".
    pub fn bound(&self, keys: &str) -> Option<&str> {
        self.binds.iter().rev().find(|b| b.0 == keys).map(|b| b.1.as_str())
    }
    pub fn flag(&self, k: &str) -> bool {
        self.globals.get(k).and_then(Value::as_bool).unwrap_or(false)
    }
    pub fn text(&self, k: &str) -> String {
        self.globals.get(k).and_then(Value::as_str).unwrap_or("").to_string()
    }
    pub fn visible(&self) -> impl Iterator<Item = &Profile> {
        self.profiles.iter().filter(|p| !p.hidden)
    }
    /// By GUID or by name, as "defaultProfile" may be either.
    pub fn profile(&self, id: &str) -> Option<&Profile> {
        let g = norm_guid(id);
        self.profiles.iter().find(|p| p.guid == g).or_else(|| self.profiles.iter().find(|p| p.name.eq_ignore_ascii_case(id)))
    }
    pub fn default_profile(&self) -> Profile {
        let id = self.text("defaultProfile");
        self.profile(&id)
            .filter(|p| !p.hidden)
            .or_else(|| self.visible().next())
            .or(self.profiles.first())
            .cloned()
            .unwrap_or_else(|| Profile { guid: String::new(), name: "Command Prompt".into(), source: None, hidden: false, oxide_only: false, s: base_profile() })
    }
    pub fn scheme(&self, name: &str) -> Scheme {
        let s = self.schemes.iter().find(|s| s.name == name).or_else(|| self.schemes.iter().find(|s| s.name == "Campbell"));
        s.cloned().unwrap_or(Scheme { name: "Campbell".into(), ..CAMPBELL })
    }
    /// A profile's icon as a file: "ms-appx:///" names a file in Windows
    /// Terminal's package, with a scale qualifier.
    pub fn icon_file(&self, p: &Profile) -> Option<PathBuf> {
        let icon = p.str("icon")?;
        if let Some(rest) = icon.strip_prefix("ms-appx:///") {
            let f = self.wt_root.as_ref()?.join(rest.replace('/', "\\"));
            let stem = f.with_extension("");
            let ext = f.extension().map(|e| e.to_string_lossy().to_string()).unwrap_or_default();
            return ["scale-200", "scale-150", "scale-100"].iter().map(|q| PathBuf::from(format!("{}.{q}.{ext}", stem.display()))).chain([f]).find(|p| p.exists());
        }
        let f = PathBuf::from(expand(icon));
        f.exists().then_some(f)
    }
}

static CURRENT: Mutex<Option<Arc<Settings>>> = Mutex::new(None);
static GENERATED: Mutex<Option<Generated>> = Mutex::new(None);

fn generated() -> Generated {
    let mut g = GENERATED.lock().unwrap_or_else(|e| e.into_inner());
    g.get_or_insert_with(generate).clone()
}
/// The settings as last read. The first call reads them.
pub fn current() -> Arc<Settings> {
    if let Some(s) = CURRENT.lock().unwrap_or_else(|e| e.into_inner()).clone() {
        return s;
    }
    reload()
}
/// Rereads the files; the generators keep their earlier answers.
pub fn reload() -> Arc<Settings> {
    let s = Arc::new(Settings::load(&generated()));
    *CURRENT.lock().unwrap_or_else(|e| e.into_inner()) = Some(s.clone());
    s
}
/// Looks for installed shells again, for example after installing PowerShell.
pub fn rescan() -> Arc<Settings> {
    *GENERATED.lock().unwrap_or_else(|e| e.into_inner()) = None;
    reload()
}
/// Reads everything once in the background, so the first terminal is quick.
pub fn preload() {
    let _ = std::thread::Builder::new().name("oxide-terminal-settings".into()).spawn(|| {
        let _ = current();
    });
}

// ----- Oxide's layer -----

#[derive(Clone, Debug, PartialEq)]
pub enum Scope {
    Global,
    Defaults,
    Profile(String),
    Scheme(String),
}

fn slot<'a>(o: &'a mut Value, scope: &Scope) -> Option<&'a mut Map<String, Value>> {
    if !o.is_object() {
        *o = json!({});
    }
    let root = o.as_object_mut()?;
    if matches!(scope, Scope::Global) {
        return Some(root);
    }
    if let Scope::Scheme(name) = scope {
        let list = root.entry("schemes").or_insert_with(|| json!([]));
        if !list.is_array() {
            *list = json!([]);
        }
        let a = list.as_array_mut()?;
        let i = match a.iter().position(|s| s["name"] == *name) {
            Some(i) => i,
            None => {
                a.push(json!({ "name": name }));
                a.len() - 1
            }
        };
        return a[i].as_object_mut();
    }
    let profiles = root.entry("profiles").or_insert_with(|| json!({}));
    if let Value::Array(a) = profiles {
        *profiles = json!({ "list": a.clone() });
    }
    let p = profiles.as_object_mut()?;
    match scope {
        Scope::Defaults => p.entry("defaults").or_insert_with(|| json!({})).as_object_mut(),
        Scope::Profile(g) => {
            let list = p.entry("list").or_insert_with(|| json!([])).as_array_mut()?;
            let i = match list.iter().position(|e| e["guid"].as_str().map(norm_guid).as_deref() == Some(g)) {
                Some(i) => i,
                None => {
                    list.push(json!({ "guid": g }));
                    list.len() - 1
                }
            };
            list[i].as_object_mut()
        }
        _ => None,
    }
}

fn save_overlay(o: &Value) {
    let text = serde_json::to_string_pretty(o).unwrap_or_default();
    let path = overlay_path();
    let tmp = path.with_extension("tmp");
    if std::fs::write(&tmp, text).and_then(|_| std::fs::rename(&tmp, &path)).is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
}

/// Sets one value in Oxide's layer, or with None returns it to what it
/// inherits.
pub fn set(scope: &Scope, key: &str, v: Option<Value>) -> Arc<Settings> {
    let mut o = json::read(&overlay_path()).unwrap_or(json!({}));
    if let Some(m) = slot(&mut o, scope) {
        match v {
            Some(v) => {
                m.insert(key.to_string(), v);
            }
            None => {
                m.remove(key);
            }
        }
    }
    save_overlay(&o);
    reload()
}
/// True when Oxide's layer sets this value.
pub fn overridden(s: &Settings, scope: &Scope, key: &str) -> bool {
    let o = &s.overlay;
    match scope {
        Scope::Global => o.get(key).is_some(),
        Scope::Profile(g) => {
            let (_, list) = split_profiles(o);
            list.iter().any(|e| e.get("guid").and_then(Value::as_str) == Some(g) && e.contains_key(key))
        }
        Scope::Defaults => split_profiles(o).0.contains_key(key),
        Scope::Scheme(n) => o["schemes"].as_array().into_iter().flatten().any(|s| s["name"] == *n && s.get(key).is_some()),
    }
}
/// A new profile on Oxide's side. Returns its GUID.
pub fn add_profile() -> String {
    let g = new_guid();
    let n = current().profiles.len() + 1;
    let mut o = json::read(&overlay_path()).unwrap_or(json!({}));
    if let Some(m) = slot(&mut o, &Scope::Profile(g.clone())) {
        m.insert("name".into(), Value::String(format!("Profile {n}")));
        m.insert("commandline".into(), Value::String(r"%SystemRoot%\System32\cmd.exe".into()));
    }
    save_overlay(&o);
    reload();
    g
}
/// Removes a profile that only Oxide knows.
pub fn delete_profile(guid: &str) {
    let mut o = json::read(&overlay_path()).unwrap_or(json!({}));
    if let Some(list) = o.pointer_mut("/profiles/list").and_then(Value::as_array_mut) {
        list.retain(|e| e["guid"].as_str().map(norm_guid).as_deref() != Some(guid));
    }
    save_overlay(&o);
    reload();
}
/// Creates Oxide's file if it is missing, so it can be opened.
pub fn ensure_overlay() -> PathBuf {
    let p = overlay_path();
    if !p.exists() {
        save_overlay(&json!({ "profiles": { "defaults": {}, "list": [] }, "schemes": [] }));
    }
    p
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn guids_match_windows_terminal() {
        // Values from a Windows Terminal settings.json and its fragments.
        assert_eq!(profile_guid(None, "Windows PowerShell"), "{61c54bbd-c2c6-5271-96e7-009a87ff44bf}");
        assert_eq!(profile_guid(None, "cmd"), "{0caa0dad-35be-5f56-a8ff-afceeeaa6101}");
        assert_eq!(profile_guid(None, "PowerShell Core"), "{574e775e-4f2a-5b96-ac1e-a2962a402336}");
        assert_eq!(profile_guid(None, "Azure Cloud Shell"), "{b453ae62-4e3d-5e58-b989-0a998ec441b8}");
        assert_eq!(profile_guid(Some("Git"), "Git Bash"), "{2ece5bfe-50ed-5f3a-ab87-5cd4baafed2b}");
        assert_eq!(sha1(b"abc")[..4], [0xa9, 0x99, 0x3e, 0x36]);
    }
    #[test]
    fn colours() {
        assert_eq!(color(&json!("#0C0C0C")), Some(0x0c0c0c));
        assert_eq!(color(&json!("#abc")), Some(0xaabbcc));
        assert_eq!(color(&json!("#11223344")), Some(0x112233));
        assert_eq!(color(&json!("red")), None);
        assert_eq!(color_text(0xa1b2c3), "#A1B2C3");
    }
    #[test]
    fn key_bindings_in_both_layouts() {
        let new = json!({"actions": [{"command": "paste", "id": "User.paste"}, {"command": {"action": "copy", "singleLine": false}, "keys": "ctrl+c"}],
                         "keybindings": [{"id": "User.paste", "keys": "Ctrl+V"}, {"id": null, "keys": "ctrl+shift+w"}]});
        let b = bindings(&[&new]);
        assert!(b.contains(&("ctrl+v".into(), "paste".into())));
        assert!(b.contains(&("ctrl+c".into(), "copy".into())));
        assert!(b.contains(&("ctrl+shift+w".into(), "unbound".into())));
    }
    #[test]
    fn layers_follow_windows_terminal() {
        let defaults = json::parse(EMBEDDED).unwrap();
        assert!(defaults["schemes"].as_array().unwrap().len() >= 10);
        let user = json!({ "defaultProfile": "{574e775e-4f2a-5b96-ac1e-a2962a402336}", "profiles": {
            "defaults": { "font": { "face": "Consolas" } },
            "list": [
                { "guid": "{61C54BBD-C2C6-5271-96E7-009A87FF44BF}", "hidden": true },
                { "guid": "{574e775e-4f2a-5b96-ac1e-a2962a402336}", "source": PWSH_SOURCE, "fontSize": 14 },
                { "guid": "{11111111-1111-1111-1111-111111111111}", "source": "Gone" },
                { "name": "Mine", "commandline": "x.exe" },
            ] } });
        let flat = split_profiles(&user);
        assert_eq!(flat.0["fontFace"], "Consolas");
        assert_eq!(flat.1[0]["guid"], "{61c54bbd-c2c6-5271-96e7-009a87ff44bf}");
        let g = Generated {
            profiles: vec![json!({ "guid": "{574e775e-4f2a-5b96-ac1e-a2962a402336}", "name": "PowerShell", "source": PWSH_SOURCE, "commandline": "pwsh.exe" }).as_object().unwrap().clone()],
            fragments: Fragments::default(),
        };
        // Load with these documents instead of the files on disk.
        let s = Settings::load_from(&defaults, &user, &json!({}), &g);
        let names: Vec<&str> = s.profiles.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["Windows PowerShell", "PowerShell", "Mine", "Command Prompt"]);
        let ps = s.profile("PowerShell").unwrap();
        assert_eq!((ps.font_face(), ps.font_size(), ps.commandline().as_str()), ("Consolas".into(), 14.0, "pwsh.exe"));
        assert!(s.profiles[0].hidden);
        assert_eq!(s.default_profile().name, "PowerShell");
        assert_eq!(s.scheme("nope").name, "Campbell");
    }
}

/// Reads "actions" and "keybindings" in both of Windows Terminal's layouts:
/// an action with its own "keys", or a binding that names an action's "id".
fn bindings(docs: &[&Value]) -> Vec<(String, String)> {
    let command = |v: &Value| match v.get("command") {
        Some(Value::String(c)) => Some(c.clone()),
        Some(Value::Object(o)) => o.get("action").and_then(Value::as_str).map(str::to_string),
        _ => None,
    };
    let mut ids = std::collections::HashMap::new();
    let mut out = vec![];
    for d in docs {
        for a in d["actions"].as_array().into_iter().flatten() {
            let Some(c) = command(a) else { continue };
            if let Some(id) = a.get("id").and_then(Value::as_str) {
                ids.insert(id.to_string(), c.clone());
            }
            for k in keys_of(a) {
                out.push((k, c.clone()));
            }
        }
    }
    for d in docs {
        for b in d["keybindings"].as_array().into_iter().flatten() {
            let c = b.get("id").and_then(Value::as_str).and_then(|id| ids.get(id).cloned()).or_else(|| command(b));
            for k in keys_of(b) {
                out.push((k, c.clone().unwrap_or_else(|| "unbound".into())));
            }
        }
    }
    out
}
fn keys_of(v: &Value) -> Vec<String> {
    let norm = |s: &str| s.to_ascii_lowercase().replace(' ', "");
    match v.get("keys") {
        Some(Value::String(k)) => vec![norm(k)],
        Some(Value::Array(a)) => a.iter().filter_map(Value::as_str).map(norm).collect(),
        _ => vec![],
    }
}
