// SPDX-License-Identifier: GPL-3.0-or-later
//! Faithful port of the GNU ln(1) core: ln.c do_link orchestration,
//! force-link.c atomic replace, backupfile.c numbered/simple backup
//! naming, backup-find.c xget_version argmatch, file-set.c
//! seen_file/record_file hard-link clobber protection, same.c
//! same_nameat, yesno.c interactive prompts, gnulib basename/dirname
//! helpers, and quotearg diagnostics.
#![allow(unsafe_code)]

use std::sync::OnceLock;

// ------------------------------------------------------------------
// Locale detection (gnulib gettext_quote / MB_CUR_MAX)
// ------------------------------------------------------------------

/// Whether the locale codeset is UTF-8 (single-byte locales get ''
/// quotes and per-byte isprint checks, like MB_CUR_MAX == 1).
pub fn is_utf8_locale() -> bool {
    static UTF8: OnceLock<bool> = OnceLock::new();
    *UTF8.get_or_init(|| {
        // SAFETY: one-time locale probe at first use.
        unsafe {
            libc::setlocale(libc::LC_ALL, c"".as_ptr());
            let cs = libc::nl_langinfo(libc::CODESET);
            if cs.is_null() {
                return false;
            }
            let v = std::ffi::CStr::from_ptr(cs).to_string_lossy();
            let u = v.to_ascii_uppercase();
            u.contains("UTF-8") || u.contains("UTF8")
        }
    })
}

fn unibyte_locale() -> bool {
    !is_utf8_locale()
}

// ------------------------------------------------------------------
// quotearg: faithful port of quotearg_buffer_restyled for the styles
// pathchk needs (shell_escape+colon, shell_escape_always, locale).
// ------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq)]
enum QStyle {
    /// Resolved shell_always_quoting_style (all shell styles resolve
    /// to this inside quotearg_buffer_restyled).
    ShellAlways,
    /// c_quoting_style (single-quote restyle).
    CQuote,
    /// locale_quoting_style.
    Locale,
}

struct QState {
    out: Vec<u8>,
    elide: bool,
    style: QStyle,
    escaping: bool,
    pending_shell_escape_end: bool,
    encountered_single_quote: bool,
    all_compat: bool,
    unibyte: bool,
    qtt_colon: bool,
}

impl QState {
    #[inline]
    fn store(&mut self, c: u8) {
        self.out.push(c);
    }

    /// START_ESC — Err means C `goto force_outer_quoting_style`.
    fn start_esc(&mut self) -> Result<(), ()> {
        if self.elide {
            return Err(());
        }
        self.escaping = true;
        if self.style == QStyle::ShellAlways && !self.pending_shell_escape_end {
            self.store(b'\'');
            self.store(b'$');
            self.store(b'\'');
            self.pending_shell_escape_end = true;
        }
        self.store(b'\\');
        Ok(())
    }

    /// END_ESC — runs before every store_c.
    fn end_esc(&mut self) {
        if self.pending_shell_escape_end && !self.escaping {
            self.store(b'\'');
            self.store(b'\'');
            self.pending_shell_escape_end = false;
        }
    }
}

/// UTF-8 quote marks for locale_quoting_style (gettext_quote fallback).
fn locale_quotes() -> (&'static [u8], &'static [u8]) {
    if is_utf8_locale() {
        ("\u{2018}".as_bytes(), "\u{2019}".as_bytes())
    } else {
        (b"'", b"'")
    }
}

/// scan one char / multibyte sequence: (length, printable)
fn scan_mb(arg: &[u8], i: usize, unibyte: bool) -> (usize, bool) {
    if unibyte {
        let c = arg[i];
        return (1, (0x20..=0x7e).contains(&c));
    }
    let rest = &arg[i..];
    match std::str::from_utf8(rest) {
        Ok(s) => {
            let ch = s.chars().next().unwrap();
            (ch.len_utf8(), is_c32print(ch))
        }
        Err(e) => {
            let v = e.valid_up_to();
            if v > 0 {
                let ch = std::str::from_utf8(&rest[..v])
                    .unwrap()
                    .chars()
                    .next()
                    .unwrap();
                (ch.len_utf8(), is_c32print(ch))
            } else {
                (1, false)
            }
        }
    }
}

extern "C" {
    /// POSIX iswprint(3); wint_t is u32 on Linux.
    fn iswprint(wc: u32) -> i32;
}

/// gnulib c32isprint on glibc/Linux resolves to the system iswprint(3)
/// under the (already set) locale.
fn is_c32print(ch: char) -> bool {
    // SAFETY: iswprint is always safe to call; the locale was set by
    // is_utf8_locale() before any multibyte scan.
    unsafe { iswprint(ch as u32) != 0 }
}

/// Result of one quotearg_buffer_restyled pass: output bytes plus the
/// state variables that persist across C's `goto process_input`
/// re-run (pending_shell_escape_end, encountered_single_quote,
/// all_c_and_shell_quote_compat are declared before the label in
/// coreutils 9.4's quotearg.c and therefore carry over).
#[derive(Default)]
pub struct QResult {
    out: Vec<u8>,
    pending_end: bool,
    all_compat: bool,
    encountered_sq: bool,
}

/// One pass of quotearg_buffer_restyled.
/// `pending0` seeds pending_shell_escape_end (nonzero only on the
/// C-faithful re-run after the single-quote scan pass).
/// Err(()) == C `goto force_outer_quoting_style`.
fn quotearg_pass(
    arg: &[u8],
    elide: bool,
    style: QStyle,
    qtt_colon: bool,
    pending0: bool,
) -> Result<QResult, ()> {
    let n = arg.len();
    let (left_quote, right_quote) = if style == QStyle::Locale {
        locale_quotes()
    } else {
        (&b"'"[..], &b"'"[..])
    };
    // quote_string: c/shell styles use "'" (shell) or "\"" (c);
    // locale uses right_quote.
    let quote_string: &[u8] = match style {
        QStyle::CQuote => b"\"",
        QStyle::Locale => right_quote,
        _ => b"'",
    };
    // is_shell: C `quoting_style == shell_always_quoting_style` after
    // style resolution — true for both ShellAlways and CQuote? No:
    // CQuote is the literal c_quoting_style, not shell_always.
    let is_shell = style == QStyle::ShellAlways;

    let mut q = QState {
        out: Vec::new(),
        elide,
        style,
        escaping: false,
        pending_shell_escape_end: pending0,
        encountered_single_quote: false,
        all_compat: true,
        unibyte: unibyte_locale(),
        qtt_colon,
    };

    // ---- style-resolution switch ----
    match style {
        QStyle::CQuote => {
            if !elide {
                q.store(b'"');
            }
        }
        QStyle::Locale => {
            if !elide {
                for &b in left_quote {
                    q.store(b);
                }
            }
        }
        QStyle::ShellAlways => {
            if !elide {
                q.store(b'\'');
            }
        }
    }

    let mut i = 0usize;
    while i < n {
        q.escaping = false;
        let mut is_right_quote = false;
        // backslash_escapes && style != shell_always && quote_string_len
        // && memeq(arg+i, quote_string)
        if style != QStyle::ShellAlways
            && !quote_string.is_empty()
            && arg[i..].starts_with(quote_string)
        {
            if elide {
                return Err(());
            }
            is_right_quote = true;
        }

        let c = arg[i];
        let mut compat = false;
        let mut esc: Option<u8> = None;
        let mut mb: Option<(usize, bool)> = None;
        let mut pre: Option<&'static [u8]> = None;

        match c {
            0 => {
                q.start_esc()?;
                if style != QStyle::ShellAlways && i + 1 < n && arg[i + 1].is_ascii_digit() {
                    q.store(b'0');
                    q.store(b'0');
                }
                // c = '0' → store_c stores '0' after the escape prefix
                q.end_esc();
                q.store(b'0');
                if !compat {
                    q.all_compat = false;
                }
                i += 1;
                continue;
            }
            b'?' => {
                // trigraph split only for c_quoting_style with
                // QA_SPLIT_TRIGRAPHS — never set for our callers.
                if is_shell && elide {
                    return Err(());
                }
            }
            0x07 => esc = Some(b'a'),
            0x08 => esc = Some(b'b'),
            0x0c => esc = Some(b'f'),
            b'\n' => {
                if is_shell && elide {
                    return Err(());
                }
                esc = Some(b'n');
            }
            b'\r' => {
                if is_shell && elide {
                    return Err(());
                }
                esc = Some(b'r');
            }
            b'\t' => {
                if is_shell && elide {
                    return Err(());
                }
                esc = Some(b't');
            }
            0x0b => esc = Some(b'v'),
            b'\\' => {
                if is_shell {
                    if elide {
                        return Err(());
                    }
                    // goto store_c: raw backslash
                } else {
                    esc = Some(b'\\');
                }
            }
            b'{' | b'}' => {
                if n == 1 {
                    // isolated → falls into #/~ group → i==0 →
                    // space/special group
                    compat = true;
                    if is_shell && elide {
                        return Err(());
                    }
                }
            }
            b'#' | b'~' => {
                if i == 0 {
                    compat = true;
                    if is_shell && elide {
                        return Err(());
                    }
                }
            }
            b' ' => {
                compat = true;
                if is_shell && elide {
                    return Err(());
                }
            }
            b'!' | b'"' | b'$' | b'&' | b'(' | b')' | b'*' | b';' | b'<' | b'=' | b'>' | b'['
            | b'^' | b'`' | b'|' => {
                if is_shell && elide {
                    return Err(());
                }
            }
            b'\'' => {
                q.encountered_single_quote = true;
                compat = true;
                if is_shell {
                    if elide {
                        return Err(());
                    }
                    pre = Some(b"'\\'");
                    q.pending_shell_escape_end = false;
                }
            }
            b'%'
            | b'+'
            | b','
            | b'-'
            | b'.'
            | b'/'
            | b'0'..=b'9'
            | b'A'..=b'Z'
            | b']'
            | b'_'
            | b'a'..=b'z'
            | b':' => {
                compat = true;
            }
            _ => {
                mb = Some(scan_mb(arg, i, q.unibyte));
            }
        }

        if let Some((m, printable)) = mb {
            compat = printable;
            if 1 < m || (!printable) {
                // multibyte sequence or unprintable unibyte char
                let ilim = i + m;
                let mut j = i;
                let mut cc = arg[j];
                loop {
                    if !printable {
                        q.start_esc()?;
                        q.store(b'0' + (cc >> 6));
                        q.store(b'0' + ((cc >> 3) & 7));
                        cc = b'0' + (cc & 7);
                    } else if is_right_quote {
                        q.store(b'\\');
                        is_right_quote = false;
                    }
                    if ilim <= j + 1 {
                        break;
                    }
                    q.end_esc();
                    q.store(cc);
                    j += 1;
                    cc = arg[j];
                }
                q.end_esc();
                q.store(cc);
                if !compat {
                    q.all_compat = false;
                }
                i = j + 1;
                continue;
            }
        }

        // quote_these_too escape: consulted when
        // ((backslash_escapes && style != shell_always) || elide)
        // && quote_these_too && bit(c).  backslash_escapes and
        // quote_string_len are always true for our styles; only ':'
        // is ever flagged.
        if !is_right_quote && (!is_shell || elide) && q.qtt_colon && c == b':' {
            q.start_esc()?;
            q.end_esc();
            q.store(b':');
            if !compat {
                q.all_compat = false;
            }
            i += 1;
            continue;
        }

        if let Some(p) = pre {
            for &b in p {
                q.store(b);
            }
        }
        if esc.is_some() {
            q.start_esc()?;
        }
        q.end_esc();
        q.store(esc.unwrap_or(c));
        if !compat {
            q.all_compat = false;
        }
        i += 1;
    }

    if q.out.is_empty() && is_shell && elide {
        return Err(());
    }

    // closing quote_string
    if !elide {
        for &b in quote_string {
            q.store(b);
        }
    }
    Ok(QResult {
        out: q.out,
        pending_end: q.pending_shell_escape_end,
        all_compat: q.all_compat,
        encountered_sq: q.encountered_single_quote,
    })
}

