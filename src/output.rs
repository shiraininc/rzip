// output.rs -- summary panel and colored tokens for TTYs.

use std::sync::atomic::{AtomicBool, Ordering};

static TTY_STDOUT: AtomicBool = AtomicBool::new(false);

pub fn init_colors() {
    TTY_STDOUT.store(crate::util::stdout_is_tty(), Ordering::Relaxed);
}

fn tty() -> bool {
    TTY_STDOUT.load(Ordering::Relaxed)
}

fn paint(code: &str, s: &str) -> String {
    if tty() {
        format!("\x1b[{}m{}\x1b[0m", code, s)
    } else {
        s.to_string()
    }
}

pub fn green(s: &str) -> String {
    paint("32", s)
}

pub fn red(s: &str) -> String {
    paint("31", s)
}

pub fn cyan(s: &str) -> String {
    paint("36", s)
}

/// Print a summary block to stdout, mirroring the Python stats_panel.
pub fn stats_panel(title: &str, rows: &[(&str, String)]) {
    let w = rows.iter().map(|(k, _)| k.chars().count()).max().unwrap_or(0);
    let dashes = "-".repeat(std::cmp::max(8, 46 - title.chars().count()));
    println!("{} {} {}", cyan("---"), title, dashes);
    for (k, v) in rows {
        println!("  {:<w$} : {}", k, v, w = w);
    }
}
