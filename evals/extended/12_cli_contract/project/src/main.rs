use std::{env, fs};

fn main() {
    let path = env::args().nth(1).expect("expected a file");
    let raw = fs::read_to_string(path).expect("read file");
    print!("{raw}");
}
