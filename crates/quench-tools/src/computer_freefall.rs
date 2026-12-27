//! Built-in pure-Rust Freefall desktop backend (background-only).
//!
//! Adapted from `walidboulanouar/freefall` (`clients/windows/src/{background,winlist,win/input}.rs`),
//! MIT License: Copyright (c) Walid Boulanouar and Freefall contributors.
//!
//! Safety guarantees enforced on every call:
//! - Binds every target window to `(hwnd, pid, start_time)` using Win32 `GetProcessTimes`
//!   so a recycled PID fails closed immediately.
//! - Uses `PrintWindow(PW_RENDERFULLCONTENT)` strictly on the bound window handle; never
//!   captures the desktop or falls back to full-screen BitBlt.
//! - Posts `WM_*` mouse, wheel, key, and UTF-16 `WM_CHAR` messages solely to verified
//!   child windows belonging to the bound instance. Never calls `SetCursorPos`,
//!   `SendInput`, `mouse_event`, `SetForegroundWindow`, or `BringWindowToTop`.
//! - Refuses typing into `ES_PASSWORD` controls (including WinForms/VCL/RichEdit) and
//!   redacts their text from `ui_tree`.
//! - Refuses modifier chords (`ctrl`, `alt`, `shift`, `win`) in background mode because
//!   posted messages cannot safely alter global keyboard state.

use std::sync::atomic::AtomicBool;
#[cfg(windows)]
use std::sync::atomic::Ordering;
#[cfg(windows)]
use std::sync::{Arc, Mutex};

use crate::computer_backend::{
    ComputerBackendKind, DesktopBackend, NativeCaptureResult, NativeMouseButton,
    NativeTargetBinding, NativeUiTreeResult, NativeWindowInfo,
};
#[cfg(windows)]
use crate::computer_backend::{
    ES_PASSWORD, NativeUiNode, format_ui_tree_markdown, is_modifier_name, is_text_control_class,
    virtual_key_for_name,
};
use crate::error::ToolError;

#[cfg(windows)]
type LastClickedPoint = Arc<Mutex<Option<(NativeTargetBinding, (i32, i32))>>>;

/// Default built-in Freefall background desktop backend.
#[derive(Clone)]
pub struct FreefallBackend {
    /// Cursor badge / accent color emitted to the virtual agent cursor overlay.
    #[cfg(windows)]
    cursor_kind: ComputerBackendKind,
    /// Remembers the last child window clicked inside a bound instance so subsequent
    /// `type_text` / `press_key` can target it without focusing the window.
    #[cfg(windows)]
    last_clicked: Arc<Mutex<Option<(NativeTargetBinding, isize)>>>,
    /// Remembers the last window-local point clicked inside a bound instance so subsequent
    /// `type_text` can use UIA `ValuePattern::SetValue` on Electron/Chromium/WPF inputs.
    #[cfg(windows)]
    last_clicked_point: LastClickedPoint,
}

impl Default for FreefallBackend {
    fn default() -> Self {
        Self::new_with_cursor(ComputerBackendKind::Freefall)
    }
}

impl FreefallBackend {
    /// Creates a new built-in Freefall backend.
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates a Freefall engine instance presenting the given backend cursor identity.
    pub(crate) fn new_with_cursor(cursor_kind: ComputerBackendKind) -> Self {
        #[cfg(not(windows))]
        let _ = cursor_kind;
        Self {
            #[cfg(windows)]
            cursor_kind,
            #[cfg(windows)]
            last_clicked: Arc::new(Mutex::new(None)),
            #[cfg(windows)]
            last_clicked_point: Arc::new(Mutex::new(None)),
        }
    }

    #[cfg(windows)]
    pub(crate) fn remember_clicked(&self, binding: NativeTargetBinding, child_hwnd: isize) {
        if let Ok(mut guard) = self.last_clicked.lock() {
            *guard = Some((binding, child_hwnd));
        }
    }

    #[cfg(windows)]
    pub(crate) fn remember_clicked_point(&self, binding: NativeTargetBinding, x: i32, y: i32) {
        if let Ok(mut guard) = self.last_clicked_point.lock() {
            *guard = Some((binding, (x, y)));
        }
    }

    #[cfg(windows)]
    pub(crate) fn recall_clicked(&self, binding: &NativeTargetBinding) -> Option<isize> {
        self.last_clicked
            .lock()
            .ok()
            .and_then(|guard| (*guard).filter(|(b, _)| b == binding).map(|(_, h)| h))
    }

    #[cfg(windows)]
    pub(crate) fn recall_clicked_point(&self, binding: &NativeTargetBinding) -> Option<(i32, i32)> {
        self.last_clicked_point
            .lock()
            .ok()
            .and_then(|guard| (*guard).filter(|(b, _)| b == binding).map(|(_, pt)| pt))
    }
}

impl DesktopBackend for FreefallBackend {
    fn kind(&self) -> ComputerBackendKind {
        ComputerBackendKind::Freefall
    }

