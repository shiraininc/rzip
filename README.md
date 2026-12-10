# rzip 1.0 (Rust edition)

**rzip** is a repetition-aware ultra compressor: SHA-256 chunk deduplication
followed by LZMA-ultra (xz). Huge ratios on repetitive data, solid ratios on
mixed data, honest ~1x on random or already-compressed input.

**Single static binary. No dependencies. Works on any Linux distro
(Debian / Kali / Ubuntu / Alpine / Fedora / Arch), x86\_64 or ARM64.**

This is a **pure-Rust rewrite** of the original Python implementation. The
`.rz` archive format (RZIP v1) is unchanged and **byte-compatible in both
directions**: the Rust tool reads archives made by Python rzip 1.0, and
Python rzip 1.0 reads archives made by this tool.

```
    python rzip.py compress big.log        -> big.log.rz
    rzip compress big.log                  -> big.log.rz        (Rust)
```

## Install — one command

Kali / Debian / Ubuntu / any Linux, one line, system-wide (`/usr/local/bin`):

```sh
curl -fsSL https://raw.githubusercontent.com/shiraininc/rzip/main/install.sh | bash
```

The installer auto-detects your architecture, downloads the static binary
from the latest GitHub Release, verifies its SHA-256 checksum and installs
it (uses `sudo` only if needed). Custom location: `curl ... | PREFIX=/opt bash`
or `curl ... | PREFIX="$HOME/.local/bin" bash` for a no-root install.

Via npm (uses the prebuilt binaries committed to this repo — no compiler,
no downloads outside npm itself):

```sh
npm install -g github:shiraininc/rzip
```

Via cargo (compiles from source, needs Rust 1.85+):

```sh
cargo install --git https://github.com/shiraininc/rzip rzip
```

Manual install from a release asset:

```sh
wget https://github.com/shiraininc/rzip/releases/latest/download/rzip-linux-x86_64 \
  -O /usr/local/bin/rzip && chmod +x /usr/local/bin/rzip
```

## Why this rewrite

| Property | Python 1.0 | Rust 1.0 |
| --- | --- | --- |
| Runtime dependency | Python 3.3+ | none |
| LZMA engine | liblzma (C, via stdlib) | pure-Rust `lzma-rust2` |
| Dedup scan | single-core | parallel (all cores, order-preserving) |
| Binary | script | single static-pie ELF, ~0.8 MB, no libc needed |
| `.rz` v1 archives | read/write | read/write (same format) |

The compression engine is implemented entirely in Rust — no C is compiled
into the binary, and the shipped executables are fully static musl builds
(`static-pie`), so they run on any Linux of the matching architecture,
including scratch/alpine containers and initramfs.

## Measured on this build (2-core x86_64 sandbox)

| Workload | Rust archive | Python archive | Rust time | Python time |
| --- | --- | --- | --- | --- |
| 67 MB / 3,655 mixed files (text, binaries) | 10,895,786 B | 10,923,254 B | 33.1 s | 26.7 s |
| 85 MB test set (5 MB random + 80 MB repeat) | 5.0 MB | 5.0 MB | 1.2 s* | 1.2 s |
| 64 MB pure repetition | 1,049,098 B | — | <1 s | — |
| 600 MB unique random (worst case) | 600.1 MB (1.0:1) | — | 458.9 s | — |

\* release build. Dedup statistics are bit-identical between the two tools on
the same inputs; archive sizes differ only through encoder internals (the
Rust build came out slightly *smaller* on the mixed corpus). Encoding is
typically within ~1.0–1.3x of liblzma; on pathological incompressible data
both ratio and speed are dominated by the format itself. Verify/extract runs
at hundreds of MB/s (600 MB unique payload verified in 2.4 s).

## Offline kit install

`dist/` in this repo (and the release assets) contains the two fully static
binaries: `rzip-linux-x86_64` and `rzip-linux-aarch64`. If you downloaded the
folder, run the local installer — it picks the right binary automatically:

```sh
./install.sh                 # -> /usr/local/bin/rzip
./install.sh /opt/bin        # custom prefix
sudo ./install.sh            # if you install system-wide
```

Manual install is just:

