use std::fs;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();

    // Usage:
    //   contextor <input.md> [-o <output.md>]
    //   contextor                # read stdin, write stdout
    let mut input_path: Option<PathBuf> = None;
    let mut output_path: Option<PathBuf> = None;

    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "-o" | "--output" => {
                i += 1;
                if i >= args.len() {
                    eprintln!("error: missing value for {}", args[i - 1]);
                    return ExitCode::FAILURE;
                }
                output_path = Some(PathBuf::from(&args[i]));
            }
            other if other.starts_with('-') && other.len() > 1 => {
                eprintln!("error: unknown flag {other}");
                return ExitCode::FAILURE;
            }
            path => {
                if input_path.is_some() {
                    eprintln!("error: multiple input paths given");
                    return ExitCode::FAILURE;
                }
                input_path = Some(PathBuf::from(path));
            }
        }
        i += 1;
    }

    let input = match &input_path {
        Some(p) => match fs::read_to_string(p) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("error: cannot read {}: {e}", p.display());
                return ExitCode::FAILURE;
            }
        },
        None => {
            let mut buf = String::new();
            if let Err(e) = std::io::stdin().read_to_string(&mut buf) {
                eprintln!("error: cannot read stdin: {e}");
                return ExitCode::FAILURE;
            }
            buf
        }
    };

    let output = contextor::strip_tool_blocks(&input);

    match &output_path {
        Some(p) => match fs::write(p, &output) {
            Ok(()) => {
                eprintln!("wrote {}", p.display());
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("error: cannot write {}: {e}", p.display());
                ExitCode::FAILURE
            }
        },
        None => {
            let mut stdout = std::io::stdout().lock();
            if let Err(e) = stdout.write_all(output.as_bytes()) {
                eprintln!("error: cannot write stdout: {e}");
                return ExitCode::FAILURE;
            }
            ExitCode::SUCCESS
        }
    }
}
