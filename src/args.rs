// args.rs -- hand-rolled argparse-compatible CLI (mirrors the Python
// interface: subcommands with aliases, long/short options, interspersed
// positionals, argparse-style error messages and exit codes).

use std::io::Write;
use std::process::exit;

use crate::util::os_args;

pub enum Cmd {
    Compress {
        inputs: Vec<String>,
        output: Option<String>,
        chunk_mib: i64,
        dict_mib: Option<i64>,
        fast: bool,
    },
    Extract {
        archive: String,
        dest: String,
    },
    Verify {
        archive: String,
    },
    Info {
        archive: String,
    },
}

pub const VERSION_LINE: &str = "rzip 1.0";

const GLOBAL_USAGE: &str =
    "usage: rzip [-h] [--version] {compress,c,extract,x,verify,t,info,i} ...";

const GLOBAL_HELP: &str = "\
usage: rzip [-h] [--version] {compress,c,extract,x,verify,t,info,i} ...

rzip - repetition-aware ultra compressor (SHA-256 chunk dedup + LZMA ultra).
Huge ratios on repetitive data; ~1x on random or already-compressed data
(information theory).

positional arguments:
  {compress,c,extract,x,verify,t,info,i}
    compress (c)        compress files/directories into a .rz archive
    extract (x)         extract a .rz archive
    verify (t)          decompress in memory and verify all digests
    info (i)            show archive contents and statistics

options:
  -h, --help            show this help message and exit
  --version             show program's version number and exit
";

const COMPRESS_USAGE: &str = "\
usage: rzip compress [-h] [-o OUTPUT] [--chunk-mib CHUNK_MIB] [--dict-mib DICT_MIB] [--fast]
                     inputs [inputs ...]";

const COMPRESS_HELP: &str = "\
usage: rzip compress [-h] [-o OUTPUT] [--chunk-mib CHUNK_MIB] [--dict-mib DICT_MIB] [--fast]
                     inputs [inputs ...]

compress files/directories into a .rz archive

positional arguments:
  inputs                files or directories

options:
  -h, --help            show this help message and exit
  -o OUTPUT, --output OUTPUT
                        output archive (default: <name>.rz, or archive.rz)
  --chunk-mib CHUNK_MIB
                        dedup chunk size in MiB (default: 1)
  --dict-mib DICT_MIB   override LZMA dictionary size in MiB (default: 64 for
                        preset 9); needs more RAM
  --fast                faster LZMA preset 6 instead of ultra 9
";

const EXTRACT_USAGE: &str = "usage: rzip extract [-h] [-d DEST] archive";

const EXTRACT_HELP: &str = "\
usage: rzip extract [-h] [-d DEST] archive

extract a .rz archive

positional arguments:
  archive               .rz archive path

options:
  -h, --help            show this help message and exit
  -d DEST, --dest DEST  destination directory (default: current dir)
";

const VERIFY_USAGE: &str = "usage: rzip verify [-h] archive";

const VERIFY_HELP: &str = "\
usage: rzip verify [-h] archive

decompress in memory and verify all digests

positional arguments:
  archive               .rz archive path

options:
  -h, --help            show this help message and exit
";

const INFO_USAGE: &str = "usage: rzip info [-h] archive";

const INFO_HELP: &str = "\
usage: rzip info [-h] archive

show archive contents and statistics

positional arguments:
  archive               .rz archive path

options:
  -h, --help            show this help message and exit
";

fn args_err(usage: &str, msg: &str) -> ! {
    let _ = std::io::stderr().write_all(format!("{}\n{}: error: {}\n", usage, "rzip", msg).as_bytes());
    exit(2);
}

fn print_and_exit(text: &str) -> ! {
    print!("{}", text);
    let _ = std::io::stdout().flush();
    exit(0);
}

/// argparse treats "-1" style tokens as positionals when no option looks
/// like a negative number.
fn looks_negative(a: &str) -> bool {
    let b = a.as_bytes();
    b.len() > 1 && b[0] == b'-' && b[1].is_ascii_digit()
}

