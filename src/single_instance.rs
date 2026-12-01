//! Only one Voxpad at a time: a second launch brings the running window to the front and exits.

#[cfg(windows)]
pub fn acquire() -> bool {
    use windows::core::w;
    use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
    use windows::Win32::System::Threading::CreateMutexW;
    use windows::Win32::UI::WindowsAndMessaging::{
        FindWindowW, SetForegroundWindow, ShowWindow, SW_RESTORE, SW_SHOW,
    };

    unsafe {
        // the handle is deliberately leaked: the mutex must live as long as the process
        let Ok(_mutex) = CreateMutexW(None, true, w!("Local\\Voxpad.SingleInstance")) else {
            return true;
        };
        if GetLastError() == ERROR_ALREADY_EXISTS {
            if let Ok(hwnd) = FindWindowW(None, w!("Voxpad")) {
                let _ = ShowWindow(hwnd, SW_SHOW);
                let _ = ShowWindow(hwnd, SW_RESTORE);
                let _ = SetForegroundWindow(hwnd);
            }
            return false;
        }
    }
    true
}

#[cfg(not(windows))]
pub fn acquire() -> bool {
    true
}
