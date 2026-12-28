//! Native desktop host integration: persistent system tray icon, taskbar unread/attention
//! flash, system keep-awake while agents run, and single-instance mutex per data directory.
//!
//! Uses direct Windows Win32 FFI (`shell32`, `user32`, `comctl32`, `kernel32`) with zero extra crates,
//! and degrades cleanly to no-op stubs on non-Windows targets so cross-platform CI stays green.

use std::path::Path;

/// Prevents the OS from sleeping while an agent turn or scheduled task is running.
///
/// Pass `true` when entering an active busy state, `false` when returning to idle.
pub fn set_keep_awake(active: bool) {
    set_idle_blockers(active, false);
}

#[cfg(any(windows, test))]
fn idle_blocker_flags(system: bool, display: bool) -> u32 {
    const ES_CONTINUOUS: u32 = 0x8000_0000;
    const ES_SYSTEM_REQUIRED: u32 = 0x0000_0001;
    const ES_DISPLAY_REQUIRED: u32 = 0x0000_0002;
    (ES_CONTINUOUS)
        | (if system { ES_SYSTEM_REQUIRED } else { 0 })
        | (if display { ES_DISPLAY_REQUIRED } else { 0 })
}

/// Updates both independent Windows idle blockers on the UI thread.
/// Turning either blocker off does not clear the other.
pub fn set_idle_blockers(system: bool, display: bool) {
    #[cfg(windows)]
    {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn SetThreadExecutionState(es_flags: u32) -> u32;
        }
        unsafe {
            let _ = SetThreadExecutionState(idle_blocker_flags(system, display));
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (system, display);
    }
}

/// Flashes the Windows taskbar button cleanly to signal an unread approval or completion.
pub fn flash_taskbar_unread(hwnd: isize) {
    #[cfg(windows)]
    {
        if hwnd == 0 {
            return;
        }
        const FLASHW_TRAY: u32 = 0x0000_0002;
        const FLASHW_TIMERNOFG: u32 = 0x0000_000C;
        #[repr(C)]
        struct FlashWInfo {
            cb_size: u32,
            hwnd: isize,
            dw_flags: u32,
            u_count: u32,
            dw_timeout: u32,
        }
        #[link(name = "user32")]
        unsafe extern "system" {
            fn FlashWindowEx(pfwi: *const FlashWInfo) -> i32;
        }
        let info = FlashWInfo {
            cb_size: std::mem::size_of::<FlashWInfo>() as u32,
            hwnd,
            dw_flags: FLASHW_TRAY | FLASHW_TIMERNOFG,
            u_count: 3,
            dw_timeout: 0,
        };
        unsafe {
            let _ = FlashWindowEx(&info);
        }
    }
    #[cfg(not(windows))]
    {
        let _ = hwnd;
    }
}

/// Persistent native system tray icon handle; automatically removed on `Drop`.
pub struct PersistentTrayIcon {
    #[cfg(windows)]
    hwnd: isize,
    #[cfg(windows)]
    uid: u32,
    active: bool,
}

#[cfg(windows)]
mod win_tray {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;

    pub const NIM_ADD: u32 = 0x0000_0000;
    pub const NIM_MODIFY: u32 = 0x0000_0001;
    pub const NIM_DELETE: u32 = 0x0000_0002;
    pub const NIF_ICON: u32 = 0x0000_0002;
    pub const NIF_TIP: u32 = 0x0000_0004;
    const NIF_MESSAGE: u32 = 1;
    const WM_TRAY: u32 = 0x8000 + 0x515;
    const WM_TRAY_QUIT: u32 = 0x8000 + 0x516;
    const WM_CLOSE: u32 = 0x10;
    const WM_NCDESTROY: u32 = 0x82;
    const WM_LBUTTONUP: isize = 0x202;
    const WM_LBUTTONDBLCLK: isize = 0x203;
    const WM_RBUTTONUP: isize = 0x205;
    const SW_HIDE: i32 = 0;
    const SW_SHOW: i32 = 5;
    const SW_RESTORE: i32 = 9;
    static TRAY_LOCALE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
    type Subclass = unsafe extern "system" fn(isize, u32, usize, isize, usize, usize) -> isize;

