// SPDX-License-Identifier: GPL-3.0-or-later
//! CLI for the SigmaOS `ln` port — faithful to GNU coreutils ln:
//! getopt_long "bdfinrst:vFLPS:T" (permuting, unique-prefix long
//! options, --backup optional arg), -t directory validation at parse
//! time, verbatim argv[0] diagnostics, GNU-exact --help/--version.
#![forbid(unsafe_code)]

use sigmaos_ln::{fatal_msg, lc_messages_is_en, ln_run, LnCtx, LnParams};
use std::env;
use std::io::{self, Write};
use std::os::unix::ffi::OsStrExt;
use std::process::ExitCode;

fn prog() -> Vec<u8> {
    env::args_os()
        .next()
        .map(|s| s.as_bytes().to_vec())
        .unwrap_or_else(|| b"ln".to_vec())
}

fn stderr_write(b: &[u8]) {
    let _ = std::io::stderr().write_all(b);
}

const HELP: &str = r#"Usage: %s [OPTION]... [-T] TARGET LINK_NAME
  or:  %s [OPTION]... TARGET
  or:  %s [OPTION]... TARGET... DIRECTORY
  or:  %s [OPTION]... -t DIRECTORY TARGET...
In the 1st form, create a link to TARGET with the name LINK_NAME.
In the 2nd form, create a link to TARGET in the current directory.
In the 3rd and 4th forms, create links to each TARGET in DIRECTORY.
Create hard links by default, symbolic links with --symbolic.
By default, each destination (name of new link) should not already exist.
When creating hard links, each TARGET must exist.  Symbolic links
can hold arbitrary text; if later resolved, a relative link is
interpreted in relation to its parent directory.

Mandatory arguments to long options are mandatory for short options too.
      --backup[=CONTROL]      make a backup of each existing destination file
  -b                          like --backup but does not accept an argument
  -d, -F, --directory         allow the superuser to attempt to hard link
                                directories (note: will probably fail due to
                                system restrictions, even for the superuser)
  -f, --force                 remove existing destination files
  -i, --interactive           prompt whether to remove destinations
  -L, --logical               dereference TARGETs that are symbolic links
  -n, --no-dereference        treat LINK_NAME as a normal file if
                                it is a symbolic link to a directory
  -P, --physical              make hard links directly to symbolic links
  -r, --relative              with -s, create links relative to link location
  -s, --symbolic              make symbolic links instead of hard links
  -S, --suffix=SUFFIX         override the usual backup suffix
  -t, --target-directory=DIRECTORY  specify the DIRECTORY in which to create
                                the links
  -T, --no-target-directory   treat LINK_NAME as a normal file always
  -v, --verbose               print name of each linked file
      --help        display this help and exit
      --version     output version information and exit

The backup suffix is '~', unless set with --suffix or SIMPLE_BACKUP_SUFFIX.
The version control method may be selected via the --backup option or through
the VERSION_CONTROL environment variable.  Here are the values:

  none, off       never make backups (even if --backup is given)
  numbered, t     make numbered backups
  existing, nil   numbered if numbered backups exist, simple otherwise
  simple, never   always make simple backups

Using -s ignores -L and -P.  Otherwise, the last option specified controls
behavior when a TARGET is a symbolic link, defaulting to -P.

GNU coreutils online help: <https://www.gnu.org/software/coreutils/>
Full documentation <https://www.gnu.org/software/coreutils/ln>
or available locally via: info '(coreutils) ln invocation'
"#;

const TRANSLATION_BUGS: &str =
    "Report any translation bugs to <https://translationproject.org/team/>\n";

const VERSION: &str = "ln (GNU coreutils) 9.4\n\
Copyright (C) 2023 Free Software Foundation, Inc.\n\
License GPLv3+: GNU GPL version 3 or later <https://gnu.org/licenses/gpl.html>.\n\
This is free software: you are free to change and redistribute it.\n\
There is NO WARRANTY, to the extent permitted by law.\n\
\n\
Written by Mike Parker and David MacKenzie.\n";

