//! Progress on standard error: often on a terminal, now and then in a log.
//! Standard output stays for results.

use std::io::{IsTerminal, Write};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use drive_archive::error::Result;
use drive_archive::layout::RECORDS_PREFIX;
use drive_archive::source::Source;

pub struct Progress {
    what: &'static str,
    terminal: bool,
    last: Instant,
    drawn: bool,
    /// Files and bytes that the work has in all.
    pub total: Option<(usize, u64)>,
    files: usize,
    bytes: u64,
}

impl Progress {
    pub fn new(what: &'static str) -> Self {
        Self {
            what,
            terminal: std::io::stderr().is_terminal(),
            last: Instant::now(),
            drawn: false,
            total: None,
            files: 0,
            bytes: 0,
        }
    }

    /// One more file of `bytes` is done.
    pub fn add(&mut self, bytes: u64) {
        self.files += 1;
        self.bytes += bytes;
    }

    /// Shows where the work is, when the last line is old enough.
    pub fn show(&mut self, current: &str) {
        let every = Duration::from_secs(if self.terminal { 1 } else { 60 });
        if self.last.elapsed() < every {
            return;
        }
        self.last = Instant::now();
        let (files, bytes) = self.total.unwrap_or_default();
        let line = format!(
            "{} {} of {files} files, {} of {bytes} bytes; now {}",
            self.what,
            self.files,
            self.bytes,
            crate::shown(current)
        );
        self.print(&line);
    }

    fn print(&mut self, line: &str) {
        let mut err = std::io::stderr().lock();
        if self.terminal {
            // One line that is written over; a long one would wrap.
            let short: String = line.chars().take(100).collect();
            let _ = write!(err, "\r\x1b[K{short}");
            let _ = err.flush();
            self.drawn = true;
        } else {
            let _ = writeln!(err, "{line}");
        }
    }
}

impl Drop for Progress {
    fn drop(&mut self) {
        if self.drawn {
            eprintln!();
        }
    }
}

/// A source that shows how many of its records were read.
pub struct Counted {
    source: Box<dyn Source>,
    state: Mutex<(Progress, usize, usize)>,
}

impl Counted {
    pub fn new(source: Box<dyn Source>) -> Self {
        Self {
            source,
            state: Mutex::new((Progress::new("read"), 0, 0)),
        }
    }
}

impl Source for Counted {
    fn name(&self) -> &str {
        self.source.name()
    }

    fn list(&self, prefix: &str) -> Result<Vec<String>> {
        let keys = self.source.list(prefix)?;
        if prefix.starts_with(RECORDS_PREFIX) {
            eprintln!("reading {} records of {}", keys.len(), self.name());
            self.state.lock().expect("one reader").2 = keys.len();
        }
        Ok(keys)
    }

    fn parallel(&self) -> usize {
        self.source.parallel()
    }

    fn get(&self, key: &str, limit: usize) -> Result<Option<Vec<u8>>> {
        let bytes = self.source.get(key, limit)?;
        if key.starts_with(RECORDS_PREFIX) {
            let mut state = self.state.lock().expect("one reader");
            state.1 += 1;
            let (done, total) = (state.1, state.2);
            let p = &mut state.0;
            let every = Duration::from_secs(if p.terminal { 1 } else { 60 });
            if p.last.elapsed() >= every {
                p.last = Instant::now();
                p.print(&format!("read {done} of {total} records"));
            }
        }
        Ok(bytes)
    }
}