/// Non-elide shell_always pass with the C-faithful single-quote
/// handling: a scan pass detects whether every character is compatible
/// with both C and shell quoting; if so the result is restyled to
/// c_quoting_style, otherwise the pass re-runs with
/// pending_shell_escape_end carried over from the scan.
fn quotearg_shell_full(arg: &[u8], qtt_colon: bool) -> Vec<u8> {
    let r = quotearg_pass(arg, false, QStyle::ShellAlways, qtt_colon, false).unwrap_or_default();
    if !r.encountered_sq {
        return r.out;
    }
    if r.all_compat {
        return quotearg_pass(arg, false, QStyle::CQuote, qtt_colon, false)
            .map(|x| x.out)
            .unwrap_or_default();
    }
    quotearg_pass(arg, false, QStyle::ShellAlways, qtt_colon, r.pending_end)
        .map(|x| x.out)
        .unwrap_or_default()
}

/// quotef(): shell-escape quoting with ':' in quote_these_too.
/// Used for file-name diagnostics (coreutils quotef).
pub fn quotef(name: &[u8]) -> Vec<u8> {
    match quotearg_pass(name, true, QStyle::ShellAlways, true, false) {
        Ok(v) => v.out,
        Err(()) => quotearg_shell_full(name, false),
    }
}

/// quoteaf(): shell_escape_always_quoting_style — always '…' quoted,
/// restyled to "…" when a single quote is the only problem.
pub fn quoteaf(name: &[u8]) -> Vec<u8> {
    quotearg_shell_full(name, false)
}

/// quote(): locale_quoting_style — always quoted, C-style escapes.
pub fn quote_locale(name: &[u8]) -> Vec<u8> {
    quotearg_pass(name, false, QStyle::Locale, false, false)
        .map(|x| x.out)
        .unwrap_or_default()
}
/// Mirrors gnulib `emit_ancillary_info`: returns true when the
/// effective LC_MESSAGES locale name starts with "en_" (English
/// locales suppress the --help translation-bugs line). Applies
/// `setlocale(LC_ALL, "")` first, like `initialize_main`.
pub fn lc_messages_is_en() -> bool {
    // SAFETY: setlocale with valid category and ""/NULL pointers is
    // always safe; the returned pointer is a static C string.
    unsafe {
        libc::setlocale(libc::LC_ALL, c"".as_ptr());
        let p = libc::setlocale(libc::LC_MESSAGES, std::ptr::null());
        if p.is_null() {
            return false;
        }
        std::ffi::CStr::from_ptr(p).to_bytes().starts_with(b"en_")
    }
}

use std::ffi::CStr;

#[allow(dead_code)]
fn errno() -> i32 {
    // SAFETY: __errno_location is always available on Linux/glibc.
    unsafe { *libc::__errno_location() }
}

/// strerror(3) text for `errno`, matching error(3) output.
pub fn errno_str(e: i32) -> Vec<u8> {
    // SAFETY: strerror returns a pointer to a static C string.
    unsafe {
        let p = libc::strerror(e);
        if p.is_null() {
            Vec::new()
        } else {
            CStr::from_ptr(p).to_bytes().to_vec()
        }
    }
}

#[allow(dead_code)]
fn c_str(bytes: &[u8]) -> std::ffi::CString {
    std::ffi::CString::new(bytes).expect("argv strings cannot contain NUL")
}

/// Copy a possibly-null C string into owned bytes.
#[allow(dead_code)]
unsafe fn cstr_bytes(p: *const libc::c_char) -> Option<Vec<u8>> {
    if p.is_null() {
        None
    } else {
        Some(CStr::from_ptr(p).to_bytes().to_vec())
    }
}

use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;

pub const CAN_EXISTING: u8 = 0;
pub const CAN_ALL_BUT_LAST: u8 = 1;
pub const CAN_MISSING: u8 = 2;
pub const CAN_NOLINKS: u8 = 4;
pub const CAN_MODE_MASK: u8 = CAN_EXISTING | CAN_ALL_BUT_LAST | CAN_MISSING;

const EINVAL: i32 = 22;
const ENOENT: i32 = 2;
const ELOOP: i32 = 40;

fn os(b: &[u8]) -> &OsStr {
    OsStr::from_bytes(b)
}

/// file_accessible: faccessat(F_OK, AT_EACCESS) — follows symlinks.
/// Returns Err(errno) on failure like the C errno side effect.
fn accessible_errno(path: &[u8]) -> Result<(), i32> {
    match std::fs::metadata(os(path)) {
        Ok(_) => Ok(()),
        Err(e) => Err(e.raw_os_error().unwrap_or(1)),
    }
}

/// suffix_requires_dir_check: END is the remainder of input after the
/// current component (starts at '/' or is empty).
fn suffix_requires_dir_check(end: &[u8]) -> bool {
    let mut i = 0;
    while i < end.len() && end[i] == b'/' {
        while i < end.len() && end[i] == b'/' {
            i += 1;
        }
        if i >= end.len() {
            return true; // trailing "/"
        }
        if end[i] == b'.' {
            i += 1;
            if i >= end.len() {
                return true; // trailing "/."
            }
            if end[i] == b'.' && (i + 1 >= end.len() || end[i + 1] == b'/') {
                return true; // "/.." component
            }
        } else {
            return false;
        }
    }
    false
}

/// dir_check: append "/." and test accessibility — fails ENOTDIR on files.
fn dir_check_errno(rname: &[u8]) -> Result<(), i32> {
    let mut p = rname.to_vec();
    p.extend_from_slice(b"/.");
    accessible_errno(&p)
}

/// (dev, ino) of the parent directory for loop detection.
fn parent_stat(rname: &[u8], comp_len: usize) -> Option<(u64, u64)> {
    let parent = &rname[..rname.len() - comp_len];
    let parent = if parent.is_empty() {
        b".".as_slice()
    } else {
        parent
    };
    std::fs::metadata(os(parent))
        .ok()
        .map(|m| (m.dev(), m.ino()))
}

