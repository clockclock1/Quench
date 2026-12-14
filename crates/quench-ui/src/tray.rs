//! Native desktop host integration: persistent system tray icon, taskbar unread/attention
//! flash, system keep-awake while agents run, and single-instance mutex per data directory.
//!
//! Uses direct Windows Win32 FFI (`shell32`, `user32`, `kernel32`) with zero extra crates,
//! and degrades cleanly to no-op stubs on non-Windows targets so cross-platform CI stays green.

use std::path::Path;

/// Prevents the OS from sleeping while an agent turn or scheduled task is running.
///
/// Pass `true` when entering an active busy state, `false` when returning to idle.
pub fn set_keep_awake(active: bool) {
    #[cfg(windows)]
    {
        const ES_CONTINUOUS: u32 = 0x8000_0000;
        const ES_SYSTEM_REQUIRED: u32 = 0x0000_0001;
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn SetThreadExecutionState(es_flags: u32) -> u32;
        }
        let flags = if active {
            ES_CONTINUOUS | ES_SYSTEM_REQUIRED
        } else {
            ES_CONTINUOUS
        };
        unsafe {
            let _ = SetThreadExecutionState(flags);
        }
    }
    #[cfg(not(windows))]
    {
        let _ = active;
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

    pub fn build_data(hwnd: isize, uid: u32, tooltip: &str) -> NotifyIconDataW {
        let mut tip = [0u16; 128];
        for (idx, unit) in OsStr::new(tooltip).encode_wide().take(127).enumerate() {
            tip[idx] = unit;
        }
        let h_icon = unsafe { LoadIconW(0, IDI_APPLICATION as *const u16) };
        NotifyIconDataW {
            cb_size: std::mem::size_of::<NotifyIconDataW>() as u32,
            hwnd,
            u_id: uid,
            u_flags: NIF_ICON | NIF_TIP,
            u_callback_message: 0,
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
            let ok = unsafe { win_tray::Shell_NotifyIconW(win_tray::NIM_ADD, &data) } != 0;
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
            let data = win_tray::build_data(self.hwnd, self.uid, "");
            unsafe {
                let _ = win_tray::Shell_NotifyIconW(win_tray::NIM_DELETE, &data);
            }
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
    fn keep_awake_and_zero_hwnd_tray_are_safe() {
        set_keep_awake(false);
        flash_taskbar_unread(0);
        let tray = PersistentTrayIcon::attach(0, "Quench");
        assert!(!tray.is_active());
    }
}
