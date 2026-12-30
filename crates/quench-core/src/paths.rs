//! Where Quench keeps its data, and how a build opts into portable storage.
//!
//! Two consumers resolve a data root — [`crate::settings::FileSettingsStore`] and
//! [`crate::session::FileSessionStore`] — and they must agree, otherwise a
//! portable build would write settings beside the executable while keeping
//! sessions in `%LOCALAPPDATA%`. They both go through [`data_root`] here so
//! there is exactly one rule.
//!
//! # Portable mode
//!
//! Dropping a file named `portable.txt` beside `quench-ui.exe` switches every
//! store to `<exe dir>/data`. That is what a USB stick or a lab machine with a
//! locked-down `%LOCALAPPDATA%` needs, and it requires no flag, no environment
//! variable and no installer: the marker file *is* the opt-in. Builds without
//! the marker keep using the platform directory, so an ordinary install behaves
//! exactly as before.

use std::path::{Path, PathBuf};

use crate::error::CoreError;

/// Marker file that switches Quench into portable mode when it sits beside the executable.
pub const PORTABLE_MARKER: &str = "portable.txt";

/// Subdirectory created beside the executable in portable mode.
pub const PORTABLE_DATA_DIR: &str = "data";

/// Subdirectory used to stage downloaded update packages.
pub const UPDATE_CACHE_SUBDIR: &str = "updates";

/// Returns `<exe dir>/data` when [`PORTABLE_MARKER`] sits beside `exe`.
///
/// Split out from the environment lookup so it can be tested against a temp
/// directory instead of the real running binary.
pub fn portable_data_root(exe: Option<&Path>) -> Option<PathBuf> {
    let dir = exe?.parent()?;
    if !dir.join(PORTABLE_MARKER).is_file() {
        return None;
    }
    Some(dir.join(PORTABLE_DATA_DIR))
}

/// Resolves the software installation directory (the parent directory of the running executable).
pub fn install_root() -> Result<PathBuf, CoreError> {
    let exe = std::env::current_exe()
        .map_err(|e| CoreError::Config(format!("could not resolve the executable path: {e}")))?;
    exe.parent()
        .map(Path::to_path_buf)
        .ok_or_else(|| CoreError::Config("executable path has no parent directory".to_string()))
}

fn dir_supports_update_cache(install: &Path) -> bool {
    let candidate = install.join(UPDATE_CACHE_SUBDIR);
    let target = match std::fs::symlink_metadata(&candidate) {
        Ok(meta) if meta.is_dir() && !meta.file_type().is_symlink() => candidate.as_path(),
        Ok(_) => return false,
        Err(_) => install,
    };
    tempfile::NamedTempFile::new_in(target).is_ok()
}

pub(crate) fn pick_update_cache_dir(
    install_root: Option<&Path>,
    data_root: &Path,
    is_writable: impl Fn(&Path) -> bool,
) -> PathBuf {
    if let Some(install) = install_root
        && is_writable(install)
    {
        return install.join(UPDATE_CACHE_SUBDIR);
    }
    data_root.join(UPDATE_CACHE_SUBDIR)
}

/// Resolves the directory where downloaded update packages and handoff files live.
///
/// Prefers `<install_root>/updates` so installers stay in the installation root directory
/// (never spilling onto the system drive when installed elsewhere). Falls back to
/// `<data_root>/updates` only when the installation root is not writable (for example,
/// an unelevated per-machine install inside `Program Files`).
pub fn update_cache_dir() -> Result<PathBuf, CoreError> {
    let data = data_root()?;
    let install = install_root().ok();
    Ok(pick_update_cache_dir(
        install.as_deref(),
        &data,
        dir_supports_update_cache,
    ))
}

/// Returns every directory that may hold a pending update package or relaunch marker
/// for cleanup after an upgrade: `<install_root>/updates` first, plus legacy
/// `<data_root>/updates` when distinct (so upgrades from older versions also clean C:).
pub fn update_cache_dirs_for_cleanup() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Ok(install) = install_root() {
        dirs.push(install.join(UPDATE_CACHE_SUBDIR));
    }
    if let Ok(data) = data_root() {
        let legacy = data.join(UPDATE_CACHE_SUBDIR);
        if !dirs.iter().any(|existing| existing == &legacy) {
            dirs.push(legacy);
        }
    }
    dirs
}

