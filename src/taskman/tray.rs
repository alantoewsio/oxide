//! The notification area icon that stands in for a window hidden while
//! minimized.
use crate::menu::{self, Item, Menu};
use crate::settings as cfg;
use crate::window::App;
use windows::Win32::Foundation::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

pub const WM_TRAY: u32 = WM_APP + 9;

/// Hides the window behind an icon, or brings it back.
pub fn tray(h: HWND, on: bool) {
    let mut d = NOTIFYICONDATAW { cbSize: size_of::<NOTIFYICONDATAW>() as u32, hWnd: h, uID: 1, ..Default::default() };
    unsafe {
        if !on {
            let _ = Shell_NotifyIconW(NIM_DELETE, &d);
            let _ = ShowWindow(h, SW_SHOW);
            if IsIconic(h).as_bool() {
                let _ = ShowWindow(h, SW_RESTORE);
            }
            let _ = SetForegroundWindow(h);
            return;
        }
        d.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
        d.uCallbackMessage = WM_TRAY;
        d.hIcon = HICON(SendMessageW(h, WM_GETICON, Some(WPARAM(ICON_SMALL2 as usize)), None).0 as _);
        if d.hIcon.is_invalid() {
            d.hIcon = HICON(GetClassLongPtrW(h, GCLP_HICON) as _);
        }
        for (to, c) in d.szTip.iter_mut().zip("Task Manager - Oxide".encode_utf16()) {
            *to = c;
        }
        // Without an icon there would be no way back.
        if Shell_NotifyIconW(NIM_ADD, &d).as_bool() {
            let _ = ShowWindow(h, SW_HIDE);
        }
    }
}
pub fn tray_event(app: &'static App, l: LPARAM) {
    let h = app.hwnd();
    match l.0 as u32 {
        WM_LBUTTONUP | WM_LBUTTONDBLCLK => tray(h, false),
        WM_RBUTTONUP => {
            let mut p = POINT::default();
            unsafe {
                let _ = GetCursorPos(&mut p);
                // Else the menu would stay when another window is clicked.
                let _ = SetForegroundWindow(h);
            }
            let items = vec![
                Item::new("&Restore", '\0', move || tray(h, false)),
                Item::new("&Close", '\0', move || {
                    tray(h, false);
                    app.close_window();
                }),
                Item::sep(),
                Item::new("&Always on top", '\0', || cfg::set_bool("task.ontop", !cfg::on("task.ontop"))).tick(cfg::on("task.ontop")),
            ];
            menu::show(&app.gfx, app.theme.get(), h, Menu { items, ..Default::default() }, p, false);
        }
        _ => {}
    }
}