fn take_value(rest: &[String], i: &mut usize, flag: &str) -> String {
    if *i + 1 >= rest.len() {
        args_err(
            GLOBAL_USAGE,
            &format!("argument {}: expected one argument", flag),
        );
    }
    *i += 1;
    rest[*i].clone()
}

fn parse_i64(flag: &str, val: &str, usage: &str) -> i64 {
    match val.parse::<i64>() {
        Ok(v) => v,
        Err(_) => args_err(
            usage,
            &format!("argument {}: invalid int value: '{}'", flag, val),
        ),
    }
}

pub fn parse() -> Cmd {
    let argv = os_args();
    let mut i = 1;
    let mut cmd_idx: Option<usize> = None;
    while i < argv.len() {
        let a = &argv[i];
        if a == "--" {
            i += 1;
            continue;
        }
        if a == "-h" || a == "--help" {
            print_and_exit(GLOBAL_HELP);
        }
        if a == "--version" {
            println!("{}", VERSION_LINE);
            exit(0);
        }
        if a.starts_with('-') && a.len() > 1 && !looks_negative(a) {
            args_err(GLOBAL_USAGE, &format!("unrecognized arguments: {}", a));
        }
        cmd_idx = Some(i);
        break;
    }
    let ci = match cmd_idx {
        Some(ci) => ci,
        None => args_err(
            GLOBAL_USAGE,
            "the following arguments are required: command",
        ),
    };
    let name = argv[ci].as_str();
    let rest = &argv[ci + 1..];
    match name {
        "compress" | "c" => parse_compress(rest),
        "extract" | "x" => parse_extract(rest),
        "verify" | "t" => parse_verify(rest),
        "info" | "i" => parse_info(rest),
        _ => args_err(
            GLOBAL_USAGE,
            &format!(
                "argument command: invalid choice: '{}' (choose from 'compress', 'c', 'extract', 'x', 'verify', 't', 'info', 'i')",
                name
            ),
        ),
    }
}

fn parse_compress(rest: &[String]) -> Cmd {
    let mut inputs: Vec<String> = Vec::new();
    let mut output: Option<String> = None;
    let mut chunk_mib = 1i64;
    let mut dict_mib: Option<i64> = None;
    let mut fast = false;
    let mut only_pos = false;
    let mut i = 0;
    while i < rest.len() {
        let a = rest[i].clone();
        if !only_pos && a == "--" {
            only_pos = true;
            i += 1;
            continue;
        }
        if !only_pos && (a == "-h" || a == "--help") {
            print_and_exit(COMPRESS_HELP);
        }
        if !only_pos && a == "--fast" {
            fast = true;
            i += 1;
            continue;
        }
        if !only_pos && (a == "--output" || a == "-o") {
            let v = take_value(rest, &mut i, "-o/--output");
            output = Some(v);
            i += 1;
            continue;
        }
        if !only_pos && a.starts_with("--output=") {
            output = Some(a["--output=".len()..].to_string());
            i += 1;
            continue;
        }
        if !only_pos && a.starts_with("-o") && a.len() > 2 && !a.starts_with("--") {
            let v = &a[2..];
            output = Some(v.strip_prefix('=').unwrap_or(v).to_string());
            i += 1;
            continue;
        }
        if !only_pos && (a == "--chunk-mib" || a.starts_with("--chunk-mib=")) {
            let v = if a == "--chunk-mib" {
                take_value(rest, &mut i, "--chunk-mib")
            } else {
                a["--chunk-mib=".len()..].to_string()
            };
            chunk_mib = parse_i64("--chunk-mib", &v, COMPRESS_USAGE);
            i += 1;
            continue;
        }
        if !only_pos && (a == "--dict-mib" || a.starts_with("--dict-mib=")) {
            let v = if a == "--dict-mib" {
                take_value(rest, &mut i, "--dict-mib")
            } else {
                a["--dict-mib=".len()..].to_string()
            };
            dict_mib = Some(parse_i64("--dict-mib", &v, COMPRESS_USAGE));
            i += 1;
            continue;
        }
        if !only_pos && a.starts_with('-') && a.len() > 1 && !looks_negative(&a) {
            args_err(COMPRESS_USAGE, &format!("unrecognized arguments: {}", a));
        }
        inputs.push(a);
        i += 1;
    }
    if inputs.is_empty() {
        args_err(COMPRESS_USAGE, "the following arguments are required: inputs");
    }
    Cmd::Compress {
        inputs,
        output,
        chunk_mib,
        dict_mib,
        fast,
    }
}

