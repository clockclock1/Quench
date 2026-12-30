//! OS clipboard helpers for the interactive TUI (text, copied files, and images).

use std::path::PathBuf;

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

/// Reads copied filesystem paths from the OS clipboard (e.g. Explorer `Ctrl+C` / `CF_HDROP`).
pub fn read_files() -> Option<Vec<PathBuf>> {
    let files = read_files_platform()?;
    (!files.is_empty()).then_some(files)
}

/// Reads image bytes from the OS clipboard (prefers lossless PNG, falls back to DIB/BMP).
pub fn read_image_bytes() -> Option<Vec<u8>> {
    let bytes = read_image_bytes_platform()?;
    (!bytes.is_empty()).then_some(bytes)
}

/// Converts raw Windows `CF_DIB` or `CF_DIBV5` bytes into a self-contained BMP file stream.
#[cfg(any(windows, test))]
pub(crate) fn dib_to_bmp(dib: &[u8]) -> Option<Vec<u8>> {
    if dib.len() < 40 {
        return None;
    }
    let header_size = u32::from_le_bytes([dib[0], dib[1], dib[2], dib[3]]) as usize;
    if header_size < 40 || header_size > dib.len() {
        return None;
    }
    let bit_count = u16::from_le_bytes([dib[14], dib[15]]) as usize;
    let compression = u32::from_le_bytes([dib[16], dib[17], dib[18], dib[19]]);
    let clr_used = u32::from_le_bytes([dib[32], dib[33], dib[34], dib[35]]) as usize;

    let palette_entries = if clr_used > 0 {
        clr_used
    } else if bit_count > 0 && bit_count <= 8 {
        1usize << bit_count
    } else {
        0
    };
    let extra_masks = if header_size == 40 {
        match compression {
            3 => 12, // BI_BITFIELDS (RGB masks follow BITMAPINFOHEADER)
            6 => 16, // BI_ALPHABITFIELDS (RGBA masks follow BITMAPINFOHEADER)
            _ => 0,
        }
    } else {
        0
    };
    let pixel_offset = 14usize
        .checked_add(header_size)?
        .checked_add(palette_entries.checked_mul(4)?)?
        .checked_add(extra_masks)?;
    let total_size = 14usize.checked_add(dib.len())?;
    let total_u32 = u32::try_from(total_size).ok()?;
    let offset_u32 = u32::try_from(pixel_offset).ok()?;

    let mut bmp = Vec::with_capacity(total_size);
    bmp.extend_from_slice(b"BM");
    bmp.extend_from_slice(&total_u32.to_le_bytes());
    bmp.extend_from_slice(&0u32.to_le_bytes());
    bmp.extend_from_slice(&offset_u32.to_le_bytes());
    bmp.extend_from_slice(dib);
    Some(bmp)
}

#[cfg(windows)]
mod platform {
    use std::ffi::c_void;
    use std::path::PathBuf;

    const CF_UNICODETEXT: u32 = 13;
    const CF_DIB: u32 = 8;
    const CF_DIBV5: u32 = 17;
    const CF_HDROP: u32 = 15;
    const GMEM_MOVEABLE: u32 = 0x0002;
    const MAX_CLIPBOARD_IMAGE_BYTES: usize = super::super::attachments::MAX_IMAGE_IMPORT_BYTES;

    #[link(name = "user32")]
    unsafe extern "system" {
        fn OpenClipboard(hwnd_new_owner: *mut c_void) -> i32;
        fn CloseClipboard() -> i32;
        fn EmptyClipboard() -> i32;
        fn GetClipboardData(format: u32) -> *mut c_void;
        fn SetClipboardData(format: u32, h_mem: *mut c_void) -> *mut c_void;
        fn RegisterClipboardFormatW(lpsz_format: *const u16) -> u32;
        fn IsClipboardFormatAvailable(format: u32) -> i32;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GlobalAlloc(flags: u32, bytes: usize) -> *mut c_void;
        fn GlobalLock(h_mem: *mut c_void) -> *mut c_void;
        fn GlobalUnlock(h_mem: *mut c_void) -> i32;
        fn GlobalFree(h_mem: *mut c_void) -> *mut c_void;
        fn GlobalSize(h_mem: *mut c_void) -> usize;
    }

