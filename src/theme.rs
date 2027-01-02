//! Light/dark colours. The light values were sampled from Windows 11's
//! Explorer (see docs/evidence.md).
use crate::gfx::C;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::System::Registry::*;
use windows::Win32::UI::Controls::SetWindowTheme;
use windows::Win32::UI::WindowsAndMessaging::{EnumChildWindows, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_SETTINGCHANGE, WM_THEMECHANGED};
use windows::core::*;

#[derive(Clone, Copy)]
pub struct Theme {
    pub dark: bool,
    pub strip: C,
    pub nav: C,
    pub field: C,
    pub cmd: C,
    pub line: C,
    pub text: C,
    pub dim: C,
    pub disabled: C,
    pub hover: C,
    pub press: C,
    pub accent: C,
    pub menu: C,
    pub menu_line: C,
}

const LIGHT: Theme = Theme {
    dark: false,
    strip: C(0xffe8e8e8),
    nav: C(0xfff8f8f8),
    field: C(0xfffdfdfd),
    cmd: C(0xffffffff),
    line: C(0xffe5e5e5),
    text: C(0xff1b1b1b),
    dim: C(0xff5d5d5d),
    disabled: C(0xffa8a8a8),
    hover: C(0x0f000000),
    press: C(0x1a000000),
    accent: C(0xff005fb8),
    menu: C(0xfffbfbfb),
    menu_line: C(0xffe6e6e6),
};
const DARK: Theme = Theme {
    dark: true,
    strip: C(0xff202020),
    nav: C(0xff2c2c2c),
    field: C(0xff383838),
    cmd: C(0xff191919),
    line: C(0xff333333),
    text: C(0xffffffff),
    dim: C(0xffb8b8b8),
    disabled: C(0xff6f6f6f),
    hover: C(0x14ffffff),
    press: C(0x24ffffff),
    accent: C(0xff60cdff),
    menu: C(0xff2c2c2c),
    menu_line: C(0xff404040),
};

pub fn reg_dword(root: HKEY, key: &str, name: &str) -> Option<u32> {
    let (mut v, mut n) = (0u32, 4u32);
    unsafe {
        RegGetValueW(root, &HSTRING::from(key), &HSTRING::from(name), RRF_RT_REG_DWORD, None, Some(&mut v as *mut _ as _), Some(&mut n))
            .ok()
            .ok()?;
    }
    Some(v)
}

impl Theme {
    /// The Windows app theme, unless `OXIDE_THEME` says `dark` or `light`.
    pub fn current() -> Theme {
        match std::env::var("OXIDE_THEME").as_deref() {
            Ok("dark") => return DARK,
            Ok("light") => return LIGHT,
            _ => {}
        }
        // Oxide's own App theme setting comes next.
        match crate::settings::get(crate::settings::THEME).as_str() {
            "dark" => return DARK,
            "light" => return LIGHT,
            _ => {}
        }
        let key = r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize";
        if reg_dword(HKEY_CURRENT_USER, key, "AppsUseLightTheme") == Some(0) { DARK } else { LIGHT }
    }
    /// Lets common controls and classic menus follow dark mode. These uxtheme
    /// ordinals are undocumented, so a missing one is simply skipped.
    pub fn apply_process(&self) {
        unsafe {
            let Ok(ux) = LoadLibraryW(w!("uxtheme.dll")) else { return };
            if let Some(f) = GetProcAddress(ux, PCSTR(135 as _)) {
                let set_mode: extern "system" fn(i32) -> i32 = std::mem::transmute(f);
                set_mode(if self.dark { 2 } else { 3 });
            }
            if let Some(f) = GetProcAddress(ux, PCSTR(136 as _)) {
                let flush: extern "system" fn() = std::mem::transmute(f);
                flush();
            }
        }
    }
    /// Background behind inline code in the editor.
    pub fn code(&self) -> C {
        if self.dark { C(0xff2b2b2b) } else { C(0xfff0f0f0) }
    }
    pub fn apply_window(&self, h: HWND) {
        let v = BOOL::from(self.dark);
        unsafe {
            let _ = DwmSetWindowAttribute(h, DWMWA_USE_IMMERSIVE_DARK_MODE, &v as *const _ as _, 4);
        }
    }
    pub fn apply_control(&self, h: HWND) {
        unsafe {
            let _ = SetWindowTheme(h, if self.dark { w!("DarkMode_Explorer") } else { w!("Explorer") }, None);
        }
    }
    /// Recolours the hosted folder views after a theme change. A new view takes
    /// its colours from the process's theme (`apply_process`) but keeps them, so
    /// each of its windows is told whether it may be dark (ordinal 133) and then
    /// what Windows sends after a theme change. The views share colours, so all
    /// of them take each step together: one still in the old theme would hand its
    /// colours to the others. Never use `apply_control` on the file list: under
    /// any theme name it draws no hover or selection (docs/evidence.md).
    pub fn recolour_views(&self, views: &[HWND]) {
        unsafe extern "system" fn add(h: HWND, l: LPARAM) -> BOOL {
            unsafe { &mut *(l.0 as *mut Vec<HWND>) }.push(h);
            true.into()
        }
        let mut all = views.to_vec();
        unsafe {
            for v in views {
                let _ = EnumChildWindows(Some(*v), Some(add), LPARAM(&mut all as *mut _ as isize));
            }
            if let Ok(ux) = LoadLibraryW(w!("uxtheme.dll"))
                && let Some(f) = GetProcAddress(ux, PCSTR(133 as _))
            {
                let allow: extern "system" fn(HWND, bool) -> bool = std::mem::transmute(f);
                all.iter().for_each(|h| _ = allow(*h, self.dark));
            }
            let what = LPARAM(w!("ImmersiveColorSet").0 as isize);
            for (m, l) in [(WM_SETTINGCHANGE, what), (WM_THEMECHANGED, LPARAM(0))] {
                for h in &all {
                    SendMessageTimeoutW(*h, m, WPARAM(0), l, SMTO_ABORTIFHUNG, 1000, None);
                }
            }
        }
    }
}
