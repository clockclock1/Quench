//! Two-phase, process-local readiness protocol with the verified Setup process.
//! Until Commit is signalled, the helper cannot install, even if Quench exits.
use super::*;
use std::process::Child;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;
use windows_sys::Win32::{
    Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE},
    System::Threading::{CreateEventW, SetEvent, WaitForSingleObject},
};

// Own a non-inheritable kernel handle. A Windows kernel handle is process-wide,
// so storing the numeric value lets the owned lease move to the GUI thread.
struct Event(usize);
impl Event {
    fn create(name: &str) -> Result<Self, CoreError> {
        let wide: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
        let handle = unsafe { CreateEventW(std::ptr::null(), 1, 0, wide.as_ptr()) };
        if handle.is_null() {
            return Err(update_error(format!(
                "cannot create update event: {}",
                std::io::Error::last_os_error()
            )));
        }
        let event = Self(handle as usize);
        if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
            return Err(update_error("update event already exists"));
        }
        Ok(event)
    }
    fn handle(&self) -> HANDLE {
        self.0 as HANDLE
    }
    fn wait(&self, millis: u32) -> Result<bool, CoreError> {
        match unsafe { WaitForSingleObject(self.handle(), millis) } {
            0 => Ok(true),
            258 => Ok(false), // WAIT_TIMEOUT
            _ => Err(update_error(format!(
                "cannot wait for installer readiness: {}",
                std::io::Error::last_os_error()
            ))),
        }
    }
    fn signal(&self) -> Result<(), CoreError> {
        if unsafe { SetEvent(self.handle()) } == 0 {
            return Err(update_error(format!(
                "cannot authorize update: {}",
                std::io::Error::last_os_error()
            )));
        }
        Ok(())
    }
}
impl Drop for Event {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.handle());
        }
    }
}

// A cancelled legacy Setup may still be displaying UAC or waiting for COMMIT
// (it does not know about Abort). Track its actual non-inherited process handle,
// never a PID/name lookup. Keep the desktop usable, but reject overlapping
// launches rather than popping up a second installer on each click.
enum LaunchState {
    Idle,
    Starting,
    Finishing(Child),
}
static LAUNCH_STATE: Mutex<LaunchState> = Mutex::new(LaunchState::Idle);

struct SetupFlight {
    child: Option<Child>,
}
impl SetupFlight {
    fn claim() -> Result<Self, CoreError> {
        let mut state = LAUNCH_STATE.lock().unwrap_or_else(|p| p.into_inner());
        let busy = match &mut *state {
            LaunchState::Idle => false,
            LaunchState::Starting => true,
            // An elapsed UI deadline is not evidence that the launcher exited.
            LaunchState::Finishing(child) => !matches!(child.try_wait(), Ok(Some(_))),
        };
        if busy {
            return Err(update_error(
                "A previous Quench Setup is still preparing or closing. No second installer was launched. Dismiss any earlier Windows authorization prompt and retry shortly.",
            ));
        }
        *state = LaunchState::Starting;
        Ok(Self { child: None })
    }

    fn check_live(&mut self) -> Result<(), CoreError> {
        check_live(self.child.as_mut().expect("Setup process already launched"))
    }
}

impl Drop for SetupFlight {
    fn drop(&mut self) {
        let mut state = LAUNCH_STATE.lock().unwrap_or_else(|p| p.into_inner());
        *state = match self.child.take() {
            // If this bootstrapper delegates and exits, the installer-side
            // SetupMutex and per-attempt READY/COMMIT nonce still protect it.
            Some(child) => LaunchState::Finishing(child),
            None => LaunchState::Idle,
        };
    }
}

// An additive, non-authorizing event. Older Setup versions ignore it and still
// expire their existing commit lease. A newer Setup immediately releases its
// mutex on abandonment, instead of blocking a retry for another 45 seconds.
struct AbortOnDrop {
    event: Event,
    committed: bool,
}
impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        if !self.committed {
            let _ = self.event.signal();
        }
    }
}

/// A verified Setup has acknowledged the target and is waiting for explicit commit.
/// Dropping this token abandons the update without modifying the installed app.
pub struct ArmedUpdate {
    prepared: PreparedUpdate,
    _ready: Event,
    commit: Event,
    abort: AbortOnDrop,
    flight: SetupFlight,
    ready_not_before: Instant,
}

