//! Oxide: a file explorer for Windows 11.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod context;
mod dnd;
mod ext;
mod gfx;
mod menu;
mod search;
mod session;
mod shell;
mod tab;
mod theme;
mod uia;
mod window;

use shell::Pidl;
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
        let mut places: Vec<Pidl> = args.iter().filter_map(|a| Pidl::parse(&shell::clean_address(a)).ok()).collect();
        let restore = places.is_empty() && args.iter().any(|a| a == "--restore");
        if restore {
            places = state.tabs.iter().filter_map(|t| Pidl::parse(t).ok()).collect();
        }
        if places.is_empty() {
            places.push(session::home()?);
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
