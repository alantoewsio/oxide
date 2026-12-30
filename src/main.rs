//! Oxide: a file explorer for Windows 11.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod assoc;
mod context;
mod dnd;
mod doc;
mod ext;
mod extract;
mod gfx;
mod jump;
mod menu;
mod prefs;
mod search;
mod session;
mod settings;
mod shell;
mod spell;
mod tab;
mod taskman;
mod term;
mod text;
mod theme;
mod uia;
mod window;

use windows::Win32::Foundation::HWND;
use windows::Win32::System::Ole::{OleInitialize, OleUninitialize};
use windows::Win32::UI::Shell::{SHCreateThreadRef, SHSetThreadRef, SetCurrentProcessExplicitAppUserModelID};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

fn main() {
    // Extracting an archive (extract/mod.rs). It has no window to bring back.
    let a: Vec<String> = std::env::args().take(4).collect();
    if let [_, what, id, archive] = a.as_slice()
        && what == "--extract"
    {
        return extract::work(id, archive);
    }
    session::guard();
    if let Err(e) = start() {
        session::log(&format!("startup: {e}"));
        let m = HSTRING::from(format!("Oxide could not start.\n\n{e}"));
        unsafe {
            MessageBoxW(None, &m, w!("Oxide"), MB_OK | MB_ICONERROR);
        }
        std::process::exit(1);
    }
}

/// The command line: folders, files and Oxide's own switches.
#[derive(Default)]
struct Args {
    places: Vec<String>,
    /// `--terminal [folder]`: terminals with the default profile.
    terminals: Vec<term::Spec>,
    files: Vec<std::path::PathBuf>,
    ghosts: Vec<String>,
    tab: bool,
    new_window: bool,
    new_doc: bool,
    settings: bool,
    task_manager: bool,
    restore: bool,
    register: bool,
    unregister: bool,
    report: bool,
}
impl Args {
    fn read(args: impl Iterator<Item = String>) -> Args {
        let mut o = Args::default();
        let mut it = args.peekable();
        while let Some(a) = it.next() {
            match a.as_str() {
                "--tab" => o.tab = true,
                "--new-window" => o.new_window = true,
                "--new" => o.new_doc = true,
                "--settings" => o.settings = true,
                "--taskmgr" => o.task_manager = true,
                "--restore" => o.restore = true,
                "--register" => o.register = true,
                "--unregister" => o.unregister = true,
                "--assoc-report" => o.report = true,
                "--ghost" => o.ghosts.extend(it.next()),
                "--terminal" => {
                    let dir = it.next_if(|d| !d.starts_with("--"));
                    o.terminals.push(term::Spec { dir, ..Default::default() });
                }
                // Tabs that are not folders: saved ones, and the jump list's.
                _ if a.starts_with("oxide:") => o.places.push(a),
                _ => {
                    let c = shell::clean_address(&a);
                    let p = std::path::Path::new(&c);
                    if p.is_file() {
                        o.files.push(std::path::absolute(p).unwrap_or(p.to_path_buf()));
                    } else {
                        o.places.push(c);
                    }
                }
            }
        }
        o
    }
}

