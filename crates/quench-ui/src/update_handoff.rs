//! An update downloaded in the background is never consent to exit or to install.
//! This process-local slot is populated only by the explicit, idle confirmation;
//! nothing survives a crash, “Later”, or an ordinary application restart.
use crate::Locale;
use quench_core::DownloadedUpdate;
use std::{path::Path, sync::Mutex};

pub(crate) fn needs_exit(path: &Path, windows: bool) -> bool {
    windows
        && path
            .extension()
            .and_then(|s| s.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("exe") || ext.eq_ignore_ascii_case("msi"))
}

#[derive(Default)]
struct InstallSlot(Mutex<Option<(DownloadedUpdate, Locale)>>);
impl InstallSlot {
    fn confirm(
        &self,
        answer: Option<usize>,
        busy: bool,
        update: DownloadedUpdate,
        locale: Locale,
    ) -> bool {
        if answer != Some(1) || busy {
            return false;
        }
        let Ok(mut slot) = self.0.lock() else {
            return false;
        };
        if slot.is_some() {
            return false;
        }
        *slot = Some((update, locale));
        true
    }
    fn take(&self) -> Option<(DownloadedUpdate, Locale)> {
        self.0.lock().ok()?.take()
    }
}
static INSTALL_ON_THIS_EXIT: InstallSlot = InstallSlot(Mutex::new(None));

pub(crate) fn confirm(
    answer: Option<usize>,
    busy: bool,
    update: DownloadedUpdate,
    locale: Locale,
) -> bool {
    INSTALL_ON_THIS_EXIT.confirm(answer, busy, update, locale)
}
/// Consume a confirmed installation exactly once, after the normal workbench teardown.
pub fn take_confirmed() -> Option<(DownloadedUpdate, Locale)> {
    INSTALL_ON_THIS_EXIT.take()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_an_explicit_idle_answer_arms_one_exit() {
        let slot = InstallSlot::default();
        let pkg = DownloadedUpdate {
            file_path: "test.msi".into(),
            sha256: "00".repeat(32),
            bytes: 3,
        };
        for (answer, busy) in [(None, false), (Some(0), false), (Some(1), true)] {
            assert!(!slot.confirm(answer, busy, pkg.clone(), Locale::ZhCn));
            assert!(slot.take().is_none());
        }
        assert!(slot.confirm(Some(1), false, pkg.clone(), Locale::ZhCn));
        assert!(!slot.confirm(Some(1), false, pkg.clone(), Locale::ZhCn));
        assert_eq!(slot.take(), Some((pkg, Locale::ZhCn)));
        assert!(slot.take().is_none());
    }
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
