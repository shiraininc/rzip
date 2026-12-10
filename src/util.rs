// util.rs -- shared helpers: human sizes, hex, path sanitation, collection,
// POSIX FFI (isatty / utimensat) and the die() error primitive.

use std::collections::HashSet;
use std::ffi::CString;
use std::io;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Component, Path, PathBuf};
use std::time::UNIX_EPOCH;

pub const MIB: u64 = 1 << 20;
pub const STORE_RAM_LIMIT: u64 = 512 * MIB; // keep decoded unique chunks in RAM up to this

// ---------------------------------------------------------------- errors --

pub fn die(msg: impl std::fmt::Display, code: i32) -> ! {
    eprintln!("rzip: error: {}", msg);
    std::process::exit(code);
}

// ------------------------------------------------------------- formatting --

/// Human readable size, mirroring the Python original exactly.
pub fn hsize(n: u64) -> String {
    let mut n = n as f64;
    let units = ["B", "KB", "MB", "GB", "TB"];
    for (i, unit) in units.iter().enumerate() {
        if n < 1024.0 || i == units.len() - 1 {
            if i == 0 {
                return format!("{} B", n as i64);
            }
            return format!("{:.1} {}", n, unit);
        }
        n /= 1024.0;
    }
    unreachable!()
}

/// Thousands separators: "{:,}".format(n).
pub fn hnum(n: u64) -> String {
    let s = n.to_string();
    let len = s.len();
    let mut out = String::with_capacity(len + len / 3);
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (len - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

const HEX: &[u8; 16] = b"0123456789abcdef";

pub fn to_hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        s.push(HEX[(b >> 4) as usize] as char);
        s.push(HEX[(b & 0x0f) as usize] as char);
    }
    s
}

/// Truncate to n chars (not bytes), mirroring Python slicing semantics.
pub fn trunc(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

// ------------------------------------------------------------------ time --

pub fn mtime_secs(path: &Path) -> i64 {
    match std::fs::metadata(path) {
        Ok(md) => match md.modified() {
            Ok(t) => t
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0),
            Err(_) => 0,
        },
        Err(_) => 0,
    }
}

// ------------------------------------------------------------------- FFI --

extern "C" {
    fn isatty(fd: i32) -> i32;
}

pub fn stderr_is_tty() -> bool {
    unsafe { isatty(2) == 1 }
}

pub fn stdout_is_tty() -> bool {
    unsafe { isatty(1) == 1 }
}

#[repr(C)]
struct Timespec {
    tv_sec: i64,
    tv_nsec: i64,
}

extern "C" {
    fn utimensat(
        dirfd: i32,
        path: *const std::os::raw::c_char,
        times: *const Timespec,
        flags: i32,
    ) -> i32;
}

const AT_FDCWD: i32 = -100;

/// Set both atime and mtime to `secs` (mirrors os.utime(path, (t, t))).
pub fn set_mtime(path: &Path, secs: i64) -> io::Result<()> {
    let c = CString::new(path.as_os_str().as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path contains NUL"))?;
    let ts = [
        Timespec { tv_sec: secs, tv_nsec: 0 },
        Timespec { tv_sec: secs, tv_nsec: 0 },
    ];
    let r = unsafe {
        utimensat(
            AT_FDCWD,
            c.as_ptr() as *const std::os::raw::c_char,
            ts.as_ptr(),
            0,
        )
    };
    if r != 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

// ------------------------------------------------------------------ paths --

/// os.path.abspath equivalent (lexical normalize + cwd join).
pub fn abspath(p: &str) -> String {
    let path = Path::new(p);
    if path.is_absolute() {
        normalize(path)
    } else {
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/"));
        normalize(&cwd.join(path))
    }
}

fn normalize(p: &Path) -> String {
    let mut out = String::new();
    for c in p.components() {
        match c {
            Component::ParentDir => {
                while out.ends_with('/') {
                    out.pop();
                }
                if let Some(pos) = out.rfind('/') {
                    out.truncate(pos);
                }
            }
            Component::CurDir => {}
            Component::Normal(s) => {
                out.push('/');
                out.push_str(&s.to_string_lossy());
            }
            _ => {}
        }
    }
    if out.is_empty() {
        out.push('/');
    }
    out
}

/// Sanitize an archived file name for extraction (no traversal).
pub fn safe_name(name: &str) -> String {
    let name = name.replace('\\', "/");
    let parts: Vec<&str> = name
        .split('/')
        .filter(|p| !p.is_empty() && *p != "." && *p != ".." && !p.contains('\0'))
        .collect();
    if parts.is_empty() {
        "unnamed".to_string()
    } else {
        parts.join("/")
    }
}

/// os.path.splitext semantics on a bare file name.
pub fn split_ext(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(pos) if pos > 0 => (&name[..pos], &name[pos..]),
        _ => (name, ""),
    }
}

/// Reserve a name that has not been seen yet (name, name_2, name_3, ...).
pub fn unique_name(name: String, seen: &mut HashSet<String>) -> String {
    if seen.insert(name.clone()) {
        return name;
    }
    let (stem, ext) = split_ext(&name);
    let mut i = 2;
    loop {
        let cand = format!("{}_{}{}", stem, i, ext);
        if seen.insert(cand.clone()) {
            return cand;
        }
        i += 1;
    }
}

/// Expand inputs (files or directories) to [(archive_name, full_path)].
/// Mirrors the Python walker: depth-first, per-level sorted, symlinked
/// directories are listed but not descended into.
pub fn collect_files(paths: &[String]) -> Vec<(String, PathBuf)> {
    let mut out: Vec<(String, PathBuf)> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    for p in paths {
        let pb = Path::new(p);
        if pb.is_file() {
            let trimmed = p.trim_end_matches(['/', '\\']);
            let name = Path::new(trimmed)
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| "file".to_string());
            let name = unique_name(name, &mut seen);
            out.push((name, abspath(p).into()));
        } else if pb.is_dir() {
            let abs = abspath(p);
            let abs_path = PathBuf::from(&abs);
            let base = abs_path
                .parent()
                .map(|x| x.to_path_buf())
                .unwrap_or_else(|| PathBuf::from("/"));
            walk_dir(&abs_path, &base, &mut out, &mut seen);
        } else {
            die(format!("input not found: {}", p), 1);
        }
    }
    out
}

