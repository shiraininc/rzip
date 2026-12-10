// progress.rs -- lightweight single-line progress bar on stderr.
// Renders live only when stderr is a TTY; silent otherwise (mirrors the
// behaviour of the rich-based progress in the Python original).

use std::io::Write;
use std::time::{Duration, Instant};

use crate::util::{hsize, stderr_is_tty, trunc};

pub struct Progressor {
    desc: String,
    total: u64,
    done: u64,
    t0: Instant,
    tty: bool,
    drawn: bool,
    last_draw: Instant,
}

impl Progressor {
    pub fn new(desc: &str, total: u64) -> Progressor {
        Progressor {
            desc: trunc(desc, 18),
            total: total.max(1),
            done: 0,
            t0: Instant::now(),
            tty: stderr_is_tty(),
            drawn: false,
            last_draw: Instant::now() - Duration::from_millis(500),
        }
    }

    pub fn advance(&mut self, n: u64) {
        self.done = (self.done + n).min(self.total);
        if self.tty && self.last_draw.elapsed() >= Duration::from_millis(100) {
            self.draw();
        }
    }

    fn draw(&mut self) {
        let el = self.t0.elapsed().as_secs_f64().max(0.001);
        let speed = self.done as f64 / el;
        let eta = if speed > 0.0 && self.done < self.total {
            (self.total - self.done) as f64 / speed
        } else {
            0.0
        };
        let pct = 100.0 * self.done as f64 / self.total as f64;
        let bar_w = 16usize;
        let filled = ((pct / 100.0) * bar_w as f64).round() as usize;
        let filled = filled.min(bar_w);
        let bar = format!("{}{}", "#".repeat(filled), "-".repeat(bar_w - filled));
        let line = format!(
            "\r  {:<18}{:6.1}% [{}] {:>8}/{:<8} {:>8}/s eta {:>3.0}s   ",
            self.desc,
            pct,
            bar,
            hsize(self.done),
            hsize(self.total),
            hsize(speed as u64),
            eta
        );
        let _ = std::io::stderr().write_all(line.as_bytes());
        let _ = std::io::stderr().flush();
        self.drawn = true;
        self.last_draw = Instant::now();
    }

    pub fn close(&mut self) {
        if self.tty {
            self.draw();
            if self.drawn {
                let _ = std::io::stderr().write_all(b"\n");
                let _ = std::io::stderr().flush();
            }
        }
        self.drawn = false;
    }
}
