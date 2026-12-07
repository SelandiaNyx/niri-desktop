use std::env;
use std::process;

use selandia_studio::{parse_studio_cli, run_studio};

fn main() {
    let raw_args: Vec<String> = env::args().skip(1).collect();
    let parsed = match parse_studio_cli(&raw_args) {
        Ok(args) => args,
        Err(err) => {
            eprintln!("selandia-studio CLI error: {err}");
            process::exit(2);
        }
    };

    if let Err(err) = run_studio(parsed) {
        eprintln!("selandia-studio error: {err}");
        process::exit(1);
    }
}