```sh
install -m 755 rzip-linux-x86_64 /usr/local/bin/rzip
```

## Usage (identical to the Python original)

```
rzip compress big.log                    -> big.log.rz
rzip c dir1 file2.txt -o pack.rz         -> pack.rz
rzip extract big.log.rz -d outdir        -> outdir/...
rzip x big.log.rz                        -> ./...
rzip verify big.log.rz
rzip t big.log.rz
rzip info big.log.rz
rzip i big.log.rz
```

Options:

| Flag | Meaning |
| --- | --- |
| `-o, --output` | output archive (default: `<name>.rz`, or `archive.rz` for multiple inputs) |
| `--chunk-mib` | dedup chunk size in MiB (default 1, max 1536) |
| `--dict-mib` | override LZMA dictionary size in MiB (default 64 for ultra; 1–1536) |
| `--fast` | LZMA preset 6|EXTREME instead of ultra 9|EXTREME |

Exit codes: `0` success, `1` operational error, `2` CLI error or failed
checksum verification.

## Archive format (RZIP v1)

```
[magic 'RZIP'][version: u8 = 1][meta_len: u32 LE]
[xz payload: every unique chunk, concatenated in first-seen order,
 compressed as one xz stream (LZMA2, dict 64 MiB ultra / 8 MiB fast, CRC64)]
[json metadata: {"rzip":1,"chunk":N,"entries":[{name,size,mtime,sha,chunks:[...]}],
                 "unique":[{"h":sha256hex,"n":len}, ...]}]
```

- Chunk dedup: SHA-256 per fixed-size chunk; duplicate chunks are stored once
  and referenced by index, in any pattern.
- Integrity: SHA-256 per file plus the xz container's own CRC64.
- Extraction restores mtime and rejects traversal names (`safe_name`).

## Compatibility notes

- Archives from Python rzip 1.0 work in the Rust tool and vice versa —
  covered by an automated 69-case test suite including both interop
  directions (`tests/integration.sh`).
- **Empty-file archives**: the Python original cannot verify or extract an
  archive whose unique-chunk set is empty (its decompressor never reaches the
  xz end marker, so `eof` stays false and it aborts). This rewrite handles
  that case correctly; archives with zero unique chunks are a corner case of
  the format that Python 1.0 simply cannot read from *any* producer.
- The dedup scan is parallelized with `std::thread` (one reader +
  `cores-1` hashers, results re-ordered by sequence number), so first-seen
  chunk order — and therefore archive layout — stays exactly compatible.
- `--chunk-mib` accepts 1–1536 (the Python tool would attempt arbitrarily
  large chunk allocations and fail later; both reject unusable values).

## Building from source

```sh
cargo build --release                        # native build
cargo build --release --target x86_64-unknown-linux-musl   # fully static
cargo build --release --target aarch64-unknown-linux-musl  # ARM64 static
cargo test                                   # unit tests
RZIP=target/release/rzip bash tests/integration.sh          # 69-case suite
```

Requirements: Rust 1.85+ (edition 2021, std). No C compiler, no system
libraries, no Python — the `.cargo/config.toml` routes musl builds through
`rust-lld`, so static binaries build with nothing but the toolchain.

## Layout

```
src/main.rs        entry point, command dispatch
src/args.rs        argparse-compatible CLI (subcommands c/x/t/i, aliases)
src/compress.rs    pass 1 parallel dedup scan, pass 2 LZMA write, metadata
src/reconstruct.rs shared decode+assemble engine for extract/verify
src/xzio.rs        xz encode options + streaming decode into RAM/temp store
src/container.rs   header parsing + serde metadata (RZIP v1)
src/progress.rs    single-line stderr progress bar
src/output.rs      summary panel, TTY colors
src/util.rs        sizes, hex, paths, POSIX FFI (isatty/utimensat)
tests/integration.sh  full behavior + interop test suite
install.sh         one-line remote installer (curl | bash)
bin/rzip.js        npm launcher (picks dist/ binary for the machine)
dist/              prebuilt static binaries + SHA256SUMS.txt (npm / offline)
reference/rzip.py  original Python 1.0 implementation (compat cross-checks)
.github/workflows  CI (tests) and Release (musl builds on tags)
```
