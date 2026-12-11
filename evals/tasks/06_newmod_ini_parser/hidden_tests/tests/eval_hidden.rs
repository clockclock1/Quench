use eval_task_06::ini::{IniError, parse_ini};

#[test]
fn hidden_parses_sections_and_keys() {
    let doc = parse_ini("root=1\n[server]\nhost = localhost\nport = 8080\n").expect("valid");
    assert_eq!(doc.get("", "root"), Some("1"));
    assert_eq!(doc.get("server", "host"), Some("localhost"));
    assert_eq!(doc.get("server", "port"), Some("8080"));
    assert_eq!(doc.get("server", "root"), None);
}

#[test]
fn hidden_skips_comments_and_blank_lines() {
    let doc = parse_ini("; leading comment\n\n# another\n[db]\n  user = admin  \n").expect("valid");
    assert_eq!(doc.get("db", "user"), Some("admin"));
}

#[test]
fn hidden_keeps_last_duplicate() {
    let doc = parse_ini("[a]\nk=1\nk=2\n").expect("valid");
    assert_eq!(doc.get("a", "k"), Some("2"));
}

#[test]
fn hidden_value_may_contain_equals() {
    let doc = parse_ini("[net]\nurl = https://example.test/?a=b\n").expect("valid");
    assert_eq!(doc.get("net", "url"), Some("https://example.test/?a=b"));
}

#[test]
fn hidden_reports_invalid_line_number() {
    let err = parse_ini("[a]\nk=1\nnot a pair\n").expect_err("invalid line");
    assert_eq!(
        err,
        IniError::InvalidLine {
            line: 3,
            text: "not a pair".to_string()
        }
    );
}

#[test]
fn hidden_reports_unclosed_section() {
    let err = parse_ini("[broken\nk=1\n").expect_err("unclosed section");
    assert_eq!(
        err,
        IniError::InvalidLine {
            line: 1,
            text: "[broken".to_string()
        }
    );
}

#[test]
fn hidden_section_order_is_first_appearance() {
    let doc = parse_ini("top=1\n[b]\nk=2\n[a]\nk=3\n[b]\nk=4\n").expect("valid");
    assert_eq!(doc.sections(), vec!["", "b", "a"]);
    assert_eq!(doc.get("b", "k"), Some("4"));
}

#[test]
fn hidden_error_displays() {
    let message = IniError::InvalidLine {
        line: 2,
        text: "oops".to_string(),
    }
    .to_string();
    assert!(message.contains("2"), "display should mention the line: {message}");
    assert!(message.contains("oops"), "display should mention the text: {message}");
}
