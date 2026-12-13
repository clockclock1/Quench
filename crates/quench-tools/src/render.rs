//! Local renderer launcher for programmer-theme files (Markdown / HTML).
//!
//! GPUI ships no web view, so the desktop shell cannot render `.md` or `.html`
//! itself. The theme file may instead declare a *renderer* command
//! (`render.renderer`), an argv template such as
//!
//! ```text
//! pandoc {path} -o index.html --standalone
//! ```
//!
//! which [`renderer_for`] turns into a [`ThemeRenderCommand`] for the workspace
//! file being previewed. Placeholder expansion is applied *after* the path has
//! been resolved through [`WorkspaceRoot::resolve_existing`], so a renderer can
//! never be pointed at a path outside the sandbox.
//!
//! Nothing here writes to the workspace or interprets the output: the caller
//! decides whether the produced artefacts are displayed.

use std::ffi::OsStr;
use std::path::Path;
use std::process::{Command, Stdio};

use tracing::debug;

use crate::error::ToolError;
use crate::sandbox::WorkspaceRoot;

/// Placeholder replaced by the resolved absolute file path in a renderer template.
pub const PLACEHOLDER_PATH: &str = "{path}";

/// Placeholder replaced by the 1-based line number (empty when there is none).
pub const PLACEHOLDER_LINE: &str = "{line}";

/// File extensions the local renderer is allowed to open.
///
/// Markdown sources and HTML documents share one pipeline: both are converted
/// to a standalone HTML page before a browser displays them.
pub const RENDERABLE_EXTENSIONS: &[&str] = &["md", "markdown", "mdx", "html", "htm"];

/// Windows process-creation flag that suppresses the console window
/// (`CREATE_NO_WINDOW`); unnamed here so the crate keeps building on Unix.
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// A resolved local renderer invocation: program plus fully expanded arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThemeRenderCommand {
    /// Executable to launch (first token of the configured template).
    pub program: String,
    /// Arguments, with `{path}` / `{line}` already substituted.
    pub args: Vec<String>,
}

/// Returns `true` when `path` ends in one of [`RENDERABLE_EXTENSIONS`].
///
/// The comparison is ASCII case-insensitive, so `README.MD` and `page.HTML`
/// both render. A path without an extension is never renderable.
pub fn is_renderable(path: &Path) -> bool {
    let Some(extension) = path.extension().and_then(OsStr::to_str) else {
        return false;
    };
    RENDERABLE_EXTENSIONS
        .iter()
        .any(|candidate| extension.eq_ignore_ascii_case(candidate))
}

/// Expands a renderer template into a [`ThemeRenderCommand`].
///
/// `template` is split on whitespace; the first token is the program, the rest
/// are argument templates. Every `{path}` / `{line}` placeholder is substituted
/// verbatim, so an executable living under a path containing spaces must be
/// written as a placeholder (`"{path}"` as a *program* token is substituted too)
/// rather than relying on shell quoting — no shell is involved.
///
/// Returns `None` when the template is blank or its first token is empty.
pub fn expand_template(
    template: &str,
    path: &Path,
    line: Option<u32>,
) -> Option<ThemeRenderCommand> {
    let mut parts = template.split_whitespace();
    let program = parts.next()?.to_string();
    let path_text = path.display().to_string();
    let line_text = line.map(|line| line.to_string()).unwrap_or_default();
    let expand = |token: &str| {
        token
            .replace(PLACEHOLDER_PATH, &path_text)
            .replace(PLACEHOLDER_LINE, &line_text)
    };
    let program = expand(&program);
    if program.is_empty() {
        return None;
    }
    Some(ThemeRenderCommand {
        program,
        args: parts.map(expand).collect(),
    })
}

/// Builds the renderer invocation for one workspace file, if one is configured.
///
/// `rel_path` (absolute or workspace-relative) is resolved through
/// [`WorkspaceRoot::resolve_existing`] before anything is expanded, which also
/// rejects `..`-escaping and symlink-escaping paths. `is_custom` is the raw
/// `render.renderer` value from `theme.json`.
///
/// Returns `None` when no renderer is configured, when the configured template
/// is blank, when the file's extension is not in [`RENDERABLE_EXTENSIONS`], or
/// when the path cannot be proven to live inside `workspace`.
pub fn renderer_for(
    workspace: &WorkspaceRoot,
    rel_path: &Path,
    is_custom: Option<&str>,
) -> Option<ThemeRenderCommand> {
    let template = is_custom?.trim();
    if template.is_empty() || !is_renderable(rel_path) {
        return None;
    }
    let resolved = match workspace.resolve_existing(rel_path) {
        Ok(resolved) => resolved,
        Err(error) => {
            debug!(
                path = %rel_path.display(),
                error = %error,
                "renderer_for: path rejected by the workspace sandbox"
            );
            return None;
        }
    };
    expand_template(template, &resolved, None)
}

/// Launches a renderer detached from Quench and returns the child's pid.
///
/// stdin/stdout/stderr are all null and, on Windows, the process is created with
/// `CREATE_NO_WINDOW`, so no console flashes and no handle ties the renderer to
/// Quench's lifetime. The child is never waited on; a missing program surfaces as
/// [`ToolError::Execution`].
pub fn spawn_renderer(command: &ThemeRenderCommand) -> Result<u32, ToolError> {
    if command.program.trim().is_empty() {
        return Err(ToolError::Execution(
            "renderer command is empty".to_string(),
        ));
    }
    let mut child = Command::new(&command.program);
    child
        .args(&command.args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        child.creation_flags(CREATE_NO_WINDOW);
    }
    let child = child.spawn().map_err(|error| {
        ToolError::Execution(format!(
            "could not launch renderer `{}`: {error}",
            command.program
        ))
    })?;
    let pid = child.id();
    debug!(pid, program = %command.program, "spawned local renderer");
    Ok(pid)
}
#[cfg(test)]
mod tests {
    use super::*;

