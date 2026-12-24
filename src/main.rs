//! Oxide: a file explorer for Windows 11.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod context;
mod dnd;
mod ext;
mod gfx;
mod menu;
mod search;
mod session;
mod settings;
mod shell;
mod tab;
mod term;
mod theme;
mod uia;
mod window;

use tab::{Kind, Place};
use windows::Win32::System::Ole::{OleInitialize, OleUninitialize};
use windows::Win32::UI::Shell::{SHCreateThreadRef, SHSetThreadRef, SetCurrentProcessExplicitAppUserModelID};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

fn main() {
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

/// Folders to open, `oxide:terminal|profile|folder`, `oxide:settings`, or
/// `--terminal [folder]` for a terminal with the default profile.
fn places(args: &[String]) -> Vec<Place> {
    let mut out = vec![];
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if a == "--terminal" {
            let dir = args.get(i + 1).filter(|d| !d.starts_with("--")).cloned();
            i += dir.is_some() as usize;
            out.push(Place::Other(Kind::Terminal(term::Spec { dir, ..Default::default() })));
        } else if !a.starts_with("--")
            && let Some(p) = Place::parse(a)
        {
            out.push(p);
        }
        i += 1;
    }
    out
}

fn start() -> Result<()> {
    unsafe {
        OleInitialize(None)?;
        let _ = SetCurrentProcessExplicitAppUserModelID(w!("Oxide.FileExplorer"));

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
        let args: Vec<String> = std::env::args().skip(1).collect();
        // Terminal profiles and Windows Terminal's settings are read early.
        term::config::preload();
        let mut places = places(&args);
        let restore = places.is_empty() && args.iter().any(|a| a == "--restore");
        if restore {
            places = state.tabs.iter().filter_map(|t| Place::parse(t)).collect();
        }
        if places.is_empty() {
            places.push(Place::Files(session::home()?));
        }
        let active = if restore { state.active.min(places.len() - 1) } else { 0 };
        let app = window::App::start(places, active, &state)?;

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
