//! Two-phase, process-local readiness protocol with the verified Setup process.
//! Until Commit is signalled, the helper cannot install, even if Quench exits.
use super::*;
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
    fn wait(&self, millis: u32) -> bool {
        unsafe { WaitForSingleObject(self.handle(), millis) == 0 }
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

/// A verified Setup has acknowledged the target and is waiting for explicit commit.
/// Dropping this token abandons the update without modifying the installed app.
pub struct ArmedUpdate {
    prepared: PreparedUpdate,
    _ready: Event,
    commit: Event,
}
impl ArmedUpdate {
    /// Authorize exactly this installer to wait for Quench's normal process exit.
    /// The caller must have already obtained the authoritative idle/exit lease.
    pub fn commit(self) -> Result<(), CoreError> {
        let p = &self.prepared;
        if current_scope(&p.executable) != Some(p.scope) {
            return Err(update_error("install scope changed before commit"));
        }
        cache::record(&p.cache, &p.package, &p.executable)?;
        self.commit.signal()
    }
}

fn path_argument(prefix: &str, path: &Path) -> OsString {
    let mut arg = OsString::from(prefix);
    arg.push(path);
    arg
}

pub(super) fn start(prepared: PreparedUpdate) -> Result<ArmedUpdate, CoreError> {
    start_for_pid(prepared, std::process::id())
}

fn start_for_pid(prepared: PreparedUpdate, pid: u32) -> Result<ArmedUpdate, CoreError> {
    // Use an OS-generated random unique name and refuse collisions. No persistent
    // file can arm the update or authorize another process to run Setup.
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
    // Scope and absolute install directory come from the running application and
    // registry, not from externally supplied command-line parameters or cache receipt.
    let extra = [
        path_argument("/DIR=", &prepared.directory),
        path_argument("/QUENCHTARGET=", &prepared.directory),
        OsString::from(format!("/QUENCHREADY={base}")),
    ];
    let _child = retry_sharing(|| {
        std::process::Command::new(&prepared.package.file_path)
            .args(args(prepared.scope, pid))
            .args(&extra)
            .spawn()
    })
    .map_err(|error| update_error(format!("could not start verified Quench Setup: {error}")))?;
    if !ready.wait(30_000) {
        return Err(update_error(
            "Installer did not confirm readiness. The update remains cached; Quench has not authorized installation. Retry or install the package manually.",
        ));
    }
    Ok(ArmedUpdate {
        prepared,
        _ready: ready,
        commit,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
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
    unsafe{
        let parent=OpenProcess(0x100000,0,arg("/QUENCHWAITPID=").parse().unwrap());
        assert!(!parent.is_null());
        assert_ne!(SetEvent(ready),0);
        let accepted=WaitForSingleObject(commit,1500)==0;
        if accepted {
            assert_eq!(WaitForSingleObject(parent,8000),0);
            std::fs::write(target.join("quench-ui.exe"),b"new version").unwrap();
        }
        std::fs::write(target.join(if accepted{"committed"}else{"aborted"}),[]).unwrap();
        CloseHandle(parent);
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
            sha256: hex::encode(Sha256::digest(bytes)),
        };
        let stage = || PreparedUpdate {
            package: pkg.clone(),
            executable: directory.join("quench-ui.exe"),
            scope: Scope::User,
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
        for should_commit in [false, true] {
            let exit_signal = directory.join(format!("exit-origin-{should_commit}"));
            let mut origin = std::process::Command::new(&pkg.file_path)
                .arg("--origin")
                .arg(&exit_signal)
                .spawn()
                .unwrap();
            let armed = start_for_pid(stage(), origin.id()).unwrap();
            assert!(!directory.join("committed").exists());
            assert_eq!(std::fs::read(&target).unwrap(), b"old version");
            if should_commit {
                armed.commit.signal().unwrap();
                std::thread::sleep(Duration::from_millis(100));
                assert!(!directory.join("committed").exists());
                assert_eq!(std::fs::read(&target).unwrap(), b"old version");
            }
            drop(armed);
            std::fs::write(exit_signal, []).unwrap();
            assert!(origin.wait().unwrap().success());
            let marker = directory.join(if should_commit {
                "committed"
            } else {
                "aborted"
            });
            let deadline = std::time::Instant::now() + Duration::from_secs(8);
            while !marker.is_file() {
                assert!(std::time::Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(20));
            }
            assert_eq!(
                std::fs::read(&target).unwrap().as_slice(),
                if should_commit {
                    b"new version"
                } else {
                    b"old version"
                }
            );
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
        assert!(ready.wait(0));
        assert!(!commit.wait(0));
        commit.signal().unwrap();
        assert!(commit.wait(0));
    }
}