fn parse_extract(rest: &[String]) -> Cmd {
    let mut archive: Option<String> = None;
    let mut dest = ".".to_string();
    let mut only_pos = false;
    let mut i = 0;
    while i < rest.len() {
        let a = rest[i].clone();
        if !only_pos && a == "--" {
            only_pos = true;
            i += 1;
            continue;
        }
        if !only_pos && (a == "-h" || a == "--help") {
            print_and_exit(EXTRACT_HELP);
        }
        if !only_pos && (a == "--dest" || a == "-d") {
            let v = take_value(rest, &mut i, "-d/--dest");
            dest = v;
            i += 1;
            continue;
        }
        if !only_pos && a.starts_with("--dest=") {
            dest = a["--dest=".len()..].to_string();
            i += 1;
            continue;
        }
        if !only_pos && a.starts_with("-d") && a.len() > 2 && !a.starts_with("--") {
            let v = &a[2..];
            dest = v.strip_prefix('=').unwrap_or(v).to_string();
            i += 1;
            continue;
        }
        if !only_pos && a.starts_with('-') && a.len() > 1 && !looks_negative(&a) {
            args_err(EXTRACT_USAGE, &format!("unrecognized arguments: {}", a));
        }
        if archive.is_some() {
            args_err(EXTRACT_USAGE, &format!("unrecognized arguments: {}", a));
        }
        archive = Some(a);
        i += 1;
    }
    match archive {
        Some(a) => Cmd::Extract { archive: a, dest },
        None => args_err(EXTRACT_USAGE, "the following arguments are required: archive"),
    }
}

fn parse_verify(rest: &[String]) -> Cmd {
    let mut archive: Option<String> = None;
    let mut only_pos = false;
    let mut i = 0;
    while i < rest.len() {
        let a = rest[i].clone();
        if !only_pos && a == "--" {
            only_pos = true;
            i += 1;
            continue;
        }
        if !only_pos && (a == "-h" || a == "--help") {
            print_and_exit(VERIFY_HELP);
        }
        if !only_pos && a.starts_with('-') && a.len() > 1 && !looks_negative(&a) {
            args_err(VERIFY_USAGE, &format!("unrecognized arguments: {}", a));
        }
        if archive.is_some() {
            args_err(VERIFY_USAGE, &format!("unrecognized arguments: {}", a));
        }
        archive = Some(a);
        i += 1;
    }
    match archive {
        Some(a) => Cmd::Verify { archive: a },
        None => args_err(VERIFY_USAGE, "the following arguments are required: archive"),
    }
}

fn parse_info(rest: &[String]) -> Cmd {
    let mut archive: Option<String> = None;
    let mut only_pos = false;
    let mut i = 0;
    while i < rest.len() {
        let a = rest[i].clone();
        if !only_pos && a == "--" {
            only_pos = true;
            i += 1;
            continue;
        }
        if !only_pos && (a == "-h" || a == "--help") {
            print_and_exit(INFO_HELP);
        }
        if !only_pos && a.starts_with('-') && a.len() > 1 && !looks_negative(&a) {
            args_err(INFO_USAGE, &format!("unrecognized arguments: {}", a));
        }
        if archive.is_some() {
            args_err(INFO_USAGE, &format!("unrecognized arguments: {}", a));
        }
        archive = Some(a);
        i += 1;
    }
    match archive {
        Some(a) => Cmd::Info { archive: a },
        None => args_err(INFO_USAGE, "the following arguments are required: archive"),
    }
}