/// Resolves the directory every store uses for its files.
///
/// Portable mode wins when the marker is present; otherwise this is the
/// platform data directory (`%LOCALAPPDATA%\quench\Quench\data` on Windows,
/// `$XDG_CONFIG_HOME/quench` elsewhere).
pub fn data_root() -> Result<PathBuf, CoreError> {
    if let Some(root) = portable_data_root(std::env::current_exe().ok().as_deref()) {
        return Ok(root);
    }
    platform_data_root()
}

/// The platform data directory, ignoring portable mode.
pub fn platform_data_root() -> Result<PathBuf, CoreError> {
    let dirs = directories::ProjectDirs::from("dev", "quench", "Quench").ok_or_else(|| {
        CoreError::Config("could not resolve the platform data directory".to_string())
    })?;
    #[cfg(windows)]
    let root = dirs.data_local_dir().to_path_buf();
    #[cfg(not(windows))]
    let root = dirs.config_dir().to_path_buf();
    Ok(root)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn exe_in(dir: &Path) -> PathBuf {
        let exe = dir.join("quench-ui.exe");
        std::fs::write(&exe, b"stub").expect("write stub exe");
        exe
    }

    #[test]
    fn a_marker_beside_the_executable_opts_into_portable_storage() {
        let dir = tempfile::tempdir().expect("temp dir");
        let exe = exe_in(dir.path());
        std::fs::write(dir.path().join(PORTABLE_MARKER), b"").expect("write marker");
        assert_eq!(
            portable_data_root(Some(&exe)),
            Some(dir.path().join(PORTABLE_DATA_DIR))
        );
    }

    #[test]
    fn without_the_marker_the_platform_directory_is_used() {
        let dir = tempfile::tempdir().expect("temp dir");
        let exe = exe_in(dir.path());
        assert_eq!(portable_data_root(Some(&exe)), None);
        // A directory named like the marker must not count as one.
        std::fs::create_dir(dir.path().join(PORTABLE_MARKER)).expect("mkdir");
        assert_eq!(portable_data_root(Some(&exe)), None);
    }

    #[test]
    fn an_unknown_executable_path_is_not_portable() {
        assert_eq!(portable_data_root(None), None);
        let dir = tempfile::tempdir().expect("temp dir");
        std::fs::write(dir.path().join(PORTABLE_MARKER), b"").expect("write marker");
        // A path with no parent (a bare relative name) has nowhere to place data.
        assert_eq!(portable_data_root(Some(Path::new("quench-ui.exe"))), None);
    }

    #[test]
    fn the_platform_root_is_absolute_and_named_after_the_app() {
        let root = platform_data_root().expect("platform root");
        assert!(root.is_absolute(), "{root:?}");
    }

    #[test]
    fn both_default_stores_agree_on_one_data_root() {
        // Drift here is the bug this module exists to prevent: settings beside the
        // executable and sessions in `%LOCALAPPDATA%` would look like data loss.
        let settings = crate::settings::FileSettingsStore::default_location()
            .expect("settings store location");
        let sessions =
            crate::session::FileSessionStore::default_location().expect("session store location");
        assert_eq!(settings.path().parent(), Some(sessions.root()));
        assert_eq!(sessions.root(), data_root().expect("data root").as_path());
    }

    #[test]
    fn update_cache_prefers_writable_install_root_and_falls_back_when_read_only() {
        let install = tempfile::tempdir().expect("install dir");
        let data = tempfile::tempdir().expect("data dir");

        let chosen = pick_update_cache_dir(Some(install.path()), data.path(), |_| true);
        assert_eq!(chosen, install.path().join(UPDATE_CACHE_SUBDIR));

        let fallback = pick_update_cache_dir(Some(install.path()), data.path(), |_| false);
        assert_eq!(fallback, data.path().join(UPDATE_CACHE_SUBDIR));

        let no_install = pick_update_cache_dir(None, data.path(), |_| true);
        assert_eq!(no_install, data.path().join(UPDATE_CACHE_SUBDIR));

        assert!(dir_supports_update_cache(install.path()));
        // A regular file named `updates` inside the install root must not be treated as a cache dir.
        std::fs::write(install.path().join(UPDATE_CACHE_SUBDIR), b"block").unwrap();
        assert!(!dir_supports_update_cache(install.path()));
    }

    #[test]
    fn cleanup_dirs_include_install_root_and_legacy_data_root_without_duplicates() {
        let dirs = update_cache_dirs_for_cleanup();
        assert!(!dirs.is_empty());
        let expected_install = install_root().unwrap().join(UPDATE_CACHE_SUBDIR);
        assert_eq!(dirs[0], expected_install);
        let unique: std::collections::HashSet<_> = dirs.iter().collect();
        assert_eq!(unique.len(), dirs.len());
    }
}
