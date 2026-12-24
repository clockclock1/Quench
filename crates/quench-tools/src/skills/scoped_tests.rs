use super::*;

#[test]
fn management_exposes_duplicate_sources_and_toggles_exact_package_without_touching_external_files()
{
    let project = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let workspace = WorkspaceRoot::new(project.path()).unwrap();
    let trusted_home = WorkspaceRoot::new(home.path()).unwrap();
    let quench = trusted_home.root().join(".quench/skills");
    let shared = trusted_home.root().join(".agents/skills");
    let codex = trusted_home.root().join(".codex/skills");
    let roots = vec![
        (SkillSource::User, quench.clone()),
        (SkillSource::User, shared.clone()),
        (SkillSource::User, codex.clone()),
    ];
    for (root, label) in [(&quench, "Quench"), (&shared, "Public"), (&codex, "Codex")] {
        std::fs::create_dir_all(root.join("same")).unwrap();
        std::fs::write(
            root.join("same/SKILL.md"),
            format!("---\nname: {label}\n---\nbody {label}"),
        )
        .unwrap();
    }
    let scope = SkillScope::Global;
    let catalog = SkillSet::management_at(&workspace, &scope, Some(trusted_home.root()), &roots);
    let entries: Vec<_> = catalog.skill_records().map(|(_, skill)| skill).collect();
    assert_eq!(entries.len(), 3);
    assert!(entries[0].managed);
    assert!(!entries[1].managed && !entries[2].managed);
    assert!(entries.iter().all(|entry| entry.id == "skill:same"));
    let keys: Vec<_> = entries.iter().map(|s| s.management_key()).collect();
    assert_ne!(keys[0], keys[1]);
    assert_ne!(keys[1], keys[2]);
    let effective = |disabled: &[String]| {
        SkillSet::for_agent_at(
            &workspace,
            "main",
            disabled,
            Some(trusted_home.root()),
            &roots,
        )
    };
    let mut disabled = Vec::new();
    scope.set_enabled_in(workspace.root(), &mut disabled, &keys[0], false);
    assert_eq!(
        effective(&disabled).skill("skill:same").unwrap().name,
        "Public"
    );
    scope.set_enabled_in(workspace.root(), &mut disabled, &keys[1], false);
    assert_eq!(
        effective(&disabled).skill("skill:same").unwrap().name,
        "Codex"
    );
    scope.set_enabled_in(workspace.root(), &mut disabled, &keys[0], true);
    assert_eq!(
        effective(&disabled).skill("skill:same").unwrap().name,
        "Quench"
    );
    let mut legacy = vec!["skill:same".into()];
    scope.set_enabled_in(workspace.root(), &mut legacy, &keys[1], true);
    assert!(scope.enabled_in(workspace.root(), &legacy, &keys[1]));
    assert!(!scope.enabled_in(workspace.root(), &legacy, &keys[0]));
    assert_eq!(
        effective(&legacy).skill("skill:same").unwrap().name,
        "Public"
    );
    assert!(delete_at(&trusted_home, &quench, &keys[1]).is_err());
    assert!(
        std::fs::read_to_string(shared.join("same/SKILL.md"))
            .unwrap()
            .contains("body Public")
    );
    assert!(
        std::fs::read_to_string(codex.join("same/SKILL.md"))
            .unwrap()
            .contains("body Codex")
    );
}

#[cfg(windows)]
#[test]
fn windows_skill_home_resolves_real_dos_names_for_writes_and_discovery() {
    use windows_sys::Win32::Storage::FileSystem::GetShortPathNameW;
    let fixture = tempfile::tempdir().unwrap();
    let root = WorkspaceRoot::new(fixture.path()).unwrap();
    let long = root.root().join("My isolated long skill profile");
    std::fs::create_dir(&long).unwrap();
    let short = windows_name(&long, GetShortPathNameW).unwrap();
    // NTFS volumes may disable 8.3 generation; ReFS has no short aliases.
    if short == long {
        eprintln!("8.3 generation unavailable on the test volume");
        return;
    }
    let actual = checked_windows_home(&short).expect("reject redirects, not real DOS names");
    assert_eq!(actual, long);
    let (base, native) = target_at(&root, &SkillScope::Global, Some(&actual)).unwrap();
    let skill = save_at(&base, &native, None, "DOS home", "", "isolated").unwrap();
    let roots = [(SkillSource::User, actual.join(".quench/skills"))];
    let found = SkillSet::management_at(&root, &SkillScope::Global, Some(&actual), &roots);
    assert!(found.skill(&skill.id).unwrap().managed);
    assert!(delete_at(&base, &native, &skill.id).unwrap());
}

