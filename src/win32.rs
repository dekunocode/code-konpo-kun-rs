#[cfg(windows)]
mod imp {
    use std::ffi::c_void;
    use std::num::NonZeroIsize;

    use raw_window_handle::{
        DisplayHandle, HandleError, HasDisplayHandle, HasWindowHandle, RawDisplayHandle,
        RawWindowHandle, Win32WindowHandle, WindowHandle, WindowsDisplayHandle,
    };
    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        GetSystemMetrics, ICON_BIG, ICON_SMALL, IMAGE_ICON, LR_DEFAULTCOLOR, LR_SHARED, LoadImageW,
        SM_CXICON, SM_CXSMICON, SM_CYICON, SM_CYSMICON, SendMessageW, WM_SETICON,
    };
    use windows::core::PCWSTR;

    #[derive(Clone, Copy)]
    pub struct HwndHandle(pub usize);

    impl HwndHandle {
        pub fn as_hwnd(self) -> HWND {
            HWND(self.0 as *mut c_void)
        }
    }

    impl HasWindowHandle for HwndHandle {
        fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
            let Some(hwnd) = NonZeroIsize::new(self.0 as isize) else {
                return Err(HandleError::Unavailable);
            };
            let handle = Win32WindowHandle::new(hwnd);
            Ok(unsafe { WindowHandle::borrow_raw(RawWindowHandle::Win32(handle)) })
        }
    }

    impl HasDisplayHandle for HwndHandle {
        fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
            Ok(unsafe {
                DisplayHandle::borrow_raw(RawDisplayHandle::Windows(WindowsDisplayHandle::new()))
            })
        }
    }

    pub fn extract_hwnd(window: &gpui_kit::Window) -> Option<HwndHandle> {
        let handle = HasWindowHandle::window_handle(window).ok()?;
        match handle.as_raw() {
            RawWindowHandle::Win32(win32) => Some(HwndHandle(win32.hwnd.get() as usize)),
            _ => None,
        }
    }

    pub fn apply_window_icon(hwnd: HwndHandle) {
        unsafe {
            let hinst = GetModuleHandleW(None).unwrap_or_default();
            let res_id = PCWSTR(std::ptr::without_provenance(1));

            let cx_big = GetSystemMetrics(SM_CXICON);
            let cy_big = GetSystemMetrics(SM_CYICON);
            if let Ok(big) = LoadImageW(
                Some(hinst.into()),
                res_id,
                IMAGE_ICON,
                cx_big,
                cy_big,
                LR_DEFAULTCOLOR | LR_SHARED,
            ) {
                SendMessageW(
                    hwnd.as_hwnd(),
                    WM_SETICON,
                    Some(WPARAM(ICON_BIG as usize)),
                    Some(LPARAM(big.0 as isize)),
                );
            }

            let cx_sm = GetSystemMetrics(SM_CXSMICON);
            let cy_sm = GetSystemMetrics(SM_CYSMICON);
            if let Ok(small) = LoadImageW(
                Some(hinst.into()),
                res_id,
                IMAGE_ICON,
                cx_sm,
                cy_sm,
                LR_DEFAULTCOLOR | LR_SHARED,
            ) {
                SendMessageW(
                    hwnd.as_hwnd(),
                    WM_SETICON,
                    Some(WPARAM(ICON_SMALL as usize)),
                    Some(LPARAM(small.0 as isize)),
                );
            }
        }
    }
}

#[cfg(not(windows))]
mod imp {
    #[derive(Clone, Copy)]
    pub struct HwndHandle;

    pub fn extract_hwnd(_window: &gpui_kit::Window) -> Option<HwndHandle> {
        None
    }

    pub fn apply_window_icon(_hwnd: HwndHandle) {}
}

pub use imp::{HwndHandle, apply_window_icon, extract_hwnd};
