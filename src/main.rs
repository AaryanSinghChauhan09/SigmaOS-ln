#![forbid(unsafe_code)]
use sigmaos_ln::{ln, LnOpts};
use std::env;
use std::io::{self, Write};
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.iter().any(|a| a == "--help" || a == "--version") {
        println!("Usage: ln [OPTION]... [-T] TARGET LINK_NAME\n  or:  ln [OPTION]... TARGET\n  or:  ln [OPTION]... TARGET... DIRECTORY\n  or:  ln [OPTION]... -t DIRECTORY TARGET...\n\nMake links between files.\n\n  -s, --symbolic   make symbolic links instead of hard links\n  -f, --force      remove existing destination files\n  -n, --no-dereference  treat LINK_NAME as a normal file if it is a symlink\n  -v, --verbose    print name of each linked file\n  -T, --no-target-directory  treat LINK_NAME as a normal file always\n  -t, --target-directory=DIRECTORY  link all TARGETs into DIRECTORY\n      --help        display this help and exit\n      --version     output version information and exit");
        return ExitCode::SUCCESS;
    }
    let mut o = LnOpts::default();
    let mut pos: Vec<String> = Vec::new();
    let mut i = 0;
    let mut no_target_dir = false;
    let mut target_dir: Option<String> = None;
    while i < args.len() {
        let a = &args[i];
        match a.as_str() {
            "-s" | "--symbolic" => o.symbolic = true,
            "-f" | "--force" => o.force = true,
            "-n" | "--no-dereference" => o.no_deref = true,
            "-v" | "--verbose" => o.verbose = true,
            "-T" | "--no-target-directory" => no_target_dir = true,
            "-t" | "--target-directory" => {
                i += 1;
                if i < args.len() {
                    target_dir = Some(args[i].clone());
                }
            }
            s if s.starts_with("--target-directory=") => target_dir = Some(s[19..].to_string()),
            s if s.starts_with('-') && s.len() > 1 => {
                let mut ok = true;
                for c in s[1..].chars() {
                    match c {
                        's' => o.symbolic = true,
                        'f' => o.force = true,
                        'n' => o.no_deref = true,
                        'v' => o.verbose = true,
                        'T' => no_target_dir = true,
                        't' => {
                            eprintln!("ln: option requires an argument -- 't'");
                            return ExitCode::from(1);
                        }
                        _ => ok = false,
                    }
                }
                if !ok {
                    eprintln!("ln: invalid option -- '{}'", &s[1..2]);
                    eprintln!("Try 'ln --help' for more information.");
                    return ExitCode::from(1);
                }
            }
            _ => pos.push(a.clone()),
        }
        i += 1;
    }
    if let Some(d) = target_dir {
        // append dir as last operand semantics: link all pos into d
        let mut full = pos.clone();
        full.push(d);
        pos = full;
    }
    if pos.len() < 2 {
        eprintln!("ln: missing operand");
        eprintln!("Try 'ln --help' for more information.");
        return ExitCode::from(1);
    }
    let _ = no_target_dir;
    let _ = o.target_dir;
    match ln(&pos, &o) {
        Ok(made) => {
            if o.verbose {
                for (t, d) in made {
                    let _ = writeln!(io::stdout(), "'{t}' -> '{d}'");
                }
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            let _ = writeln!(io::stderr(), "ln: failed to create link: {e}");
            ExitCode::from(1)
        }
    }
}