#[cfg(windows)]
#[test]
fn windows_skill_home_rejects_a_real_junction_its_descendants_and_parent_traversal() {
    let fixture = tempfile::tempdir().unwrap();
    let root = WorkspaceRoot::new(fixture.path()).unwrap();
    let target = root.root().join("untrusted target");
    let link = root.root().join("linked profile");
    std::fs::create_dir_all(target.join("nested")).unwrap();
    // Creating a local directory junction does not need symlink privileges.
    let status = std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command",
            "$ErrorActionPreference='Stop'; New-Item -Type Junction -Path $env:QUENCH_TEST_JUNCTION -Target $env:QUENCH_TEST_TARGET | Out-Null"])
        .env("QUENCH_TEST_JUNCTION", &link)
        .env("QUENCH_TEST_TARGET", &target)
        .status().unwrap();
    assert!(status.success());
    assert_eq!(dunce::canonicalize(&link).unwrap(), target);
    assert!(checked_windows_home(&link).is_none());
    assert!(checked_windows_home(&link.join("nested")).is_none());
    assert!(checked_windows_home(&target.join("nested/..")).is_none());
    assert!(!target.join(".quench").exists());
}

#[test]
fn scope_crud_isolation_precedence_and_owned_documents_only() {
    let project = tempfile::tempdir().unwrap();
    let user = tempfile::tempdir().unwrap();
    let w = WorkspaceRoot::new(project.path()).unwrap();
    let home = WorkspaceRoot::new(user.path()).unwrap();
    let main = SkillScope::Agent("main".into());
    let worker = SkillScope::Agent("role:builtin:worker".into());
    let declared = vec![
        (SkillSource::Workspace, w.root().join(".quench/skills")),
        (SkillSource::User, home.root().join(".quench/skills")),
        (SkillSource::User, home.root().join(".agents/skills")),
    ];
    let library = |scope: &SkillScope| target_at(&w, scope, Some(home.root())).unwrap();
    let put = |scope: &SkillScope, name: &str, content: &str| {
        let (b, d) = library(scope);
        save_at(&b, &d, None, name, "description", content).unwrap()
    };
    let external = declared[2].1.join("external/SKILL.md");
    std::fs::create_dir_all(external.parent().unwrap()).unwrap();
    std::fs::write(&external, "Third-party document").unwrap();
    let by_agent = |role: &str, disabled: &[String]| {
        SkillSet::for_agent_at(&w, role, disabled, Some(home.root()), &declared)
    };
    let (user_root, user_native) = library(&SkillScope::Global);
    assert!(delete_at(&user_root, &user_native, "skill:external").is_err());
    assert!(external.exists());

    let g = put(&SkillScope::Global, "Shared", "global");
    let p = put(&SkillScope::Workspace, "Shared", "project");
    let a = put(&main, "Shared", "main private");
    let s = put(&worker, "Research", "worker private");
    assert_eq!(by_agent("main", &[]).skill(&a.id).unwrap().path, a.path);
    let child = by_agent("role:builtin:worker", &[]);
    assert_eq!(child.skill(&g.id).unwrap().path, p.path);
    assert_eq!(child.skill(&s.id).unwrap().path, s.path);
    assert!(by_agent("main", &[]).skill(&s.id).is_none());
    assert!(by_agent("role:other", &[]).skill(&s.id).is_none());

    let mut d = vec![];
    main.toggle_in(w.root(), &mut d, &a.id);
    assert_eq!(by_agent("main", &d).skill(&g.id).unwrap().path, p.path);
    SkillScope::Workspace.toggle_in(w.root(), &mut d, &p.id);
    assert_eq!(by_agent("main", &d).skill(&g.id).unwrap().path, g.path);
    let legacy = vec![a.id.clone()];
    let mut exceptions = legacy.clone();
    worker.toggle_in(w.root(), &mut exceptions, &a.id);
    assert!(!main.enabled_in(w.root(), &exceptions, &a.id));
    assert!(worker.enabled_in(w.root(), &exceptions, &a.id));
    assert!(SkillScope::Workspace.enabled_in(home.root(), &d, &p.id));

    let (b, dir) = library(&worker);
    let edited = save_at(&b, &dir, Some(&s.id), "Renamed", "", "full replacement").unwrap();
    assert_eq!(s.path, edited.path);
    assert_eq!(
        read_editable_skill(&b, edited).unwrap().1,
        "full replacement"
    );
    let sidecar = s.path.with_file_name("notes.txt");
    std::fs::write(&sidecar, "keep").unwrap();
    delete_at(&b, &dir, &s.id).unwrap();
    assert!(sidecar.exists() && !s.path.exists() && a.path.exists() && g.path.exists());
    assert!(by_agent("role:builtin:worker", &[]).skill(&s.id).is_none());

    let (b, dir) = library(&SkillScope::Agent("role:../../escape".into()));
    assert!(dir.starts_with(b.root().join(".quench/agents")));
    assert!(
        !dir.components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
    );
}