/// Port of canonicalize_filename_mode_stk.
pub fn canonicalize(name: &[u8], can_mode: u8) -> std::io::Result<Vec<u8>> {
    let can_exist = can_mode & CAN_MODE_MASK;
    // C names this `logical`; it is true when CAN_NOLINKS is set.
    let logical = can_mode & CAN_NOLINKS != 0;

    if name.is_empty() {
        return Err(std::io::Error::from_raw_os_error(ENOENT));
    }

    // rname: resolved prefix (dest == rname.len()); rest: unparsed input.
    let mut rname: Vec<u8>;
    let mut rest: Vec<u8>;
    let prefix_len = 0usize; // FILE_SYSTEM_PREFIX_LEN == 0 on Linux

    if name[0] == b'/' {
        rname = vec![b'/'];
        rest = name.to_vec();
    } else {
        let cwd = std::env::current_dir()
            .map_err(|e| std::io::Error::from_raw_os_error(e.raw_os_error().unwrap_or(1)))?;
        rname = cwd.as_os_str().as_bytes().to_vec();
        rest = name.to_vec();
    }

    let mut num_links = 0u32;
    let mut seen: std::collections::HashSet<(Vec<u8>, u64, u64)> = std::collections::HashSet::new();

    loop {
        // skip separators
        let mut s = 0;
        while s < rest.len() && rest[s] == b'/' {
            s += 1;
        }
        if s >= rest.len() {
            break;
        }
        rest.drain(..s);
        // find end of component
        let mut e = 0;
        while e < rest.len() && rest[e] != b'/' {
            e += 1;
        }
        let comp = rest[..e].to_vec();
        let after = rest[e..].to_vec(); // C's `end`
        let startlen = comp.len();

        if startlen == 0 {
            break;
        } else if comp == b"." {
            rest.drain(..e);
        } else if comp == b".." {
            if rname.len() > prefix_len + 1 {
                let mut d = rname.len() - 1;
                while d > 0 && rname[d - 1] != b'/' {
                    d -= 1;
                }
                rname.truncate(d);
            }
            rest.drain(..e);
        } else {
            // append component
            if !rname.ends_with(b"/") {
                rname.push(b'/');
            }
            rname.extend_from_slice(&comp);

            // readlink unless NOLINKS; Err(errno) mirrors C's n < 0.
            let link_result: Result<Vec<u8>, i32> = if !logical {
                match std::fs::read_link(os(&rname)) {
                    Ok(t) => Ok(t.as_os_str().as_bytes().to_vec()),
                    Err(err) => Err(err.raw_os_error().unwrap_or(0)),
                }
            } else {
                Err(0) // n stays -1; errno value unused on this path
            };

            match link_result {
                Ok(target) => {
                    if num_links < 20 {
                        num_links += 1;
                    } else if let Some((dev, ino)) = parent_stat(&rname, startlen) {
                        if !seen.insert((rest.clone(), dev, ino)) {
                            if can_exist == CAN_MISSING {
                                rest.drain(..e);
                                continue;
                            }
                            return Err(std::io::Error::from_raw_os_error(ELOOP));
                        }
                    }
                    // splice target ++ after into rest
                    let mut newrest = target;
                    newrest.extend_from_slice(&after);
                    rest = newrest;
                    if rest.first() == Some(&b'/') {
                        // absolute symlink target
                        rname.clear();
                        rname.push(b'/');
                    } else {
                        // relative: back up to previous component
                        if rname.len() > prefix_len + 1 {
                            let mut d = rname.len() - 1;
                            while d > 0 && rname[d - 1] != b'/' {
                                d -= 1;
                            }
                            rname.truncate(d);
                        }
                    }
                }
                Err(mut errno) => {
                    // Existence check — mirrors C lines 417-426, where the
                    // middle operand mutates errno before the tail test.
                    let mid = if can_exist == CAN_MISSING {
                        true
                    } else if suffix_requires_dir_check(&after) {
                        match dir_check_errno(&rname) {
                            Ok(()) => true,
                            Err(e) => {
                                errno = e;
                                false
                            }
                        }
                    } else if !logical {
                        errno == EINVAL
                    } else if !after.is_empty() {
                        true // *end != 0
                    } else {
                        match accessible_errno(&rname) {
                            Ok(()) => true,
                            Err(e) => {
                                errno = e;
                                false
                            }
                        }
                    };
                    let tail = can_exist == CAN_ALL_BUT_LAST
                        && errno == ENOENT
                        && after.iter().find(|&&b| b != b'/').is_none();
                    if !(can_exist == CAN_MISSING || mid || tail) {
                        return Err(std::io::Error::from_raw_os_error(if errno != 0 {
                            errno
                        } else {
                            ENOENT
                        }));
                    }
                    rest.drain(..e);
                }
            }
        }
    }

    if rname.len() > prefix_len + 1 && rname.last() == Some(&b'/') {
        rname.pop();
    }
    Ok(rname)
}

// ---------------------------------------------------------------------------
// realpath_canon / path_prefix / relpath — ports of src/realpath.c helpers
// ---------------------------------------------------------------------------

/// In -L (logical) mode canonicalize twice; second pass resolves links.
pub fn realpath_canon(fname: &[u8], can_mode: u8, logical: bool) -> std::io::Result<Vec<u8>> {
    let r = canonicalize(fname, can_mode)?;
    if logical {
        return canonicalize(&r, can_mode & !CAN_NOLINKS);
    }
    Ok(r)
}

/// path_prefix: is canonical `prefix` a parent-or-equal of `path`?
pub fn path_prefix(prefix: &[u8], path: &[u8]) -> bool {
    let p = if prefix.is_empty() {
        prefix
    } else {
        &prefix[1..]
    };
    let q = if path.is_empty() { path } else { &path[1..] };
    if p.is_empty() {
        return q.first() != Some(&b'/');
    }
    if p.len() == 1 && p[0] == b'/' {
        return q.first() == Some(&b'/');
    }
    let mut i = 0;
    while i < p.len() && i < q.len() && p[i] == q[i] {
        i += 1;
    }
    i == p.len() && (i == q.len() || q[i] == b'/')
}

/// path_common_prefix: length of longest common prefix matching whole
/// components.  Returns 0 on no match.
fn path_common_prefix(path1: &[u8], path2: &[u8]) -> usize {
    if (path1.get(1) == Some(&b'/')) != (path2.get(1) == Some(&b'/')) {
        return 0;
    }
    let mut i = 0;
    let mut ret = 0;
    while i < path1.len() && i < path2.len() && path1[i] == path2[i] {
        if path1[i] == b'/' {
            ret = i + 1;
        }
        i += 1;
    }
    if (i == path1.len() && i == path2.len())
        || (i == path1.len() && path2.get(i) == Some(&b'/'))
        || (i == path2.len() && path1.get(i) == Some(&b'/'))
    {
        ret = i;
    }
    ret
}

/// relpath: express canonical `fname` relative to canonical `reldir`.
/// None when there is no common prefix (C: relpath returns false).
pub fn relpath(can_fname: &[u8], can_reldir: &[u8]) -> Option<Vec<u8>> {
    let common = path_common_prefix(can_reldir, can_fname);
    if common == 0 {
        return None;
    }
    let mut relto = &can_reldir[common..];
    let mut fname = &can_fname[common..];
    if relto.first() == Some(&b'/') {
        relto = &relto[1..];
    }
    if fname.first() == Some(&b'/') {
        fname = &fname[1..];
    }
    let mut out = Vec::new();
    if !relto.is_empty() {
        out.extend_from_slice(b"..");
        for &b in relto {
            if b == b'/' {
                out.extend_from_slice(b"/..");
            }
        }
        if !fname.is_empty() {
            out.push(b'/');
            out.extend_from_slice(fname);
        }
    } else if fname.is_empty() {
        out.push(b'.');
    } else {
        out.extend_from_slice(fname);
    }
    Some(out)
}

// ==================================================================
// gnulib basename-lgpl / dirname-lgpl / filenamecat-lgpl helpers
// ==================================================================

/// Offset of the last component's first byte (gnulib last_component).
fn last_component(file: &[u8]) -> usize {
    let mut base = 0;
    while base < file.len() && file[base] == b'/' {
        base += 1;
    }
    let mut last_was_slash = false;
    let mut p = base;
    while p < file.len() {
        if file[p] == b'/' {
            last_was_slash = true;
        } else if last_was_slash {
            base = p;
            last_was_slash = false;
        }
        p += 1;
    }
    base
}

/// base_len: length with trailing slashes stripped (keeps >= 1).
fn base_len(name: &[u8]) -> usize {
    let mut len = name.len();
    while len > 1 && name[len - 1] == b'/' {
        len -= 1;
    }
    len
}

/// strip_trailing_slashes on a byte string (basename.c): truncate at
/// the end of the basename. Returns whether a slash was removed.
pub fn strip_trailing_slashes(name: &mut Vec<u8>) -> bool {
    let lc = last_component(name);
    let base_idx = if lc < name.len() { lc } else { 0 };
    let blen = base_len(&name[base_idx..]);
    let lim = base_idx + blen;
    let had = lim < name.len();
    name.truncate(lim);
    had
}

/// dir_len (gnulib dirname-lgpl): length of the directory portion.
fn dir_len(file: &[u8]) -> usize {
    // FILE_SYSTEM_PREFIX_LEN == 0 on Linux.
    let lc = last_component(file);
    let mut length = lc;
    while length > 0 && file[length - 1] == b'/' {
        length -= 1;
    }
    length
}

