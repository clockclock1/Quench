use std::{env, fs, process::ExitCode};

fn main() -> ExitCode {
    let mut args = env::args_os().skip(1);
    let path = match (args.next(), args.next()) {
        (Some(path), None) => path,
        _ => {
            eprintln!("usage: line-label <file>");
            return ExitCode::from(2);
        }
    };
    let content = match fs::read_to_string(path) {
        Ok(content) => content,
        Err(_) => {
            eprintln!("error: could not read input");
            return ExitCode::from(1);
        }
    };
    for (index, raw) in content.lines().enumerate() {
        let line = raw.trim();
        if !line.is_empty() {
            println!("{}: {line}", index + 1);
        }
    }
    ExitCode::SUCCESS
}
