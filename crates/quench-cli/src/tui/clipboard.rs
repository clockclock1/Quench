//! Zero-dependency OS clipboard helpers for the interactive TUI.

/// Reads plain UTF-8 text from the OS clipboard, normalizing CRLF to LF.
pub fn read_text() -> Option<String> {
    let raw = read_text_platform()?;
    let normalized = raw.replace("\r\n", "\n").replace('\r', "\n");
    (!normalized.is_empty()).then_some(normalized)
}

/// Writes plain UTF-8 text to the OS clipboard.
pub fn write_text(text: &str) -> Result<(), String> {
    write_text_platform(text)
}

#[cfg(windows)]
mod platform {
    use std::ffi::c_void;

    const CF_UNICODETEXT: u32 = 13;
    const GMEM_MOVEABLE: u32 = 0x0002;

    #[link(name = "user32")]
    unsafe extern "system" {
        fn OpenClipboard(hwnd_new_owner: *mut c_void) -> i32;
        fn CloseClipboard() -> i32;
        fn EmptyClipboard() -> i32;
        fn GetClipboardData(format: u32) -> *mut c_void;
        fn SetClipboardData(format: u32, h_mem: *mut c_void) -> *mut c_void;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GlobalAlloc(flags: u32, bytes: usize) -> *mut c_void;
        fn GlobalLock(h_mem: *mut c_void) -> *mut c_void;
        fn GlobalUnlock(h_mem: *mut c_void) -> i32;
        fn GlobalFree(h_mem: *mut c_void) -> *mut c_void;
        fn GlobalSize(h_mem: *mut c_void) -> usize;
    }

    struct ClipboardGuard;
    impl ClipboardGuard {
        fn open() -> Option<Self> {
            // Brief retry handles another app momentarily holding the clipboard.
            for _ in 0..5 {
                if unsafe { OpenClipboard(std::ptr::null_mut()) } != 0 {
                    return Some(Self);
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            None
        }
    }
    impl Drop for ClipboardGuard {
        fn drop(&mut self) {
            unsafe {
                CloseClipboard();
            }
        }
    }

    pub fn read() -> Option<String> {
        let _guard = ClipboardGuard::open()?;
        let handle = unsafe { GetClipboardData(CF_UNICODETEXT) };
        if handle.is_null() {
            return None;
        }
        let max_bytes = unsafe { GlobalSize(handle) };
        if max_bytes < 2 {
            return None;
        }
        let ptr = unsafe { GlobalLock(handle) } as *const u16;
        if ptr.is_null() {
            return None;
        }
        let max_units = max_bytes / 2;
        let slice = unsafe { std::slice::from_raw_parts(ptr, max_units) };
        let len = slice.iter().position(|&u| u == 0).unwrap_or(slice.len());
        let text = String::from_utf16_lossy(&slice[..len]);
        unsafe {
            GlobalUnlock(handle);
        }
        Some(text)
    }

    pub fn write(text: &str) -> Result<(), String> {
        let crlf = text.replace("\r\n", "\n").replace('\n', "\r\n");
        let wide: Vec<u16> = crlf.encode_utf16().chain(std::iter::once(0)).collect();
        let bytes = wide.len().saturating_mul(2);
        let _guard = ClipboardGuard::open().ok_or_else(|| "clipboard is busy".to_string())?;
        if unsafe { EmptyClipboard() } == 0 {
            return Err("failed to clear clipboard".to_string());
        }
        let mem = unsafe { GlobalAlloc(GMEM_MOVEABLE, bytes) };
        if mem.is_null() {
            return Err("failed to allocate clipboard buffer".to_string());
        }
        let dest = unsafe { GlobalLock(mem) } as *mut u16;
        if dest.is_null() {
            unsafe {
                GlobalFree(mem);
            }
            return Err("failed to lock clipboard buffer".to_string());
        }
        unsafe {
            std::ptr::copy_nonoverlapping(wide.as_ptr(), dest, wide.len());
            GlobalUnlock(mem);
        }
        let res = unsafe { SetClipboardData(CF_UNICODETEXT, mem) };
        if res.is_null() {
            unsafe {
                GlobalFree(mem);
            }
            return Err("failed to write clipboard".to_string());
        }
        // Ownership transferred to the OS on success.
        Ok(())
    }
}

#[cfg(windows)]
fn read_text_platform() -> Option<String> {
    platform::read()
}

#[cfg(windows)]
fn write_text_platform(text: &str) -> Result<(), String> {
    platform::write(text)
}

#[cfg(not(windows))]
fn read_text_platform() -> Option<String> {
    use std::process::Command;
    #[cfg(target_os = "macos")]
    let candidates: &[(&str, &[&str])] = &[("pbpaste", &[])];
    #[cfg(not(target_os = "macos"))]
    let candidates: &[(&str, &[&str])] = &[
        ("wl-paste", &["-n"]),
        ("xclip", &["-selection", "clipboard", "-o"]),
        ("xsel", &["--clipboard", "--output"]),
    ];
    for (bin, args) in candidates {
        if let Ok(out) = Command::new(bin).args(*args).output()
            && out.status.success()
        {
            return Some(String::from_utf8_lossy(&out.stdout).into_owned());
        }
    }
    None
}

#[cfg(not(windows))]
fn write_text_platform(text: &str) -> Result<(), String> {
    use std::io::Write;
    use std::process::{Command, Stdio};
    #[cfg(target_os = "macos")]
    let candidates: &[(&str, &[&str])] = &[("pbcopy", &[])];
    #[cfg(not(target_os = "macos"))]
    let candidates: &[(&str, &[&str])] = &[
        ("wl-copy", &[]),
        ("xclip", &["-selection", "clipboard"]),
        ("xsel", &["--clipboard", "--input"]),
    ];
    for (bin, args) in candidates {
        if let Ok(mut child) = Command::new(bin).args(*args).stdin(Stdio::piped()).spawn() {
            if let Some(mut stdin) = child.stdin.take() {
                let _ = stdin.write_all(text.as_bytes());
            }
            if child.wait().is_ok_and(|s| s.success()) {
                return Ok(());
            }
        }
    }
    Err("no clipboard utility available (pbcopy/wl-copy/xclip/xsel)".to_string())
}