    #[link(name = "comctl32")]
    unsafe extern "system" {
        fn SetWindowSubclass(hwnd: isize, proc: Subclass, id: usize, data: usize) -> i32;
        fn RemoveWindowSubclass(hwnd: isize, proc: Subclass, id: usize) -> i32;
        fn DefSubclassProc(hwnd: isize, msg: u32, w: usize, l: isize) -> isize;
    }
    #[link(name = "user32")]
    unsafe extern "system" {
        fn ShowWindow(hwnd: isize, cmd: i32) -> i32;
        fn IsWindowVisible(hwnd: isize) -> i32;
        fn IsIconic(hwnd: isize) -> i32;
        fn SetForegroundWindow(hwnd: isize) -> i32;
        fn PostMessageW(hwnd: isize, msg: u32, w: usize, l: isize) -> i32;
        fn CreatePopupMenu() -> isize;
        fn AppendMenuW(menu: isize, flags: u32, id: usize, label: *const u16) -> i32;
        fn TrackPopupMenu(
            menu: isize,
            flags: u32,
            x: i32,
            y: i32,
            reserved: i32,
            hwnd: isize,
            rect: *const std::ffi::c_void,
        ) -> i32;
        fn GetCursorPos(pt: *mut [i32; 2]) -> i32;
        fn DestroyMenu(menu: isize) -> i32;
        fn RegisterWindowMessageW(name: *const u16) -> u32;
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(Some(0)).collect()
    }
    fn taskbar_created() -> u32 {
        static MSG: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
        *MSG.get_or_init(|| unsafe { RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()) })
    }
    pub fn install(hwnd: isize, uid: u32, enabled: bool) -> bool {
        // Each window owns its setting. No Rust pointers live in the native callback.
        unsafe { SetWindowSubclass(hwnd, callback, uid as usize, usize::from(enabled)) != 0 }
    }
    pub fn detach(hwnd: isize, uid: u32) {
        unsafe {
            RemoveWindowSubclass(hwnd, callback, uid as usize);
        }
    }
    pub fn remove_icon(hwnd: isize, uid: u32) {
        let data = build_data(hwnd, uid, "");
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &data);
        }
    }
    pub fn post_close(hwnd: isize) -> bool {
        unsafe { PostMessageW(hwnd, WM_CLOSE, 0, 0) != 0 }
    }
    pub fn set_locale(locale: crate::i18n::Locale) {
        TRAY_LOCALE.store(locale as u8, std::sync::atomic::Ordering::Relaxed);
    }
    fn current_locale() -> crate::i18n::Locale {
        let idx = TRAY_LOCALE.load(std::sync::atomic::Ordering::Relaxed) as usize;
        crate::i18n::ALL_LOCALES
            .get(idx)
            .copied()
            .unwrap_or(crate::i18n::Locale::En)
    }
    fn hide(hwnd: isize) {
        unsafe {
            ShowWindow(hwnd, SW_HIDE);
        }
    }
    pub fn restore_if_hidden(hwnd: isize) {
        if unsafe { IsWindowVisible(hwnd) } == 0 {
            restore(hwnd);
        }
    }
    fn restore(hwnd: isize) {
        unsafe {
            // Preserve maximized windows when unhiding from tray; only restore minimized ones.
            let cmd = if IsIconic(hwnd) != 0 {
                SW_RESTORE
            } else {
                SW_SHOW
            };
            ShowWindow(hwnd, cmd);
            if IsWindowVisible(hwnd) != 0 {
                SetForegroundWindow(hwnd);
            }
        }
    }
    fn menu(hwnd: isize, id: usize) {
        let locale = current_locale();
        let show_label = crate::i18n::t(locale, crate::i18n::TextKey::TrayShowQuench);
        let quit_label = crate::i18n::t(locale, crate::i18n::TextKey::TrayQuit);
        unsafe {
            let mut pt = [0; 2];
            if GetCursorPos(&mut pt) == 0 {
                return;
            }
            let menu = CreatePopupMenu();
            if menu == 0 {
                return;
            }
            AppendMenuW(menu, 0, 1, wide(show_label).as_ptr());
            AppendMenuW(menu, 0, 2, wide(quit_label).as_ptr());
            SetForegroundWindow(hwnd);
            let choice = TrackPopupMenu(menu, 0x102, pt[0], pt[1], 0, hwnd, std::ptr::null());
            DestroyMenu(menu);
            PostMessageW(hwnd, 0, 0, 0);
            match choice {
                1 => restore(hwnd),
                2 => {
                    PostMessageW(hwnd, WM_TRAY_QUIT, id, 0);
                }
                _ => {}
            }
        }
    }
    unsafe extern "system" fn callback(
        hwnd: isize,
        msg: u32,
        w: usize,
        l: isize,
        id: usize,
        enabled: usize,
    ) -> isize {
        match msg {
            WM_CLOSE if enabled != 0 => {
                hide(hwnd);
                return 0;
            }
            WM_TRAY if w == id => {
                match l {
                    WM_LBUTTONUP | WM_LBUTTONDBLCLK => restore(hwnd),
                    WM_RBUTTONUP => menu(hwnd, id),
                    _ => {}
                }
                return 0;
            }
            WM_TRAY_QUIT if w == id => {
                // Skip only our hide-to-tray handler. If close is vetoed, keep the icon.
                return unsafe { DefSubclassProc(hwnd, WM_CLOSE, 0, 0) };
            }
            WM_NCDESTROY => {
                // Notify Explorer while the icon's owner HWND is still valid.
                remove_icon(hwnd, id as u32);
                detach(hwnd, id as u32);
            }
            _ if msg != 0 && msg == taskbar_created() => {
                let data = build_data(hwnd, id as u32, "Quench");
                if unsafe { Shell_NotifyIconW(NIM_ADD, &data) } == 0 {
                    detach(hwnd, id as u32);
                    restore(hwnd);
                }
            }
            _ => {}
        }
        unsafe { DefSubclassProc(hwnd, msg, w, l) }
    }
    // A child of a message-only parent can change its WS_VISIBLE flag without
    // ever appearing on the user's desktop or receiving foreground focus.
    #[test]
    fn close_restore_and_exit_use_real_window_messages() {
        #[link(name = "user32")]
        unsafe extern "system" {
            fn CreateWindowExW(
                ex: u32,
                class: *const u16,
                name: *const u16,
                style: u32,
                x: i32,
                y: i32,
                width: i32,
                height: i32,
                parent: isize,
                menu: isize,
                instance: isize,
                param: *const std::ffi::c_void,
            ) -> isize;
            fn SendMessageW(hwnd: isize, msg: u32, w: usize, l: isize) -> isize;
            fn IsWindow(hwnd: isize) -> i32;
            fn GetWindowLongW(hwnd: isize, index: i32) -> i32;
            fn DestroyWindow(hwnd: isize) -> i32;
        }
        // Stand in for GPUI's WM_CLOSE veto underneath the actual tray subclass.
        unsafe extern "system" fn veto(
            hwnd: isize,
            msg: u32,
            w: usize,
            l: isize,
            _: usize,
            _: usize,
        ) -> isize {
            if msg == WM_CLOSE {
                return 0;
            }
            unsafe { DefSubclassProc(hwnd, msg, w, l) }
        }
        const WS_VISIBLE: i32 = 0x10000000;
        const WS_CHILD: u32 = 0x40000000;
        unsafe {
            let hidden = CreateWindowExW(
                0,
                wide("STATIC").as_ptr(),
                std::ptr::null(),
                0,
                0,
                0,
                1,
                1,
                -3,
                0,
                0,
                std::ptr::null(),
            );
            assert_ne!(hidden, 0);
            let hwnd = CreateWindowExW(
                0,
                wide("STATIC").as_ptr(),
                std::ptr::null(),
                WS_CHILD | WS_VISIBLE as u32,
                0,
                0,
                1,
                1,
                hidden,
                0,
                0,
                std::ptr::null(),
            );
            assert_ne!(hwnd, 0);
            assert_ne!(SetWindowSubclass(hwnd, veto, 8, 0), 0);
            assert!(install(hwnd, 7, true));
            SendMessageW(hwnd, WM_CLOSE, 0, 0);
            assert_ne!(IsWindow(hwnd), 0);
            assert_eq!(GetWindowLongW(hwnd, -16) & WS_VISIBLE, 0);
            SendMessageW(hwnd, WM_TRAY_QUIT, 7, 0);
            assert_ne!(
                IsWindow(hwnd),
                0,
                "a vetoed tray quit must keep the window and icon"
            );
            SendMessageW(hwnd, WM_TRAY, 7, WM_LBUTTONUP);
            assert_ne!(GetWindowLongW(hwnd, -16) & WS_VISIBLE, 0);
            assert!(install(hwnd, 7, false));
            SendMessageW(hwnd, WM_CLOSE, 0, 0);
            assert_ne!(IsWindow(hwnd), 0, "normal close must observe the same veto");
            assert_ne!(RemoveWindowSubclass(hwnd, veto, 8), 0);
            SendMessageW(hwnd, WM_TRAY_QUIT, 7, 0);
            assert_eq!(IsWindow(hwnd), 0);
            DestroyWindow(hidden);
        }
    }

    const IDI_APPLICATION: usize = 32512;

    #[repr(C)]
    pub struct NotifyIconDataW {
        pub cb_size: u32,
        pub hwnd: isize,
        pub u_id: u32,
        pub u_flags: u32,
        pub u_callback_message: u32,
        pub h_icon: isize,
        pub sz_tip: [u16; 128],
        pub dw_state: u32,
        pub dw_state_mask: u32,
        pub sz_info: [u16; 256],
        pub u_timeout_or_version: u32,
        pub sz_info_title: [u16; 64],
        pub dw_info_flags: u32,
    }

    #[link(name = "shell32")]
    unsafe extern "system" {
        pub fn Shell_NotifyIconW(dw_message: u32, lp_data: *const NotifyIconDataW) -> i32;
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        pub fn LoadIconW(h_instance: isize, lp_icon_name: *const u16) -> isize;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetModuleHandleW(name: *const u16) -> isize;
    }

    pub fn build_data(hwnd: isize, uid: u32, tooltip: &str) -> NotifyIconDataW {
        let mut tip = [0u16; 128];
        for (idx, unit) in OsStr::new(tooltip).encode_wide().take(127).enumerate() {
            tip[idx] = unit;
        }
        // Match the executable icon used by Explorer, shortcuts, and the GPUI window.
        // LoadIconW returns a shared system-owned handle; do not destroy it.
        let h_icon = unsafe {
            let module = GetModuleHandleW(std::ptr::null());
            // MAKEINTRESOURCEW(1): this pointer-shaped resource identifier is never dereferenced.
            let icon = LoadIconW(module, std::ptr::without_provenance(1));
            if icon == 0 {
                LoadIconW(0, IDI_APPLICATION as *const u16)
            } else {
                icon
            }
        };
        NotifyIconDataW {
            cb_size: std::mem::size_of::<NotifyIconDataW>() as u32,
            hwnd,
            u_id: uid,
            u_flags: NIF_ICON | NIF_TIP | NIF_MESSAGE,
            u_callback_message: WM_TRAY,
            h_icon,
            sz_tip: tip,
            dw_state: 0,
            dw_state_mask: 0,
            sz_info: [0u16; 256],
            u_timeout_or_version: 0,
            sz_info_title: [0u16; 64],
            dw_info_flags: 0,
        }
    }
}

