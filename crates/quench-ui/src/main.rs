//! Binary entry point for the Quench desktop workbench.

// Explorer and installer shortcuts must not allocate a console for the desktop app.
// The separate quench CLI remains a console-subsystem executable.
#![cfg_attr(windows, windows_subsystem = "windows")]

use gpui_kit::AppContext as _;
use quench_core::AgentConfig;
use quench_ui::QuenchApp;
use tracing_subscriber::EnvFilter;

fn main() -> anyhow::Result<()> {
    init_diagnostics();
    let result = start_workbench();
    // The GUI runtime thread has already joined, session stores were flushed, the
    // crash sentinel was marked clean and the tray is gone. Never launch on crash.
    #[cfg(windows)]
    if result.is_ok()
        && let Some((package, locale)) = quench_ui::update_handoff::take_confirmed()
        && let Err(error) = quench_core::launch_downloaded_update(&package)
    {
        use windows::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};
        use windows::core::{HSTRING, w};
        tracing::warn!(%error,"confirmed update could not start after shutdown");
        let message = HSTRING::from(format!(
            "{}\n\n{}\n\n{}",
            quench_ui::t(locale, quench_ui::TextKey::UpdateLaunchFallback),
            package.file_path.display(),
            error
        ));
        // No workbench remains to report this failure. Never automatically relaunch
        // Setup (in particular after a cancelled UAC prompt) or bypass verification.
        unsafe {
            let _ = MessageBoxW(None, &message, w!("Quench"), MB_ICONERROR | MB_OK);
        }
    }
    if let Err(error) = &result {
        tracing::error!(error = %format_args!("{error:#}"), "quench-ui failed to start");
    }
    result
}

fn start_workbench() -> anyhow::Result<()> {
    // GPUI's element trees are deeply nested and debug builds need well over the 1 MB default
    // Windows main-thread stack, which otherwise aborts with "has overflowed its stack".
    let worker = std::thread::Builder::new()
        .name("quench-ui-main".to_string())
        .stack_size(32 * 1024 * 1024)
        .spawn(run_workbench)?;
    match worker.join() {
        Ok(result) => result,
        Err(_) => anyhow::bail!("quench-ui workbench thread panicked"),
    }
}

fn init_diagnostics() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| {
        if cfg!(windows) {
            EnvFilter::new("warn,quench_ui::startup=info")
        } else {
            EnvFilter::new("warn")
        }
    });
    #[cfg(windows)]
    if let Ok(root) = quench_core::data_root()
        && let Ok(file) = open_desktop_log(&root)
    {
        tracing_subscriber::fmt()
            .with_env_filter(filter)
            .with_ansi(false)
            .with_writer(std::sync::Mutex::new(file))
            .init();
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            tracing::error!(panic = %info, "quench-ui panicked");
            previous(info);
        }));
        return;
    }
    // Non-Windows launches retain their terminal logs. On Windows this also
    // preserves diagnostics in redirected stderr if the data root is unwritable.
    let subscriber = tracing_subscriber::fmt().with_env_filter(filter);
    #[cfg(windows)]
    let subscriber = subscriber.with_writer(std::io::stderr);
    subscriber.init();
}

#[cfg(windows)]
fn open_desktop_log(root: &std::path::Path) -> std::io::Result<std::fs::File> {
    const ROTATE_BYTES: u64 = 4 * 1024 * 1024;
    std::fs::create_dir_all(root)?;
    let path = root.join("desktop.log");
    if std::fs::metadata(&path).is_ok_and(|metadata| metadata.len() >= ROTATE_BYTES) {
        // If another process holds an incompatible handle, keep appending
        // instead of making normal startup depend on optional diagnostics.
        let _ = std::fs::rename(&path, root.join("desktop.previous.log"));
    }
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
}

fn run_workbench() -> anyhow::Result<()> {
    let config = AgentConfig::from_env();
    let single_instance = quench_core::data_root()
        .ok()
        .map(|root| quench_ui::tray::SingleInstanceGuard::acquire(&root));
    let owns_data_directory = single_instance
        .as_ref()
        .is_some_and(quench_ui::tray::SingleInstanceGuard::owns_data_directory);
    let crash_sentinel = quench_core::data_root()
        .ok()
        .and_then(|root| quench_core::CrashSentinel::acquire(&root).ok());
    if let Some(prev) = crash_sentinel.as_ref().and_then(|s| s.unclean_previous()) {
        tracing::warn!(
            previous_pid = prev.previous_pid,
            version = %prev.version,
            "detected unclean previous shutdown; sessions will be recovered from JSONL logs"
        );
    }
    tracing::info!(target: "quench_ui::startup", "starting quench-ui");
    tracing::info!(
        workspace = %config.workspace.display(),
        model = %config.model,
        "quench-ui launch configuration"
    );

    let browser_archive = quench_core::data_root()
        .ok()
        .map(|root| quench_ui::browser_workspace::Archive::load(&root))
        .unwrap_or_default();
    let saved_placement = quench_core::data_root()
        .ok()
        .and_then(|root| quench_ui::window_placement::load(&root));
    gpui_kit::application()
        .with_assets(gpui_kit::assets::AllAssets)
        .run(move |cx| {
            let app = &mut *cx;
            gpui_kit::init(app);
            quench_ui::init(app);
            let window_config = config.clone();
            let options = quench_ui::window_placement::restore(
                quench_ui::window_options(),
                saved_placement,
                app,
            );
            if let Err(error) = gpui_kit::open_window(options, app, move |window, cx| {
                cx.new(|cx| {
                    QuenchApp::new(
                        window_config,
                        owns_data_directory,
                        browser_archive,
                        window,
                        cx,
                    )
                })
            }) {
                tracing::error!(%error, "failed to open quench-ui window");
            }
        });

    quench_ui::tray::set_keep_awake(false);
    if let Some(sentinel) = crash_sentinel {
        sentinel.mark_clean_shutdown();
    }

    Ok(())
}

#[cfg(all(test, windows))]
mod tests {
    use super::open_desktop_log;
    use std::io::Write as _;

    #[test]
    fn desktop_log_appends_and_keeps_the_previous_oversize_log() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("data");
        let path = dir.join("desktop.log");
        writeln!(open_desktop_log(&dir).unwrap(), "first").unwrap();
        writeln!(open_desktop_log(&dir).unwrap(), "second").unwrap();
        let before = std::fs::read_to_string(&path).unwrap();
        assert_eq!(before, "first\nsecond\n");
        std::fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .set_len(4 * 1024 * 1024)
            .unwrap();
        writeln!(open_desktop_log(&dir).unwrap(), "new launch").unwrap();
        assert_eq!(std::fs::read_to_string(path).unwrap(), "new launch\n");
        assert_eq!(
            std::fs::metadata(dir.join("desktop.previous.log"))
                .unwrap()
                .len(),
            4 * 1024 * 1024,
        );
    }
}