fn walk_dir(dir: &Path, base: &Path, out: &mut Vec<(String, PathBuf)>, seen: &mut HashSet<String>) {
    let rd = match std::fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(e) => die(format!("cannot read directory {}: {}", dir.display(), e), 1),
    };
    let mut dirs: Vec<PathBuf> = Vec::new();
    let mut files: Vec<PathBuf> = Vec::new();
    for entry in rd {
        let entry = match entry {
            Ok(e) => e,
            Err(e) => die(format!("cannot list {}: {}", dir.display(), e), 1),
        };
        let path = entry.path();
        // os.walk(followlinks=False) semantics: real directories are
        // descended into (sorted); symlinked directories are skipped
        // entirely; everything else (regular files, symlinked files) is
        // collected as a file.
        let lmd = match std::fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(_) => continue,
        };
        let is_real_dir = match std::fs::metadata(&path) {
            Ok(m) => m.is_dir(),
            Err(_) => false,
        };
        if is_real_dir && !lmd.is_symlink() {
            dirs.push(path);
        } else if is_real_dir {
            // symlink pointing at a directory: os.walk lists it in dirnames
            // but never descends -> skip it completely
        } else {
            files.push(path);
        }
    }
    dirs.sort();
    files.sort();

    for fp in files {
        let rel = match fp.strip_prefix(base) {
            Ok(r) => r.to_string_lossy().into_owned(),
            Err(_) => fp.to_string_lossy().into_owned(),
        };
        let name = unique_name(safe_name(&rel), seen);
        out.push((name, fp));
    }
    for d in dirs {
        walk_dir(&d, base, out, seen);
    }
}

/// Convert OsString arguments (may be non-UTF8) lossily, like Python's
/// surrogate-escaped argv handling in practice.
pub fn os_args() -> Vec<String> {
    std::env::args_os()
        .map(|a| a.into_string().unwrap_or_else(|a| String::from_utf8_lossy(&a.into_vec()).into_owned()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_hsize() {
        assert_eq!(hsize(0), "0 B");
        assert_eq!(hsize(512), "512 B");
        assert_eq!(hsize(1024), "1.0 KB");
        assert_eq!(hsize(1_048_576), "1.0 MB");
        assert_eq!(hsize(1536 * 1024 * 1024), "1.5 GB");
    }

    #[test]
    fn test_hnum() {
        assert_eq!(hnum(0), "0");
        assert_eq!(hnum(999), "999");
        assert_eq!(hnum(1_000_000), "1,000,000");
        assert_eq!(hnum(1_234_567), "1,234,567");
    }

    #[test]
    fn test_safe_name() {
        assert_eq!(safe_name("../../etc/passwd"), "etc/passwd");
        assert_eq!(safe_name("/abs/path/x.txt"), "abs/path/x.txt");
        assert_eq!(safe_name("a\\\\b.txt"), "a/b.txt");
        assert_eq!(safe_name(".."), "unnamed");
        assert_eq!(safe_name(""), "unnamed");
        assert_eq!(safe_name("normal.txt"), "normal.txt");
    }

    #[test]
    fn test_split_ext() {
        assert_eq!(split_ext("file.tar.gz"), ("file.tar", ".gz"));
        assert_eq!(split_ext(".hidden"), (".hidden", ""));
        assert_eq!(split_ext("noext"), ("noext", ""));
    }

    #[test]
    fn test_unique_name() {
        let mut seen = HashSet::new();
        assert_eq!(unique_name("a.txt".into(), &mut seen), "a.txt");
        assert_eq!(unique_name("a.txt".into(), &mut seen), "a_2.txt");
        assert_eq!(unique_name("a.txt".into(), &mut seen), "a_3.txt");
        assert_eq!(unique_name("b".into(), &mut seen), "b");
        assert_eq!(unique_name("b".into(), &mut seen), "b_2");
    }

    #[test]
    fn test_abspath() {
        assert_eq!(abspath("/a/b/../c"), "/a/c");
        assert_eq!(abspath("/"), "/");
        let cwd = std::env::current_dir().unwrap();
        assert_eq!(abspath("x.txt"), cwd.join("x.txt").to_string_lossy());
    }
}