impl PersistentTrayIcon {
    /// Registers a persistent system tray icon bound to `hwnd` with initial `tooltip`.
    pub fn attach(hwnd: isize, tooltip: &str) -> Self {
        #[cfg(windows)]
        {
            if hwnd == 0 {
                return Self {
                    hwnd: 0,
                    uid: 1,
                    active: false,
                };
            }
            let uid = 0x5155_454E; // "QUEN"
            let data = win_tray::build_data(hwnd, uid, tooltip);
            let ok = win_tray::install(hwnd, uid, false)
                && unsafe { win_tray::Shell_NotifyIconW(win_tray::NIM_ADD, &data) } != 0;
            if !ok {
                win_tray::detach(hwnd, uid);
            }
            Self {
                hwnd,
                uid,
                active: ok,
            }
        }
        #[cfg(not(windows))]
        {
            let _ = (hwnd, tooltip);
            Self { active: false }
        }
    }

    /// Updates the hover tooltip shown on the persistent system tray icon.
    pub fn update_tooltip(&self, tooltip: &str) {
        if !self.active {
            return;
        }
        #[cfg(windows)]
        {
            let data = win_tray::build_data(self.hwnd, self.uid, tooltip);
            unsafe {
                let _ = win_tray::Shell_NotifyIconW(win_tray::NIM_MODIFY, &data);
            }
        }
        #[cfg(not(windows))]
        {
            let _ = tooltip;
        }
    }