fn usage_success() -> ! {
    let p = prog();
    let mut out = Vec::new();
    let mut rest = HELP.as_bytes();
    while let Some(i) = rest.windows(2).position(|w| w == b"%s") {
        out.extend_from_slice(&rest[..i]);
        out.extend_from_slice(&p);
        rest = &rest[i + 2..];
    }
    out.extend_from_slice(rest);
    if !lc_messages_is_en() {
        let marker = b"\nFull documentation";
        if let Some(i) = out.windows(marker.len()).position(|w| w == marker) {
            let tail: Vec<u8> = out.split_off(i + 1);
            out.extend_from_slice(TRANSLATION_BUGS.as_bytes());
            out.extend_from_slice(&tail);
        } else {
            out.extend_from_slice(TRANSLATION_BUGS.as_bytes());
        }
    }
    let _ = std::io::stdout().write_all(&out);
    std::process::exit(0);
}

fn try_help() -> ! {
    let mut m = b"Try '".to_vec();
    m.extend_from_slice(&prog());
    m.extend_from_slice(b" --help' for more information.\n");
    stderr_write(&m);
    std::process::exit(1);
}

fn usage_error(msg: &[u8]) -> ! {
    let mut m = prog();
    m.extend_from_slice(b": ");
    m.extend_from_slice(msg);
    m.push(b'\n');
    stderr_write(&m);
    try_help();
}

#[derive(Clone, Copy, PartialEq)]
enum HasArg {
    None,
    Required,
    Optional,
}

struct LongOpt {
    name: &'static [u8],
    code: i32,
    has_arg: HasArg,
}

// Order matches ln.c long_options[].
const LONGOPTS: &[LongOpt] = &[
    LongOpt {
        name: b"backup",
        code: b'b' as i32,
        has_arg: HasArg::Optional,
    },
    LongOpt {
        name: b"directory",
        code: b'F' as i32,
        has_arg: HasArg::None,
    },
    LongOpt {
        name: b"no-dereference",
        code: b'n' as i32,
        has_arg: HasArg::None,
    },
    LongOpt {
        name: b"no-target-directory",
        code: b'T' as i32,
        has_arg: HasArg::None,
    },
    LongOpt {
        name: b"force",
        code: b'f' as i32,
        has_arg: HasArg::None,
    },
    LongOpt {
        name: b"interactive",
        code: b'i' as i32,
        has_arg: HasArg::None,
    },
    LongOpt {
        name: b"suffix",
        code: b'S' as i32,
        has_arg: HasArg::Required,
    },
    LongOpt {
        name: b"target-directory",
        code: b't' as i32,
        has_arg: HasArg::Required,
    },
    LongOpt {
        name: b"logical",
        code: b'L' as i32,
        has_arg: HasArg::None,
    },
    LongOpt {
        name: b"physical",
        code: b'P' as i32,
        has_arg: HasArg::None,
    },
    LongOpt {
        name: b"relative",
        code: b'r' as i32,
        has_arg: HasArg::None,
    },
    LongOpt {
        name: b"symbolic",
        code: b's' as i32,
        has_arg: HasArg::None,
    },
    LongOpt {
        name: b"verbose",
        code: b'v' as i32,
        has_arg: HasArg::None,
    },
    LongOpt {
        name: b"help",
        code: -2,
        has_arg: HasArg::None,
    },
    LongOpt {
        name: b"version",
        code: -3,
        has_arg: HasArg::None,
    },
];

struct Parsed {
    ctx: LnCtx,
    params: LnParams,
    operands: Vec<Vec<u8>>,
}