    fn list_windows(&self) -> Result<Vec<NativeWindowInfo>, ToolError> {
        #[cfg(windows)]
        {
            win32::list_windows()
        }
        #[cfg(not(windows))]
        {
            Err(ToolError::Execution(
                "built-in Freefall background backend is currently implemented on Windows only"
                    .into(),
            ))
        }
    }

    fn bind_window(&self, window_id: u64) -> Result<NativeTargetBinding, ToolError> {
        #[cfg(windows)]
        {
            win32::bind_window(window_id)
        }
        #[cfg(not(windows))]
        {
            let _ = window_id;
            Err(ToolError::Execution(
                "built-in Freefall background backend is currently implemented on Windows only"
                    .into(),
            ))
        }
    }

    fn capture_window(
        &self,
        binding: &NativeTargetBinding,
    ) -> Result<NativeCaptureResult, ToolError> {
        #[cfg(windows)]
        {
            win32::capture_window(binding)
        }
        #[cfg(not(windows))]
        {
            let _ = binding;
            Err(ToolError::Execution(
                "built-in Freefall background backend is currently implemented on Windows only"
                    .into(),
            ))
        }
    }

    fn ui_tree(
        &self,
        binding: &NativeTargetBinding,
        max_nodes: u32,
        max_depth: u32,
    ) -> Result<NativeUiTreeResult, ToolError> {
        #[cfg(windows)]
        {
            if let Some(tree) = crate::computer_uia::win32::ui_tree(binding, max_nodes, max_depth)?
            {
                return Ok(tree);
            }
            win32::ui_tree(binding, max_nodes, max_depth)
        }
        #[cfg(not(windows))]
        {
            let _ = (binding, max_nodes, max_depth);
            Err(ToolError::Execution(
                "built-in Freefall background backend is currently implemented on Windows only"
                    .into(),
            ))
        }
    }

    fn click(
        &self,
        binding: &NativeTargetBinding,
        x: i32,
        y: i32,
        button: NativeMouseButton,
        clicks: u8,
    ) -> Result<(), ToolError> {
        self.click_with_outcome(binding, x, y, button, clicks)
            .map(|_| ())
    }

    fn click_with_outcome(
        &self,
        binding: &NativeTargetBinding,
        x: i32,
        y: i32,
        button: NativeMouseButton,
        clicks: u8,
    ) -> Result<Option<crate::computer_uia::UiaActionOutcome>, ToolError> {
        #[cfg(windows)]
        {
            self.remember_clicked_point(*binding, x, y);
            if clicks <= 1
                && let Some(outcome) = crate::computer_uia::win32::try_click_at(
                    binding,
                    x,
                    y,
                    button,
                    self.cursor_kind,
                )?
            {
                return Ok(Some(outcome));
            }
            let child = win32::click(binding, x, y, button, clicks, self.cursor_kind)?;
            self.remember_clicked(*binding, child);
            Ok(None)
        }
        #[cfg(not(windows))]
        {
            let _ = (binding, x, y, button, clicks);
            Err(ToolError::Execution(
                "built-in Freefall background backend is currently implemented on Windows only"
                    .into(),
            ))
        }
    }

    fn type_text(
        &self,
        binding: &NativeTargetBinding,
        text: &str,
        cancel: &AtomicBool,
    ) -> Result<usize, ToolError> {
        self.type_text_with_outcome(binding, text, cancel)
            .map(|(n, _)| n)
    }

    fn type_text_with_outcome(
        &self,
        binding: &NativeTargetBinding,
        text: &str,
        cancel: &AtomicBool,
    ) -> Result<(usize, Option<crate::computer_uia::UiaActionOutcome>), ToolError> {
        #[cfg(windows)]
        {
            if let Some(outcome) = crate::computer_uia::win32::try_set_text_at(
                binding,
                self.recall_clicked_point(binding),
                text,
                self.cursor_kind,
            )? {
                return Ok((text.chars().count(), Some(outcome)));
            }
            let preferred = self.recall_clicked(binding);
            let sent = win32::type_text(binding, preferred, text, cancel, self.cursor_kind)?;
            Ok((sent, None))
        }
        #[cfg(not(windows))]
        {
            let _ = (binding, text, cancel);
            Err(ToolError::Execution(
                "built-in Freefall background backend is currently implemented on Windows only"
                    .into(),
            ))
        }
    }

    fn press_key(
        &self,
        binding: &NativeTargetBinding,
        key: &str,
        modifiers: &[String],
    ) -> Result<(), ToolError> {
        #[cfg(windows)]
        {
            let preferred = self.recall_clicked(binding);
            win32::press_key(binding, preferred, key, modifiers, self.cursor_kind)
        }
        #[cfg(not(windows))]
        {
            let _ = (binding, key, modifiers);
            Err(ToolError::Execution(
                "built-in Freefall background backend is currently implemented on Windows only"
                    .into(),
            ))
        }
    }

