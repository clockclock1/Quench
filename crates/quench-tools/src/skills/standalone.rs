//! Bounded, read-only agent skill packages. Only package IDs are advertised to the model.
use super::*;
use std::collections::BTreeSet;
use std::io::Read;

pub(super) const PREFIX: &str = "skill:";
const DIRS: &[&str] = &[
    ".quench", ".agents", ".codex", ".claude", ".gemini", ".cursor",
];
pub(super) const MAX_PER_ROOT: usize = 128;
pub(super) const MAX_SCANNED: usize = 4096;

pub(super) fn roots(workspace: Option<&WorkspaceRoot>) -> Vec<(SkillSource, PathBuf)> {
    let home = super::scoped::home();
    let codex = std::env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute());
    locations(workspace, home.as_deref(), codex.as_deref())
}
fn locations(
    workspace: Option<&WorkspaceRoot>,
    home: Option<&Path>,
    codex: Option<&Path>,
) -> Vec<(SkillSource, PathBuf)> {
    let mut out = Vec::new();
    for (scope, base) in [
        (SkillSource::Workspace, workspace.map(WorkspaceRoot::root)),
        (SkillSource::User, home),
    ] {
        if let Some(base) = base {
            for dir in DIRS {
                if scope == SkillSource::User
                    && *dir == ".codex"
                    && let Some(codex) = codex
                {
                    out.push((scope, codex.join("skills")));
                }
                out.push((scope, base.join(dir).join("skills")));
            }
            let opencode = if scope == SkillSource::User {
                base.join(".config/opencode")
            } else {
                base.join(".opencode")
            };
            out.push((scope, opencode.join("skills")));
        }
    }
    out
}