    /// Enable hiding only when a working notification icon can restore this window.
    pub fn set_close_to_tray(&self, enabled: bool) {
        #[cfg(windows)]
        if self.active {
            win_tray::install(self.hwnd, self.uid, enabled);
        }
        #[cfg(not(windows))]
        let _ = enabled;
    }

    /// Updates the language used by the native tray context menu.
    pub fn set_locale(&self, locale: crate::i18n::Locale) {
        #[cfg(windows)]
        if self.active {
            win_tray::set_locale(locale);
        }
        #[cfg(not(windows))]
        let _ = locale;
    }

    /// A quit from a hidden tray icon must not leave its confirmation on a hidden owner.
    pub(crate) fn show_for_exit_prompt(&self) {
        #[cfg(windows)]
        if self.active {
            win_tray::restore_if_hidden(self.hwnd);
        }
    }

    /// Route a custom title bar close through the same native handler as Alt+F4.
    pub fn request_close(&self) -> bool {
        #[cfg(windows)]
        if self.active {
            return win_tray::post_close(self.hwnd);
        }
        false
    }

    /// Whether the native tray icon is currently registered.
    pub fn is_active(&self) -> bool {
        self.active
    }
}

impl Drop for PersistentTrayIcon {
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        #[cfg(windows)]
        {
            win_tray::remove_icon(self.hwnd, self.uid);
            win_tray::detach(self.hwnd, self.uid);
        }
        self.active = false;
    }
}