    fn scroll(
        &self,
        binding: &NativeTargetBinding,
        x: i32,
        y: i32,
        dx_ticks: i32,
        dy_ticks: i32,
    ) -> Result<(), ToolError> {
        self.scroll_with_outcome(binding, x, y, dx_ticks, dy_ticks)
            .map(|_| ())
    }

    fn scroll_with_outcome(
        &self,
        binding: &NativeTargetBinding,
        x: i32,
        y: i32,
        dx_ticks: i32,
        dy_ticks: i32,
    ) -> Result<Option<crate::computer_uia::UiaActionOutcome>, ToolError> {
        #[cfg(windows)]
        {
            if let Some(outcome) = crate::computer_uia::win32::try_scroll_at(
                binding,
                x,
                y,
                dx_ticks,
                dy_ticks,
                self.cursor_kind,
            )? {
                return Ok(Some(outcome));
            }
            win32::scroll(binding, x, y, dx_ticks, dy_ticks, self.cursor_kind)?;
            Ok(None)
        }
        #[cfg(not(windows))]
        {
            let _ = (binding, x, y, dx_ticks, dy_ticks);
            Err(ToolError::Execution(
                "built-in Freefall background backend is currently implemented on Windows only"
                    .into(),
            ))
        }
    }
}

#[cfg(windows)]
pub(crate) mod win32 {
    use super::*;
    use std::ffi::c_void;
    use std::mem::size_of;
    use std::ptr::null_mut;