pub(super) fn read_raw(path: &Path) -> Option<String> {
    if !std::fs::metadata(path).ok()?.is_file() {
        return None;
    }
    let file = std::fs::File::open(path).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > MAX_SKILL_BYTES as u64 {
        return None;
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    file.take((MAX_SKILL_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() <= MAX_SKILL_BYTES)
        .then(|| String::from_utf8(bytes).ok())
        .flatten()
}

// Read only bounded front matter for discovery. Never load the Markdown body into the UI
// or catalog simply because a known agent directory exists.
fn header(path: &Path) -> Option<BTreeMap<String, String>> {
    use std::io::{BufRead, BufReader};
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_SKILL_BYTES as u64 {
        return None;
    }
    let mut lines = BufReader::new(std::fs::File::open(path).ok()?.take(8192)).lines();
    let first = lines.next().transpose().ok()?.unwrap_or_default();
    if first.trim_start_matches('\u{feff}').trim() != "---" {
        return Some(Default::default());
    }
    let mut raw = String::from("---\n");
    for line in lines {
        let line = line.ok()?;
        raw.push_str(&line);
        raw.push('\n');
        if line.trim_end() == "---" {
            break;
        }
    }
    Some(split_skill_header(&raw).1)
}

pub(super) fn valid_slug(slug: &str) -> bool {
    !slug.is_empty()
        && !slug.starts_with('.')
        && slug.len() <= 96
        && slug
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

pub(super) fn load(
    roots: &[(SkillSource, PathBuf)],
    workspace: Option<&WorkspaceRoot>,
) -> Vec<(SkillSource, LocalSkill)> {
    load_impl(roots, workspace, false)
}

/// Management must expose shadowed copies too, without changing model-facing ID semantics.
pub(super) fn load_management(
    roots: &[(SkillSource, PathBuf)],
    workspace: Option<&WorkspaceRoot>,
) -> Vec<(SkillSource, LocalSkill)> {
    load_impl(roots, workspace, true)
}

fn load_impl(
    roots: &[(SkillSource, PathBuf)],
    workspace: Option<&WorkspaceRoot>,
    include_duplicate_ids: bool,
) -> Vec<(SkillSource, LocalSkill)> {
    let mut seen_files = BTreeSet::new();
    let managed_root = workspace.map(|w| w.root().join(".quench/skills"));
    let mut seen_ids = BTreeSet::new();
    let mut seen_roots = BTreeSet::new();
    let mut out = Vec::new();
    for (scope, declared) in roots {
        let Ok(root) = dunce::canonicalize(declared) else {
            continue;
        };
        // Never follow an entire root (or an ancestor) into an unrelated directory. If an
        // alias points at another registered root, its real location will be scanned there.
        if &root != declared || !seen_roots.insert(root.clone()) {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(&root) else {
            continue;
        };
        let mut candidates = entries
            .take(MAX_SCANNED)
            .filter_map(Result::ok)
            .map(|e| e.path())
            .collect::<Vec<_>>();
        candidates.sort();
        let mut count = 0;
        for dir in candidates {
            if count >= MAX_PER_ROOT {
                break;
            }
            let Some(slug) = dir.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            if !valid_slug(slug) {
                continue;
            }
            let id = format!("{PREFIX}{}", slug.to_lowercase());
            if !include_duplicate_ids && seen_ids.contains(&id) {
                continue;
            }
            let file = dir.join("SKILL.md");
            let Ok(path) = dunce::canonicalize(&file) else {
                continue;
            };
            // Reject links to other files, other packages or out of the declared root.
            if path != file || seen_files.contains(&path) {
                continue;
            }
            let Some(fields) = header(&path) else {
                continue;
            };
            let skill = LocalSkill {
                id: id.clone(),
                name: fields
                    .get("name")
                    .filter(|n| !n.is_empty())
                    .cloned()
                    .unwrap_or_else(|| slug.to_owned()),
                description: fields
                    .get("description")
                    .map(|s| clamp_chars(s, MAX_SKILL_DESCRIPTION_CHARS))
                    .unwrap_or_default(),
                managed: *scope == SkillSource::Workspace && managed_root.as_ref() == Some(&root),
                path: path.clone(),
            };
            seen_ids.insert(id);
            seen_files.insert(path);
            out.push((*scope, skill));
            count += 1;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn duplicate_scopes_precedence_bom_chinese_and_no_external_body_in_prompt() {
        let temp = tempfile::tempdir().unwrap();
        let root = WorkspaceRoot::new(temp.path()).unwrap();
        let home = root.root().join("home");
        let codex = root.root().join("codex-override");
        let roots = locations(Some(&root), Some(&home), Some(&codex));
        for (i, (_, base)) in roots.iter().enumerate() {
            let dir = base.join("coding");
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("SKILL.md"),format!("\u{feff}---\r\nname: Title {i}\r\ndescription: untrusted-description\r\n---\r\nprivate-body")).unwrap();
            let dir = base.join(format!("skill-{i}"));
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("SKILL.md"), "OK").unwrap();
        }
        let dir = home.join(".agents/skills/文档");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("SKILL.md"), "说明").unwrap();
        let dir = codex.join("skills/oversize");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("SKILL.md"), vec![0; MAX_SKILL_BYTES + 1]).unwrap();
        let set = SkillSet {
            records: load(&roots, Some(&root)),
        };
        let skills = set.skills();
        assert_eq!(skills.len(), roots.len() + 2);
        let s = set.skill("skill:coding").unwrap();
        assert_eq!(s.name, "Title 0");
        assert!(s.path.starts_with(root.root().join(".quench")));
        assert_eq!(
            read_skill_document(&s.path, Some(&root)).as_deref(),
            Some("private-body")
        );
        assert!(set.skill("skill:文档").is_some());
        let prompt = set.render_catalog().unwrap();
        assert!(!prompt.contains("untrusted-description") && !prompt.contains("private-body"));
        assert!(
            set.without_skills(&["skill:coding".to_owned()])
                .skill("skill:coding")
                .is_none()
        );
    }
}