/// dir_name (gnulib mdir_name): directory portion, "." when empty.
fn dir_name(file: &[u8]) -> Vec<u8> {
    let length = dir_len(file);
    if length == 0 {
        b".".to_vec()
    } else {
        file[..length].to_vec()
    }
}

/// file_name_concat (gnulib filenamecat-lgpl): concat DIR and BASE
/// with '/' (or '.' before a slashy BASE under a root DIR).
/// Returns (result, offset_of_base_within_result).
fn file_name_concat(dir: &[u8], base: &[u8]) -> (Vec<u8>, usize) {
    let dirbase = last_component(dir);
    let dirbaselen = base_len(&dir[dirbase..]);
    let dirlen = dirbase + dirbaselen;
    let mut sep: u8 = 0;
    if dirbaselen > 0 {
        if dir[dirlen - 1] != b'/' && base.first() != Some(&b'/') {
            sep = b'/';
        }
    } else if base.first() == Some(&b'/') {
        sep = b'.';
    }
    let mut out = Vec::with_capacity(dirlen + 1 + base.len());
    out.extend_from_slice(&dir[..dirlen]);
    if sep != 0 {
        out.push(sep);
    }
    let base_off = out.len();
    out.extend_from_slice(base);
    (out, base_off)
}

// ==================================================================
// tempname.c try_tempname_len — generic callback variant used by
// force-link.c (the "try" action is linkat/symlinkat, not open).
// ==================================================================

const LETTERS: &[u8; 62] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
const BASE_62_POWER: u64 = 62u64.pow(10);
const TMP_MAX: u32 = 238_328;

/// getrandom-backed randomness with LCG fallback (same as mktemp).
fn random_bits() -> Option<u64> {
    use std::io::Read;
    let mut b = [0u8; 8];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut b))
        .ok()?;
    Some(u64::from_ne_bytes(b))
}

fn mix_random_values(r: u64, s: u64) -> u64 {
    r.wrapping_mul(2862933555777941757).wrapping_add(3037000493) ^ s
}

struct Rng {
    lcg_state: u64,
    high_quality: bool,
}

impl Rng {
    fn new() -> Self {
        use std::time::{SystemTime, UNIX_EPOCH};
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0);
        Rng {
            lcg_state: now ^ ((std::process::id() as u64) << 32),
            high_quality: true,
        }
    }
    fn bits(&mut self) -> u64 {
        if self.high_quality {
            if let Some(r) = random_bits() {
                return r;
            }
            self.high_quality = false;
        }
        self.lcg_state = mix_random_values(self.lcg_state, 0x9e3779b97f4a7c15);
        mix_random_values(self.lcg_state, std::process::id() as u64)
    }
}

/// try_tempname_len port. `tmpl` ends with `x_suffix_len` X's before
/// `suffix_len` suffix bytes; each is randomized per attempt.
/// `tryfunc` returns Ok(()) for success, Err(errno) otherwise;
/// EEXIST retries, other errors abort.
fn try_tempname_len(
    tmpl: &mut [u8],
    suffix_len: usize,
    x_suffix_len: usize,
    mut tryfunc: impl FnMut(&[u8]) -> Result<(), i32>,
) -> Result<(), i32> {
    let len = tmpl.len();
    if len < x_suffix_len + suffix_len
        || tmpl[len - x_suffix_len - suffix_len..]
            .iter()
            .take(x_suffix_len)
            .any(|&b| b != b'X')
    {
        return Err(22); // EINVAL
    }
    let x_start = len - x_suffix_len - suffix_len;
    let attempts: u64 = TMP_MAX.max(62 * 62 * 62) as u64;
    let mut rng = Rng::new();
    let mut vdigbuf: u64 = 0;
    let mut vdigits: u32 = 0;
    let biased_min = u64::MAX - u64::MAX % BASE_62_POWER;

    for _ in 0..attempts {
        for i in 0..x_suffix_len {
            if vdigits == 0 {
                let mut v;
                loop {
                    v = rng.bits();
                    if !rng.high_quality || v < biased_min {
                        break;
                    }
                }
                vdigbuf = v;
                vdigits = 10; // BASE_62_DIGITS
            }
            tmpl[x_start + i] = LETTERS[(vdigbuf % 62) as usize];
            vdigbuf /= 62;
            vdigits -= 1;
        }
        match tryfunc(tmpl) {
            Ok(()) => return Ok(()),
            Err(17) => continue, // EEXIST
            Err(e) => return Err(e),
        }
    }
    Err(17) // EEXIST
}

// ==================================================================
// backupfile.c / backup-find.c — backup type parsing + name generation
// ==================================================================

/// enum backup_type (backupfile.h)
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BackupType {
    NoBackups,
    SimpleBackups,
    NumberedExistingBackups,
    NumberedBackups,
}

/// backup_args / backup_types parallel arrays (backup-find.c).
const BACKUP_ARGS: &[&str] = &[
    "none", "off", "simple", "never", "existing", "nil", "numbered", "t",
];
const BACKUP_TYPES: &[BackupType] = &[
    BackupType::NoBackups,
    BackupType::NoBackups,
    BackupType::SimpleBackups,
    BackupType::SimpleBackups,
    BackupType::NumberedExistingBackups,
    BackupType::NumberedExistingBackups,
    BackupType::NumberedBackups,
    BackupType::NumberedBackups,
];

/// get_version: NULL/empty → numbered_existing; else argmatch.
/// Returns Err(()) after printing the argmatch diagnostic (caller exits 1).
#[allow(clippy::result_unit_err)]
fn get_version(context: &[u8], version: Option<&[u8]>, prog: &[u8]) -> Result<BackupType, ()> {
    match version {
        None => Ok(BackupType::NumberedExistingBackups),
        Some(v) => {
            if v.is_empty() {
                Ok(BackupType::NumberedExistingBackups)
            } else {
                argmatch_backup(context, v, prog)
            }
        }
    }
}

/// xget_version: explicit arg wins; else $VERSION_CONTROL.
#[allow(clippy::result_unit_err)]
pub fn xget_version(version: Option<&[u8]>, prog: &[u8]) -> Result<BackupType, ()> {
    match version {
        Some(v) if !v.is_empty() => get_version(b"backup type", Some(v), prog),
        _ => {
            let env = std::env::var_os("VERSION_CONTROL").map(|s| s.as_bytes().to_vec());
            get_version(b"$VERSION_CONTROL", env.as_deref(), prog)
        }
    }
}

/// argmatch over backup_args: exact match first, then unique-prefix
/// over entries; synonyms sharing a type don't make it ambiguous.
fn argmatch_backup(context: &[u8], arg: &[u8], prog: &[u8]) -> Result<BackupType, ()> {
    // Exact match.
    for (i, a) in BACKUP_ARGS.iter().enumerate() {
        if a.as_bytes() == arg {
            return Ok(BACKUP_TYPES[i]);
        }
    }
    // Prefix matches.
    let mut found: Option<BackupType> = None;
    let mut ambiguous = false;
    for (i, a) in BACKUP_ARGS.iter().enumerate() {
        if a.as_bytes().starts_with(arg) {
            match found {
                None => found = Some(BACKUP_TYPES[i]),
                Some(t) if t != BACKUP_TYPES[i] => ambiguous = true,
                _ => {}
            }
        }
    }
    if let Some(t) = found {
        if !ambiguous {
            return Ok(t);
        }
    }
    // argmatch_invalid + argmatch_valid + argmatch_die.
    let mut e = prog.to_vec();
    e.extend_from_slice(b": ");
    e.extend_from_slice(if ambiguous {
        b"ambiguous argument "
    } else {
        b"invalid argument "
    });
    e.extend_from_slice(&quote_locale(arg));
    e.extend_from_slice(b" for ");
    e.extend_from_slice(&quote_locale(context));
    e.push(b'\n');
    e.extend_from_slice(b"Valid arguments are:");
    let mut i = 0;
    while i < BACKUP_ARGS.len() {
        e.extend_from_slice(b"\n  - ");
        e.extend_from_slice(&quote_locale(BACKUP_ARGS[i].as_bytes()));
        let t = BACKUP_TYPES[i];
        i += 1;
        while i < BACKUP_ARGS.len() && BACKUP_TYPES[i] == t {
            e.extend_from_slice(b", ");
            e.extend_from_slice(&quote_locale(BACKUP_ARGS[i].as_bytes()));
            i += 1;
        }
    }
    e.push(b'\n');
    // argmatch_die → usage(EXIT_FAILURE) → emit_try_help.
    e.extend_from_slice(b"Try '");
    e.extend_from_slice(prog);
    e.extend_from_slice(b" --help' for more information.\n");
    use std::io::Write as _;
    let _ = std::io::stderr().write_all(&e);
    Err(())
}

