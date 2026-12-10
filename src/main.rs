// rzip 1.0 (Rust) -- repetition-aware ultra compressor.
// SHA-256 chunk dedup + LZMA ultra (pure Rust, lzma-rust2).
// Archive format RZIP v1, byte-compatible with the original Python tool.

mod args;
mod compress;
mod container;
mod info;
mod output;
mod progress;
mod reconstruct;
mod util;
mod xzio;

use std::path::Path;

use args::Cmd;
use util::die;

// Standard Unix CLI behaviour: die silently when stdout/stderr closes early
// (e.g. `rzip info big.rz | head`). Rust defaults to SIG_IGN for SIGPIPE,
// which would turn a closed pipe into a panic.
fn restore_sigpipe() {
    const SIGPIPE: i32 = 13;
    const SIG_DFL: usize = 0;
    extern "C" {
        fn signal(sig: i32, handler: usize) -> usize;
    }
    unsafe {
        signal(SIGPIPE, SIG_DFL);
    }
}

fn main() {
    restore_sigpipe();
    output::init_colors();
    let cmd = args::parse();
    match cmd {
        Cmd::Compress {
            inputs,
            output,
            chunk_mib,
            dict_mib,
            fast,
        } => {
            if chunk_mib < 1 {
                die("--chunk-mib must be >= 1", 1);
            }
            compress::run(&inputs, output.as_deref(), chunk_mib, dict_mib, fast);
        }
        Cmd::Extract { archive, dest } => reconstruct::run_extract(&archive, Path::new(&dest)),
        Cmd::Verify { archive } => reconstruct::run_verify(&archive),
        Cmd::Info { archive } => info::run(&archive),
    }
}
