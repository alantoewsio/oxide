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
mod leave;
mod menu;
mod prefs;
mod search;
// Not used until #19, which takes this line out. The compiler asks for that too,
// once all of it is used.
#[cfg_attr(not(test), expect(dead_code))]
mod selection;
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
mod update;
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
    // Installing an update (update/mod.rs), as a copy of this program.
    if a.get(1).is_some_and(|x| x == update::HELPER) {
        return update::helper(&std::env::args().skip(2).collect::<Vec<_>>());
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
    /// `--window <id>`: a saved window to bring back.
    window: Option<String>,
    update_failed: Option<String>,
    register: bool,
    unregister: bool,
    report: bool,
    embedding: bool,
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
                "--window" => o.window = it.next(),
                update::UPDATE_FAILED => o.update_failed = it.next(),
                // Up to 0.1.0; every start brings the session back now.
                "--restore" => {}
                "--register" => o.register = true,
                "--unregister" => o.unregister = true,
                "--assoc-report" => o.report = true,
                // COM starts Oxide so when Windows has a console for it.
                "-Embedding" | "/Embedding" => o.embedding = true,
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

        let mut state = session::load();
        let mut a = Args::read(std::env::args().skip(1));
        // Terminal profiles and Windows Terminal's settings are read early.
        term::config::preload();
        if a.register || a.unregister || a.report {
            if a.register {
                assoc::register();
            }
            if a.unregister {
                term::handoff::reg::unregister_this_copy();
                assoc::unregister();
                jump::remove();
            }
            if a.report {
                let _ = std::fs::write(shell::data_dir().join("assoc-report.txt"), assoc::report());
            }
            OleUninitialize();
            return Ok(());
        }
        if a.embedding {
            // A window of its own for the session, which leaves the rest alone.
            let Some(spec) = term::handoff::first() else {
                OleUninitialize();
                return Ok(());
            };
            a = Args { embedding: true, new_window: true, terminals: vec![spec], ..Default::default() };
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
        // Files in windows of their own, and `--new-window`, stay apart from the
        // windows that come back.
        let separate = a.new_window || (!a.files.is_empty() && !to_tab);
        let mut starts: Vec<window::Start> = vec![];
        let mut active = 0;
        let mut back: Vec<String> = vec![];
        if let Some(s) = a.window.as_deref().and_then(session::take) {
            session::become_window(a.window.clone());
            back = s.tabs.clone();
            state = s;
        } else if a.window.is_some() || a.embedding {
            // The last session waits for a start by the user.
            session::become_window(None);
        } else {
            let last = session::claim(separate);
            if last.first {
                let listed: Vec<String> = last.windows.iter().flat_map(|w| &w.1.tabs).filter_map(|t| t.strip_prefix(session::DOC)).map(str::to_string).collect();
                update::fresh_start();
                let mut docs = doc::leftovers(&listed);
                let fresh = !settings::is(settings::STARTUP, "continue");
                let kept = last.windows.iter().flat_map(|w| &w.1.tabs).filter(|_| !fresh).filter_map(|t| term::Spec::parse(t)?.keep);
                term::keep::sweep(&kept.collect::<Vec<_>>());
                if !fresh {
                    for (i, (id, s)) in last.windows.into_iter().enumerate() {
                        if i == 0 && !separate {
                            back = s.tabs.clone();
                            state = s;
                        } else {
                            session::spawn_saved(&id);
                        }
                    }
                } else {
                    // Starting fresh, but never without the unsaved work.
                    docs.extend(doc::unsaved(listed));
                    last.windows.iter().for_each(|w| session::drop_window(&w.0));
                }
                back.extend(docs.iter().map(|g| format!("{}{g}", session::DOC)));
            }
        }
        for (i, t) in back.iter().enumerate() {
            if i == state.active {
                active = starts.len();
            }
            starts.extend(window::Start::parse(t));
        }
        active = active.min(starts.len().saturating_sub(1));
        let restore = !starts.is_empty();
        // What was asked for comes in front of what is brought back.
        if !a.places.is_empty() || !a.terminals.is_empty() {
            active = starts.len();
            starts.extend(a.places.iter().filter_map(|p| window::Start::parse(p)));
            starts.extend(a.terminals.iter().cloned().map(window::Start::Terminal));
            active = active.min(starts.len().saturating_sub(1));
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
            session::forget();
            OleUninitialize();
            return Ok(());
        }
        let app = window::App::start(starts, active, &state)?;
        term::handoff::sync(app.hwnd());
        jump::refresh();
        if let Some(code) = &a.update_failed {
            update::report_failure(app, code);
        }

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
