//! One interactive window per Windows session. SCM and setup never take this lock.
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::{
    io,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    ptr::{null, null_mut},
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, WAIT_ABANDONED, WAIT_OBJECT_0, WAIT_TIMEOUT},
    System::Threading::{CreateMutexW, ReleaseMutex, WaitForSingleObject},
    UI::WindowsAndMessaging::{
        EnumWindows, GetPropW, IsIconic, IsWindowVisible, RemovePropW, SW_RESTORE, SW_SHOW,
        SetForegroundWindow, SetPropW, ShowWindowAsync,
    },
};

const WINDOW_MARKER: *const u16 = windows_sys::w!("MyDeviceCenter.Desktop.MainWindow");

pub struct Instance(OwnedHandle);

impl Drop for Instance {
    fn drop(&mut self) {
        // SAFETY: the desktop main thread holds the mutex throughout the GPUI event loop.
        unsafe { ReleaseMutex(self.0.as_raw_handle()) };
    }
}

pub fn acquire_or_activate() -> io::Result<Option<Instance>> {
    // SAFETY: the name is NUL-terminated and the returned handle is owned by this process.
    let mutex = unsafe {
        let handle = CreateMutexW(null(), 0, windows_sys::w!("Local\\MyDeviceCenter.Desktop"));
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        OwnedHandle::from_raw_handle(handle)
    };
    // The first process may still be creating its window, or may exit during startup.
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        // SAFETY: mutex stays open for the entire wait.
        match unsafe { WaitForSingleObject(mutex.as_raw_handle(), 50) } {
            WAIT_OBJECT_0 | WAIT_ABANDONED => return Ok(Some(Instance(mutex))),
            WAIT_TIMEOUT => {}
            _ => return Err(io::Error::last_os_error()),
        }
        let mut hwnd: HWND = null_mut();
        // SAFETY: EnumWindows visits synchronously and the output slot outlives the call.
        unsafe {
            EnumWindows(Some(find_main_window), (&raw mut hwnd) as LPARAM);
            if !hwnd.is_null() {
                if IsIconic(hwnd) != 0 {
                    ShowWindowAsync(hwnd, SW_RESTORE);
                } else if IsWindowVisible(hwnd) == 0 {
                    ShowWindowAsync(hwnd, SW_SHOW);
                }
                SetForegroundWindow(hwnd);
                return Ok(None);
            }
        }
        if Instant::now() >= deadline {
            return Err(io::Error::new(io::ErrorKind::TimedOut, "等待已有窗口超时"));
        }
    }
}

unsafe extern "system" fn find_main_window(hwnd: HWND, slot: LPARAM) -> i32 {
    // SAFETY: the caller passes a valid HWND output slot. Ignore unrelated same-title windows.
    unsafe {
        if GetPropW(hwnd, WINDOW_MARKER) == hwnd {
            *(slot as *mut HWND) = hwnd;
            return 0;
        }
    }
    1
}

pub fn register(window: &gpui::Window, cx: &gpui::App) -> io::Result<()> {
    let handle =
        HasWindowHandle::window_handle(window).map_err(|e| io::Error::other(e.to_string()))?;
    let RawWindowHandle::Win32(raw) = handle.as_raw() else {
        return Err(io::Error::other("Expected a Win32 window"));
    };
    let hwnd = raw.hwnd.get() as HWND;
    // SAFETY: GPUI owns this HWND until the close callback returns.
    if unsafe { SetPropW(hwnd, WINDOW_MARKER, hwnd) } == 0 {
        return Err(io::Error::last_os_error());
    }
    window.on_window_should_close(cx, move |_, _| {
        // SAFETY: remove our marker before Windows destroys the window.
        unsafe { RemovePropW(hwnd, WINDOW_MARKER) };
        true
    });
    Ok(())
}