/// set_simple_backup_suffix: env SIMPLE_BACKUP_SUFFIX when arg is
/// NULL; must be nonempty with no '/' (last_component(s)==s), else "~".
pub fn resolve_simple_backup_suffix(arg: Option<&[u8]>) -> Vec<u8> {
    let s = match arg {
        Some(v) => Some(v.to_vec()),
        None => std::env::var_os("SIMPLE_BACKUP_SUFFIX").map(|v| v.as_bytes().to_vec()),
    };
    match s {
        Some(v) if !v.is_empty() && last_component(&v) == 0 => v,
        _ => b"~".to_vec(),
    }
}

// ---- numbered_backup ----

#[derive(Clone, Copy, PartialEq)]
enum NumBackupResult {
    SameLength,
    Longer,
    New,
}

/// numbered_backup: scan the parent dir of `file` (relative to
/// dir_fd) for "base.~N~" entries; return the buffer with the next
/// ".~N~" appended and the result kind. Buffer = file bytes.
fn numbered_backup(
    dir_fd: rustix::fd::BorrowedFd<'_>,
    file: &[u8],
    base_offset: usize,
) -> Result<(Vec<u8>, NumBackupResult), i32> {
    use rustix::fs::{openat, Mode, OFlags};
    let filelen = base_offset + base_len(&file[base_offset..]);
    let mut buf: Vec<u8> = file[..filelen].to_vec();
    // Pre-loop: buf gets ".~1~" appended at filelen.
    buf.extend_from_slice(b".~1~");

    // opendirat(dir_fd, dir_part + ".") — open the parent directory.
    let mut dirpath = file[..base_offset].to_vec();
    dirpath.push(b'.');
    let cpath = std::ffi::CString::new(dirpath.as_slice()).map_err(|_| 22)?;
    let dir_owned = openat(
        dir_fd,
        cpath.as_c_str(),
        OFlags::RDONLY | OFlags::DIRECTORY,
        Mode::empty(),
    );
    let dir = match dir_owned {
        Ok(d) => d,
        Err(e) => {
            // C returns BACKUP_IS_NEW with the ".~1~" buffer intact.
            let e = e.raw_os_error();
            if e == 12 {
                // ENOMEM
                return Err(12);
            }
            return Ok((buf, NumBackupResult::New));
        }
    };

    let baselen = filelen - base_offset;
    // versionlenmax tracks the stored best (digits + optional '0').
    let mut versionlenmax: usize = 1;
    let mut result = NumBackupResult::New;
    // Current best digits live at buf[filelen+2 .. filelen+2+versionlenmax].
    {
        let mut dbuf = vec![std::mem::MaybeUninit::<u8>::uninit(); 32 * 1024];
        let mut raw = rustix::fs::RawDir::new(&dir, &mut dbuf);
        while let Some(ent) = raw.next() {
            let ent = match ent {
                Ok(e) => e,
                Err(_) => break,
            };
            let name = ent.file_name().to_bytes();
            if name.len() < baselen + 4 {
                continue;
            }
            // memcmp(buf+base_offset, d_name, baselen+2): the stored
            // prefix is basename + ".~".
            let want_prefix_len = baselen + 2;
            if name.len() < want_prefix_len {
                continue;
            }
            let stored_prefix = &buf[base_offset..base_offset + want_prefix_len];
            if name[..want_prefix_len] != *stored_prefix {
                continue;
            }
            let p = &name[baselen + 2..];
            // '1' <= *p <= '9'
            if p.is_empty() || !(b'1'..=b'9').contains(&p[0]) {
                continue;
            }
            let mut all_9s = p[0] == b'9';
            let mut versionlen = 0usize;
            while versionlen < p.len() && p[versionlen].is_ascii_digit() {
                all_9s &= p[versionlen] == b'9';
                versionlen += 1;
            }
            if !(p.get(versionlen) == Some(&b'~') && p.get(versionlen + 1).is_none()) {
                continue;
            }
            let digits = &p[..versionlen];
            // Accept if longer, or same length and stored <= candidate
            // (memcmp(stored, digits, versionlen) <= 0).
            let accept = versionlenmax < versionlen
                || (versionlenmax == versionlen
                    && buf[filelen + 2..filelen + 2 + versionlen] <= *digits);
            if !accept {
                continue;
            }
            versionlenmax = versionlen + usize::from(all_9s);
            result = if all_9s {
                NumBackupResult::Longer
            } else {
                NumBackupResult::SameLength
            };
            // Build incremented digits: candidate + 1, with a leading
            // '0' absorbed when all digits were 9 (carry out).
            let mut new_digits: Vec<u8> = Vec::with_capacity(versionlen + 1);
            if all_9s {
                // "0" + digits, then +1 → "1" + "0"*versionlen
                new_digits.push(b'1');
                new_digits.extend(std::iter::repeat(b'0').take(versionlen));
            } else {
                new_digits.extend_from_slice(digits);
                let mut i = new_digits.len();
                loop {
                    i -= 1;
                    if new_digits[i] == b'9' {
                        new_digits[i] = b'0';
                    } else {
                        new_digits[i] += 1;
                        break;
                    }
                }
            }
            // buf[filelen..] = ".~" + new_digits + "~"
            buf.truncate(filelen);
            buf.extend_from_slice(b".~");
            buf.extend_from_slice(&new_digits);
            buf.push(b'~');
        }
    }
    Ok((buf, result))
}

/// backupfile_internal(dir_fd, file, backup_type, rename=false)
/// — the only mode ln uses (find_backup_file_name). `file` is
/// relative to dir_fd. Returns the backup name (same relative form).
pub fn backupfile_internal(
    dir_fd: rustix::fd::BorrowedFd<'_>,
    file: &[u8],
    backup_type: BackupType,
    simple_suffix: &[u8],
) -> Result<Vec<u8>, i32> {
    let base_offset = last_component(file);
    let filelen = base_offset + base_len(&file[base_offset..]);

    let mut s: Vec<u8> = file[..filelen].to_vec();
    if backup_type == BackupType::SimpleBackups {
        s.extend_from_slice(simple_suffix);
        s.push(0); // NUL not needed; kept for parity of length math
        s.pop();
        return Ok(s);
    }

    // Numbered family: numbered_backup scans and appends ".~N~".
    let (mut buf, result) = numbered_backup(dir_fd, &s, base_offset)?;
    let mut bt = backup_type;
    if result == NumBackupResult::New && bt == BackupType::NumberedExistingBackups {
        bt = BackupType::SimpleBackups;
        buf.truncate(filelen);
        buf.extend_from_slice(simple_suffix);
    }
    // check_extension: on Linux baselen <= 255 always → no-op.
    let _ = bt;
    Ok(buf)
}

/// find_backup_file_name: backupfile_internal with rename=false;
/// xalloc_die on ENOMEM (we propagate as Err(12)).
pub fn find_backup_file_name(
    dir_fd: rustix::fd::BorrowedFd<'_>,
    file: &[u8],
    backup_type: BackupType,
    simple_suffix: &[u8],
) -> Result<Vec<u8>, i32> {
    backupfile_internal(dir_fd, file, backup_type, simple_suffix)
}

// ==================================================================
// force-link.c — atomic replace via temp name + renameat
// ==================================================================

/// samedir_template: dir part of dstname + "CuXXXXXX".
fn samedir_template(dstname: &[u8]) -> Vec<u8> {
    let lc = last_component(dstname);
    let mut t = dstname[..lc].to_vec();
    t.extend_from_slice(b"CuXXXXXX");
    t
}

fn c_path(b: &[u8]) -> Result<std::ffi::CString, i32> {
    std::ffi::CString::new(b).map_err(|_| 22)
}

/// force_linkat(srcdir, srcname, dstdir, dstname, flags, force,
/// linkat_errno). Returns -1 success-existed, 0 success-new,
/// positive errno on failure.
#[allow(clippy::too_many_arguments)]
pub fn force_linkat(
    srcdir: rustix::fd::BorrowedFd<'_>,
    srcname: &[u8],
    dstdir: rustix::fd::BorrowedFd<'_>,
    dstname: &[u8],
    follow: bool,
    force: bool,
    linkat_errno: i32,
) -> i32 {
    use rustix::fs::{linkat, renameat, unlinkat, AtFlags};
    let flags = if follow {
        AtFlags::SYMLINK_FOLLOW
    } else {
        AtFlags::empty()
    };
    let mut link_errno = linkat_errno;
    if link_errno < 0 {
        let cs = match c_path(srcname) {
            Ok(c) => c,
            Err(e) => return e,
        };
        let cd = match c_path(dstname) {
            Ok(c) => c,
            Err(e) => return e,
        };
        link_errno = match linkat(srcdir, cs.as_c_str(), dstdir, cd.as_c_str(), flags) {
            Ok(()) => 0,
            Err(e) => e.raw_os_error(),
        };
    }
    if !force || link_errno != 17 {
        // EEXIST
        return link_errno;
    }
    let mut dsttmp = samedir_template(dstname);
    let cs_src = match c_path(srcname) {
        Ok(c) => c,
        Err(e) => return e,
    };
    let r = try_tempname_len(&mut dsttmp, 0, 6, |cand| {
        let cd = match c_path(cand) {
            Ok(c) => c,
            Err(e) => return Err(e),
        };
        match linkat(srcdir, cs_src.as_c_str(), dstdir, cd.as_c_str(), flags) {
            Ok(()) => Ok(()),
            Err(e) => Err(e.raw_os_error()),
        }
    });
    let err;
    match r {
        Err(e) => err = e,
        Ok(()) => {
            let cd = c_path(&dsttmp).unwrap();
            let cn = c_path(dstname).unwrap();
            err = match renameat(dstdir, cd.as_c_str(), dstdir, cn.as_c_str()) {
                Ok(()) => -1,
                Err(e) => e.raw_os_error(),
            };
            // Unlink DSTTMP even if renameat succeeded.
            let _ = unlinkat(dstdir, cd.as_c_str(), AtFlags::empty());
        }
    }
    err
}