fn start() -> Result<()> {
    unsafe {
        OleInitialize(None)?;
        let _ = SetCurrentProcessExplicitAppUserModelID(jump::APP_ID);

        // Shell copy and move jobs run on threads of this process and hold a
        // reference while they work. The count lets the process outlive its
        // window until they are done.
        let mut busy = 0i32;
        let busy_ptr: *mut i32 = &mut busy;
        let mut thread_ref: Option<IUnknown> = None;
        if SHCreateThreadRef(busy_ptr, &mut thread_ref).is_ok() {
            let _ = SHSetThreadRef(thread_ref.as_ref());
        }

        // Packaged menu extensions are found before the first right click.
        std::thread::spawn(|| {
            ext::verbs();
        });

        let state = session::load();
        let mut a = Args::read(std::env::args().skip(1));
        // Terminal profiles and Windows Terminal's settings are read early.
        term::config::preload();
        if a.register || a.unregister || a.report {
            if a.register {
                assoc::register();
            }
            if a.unregister {
                assoc::unregister();
                jump::remove();
            }
            if a.report {
                let _ = std::fs::write(shell::data_dir().join("assoc-report.txt"), assoc::report());
            }
            OleUninitialize();
            return Ok(());
        }
        // Files go to the newest window when the editor opens files in tabs.
        let to_tab = a.tab || settings::is(settings::OPEN, "tab");
        if !a.files.is_empty() && to_tab && !a.new_window && a.ghosts.is_empty() && assoc::forward(&a.files) {
            OleUninitialize();
            return Ok(());
        }
        // `--tab` with places, as the taskbar menu has it: a tab there too.
        if a.tab && !a.new_window && a.files.is_empty() && a.ghosts.is_empty() && !a.places.is_empty() {
            // The one Task Manager comes forward in whichever window has it.
            a.places.retain(|p| !p.starts_with("oxide:taskmgr") || !taskman::elsewhere(HWND::default(), taskman::page_code(taskman::Tp::parse(p.trim_start_matches("oxide:taskmgr").trim_start_matches('|')))));
            if a.places.is_empty() || assoc::forward_places(&a.places) {
                OleUninitialize();
                return Ok(());
            }
        }
        let mut starts: Vec<window::Start> = vec![];
        let restore = a.places.is_empty() && a.terminals.is_empty() && a.restore;
        if restore {
            starts.extend(state.tabs.iter().filter_map(|t| window::Start::parse(t)));
        } else {
            starts.extend(a.places.iter().filter_map(|p| window::Start::parse(p)));
            starts.extend(a.terminals.iter().cloned().map(window::Start::Terminal));
        }
        let mut active = if restore { state.active.min(starts.len().saturating_sub(1)) } else { 0 };
        // A window started on its own (not handed a ghost) picks up the last session.
        if a.ghosts.is_empty() && !a.new_window {
            starts.extend(doc::orphans().into_iter().map(|g| window::Start::Doc(doc::Spec { ghost: Some(g), ..Default::default() })));
        }
        for g in &a.ghosts {
            active = starts.len();
            starts.push(window::Start::Doc(doc::Spec { ghost: Some(g.clone()), ..Default::default() }));
        }
        for f in &a.files {
            if !doc::is_supported(f) && !doc::looks_like_text(f) && !doc::confirm_binary(HWND::default(), f) {
                continue;
            }
            active = starts.len();
            starts.push(window::Start::Doc(doc::Spec { path: Some(f.clone()), ..Default::default() }));
        }
        if a.new_doc {
            active = starts.len();
            starts.push(window::Start::Doc(doc::Spec::default()));
        }
        if a.settings {
            active = starts.len();
            starts.push(window::Start::Settings(term::page::Pg::Editor));
        }
        if a.task_manager {
            active = starts.len();
            starts.push(window::Start::TaskMan(taskman::Tp::start()));
        }
        if starts.is_empty() {
            starts.push(window::Start::Folder(session::home()?));
        }
        // The Task Manager alone: a window that has it open comes forward.
        if let [window::Start::TaskMan(p)] = starts.as_slice()
            && !restore
            && taskman::elsewhere(HWND::default(), taskman::page_code(Some(*p)))
        {
            OleUninitialize();
            return Ok(());
        }
        let app = window::App::start(starts, active, &state)?;
        jump::refresh();

        let mut m = MSG::default();
        while GetMessageW(&mut m, None, 0, 0).as_bool() {
            if !app.translate(&m) {
                let _ = TranslateMessage(&m);
                DispatchMessageW(&m);
            }
        }

        let _ = SHSetThreadRef(None::<&IUnknown>);
        drop(thread_ref);
        SetTimer(None, 0, 250, None);
        while (std::ptr::read_volatile(busy_ptr) > 0 || ext::busy()) && GetMessageW(&mut m, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&m);
            DispatchMessageW(&m);
        }
        OleUninitialize();
        Ok(())
    }
}
