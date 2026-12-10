// xzio.rs -- XZ payload encode/decode built on the pure-Rust lzma-rust2 crate.
//
// Encode: streaming XzWriter over the output file (LZMA2 filter, CRC64 check).
// Decode: streaming XzReader over the payload region, decoded once into a
//         chunk store (RAM up to STORE_RAM_LIMIT, else a temp file).

use std::fs;
use std::io::{BufWriter, ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::process;
use std::time::{SystemTime, UNIX_EPOCH};

use lzma_rust2::{CheckType, EncodeMode, MfType, XzOptions, XzReader};

use crate::progress::Progressor;
use crate::util::{die, MIB, STORE_RAM_LIMIT};

/// Mirror Python: LZMA2 with preset 9|EXTREME (ultra) or 6|EXTREME (--fast),
/// optional dict_size override. liblzma preset table: 9 -> 64 MiB, 6 -> 8 MiB;
/// EXTREME sets nice_len=273 and depth_limit=512 in normal/Bt4 mode.
pub fn make_options(fast: bool, dict_mib: Option<i64>) -> XzOptions {
    let preset = if fast { 6 } else { 9 };
    let mut o = XzOptions::with_preset(preset);
    o.check_type = CheckType::Crc64;
    o.lzma_options.mode = EncodeMode::Normal;
    o.lzma_options.mf = MfType::Bt4;
    o.lzma_options.nice_len = 273;
    o.lzma_options.depth_limit = 512;
    if let Some(mib) = dict_mib {
        if !(1..=1536).contains(&mib) {
            die(
                format!("--dict-mib must be between 1 and 1536, got {}", mib),
                1,
            );
        }
        o.lzma_options.dict_size = (mib as u32) * (MIB as u32);
    }
    o
}

enum ReadFail {
    Eof(u64), // missing byte count
    Io(std::io::Error),
}

/// read_exact that reports how many bytes were missing on EOF.
fn read_full<R: Read>(r: &mut R, buf: &mut [u8]) -> Result<(), ReadFail> {
    let mut got = 0usize;
    while got < buf.len() {
        match r.read(&mut buf[got..]) {
            Ok(0) => return Err(ReadFail::Eof((buf.len() - got) as u64)),
            Ok(n) => got += n,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => return Err(ReadFail::Io(e)),
        }
    }
    Ok(())
}

enum StoreData {
    Ram(Vec<u8>),
    Tmp { fh: fs::File, path: PathBuf },
}

/// Chunk store holding one copy of every unique chunk.
pub struct Store {
    data: StoreData,
    offsets: Vec<u64>,
    sizes: Vec<u64>,
}

impl Store {
    /// Load chunk k into `out` (cleared and resized).
    pub fn get_chunk(&mut self, k: usize, out: &mut Vec<u8>) {
        let n = self.sizes[k] as usize;
        let off = self.offsets[k] as usize;
        out.clear();
        out.resize(n, 0);
        match &mut self.data {
            StoreData::Ram(v) => out.copy_from_slice(&v[off..off + n]),
            StoreData::Tmp { fh, .. } => {
                if fh.seek(SeekFrom::Start(off as u64)).is_err() {
                    die("archive store: seek failed".to_string(), 1);
                }
                if let Err(e) = fh.read_exact(out) {
                    die(format!("archive store: read failed: {}", e), 1);
                }
            }
        }
    }
}

impl Drop for Store {
    fn drop(&mut self) {
        if let StoreData::Tmp { path, .. } = &self.data {
            let _ = fs::remove_file(path);
        }
    }
}

/// Decode the xz payload region [9, 9+payload_len) of the archive into a
/// store, one copy of every unique chunk, in first-seen order.
pub fn decode_payload(
    fh: &mut fs::File,
    payload_len: u64,
    ns: &[u64],
    pr: &mut Progressor,
) -> Store {
    let total_stored: u64 = ns.iter().sum();
    if let Err(e) = fh.seek(SeekFrom::Start(9)) {
        die(format!("archive seek failed: {}", e), 1);
    }
    let mut take = fh.take(payload_len);
    let mut xz = XzReader::new(&mut take, false);

    let mut offsets: Vec<u64> = Vec::with_capacity(ns.len());
    let mut pos: u64 = 0;
    let mut tmp_writer: Option<BufWriter<fs::File>> = None;
    let mut tmp_path: Option<PathBuf> = None;

    let mut data = if total_stored <= STORE_RAM_LIMIT {
        StoreData::Ram(vec![0u8; total_stored as usize])
    } else {
        let p = make_temp_path();
        let f = match fs::File::create(&p) {
            Ok(f) => f,
            Err(e) => die(format!("cannot create temp store {}: {}", p.display(), e), 1),
        };
        tmp_writer = Some(BufWriter::with_capacity(4 * 1024 * 1024, f));
        tmp_path = Some(p);
        StoreData::Tmp {
            fh: fs::File::open("/dev/null").unwrap(), // replaced after decode
            path: PathBuf::new(),                     // replaced after decode
        }
    };

    let mut chunk_buf: Vec<u8> = Vec::new();
    for &n in ns {
        chunk_buf.clear();
        chunk_buf.resize(n as usize, 0);
        match &mut data {
            StoreData::Ram(v) => {
                if let Err(e) = read_full(&mut xz, &mut chunk_buf) {
                    read_fail(e);
                }
                v[pos as usize..(pos + n) as usize].copy_from_slice(&chunk_buf);
            }
            StoreData::Tmp { .. } => {
                if let Err(e) = read_full(&mut xz, &mut chunk_buf) {
                    read_fail(e);
                }
                let w = tmp_writer.as_mut().unwrap();
                if let Err(e) = w.write_all(&chunk_buf) {
                    die(format!("temp store write failed: {}", e), 1);
                }
            }
        }
        offsets.push(pos);
        pos += n;
        pr.advance(n);
    }

    // The stream must end cleanly right after the last chunk.
    match xz.read(&mut [0u8; 1]) {
        Ok(0) => {}
        Ok(_) => {} // unreachable in practice
        Err(_) => {
            die("xz payload did not end cleanly; archive is truncated or corrupt".to_string(), 1)
        }
    }

    let data = match data {
        StoreData::Ram(v) => StoreData::Ram(v),
        StoreData::Tmp { .. } => {
            if let Some(w) = tmp_writer.take() {
                if let Err(e) = w.into_inner() {
                    die(format!("temp store flush failed: {}", e), 1);
                }
            }
            let p = tmp_path.unwrap();
            let fh = match fs::File::open(&p) {
                Ok(f) => f,
                Err(e) => die(format!("temp store reopen failed: {}", e), 1),
            };
            StoreData::Tmp { fh, path: p }
        }
    };

    Store {
        data,
        offsets,
        sizes: ns.to_vec(),
    }
}

fn read_fail(e: ReadFail) -> ! {
    match e {
        ReadFail::Eof(missing) => die(
            format!(
                "archive payload truncated or corrupt (expected {} more bytes)",
                missing
            ),
            1,
        ),
        ReadFail::Io(e) => die(format!("archive payload corrupt: {}", e), 1),
    }
}

fn make_temp_path() -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos() as u64 + d.as_secs() * 1_000_000_000)
        .unwrap_or(0);
    std::env::temp_dir().join(format!(
        "rzip-store-{}-{}",
        process::id(),
        nanos
    ))
}