/// stat() check for -t DIRECTORY at parse time (ln.c case 't').
fn check_target_dir(optarg: &[u8]) {
    let pr = prog();
    let c = match std::ffi::CString::new(optarg) {
        Ok(c) => c,
        Err(_) => return,
    };
    match rustix::fs::stat(c.as_c_str()) {
        Err(e) => {
            let mut m = b"failed to access ".to_vec();
            m.extend_from_slice(&sigmaos_ln::quoteaf(optarg));
            let mut f = pr;
            f.extend_from_slice(b": ");
            f.extend_from_slice(&m);
            f.extend_from_slice(b": ");
            f.extend_from_slice(&sigmaos_ln::errno_str(e.raw_os_error()));
            f.push(b'\n');
            stderr_write(&f);
            std::process::exit(1);
        }
        Ok(st) => {
            if st.st_mode & 0o170000 != 0o040000 {
                let mut m = b"target ".to_vec();
                m.extend_from_slice(&sigmaos_ln::quoteaf(optarg));
                m.extend_from_slice(b" is not a directory");
                let mut f = pr;
                f.extend_from_slice(b": ");
                f.extend_from_slice(&m);
                f.push(b'\n');
                stderr_write(&f);
                std::process::exit(1);
            }
        }
    }
}

fn parse_args(args: &[Vec<u8>], pr: &[u8]) -> Parsed {
    let mut p = Parsed {
        ctx: LnCtx::new(pr.to_vec()),
        params: LnParams {
            target_directory: None,
            no_target_directory: false,
            make_backups: false,
            version_control_string: None,
            backup_suffix: None,
        },
        operands: Vec::new(),
    };
    let posix = env::var_os("POSIXLY_CORRECT").is_some();
    let mut options = true;
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if options && a.as_slice() == b"--" {
            options = false;
        } else if options && a.len() > 2 && a[0] == b'-' && a[1] == b'-' {
            let body = &a[2..];
            let eq = body.iter().position(|&b| b == b'=');
            let (name, inline_arg) = match eq {
                Some(p) => (&body[..p], Some(&body[p + 1..])),
                None => (body, None),
            };
            if name.is_empty() {
                usage_error(b"unrecognized option '--'");
            }
            let mut found: Option<&LongOpt> = LONGOPTS.iter().find(|o| o.name == name);
            if found.is_none() {
                let matches: Vec<&LongOpt> = LONGOPTS
                    .iter()
                    .filter(|o| o.name.len() > name.len() && o.name.starts_with(name))
                    .collect();
                if !matches.is_empty()
                    && matches
                        .iter()
                        .all(|m| m.code == matches[0].code && m.has_arg == matches[0].has_arg)
                {
                    found = Some(matches[0]);
                } else if matches.len() > 1 {
                    let mut msg = b"option '--".to_vec();
                    msg.extend_from_slice(name);
                    msg.extend_from_slice(b"' is ambiguous; possibilities:");
                    for m in &matches {
                        msg.extend_from_slice(b" '--");
                        msg.extend_from_slice(m.name);
                        msg.push(b'\'');
                    }
                    usage_error(&msg);
                }
            }
            let lo = match found {
                Some(lo) => lo,
                None => {
                    let mut msg = b"unrecognized option '--".to_vec();
                    msg.extend_from_slice(name);
                    msg.push(b'\'');
                    usage_error(&msg);
                }
            };
            match lo.has_arg {
                HasArg::None => {
                    if inline_arg.is_some() {
                        let mut msg = b"option '--".to_vec();
                        msg.extend_from_slice(lo.name);
                        msg.extend_from_slice(b"' doesn't allow an argument");
                        usage_error(&msg);
                    }
                    apply_long(&mut p, lo.code, None, args, &mut i);
                }
                HasArg::Optional => {
                    // --backup[=CONTROL]: inline arg only, never next argv.
                    apply_long(&mut p, lo.code, inline_arg, args, &mut i);
                }
                HasArg::Required => {
                    let arg: Vec<u8> = match inline_arg {
                        Some(v) => v.to_vec(),
                        None => {
                            i += 1;
                            if i >= args.len() {
                                let mut msg = b"option '--".to_vec();
                                msg.extend_from_slice(lo.name);
                                msg.extend_from_slice(b"' requires an argument");
                                usage_error(&msg);
                            }
                            args[i].clone()
                        }
                    };
                    apply_long(&mut p, lo.code, Some(&arg), args, &mut i);
                }
            }
        } else if options && a.len() > 1 && a[0] == b'-' {
            let mut j = 1;
            while j < a.len() {
                let c = a[j];
                match c {
                    b'b' | b'd' | b'f' | b'i' | b'n' | b'r' | b's' | b'v' | b'F' | b'L' | b'P'
                    | b'T' => {
                        apply_short(&mut p, c, None);
                        j += 1;
                    }
                    b't' | b'S' => {
                        let arg: Vec<u8> = if j + 1 < a.len() {
                            a[j + 1..].to_vec()
                        } else {
                            i += 1;
                            if i >= args.len() {
                                let mut msg = b"option requires an argument -- '".to_vec();
                                msg.push(c);
                                msg.push(b'\'');
                                usage_error(&msg);
                            }
                            args[i].clone()
                        };
                        apply_short(&mut p, c, Some(&arg));
                        j = a.len();
                    }
                    _ => {
                        let mut msg = b"invalid option -- '".to_vec();
                        msg.push(c);
                        msg.push(b'\'');
                        usage_error(&msg);
                    }
                }
            }
        } else {
            p.operands.push(a.clone());
            if posix {
                options = false;
            }
        }
        i += 1;
    }
    p
}

