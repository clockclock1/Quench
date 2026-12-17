use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU32, Ordering};

static NEXT: AtomicU32 = AtomicU32::new(0);

struct Fixture(PathBuf);

impl Fixture {
    fn new(name: &str, content: &[u8]) -> Self {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join(format!(
                "eval-input-{}-{}-{name}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, content).unwrap();
        Self(path)
    }

    fn run(&self) -> Output {
        command().arg(&self.0).output().unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn command() -> Command {
    Command::new(env!("CARGO_BIN_EXE_line-label"))
}

fn error(out: Output, status: i32, stderr: &[u8]) {
    assert_eq!(out.status.code(), Some(status));
    assert_eq!(out.stdout, b"");
    assert_eq!(out.stderr, stderr);
}

#[test]
fn preserves_original_line_numbers_and_handles_unicode_path_and_text() {
    let input = Fixture::new(
        "目录 alphá.txt",
        "   Ada  \r\n \t \r\n café ☕ \n\t最后".as_bytes(),
    );
    let output = input.run();
    assert!(output.status.success());
    assert_eq!(output.stdout, "1: Ada\n3: café ☕\n4: 最后\n".as_bytes());
    assert_eq!(output.stderr, b"");
}

#[test]
fn whitespace_only_file_prints_nothing() {
    let output = Fixture::new("blank.txt", b"   \n\t\r\n").run();
    assert!(output.status.success());
    assert_eq!(output.stdout, b"");
    assert_eq!(output.stderr, b"");
}

#[test]
fn rejects_missing_or_extra_arguments_without_continuing() {
    let usage = b"usage: line-label <file>\n";
    error(command().output().unwrap(), 2, usage);
    let input = Fixture::new("valid.txt", b"valid\n");
    error(
        command().arg(&input.0).arg("extra").output().unwrap(),
        2,
        usage,
    );
}

#[test]
fn unreadable_and_invalid_utf8_exit_without_partial_output() {
    let message = b"error: could not read input\n";
    // The directory always exists and cannot be read as a file.
    error(
        command().arg(env!("CARGO_MANIFEST_DIR")).output().unwrap(),
        1,
        message,
    );
    error(
        Fixture::new("invalid.txt", b"first valid line\n\xff").run(),
        1,
        message,
    );
}
