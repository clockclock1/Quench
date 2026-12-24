//! Installer asset recognition. Explicit update consent and the readiness handshake
//! are owned by the workbench; download alone never requests shutdown.
use std::path::Path;

pub(crate) fn needs_exit(path: &Path, windows: bool) -> bool {
    windows
        && path
            .extension()
            .and_then(|s| s.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("exe") || ext.eq_ignore_ascii_case("msi"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn archives_and_non_windows_downloads_do_not_trigger_exit() {
        for file in ["test.exe", "file.MSI"] {
            assert!(needs_exit(Path::new(file), true));
            assert!(!needs_exit(Path::new(file), false));
        }
        for file in ["test.exe.zip", "package.dmg", "package"] {
            assert!(!needs_exit(Path::new(file), true));
        }
    }
}
