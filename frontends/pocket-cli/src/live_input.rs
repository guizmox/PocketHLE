//! Bounded append-only diagnostic input, shared by single-app and CE hosts.
use std::{
    io::{self, Read},
    path::PathBuf,
    time::{Duration, Instant},
};

pub struct CommandFile {
    path: PathBuf,
    offset: usize,
    last_poll: Instant,
}
impl CommandFile {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            offset: 0,
            last_poll: Instant::now() - Duration::from_secs(1),
        }
    }
    pub fn lines(&mut self) -> io::Result<Vec<String>> {
        if self.last_poll.elapsed() < Duration::from_millis(50) {
            return Ok(Vec::new());
        }
        self.last_poll = Instant::now();
        let file = match std::fs::File::open(&self.path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error),
        };
        let mut text = String::new();
        file.take(65537).read_to_string(&mut text)?;
        if text.len() > 65536 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Input command file exceeds 64 KiB",
            ));
        }
        if text.len() < self.offset {
            self.offset = 0;
        }
        let mut lines = Vec::new();
        if let Some(tail) = text.get(self.offset..) {
            for line in tail.split_inclusive('\n') {
                if !line.ends_with('\n') {
                    break;
                }
                self.offset += line.len();
                lines.push(line.trim().to_owned());
            }
        }
        Ok(lines)
    }
}
