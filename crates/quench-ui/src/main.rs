//! Binary entry point for the Quench desktop workbench.

use gpui_kit::AppContext as _;
use quench_core::AgentConfig;
use quench_ui::QuenchApp;
use tracing_subscriber::EnvFilter;

fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("warn")),
        )
        .init();

    let config = AgentConfig::from_env();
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

    Ok(())
}
