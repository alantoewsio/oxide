//! What both ends of a console handoff share: the interface
//! OpenConsole calls on a terminal. The test program includes this file too.
//! The proxy that carries the handles between processes is the installed
//! Windows Terminal's; COM finds it in the package by itself.
use windows::Win32::Foundation::*;
use windows::core::*;

/// Oxide's class: what Windows calls the default terminal by.
pub const CLSID: GUID = GUID::from_u128(0x7d1c1f0e_52a4_4b0e_9f0b_6a3c0c9b71d5);
/// The one the tests use, so they never meet a real Oxide.
pub const TEST_CLSID: GUID = GUID::from_u128(0x7d1c1f0e_52a4_4b0e_9f0b_6a3c0c9b71d6);
/// Set in the environment of an Oxide started for a test.
pub const TEST_VAR: &str = "OXIDE_HANDOFF_TEST";

/// TERMINAL_STARTUP_INFO. The strings are BSTRs and belong to the caller.
#[repr(C)]
pub struct StartupInfo {
    pub title: *const u16,
    pub icon: *const u16,
    pub icon_index: i32,
    pub numbers: [u32; 8],
    pub show: u16,
}

// microsoft/terminal, src/host/proxy/ITerminalHandoff.idl.
#[interface("6F23DA90-15C5-4203-9DB0-64E73F1B1B00")]
pub unsafe trait ITerminalHandoff3: IUnknown {
    pub unsafe fn EstablishPtyHandoff(&self, input: *mut HANDLE, output: *mut HANDLE, signal: HANDLE, reference: HANDLE, server: HANDLE, client: HANDLE, info: *const StartupInfo) -> HRESULT;
}
