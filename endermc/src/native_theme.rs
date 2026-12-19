//! Win32 subclass-based theming for the native (fallback) GUI.
//! nwg uses stock Win32 controls whose Button/Frame have no background_color
//! property. We subclass the main window tree to paint a dark, modern theme.

use winapi::shared::minwindef::{UINT, WPARAM, LPARAM, LRESULT};
use winapi::shared::windef::{HBRUSH, HWND};
use winapi::um::commctrl::{DefSubclassProc, SetWindowSubclass};
use winapi::um::wingdi::{CreateSolidBrush, DeleteObject, RGB, SetBkColor, SetTextColor};
use winapi::um::winuser::{
    GetClassNameW, GetWindowRect, WM_CTLCOLORBTN, WM_CTLCOLORSTATIC,
    WM_ERASEBKGND,
};

const COLOR_BG: (u8, u8, u8) = (15, 23, 36);       // page background
const COLOR_SIDE: (u8, u8, u8) = (17, 29, 49);      // sidebar
const COLOR_CARD: (u8, u8, u8) = (24, 39, 61);      // card
const COLOR_BTN: (u8, u8, u8) = (33, 54, 82);       // button
const COLOR_TEXT: (u8, u8, u8) = (232, 240, 251);

fn brush(c: (u8, u8, u8)) -> HBRUSH {
    unsafe { CreateSolidBrush(RGB(c.0, c.1, c.2)) }
}

unsafe extern "system" fn theme_proc(
    hwnd: HWND, msg: UINT, w: WPARAM, l: LPARAM,
    _id: usize, _data: usize,
) -> LRESULT {
    let mut cls = [0u16; 64];
    let len = GetClassNameW(hwnd, cls.as_mut_ptr(), 64) as usize;
    let class = String::from_utf16_lossy(&cls[..len]);

    match msg {
        WM_ERASEBKGND => {
            let hdc = w as _;
            let mut rc = winapi::shared::windef::RECT { left: 0, top: 0, right: 0, bottom: 0 };
            GetWindowRect(hwnd, &mut rc);
            let c = match class.as_str() {
                "NWG_FRAME" => {
                    // Sidebar frame is the leftmost one; detect by width.
                    if rc.right - rc.left <= 210 { COLOR_SIDE } else { COLOR_CARD }
                }
                _ => COLOR_BG,
            };
            let b = brush(c);
            winapi::um::winuser::FillRect(hdc, &rc, b);
            DeleteObject(b as _);
            return 1;
        }
        WM_CTLCOLORSTATIC => {
            let hdc = w as _;
            SetTextColor(hdc, RGB(COLOR_TEXT.0, COLOR_TEXT.1, COLOR_TEXT.2));
            SetBkColor(hdc, RGB(COLOR_CARD.0, COLOR_CARD.1, COLOR_CARD.2));
            return brush(COLOR_CARD) as LRESULT;
        }
        WM_CTLCOLORBTN => {
            let hdc = w as _;
            SetTextColor(hdc, RGB(COLOR_TEXT.0, COLOR_TEXT.1, COLOR_TEXT.2));
            SetBkColor(hdc, RGB(COLOR_BTN.0, COLOR_BTN.1, COLOR_BTN.2));
            return brush(COLOR_BTN) as LRESULT;
        }
        _ => {}
    }
    DefSubclassProc(hwnd, msg, w, l)
}

/// Apply the dark theme to a window and all its descendants.
pub fn apply(hwnd: HWND) {
    unsafe {
        // We cannot enumerate with a closure that outlives the call easily here;
        // just subclass the top window. Nested controls still receive
        // WM_CTLCOLOR* notifications in the parent's WndProc, so static/button
        // coloring works from the top window alone. Frame backgrounds are
        // painted by subclassing each frame found in the caller (see apply_all).
        SetWindowSubclass(hwnd, Some(theme_proc), 0x454E44, 0);
    }
}

/// Recursively subclass a window tree (called from the GUI after build).
pub fn apply_all(hwnd: HWND) {
    unsafe extern "system" fn cb(h: HWND, _: LPARAM) -> i32 {
        SetWindowSubclass(h, Some(theme_proc), 0x454E44, 0);
        1
    }
    unsafe {
        winapi::um::winuser::EnumChildWindows(hwnd, Some(cb), 0);
        apply(hwnd);
    }
}
