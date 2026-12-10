// reconstruct.rs -- decode payload once into a chunk store, then assemble
// every entry by pulling its referenced chunks (extract and verify modes).

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::container::{read_container, Meta};
use crate::output::{green, red};
use crate::progress::Progressor;
use crate::util::{abspath, die, hsize, safe_name, set_mtime, to_hex};
use crate::xzio::decode_payload;

pub struct Row {
    pub name: String,
    pub size: u64,
    pub sha_ok: bool,
    pub sha_hex: String,
}

/// Phase A: decode xz payload once into a store. Phase B: assemble entries
/// from the store in entry order, hashing as we go.
/// dest=None -> verify mode (hash only); dest=Some -> extract mode.
pub fn reconstruct(
    meta: &Meta,
    archive: &str,
    payload_end: u64,
    dest: Option<&Path>,
    desc: &str,
) -> Vec<Row> {
    let ns: Vec<u64> = meta.unique.iter().map(|u| u.n).collect();
    let total_stored: u64 = ns.iter().sum();
    let total_orig: u64 = meta.entries.iter().map(|e| e.size).sum();

    let mut fh = match fs::File::open(Path::new(archive)) {
        Ok(f) => f,
        Err(e) => die(format!("cannot read archive {}: {}", archive, e), 1),
    };

    // ---- phase A: decode payload -> store -------------------------------
    let mut pr = Progressor::new(&format!("{} - decode", desc), total_stored);
    let mut store = decode_payload(&mut fh, payload_end - 9, &ns, &mut pr);
    pr.close();

    // ---- phase B: assemble entries from the store ------------------------
    let mut pr2 = Progressor::new(&format!("{} - assemble", desc), total_orig);
    let mut rows = Vec::with_capacity(meta.entries.len());
    for e in &meta.entries {
        let mut hasher = Sha256::new();
        let mut size: u64 = 0;
        let mut target: Option<PathBuf> = None;
        let mut f: Option<fs::File> = None;
        if let Some(d) = dest {
            let t = d.join(safe_name(&e.name));
            if let Some(parent) = t.parent() {
                if !parent.as_os_str().is_empty() {
                    if let Err(er) = fs::create_dir_all(parent) {
                        die(format!("cannot create {}: {}", parent.display(), er), 1);
                    }
                }
            }
            let fio = match fs::File::create(&t) {
                Ok(f) => f,
                Err(er) => die(format!("cannot create {}: {}", t.display(), er), 1),
            };
            f = Some(fio);
            target = Some(t);
        }
        let mut buf = Vec::new();
        for &idx in &e.chunks {
            store.get_chunk(idx as usize, &mut buf);
            hasher.update(&buf);
            size += buf.len() as u64;
            if let Some(ff) = f.as_mut() {
                if let Err(er) = ff.write_all(&buf) {
                    die(format!("write failed: {}", er), 1);
                }
            }
            pr2.advance(buf.len() as u64);
        }
        let sha_hex = to_hex(&hasher.finalize());
        let sha_ok = sha_hex == e.sha.as_deref().unwrap_or("") && size == e.size;
        rows.push(Row {
            name: e.name.clone(),
            size: e.size,
            sha_ok,
            sha_hex,
        });
        if let (Some(t), Some(mt)) = (target, e.mtime) {
            if let Err(er) = set_mtime(&t, mt) {
                die(format!("cannot set mtime on {}: {}", t.display(), er), 1);
            }
        }
    }
    pr2.close();
    rows
}

pub fn run_extract(archive: &str, dest: &Path) {
    let (meta, payload_end) = read_container(archive);
    let rows = reconstruct(&meta, archive, payload_end, Some(dest), "extract");
    let mut ok = true;
    for r in &rows {
        if !r.sha_ok {
            ok = false;
        }
        let status = if r.sha_ok { green("OK") } else { red("CORRUPT") };
        println!(
            "{} {}  {}  sha256 {}...",
            status,
            r.name,
            hsize(r.size),
            &r.sha_hex[..12.min(r.sha_hex.len())]
        );
    }
    let n = rows.len();
    if ok {
        println!(
            "extracted {} file{} to {} -- all checksums verified",
            n,
            if n == 1 { "" } else { "s" },
            abspath(&dest.to_string_lossy())
        );
    } else {
        die("some files failed checksum verification", 2);
    }
}

pub fn run_verify(archive: &str) {
    let (meta, payload_end) = read_container(archive);
    let rows = reconstruct(&meta, archive, payload_end, None, "verify");
    let mut ok = true;
    for r in &rows {
        if !r.sha_ok {
            ok = false;
        }
        let status = if r.sha_ok { green("VERIFIED") } else { red("FAILED") };
        println!(
            "{} {}  {}  sha256 {}...",
            status,
            r.name,
            hsize(r.size),
            &r.sha_hex[..12.min(r.sha_hex.len())]
        );
    }
    let n = rows.len();
    if ok {
        println!(
            "all {} file{} verified: SHA-256 + size match",
            n,
            if n == 1 { "" } else { "s" }
        );
    } else {
        die("checksum verification FAILED", 2);
    }
}
