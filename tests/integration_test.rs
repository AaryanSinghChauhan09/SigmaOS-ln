use pretty_assertions::assert_eq;
use sigmaos_ln::{ln, LnOpts};
use std::fs;

fn setup(tag: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("sigln-{}-{}", tag, std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn hard_link() {
    let d = setup("a");
    let t = d.join("target");
    let l = d.join("link");
    fs::write(&t, b"data").unwrap();
    ln(
        &[t.to_string_lossy().into(), l.to_string_lossy().into()],
        &LnOpts::default(),
    )
    .unwrap();
    assert_eq!(fs::read(&l).unwrap(), b"data");
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn symbolic_link() {
    let d = setup("b");
    let t = d.join("target");
    let l = d.join("slink");
    fs::write(&t, b"data").unwrap();
    let o = LnOpts {
        symbolic: true,
        ..Default::default()
    };
    ln(
        &[t.to_string_lossy().into(), l.to_string_lossy().into()],
        &o,
    )
    .unwrap();
    assert!(fs::symlink_metadata(&l).unwrap().file_type().is_symlink());
    assert_eq!(fs::read(&l).unwrap(), b"data");
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn force_replaces() {
    let d = setup("c");
    let t = d.join("target");
    let l = d.join("link");
    fs::write(&t, b"new").unwrap();
    fs::write(&l, b"old").unwrap();
    let o = LnOpts {
        force: true,
        ..Default::default()
    };
    ln(
        &[t.to_string_lossy().into(), l.to_string_lossy().into()],
        &o,
    )
    .unwrap();
    assert_eq!(fs::read(&l).unwrap(), b"new");
    let _ = fs::remove_dir_all(&d);
}