/// force_symlinkat(srcname, dstdir, dstname, force, symlinkat_errno).
pub fn force_symlinkat(
    srcname: &[u8],
    dstdir: rustix::fd::BorrowedFd<'_>,
    dstname: &[u8],
    force: bool,
    symlinkat_errno: i32,
) -> i32 {
    use rustix::fs::{renameat, symlinkat, unlinkat, AtFlags};
    let mut link_errno = symlinkat_errno;
    if link_errno < 0 {
        let cs = match c_path(srcname) {
            Ok(c) => c,
            Err(e) => return e,
        };
        let cd = match c_path(dstname) {
            Ok(c) => c,
            Err(e) => return e,
        };
        link_errno = match symlinkat(cs.as_c_str(), dstdir, cd.as_c_str()) {
            Ok(()) => 0,
            Err(e) => e.raw_os_error(),
        };
    }
    if !force || link_errno != 17 {
        return link_errno;
    }
    let mut dsttmp = samedir_template(dstname);
    let cs_src = match c_path(srcname) {
        Ok(c) => c,
        Err(e) => return e,
    };
    let r = try_tempname_len(&mut dsttmp, 0, 6, |cand| {
        let cd = match c_path(cand) {
            Ok(c) => c,
            Err(e) => return Err(e),
        };
        match symlinkat(cs_src.as_c_str(), dstdir, cd.as_c_str()) {
            Ok(()) => Ok(()),
            Err(e) => Err(e.raw_os_error()),
        }
    });
    match r {
        Err(e) => e,
        Ok(()) => {
            let cd = match c_path(&dsttmp) {
                Ok(c) => c,
                Err(e) => return e,
            };
            let cn = match c_path(dstname) {
                Ok(c) => c,
                Err(e) => return e,
            };
            let err = match renameat(dstdir, cd.as_c_str(), dstdir, cn.as_c_str()) {
                Ok(()) => -1,
                Err(e) => e.raw_os_error(),
            };
            if err != -1 {
                let _ = unlinkat(dstdir, cd.as_c_str(), AtFlags::empty());
            }
            err
        }
    }
}

// ==================================================================
// file-set.c / hash-triple.c / same.c — hard-link clobber protection
// ==================================================================

/// F_triple key: (st_dev, st_ino) + parent dir (dev,ino) + basename.
/// same_name() equivalence: SAME_INODE && identical basenames &&
/// same parent directory (dev+ino via fstatat NOFOLLOW).
type TripleKey = (u64, u64, u64, u64, Vec<u8>);

/// parent_dir_key(name): (dev, ino) of dir_name(name), basename bytes.
fn triple_key(name: &[u8], st_dev: u64, st_ino: u64) -> Result<TripleKey, i32> {
    use rustix::fs::{statat, AtFlags, CWD};
    let lc = last_component(name);
    let base_start = lc;
    let base_len_v = base_len(&name[base_start..]);
    let basename = name[base_start..base_start + base_len_v].to_vec();
    let d = dir_name(name);
    let cd = c_path(&d)?;
    let pst =
        statat(CWD, cd.as_c_str(), AtFlags::SYMLINK_NOFOLLOW).map_err(|e| e.raw_os_error())?;
    Ok((st_dev, st_ino, pst.st_dev, pst.st_ino, basename))
}

/// seen_file(dest_set, file, stats)
pub fn seen_file(
    set: &std::collections::HashSet<TripleKey>,
    name: &[u8],
    st_dev: u64,
    st_ino: u64,
) -> bool {
    match triple_key(name, st_dev, st_ino) {
        Ok(k) => set.contains(&k),
        Err(_) => false,
    }
}

/// record_file(dest_set, file, stats)
pub fn record_file(
    set: &mut std::collections::HashSet<TripleKey>,
    name: &[u8],
    st_dev: u64,
    st_ino: u64,
) {
    if let Ok(k) = triple_key(name, st_dev, st_ino) {
        set.insert(k);
    }
}

/// same_nameat(AT_FDCWD, source, destdir_fd, dest_base): basenames
/// equal AND parent dirs same inode. `dest` is the full dest path for
/// basename purposes; parent compare uses dir_name(dest) vs
/// dir_name(source) — wait, C compares dir_name(source) vs
/// dir_name(dest_base-as-given). dest_base here is a path relative to
/// destdir_fd; dir_name(dest_base)="." for a bare basename → parent
/// stat = statat(destdir_fd, "."). Implement faithfully.
fn same_nameat(
    source: &[u8],
    destdir_fd: rustix::fd::BorrowedFd<'_>,
    dest_base: &[u8],
) -> Result<bool, i32> {
    use rustix::fs::{statat, AtFlags, CWD};
    // identical_basenames: base_len(last_component) equal + memcmp.
    let s_lc = last_component(source);
    let s_base = &source[s_lc..];
    let s_len = base_len(s_base);
    let d_lc = last_component(dest_base);
    let d_base = &dest_base[d_lc..];
    let d_len = base_len(d_base);
    let identical = s_len == d_len && s_base[..s_len] == d_base[..d_len];
    if !identical {
        return Ok(false);
    }
    // compare_dirs: fstatat NOFOLLOW on dir_name(source) vs
    // dir_name(dest_base) — dest_base's dir is relative to destdir_fd.
    let s_dir = dir_name(source);
    let cs = c_path(&s_dir)?;
    let s_st =
        statat(CWD, cs.as_c_str(), AtFlags::SYMLINK_NOFOLLOW).map_err(|e| e.raw_os_error())?;
    let d_dir = dir_name(dest_base);
    let cd = c_path(&d_dir)?;
    let d_st = statat(destdir_fd, cd.as_c_str(), AtFlags::SYMLINK_NOFOLLOW)
        .map_err(|e| e.raw_os_error())?;
    Ok(s_st.st_dev == d_st.st_dev && s_st.st_ino == d_st.st_ino)
}

// ==================================================================
// yesno.c — interactive prompt reader (NLS path: getline + rpmatch)
// ==================================================================

/// yesno(): read a line from stdin; yes iff it begins with y/Y
/// (rpmatch "^[yY]"). EOF/empty → false.
pub fn yesno() -> bool {
    use std::io::Read;
    let mut buf = Vec::new();
    // getline equivalent: read through '\n' or EOF.
    let mut stdin = std::io::stdin().lock();
    let mut byte = [0u8; 1];
    loop {
        match stdin.read(&mut byte) {
            Ok(0) => break,
            Ok(_) => {
                if byte[0] == b'\n' {
                    break;
                }
                buf.push(byte[0]);
            }
            Err(_) => break,
        }
    }
    matches!(buf.first(), Some(b'y') | Some(b'Y'))
}

// ==================================================================
// ln.c — option state, atomic_link, do_link, main flow
// ==================================================================

/// Global option state (ln.c statics).
pub struct LnCtx {
    pub symbolic_link: bool,
    pub relative: bool,
    pub logical: bool,
    pub interactive: bool,
    pub remove_existing_files: bool,
    pub verbose: bool,
    pub hard_dir_link: bool,
    pub beware_hard_dir_link: bool,
    pub dereference_dest_dir_symlinks: bool,
    pub backup_type: BackupType,
    pub simple_backup_suffix: Vec<u8>,
    pub dest_set: Option<std::collections::HashSet<TripleKey>>,
    pub prog: Vec<u8>,
}

impl LnCtx {
    pub fn new(prog: Vec<u8>) -> Self {
        // logical = !!LINK_FOLLOWS_SYMLINKS → false on Linux (-P default).
        LnCtx {
            symbolic_link: false,
            relative: false,
            logical: false,
            interactive: false,
            remove_existing_files: false,
            verbose: false,
            hard_dir_link: false,
            // beware = !cannot_unlink_dir(); on Linux cannot_unlink_dir
            // is (geteuid() != 0) — set by caller via geteuid.
            beware_hard_dir_link: false,
            dereference_dest_dir_symlinks: true,
            backup_type: BackupType::NoBackups,
            simple_backup_suffix: b"~".to_vec(),
            dest_set: None,
            prog,
        }
    }
}

/// geteuid() != 0 → cannot_unlink_dir() → beware_hard_dir_link=false.
/// root → cannot=false → beware=true (non-atomic hard-link path).
pub fn init_beware(ctx: &mut LnCtx) {
    // SAFETY: geteuid has no failure mode and no side effects.
    let euid = unsafe { libc::geteuid() };
    ctx.beware_hard_dir_link = euid == 0;
}