fn apply_short(p: &mut Parsed, c: u8, arg: Option<&[u8]>) {
    apply_code(p, c as i32, arg);
}

fn apply_long(p: &mut Parsed, code: i32, arg: Option<&[u8]>, _args: &[Vec<u8>], _i: &mut usize) {
    apply_code(p, code, arg);
}

fn apply_code(p: &mut Parsed, code: i32, arg: Option<&[u8]>) {
    match code {
        c if c == b'b' as i32 => {
            p.params.make_backups = true;
            if let Some(v) = arg {
                p.params.version_control_string = Some(v.to_vec());
            }
        }
        c if c == b'd' as i32 || c == b'F' as i32 => p.ctx.hard_dir_link = true,
        c if c == b'f' as i32 => {
            p.ctx.remove_existing_files = true;
            p.ctx.interactive = false;
        }
        c if c == b'i' as i32 => {
            p.ctx.remove_existing_files = false;
            p.ctx.interactive = true;
        }
        c if c == b'L' as i32 => p.ctx.logical = true,
        c if c == b'P' as i32 => p.ctx.logical = false,
        c if c == b'n' as i32 => p.ctx.dereference_dest_dir_symlinks = false,
        c if c == b'r' as i32 => p.ctx.relative = true,
        c if c == b's' as i32 => p.ctx.symbolic_link = true,
        c if c == b'v' as i32 => p.ctx.verbose = true,
        c if c == b'S' as i32 => {
            p.params.make_backups = true;
            p.params.backup_suffix = arg.map(|a| a.to_vec());
        }
        c if c == b't' as i32 => {
            let v = arg.unwrap();
            if p.params.target_directory.is_some() {
                fatal_msg(&p.ctx, b"multiple target directories specified".to_vec(), 0);
            }
            check_target_dir(v);
            p.params.target_directory = Some(v.to_vec());
        }
        c if c == b'T' as i32 => p.params.no_target_directory = true,
        -2 => usage_success(),
        -3 => {
            let _ = io::stdout().write_all(VERSION.as_bytes());
            std::process::exit(0);
        }
        _ => unreachable!(),
    }
}

fn main() -> ExitCode {
    let args: Vec<Vec<u8>> = env::args_os()
        .skip(1)
        .map(|s| s.as_bytes().to_vec())
        .collect();
    let pr = prog();
    let mut p = parse_args(&args, &pr);
    let code = ln_run(&mut p.ctx, &p.operands, &p.params);
    ExitCode::from(code as u8)
}