/// Computes a deterministic per-data-directory OS mutex/lock name for single-instance enforcement.
pub fn single_instance_lock_name(data_root: &Path) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in data_root.to_string_lossy().as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("Local\\QuenchSingleInstance-{hash:016x}")
}

/// Path to the transient single-instance handoff file used when Explorer opens a folder in Quench.
pub fn open_folder_request_path(data_root: &Path) -> std::path::PathBuf {
    data_root.join("open-folder-request.txt")
}

/// Normalizes a folder path passed on the command line (including Windows Explorer's `"%V"` quirk
/// where a drive root like `"D:\"` escapes the trailing quote and arrives as `D:"`).
pub fn normalize_startup_folder_arg(raw: &std::ffi::OsStr) -> Option<std::path::PathBuf> {
    let s = raw.to_str()?;
    let trimmed = s.trim();
    if trimmed.is_empty() || trimmed.starts_with("--") {
        return None;
    }
    let cleaned = if let Some(prefix) = trimmed.strip_suffix('"') {
        let bytes = prefix.as_bytes();
        if bytes.len() == 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
            format!("{prefix}\\")
        } else {
            prefix.trim_matches('"').to_string()
        }
    } else {
        trimmed.trim_matches('"').to_string()
    };
    if cleaned.is_empty() {
        return None;
    }
    let path = std::path::PathBuf::from(cleaned);
    if !path.is_dir() {
        return None;
    }
    match std::fs::canonicalize(&path) {
        Ok(canon) => {
            #[cfg(windows)]
            {
                if let Some(stripped) = canon
                    .to_str()
                    .and_then(|s| s.strip_prefix(r"\\?\"))
                    .filter(|s| !s.is_empty())
                {
                    return Some(std::path::PathBuf::from(stripped));
                }
            }
            Some(canon)
        }
        Err(_) => Some(path),
    }
}

/// Parses `--open-folder <dir>` or a bare positional `<dir>` from command-line arguments.
pub fn parse_startup_folder_args(
    args: impl IntoIterator<Item = std::ffi::OsString>,
) -> Option<std::path::PathBuf> {
    let mut iter = args.into_iter().skip(1);
    while let Some(arg) = iter.next() {
        if arg == "--open-folder" {
            return iter
                .next()
                .and_then(|next| normalize_startup_folder_arg(&next));
        }
        if let Some(rest) = arg.to_str().and_then(|s| s.strip_prefix("--open-folder=")) {
            return normalize_startup_folder_arg(std::ffi::OsStr::new(rest));
        }
        if let Some(dir) = normalize_startup_folder_arg(&arg) {
            return Some(dir);
        }
    }
    None
}

/// Atomically writes a folder-open handoff request for the owning Quench instance.
pub fn write_open_folder_request(data_root: &Path, folder: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(data_root)?;
    let target = open_folder_request_path(data_root);
    let tmp = data_root.join("open-folder-request.tmp");
    std::fs::write(&tmp, folder.to_string_lossy().as_bytes())?;
    let _ = std::fs::remove_file(&target);
    std::fs::rename(&tmp, &target)
}

/// Consumes and validates a pending folder-open handoff request, removing the file immediately.
pub fn consume_open_folder_request(data_root: &Path) -> Option<std::path::PathBuf> {
    let target = open_folder_request_path(data_root);
    let raw = std::fs::read_to_string(&target).ok()?;
    let _ = std::fs::remove_file(&target);
    normalize_startup_folder_arg(std::ffi::OsStr::new(raw.trim()))
}

/// Process-wide single-instance guard keyed by Quench's data directory.
pub struct SingleInstanceGuard {
    #[cfg(windows)]
    handle: isize,
    already_running: bool,
}

impl SingleInstanceGuard {
    /// Attempts to claim single-instance ownership for `data_root`.
    pub fn acquire(data_root: &Path) -> Self {
        #[cfg(windows)]
        {
            use std::ffi::OsStr;
            use std::os::windows::ffi::OsStrExt;
            const ERROR_ALREADY_EXISTS: u32 = 183;
            #[link(name = "kernel32")]
            unsafe extern "system" {
                fn CreateMutexW(
                    lp_mutex_attributes: *mut std::ffi::c_void,
                    b_initial_owner: i32,
                    lp_name: *const u16,
                ) -> isize;
                fn GetLastError() -> u32;
            }
            let name = single_instance_lock_name(data_root);
            let wide: Vec<u16> = OsStr::new(&name)
                .encode_wide()
                .chain(std::iter::once(0))
                .collect();
            let handle = unsafe { CreateMutexW(std::ptr::null_mut(), 1, wide.as_ptr()) };
            let already_running = unsafe { GetLastError() == ERROR_ALREADY_EXISTS };
            Self {
                handle,
                already_running,
            }
        }
        #[cfg(not(windows))]
        {
            let _ = data_root;
            Self {
                already_running: false,
            }
        }
    }

    /// Returns `true` if another Quench instance already owns this data directory.
    pub fn is_secondary_instance(&self) -> bool {
        self.already_running
    }

    /// Auto-cleanup may change the shared JSONL index. Require a held
    /// per-data-directory desktop lock; unsupported platforms only reuse.
    pub fn owns_data_directory(&self) -> bool {
        #[cfg(windows)]
        {
            self.handle != 0 && !self.already_running
        }
        #[cfg(not(windows))]
        {
            false
        }
    }
}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        #[cfg(windows)]
        if self.handle != 0 {
            #[link(name = "kernel32")]
            unsafe extern "system" {
                fn CloseHandle(h_object: isize) -> i32;
            }
            unsafe {
                let _ = CloseHandle(self.handle);
            }
            self.handle = 0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_instance_lock_name_is_deterministic_per_directory() {
        let a = single_instance_lock_name(Path::new("C:/Quench/data-a"));
        let b = single_instance_lock_name(Path::new("C:/Quench/data-b"));
        assert_eq!(a, single_instance_lock_name(Path::new("C:/Quench/data-a")));
        assert_ne!(a, b);
        assert!(a.starts_with("Local\\QuenchSingleInstance-"));
    }

    #[test]
    fn power_flags_are_independent() {
        assert_eq!(idle_blocker_flags(false, false), 0x8000_0000);
        assert_eq!(idle_blocker_flags(true, false), 0x8000_0001);
        assert_eq!(idle_blocker_flags(false, true), 0x8000_0002);
        assert_eq!(idle_blocker_flags(true, true), 0x8000_0003);
    }

    #[test]
    fn keep_awake_and_zero_hwnd_tray_are_safe() {
        set_keep_awake(false);
        flash_taskbar_unread(0);
        let tray = PersistentTrayIcon::attach(0, "Quench");
        assert!(!tray.is_active());
    }

    #[test]
    fn startup_folder_arg_and_handoff_file_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let expected = normalize_startup_folder_arg(dir.path().as_os_str()).unwrap();

        let positional = parse_startup_folder_args([
            std::ffi::OsString::from("quench-ui.exe"),
            dir.path().as_os_str().to_os_string(),
        ]);
        assert_eq!(positional, Some(expected.clone()));

        let flagged = parse_startup_folder_args([
            std::ffi::OsString::from("quench-ui.exe"),
            std::ffi::OsString::from("--open-folder"),
            dir.path().as_os_str().to_os_string(),
        ]);
        assert_eq!(flagged, Some(expected.clone()));

        let equals = parse_startup_folder_args([
            std::ffi::OsString::from("quench-ui.exe"),
            std::ffi::OsString::from(format!("--open-folder={}", dir.path().display())),
        ]);
        assert_eq!(equals, Some(expected.clone()));

        assert!(
            parse_startup_folder_args([
                std::ffi::OsString::from("quench-ui.exe"),
                std::ffi::OsString::from("--unknown-flag"),
                dir.path().join("does-not-exist").into_os_string(),
            ])
            .is_none()
        );

        #[cfg(windows)]
        {
            let root = normalize_startup_folder_arg(std::ffi::OsStr::new("D:\""));
            if Path::new("D:\\").is_dir() {
                assert!(root.is_some());
            }
        }

        write_open_folder_request(data.path(), &expected).unwrap();
        assert_eq!(consume_open_folder_request(data.path()), Some(expected));
        assert_eq!(consume_open_folder_request(data.path()), None);
    }
}