/// atomic_link(source, destdir_fd, dest_base) → errno or -1 (skipped).
fn atomic_link(
    ctx: &LnCtx,
    source: &[u8],
    destdir_fd: rustix::fd::BorrowedFd<'_>,
    dest_base: &[u8],
) -> i32 {
    use rustix::fs::{linkat, symlinkat, AtFlags, CWD};
    let cs = match c_path(source) {
        Ok(c) => c,
        Err(e) => return e,
    };
    let cd = match c_path(dest_base) {
        Ok(c) => c,
        Err(e) => return e,
    };
    if ctx.symbolic_link {
        if ctx.relative {
            return -1;
        }
        return match symlinkat(cs.as_c_str(), destdir_fd, cd.as_c_str()) {
            Ok(()) => 0,
            Err(e) => e.raw_os_error(),
        };
    }
    if ctx.beware_hard_dir_link {
        return -1;
    }
    let flags = if ctx.logical {
        AtFlags::SYMLINK_FOLLOW
    } else {
        AtFlags::empty()
    };
    match linkat(CWD, cs.as_c_str(), destdir_fd, cd.as_c_str(), flags) {
        Ok(()) => 0,
        Err(e) => e.raw_os_error(),
    }
}

fn is_dir_mode(mode: u32) -> bool {
    mode & 0o170000 == 0o040000
}

/// error(0, err, "fmt", args...) — "prog: MSG[: ERR]\n" on stderr.
fn err_msg(ctx: &LnCtx, msg: Vec<u8>, err: i32) {
    use std::io::Write as _;
    let mut m = ctx.prog.clone();
    m.extend_from_slice(b": ");
    m.extend_from_slice(&msg);
    if err != 0 {
        m.extend_from_slice(b": ");
        m.extend_from_slice(&errno_str(err));
    }
    m.push(b'\n');
    let _ = std::io::stderr().write_all(&m);
}

/// error(EXIT_FAILURE, err, msg) — print and exit 1 (no try-help).
pub fn fatal_msg(ctx: &LnCtx, msg: Vec<u8>, err: i32) -> ! {
    err_msg(ctx, msg, err);
    std::process::exit(1);
}

/// convert_abs_rel(from, target): canonicalize both (CAN_MISSING),
/// relpath realfrom against realdest; fallback = from unchanged.
fn convert_abs_rel(from: &[u8], target: &[u8]) -> Vec<u8> {
    let targetdir = dir_name(target);
    let realdest = canonicalize(&targetdir, CAN_MISSING).ok();
    let realfrom = canonicalize(from, CAN_MISSING).ok();
    if let (Some(rd), Some(rf)) = (realdest, realfrom) {
        if let Some(rel) = relpath(&rf, &rd) {
            return rel;
        }
    }
    from.to_vec()
}

/// do_link — faithful port of ln.c do_link.
/// `dest_base` is the link name relative to `destdir_fd` (or a full
/// relative path when destdir_fd is CWD); `dest` is the display name.
/// `link_errno`: -1 = not attempted, 0 = already linked, >0 = errno.
#[allow(clippy::too_many_arguments)]
fn do_link(
    ctx: &mut LnCtx,
    source_in: &[u8],
    destdir_fd: rustix::fd::BorrowedFd<'_>,
    dest_base: &[u8],
    dest: &[u8],
    link_errno_in: i32,
) -> bool {
    use rustix::fs::{renameat, stat, statat, AtFlags, CWD};
    let mut link_errno = link_errno_in;
    let mut source: &[u8] = source_in;
    let mut source_stats: Option<rustix::fs::Stat> = None;
    let mut backup_base: Option<Vec<u8>> = None;
    let rel_source: Option<Vec<u8>>;
    let nofollow = if ctx.logical {
        AtFlags::empty()
    } else {
        AtFlags::SYMLINK_NOFOLLOW
    };

    if link_errno < 0 {
        link_errno = atomic_link(ctx, source, destdir_fd, dest_base);
    }

    // Get SOURCE_STATS if later code will need it.
    if (link_errno != 0 || ctx.dest_set.is_some()) && !ctx.symbolic_link {
        let cs = match c_path(source) {
            Ok(c) => c,
            Err(e) => {
                err_msg(ctx, b"failed to access ".to_vec(), e);
                // unreachable-ish; quoteaf below not needed for EINVAL
                return false;
            }
        };
        match statat(CWD, cs.as_c_str(), nofollow) {
            Ok(st) => source_stats = Some(st),
            Err(e) => {
                let mut m = b"failed to access ".to_vec();
                m.extend_from_slice(&quoteaf(source));
                err_msg(ctx, m, e.raw_os_error());
                return false;
            }
        }
    }

    if link_errno != 0 {
        // hard link to directory check (source_stats valid here:
        // !symbolic_link && link_errno!=0 ⇒ the fstatat ran).
        if !ctx.symbolic_link
            && !ctx.hard_dir_link
            && source_stats.as_ref().map(|s| is_dir_mode(s.st_mode)) == Some(true)
        {
            let m = quotef(source);
            let mut full = m;
            full.extend_from_slice(b": hard link not allowed for directory");
            err_msg(ctx, full, 0);
            return false;
        }

        if ctx.relative {
            let r = convert_abs_rel(source, dest);
            rel_source = Some(r);
            source = rel_source.as_deref().unwrap();
        }

        let mut force = ctx.remove_existing_files
            || ctx.interactive
            || ctx.backup_type != BackupType::NoBackups;

        if force {
            let cb = match c_path(dest_base) {
                Ok(c) => c,
                Err(e) => {
                    err_msg(ctx, b"failed to access ".to_vec(), e);
                    return false;
                }
            };
            match statat(destdir_fd, cb.as_c_str(), AtFlags::SYMLINK_NOFOLLOW) {
                Err(e) => {
                    let en = e.raw_os_error();
                    if en != 2 {
                        // ENOENT
                        let mut m = b"failed to access ".to_vec();
                        m.extend_from_slice(&quoteaf(dest));
                        err_msg(ctx, m, en);
                        return false;
                    }
                    force = false;
                }
                Ok(dst) => {
                    if is_dir_mode(dst.st_mode) {
                        let mut m = quotef(dest);
                        m.extend_from_slice(b": cannot overwrite directory");
                        err_msg(ctx, m, 0);
                        return false;
                    }
                    if let Some(set) = &ctx.dest_set {
                        if seen_file(set, dest, dst.st_dev, dst.st_ino) {
                            let mut m = Vec::new();
                            m.extend_from_slice(b"will not overwrite just-created ");
                            m.extend_from_slice(&quoteaf(dest));
                            m.extend_from_slice(b" with ");
                            m.extend_from_slice(&quoteaf(source));
                            err_msg(ctx, m, 0);
                            return false;
                        }
                    }
                    // Same-file check.
                    let do_check = if ctx.backup_type != BackupType::NoBackups {
                        !ctx.symbolic_link
                    } else {
                        ctx.remove_existing_files
                    };
                    if do_check {
                        if source_stats.is_none() {
                            if let Ok(c) = c_path(source) {
                                source_stats = stat(c.as_c_str()).ok();
                            }
                        }
                        if let Some(ss) = &source_stats {
                            if ss.st_dev == dst.st_dev
                                && ss.st_ino == dst.st_ino
                                && (ss.st_nlink == 1
                                    || same_nameat(source, destdir_fd, dest_base).unwrap_or(false))
                            {
                                let mut m = Vec::new();
                                m.extend_from_slice(&quoteaf(source));
                                m.extend_from_slice(b" and ");
                                m.extend_from_slice(&quoteaf(dest));
                                m.extend_from_slice(b" are the same file");
                                err_msg(ctx, m, 0);
                                return false;
                            }
                        }
                    }
                    if link_errno < 0 || link_errno == 17 {
                        // EEXIST
                        if ctx.interactive {
                            use std::io::Write as _;
                            let mut p = ctx.prog.clone();
                            p.extend_from_slice(b": replace ");
                            p.extend_from_slice(&quoteaf(dest));
                            p.extend_from_slice(b"? ");
                            let _ = std::io::stderr().write_all(&p);
                            let _ = std::io::stderr().flush();
                            if !yesno() {
                                return false;
                            }
                        }
                        if ctx.backup_type != BackupType::NoBackups {
                            match find_backup_file_name(
                                destdir_fd,
                                dest_base,
                                ctx.backup_type,
                                &ctx.simple_backup_suffix,
                            ) {
                                Ok(bb) => {
                                    let c_old = c_path(dest_base).unwrap();
                                    let c_new = c_path(&bb).unwrap();
                                    match renameat(
                                        destdir_fd,
                                        c_old.as_c_str(),
                                        destdir_fd,
                                        c_new.as_c_str(),
                                    ) {
                                        Ok(()) => backup_base = Some(bb),
                                        Err(e) => {
                                            let en = e.raw_os_error();
                                            if en != 2 {
                                                // ENOENT
                                                let mut m = b"cannot backup ".to_vec();
                                                m.extend_from_slice(&quoteaf(dest));
                                                err_msg(ctx, m, en);
                                                return false;
                                            }
                                            force = false;
                                        }
                                    }
                                }
                                Err(en) => {
                                    // xalloc_die on ENOMEM — treat as fatal.
                                    let mut m = b"cannot backup ".to_vec();
                                    m.extend_from_slice(&quoteaf(dest));
                                    err_msg(ctx, m, en);
                                    return false;
                                }
                            }
                        }
                    }
                }
            }
        }

        link_errno = if ctx.symbolic_link {
            force_symlinkat(source, destdir_fd, dest_base, force, link_errno)
        } else {
            force_linkat(
                CWD,
                source,
                destdir_fd,
                dest_base,
                ctx.logical,
                force,
                link_errno,
            )
        };
        // link_errno < 0 now means "worked, dest existed".
    }

    if link_errno <= 0 {
        if !ctx.symbolic_link {
            if let (Some(set), Some(ss)) = (&mut ctx.dest_set, &source_stats) {
                record_file(set, dest, ss.st_dev, ss.st_ino);
            }
        }
        if ctx.verbose {
            use std::io::Write as _;
            let mut out = Vec::new();
            if let Some(bb) = &backup_base {
                // quoted_backup: destdir part of dest + backup_base.
                let dirlen = dest.len() - dest_base.len();
                let mut bpath = dest[..dirlen].to_vec();
                bpath.extend_from_slice(bb);
                out.extend_from_slice(&quoteaf(&bpath));
                out.extend_from_slice(b" ~ ");
            }
            out.extend_from_slice(&quoteaf(dest));
            out.push(b' ');
            out.push(if ctx.symbolic_link { b'-' } else { b'=' });
            out.push(b'>');
            out.push(b' ');
            out.extend_from_slice(&quoteaf(source));
            out.push(b'\n');
            let _ = std::io::stdout().write_all(&out);
        }
        true
    } else {
        // error(0, link_errno, fmt, dest, source)
        let en = link_errno;
        let msg: Vec<u8> = if ctx.symbolic_link {
            if en != 36 && !source.is_empty() {
                // ENAMETOOLONG = 36
                let mut m = b"failed to create symbolic link ".to_vec();
                m.extend_from_slice(&quoteaf(dest));
                m
            } else {
                let mut m = b"failed to create symbolic link ".to_vec();
                m.extend_from_slice(&quoteaf(dest));
                m.extend_from_slice(b" -> ");
                m.extend_from_slice(&quoteaf(source));
                m
            }
        } else if en == 31 {
            // EMLINK
            let mut m = b"failed to create hard link to ".to_vec();
            m.extend_from_slice(&quoteaf(dest));
            m
        } else if en == 122 || en == 17 || en == 28 || en == 30 {
            // EDQUOT=122, EEXIST=17, ENOSPC=28, EROFS=30
            let mut m = b"failed to create hard link ".to_vec();
            m.extend_from_slice(&quoteaf(dest));
            m
        } else {
            let mut m = b"failed to create hard link ".to_vec();
            m.extend_from_slice(&quoteaf(dest));
            m.extend_from_slice(b" => ");
            m.extend_from_slice(&quoteaf(source));
            m
        };
        err_msg(ctx, msg, en);
        if let Some(bb) = &backup_base {
            if let (Ok(o), Ok(n)) = (c_path(bb), c_path(dest_base)) {
                if let Err(e) = renameat(destdir_fd, o.as_c_str(), destdir_fd, n.as_c_str()) {
                    let mut m = b"cannot un-backup ".to_vec();
                    m.extend_from_slice(&quoteaf(dest));
                    err_msg(ctx, m, e.raw_os_error());
                }
            }
        }
        false
    }
}

