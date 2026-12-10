// info.rs -- show archive contents and statistics.

use std::fs;

use crate::container::read_container;
use crate::util::{abspath, hnum, hsize, trunc, MIB};

pub fn run(archive: &str) {
    let (meta, payload_end) = read_container(archive);
    let arch = fs::metadata(archive).map(|m| m.len()).unwrap_or(0);
    let meta_len = arch - payload_end;
    let entries = &meta.entries;
    let unique = &meta.unique;
    let total: u64 = entries.iter().map(|e| e.size).sum();
    let stored: u64 = unique.iter().map(|u| u.n).sum();
    let slots: u64 = entries.iter().map(|e| e.chunks.len() as u64).sum();
    let dup_slots = slots - unique.len() as u64;
    let payload_len = payload_end - 9;

    println!("Archive      : {} ({})", abspath(archive), hsize(arch));
    println!(
        "Format       : RZIP v{}, chunk {:.1} MiB, xz payload {}, meta {}",
        meta.rzip,
        meta.chunk as f64 / MIB as f64,
        hsize(payload_len),
        hsize(meta_len)
    );
    println!("Files        : {}  (total {})", entries.len(), hsize(total));
    for e in entries {
        println!(
            "    {:<44} {:>14}  sha256 {}...",
            trunc(&e.name, 44),
            hsize(e.size),
            trunc(e.sha.as_deref().unwrap_or("?"), 12)
        );
    }
    println!(
        "Dedup        : {} chunks referenced, {} unique, {} duplicate slots",
        hnum(slots),
        hnum(unique.len() as u64),
        hnum(dup_slots)
    );
    if total > 0 {
        println!(
            "Redundancy   : {:.1}% of bytes removed by dedup before LZMA",
            100.0 * (1.0 - stored as f64 / total as f64)
        );
        println!(
            "Ratio so far : {:.1} : 1 (original -> archive)",
            total as f64 / arch.max(1) as f64
        );
    }
}