// The installer commit lease is 45 seconds. Leave margin for receipt I/O and
// a suspended UI; never close the app merely because an old event is signalled.
const COMMIT_BUDGET: Duration = Duration::from_secs(35);

fn check_live(child: &mut Child) -> Result<(), CoreError> {
    match child.try_wait() {
        Ok(Some(status)) if !status.success() => {
            let code = status.code().unwrap_or(-1);
            tracing::warn!(code, "update: setup exited before handoff");
            Err(update_error(format!(
                "Setup exited before the update handoff (exit code {code}). No installation was authorized; the verified package is retained."
            )))
        }
        // A successful bootstrapper exit is not by itself proof of failure OR
        // readiness: an elevated/delegated Setup may still signal the event.
        Ok(_) => Ok(()),
        Err(e) => Err(update_error(format!("cannot inspect Setup process: {e}"))),
    }
}

impl ArmedUpdate {
    fn ensure_commit_lease(&mut self) -> Result<(), CoreError> {
        if self.ready_not_before.elapsed() >= COMMIT_BUDGET {
            return Err(update_error(
                "Installer readiness expired before commit. Quench will stay open; retry the cached update.",
            ));
        }
        self.flight.check_live()
    }

    /// Perform scope revalidation and durable receipt I/O on the blocking worker.
    /// A receipt only records an attempted update; it cannot authorize Setup.
    /// If the UI abandons this prepared token, the helper aborts and the verified
    /// cache is available to retry. No filesystem/registry calls are needed to
    /// signal COMMIT when the UI performs its final consent and idle checks.
    pub fn prepare_commit(
        mut self,
        cancelled: &AtomicBool,
    ) -> Result<CommitReadyUpdate, CoreError> {
        check_cancelled(cancelled)?;
        self.ensure_commit_lease()?;
        let p = &self.prepared;
        if expected_scope(&p.executable, p.relaunch) != Some(p.scope) {
            return Err(update_error("install scope changed before commit"));
        }
        self.record_for_commit(cancelled)
    }

    fn record_for_commit(mut self, cancelled: &AtomicBool) -> Result<CommitReadyUpdate, CoreError> {
        let p = &self.prepared;
        cache::record(&p.cache, &p.package, &p.executable)?;
        check_cancelled(cancelled)?;
        self.ensure_commit_lease()?;
        Ok(CommitReadyUpdate(self))
    }

    /// Blocking convenience operation for non-GUI callers.
    pub fn commit(self) -> Result<(), CoreError> {
        self.prepare_commit(&AtomicBool::new(false))?.commit()
    }
}

/// Ready to authorize without hashing, waiting for Setup, or writing the receipt.
pub struct CommitReadyUpdate(ArmedUpdate);
impl CommitReadyUpdate {
    /// Signal this exact installer only after the caller's final foreground
    /// consent/idle gate. Dropping the token instead grants no permission.
    pub fn commit(mut self) -> Result<(), CoreError> {
        self.0.ensure_commit_lease()?;
        self.0.commit.signal()?;
        self.0.abort.committed = true;
        tracing::info!("update: authorized verified installer; waiting for graceful desktop exit");
        Ok(())
    }
}

fn path_argument(prefix: &str, path: &Path) -> OsString {
    let mut arg = OsString::from(prefix);
    arg.push(path);
    arg
}

pub(super) fn start(
    prepared: PreparedUpdate,
    cancelled: &AtomicBool,
) -> Result<ArmedUpdate, CoreError> {
    start_for_pid(
        prepared,
        std::process::id(),
        cancelled,
        INSTALLER_READY_TIMEOUT,
    )
}

fn check_cancelled(cancelled: &AtomicBool) -> Result<(), CoreError> {
    if cancelled.load(Ordering::Acquire) {
        tracing::info!("update: installer handoff cancelled before commit");
        Err(update_error(
            "Installer handoff cancelled. Quench will stay open; the verified package is retained.",
        ))
    } else {
        Ok(())
    }
}