    fn workspace_fixture() -> (tempfile::TempDir, WorkspaceRoot) {
        let dir = tempfile::tempdir().expect("temp dir");
        let workspace = dir.path().join("ws");
        std::fs::create_dir_all(&workspace).expect("mkdir workspace");
        std::fs::write(workspace.join("README.md"), "# hi\n").expect("write md");
        std::fs::write(workspace.join("page.HTML"), "<p>hi</p>\n").expect("write html");
        std::fs::write(workspace.join("notes.txt"), "plain\n").expect("write txt");
        let root = WorkspaceRoot::new(&workspace).expect("workspace root");
        (dir, root)
    }

    #[test]
    fn extensions_are_classified_case_insensitively() {
        assert!(is_renderable(Path::new("README.md")));
        assert!(is_renderable(Path::new("docs/guide.markdown")));
        assert!(is_renderable(Path::new("src/component.mdx")));
        assert!(is_renderable(Path::new("site/index.html")));
        assert!(is_renderable(Path::new("site/legacy.HTM")));
        assert!(is_renderable(Path::new("SHOUTING.MD")));

        assert!(!is_renderable(Path::new("notes.txt")));
        assert!(!is_renderable(Path::new("main.rs")));
        assert!(!is_renderable(Path::new("README")));
        assert!(!is_renderable(Path::new(".md")));
    }

    #[test]
    fn the_renderable_extension_list_is_what_the_brief_asks_for() {
        assert_eq!(
            RENDERABLE_EXTENSIONS,
            &["md", "markdown", "mdx", "html", "htm"]
        );
    }

    #[test]
    fn templates_expand_path_and_line_placeholders() {
        let expanded = expand_template(
            "pandoc {path} -o out.html --standalone",
            Path::new("/tmp/ws/README.md"),
            None,
        )
        .expect("expandable template");
        assert_eq!(expanded.program, "pandoc");
        assert_eq!(
            expanded.args,
            vec![
                "/tmp/ws/README.md".to_string(),
                "-o".to_string(),
                "out.html".to_string(),
                "--standalone".to_string()
            ]
        );

        let with_line = expand_template("code -g {path}:{line}", Path::new("a.md"), Some(42))
            .expect("expandable template");
        assert_eq!(with_line.program, "code");
        assert_eq!(
            with_line.args,
            vec!["-g".to_string(), "a.md:42".to_string()]
        );
        // An empty template yields nothing to run.
        assert!(expand_template("   ", Path::new("a.md"), None).is_none());
    }

    #[test]
    fn renderer_for_builds_a_command_for_a_renderable_file() {
        let (_dir, root) = workspace_fixture();
        let command = renderer_for(
            &root,
            Path::new("README.md"),
            Some("pandoc {path} -o index.html"),
        )
        .expect("renderer configured");
        assert_eq!(command.program, "pandoc");
        let resolved = root.resolve_existing("README.md").expect("resolved");
        assert_eq!(
            command.args,
            vec![
                resolved.display().to_string(),
                "-o".to_string(),
                "index.html".to_string()
            ]
        );

        // Extension matching is case-insensitive for real files too.
        assert!(renderer_for(&root, Path::new("page.HTML"), Some("open {path}")).is_some());
    }

    #[test]
    fn renderer_for_returns_none_without_configuration_or_a_renderable_extension() {
        let (_dir, root) = workspace_fixture();
        assert!(
            renderer_for(&root, Path::new("README.md"), None).is_none(),
            "no renderer configured"
        );
        assert!(
            renderer_for(&root, Path::new("README.md"), Some("  ")).is_none(),
            "blank template"
        );
        assert!(
            renderer_for(&root, Path::new("notes.txt"), Some("open {path}")).is_none(),
            "not a renderable extension"
        );
    }

    #[test]
    fn renderer_for_returns_none_when_the_path_escapes_the_workspace() {
        let dir = tempfile::tempdir().expect("temp dir");
        let workspace = dir.path().join("ws");
        std::fs::create_dir_all(&workspace).expect("mkdir workspace");
        std::fs::write(dir.path().join("outside.md"), "# escaped\n").expect("write outside");

        let root = WorkspaceRoot::new(&workspace).expect("workspace root");
        assert!(renderer_for(&root, Path::new("../outside.md"), Some("open {path}")).is_none());
        assert!(
            renderer_for(&root, &dir.path().join("outside.md"), Some("open {path}")).is_none(),
            "an absolute path outside the workspace is rejected too"
        );
    }

    #[test]
    fn spawning_a_missing_program_is_an_execution_error() {
        let command = ThemeRenderCommand {
            program: "quench-definitely-missing-renderer-8403".to_string(),
            args: vec!["README.md".to_string()],
        };
        let outcome = spawn_renderer(&command);
        assert!(
            matches!(outcome, Err(ToolError::Execution(_))),
            "expected an Execution error, got {outcome:?}"
        );

        let empty = ThemeRenderCommand {
            program: "  ".to_string(),
            args: Vec::new(),
        };
        assert!(matches!(
            spawn_renderer(&empty),
            Err(ToolError::Execution(_))
        ));
    }
}
