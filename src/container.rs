// container.rs -- .rz container header + JSON metadata (RZIP v1).
//
// Layout (compatible with the Python original):
//   [magic 'RZIP'][version 1][u32 LE meta_len]
//   [xz payload: unique chunks in first-seen order]
//   [json metadata: entries, chunk index, digests]

use std::fs;
use std::io::{Read, Seek, SeekFrom};

use serde::{Deserialize, Serialize};

use crate::util::die;

pub const MAGIC: &[u8; 4] = b"RZIP";
pub const VERSION: u8 = 1;

#[derive(Serialize, Deserialize, Debug)]
pub struct Meta {
    #[serde(default = "default_version")]
    pub rzip: u32,
    pub chunk: u64,
    #[serde(default)]
    pub entries: Vec<Entry>,
    #[serde(default)]
    pub unique: Vec<Unique>,
}

fn default_version() -> u32 {
    1
}

#[derive(Serialize, Deserialize, Debug)]
pub struct Entry {
    pub name: String,
    pub size: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mtime: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha: Option<String>,
    pub chunks: Vec<u64>,
}

#[derive(Serialize, Deserialize, Debug)]
pub struct Unique {
    pub h: String,
    pub n: u64,
}

/// Parse the .rz header + trailing metadata. Returns (meta, payload_end).
pub fn read_container(path: &str) -> (Meta, u64) {
    let size = match fs::metadata(path) {
        Ok(m) => m.len(),
        Err(e) => die(format!("cannot read archive {}: {}", path, e), 1),
    };
    if size < 9 {
        die(format!("not an rzip archive (too small): {}", path), 1);
    }
    let mut f = match fs::File::open(path) {
        Ok(f) => f,
        Err(e) => die(format!("cannot read archive {}: {}", path, e), 1),
    };
    let mut head = [0u8; 9];
    if let Err(e) = f.read_exact(&mut head) {
        die(format!("cannot read archive {}: {}", path, e), 1);
    }
    if &head[0..4] != MAGIC {
        die(format!("not an rzip archive (bad magic): {}", path), 1);
    }
    let ver = head[4];
    if ver != VERSION {
        die(format!("unsupported rzip version {} in {}", ver, path), 1);
    }
    let meta_len =
        u32::from_le_bytes([head[5], head[6], head[7], head[8]]) as u64;
    if meta_len > size - 9 {
        die("corrupt archive header (metadata length overruns file)".to_string(), 1);
    }
    let payload_end = size - meta_len;
    if f.seek(SeekFrom::Start(payload_end)).is_err() {
        die(format!("cannot read archive {}: seek failed", path), 1);
    }
    let mut buf = vec![0u8; meta_len as usize];
    if let Err(e) = f.read_exact(&mut buf) {
        die(format!("corrupt archive metadata in {}: {}", path, e), 1);
    }
    let meta: Meta = match serde_json::from_slice(&buf) {
        Ok(m) => m,
        Err(e) => die(format!("corrupt archive metadata in {}: {}", path, e), 1),
    };
    (meta, payload_end)
}

/// Serialize metadata compactly (like json.dumps(separators=(",",":"))).
pub fn encode_meta(meta: &Meta) -> Vec<u8> {
    match serde_json::to_vec(meta) {
        Ok(v) => v,
        Err(e) => die(format!("failed to encode archive metadata: {}", e), 1),
    }
}