fn spawn_cancellable<T>(
    cancelled: &AtomicBool,
    mut spawn: impl FnMut() -> std::io::Result<T>,
) -> Result<T, CoreError> {
    let result = retry_sharing(|| {
        // A sharing violation may sleep for up to a second. A cancelled attempt
        // must not pop a Windows authorization prompt on its next retry.
        if cancelled.load(Ordering::Acquire) {
            return Err(std::io::ErrorKind::Interrupted.into());
        }
        spawn()
    });
    result.map_err(|error| {
        check_cancelled(cancelled).err().unwrap_or_else(|| {
            update_error(format!("could not start verified Quench Setup: {error}"))
        })
    })
}

fn start_for_pid(
    prepared: PreparedUpdate,
    pid: u32,
    cancelled: &AtomicBool,
    ready_timeout: Duration,
) -> Result<ArmedUpdate, CoreError> {
    check_cancelled(cancelled)?;
    // Use an OS-generated random unique name and refuse collisions. No persistent
    // file can arm the update or authorize another process to run Setup.
    let mut flight = SetupFlight::claim()?;
    let nonce = tempfile::Builder::new()
        .prefix("handoff-")
        .rand_bytes(24)
        .tempfile_in(&prepared.cache)
        .map_err(|error| update_error(error.to_string()))?;
    let name = nonce
        .path()
        .file_name()
        .and_then(|value| value.to_str())
        .ok_or_else(|| update_error("invalid update handshake name"))?;
    let base = format!("Local\\Quench.Update.Ready.{name}");
    let ready = Event::create(&base)?;
    let commit = Event::create(&format!("{base}.Commit"))?;
    let abort = AbortOnDrop {
        event: Event::create(&format!("{base}.Abort"))?,
        committed: false,
    };
    // Scope and absolute install directory come from the running application and
    // registry, not from externally supplied command-line parameters or cache receipt.
    let mut extra = vec![
        path_argument("/DIR=", &prepared.directory),
        path_argument("/QUENCHTARGET=", &prepared.directory),
        OsString::from(format!("/QUENCHREADY={base}")),
    ];
    match prepared.relaunch {
        RelaunchTarget::Ui => {}
        RelaunchTarget::Cli => extra.push(OsString::from("/QUENCHRELAUNCH=cli")),
        RelaunchTarget::None => extra.push(OsString::from("/QUENCHRELAUNCH=none")),
    }
    check_cancelled(cancelled)?;
    tracing::info!(
        "update: launching verified Setup; awaiting readiness (or Windows authorization)"
    );
    let started = Instant::now();
    let child = spawn_cancellable(cancelled, || {
        std::process::Command::new(&prepared.package.file_path)
            .args(args(prepared.scope, pid))
            .args(&extra)
            .spawn()
    })?;
    flight.child = Some(child);
    // READY is manual-reset; a descheduled worker can observe an old signal.
    // Use a conservative lower bound on when it was signalled, not when a suspended
    // worker finally wakes. A timeout proves READY was not set when that wait began.
    let mut ready_not_before = started;
    loop {
        check_cancelled(cancelled)?;
        flight.check_live()?;
        let remaining = ready_timeout.saturating_sub(started.elapsed());
        if remaining.is_zero() {
            tracing::warn!("update: Setup readiness timed out, no commit issued");
            return Err(update_error(
                "Installer did not confirm readiness in time. Check for a Windows authorization prompt. Quench will stay open; retry or manually install the verified package.",
            ));
        }
        let wait_started = Instant::now();
        if ready.wait(remaining.as_millis().clamp(1, 100) as u32)? {
            check_cancelled(cancelled)?;
            flight.check_live()?;
            tracing::info!(
                elapsed_ms = started.elapsed().as_millis() as u64,
                "update: Setup acknowledged readiness; awaiting final commit"
            );
            return Ok(ArmedUpdate {
                prepared,
                _ready: ready,
                commit,
                abort,
                flight,
                ready_not_before,
            });
        }
        ready_not_before = wait_started;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cancellation_while_setup_file_is_locked_never_retries_launch() {
        let cancelled = AtomicBool::new(false);
        let mut attempts = 0;
        let error = spawn_cancellable::<()>(&cancelled, || {
            attempts += 1;
            cancelled.store(true, Ordering::Release);
            Err(std::io::Error::from_raw_os_error(32))
        })
        .unwrap_err();
        assert_eq!(attempts, 1);
        assert!(error.to_string().contains("cancelled"));
    }

    #[test]
    fn independent_helper_never_changes_destination_before_commit() {
        let tmp = tempfile::tempdir().unwrap();
        let cache = tmp.path().join("updates");
        let directory = tmp.path().join("app");
        std::fs::create_dir(&cache).unwrap();
        std::fs::create_dir(&directory).unwrap();
        let fixture = cache.join("quench-v9.9.0-windows-x86_64-setup.exe");
        let source = cache.join("helper.rs");
        std::fs::write(&source, r#"
#![windows_subsystem="windows"]
use std::ffi::c_void;
#[link(name="kernel32")]
unsafe extern "system" {
    fn OpenEventW(access:u32, inherit:i32, name:*const u16)->*mut c_void;
    fn OpenProcess(access:u32, inherit:i32, pid:u32)->*mut c_void;
    fn SetEvent(event:*mut c_void)->i32;
    fn WaitForSingleObject(event:*mut c_void,millis:u32)->u32;
    fn CloseHandle(event:*mut c_void)->i32;
}
fn event(name:&str, access:u32)->*mut c_void{
    let name:Vec<_>=name.encode_utf16().chain(Some(0)).collect();
    let h=unsafe{OpenEventW(access,0,name.as_ptr())};assert!(!h.is_null());h
}
fn main(){
    if std::env::args().nth(1).as_deref()==Some("--relaunched") {
        let dir=std::env::current_exe().unwrap().parent().unwrap().to_owned();
        use std::io::Write;
        writeln!(std::fs::OpenOptions::new().create(true).append(true).open(dir.join("starts")).unwrap(),"new").unwrap();
        return;
    }
    if std::env::args().nth(1).as_deref()==Some("--origin") {
        let signal=std::path::PathBuf::from(std::env::args_os().nth(2).unwrap());
        let until=std::time::Instant::now()+std::time::Duration::from_secs(10);
        while !signal.exists() && std::time::Instant::now()<until { std::thread::sleep(std::time::Duration::from_millis(10)); }
        return;
    }
    let arg=|prefix:&str|std::env::args().find_map(|a|a.strip_prefix(prefix).map(str::to_owned)).unwrap();
    let base=arg("/QUENCHREADY=");
    let target=std::path::PathBuf::from(arg("/QUENCHTARGET="));
    assert_eq!(target,std::path::PathBuf::from(arg("/DIR=")));
    let ready=event(&base,2);
    let commit=event(&format!("{base}.Commit"),0x100000);
    let abort=event(&format!("{base}.Abort"),0x100000);
    unsafe{
        if target.join("legacy-before-ready").exists() {
            // Simulate an older Setup that ignores our abort and exits only
            // after its own timeout/dialog dismissal. It still requires COMMIT.
            std::fs::write(target.join("legacy-started"),[]).unwrap();
            let until=std::time::Instant::now()+std::time::Duration::from_secs(8);
            while !target.join("dismiss-legacy").exists() && std::time::Instant::now()<until {
                assert_ne!(WaitForSingleObject(commit,20),0);
            }
            return;
        }
        if target.join("fail-before-ready").exists() { std::process::exit(23); }
        if target.join("stall-before-ready").exists() {
            std::fs::write(target.join("waiting-before-ready"),[]).unwrap();
            assert_eq!(WaitForSingleObject(abort,8000),0);
            assert_ne!(WaitForSingleObject(commit,0),0);
            std::fs::write(target.join("aborted-before-ready"),[]).unwrap();
            return;
        }
        let parent=OpenProcess(0x100000,0,arg("/QUENCHWAITPID=").parse().unwrap());
        assert!(!parent.is_null());
        assert_ne!(SetEvent(ready),0);
        let until=std::time::Instant::now()+std::time::Duration::from_secs(8);
        let accepted=loop {
            if WaitForSingleObject(abort,0)==0 {break false;}
            if WaitForSingleObject(commit,20)==0 {break true;}
            assert!(std::time::Instant::now()<until);
        };
        if accepted {
            assert_eq!(WaitForSingleObject(parent,8000),0);
            let updated=target.join("quench-ui.exe");
            std::fs::copy(std::env::current_exe().unwrap(), &updated).unwrap();
            assert!(std::process::Command::new(updated).arg("--relaunched").status().unwrap().success());
        }
        std::fs::write(target.join(if accepted{"committed"}else{"aborted"}),[]).unwrap();
        CloseHandle(parent);
        CloseHandle(abort);
        CloseHandle(ready);
        CloseHandle(commit);
    }
}
"#).unwrap();
        let compiler = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
        assert!(
            std::process::Command::new(compiler)
                .arg("--edition=2024")
                .arg(&source)
                .arg("-o")
                .arg(&fixture)
                .status()
                .unwrap()
                .success()
        );
        let bytes = std::fs::read(&fixture).unwrap();
        let pkg = DownloadedUpdate {
            file_path: fixture,
            bytes: bytes.len() as u64,
            sha256: hex::encode(Sha256::digest(&bytes)),
        };
        let stage = || PreparedUpdate {
            package: pkg.clone(),
            executable: directory.join("quench-ui.exe"),
            scope: Scope::User,
            relaunch: RelaunchTarget::Ui,
            directory: directory.clone(),
            cache: cache.clone(),
            _package_pin: verify_cached_update(&pkg).unwrap(),
            _directory_pin: pin_directory_chain(&directory).unwrap(),
            _cache_pin: pin_directory_chain(&cache).unwrap(),
        };
        // Fixture uses the actual production start/events; only the final registry
        // scope check is bypassed, with both files and process enclosed in a temp dir.
        let target = directory.join("quench-ui.exe");
        std::fs::write(&target, b"old version").unwrap();
        let wait_for = |marker: &Path| {
            let deadline = Instant::now() + Duration::from_secs(10);
            while !marker.is_file() {
                assert!(Instant::now() < deadline, "fixture marker did not arrive");
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        let wait_for_slot = || {
            let deadline = Instant::now() + Duration::from_secs(8);
            loop {
                if let Ok(flight) = SetupFlight::claim() {
                    drop(flight);
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "previous fixture process did not exit"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        // Failure codes are reported immediately, without waiting for the full
        // READY deadline or touching the destination/cache.
        let fail = directory.join("fail-before-ready");
        std::fs::write(&fail, []).unwrap();
        let error = start_for_pid(
            stage(),
            std::process::id(),
            &AtomicBool::new(false),
            Duration::from_secs(10),
        )
        .err()
        .unwrap();
        assert!(error.to_string().contains("exit code 23"));
        std::fs::remove_file(fail).unwrap();
        wait_for_slot();

        let legacy = directory.join("legacy-before-ready");
        std::fs::write(&legacy, []).unwrap();
        let cancelled = AtomicBool::new(false);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                wait_for(&directory.join("legacy-started"));
                cancelled.store(true, Ordering::Release);
            });
            let error = start_for_pid(
                stage(),
                std::process::id(),
                &cancelled,
                Duration::from_secs(8),
            )
            .err()
            .unwrap();
            assert!(error.to_string().contains("cancelled"));
        });
        let second = start_for_pid(
            stage(),
            std::process::id(),
            &AtomicBool::new(false),
            Duration::from_secs(8),
        )
        .err()
        .unwrap();
        assert!(second.to_string().contains("No second installer"));
        std::fs::write(directory.join("dismiss-legacy"), []).unwrap();
        wait_for_slot();
        std::fs::remove_file(legacy).unwrap();

        // Both an expired wait and a user cancellation abandon the exact helper
        // process via a named event; no file substitution or late callback can
        // authorize it after the calling window returns to the workbench.
        let stall = directory.join("stall-before-ready");
        std::fs::write(&stall, []).unwrap();
        for cancel in [true, false] {
            let waiting = directory.join("waiting-before-ready");
            let aborted = directory.join("aborted-before-ready");
            let flag = AtomicBool::new(false);
            let error = std::thread::scope(|scope| {
                if cancel {
                    scope.spawn(|| {
                        wait_for(&waiting);
                        flag.store(true, Ordering::Release);
                    });
                }
                start_for_pid(
                    stage(),
                    std::process::id(),
                    &flag,
                    if cancel {
                        Duration::from_secs(8)
                    } else {
                        Duration::from_secs(2)
                    },
                )
                .err()
                .unwrap()
            });
            assert!(
                error
                    .to_string()
                    .contains(if cancel { "cancelled" } else { "in time" })
            );
            wait_for(&aborted);
            assert!(pkg.file_path.is_file());
            assert_eq!(std::fs::read(&target).unwrap(), b"old version");
            assert!(!directory.join("starts").exists());
            std::fs::remove_file(waiting).unwrap();
            std::fs::remove_file(aborted).unwrap();
            wait_for_slot();
        }
        std::fs::remove_file(stall).unwrap();

        // An unwritable receipt can fail after READY. Even a later independent
        // desktop shutdown must not authorize this installer.
        let blocked_receipt = cache.join(".quench-update-handoff-v1.json");
        std::fs::create_dir(&blocked_receipt).unwrap();
        let uncancelled = AtomicBool::new(false);
        let armed = start_for_pid(
            stage(),
            std::process::id(),
            &uncancelled,
            Duration::from_secs(10),
        )
        .unwrap();
        let error = armed.record_for_commit(&uncancelled).err().unwrap();
        assert!(error.to_string().contains("update cache"));
        let aborted = directory.join("aborted");
        wait_for(&aborted);
        wait_for_slot();
        assert!(!directory.join("committed").exists() && !directory.join("starts").exists());
        assert!(pkg.file_path.is_file());
        assert_eq!(std::fs::read(&target).unwrap(), b"old version");
        std::fs::remove_file(aborted).unwrap();
        std::fs::remove_dir(blocked_receipt).unwrap();

        for should_commit in [false, true] {
            let exit_signal = directory.join(format!("exit-origin-{should_commit}"));
            let mut origin = std::process::Command::new(&pkg.file_path)
                .arg("--origin")
                .arg(&exit_signal)
                .spawn()
                .unwrap();
            let mut armed = start_for_pid(
                stage(),
                origin.id(),
                &AtomicBool::new(false),
                Duration::from_secs(10),
            )
            .unwrap();
            assert!(!directory.join("committed").exists());
            assert_eq!(std::fs::read(&target).unwrap(), b"old version");
            if should_commit {
                // Bypass only registry-specific prepare_commit in this unregistered
                // fixture; use the production final authorization and freshness check.
                armed
                    .record_for_commit(&uncancelled)
                    .unwrap()
                    .commit()
                    .unwrap();
                std::thread::sleep(Duration::from_millis(100));
                assert!(!directory.join("committed").exists());
                assert_eq!(std::fs::read(&target).unwrap(), b"old version");
            } else {
                armed.ready_not_before -= COMMIT_BUDGET;
                assert!(
                    CommitReadyUpdate(armed)
                        .commit()
                        .unwrap_err()
                        .to_string()
                        .contains("expired")
                );
            }
            std::fs::write(exit_signal, []).unwrap();
            assert!(origin.wait().unwrap().success());
            let marker = directory.join(if should_commit {
                "committed"
            } else {
                "aborted"
            });
            wait_for(&marker);
            wait_for_slot();
            assert_eq!(
                std::fs::read(&target).unwrap().as_slice(),
                if should_commit {
                    bytes.as_slice()
                } else {
                    b"old version"
                }
            );
            if should_commit {
                assert_eq!(
                    std::fs::read_to_string(directory.join("starts"))
                        .unwrap()
                        .lines()
                        .collect::<Vec<_>>(),
                    ["new"]
                );
            } else {
                assert!(!directory.join("starts").exists());
            }
        }
    }

    #[test]
    fn readiness_never_signals_commit_and_named_event_is_exclusive() {
        let nonce = tempfile::NamedTempFile::new().unwrap();
        let base = format!(
            "Local\\Quench.Update.Ready.fixture.{}.{}",
            std::process::id(),
            nonce.path().file_name().unwrap().to_string_lossy()
        );
        let ready = Event::create(&base).unwrap();
        let commit_name = format!("{base}.Commit");
        let commit = Event::create(&commit_name).unwrap();
        assert!(Event::create(&commit_name).is_err());
        ready.signal().unwrap();
        assert!(ready.wait(0).unwrap());
        assert!(!commit.wait(0).unwrap());
        commit.signal().unwrap();
        assert!(commit.wait(0).unwrap());
    }
}