    #[link(name = "shell32")]
    unsafe extern "system" {
        fn DragQueryFileW(h_drop: *mut c_void, i_file: u32, lpsz_file: *mut u16, cch: u32) -> u32;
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

    unsafe fn copy_raw_handle(handle: *mut c_void, max_bytes: usize) -> Option<Vec<u8>> {
        if handle.is_null() {
            return None;
        }
        let size = unsafe { GlobalSize(handle) };
        if size == 0 || size > max_bytes {
            return None;
        }
        let ptr = unsafe { GlobalLock(handle) } as *const u8;
        if ptr.is_null() {
            return None;
        }
        let bytes = unsafe { std::slice::from_raw_parts(ptr, size) }.to_vec();
        unsafe {
            GlobalUnlock(handle);
        }
        Some(bytes)
    }

    pub fn read_text() -> Option<String> {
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

    pub fn read_files() -> Option<Vec<PathBuf>> {
        let _guard = ClipboardGuard::open()?;
        if unsafe { IsClipboardFormatAvailable(CF_HDROP) } == 0 {
            return None;
        }
        let handle = unsafe { GetClipboardData(CF_HDROP) };
        if handle.is_null() {
            return None;
        }
        let count = unsafe { DragQueryFileW(handle, u32::MAX, std::ptr::null_mut(), 0) };
        if count == 0 {
            return None;
        }
        let mut out = Vec::with_capacity((count as usize).min(64));
        for i in 0..count.min(64) {
            let len = unsafe { DragQueryFileW(handle, i, std::ptr::null_mut(), 0) };
            if len == 0 {
                continue;
            }
            let mut buf = vec![0u16; len as usize + 1];
            let written = unsafe { DragQueryFileW(handle, i, buf.as_mut_ptr(), buf.len() as u32) };
            if written > 0 {
                out.push(PathBuf::from(String::from_utf16_lossy(
                    &buf[..written as usize],
                )));
            }
        }
        (!out.is_empty()).then_some(out)
    }

    pub fn read_image_bytes() -> Option<Vec<u8>> {
        let _guard = ClipboardGuard::open()?;
        // 1. Prefer registered PNG format (preserves alpha & lossless bytes).
        let png_name: Vec<u16> = "PNG\0".encode_utf16().collect();
        let png_fmt = unsafe { RegisterClipboardFormatW(png_name.as_ptr()) };
        if png_fmt != 0 && unsafe { IsClipboardFormatAvailable(png_fmt) } != 0 {
            let handle = unsafe { GetClipboardData(png_fmt) };
            if let Some(bytes) = unsafe { copy_raw_handle(handle, MAX_CLIPBOARD_IMAGE_BYTES) }
                && !bytes.is_empty()
            {
                return Some(bytes);
            }
        }
        // 2. Fallback to CF_DIBV5 or CF_DIB, wrapped in a valid BMP header.
        for fmt in [CF_DIBV5, CF_DIB] {
            if unsafe { IsClipboardFormatAvailable(fmt) } == 0 {
                continue;
            }
            let handle = unsafe { GetClipboardData(fmt) };
            if let Some(dib) = unsafe { copy_raw_handle(handle, MAX_CLIPBOARD_IMAGE_BYTES) }
                && let Some(bmp) = super::dib_to_bmp(&dib)
            {
                return Some(bmp);
            }
        }
        None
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
    platform::read_text()
}

#[cfg(windows)]
fn read_files_platform() -> Option<Vec<PathBuf>> {
    platform::read_files()
}

#[cfg(windows)]
fn read_image_bytes_platform() -> Option<Vec<u8>> {
    platform::read_image_bytes()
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
fn read_files_platform() -> Option<Vec<PathBuf>> {
    #[cfg(target_os = "macos")]
    {
        None
    }
    #[cfg(not(target_os = "macos"))]
    {
        use std::process::Command;
        let candidates: &[(&str, &[&str])] = &[
            ("wl-paste", &["-n", "--type", "text/uri-list"]),
            (
                "xclip",
                &["-selection", "clipboard", "-t", "text/uri-list", "-o"],
            ),
        ];
        for (bin, args) in candidates {
            if let Ok(out) = Command::new(bin).args(*args).output()
                && out.status.success()
            {
                let text = String::from_utf8_lossy(&out.stdout);
                let paths = text
                    .lines()
                    .filter(|l| !l.trim_start().starts_with('#'))
                    .filter_map(super::attachments::parse_file_uri)
                    .filter(|p| p.exists())
                    .collect::<Vec<_>>();
                if !paths.is_empty() {
                    return Some(paths);
                }
            }
        }
        None
    }
}

#[cfg(not(windows))]
fn read_image_bytes_platform() -> Option<Vec<u8>> {
    use std::process::Command;
    #[cfg(target_os = "macos")]
    {
        if let Ok(out) = Command::new("pngpaste").arg("-").output()
            && out.status.success()
            && !out.stdout.is_empty()
        {
            return Some(out.stdout);
        }
        None
    }
    #[cfg(not(target_os = "macos"))]
    {
        let candidates: &[(&str, &[&str])] = &[
            ("wl-paste", &["--type", "image/png"]),
            (
                "xclip",
                &["-selection", "clipboard", "-t", "image/png", "-o"],
            ),
            ("wl-paste", &["--type", "image/jpeg"]),
            (
                "xclip",
                &["-selection", "clipboard", "-t", "image/jpeg", "-o"],
            ),
        ];
        for (bin, args) in candidates {
            if let Ok(out) = Command::new(bin).args(*args).output()
                && out.status.success()
                && !out.stdout.is_empty()
            {
                return Some(out.stdout);
            }
        }
        None
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dib_to_bmp_prepends_valid_header_and_decodes_via_image() {
        // Build a minimal 2x1 24-bit BI_RGB DIB (40-byte header + 8-byte padded pixel row).
        let mut dib = vec![0u8; 40 + 8];
        dib[0..4].copy_from_slice(&40u32.to_le_bytes()); // biSize
        dib[4..8].copy_from_slice(&2i32.to_le_bytes()); // biWidth
        dib[8..12].copy_from_slice(&1i32.to_le_bytes()); // biHeight
        dib[12..14].copy_from_slice(&1u16.to_le_bytes()); // biPlanes
        dib[14..16].copy_from_slice(&24u16.to_le_bytes()); // biBitCount
        dib[16..20].copy_from_slice(&0u32.to_le_bytes()); // BI_RGB
        // BGR pixels: red, green
        dib[40..46].copy_from_slice(&[0, 0, 255, 0, 255, 0]);

        let bmp = dib_to_bmp(&dib).expect("valid BMP");
        assert_eq!(&bmp[0..2], b"BM");
        assert_eq!(u32::from_le_bytes(bmp[10..14].try_into().unwrap()), 54);
        let decoded = image::load_from_memory(&bmp).expect("image crate decodes BMP");
        assert_eq!(decoded.width(), 2);
        assert_eq!(decoded.height(), 1);
    }

    #[test]
    fn dib_to_bmp_rejects_truncated_headers() {
        assert!(dib_to_bmp(&[]).is_none());
        assert!(dib_to_bmp(&[1, 2, 3, 4]).is_none());
    }
}
