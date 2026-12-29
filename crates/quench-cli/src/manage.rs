//! Local management commands; return before agent configuration, LLM and MCP startup.
use anyhow::{Context, Result, bail};
use quench_core::{
    DEFAULT_RELEASE_REPO, FileSettingsStore, SettingsStore, SkillSet,
    agent_guide::{self, Key, Proposal, PublicPreferences},
    updates,
};
use quench_tools::WorkspaceRoot;

pub(crate) fn run(args: &[String]) -> Result<bool> {
    let strs = args.iter().map(String::as_str).collect::<Vec<_>>();
    let first = strs.first().copied();
    if !matches!(first, Some("--guide" | "skills" | "prefs" | "update")) {
        return Ok(false);
    }
    if first == Some("update") {
        let action = strs.get(1).copied().unwrap_or("check");
        if strs.len() > 2 || !matches!(action, "check" | "download" | "apply" | "install") {
            bail!("usage: quench update [check|download|apply]");
        }
        let action = action.to_string();
        let rt = tokio::runtime::Handle::current();
        tokio::task::block_in_place(|| rt.block_on(run_update_command(&action)))?;
        return Ok(true);
    }
    if strs.as_slice() == ["--guide"] {
        println!(
            "Quench {}\n{}",
            env!("CARGO_PKG_VERSION"),
            agent_guide::GUIDE
        );
        return Ok(true);
    }
    if strs.as_slice() == ["prefs", "keys"] {
        println!("{}", Key::NAMES.join("\n"));
        return Ok(true);
    }
    let wd = std::env::current_dir().context("cannot resolve current workspace")?;
    let root = WorkspaceRoot::new(&wd)?;
    match strs.as_slice() {
        ["skills", "roots"] => {
            for (scope, dir) in SkillSet::skill_roots(Some(&root)) {
                println!(
                    "{}\t{}\t{}",
                    scope.as_str(),
                    if dir.is_dir() { "present" } else { "absent" },
                    dir.display()
                )
            }
        }
        ["skills", "list"] => {
            let set = SkillSet::load(Some(&root));
            let mut rows = set.skill_records().collect::<Vec<_>>();
            rows.sort_by(|a, b| a.1.id.cmp(&b.1.id));
            for (source, s) in rows {
                println!("{}\t{}\t{}", s.id, source.as_str(), s.path.display())
            }
        }
        ["prefs", "get", key] => {
            let key = Key::parse(key)?;
            let s = FileSettingsStore::default_location()?;
            println!(
                "{} = {}",
                key.name(),
                PublicPreferences::load(s.path())?.value(key)?
            );
        }
        ["prefs", "models"] => {
            let s = FileSettingsStore::default_location()?;
            println!(
                "{}",
                PublicPreferences::load(s.path())?.models()?.join("\n")
            );
        }
        ["prefs", "propose", key, value] => {
            let key = Key::parse(key)?;
            let after = *value;
            let s = FileSettingsStore::default_location()?;
            let p = Proposal::prepare(
                &root,
                s.path(),
                &PublicPreferences::load(s.path())?,
                key,
                after,
            )?;
            let path = p.save(&root)?;
            println!(
                "Prepared, not applied: {}: {} -> {}\n{}\nReview in Settings > Info > Agent operations.",
                p.key.name(),
                p.before,
                p.after,
                path.display()
            )
        }
        ["prefs", "show"] => {
            let p = Proposal::read(&root)?;
            println!(
                "Workspace: {}\nProposal (not proof of application): {}: {} -> {}",
                root.root().display(),
                p.key.name(),
                p.before,
                p.after
            )
        }
        _ => bail!(
            "usage: quench --guide | skills roots | skills list | prefs keys | prefs get KEY | prefs propose KEY VALUE | prefs models | prefs show"
        ),
    }
    Ok(true)
}

async fn run_update_command(action: &str) -> Result<()> {
    let proxy = FileSettingsStore::default_location()
        .ok()
        .and_then(|s| s.load_settings().ok().flatten())
        .map(|s| s.proxy);
    let current = env!("CARGO_PKG_VERSION");
    let release = updates::check_latest_release(DEFAULT_RELEASE_REPO, current, proxy.as_ref())
        .await
        .context("failed to check latest Quench release")?;

    if !release.has_update {
        println!(
            "Quench {current} is up to date (latest: {}).",
            release.tag_name
        );
        return Ok(());
    }

    let asset = updates::pick_platform_asset(&release.assets, std::env::consts::OS)
        .with_context(|| format!("no compatible package found for {}", std::env::consts::OS))?;
    let cache_dir = quench_core::paths::data_root()?.join("updates");
    std::fs::create_dir_all(&cache_dir)?;

    let cached = match updates::inspect_cached_release(asset, &cache_dir, proxy.as_ref()).await {
        Ok(updates::CachedDownload::Verified { package, .. }) => Some(package),
        _ => None,
    };

    if action == "check" {
        println!("Update available: {current} -> {}", release.tag_name);
        println!("Package: {}", asset.name);
        if let Some(pkg) = cached {
            println!("Cache: verified at {}", pkg.file_path.display());
            println!("Run `quench update apply` to launch the installer.");
        } else {
            println!(
                "Run `quench update download` to download and verify it (shared with desktop)."
            );
        }
        return Ok(());
    }

    let pkg = match cached {
        Some(pkg) => {
            println!("Using verified cached package: {}", pkg.file_path.display());
            pkg
        }
        None => {
            println!("Downloading {} ...", asset.name);
            let cancel = tokio_util::sync::CancellationToken::new();
            let pkg = updates::download_and_verify_release_with_progress(
                asset,
                &cache_dir,
                proxy.as_ref(),
                &cancel,
                |received, total| {
                    if let Some(pct) = received.saturating_mul(100).checked_div(total) {
                        eprint!("\rDownloading: {pct}% ({received}/{total} bytes)");
                    }
                },
            )
            .await
            .context("failed to download and verify release package")?;
            eprintln!();
            println!("Verified package saved to {}", pkg.file_path.display());
            pkg
        }
    };

    if matches!(action, "apply" | "install") {
        #[cfg(windows)]
        if updates::cli_in_registered_install() {
            if updates::sibling_ui_in_use() {
                bail!(
                    "Quench desktop (quench-ui.exe) is still running from this install folder. Quit it (including from the system tray) before updating."
                );
            }
            updates::launch_cli_silent_update(&pkg, updates::RelaunchTarget::None)?;
            println!(
                "Silent in-place update authorized for {}. Exiting so Setup can replace both quench.exe and quench-ui.exe.",
                pkg.file_path.display()
            );
            return Ok(());
        }
        updates::launch_interactive_installer(&pkg)?;
        println!(
            "Installer started/revealed for {}. Close any running Quench desktop or TUI windows before replacing binaries.",
            pkg.file_path.display()
        );
    } else {
        println!("Run `quench update apply` to install.");
    }
    Ok(())
}
