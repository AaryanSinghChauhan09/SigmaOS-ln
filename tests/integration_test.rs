use pretty_assertions::assert_eq;
use sigmaos_ln::{
    backupfile_internal, find_backup_file_name, ln_run, xget_version, BackupType, LnCtx, LnParams,
};
use std::fs;
use std::os::fd::AsFd;
use std::process::Command;

fn setup(tag: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("sigln-{}-{}", tag, std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

fn ctx() -> LnCtx {
    LnCtx::new(b"ln".to_vec())
}

fn params() -> LnParams {
    LnParams {
        target_directory: None,
        no_target_directory: false,
        make_backups: false,
        version_control_string: None,
        backup_suffix: None,
    }
}

#[test]
fn hard_link_created() {
    let d = setup("hard");
    let t = d.join("target");
    let l = d.join("link");
    fs::write(&t, b"data").unwrap();
    let mut c = ctx();
    let code = ln_run(
        &mut c,
        &[
            t.as_os_str().as_encoded_bytes().to_vec(),
            l.as_os_str().as_encoded_bytes().to_vec(),
        ],
        &params(),
    );
    assert_eq!(code, 0);
    assert_eq!(fs::read(&l).unwrap(), b"data");
    // hard link: same inode
    use std::os::unix::fs::MetadataExt;
    assert_eq!(
        fs::metadata(&t).unwrap().ino(),
        fs::metadata(&l).unwrap().ino()
    );
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn symbolic_link_created() {
    let d = setup("sym");
    let t = d.join("t");
    let l = d.join("l");
    fs::write(&t, b"x").unwrap();
    let mut c = ctx();
    c.symbolic_link = true;
    let code = ln_run(
        &mut c,
        &[
            t.as_os_str().as_encoded_bytes().to_vec(),
            l.as_os_str().as_encoded_bytes().to_vec(),
        ],
        &params(),
    );
    assert_eq!(code, 0);
    assert_eq!(fs::read_link(&l).unwrap(), t);
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn fails_when_dest_exists() {
    let d = setup("exist");
    let a = d.join("a");
    let b = d.join("b");
    fs::write(&a, b"1").unwrap();
    fs::write(&b, b"2").unwrap();
    let mut c = ctx();
    let code = ln_run(
        &mut c,
        &[
            a.as_os_str().as_encoded_bytes().to_vec(),
            b.as_os_str().as_encoded_bytes().to_vec(),
        ],
        &params(),
    );
    assert_eq!(code, 1);
    assert_eq!(fs::read(&b).unwrap(), b"2");
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn force_replaces() {
    let d = setup("force");
    let a = d.join("a");
    let b = d.join("b");
    fs::write(&a, b"1").unwrap();
    fs::write(&b, b"2").unwrap();
    let mut c = ctx();
    c.remove_existing_files = true;
    let code = ln_run(
        &mut c,
        &[
            a.as_os_str().as_encoded_bytes().to_vec(),
            b.as_os_str().as_encoded_bytes().to_vec(),
        ],
        &params(),
    );
    assert_eq!(code, 0);
    assert_eq!(fs::read(&b).unwrap(), b"1");
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn relative_symlink() {
    let d = setup("rel");
    fs::create_dir_all(d.join("sub/deep")).unwrap();
    let f = d.join("f");
    let l = d.join("sub/deep/l");
    fs::write(&f, b"x").unwrap();
    let mut c = ctx();
    c.symbolic_link = true;
    c.relative = true;
    let code = ln_run(
        &mut c,
        &[
            f.as_os_str().as_encoded_bytes().to_vec(),
            l.as_os_str().as_encoded_bytes().to_vec(),
        ],
        &params(),
    );
    assert_eq!(code, 0);
    let target = fs::read_link(&l).unwrap();
    assert!(!target.is_absolute());
    assert_eq!(fs::read(&l).unwrap(), b"x");
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn backup_simple_suffix() {
    let d = setup("bak");
    let f = d.join("f");
    let g = d.join("g");
    fs::write(&f, b"1").unwrap();
    fs::write(&g, b"2").unwrap();
    let mut c = ctx();
    c.remove_existing_files = true;
    let mut p = params();
    p.make_backups = true;
    p.version_control_string = Some(b"simple".to_vec());
    let code = ln_run(
        &mut c,
        &[
            f.as_os_str().as_encoded_bytes().to_vec(),
            g.as_os_str().as_encoded_bytes().to_vec(),
        ],
        &p,
    );
    assert_eq!(code, 0);
    assert!(d.join("g~").exists());
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn numbered_backup_names() {
    let d = setup("num");
    let g = d.join("g");
    fs::write(&g, b"2").unwrap();
    fs::write(d.join("g.~1~"), b"old").unwrap();
    // file arg is the basename; dir_fd-relative. Use the dir path.
    let dirfd = rustix::fs::openat(
        rustix::fs::CWD,
        std::ffi::CString::new(d.as_os_str().as_encoded_bytes())
            .unwrap()
            .as_c_str(),
        rustix::fs::OFlags::RDONLY | rustix::fs::OFlags::DIRECTORY,
        rustix::fs::Mode::empty(),
    )
    .unwrap();
    let name =
        find_backup_file_name(dirfd.as_fd(), b"g", BackupType::NumberedBackups, b"~").unwrap();
    assert_eq!(name, b"g.~2~");
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn backupfile_numbered_existing_falls_back_to_simple() {
    let d = setup("nex");
    let g = d.join("g");
    fs::write(&g, b"2").unwrap();
    let dirfd = rustix::fs::openat(
        rustix::fs::CWD,
        std::ffi::CString::new(d.as_os_str().as_encoded_bytes())
            .unwrap()
            .as_c_str(),
        rustix::fs::OFlags::RDONLY | rustix::fs::OFlags::DIRECTORY,
        rustix::fs::Mode::empty(),
    )
    .unwrap();
    // No existing numbered backups → simple "~".
    let name = backupfile_internal(
        dirfd.as_fd(),
        b"g",
        BackupType::NumberedExistingBackups,
        b"~",
    )
    .unwrap();
    assert_eq!(name, b"g~");
    fs::write(d.join("g.~3~"), b"x").unwrap();
    let name = backupfile_internal(
        dirfd.as_fd(),
        b"g",
        BackupType::NumberedExistingBackups,
        b"~",
    )
    .unwrap();
    assert_eq!(name, b"g.~4~");
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn xget_version_argmatch() {
    assert_eq!(
        xget_version(Some(b"numbered"), b"ln").unwrap(),
        BackupType::NumberedBackups
    );
    assert_eq!(
        xget_version(Some(b"nu"), b"ln").unwrap(),
        BackupType::NumberedBackups
    );
    assert_eq!(
        xget_version(Some(b"existing"), b"ln").unwrap(),
        BackupType::NumberedExistingBackups
    );
    assert_eq!(
        xget_version(Some(b"simple"), b"ln").unwrap(),
        BackupType::SimpleBackups
    );
    assert_eq!(
        xget_version(Some(b"none"), b"ln").unwrap(),
        BackupType::NoBackups
    );
    assert_eq!(
        xget_version(None, b"ln").unwrap(),
        BackupType::NumberedExistingBackups
    );
    // ambiguous 'n' fails
    assert!(xget_version(Some(b"n"), b"ln").is_err());
}

#[test]
fn target_directory_form() {
    let d = setup("tdir");
    let out = d.join("out");
    fs::create_dir(&out).unwrap();
    let a = d.join("a");
    let b = d.join("b");
    fs::write(&a, b"1").unwrap();
    fs::write(&b, b"2").unwrap();
    let mut c = ctx();
    let mut p = params();
    p.target_directory = Some(out.as_os_str().as_encoded_bytes().to_vec());
    let code = ln_run(
        &mut c,
        &[
            a.as_os_str().as_encoded_bytes().to_vec(),
            b.as_os_str().as_encoded_bytes().to_vec(),
        ],
        &p,
    );
    assert_eq!(code, 0);
    assert!(out.join("a").exists());
    assert!(out.join("b").exists());
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn same_file_rejected() {
    let d = setup("same");
    let f = d.join("f");
    fs::write(&f, b"x").unwrap();
    let mut c = ctx();
    c.remove_existing_files = true;
    let fb = f.as_os_str().as_encoded_bytes().to_vec();
    let code = ln_run(&mut c, &[fb.clone(), fb], &params());
    assert_eq!(code, 1);
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn binary_differential_matrix() {
    let gn = std::env::temp_dir().join("sigln-gn");
    let so = std::env::temp_dir().join("sigln-so");
    let _ = fs::remove_dir_all(&gn);
    let _ = fs::remove_dir_all(&so);
    fs::create_dir_all(&gn).unwrap();
    fs::create_dir_all(&so).unwrap();
    #[cfg(unix)]
    {
        // Prefer the pinned GNU coreutils 9.4 provider installed by CI;
        // fall back to the host binary for local runs.
        let gnu = ["/opt/gnu94/usr/bin/ln", "/usr/bin/ln"]
            .iter()
            .find(|p| std::path::Path::new(p).exists())
            .map(|s| s.to_string())
            .unwrap_or_else(|| "ln".to_string());
        std::os::unix::fs::symlink(gnu, gn.join("ln")).unwrap();
        let exe = env!("CARGO_BIN_EXE_ln");
        std::os::unix::fs::symlink(exe, so.join("ln")).unwrap();
    }
    #[cfg(not(unix))]
    return;

    let cases: Vec<Vec<&str>> = vec![
        vec!["--help"],
        vec!["--version"],
        vec!["--bogus", "a", "b"],
        vec!["-z", "a", "b"],
        vec!["-t", "nosuch", "a"],
        vec!["--backup=zzz", "a", "b"],
        vec!["--backup=n", "a", "b"],
        vec!["--no", "a", "b"],
        vec!["-T", "a", "b", "c"],
        vec!["-r", "a", "b"],
        vec!["--", "a", "b"],
    ];
    for args in cases {
        let g = Command::new("ln")
            .args(&args)
            .current_dir(&gn)
            .env("PATH", format!("{}:/usr/bin", gn.display()))
            .output()
            .unwrap();
        let s = Command::new("ln")
            .args(&args)
            .current_dir(&so)
            .env("PATH", format!("{}:/usr/bin", so.display()))
            .output()
            .unwrap();
        assert_eq!(g.status.code(), s.status.code(), "rc {:?}", args);
        assert_eq!(g.stdout, s.stdout, "stdout {:?}", args);
        assert_eq!(g.stderr, s.stderr, "stderr {:?}", args);
    }
    let _ = fs::remove_dir_all(&gn);
    let _ = fs::remove_dir_all(&so);
}