    use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, HWND, LPARAM, POINT, RECT};
    use windows_sys::Win32::Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleBitmap, CreateCompatibleDC,
        DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, GetDIBits, ReleaseDC, ScreenToClient,
        SelectObject,
    };
    use windows_sys::Win32::System::Threading::{
        GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
    };
    use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        IsWindowEnabled, MAPVK_VK_TO_VSC, MapVirtualKeyW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CWP_SKIPDISABLED, CWP_SKIPINVISIBLE, CWP_SKIPTRANSPARENT, ChildWindowFromPointEx,
        EnumChildWindows, EnumWindows, GUITHREADINFO, GWL_EXSTYLE, GWL_STYLE, GetClassNameW,
        GetForegroundWindow, GetGUIThreadInfo, GetWindowLongPtrW, GetWindowRect,
        GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindow,
        IsWindowVisible, PostMessageW, RealGetWindowClassW, SMTO_ABORTIFHUNG, SendMessageTimeoutW,
        WM_CHAR, WM_GETTEXT, WM_GETTEXTLENGTH, WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDOWN, WM_LBUTTONUP,
        WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEHWHEEL, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_RBUTTONDOWN,
        WM_RBUTTONUP, WS_EX_TOOLWINDOW,
    };
    use windows_sys::core::BOOL;

    const PW_CLIENTONLY: u32 = 0x0000_0001;
    const PW_RENDERFULLCONTENT: u32 = 0x0000_0002;
    const MK_LBUTTON: usize = 0x0001;
    const MK_RBUTTON: usize = 0x0002;
    const MK_MBUTTON: usize = 0x0010;
    const WHEEL_DELTA: i32 = 120;
    const TEXT_QUERY_TIMEOUT_MS: u32 = 200;

    fn pack_lparam(x: i16, y: i16) -> LPARAM {
        let low = (x as u16) as u32;
        let high = ((y as u16) as u32) << 16;
        (low | high) as isize
    }

    fn key_lparam(vk: u16, up: bool) -> LPARAM {
        // SAFETY: pure Win32 virtual-key to scan-code lookup.
        let scan = unsafe { MapVirtualKeyW(u32::from(vk), MAPVK_VK_TO_VSC) } & 0xFF;
        let mut lp: u32 = 1 | (scan << 16);
        if up {
            lp |= (1 << 30) | (1 << 31);
        }
        lp as isize
    }

    pub(crate) fn pid_of(hwnd: HWND) -> u32 {
        let mut pid = 0u32;
        // SAFETY: `pid` is a valid out pointer; stale HWNDs leave it 0.
        unsafe {
            GetWindowThreadProcessId(hwnd, &mut pid);
        }
        pid
    }

    pub(crate) fn process_start_time(pid: u32) -> Option<u64> {
        if pid == 0 {
            return None;
        }
        // SAFETY: opens process with limited query rights only and always closes the handle.
        let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if handle.is_null() {
            return None;
        }
        let mut created = FILETIME {
            dwLowDateTime: 0,
            dwHighDateTime: 0,
        };
        let mut exited = created;
        let mut kernel = created;
        let mut user = created;
        let ok = unsafe {
            GetProcessTimes(handle, &mut created, &mut exited, &mut kernel, &mut user) != 0
        };
        unsafe {
            CloseHandle(handle);
        }
        if ok {
            Some((u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime))
        } else {
            None
        }
    }

    fn process_exe_name(pid: u32) -> String {
        if pid == 0 {
            return String::new();
        }
        // SAFETY: limited query handle, closed before return.
        let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if handle.is_null() {
            return String::new();
        }
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = unsafe { QueryFullProcessImageNameW(handle, 0, buf.as_mut_ptr(), &mut len) != 0 };
        unsafe {
            CloseHandle(handle);
        }
        if !ok {
            return String::new();
        }
        let full = String::from_utf16_lossy(&buf[..len as usize]);
        std::path::Path::new(&full)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or(full)
    }

    /// Strict Freefall ownership proof: handle exists, PID matches, and creation timestamp
    /// matches (so a recycled PID fails closed immediately).
    pub(crate) fn owned_by(hwnd: HWND, binding: &NativeTargetBinding) -> bool {
        if hwnd.is_null() {
            return false;
        }
        // SAFETY: read-only window validity check.
        if unsafe { IsWindow(hwnd) == 0 } {
            return false;
        }
        pid_of(hwnd) == binding.pid && process_start_time(binding.pid) == Some(binding.start_time)
    }

    pub(crate) fn ensure_owned(hwnd: HWND, binding: &NativeTargetBinding) -> Result<(), ToolError> {
        if owned_by(hwnd, binding) {
            Ok(())
        } else {
            Err(ToolError::Execution(format!(
                "target window {} is no longer valid or its process restarted (expected pid={})",
                binding.hwnd, binding.pid
            )))
        }
    }

    pub(crate) fn window_bounds(hwnd: HWND) -> RECT {
        let mut rect = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        // SAFETY: valid out pointer. Using `GetWindowRect` consistently across
        // `list_windows`, `capture_window`, `ui_tree`, and `resolve_child_at`
        // keeps `PrintWindow` pixels and window-local click coordinates aligned 1:1.
        unsafe {
            GetWindowRect(hwnd, &mut rect);
        }
        rect
    }

    fn window_title(hwnd: HWND) -> String {
        // SAFETY: valid HWND query; returns 0 on empty/error.
        let len = unsafe { GetWindowTextLengthW(hwnd) };
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; (len as usize).min(512) + 1];
        let written = unsafe { GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
        if written <= 0 {
            return String::new();
        }
        String::from_utf16_lossy(&buf[..written as usize])
    }

    fn control_text_timeout(hwnd: HWND) -> String {
        // SAFETY: `SMTO_ABORTIFHUNG` prevents hung target apps from blocking the runtime.
        let mut len: usize = 0;
        let ok = unsafe {
            SendMessageTimeoutW(
                hwnd,
                WM_GETTEXTLENGTH,
                0,
                0,
                SMTO_ABORTIFHUNG,
                TEXT_QUERY_TIMEOUT_MS,
                &mut len,
            )
        };
        if ok == 0 || len == 0 {
            return window_title(hwnd);
        }
        let cap = len.min(256) + 1;
        let mut buf = vec![0u16; cap];
        let mut copied: usize = 0;
        let ok = unsafe {
            SendMessageTimeoutW(
                hwnd,
                WM_GETTEXT,
                cap,
                buf.as_mut_ptr() as LPARAM,
                SMTO_ABORTIFHUNG,
                TEXT_QUERY_TIMEOUT_MS,
                &mut copied,
            )
        };
        if ok == 0 || copied == 0 {
            return String::new();
        }
        String::from_utf16_lossy(&buf[..copied.min(cap - 1)])
    }

    fn class_name(hwnd: HWND) -> String {
        let mut buf = [0u16; 256];
        // SAFETY: valid out buffer.
        let n = unsafe { GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
        if n <= 0 {
            return String::new();
        }
        String::from_utf16_lossy(&buf[..n as usize])
    }

    fn real_class_name(hwnd: HWND) -> String {
        let mut buf = [0u16; 256];
        // SAFETY: valid out buffer.
        let n = unsafe { RealGetWindowClassW(hwnd, buf.as_mut_ptr(), buf.len() as u32) } as usize;
        String::from_utf16_lossy(&buf[..n.min(buf.len())])
    }

    pub(crate) fn is_password_control(hwnd: HWND) -> bool {
        let own = class_name(hwnd);
        let real = real_class_name(hwnd);
        if !is_text_control_class(&own) && !is_text_control_class(&real) {
            return false;
        }
        // SAFETY: plain style query.
        let style = unsafe { GetWindowLongPtrW(hwnd, GWL_STYLE) as u32 };
        (style & ES_PASSWORD) != 0
    }

    pub(crate) fn list_windows() -> Result<Vec<NativeWindowInfo>, ToolError> {
        struct EnumCtx {
            fg: HWND,
            out: Vec<NativeWindowInfo>,
        }
        unsafe extern "system" fn callback(hwnd: HWND, lparam: LPARAM) -> BOOL {
            let ctx = unsafe { &mut *(lparam as *mut EnumCtx) };
            let visible = unsafe { IsWindowVisible(hwnd) != 0 };
            if !visible {
                return 1;
            }
            let ex_style = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32 };
            if (ex_style & WS_EX_TOOLWINDOW) != 0 {
                return 1;
            }
            let title = window_title(hwnd);
            if title.trim().is_empty()
                || title == crate::computer_cursor::CURSOR_OVERLAY_TITLE
                || title == crate::computer_cursor::HIGHLIGHT_OVERLAY_TITLE
            {
                return 1;
            }
            let rect = window_bounds(hwnd);
            let width = rect.right - rect.left;
            let height = rect.bottom - rect.top;
            let minimized = unsafe { IsIconic(hwnd) != 0 };
            if !minimized && (width < 32 || height < 32) {
                return 1;
            }
            let pid = pid_of(hwnd);
            let Some(start_time) = process_start_time(pid) else {
                return 1;
            };
            ctx.out.push(NativeWindowInfo {
                id: hwnd as usize as u64,
                pid,
                start_time,
                app_name: process_exe_name(pid),
                title,
                x: rect.left,
                y: rect.top,
                width: width.max(0),
                height: height.max(0),
                minimized,
                foreground: hwnd == ctx.fg,
            });
            1
        }
        let fg = unsafe { GetForegroundWindow() };
        let mut ctx = EnumCtx {
            fg,
            out: Vec::new(),
        };
        // SAFETY: `ctx` lives for the entire synchronous EnumWindows call.
        unsafe {
            EnumWindows(Some(callback), (&mut ctx as *mut EnumCtx) as LPARAM);
        }
        Ok(ctx.out)
    }

    pub(crate) fn bind_window(window_id: u64) -> Result<NativeTargetBinding, ToolError> {
        let hwnd = window_id as usize as HWND;
        if hwnd.is_null() || unsafe { IsWindow(hwnd) == 0 } {
            return Err(ToolError::InvalidInput(format!(
                "window id {window_id} does not refer to a live window"
            )));
        }
        let pid = pid_of(hwnd);
        let start_time = process_start_time(pid).ok_or_else(|| {
            ToolError::Execution(format!(
                "cannot verify owning process creation time for window {window_id} (pid={pid})"
            ))
        })?;
        Ok(NativeTargetBinding {
            hwnd: window_id,
            pid,
            start_time,
        })
    }

    pub(crate) fn capture_window(
        binding: &NativeTargetBinding,
    ) -> Result<NativeCaptureResult, ToolError> {
        let hwnd = binding.hwnd as usize as HWND;
        ensure_owned(hwnd, binding)?;
        if unsafe { IsIconic(hwnd) != 0 } {
            return Err(ToolError::Execution(
                "target window is minimized; cannot capture off-screen without restoring it".into(),
            ));
        }
        let rect = window_bounds(hwnd);
        let width = (rect.right - rect.left).max(0) as u32;
        let height = (rect.bottom - rect.top).max(0) as u32;
        const MAX_CAPTURE_DIM: u32 = 8192;
        if width == 0 || height == 0 {
            return Err(ToolError::Execution(
                "target window has zero visible dimensions".into(),
            ));
        }
        if width > MAX_CAPTURE_DIM || height > MAX_CAPTURE_DIM {
            return Err(ToolError::Execution(format!(
                "target window dimensions ({width}x{height}) exceed safe capture limit ({MAX_CAPTURE_DIM}px)"
            )));
        }

        // SAFETY: PrintWindow renders strictly the target HWND into our off-screen memory DC.
        // We never call BitBlt from the desktop/screen DC.
        let (bgra, dpi) = unsafe {
            let wnd_dc = GetDC(hwnd);
            if wnd_dc.is_null() {
                return Err(ToolError::Execution(
                    "GetDC failed for target window".into(),
                ));
            }
            let mem_dc = CreateCompatibleDC(wnd_dc);
            if mem_dc.is_null() {
                ReleaseDC(hwnd, wnd_dc);
                return Err(ToolError::Execution("CreateCompatibleDC failed".into()));
            }
            let bmp = CreateCompatibleBitmap(wnd_dc, width as i32, height as i32);
            if bmp.is_null() {
                DeleteDC(mem_dc);
                ReleaseDC(hwnd, wnd_dc);
                return Err(ToolError::Execution("CreateCompatibleBitmap failed".into()));
            }
            let old = SelectObject(mem_dc, bmp);

            // External Win32 PrintWindow import (user32.dll).
            unsafe extern "system" {
                fn PrintWindow(hwnd: HWND, hdc_blt: *mut c_void, n_flags: u32) -> BOOL;
            }
            let mut printed = PrintWindow(hwnd, mem_dc, PW_RENDERFULLCONTENT) != 0;
            if !printed {
                printed = PrintWindow(hwnd, mem_dc, PW_CLIENTONLY) != 0;
            }
            if !printed {
                printed = PrintWindow(hwnd, mem_dc, 0) != 0;
            }
            if !printed {
                SelectObject(mem_dc, old);
                DeleteObject(bmp);
                DeleteDC(mem_dc);
                ReleaseDC(hwnd, wnd_dc);
                return Err(ToolError::Execution(
                    "PrintWindow failed for target window (refusing desktop screen fallback)"
                        .into(),
                ));
            }

            let mut bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width as i32,
                    biHeight: -(height as i32), // top-down BGRA
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB,
                    biSizeImage: 0,
                    biXPelsPerMeter: 0,
                    biYPelsPerMeter: 0,
                    biClrUsed: 0,
                    biClrImportant: 0,
                },
                bmiColors: [Default::default(); 1],
            };
            let mut buf = vec![0u8; (width as usize) * (height as usize) * 4];
            let rows = GetDIBits(
                mem_dc,
                bmp,
                0,
                height,
                buf.as_mut_ptr().cast::<c_void>(),
                &mut bmi,
                DIB_RGB_COLORS,
            );
            SelectObject(mem_dc, old);
            DeleteObject(bmp);
            DeleteDC(mem_dc);
            ReleaseDC(hwnd, wnd_dc);
            if rows == 0 {
                return Err(ToolError::Execution(
                    "GetDIBits failed for window capture".into(),
                ));
            }
            let dpi = GetDpiForWindow(hwnd);
            (buf, dpi)
        };

        ensure_owned(hwnd, binding)?;
        let png_bytes = crate::computer_png::encode_bgra_png(&bgra, width, height, false)?;
        let scale_factor = if dpi > 0 { f64::from(dpi) / 96.0 } else { 1.0 };
        Ok(NativeCaptureResult {
            png_bytes,
            width,
            height,
            scale_factor,
        })
    }

    pub(crate) fn ui_tree(
        binding: &NativeTargetBinding,
        max_nodes: u32,
        max_depth: u32,
    ) -> Result<NativeUiTreeResult, ToolError> {
        let hwnd = binding.hwnd as usize as HWND;
        ensure_owned(hwnd, binding)?;
        let root_rect = window_bounds(hwnd);

        struct WalkCtx<'a> {
            binding: &'a NativeTargetBinding,
            root_rect: RECT,
            max_nodes: u32,
            nodes: Vec<NativeUiNode>,
        }
        unsafe extern "system" fn callback(child: HWND, lparam: LPARAM) -> BOOL {
            let ctx = unsafe { &mut *(lparam as *mut WalkCtx<'_>) };
            if ctx.nodes.len() as u32 >= ctx.max_nodes {
                return 0;
            }
            if !owned_by(child, ctx.binding) {
                return 1;
            }
            if unsafe { IsWindowVisible(child) == 0 } {
                return 1;
            }
            let rect = window_bounds(child);
            let width = (rect.right - rect.left).max(0);
            let height = (rect.bottom - rect.top).max(0);
            if width == 0 || height == 0 {
                return 1;
            }
            let role = class_name(child);
            let is_password = is_password_control(child);
            let label = if is_password {
                String::new()
            } else {
                control_text_timeout(child)
            };
            let enabled = unsafe { IsWindowEnabled(child) != 0 };
            let id = ctx.nodes.len() as u32 + 1;
            ctx.nodes.push(NativeUiNode {
                id,
                role,
                label,
                x: rect.left - ctx.root_rect.left,
                y: rect.top - ctx.root_rect.top,
                width,
                height,
                depth: 1,
                enabled,
                is_password,
            });
            1
        }

        let mut ctx = WalkCtx {
            binding,
            root_rect,
            max_nodes: max_nodes.max(1),
            nodes: vec![NativeUiNode {
                id: 1,
                role: "Window".into(),
                label: window_title(hwnd),
                x: 0,
                y: 0,
                width: (root_rect.right - root_rect.left).max(0),
                height: (root_rect.bottom - root_rect.top).max(0),
                depth: 0,
                enabled: unsafe { IsWindowEnabled(hwnd) != 0 },
                is_password: false,
            }],
        };
        let _ = max_depth;
        // SAFETY: synchronous callback over descendant windows belonging strictly to `binding`.
        unsafe {
            EnumChildWindows(
                hwnd,
                Some(callback),
                (&mut ctx as *mut WalkCtx<'_>) as LPARAM,
            );
        }
        let markdown = format_ui_tree_markdown(&ctx.nodes, 8 * 1024);
        Ok(NativeUiTreeResult {
            width: (root_rect.right - root_rect.left).max(0),
            height: (root_rect.bottom - root_rect.top).max(0),
            nodes: ctx.nodes,
            markdown,
        })
    }

    /// Resolves the deepest visible, enabled child window at window-local `(x, y)` without
    /// moving the mouse cursor or touching foreground windows.
    fn resolve_child_at(
        root: HWND,
        binding: &NativeTargetBinding,
        win_x: i32,
        win_y: i32,
    ) -> Result<(HWND, POINT, POINT), ToolError> {
        let root_rect = window_bounds(root);
        let screen_pt = POINT {
            x: root_rect.left.saturating_add(win_x),
            y: root_rect.top.saturating_add(win_y),
        };
        let mut current = root;
        for _ in 0..32 {
            let mut local = screen_pt;
            // SAFETY: converts global coordinate to `current` client coordinate.
            if unsafe { ScreenToClient(current, &mut local) == 0 } {
                break;
            }
            let next = unsafe {
                ChildWindowFromPointEx(
                    current,
                    local,
                    CWP_SKIPINVISIBLE | CWP_SKIPDISABLED | CWP_SKIPTRANSPARENT,
                )
            };
            if next.is_null() || next == current {
                break;
            }
            if !owned_by(next, binding) {
                break;
            }
            current = next;
        }
        ensure_owned(current, binding)?;
        let mut client_pt = screen_pt;
        unsafe {
            ScreenToClient(current, &mut client_pt);
        }
        Ok((current, client_pt, screen_pt))
    }

    /// Resolves the bound window's keyboard recipient without stealing global focus.
    fn resolve_key_target(
        root: HWND,
        binding: &NativeTargetBinding,
        preferred_child: Option<isize>,
    ) -> Result<HWND, ToolError> {
        if let Some(raw) = preferred_child {
            let child = raw as HWND;
            if owned_by(child, binding) {
                return Ok(child);
            }
        }
        let thread = unsafe { GetWindowThreadProcessId(root, null_mut()) };
        if thread != 0 {
            let mut info = GUITHREADINFO {
                cbSize: size_of::<GUITHREADINFO>() as u32,
                flags: 0,
                hwndActive: null_mut(),
                hwndFocus: null_mut(),
                hwndCapture: null_mut(),
                hwndMenuOwner: null_mut(),
                hwndMoveSize: null_mut(),
                hwndCaret: null_mut(),
                rcCaret: RECT {
                    left: 0,
                    top: 0,
                    right: 0,
                    bottom: 0,
                },
            };
            // SAFETY: queries only the target window's GUI thread; never changes focus.
            if unsafe { GetGUIThreadInfo(thread, &mut info) != 0 }
                && !info.hwndFocus.is_null()
                && owned_by(info.hwndFocus, binding)
            {
                return Ok(info.hwndFocus);
            }
        }
        ensure_owned(root, binding)?;
        Ok(root)
    }

    pub(crate) fn click(
        binding: &NativeTargetBinding,
        x: i32,
        y: i32,
        button: NativeMouseButton,
        clicks: u8,
        cursor_kind: ComputerBackendKind,
    ) -> Result<isize, ToolError> {
        let root = binding.hwnd as usize as HWND;
        ensure_owned(root, binding)?;
        let (target, client_pt, screen_pt) = resolve_child_at(root, binding, x, y)?;
        let (down_msg, up_msg, mk_flag) = match button {
            NativeMouseButton::Left => (WM_LBUTTONDOWN, WM_LBUTTONUP, MK_LBUTTON),
            NativeMouseButton::Right => (WM_RBUTTONDOWN, WM_RBUTTONUP, MK_RBUTTON),
            NativeMouseButton::Middle => (WM_MBUTTONDOWN, WM_MBUTTONUP, MK_MBUTTON),
        };
        let lparam = pack_lparam(
            client_pt.x.clamp(i16::MIN as i32, i16::MAX as i32) as i16,
            client_pt.y.clamp(i16::MIN as i32, i16::MAX as i32) as i16,
        );
        crate::computer_cursor::notify_click(cursor_kind, screen_pt.x, screen_pt.y, button);
        for i in 0..clicks.max(1) {
            ensure_owned(target, binding)?;
            // SAFETY: async message posted solely to verified child HWND; cursor never moves.
            // Leading WM_MOUSEMOVE refreshes hover/hit-test state for WinForms/Qt/Electron apps.
            let _ = unsafe { PostMessageW(target, WM_MOUSEMOVE, 0, lparam) };
            let ok_down = unsafe { PostMessageW(target, down_msg, mk_flag, lparam) != 0 };
            let ok_up = unsafe { PostMessageW(target, up_msg, 0, lparam) != 0 };
            if !ok_down || !ok_up {
                return Err(ToolError::Execution(
                    "PostMessageW failed while posting background click".into(),
                ));
            }
            if i + 1 < clicks {
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
        }
        Ok(target as isize)
    }

    pub(crate) fn type_text(
        binding: &NativeTargetBinding,
        preferred_child: Option<isize>,
        text: &str,
        cancel: &AtomicBool,
        cursor_kind: ComputerBackendKind,
    ) -> Result<usize, ToolError> {
        let root = binding.hwnd as usize as HWND;
        ensure_owned(root, binding)?;
        let target = resolve_key_target(root, binding, preferred_child)?;
        if is_password_control(target) {
            return Err(ToolError::InvalidInput(
                "refusing to type into a password field in background mode".into(),
            ));
        }
        let rect = window_bounds(target);
        crate::computer_cursor::notify_type(
            cursor_kind,
            rect.left.saturating_add((rect.right - rect.left) / 2),
            rect.top.saturating_add((rect.bottom - rect.top) / 2),
        );
        let mut sent = 0usize;
        for ch in text.chars() {
            if cancel.load(Ordering::Relaxed) {
                return Err(ToolError::Cancelled);
            }
            ensure_owned(target, binding)?;
            if ch == '\n' {
                let ok_down =
                    unsafe { PostMessageW(target, WM_KEYDOWN, 0x0D, key_lparam(0x0D, false)) != 0 };
                let ok_up =
                    unsafe { PostMessageW(target, WM_KEYUP, 0x0D, key_lparam(0x0D, true)) != 0 };
                if !ok_down || !ok_up {
                    return Err(ToolError::Execution(
                        "PostMessageW failed while posting background newline".into(),
                    ));
                }
            } else if ch != '\r' {
                let mut units = [0u16; 2];
                for u in ch.encode_utf16(&mut units).iter().copied() {
                    if unsafe { PostMessageW(target, WM_CHAR, usize::from(u), 1) == 0 } {
                        return Err(ToolError::Execution(
                            "PostMessageW failed while posting background WM_CHAR".into(),
                        ));
                    }
                }
            }
            sent += 1;
        }
        Ok(sent)
    }

    pub(crate) fn press_key(
        binding: &NativeTargetBinding,
        preferred_child: Option<isize>,
        key: &str,
        modifiers: &[String],
        cursor_kind: ComputerBackendKind,
    ) -> Result<(), ToolError> {
        if !modifiers.is_empty() || is_modifier_name(key) {
            return Err(ToolError::InvalidInput(
                "background mode refuses modifier chords (ctrl/alt/shift/win) to avoid affecting foreground keyboard state".into(),
            ));
        }
        let vk = virtual_key_for_name(key).ok_or_else(|| {
            ToolError::InvalidInput(format!("unsupported background key `{key}`"))
        })?;
        let root = binding.hwnd as usize as HWND;
        ensure_owned(root, binding)?;
        let target = resolve_key_target(root, binding, preferred_child)?;
        if is_password_control(target) && (key.len() == 1 || key.eq_ignore_ascii_case("space")) {
            return Err(ToolError::InvalidInput(
                "refusing to post character key into a password field in background mode".into(),
            ));
        }
        let rect = window_bounds(target);
        crate::computer_cursor::notify_type(
            cursor_kind,
            rect.left.saturating_add((rect.right - rect.left) / 2),
            rect.top.saturating_add((rect.bottom - rect.top) / 2),
        );
        let ok_down = unsafe {
            PostMessageW(target, WM_KEYDOWN, usize::from(vk), key_lparam(vk, false)) != 0
        };
        let ok_up =
            unsafe { PostMessageW(target, WM_KEYUP, usize::from(vk), key_lparam(vk, true)) != 0 };
        if !ok_down || !ok_up {
            return Err(ToolError::Execution(
                "PostMessageW failed while posting background key press".into(),
            ));
        }
        Ok(())
    }

    pub(crate) fn scroll(
        binding: &NativeTargetBinding,
        x: i32,
        y: i32,
        dx_ticks: i32,
        dy_ticks: i32,
        cursor_kind: ComputerBackendKind,
    ) -> Result<(), ToolError> {
        let root = binding.hwnd as usize as HWND;
        ensure_owned(root, binding)?;
        let (target, _, screen_pt) = resolve_child_at(root, binding, x, y)?;
        crate::computer_cursor::notify_scroll(
            cursor_kind,
            screen_pt.x,
            screen_pt.y,
            dx_ticks,
            dy_ticks,
        );
        // Windows WM_MOUSEWHEEL / WM_MOUSEHWHEEL carry screen coordinates in lParam.
        let lparam = pack_lparam(
            screen_pt.x.clamp(i16::MIN as i32, i16::MAX as i32) as i16,
            screen_pt.y.clamp(i16::MIN as i32, i16::MAX as i32) as i16,
        );
        let v_delta = dy_ticks
            .saturating_mul(WHEEL_DELTA)
            .clamp(i16::MIN as i32, i16::MAX as i32);
        let h_delta = dx_ticks
            .saturating_mul(WHEEL_DELTA)
            .clamp(i16::MIN as i32, i16::MAX as i32);
        if v_delta != 0 {
            let wparam = (((v_delta as i16) as u16) as usize) << 16;
            if unsafe { PostMessageW(target, WM_MOUSEWHEEL, wparam, lparam) == 0 } {
                return Err(ToolError::Execution(
                    "PostMessageW failed while posting background vertical scroll".into(),
                ));
            }
        }
        if h_delta != 0 {
            let wparam = (((h_delta as i16) as u16) as usize) << 16;
            if unsafe { PostMessageW(target, WM_MOUSEHWHEEL, wparam, lparam) == 0 } {
                return Err(ToolError::Execution(
                    "PostMessageW failed while posting background horizontal scroll".into(),
                ));
            }
        }
        Ok(())
    }
}
