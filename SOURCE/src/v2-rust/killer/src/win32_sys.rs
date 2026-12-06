//! The Win32 functions that more than one module calls (`gui_native` for native widgets,
//! `killer_ui::window_win32` for the framebuffer window), declared once with the types of the Windows
//! ABI: handles are pointers, `WPARAM` / `LPARAM` / `LRESULT` are pointer-sized integers. Two
//! declarations of the same foreign function with different Rust types are a
//! `clashing_extern_declarations` warning (tests/source_hygiene.rs checks there are none).
//!
//! The types compile everywhere (the window code has stubs on other platforms); the functions exist
//! only on Windows.

#![allow(unsafe_code)]
#![allow(non_snake_case)]
#![allow(clippy::upper_case_acronyms)]
#![allow(dead_code)]

use std::ffi::c_void;

pub type HWND = *mut c_void;
pub type HINSTANCE = *mut c_void;
pub type HCURSOR = *mut c_void;
pub type HMENU = *mut c_void;
pub type WPARAM = usize;
pub type LPARAM = isize;
pub type LRESULT = isize;
pub type BOOL = i32;

/// `MSG` from winuser.h, with the trailing `lPrivate` so the buffer is never smaller than what the
/// system writes.
#[repr(C)]
pub struct MSG {
    pub hwnd: HWND,
    pub message: u32,
    pub wParam: WPARAM,
    pub lParam: LPARAM,
    pub time: u32,
    pub pt_x: i32,
    pub pt_y: i32,
    pub lPrivate: u32,
}

/// `MAKEINTRESOURCE(32512)`: the standard arrow for `LoadCursorW`.
pub const IDC_ARROW: *const u16 = 32512 as *const u16;

#[cfg(windows)]
#[link(name = "user32")]
extern "system" {
    pub fn CreateWindowExW(
        dwExStyle: u32,
        lpClassName: *const u16,
        lpWindowName: *const u16,
        dwStyle: u32,
        x: i32,
        y: i32,
        nWidth: i32,
        nHeight: i32,
        hWndParent: HWND,
        hMenu: HMENU,
        hInstance: HINSTANCE,
        lpParam: *mut c_void,
    ) -> HWND;
    pub fn DefWindowProcW(hWnd: HWND, Msg: u32, wParam: WPARAM, lParam: LPARAM) -> LRESULT;
    pub fn ShowWindow(hWnd: HWND, nCmdShow: i32) -> BOOL;
    pub fn DestroyWindow(hWnd: HWND) -> BOOL;
    pub fn PeekMessageW(lpMsg: *mut MSG, hWnd: HWND, wMsgFilterMin: u32, wMsgFilterMax: u32, wRemoveMsg: u32) -> BOOL;
    pub fn TranslateMessage(lpMsg: *const MSG) -> BOOL;
    pub fn DispatchMessageW(lpMsg: *const MSG) -> LRESULT;
    pub fn LoadCursorW(hInstance: HINSTANCE, lpCursorName: *const u16) -> HCURSOR;
}

#[cfg(windows)]
#[link(name = "kernel32")]
extern "system" {
    pub fn GetModuleHandleW(lpModuleName: *const u16) -> HINSTANCE;
}
