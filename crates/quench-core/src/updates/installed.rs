//! Only an existing registered Quench Inno installation may use silent Setup.
//! Do not infer an install type from its directory name, and never convert a
//! portable/developer/MSI installation into a Setup installation.
use super::*;
use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RRF_SUBKEY_WOW6464KEY, RegGetValueW,
};

#[derive(Copy, Clone, PartialEq, Eq, Debug)]
enum Scope {
    User,
    Machine,
}
const KEY: &str = "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\{9F4C6E2B-7B4D-4F0D-9B2E-4A8D3A21E701}_is1";
fn registry_dir(root: HKEY) -> Option<PathBuf> {
    let key: Vec<_> = KEY.encode_utf16().chain(Some(0)).collect();
    let mut buf = vec![0u16; 32768];
    let mut bytes = (buf.len() * 2) as u32;
    let rc = unsafe {
        RegGetValueW(
            root,
            key.as_ptr(),
            windows_sys::w!("InstallLocation"),
            RRF_RT_REG_SZ | RRF_SUBKEY_WOW6464KEY,
            std::ptr::null_mut(),
            buf.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    if rc != 0 || bytes & 1 != 0 || bytes as usize / 2 > buf.len() {
        return None;
    }
    let s = &buf[..bytes as usize / 2];
    let s = s.strip_suffix(&[0])?;
    if s.contains(&0) {
        return None;
    }
    let p = PathBuf::from(OsString::from_wide(s));
    p.is_absolute().then_some(p)
}
fn scope(exe: &Path, locations: [Option<PathBuf>; 2]) -> Option<Scope> {
    if !exe
        .file_name()?
        .to_str()?
        .eq_ignore_ascii_case("quench-ui.exe")
        || crate::paths::portable_data_root(Some(exe)).is_some()
    {
        return None;
    }
    let dir = std::fs::canonicalize(exe.parent()?).ok()?;
    let [user, machine] = locations.map(|p| {
        p.and_then(|p| std::fs::canonicalize(p).ok())
            .is_some_and(|p| p == dir)
    });
    match (user, machine) {
        (true, false) => Some(Scope::User),
        (false, true) => Some(Scope::Machine),
        _ => None,
    }
}
fn current_scope(exe: &Path) -> Option<Scope> {
    // Tests, CLI, unpacked developer builds and explicit portable installations
    // need not inspect system installation registrations.
    if !exe
        .file_name()?
        .to_str()?
        .eq_ignore_ascii_case("quench-ui.exe")
        || crate::paths::portable_data_root(Some(exe)).is_some()
    {
        return None;
    }
    scope(
        exe,
        [
            registry_dir(HKEY_CURRENT_USER),
            registry_dir(HKEY_LOCAL_MACHINE),
        ],
    )
}
pub(super) fn supported() -> bool {
    std::env::current_exe()
        .ok()
        .is_some_and(|p| current_scope(&p).is_some())
}

/// A confirmed update may relaunch its new executable while Windows still maps
/// the cached Setup image. Wait briefly on the blocking worker, then run the
/// normal path/version/hash checks; a launch alone never grants cleanup.
pub fn confirm_installed_update_after_relaunch(
    cache_dir: &Path,
    current_version: &str,
    executable: &Path,
) -> Result<bool, CoreError> {
    confirm_after_setup(cache_dir, current_version, executable, std::thread::sleep)
}

fn confirm_after_setup(
    dir: &Path,
    version: &str,
    exe: &Path,
    mut wait: impl FnMut(Duration),
) -> Result<bool, CoreError> {
    use std::os::windows::fs::OpenOptionsExt as _;
    let Some(target) = cache::recorded_install_target(dir, version, exe) else {
        return Ok(false);
    };
    // OPEN_EXISTING, no writes, no deletion and no following a reparse point.
    // Asking for write/delete access detects an in-use image before hashing a
    // potentially large package. Access denied can also be a persistent ACL:
    // this bounded wait never changes permissions or forces another process out.
    let mut probe = std::fs::OpenOptions::new();
    probe
        .access_mode(0x4001_0000) // GENERIC_WRITE | DELETE
        .share_mode(7) // FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE
        .custom_flags(0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT
    for millis in [100, 250, 500, 1000, 2000, 4000] {
        match probe.open(&target.file_path) {
            Err(e) if matches!(e.raw_os_error(), Some(5 | 32 | 33 | 1224)) => {
                wait(Duration::from_millis(millis));
            }
            _ => break,
        }
    }
    cache::confirm_installed_update(dir, version, exe)
}

fn args(scope: Scope, pid: u32) -> Vec<String> {
    [
        "/VERYSILENT",
        "/SUPPRESSMSGBOXES",
        "/NORESTART",
        "/NOCLOSEAPPLICATIONS",
        "/NORESTARTAPPLICATIONS",
        match scope {
            Scope::Machine => "/ALLUSERS",
            Scope::User => "/CURRENTUSER",
        },
    ]
    .into_iter()
    .map(str::to_owned)
    .chain(Some(format!("/QUENCHWAITPID={pid}")))
    .collect()
}
pub(super) fn apply(package: &DownloadedUpdate) -> Result<(), CoreError> {
    let _pin = verify_cached_update(package)?;
    let exe = std::env::current_exe().map_err(|e| update_error(e.to_string()))?;
    let scope = current_scope(&exe).ok_or_else(|| {
        update_error(
            "in-place update requires a matching Quench Setup installation; package retained",
        )
    })?;
    let dir = crate::paths::data_root()?.join("updates");
    let name = package
        .file_path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| update_error("missing update name"))?;
    let tag = super::cache::identity(name).ok_or_else(|| update_error("invalid update package"))?;
    let arch = match std::env::consts::ARCH {
        "x86_64" => "x86_64",
        "aarch64" => "arm64",
        _ => return Err(update_error("unsupported Windows architecture")),
    };
    if name != format!("quench-v{tag}-windows-{arch}-setup.exe")
        || !is_newer_version(env!("CARGO_PKG_VERSION"), tag)
        || package.file_path != dir.join(name)
    {
        return Err(update_error(
            "expected a newer official Setup package for this installation",
        ));
    }
    // Keep this share-deny-write/delete handle pinned until the process has started.
    cache::record(&dir, package, &exe)?;
    spawn(&package.file_path, scope)?;
    Ok(())
}
fn spawn(path: &Path, scope: Scope) -> Result<(), CoreError> {
    retry_sharing(|| {
        std::process::Command::new(path)
            .args(args(scope, std::process::id()))
            .spawn()
    })
    .map(|_| ())
    .map_err(|e| update_error(format!("could not start verified Quench Setup: {e}")))
}
#[cfg(test)]
pub(super) fn fixture_launch(package: &DownloadedUpdate) -> Result<(), CoreError> {
    let _pin = verify_cached_update(package)?;
    spawn(&package.file_path, Scope::User)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn relaunched_app_waits_for_setup_to_release_its_verified_cache() {
        use std::os::windows::fs::OpenOptionsExt as _;
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let exe = dir.join("quench-ui.exe");
        let package = DownloadedUpdate {
            file_path: dir.join("quench-v2.0.0-windows-x86_64-setup.exe"),
            sha256: hex::encode(Sha256::digest(b"fixture")),
            bytes: 7,
        };
        std::fs::write(&package.file_path, b"fixture").unwrap();
        cache::record(dir, &package, &exe).unwrap();
        let mut mapped = Some(
            std::fs::OpenOptions::new()
                .read(true)
                .share_mode(1)
                .open(&package.file_path)
                .unwrap(),
        );
        // Old build must neither wait nor delete anything, even when the receipt is valid.
        assert!(!confirm_after_setup(dir, "1.0.0", &exe, |_| panic!("old version")).unwrap());
        let mut waits = 0;
        assert!(
            confirm_after_setup(dir, "2.0.0", &exe, |_| {
                assert!(package.file_path.is_file());
                waits += 1;
                drop(mapped.take().unwrap());
            })
            .unwrap()
        );
        assert_eq!(waits, 1);
        assert!(!package.file_path.exists());
    }

    #[test]
    fn confirmed_but_locked_or_modified_package_is_retained_for_retry() {
        use std::os::windows::fs::OpenOptionsExt as _;
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let exe = dir.join("quench-ui.exe");
        let package = DownloadedUpdate {
            file_path: dir.join("quench-v2.0.0-windows-x86_64-setup.exe"),
            sha256: hex::encode(Sha256::digest(b"fixture")),
            bytes: 7,
        };
        std::fs::write(&package.file_path, b"fixture").unwrap();
        cache::record(dir, &package, &exe).unwrap();
        let mapped = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(&package.file_path)
            .unwrap();
        let mut waits = 0;
        assert!(confirm_after_setup(dir, "2.0.0", &exe, |_| waits += 1).is_err());
        assert_eq!(waits, 6);
        assert!(cache::recorded_install_target(dir, "2.0.0", &exe).is_some());
        drop(mapped);
        std::fs::write(&package.file_path, b"changed").unwrap();
        assert!(!confirm_after_setup(dir, "2.0.0", &exe, |_| panic!("not locked")).unwrap());
        assert!(package.file_path.is_file());
        assert!(cache::recorded_install_target(dir, "2.0.0", &exe).is_some());
    }

    #[test]
    fn never_convert_portable_or_ambiguous_installs() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_owned();
        let exe = dir.join("quench-ui.exe");
        std::fs::write(&exe, []).unwrap();
        assert_eq!(scope(&exe, [None, None]), None);
        assert_eq!(scope(&exe, [Some(dir.clone()), None]), Some(Scope::User));
        assert_eq!(scope(&exe, [None, Some(dir.clone())]), Some(Scope::Machine));
        assert_eq!(scope(&exe, [Some(dir.clone()), Some(dir.clone())]), None);
        std::fs::write(dir.join("portable.txt"), []).unwrap();
        assert_eq!(scope(&exe, [Some(dir), None]), None);
    }
    #[test]
    fn fixed_handoff_only_waits_no_exit_or_reboot_coercion() {
        for s in [Scope::User, Scope::Machine] {
            let a = args(s, 414);
            assert_eq!(a.last().unwrap(), "/QUENCHWAITPID=414");
            assert!(
                a.contains(&"/VERYSILENT".into())
                    && a.contains(&"/NOCLOSEAPPLICATIONS".into())
                    && a.contains(&"/NORESTART".into())
            );
            assert!(
                !a.iter()
                    .any(|arg| arg.starts_with("/DIR=") || arg.contains("FORCECLOSE"))
            );
        }
    }
}
