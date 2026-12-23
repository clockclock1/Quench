/// Run real bridge commands against a sealed profile, never the user's home.
/// A fresh process is used so parallel tests never share a mutated environment.
#[test]
fn scoped_skill_bridge_crud_keeps_the_same_slug_separate() {
    const CHILD: &str = "QUENCH_SCOPED_BRIDGE_FIXTURE";
    if std::env::var_os(CHILD).is_none() {
        let fixture = tempfile::tempdir().unwrap();
        // Windows runners can spell TEMP with an 8.3 alias. Pass the actual
        // directory to the child: managed skill writes deliberately reject
        // noncanonical home overrides. Keep the TempDir owner alive below.
        let canonical = WorkspaceRoot::new(fixture.path()).unwrap();
        let root = canonical.root();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "bridge::tests::scoped_skill_bridge_crud_keeps_the_same_slug_separate",
                "--nocapture",
            ])
            .env(CHILD, root)
            .env("QUENCH_SKILLS_HOME", root.join("home"))
            .env("CODEX_HOME", root.join("codex"))
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
        return;
    }
    let fixture = PathBuf::from(std::env::var_os(CHILD).unwrap());
    assert_eq!(
        std::env::var_os("QUENCH_SKILLS_HOME").as_deref(),
        Some(fixture.join("home").as_os_str())
    );
    let ws = fixture.join("workspace");
    fs::create_dir_all(&ws).unwrap();
    fs::create_dir_all(fixture.join("home")).unwrap();
    let store = Arc::new(FileSessionStore::open(fixture.join("sessions")).unwrap());
    let prefs = Arc::new(FileSettingsStore::open(fixture.join("profile")));
    let (bridge, mut events) =
        TokioAgentBridge::start_with_stores(test_config(&ws), store, prefs).unwrap();
    let agent = SkillScope::Agent("role:builtin:worker".into());
    let global = SkillScope::Global;
    let id = "skill:same-name".to_owned();
    for (scope, body) in [
        (&global, "Global fixture body"),
        (&agent, "Agent-only fixture body"),
    ] {
        bridge
            .send(BridgeCommand::SaveWorkspaceSkill {
                workspace: ws.clone(),
                scope: scope.clone(),
                revision: 8,
                existing_id: None,
                name: "Same name".into(),
                description: "Fixture".into(),
                body: body.into(),
            })
            .unwrap();
        let BridgeEvent::SkillSaved {
            scope: owner,
            revision,
            skill_id,
            error,
            ..
        } = wait_for(&mut events, |e| matches!(e, BridgeEvent::SkillSaved { .. }))
        else {
            unreachable!()
        };
        assert_eq!(error, None, "save failed in {scope:?}");
        assert_eq!(&owner, scope);
        assert_eq!(revision, 8);
        assert_eq!(skill_id.as_deref(), Some(id.as_str()));
        assert!(
            matches!(wait_for(&mut events,|e|matches!(e,BridgeEvent::SkillsLoaded{..})),BridgeEvent::SkillsLoaded{scope:owner,skills,..} if owner==*scope && skills.iter().any(|s|s.id==id && s.managed))
        );
    }
    bridge
        .send(BridgeCommand::SaveWorkspaceSkill {
            workspace: ws.clone(),
            scope: agent.clone(),
            revision: 9,
            existing_id: Some(id.clone()),
            name: "Worker revision".into(),
            description: "Edited fixture".into(),
            body: "Revised worker-only content".into(),
        })
        .unwrap();
    assert!(
        matches!(wait_for(&mut events,|e|matches!(e,BridgeEvent::SkillSaved{..})),BridgeEvent::SkillSaved{revision:9,skill_id:Some(saved),error:None,..} if saved==id)
    );
    for (scope, expected) in [
        (&global, "Global fixture body"),
        (&agent, "Revised worker-only content"),
    ] {
        bridge
            .send(BridgeCommand::LoadWorkspaceSkillEdit {
                workspace: ws.clone(),
                scope: scope.clone(),
                revision: 10,
                skill_id: id.clone(),
            })
            .unwrap();
        assert!(
            matches!(wait_for(&mut events,|e|matches!(e,BridgeEvent::WorkspaceSkillEditLoaded{..})),BridgeEvent::WorkspaceSkillEditLoaded{scope:owner,revision:10,result:Ok((_,_,body)),..} if owner==*scope && body.trim()==expected)
        );
    }
    bridge
        .send(BridgeCommand::DeleteWorkspaceSkill {
            workspace: ws.clone(),
            scope: agent.clone(),
            skill_id: id.clone(),
        })
        .unwrap();
    assert!(
        matches!(wait_for(&mut events,|e|matches!(e,BridgeEvent::SkillDeleted{..})),BridgeEvent::SkillDeleted{scope:owner,error:None,..} if owner==agent)
    );
    assert!(
        matches!(wait_for(&mut events,|e|matches!(e,BridgeEvent::SkillsLoaded{..})),BridgeEvent::SkillsLoaded{scope:owner,skills,..} if owner==agent && skills.iter().all(|s|s.id!=id))
    );
    bridge
        .send(BridgeCommand::LoadSkills {
            workspace: ws,
            scope: global.clone(),
        })
        .unwrap();
    assert!(
        matches!(wait_for(&mut events,|e|matches!(e,BridgeEvent::SkillsLoaded{..})),BridgeEvent::SkillsLoaded{scope:owner,skills,..} if owner==global && skills.iter().any(|s|s.id==id))
    );
    bridge.shutdown();
}