/// Parameters gathered by the option parser (main.rs).
pub struct LnParams {
    /// -t DIRECTORY (already stat-validated as a directory).
    pub target_directory: Option<Vec<u8>>,
    /// -T / --no-target-directory.
    pub no_target_directory: bool,
    /// -b or --backup given.
    pub make_backups: bool,
    /// --backup=CONTROL argument.
    pub version_control_string: Option<Vec<u8>>,
    /// -S / --suffix argument.
    pub backup_suffix: Option<Vec<u8>>,
}

const EEXIST: i32 = 17;
const ENOTDIR: i32 = 20;

/// usage(EXIT_FAILURE) tail: "Try 'prog --help'..." then exit 1.
fn usage_fail(ctx: &LnCtx) -> ! {
    use std::io::Write as _;
    let mut m = ctx.prog.clone();
    m.extend_from_slice(b": ");
    // The error message was already printed by caller? No — C calls
    // error(0,0,msg) THEN usage() which prints try-help. We print
    // try-help only; caller prints msg first.
    let _ = &mut m;
    let mut t = b"Try '".to_vec();
    t.extend_from_slice(&ctx.prog);
    t.extend_from_slice(b" --help' for more information.\n");
    let _ = std::io::stderr().write_all(&t);
    std::process::exit(1);
}

/// Run the ln flow. Returns process exit code.
pub fn ln_run(ctx: &mut LnCtx, files: &[Vec<u8>], p: &LnParams) -> i32 {
    use rustix::fs::{openat, Mode, OFlags, CWD};
    let n_files0 = files.len();

    if n_files0 == 0 {
        err_msg(ctx, b"missing file operand".to_vec(), 0);
        usage_fail(ctx);
    }

    if ctx.relative && !ctx.symbolic_link {
        fatal_msg(ctx, b"cannot do --relative without --symbolic".to_vec(), 0);
    }

    if !ctx.hard_dir_link {
        // priv_set_remove_linkdir(): no-op on Linux.
        init_beware(ctx);
    }

    let mut n_files = n_files0;
    let mut target_directory: Option<Vec<u8>> = p.target_directory.clone();
    let mut destdir_fd: Option<std::os::fd::OwnedFd> = None;
    let mut link_errno: i32 = -1;

    if p.no_target_directory {
        if target_directory.is_some() {
            fatal_msg(
                ctx,
                b"cannot combine --target-directory and --no-target-directory".to_vec(),
                0,
            );
        }
        if n_files != 2 {
            if n_files < 2 {
                let mut m = b"missing destination file operand after ".to_vec();
                m.extend_from_slice(&quoteaf(&files[0]));
                err_msg(ctx, m, 0);
            } else {
                let mut m = b"extra operand ".to_vec();
                m.extend_from_slice(&quoteaf(&files[2]));
                err_msg(ctx, m, 0);
            }
            usage_fail(ctx);
        }
    } else if n_files < 2 && target_directory.is_none() {
        target_directory = Some(b".".to_vec());
        // destdir_fd stays None → CWD
    } else {
        if n_files == 2 && target_directory.is_none() {
            link_errno = atomic_link(ctx, &files[0], CWD, &files[1]);
        }
        if link_errno < 0 || link_errno == EEXIST || link_errno == ENOTDIR || link_errno == EINVAL {
            let d = match &target_directory {
                Some(t) => t.clone(),
                None => files[n_files - 1].clone(),
            };
            let mut flags = OFlags::PATH | OFlags::DIRECTORY;
            if !ctx.dereference_dest_dir_symlinks {
                flags |= OFlags::NOFOLLOW;
            }
            let cd = match c_path(&d) {
                Ok(c) => c,
                Err(e) => fatal_msg(ctx, b"target ".to_vec(), e),
            };
            match openat(CWD, cd.as_c_str(), flags, Mode::empty()) {
                Ok(fd) => {
                    if target_directory.is_none() {
                        n_files -= 1;
                    }
                    target_directory = Some(d);
                    destdir_fd = Some(fd);
                }
                Err(e) => {
                    let en = e.raw_os_error();
                    if !(n_files == 2 && target_directory.is_none()) {
                        let mut m = b"target ".to_vec();
                        m.extend_from_slice(&quoteaf(&d));
                        fatal_msg(ctx, m, en);
                    }
                }
            }
        }
    }

    ctx.backup_type = if p.make_backups {
        match xget_version(p.version_control_string.as_deref(), &ctx.prog) {
            Ok(t) => t,
            Err(()) => return 1,
        }
    } else {
        BackupType::NoBackups
    };
    ctx.simple_backup_suffix = resolve_simple_backup_suffix(p.backup_suffix.as_deref());

    let dfd = || -> rustix::fd::BorrowedFd<'_> {
        match &destdir_fd {
            Some(f) => std::os::fd::AsFd::as_fd(f),
            None => CWD,
        }
    };

    let ok = if let Some(td) = &target_directory {
        if n_files >= 2
            && ctx.remove_existing_files
            && !ctx.symbolic_link
            && ctx.backup_type != BackupType::NumberedBackups
        {
            ctx.dest_set = Some(std::collections::HashSet::new());
        }
        let mut ok = true;
        for f in files.iter().take(n_files) {
            let lc = last_component(f);
            let base = &f[lc..];
            let (mut dest, base_off) = file_name_concat(td, base);
            // strip_trailing_slashes(dest_base): dest_base is the tail.
            let mut db = dest[base_off..].to_vec();
            strip_trailing_slashes(&mut db);
            dest.truncate(base_off);
            dest.extend_from_slice(&db);
            let dest_base = db;
            ok &= do_link(ctx, f, dfd(), &dest_base, &dest, -1);
        }
        ok
    } else {
        do_link(ctx, &files[0], CWD, &files[1], &files[1], link_errno)
    };

    if ok {
        0
    } else {
        1
    }
}
