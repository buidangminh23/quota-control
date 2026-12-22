use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GWL_EXSTYLE, GetWindowLongPtrW, STYLESTRUCT, SetWindowLongPtrW, WM_NCDESTROY, WM_STYLECHANGING,
    WS_EX_APPWINDOW, WS_EX_TOOLWINDOW,
};

const SUBCLASS_ID: usize = 0x5143_504F;

pub(crate) fn keep_off_docks(hwnd: HWND) -> bool {
    unsafe {
        if SetWindowSubclass(hwnd, Some(filter_style), SUBCLASS_ID, 0) == 0 {
            return false;
        }
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, GetWindowLongPtrW(hwnd, GWL_EXSTYLE));
    }
    true
}

fn without_app_button(style: u32) -> u32 {
    (style & !WS_EX_APPWINDOW) | WS_EX_TOOLWINDOW
}

unsafe extern "system" fn filter_style(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    id: usize,
    _data: usize,
) -> LRESULT {
    unsafe {
        let result = DefSubclassProc(hwnd, message, wparam, lparam);
        if message == WM_STYLECHANGING
            && wparam as i32 == GWL_EXSTYLE
            && let Some(change) = (lparam as *mut STYLESTRUCT).as_mut()
        {
            change.styleNew = without_app_button(change.styleNew);
        } else if message == WM_NCDESTROY {
            RemoveWindowSubclass(hwnd, Some(filter_style), id);
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, WS_EX_ACCEPTFILES, WS_EX_TOPMOST, WS_POPUP,
    };
    use windows_sys::w;

    #[test]
    fn the_app_window_style_never_returns_to_the_popup() {
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_APPWINDOW | WS_EX_ACCEPTFILES,
                w!("STATIC"),
                w!("Popup style test"),
                WS_POPUP,
                0,
                0,
                10,
                10,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null(),
            )
        };
        assert!(!hwnd.is_null());
        let style = || unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) } as u32;
        assert_ne!(style() & WS_EX_APPWINDOW, 0);
        assert!(keep_off_docks(hwnd));
        let installed = style();
        unsafe {
            SetWindowLongPtrW(
                hwnd,
                GWL_EXSTYLE,
                (WS_EX_APPWINDOW | WS_EX_ACCEPTFILES | WS_EX_TOPMOST) as isize,
            )
        };
        let rewritten = style();
        unsafe { DestroyWindow(hwnd) };
        for seen in [installed, rewritten] {
            assert_eq!(seen & WS_EX_APPWINDOW, 0, "{seen:#x}");
            assert_ne!(seen & WS_EX_TOOLWINDOW, 0, "{seen:#x}");
            assert_ne!(seen & WS_EX_ACCEPTFILES, 0, "{seen:#x}");
        }
    }
}
