//! Local management commands; return before agent configuration, LLM and MCP startup.
use anyhow::{Context, Result, bail};
use quench_core::{
    FileSettingsStore, SkillSet,
    agent_guide::{self, Key, Proposal, PublicPreferences},
};
use quench_tools::WorkspaceRoot;

pub(crate) fn run(args: &[String]) -> Result<bool> {
    let strs = args.iter().map(String::as_str).collect::<Vec<_>>();
    let first = strs.first().copied();
    if !matches!(first, Some("--guide" | "skills" | "prefs")) {
        return Ok(false);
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
