//! Exercise the real installed executable, isolated from real user directories and credentials.
use std::{fs, process::Command};
#[test]
fn portable_cli_guide_skills_and_prefs_are_local_only() {
    let tmp = tempfile::tempdir().unwrap();
    let bin = tmp
        .path()
        .join(format!("quench{}", std::env::consts::EXE_SUFFIX));
    fs::copy(env!("CARGO_BIN_EXE_quench"), &bin).unwrap();
    fs::write(tmp.path().join("portable.txt"), "").unwrap();
    let data = tmp.path().join("data");
    fs::create_dir_all(&data).unwrap();
    let raw = r#"{"active_profile_id":"p","profiles":[{"id":"p","model":"old","available_models":["old","new"],"api_key":"test-credential-not-for-output"}]}"#;
    fs::write(data.join("settings.json"), raw).unwrap();
    let ws = tmp.path().join("project");
    let home = tmp.path().join("home");
    for root in [&ws, &home] {
        let d = root.join(".agents/skills/review");
        fs::create_dir_all(&d).unwrap();
        fs::write(
            d.join("SKILL.md"),
            "---\nname: Review\n---\nBODY_MUST_STAY_PRIVATE",
        )
        .unwrap();
    }
    // An installed legacy manifest and app-created Markdown must remain dormant and untouched.
    let legacy = ws.join(".quench/plugins/workspace-skills/skills/legacy.md");
    fs::create_dir_all(legacy.parent().unwrap()).unwrap();
    fs::write(&legacy, "Private legacy Markdown").unwrap();
    let manifest = ws.join(".quench/plugins/workspace-skills/plugin.json");
    let raw_manifest = r#"{"name":"workspace-skills","skills":["skills/legacy.md"],"mcp_servers":[{"name":"legacy","command":"must-not-run"}]}"#;
    fs::write(&manifest, raw_manifest).unwrap();
    let run = |args: &[&str], ok| {
        let out = Command::new(&bin)
            .args(args)
            .current_dir(&ws)
            .env("QUENCH_SKILLS_HOME", &home)
            .env("CODEX_HOME", home.join(".other-codex"))
            .output()
            .unwrap();
        assert_eq!(
            out.status.success(),
            ok,
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let msg = String::from_utf8(out.stdout).unwrap();
        assert!(!msg.contains("test-credential-not-for-output"));
        msg
    };
    assert!(run(&["--guide"], true).contains("quench prefs propose"));
    assert!(run(&["skills", "roots"], true).contains(".claude"));
    let list = run(&["skills", "list"], true);
    assert_eq!(list.matches("skill:review\tworkspace\t").count(), 1);
    assert!(!list.contains("BODY_MUST_STAY_PRIVATE") && !list.contains("legacy"));
    assert!(!run(&["skills", "roots"], true).contains("plugins"));
    assert_eq!(fs::read_to_string(&manifest).unwrap(), raw_manifest);
    let copied = ws.join(".quench/skills/legacy/SKILL.md");
    fs::create_dir_all(copied.parent().unwrap()).unwrap();
    fs::copy(&legacy, &copied).unwrap(); // Explicit, manual migration of one document
    let list = run(&["skills", "list"], true);
    assert!(
        list.contains("skill:legacy\tworkspace\t") && !list.contains("Private legacy Markdown")
    );
    assert_eq!(
        fs::read_to_string(&legacy).unwrap(),
        "Private legacy Markdown"
    );
    assert_eq!(
        run(&["prefs", "models"], true).lines().collect::<Vec<_>>(),
        ["new", "old"]
    );
    assert!(run(&["prefs", "get", "default_model"], true).contains("old"));
    run(&["prefs", "propose", "default_model", "new"], true);
    assert!(run(&["prefs", "show"], true).contains("old -> new"));
    assert!(run(&["prefs", "get", "default_model"], true).contains("old")); // A proposal is not an applied change.
    run(&["prefs", "propose", "default_model", "unknown"], false);
    run(&["prefs", "propose", "computer_use", "true"], false);
    run(&["prefs", "get", "api_key"], false);
    assert_eq!(fs::read_to_string(data.join("settings.json")).unwrap(), raw);
    assert!(
        !ws.join(quench_core::agent_guide::GUIDE_PATH).exists(),
        "printing a guide must not write it into a project"
    );
}
