use super::*;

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
