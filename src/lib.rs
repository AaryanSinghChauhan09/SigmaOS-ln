//! ln — make hard or symbolic links.
#![forbid(unsafe_code)]

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// Options for ln.
#[derive(Debug, Default, Clone)]
pub struct LnOpts {
    pub symbolic: bool,
    pub force: bool,
    pub no_deref: bool,
    pub verbose: bool,
    /// Last arg is target directory.
    pub target_dir: bool,
}

fn link_name(target: &Path, linkpath: &Path) -> PathBuf {
    if linkpath.is_dir() {
        linkpath.join(target.file_name().unwrap_or_default())
    } else {
        linkpath.to_path_buf()
    }
}

/// Perform ln for given args (last arg may be dir when >2 operands).
pub fn ln(args: &[String], opts: &LnOpts) -> io::Result<Vec<(String, String)>> {
    if args.len() < 2 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "missing operand",
        ));
    }
    let mut made = Vec::new();
    let (targets, link_arg) = if args.len() == 2 {
        (vec![args[0].clone()], args[1].clone())
    } else {
        // last operand is directory
        (
            args[..args.len() - 1].to_vec(),
            args[args.len() - 1].clone(),
        )
    };
    for t in &targets {
        let dest = if args.len() == 2 {
            PathBuf::from(&link_arg)
        } else {
            Path::new(&link_arg).join(Path::new(t).file_name().unwrap_or_default())
        };
        let dest_str = dest.to_string_lossy().into_owned();
        // force: remove existing dest
        if opts.force && dest.symlink_metadata().is_ok() {
            if dest.is_dir() && !opts.symbolic {
                // cannot hardlink over dir anyway
            }
            if dest.is_dir() {
                fs::remove_dir(&dest)?;
            } else {
                fs::remove_file(&dest)?;
            }
        }
        if opts.symbolic {
            std::os::unix::fs::symlink(t, &dest)?;
        } else {
            fs::hard_link(t, &dest)?;
        }
        made.push((t.clone(), dest_str));
    }
    Ok(made)
}
