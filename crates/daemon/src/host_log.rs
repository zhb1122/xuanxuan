//! rc-host's output, kept to a bounded size.
//!
//! Handed down as inherited stdout/stderr, the host would write into a file it holds open for as
//! long as it runs: nothing could rotate it (on Windows not even rename it), and a host left on
//! for weeks fills the disk. Piped through here, each line goes to a file this process alone
//! holds, moved aside once it passes the limit.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

pub struct RotatingLog {
    path: PathBuf,
    file: Option<File>,
    size: u64,
    limit: u64,
}

impl RotatingLog {
    pub fn open(path: &Path, limit: u64) -> Self {
        let mut log = Self { path: path.to_path_buf(), file: None, size: 0, limit };
        log.reopen();
        log
    }

    fn reopen(&mut self) {
        if let Some(parent) = self.path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        self.file = OpenOptions::new().create(true).append(true).open(&self.path).ok();
        self.size = std::fs::metadata(&self.path).map_or(0, |m| m.len());
    }

    pub fn line(&mut self, line: &str) {
        if self.size >= self.limit {
            // Closed first: Windows renames no file that is open.
            self.file = None;
            let _ = std::fs::rename(&self.path, self.path.with_extension("old.log"));
            self.reopen();
        }
        if let Some(file) = self.file.as_mut() {
            if writeln!(file, "{line}").is_ok() {
                self.size += line.len() as u64 + 1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_log_is_moved_aside_past_its_limit_and_never_grows_far_beyond_it() {
        let dir = std::env::temp_dir().join(format!("rc-host-log-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("host.log");
        let mut log = RotatingLog::open(&path, 1000);
        for i in 0..1000 {
            log.line(&format!("line {i:05} of host output"));
        }
        let size = |p: &Path| std::fs::metadata(p).map_or(0, |m| m.len());
        assert!(size(&path) <= 1000 + 64, "{}", size(&path));
        assert!(size(&path.with_extension("old.log")) <= 1000 + 64);
        assert!(std::fs::read_to_string(&path).unwrap().contains("line 00999"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
