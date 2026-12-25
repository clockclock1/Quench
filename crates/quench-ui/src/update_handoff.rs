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

#[cfg(any(windows, test))]
pub(crate) mod attempt {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    use std::time::{Duration, Instant};

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(crate) enum Phase {
        Verify,
        Idle,
        Setup,
        Save,
    }
    impl Phase {
        pub fn budget(self) -> Duration {
            match self {
                Self::Verify => Duration::from_secs(120),
                // A queued update must never discard an unsent draft to meet a deadline.
                Self::Idle => Duration::from_secs(600),
                // Includes process creation and UAC in addition to the core READY handshake.
                Self::Setup => Duration::from_secs(75),
                Self::Save => Duration::from_secs(12),
            }
        }
    }
    /// One explicit authorization. The worker never owns this handle, only a cancellation
    /// flag. Dropping it invalidates late completions even when blocking OS work is in flight.
    pub(crate) struct Attempt {
        flag: Arc<AtomicBool>,
        forced: Arc<AtomicBool>,
        pub phase: Phase,
        since: Instant,
    }
    impl Attempt {
        pub fn new(now: Instant) -> Self {
            Self {
                flag: Arc::new(AtomicBool::new(false)),
                forced: Arc::new(AtomicBool::new(false)),
                phase: Phase::Verify,
                since: now,
            }
        }
        pub fn force(&self) {
            self.forced.store(true, Ordering::Release);
        }
        pub fn is_forced(&self) -> bool {
            self.forced.load(Ordering::Acquire)
        }
        pub fn flag(&self) -> Arc<AtomicBool> {
            self.flag.clone()
        }
        pub fn elapsed(&self, now: Instant) -> Duration {
            now.saturating_duration_since(self.since)
        }
        pub fn expired(&self, now: Instant) -> bool {
            self.elapsed(now) >= self.phase.budget()
        }
        pub fn accepts(&self, flag: &Arc<AtomicBool>, phase: Phase, now: Instant) -> bool {
            Arc::ptr_eq(&self.flag, flag)
                && !flag.load(Ordering::Acquire)
                && self.phase == phase
                && !self.expired(now)
        }
        pub fn advance(
            &mut self,
            flag: &Arc<AtomicBool>,
            from: Phase,
            to: Phase,
            now: Instant,
        ) -> bool {
            if !self.accepts(flag, from, now)
                || !matches!(
                    (from, to),
                    (Phase::Verify, Phase::Idle)
                        | (Phase::Idle, Phase::Setup)
                        | (Phase::Setup, Phase::Save)
                )
            {
                return false;
            }
            self.phase = to;
            self.since = now;
            true
        }
    }
    impl Drop for Attempt {
        fn drop(&mut self) {
            self.flag.store(true, Ordering::Release);
        }
    }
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
    #[test]
    fn cancelled_expired_and_superseded_setup_cannot_authorize_or_reset_deadlines() {
        use super::attempt::{Attempt, Phase};
        use std::sync::atomic::Ordering;
        use std::time::{Duration, Instant};
        let t = Instant::now();
        let mut a = Attempt::new(t);
        let old = a.flag();
        assert!(a.advance(&old, Phase::Verify, Phase::Idle, t));
        assert!(!a.advance(&old, Phase::Idle, Phase::Idle, t + Duration::from_secs(2)));
        assert!(!a.advance(&old, Phase::Idle, Phase::Setup, t + Phase::Idle.budget()));
        drop(a);
        assert!(old.load(Ordering::Acquire));
        let mut retry = Attempt::new(t);
        let fresh = retry.flag();
        assert!(!retry.advance(&old, Phase::Verify, Phase::Idle, t));
        assert!(retry.advance(&fresh, Phase::Verify, Phase::Idle, t));
        assert!(retry.advance(&fresh, Phase::Idle, Phase::Setup, t));
        assert!(retry.accepts(&fresh, Phase::Setup, t));
        assert!(!retry.accepts(&fresh, Phase::Setup, t + Phase::Setup.budget()));
        assert!(retry.advance(&fresh, Phase::Setup, Phase::Save, t));
        assert!(retry.accepts(&fresh, Phase::Save, t));
        assert!(!retry.accepts(&fresh, Phase::Save, t + Phase::Save.budget()));
        assert!(!retry.is_forced());
        retry.force();
        assert!(retry.is_forced());
        drop(retry);
        assert!(fresh.load(Ordering::Acquire));
    }
}
