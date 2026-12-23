use quench_core::{
    AppSettings, FileSettingsStore, McpServerConfig, SettingsStore, import_mcp_file,
    preview_external_mcp_json,
};
use tempfile::tempdir;

#[test]
fn selected_file_round_trips_windows_argv_env_headers_and_oauth_without_starting_anything() {
    let home = tempdir().unwrap();
    let file = home.path().join("mcp.json");
    std::fs::write(&file,r#"{"servers":{
        "demo":{"type":"stdio","command":"\"C:\\Program Files\\Demo\\no-such.exe\"","args":["","a b","a\"b","C:\\path with space\\"],"env":{"DEMO":"abc"}},
        "web":{"type":"streamable-http","url":"https://invalid.example/mcp","headers":{"Authorization":"Bearer fake-for-test"},"oauth_enabled":true,"oauth_client_id":"demo"}
    }}"#).unwrap();
    let report = import_mcp_file(&file);
    assert!(report.issues.is_empty(), "{:?}", report.issues);
    let local = &report.mcp_servers[0];
    assert_eq!(local.command, r"C:\Program Files\Demo\no-such.exe");
    assert_eq!(local.args, ["", "a b", "a\"b", "C:\\path with space\\"]);
    assert_eq!(local.env["DEMO"], "abc");
    assert_eq!(
        report.mcp_servers[1].headers["Authorization"],
        "Bearer fake-for-test"
    );
    assert!(report.mcp_servers[1].oauth_enabled);
    let store = FileSettingsStore::open(home.path().join("profile"));
    assert!(store.load_settings().unwrap().is_none());
    let expected = report.mcp_servers;
    assert!(expected.iter().all(|s| s.disabled));
    store
        .save_settings(&AppSettings {
            mcp_servers: expected.clone(),
            ..AppSettings::default()
        })
        .unwrap();
    assert_eq!(
        store.load_settings().unwrap().unwrap().mcp_servers,
        expected
    );
}

#[test]
fn mixed_entries_get_individual_diagnostics_and_conflicts_never_replace_existing() {
    let mut p = preview_external_mcp_json(
        r#"{"mcpServers":{
        "OK":{"command":"other"},"new":{"command":"unused","disabled":true},"bad":{"command":"unused","args":[false]},
        "bad-header":{"url":"https://example.invalid/path","headers":{"X":"do-not-echo\nvalue"}},
        "legacy":{"type":"sse","url":"https://example.invalid/hidden?credential=do-not-echo"},
        "no-name!":{"env":{}}, "templated":{"command":"unused","args":["\u0024{input:secret}"]}
    }}"#,
    );
    p.retain_new(&[McpServerConfig::new("ok", "original", Vec::<String>::new())]);
    assert_eq!(p.mcp_servers.len(), 1);
    assert_eq!(p.mcp_servers[0].name, "new");
    assert!(p.mcp_servers[0].disabled);
    assert_eq!(p.issues.len(), 6);
    let msg = p.issues.join(" ");
    assert!(!msg.contains("do-not-echo"));
    assert!(msg.contains("duplicate"));
    assert!(msg.contains("legacy SSE"));
}
#[test]
fn bom_and_duplicate_json_keys_and_malformed_documents_are_not_misreported_as_missing_files() {
    let good = "\u{FEFF}{\"servers\":{\"x\":{\"command\":\"unused\"}}}";
    assert_eq!(preview_external_mcp_json(good).mcp_servers.len(), 1);
    for s in [
        r#"{"servers":{"key":{"command":"first"},"key":{"command":"second"}}}"#,
        r#"{"servers":[]}"#,
        "{",
        r#"{"unrelated":{}}"#,
    ] {
        let r = preview_external_mcp_json(s);
        assert!(r.mcp_servers.is_empty());
        assert!(!r.issues.is_empty());
    }
}

#[test]
fn visual_editor_argv_preserves_quoted_windows_paths_and_empty_arguments() {
    use quench_core::parse_mcp_editor_args as parse;
    assert_eq!(
        parse(r#"-y "C:\Program Files\a" "" C:\Lo\a "a\"b""#).unwrap(),
        ["-y", r"C:\Program Files\a", "", r"C:\Lo\a", "a\"b"]
    );
    assert_eq!(
        parse(r#"["a b","C:\\path\\"]"#).unwrap(),
        ["a b", "C:\\path\\"]
    );
    assert!(parse(r#""unfinished"#).is_err());
    assert!(parse(r#"["a",7]"#).is_err());
}

#[test]
fn native_array_preview_is_additive_disabled_and_does_not_echo_credentials() {
    let existing = McpServerConfig::new("keep", "never-launched", ["old"]);
    let raw = r#"[{"name":"keep","command":"other"},{"name":"new","command":"dummy","env":{"TOKEN":"fake-token"}},{"name":"!","command":"fake-token"}]"#;
    let mut preview = preview_external_mcp_json(raw);
    preview.retain_new(std::slice::from_ref(&existing));
    assert_eq!(preview.mcp_servers.len(), 1);
    assert!(preview.mcp_servers[0].disabled);
    assert_eq!(preview.mcp_servers[0].env["TOKEN"], "fake-token");
    assert!(!preview.issues.join(" ").contains("fake-token"));
    assert!(!format!("{preview:?}").contains("fake-token"));
}
