// compress.rs -- two-pass compressor: parallel SHA-256 dedup index, then
// LZMA-ultra xz payload of the unique chunks, then trailing JSON metadata.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread;
use std::time::Instant;

use lzma_rust2::XzWriter;
use sha2::{Digest, Sha256};

use crate::container::{encode_meta, Entry as MetaEntry, Meta, Unique as MetaUnique, MAGIC, VERSION};
use crate::output::stats_panel;
use crate::progress::Progressor;
use crate::util::{abspath, collect_files, die, hnum, hsize, mtime_secs, to_hex, MIB};
use crate::xzio::make_options;

pub struct EntryT {
    pub name: String,
    pub size: u64,
    pub mtime: i64,
    pub sha: String,
    pub chunks: Vec<u64>,
}

struct ScanPipeline {
    rxr: mpsc::Receiver<(u64, [u8; 32])>,
    pending: HashMap<u64, [u8; 32]>,
    next_seq: u64,
    seen: HashMap<[u8; 32], u64>,
    unique: Vec<(String, u64)>,
    chunk_lists: Vec<Vec<u64>>,
    block_meta: Vec<(usize, u64)>,
}

impl ScanPipeline {
    fn recv_one(&mut self) {
        let (s, d) = match self.rxr.recv() {
            Ok(v) => v,
            Err(_) => die("hash worker stopped unexpectedly", 1),
        };
        self.pending.insert(s, d);
        while let Some(dd) = self.pending.remove(&self.next_seq) {
            self.apply(dd);
            self.next_seq += 1;
        }
    }

    fn apply(&mut self, d: [u8; 32]) {
        let seq = self.next_seq;
        let (fi, n) = self.block_meta[seq as usize];
        let idx = match self.seen.get(&d) {
            Some(&i) => i,
            None => {
                let i = self.unique.len() as u64;
                self.seen.insert(d, i);
                self.unique.push((to_hex(&d), n));
                i
            }
        };
        self.chunk_lists[fi].push(idx);
    }
}

/// Pass 1: read every input chunk-by-chunk, hash blocks on worker threads
/// (parallel dedup scan) while the main thread reads and computes the
/// whole-file digests. Results are reassembled in submission order, so the
/// unique-chunk list keeps strict first-seen order.
fn scan(
    files: &[(String, PathBuf)],
    chunk: usize,
    pr: &mut Progressor,
) -> (Vec<EntryT>, Vec<(String, u64)>) {
    let cores = thread::available_parallelism().map(|n| n.get()).unwrap_or(1);
    let workers = cores.saturating_sub(1).clamp(1, 8);

    let (txw, rxw) = mpsc::channel::<(u64, Vec<u8>)>();
    let (txr, rxr) = mpsc::channel::<(u64, [u8; 32])>();
    // Receiver is single-consumer; share it behind a mutex so workers can
    // pull work items concurrently (lock held only while dequeuing).
    let shared_rx = std::sync::Arc::new(std::sync::Mutex::new(rxw));
    let mut handles = Vec::new();
    for _ in 0..workers {
        let rx = std::sync::Arc::clone(&shared_rx);
        let tx = txr.clone();
        handles.push(thread::spawn(move || loop {
            let item = {
                let guard = match rx.lock() {
                    Ok(g) => g,
                    Err(_) => return,
                };
                guard.recv()
            };
            match item {
                Ok((seq, data)) => {
                    let d: [u8; 32] = Sha256::digest(&data).into();
                    if tx.send((seq, d)).is_err() {
                        break;
                    }
                }
                Err(_) => break,
            }
        }));
    }
    drop(txr);

    let mut pipe = ScanPipeline {
        rxr,
        pending: HashMap::new(),
        next_seq: 0,
        seen: HashMap::new(),
        unique: Vec::new(),
        chunk_lists: vec![Vec::new(); files.len()],
        block_meta: Vec::new(),
    };
    let mut sizes = vec![0u64; files.len()];
    let mut mtimes = vec![0i64; files.len()];
    let mut wholes: Vec<[u8; 32]> = vec![[0u8; 32]; files.len()];
    let mut buf = vec![0u8; chunk];
    let window = (workers as u64 * 4).max(8);
    let mut seq: u64 = 0;

    for (fi, (_name, fp)) in files.iter().enumerate() {
        let mut f = match fs::File::open(fp) {
            Ok(f) => f,
            Err(e) => die(format!("cannot read input {}: {}", fp.display(), e), 1),
        };
        let mut h = Sha256::new();
        loop {
            let mut n = 0usize;
            while n < chunk {
                match f.read(&mut buf[n..]) {
                    Ok(0) => break,
                    Ok(r) => n += r,
                    Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                    Err(e) => die(format!("cannot read input {}: {}", fp.display(), e), 1),
                }
            }
            if n == 0 {
                break;
            }
            h.update(&buf[..n]);
            sizes[fi] += n as u64;
            pr.advance(n as u64);
            // bounded in-flight window keeps memory proportional to workers
            while seq - pipe.next_seq >= window {
                pipe.recv_one();
            }
            if txw.send((seq, buf[..n].to_vec())).is_err() {
                die("hash worker stopped unexpectedly", 1);
            }
            pipe.block_meta.push((fi, n as u64));
            seq += 1;
            if n < chunk {
                break; // short read means EOF reached
            }
        }
        wholes[fi] = h.finalize().into();
        mtimes[fi] = mtime_secs(fp);
    }

    drop(txw);
    for h in handles {
        if h.join().is_err() {
            die("hash worker crashed", 1);
        }
    }
    while pipe.next_seq < seq {
        pipe.recv_one();
    }

    let entries = (0..files.len())
        .map(|i| EntryT {
            name: files[i].0.clone(),
            size: sizes[i],
            mtime: mtimes[i],
            sha: to_hex(&wholes[i]),
            chunks: std::mem::take(&mut pipe.chunk_lists[i]),
        })
        .collect();
    (entries, pipe.unique)
}

