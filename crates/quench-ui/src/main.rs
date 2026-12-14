//! Binary entry point for the Quench desktop workbench.

use gpui_kit::AppContext as _;
use quench_core::AgentConfig;
use quench_ui::QuenchApp;
use tracing_subscriber::EnvFilter;

fn main() -> anyhow::Result<()> {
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

fn run_workbench() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("warn")),
        )
        .init();

    let config = AgentConfig::from_env();
    let _single_instance = quench_core::data_root()
        .ok()
        .map(|root| quench_ui::tray::SingleInstanceGuard::acquire(&root));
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
    tracing::info!(
        workspace = %config.workspace.display(),
        model = %config.model,
        "starting quench-ui"
    );

    gpui_kit::application()
        .with_assets(gpui_kit::assets::AllAssets)
        .run(move |cx| {
            let app = &mut *cx;
            gpui_kit::init(app);
            quench_ui::init(app);
            let window_config = config.clone();
            if let Err(error) =
                gpui_kit::open_window(quench_ui::window_options(), app, move |window, cx| {
                    cx.new(|cx| QuenchApp::new(window_config, window, cx))
                })
            {
                tracing::error!(%error, "failed to open quench-ui window");
            }
        });

    quench_ui::tray::set_keep_awake(false);
    if let Some(sentinel) = crash_sentinel {
        sentinel.mark_clean_shutdown();
    }

    Ok(())
}
