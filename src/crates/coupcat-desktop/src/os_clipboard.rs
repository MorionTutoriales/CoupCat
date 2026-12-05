// SPDX-License-Identifier: AGPL-3.0-or-later
//
//! Putting text on the system's clipboard. The webview cannot: the app's page
//! is not a secure context, so it has no `navigator.clipboard`.

/// Replace the clipboard's content with `text`.
#[cfg(windows)]
pub fn set_text(text: &str) -> std::io::Result<()> {
    use windows_sys::Win32::Foundation::GlobalFree;
    use windows_sys::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
    };
    use windows_sys::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, HWND_MESSAGE,
    };
    const CF_UNICODETEXT: u32 = 13;

    let wide: Vec<u16> = text.encode_utf16().chain([0]).collect();
    let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
    // SAFETY: the buffer is allocated with the length copied into it, the
    // clipboard owns it once SetClipboardData succeeds and it is freed
    // otherwise, and the window and clipboard are released on every path.
    unsafe {
        // The clipboard wants a window as its owner: an unseen one will do.
        let owner = CreateWindowExW(
            0,
            class.as_ptr(),
            std::ptr::null(),
            0,
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null(),
        );
        if owner.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        // Another program may hold the clipboard for a moment.
        let mut open = false;
        for _ in 0..20 {
            open = OpenClipboard(owner) != 0;
            if open {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let result = if !open {
            Err(std::io::Error::last_os_error())
        } else {
            let memory = GlobalAlloc(GMEM_MOVEABLE, wide.len() * 2);
            let target = if memory.is_null() {
                std::ptr::null_mut()
            } else {
                GlobalLock(memory).cast::<u16>()
            };
            let result = if target.is_null() {
                Err(std::io::Error::last_os_error())
            } else {
                std::ptr::copy_nonoverlapping(wide.as_ptr(), target, wide.len());
                GlobalUnlock(memory);
                if EmptyClipboard() == 0 || SetClipboardData(CF_UNICODETEXT, memory).is_null() {
                    Err(std::io::Error::last_os_error())
                } else {
                    Ok(())
                }
            };
            if result.is_err() && !memory.is_null() {
                GlobalFree(memory);
            }
            CloseClipboard();
            result
        };
        DestroyWindow(owner);
        result
    }
}

#[cfg(not(windows))]
pub fn set_text(_text: &str) -> std::io::Result<()> {
    Err(std::io::Error::other("copiar solo está disponible en Windows"))
}