pub fn run(
    inputs: &[String],
    output: Option<&str>,
    chunk_mib: i64,
    dict_mib: Option<i64>,
    fast: bool,
) {
    if chunk_mib < 1 {
        die("--chunk-mib must be >= 1", 1);
    }
    if chunk_mib > 1536 {
        die("--chunk-mib too large (max 1536)", 1);
    }
    let chunk = (chunk_mib as u64) * MIB;
    let chunk_usize = chunk as usize;

    let files = collect_files(inputs);
    if files.is_empty() {
        die("no input files to compress", 1);
    }

    // ---- output archive path (mirrors the Python defaulting) ------------
    let out = match output {
        Some(o) => abspath(o),
        None => {
            if inputs.len() == 1 {
                let trimmed = inputs[0].trim_end_matches(['/', '\\']);
                let abs = abspath(trimmed);
                let base = Path::new(&abs)
                    .file_name()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "file".to_string());
                let parent = Path::new(&abs)
                    .parent()
                    .map(|x| x.to_path_buf())
                    .unwrap_or_else(|| PathBuf::from("/"));
                parent
                    .join(format!("{}.rz", base))
                    .to_string_lossy()
                    .into_owned()
            } else {
                abspath("archive.rz")
            }
        }
    };
    for (_n, fp) in &files {
        if fp == &PathBuf::from(&out) {
            die("output archive would overwrite an input file", 1);
        }
    }
    if let Some(parent) = Path::new(&out).parent() {
        if !parent.as_os_str().is_empty() {
            if let Err(e) = fs::create_dir_all(parent) {
                die(format!("cannot create {}: {}", parent.display(), e), 1);
            }
        }
    }

    let total_bytes: u64 = files
        .iter()
        .map(|(_n, fp)| fs::metadata(fp).map(|m| m.len()).unwrap_or(0))
        .sum();

    // ---- pass 1: hash every chunk, build dedup index --------------------
    let t0 = Instant::now();
    let mut pr = Progressor::new("scan / dedup index", total_bytes);
    let (entries, unique) = scan(&files, chunk_usize, &mut pr);
    pr.close();
    let t_scan = t0.elapsed().as_secs_f64();

    let stored_bytes: u64 = unique.iter().map(|u| u.1).sum();
    let slots: u64 = entries.iter().map(|e| e.chunks.len() as u64).sum();
    let dup_slots = slots - unique.len() as u64;
    let dup_bytes = total_bytes.saturating_sub(stored_bytes);

    // ---- pass 2: write unique chunks through LZMA ultra ------------------
    let t1 = Instant::now();
    let mut pr2 = Progressor::new("compress (LZMA ultra)", total_bytes);
    let mut out_file =
        match fs::File::create(&out) {
            Ok(f) => f,
            Err(e) => die(format!("cannot create {}: {}", out, e), 1),
        };
    let mut header = [0u8; 9];
    header[0..4].copy_from_slice(MAGIC);
    header[4] = VERSION;
    header[5..9].copy_from_slice(&0u32.to_le_bytes());
    if let Err(e) = out_file.write_all(&header) {
        die(format!("write failed: {}", e), 1);
    }

    let options = make_options(fast, dict_mib);
    let mut written: HashSet<[u8; 32]> = HashSet::new();
    let mut bw = std::io::BufWriter::with_capacity(1 << 20, out_file);
    let mut xz = match XzWriter::new(&mut bw, options) {
        Ok(x) => x,
        Err(e) => die(format!("cannot start xz encoder: {}", e), 1),
    };

    for (fi, (_name, fp)) in files.iter().enumerate() {
        let mut f = match fs::File::open(fp) {
            Ok(f) => f,
            Err(e) => die(format!("cannot read input {}: {}", fp.display(), e), 1),
        };
        let mut h = Sha256::new();
        let mut buf = vec![0u8; chunk_usize];
        loop {
            let mut n = 0usize;
            while n < chunk_usize {
                match f.read(&mut buf[n..]) {
                    Ok(0) => break,
                    Ok(r) => n += r,
                    Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                    Err(e) => die(format!("cannot read input {}: {}", fp.display(), e), 1),
                }
            }
            if n == 0 {
                break;
            }
            let d: [u8; 32] = Sha256::digest(&buf[..n]).into();
            if !written.contains(&d) {
                written.insert(d);
                if let Err(e) = xz.write_all(&buf[..n]) {
                    die(format!("write failed: {}", e), 1);
                }
            }
            h.update(&buf[..n]);
            pr2.advance(n as u64);
            if n < chunk_usize {
                break;
            }
        }
        let digest: [u8; 32] = h.finalize().into();
        if to_hex(&digest) != entries[fi].sha {
            let _ = xz.finish();
            die(format!("input changed while compressing: {}", fp.display()), 1);
        }
    }
    if let Err(e) = xz.finish() {
        die(format!("cannot finish xz stream: {}", e), 1);
    }
    if let Err(e) = bw.flush() {
        die(format!("write failed: {}", e), 1);
    }

    let meta = Meta {
        rzip: VERSION as u32,
        chunk,
        entries: entries
            .iter()
            .map(|e| MetaEntry {
                name: e.name.clone(),
                size: e.size,
                mtime: Some(e.mtime),
                sha: Some(e.sha.clone()),
                chunks: e.chunks.clone(),
            })
            .collect(),
        unique: unique
            .iter()
            .map(|(h, n)| MetaUnique { h: h.clone(), n: *n })
            .collect(),
    };
    let mbytes = encode_meta(&meta);
    if mbytes.len() > u32::MAX as usize {
        die("archive metadata too large", 1);
    }
    let mut f = match bw.into_inner() {
        Ok(f) => f,
        Err(e) => die(format!("write failed: {}", e.error()), 1),
    };
    if let Err(e) = f.seek(SeekFrom::End(0)) {
        die(format!("write failed: {}", e), 1);
    }
    if let Err(e) = f.write_all(&mbytes) {
        die(format!("write failed: {}", e), 1);
    }
    if let Err(e) = f.seek(SeekFrom::Start(5)) {
        die(format!("write failed: {}", e), 1);
    }
    if let Err(e) = f.write_all(&(mbytes.len() as u32).to_le_bytes()) {
        die(format!("write failed: {}", e), 1);
    }
    pr2.close();
    let elapsed = t1.elapsed().as_secs_f64();

    let arch_size = fs::metadata(&out).map(|m| m.len()).unwrap_or(0);
    let ratio = total_bytes as f64 / arch_size.max(1) as f64;
    let saved = 100.0 * (1.0 - arch_size as f64 / total_bytes.max(1) as f64);
    stats_panel(
        "rzip compress",
        &[
            ("Original", format!("{} ({} bytes)", hsize(total_bytes), hnum(total_bytes))),
            (
                "Deduplicated",
                format!(
                    "{} stored  (removed {} across {} duplicate chunks)",
                    hsize(stored_bytes),
                    hsize(dup_bytes),
                    hnum(dup_slots)
                ),
            ),
            ("Archive", format!("{}  ->  {}", hsize(arch_size), out)),
            ("Ratio", format!("{:.1} : 1   ( {:.1}% smaller )", ratio, saved)),
            ("Time", format!("{:.1}s scan + {:.1}s compress", t_scan, elapsed)),
            (
                "Integrity",
                "SHA-256 per file, XZ integrity checksum".to_string(),
            ),
        ],
    );
}
