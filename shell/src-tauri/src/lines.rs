use std::io::Read;
use std::sync::mpsc;

pub const MAX_LINE_BYTES: usize = 1024 * 1024;

#[derive(Debug, PartialEq, Eq)]
pub enum Line {
    Text(String),
    OverCap,
}

#[derive(Debug, Default)]
pub struct Lines {
    pending: Vec<u8>,
    over: bool,
}

impl Lines {
    pub fn push(&mut self, bytes: &[u8]) -> Vec<Line> {
        let mut out = Vec::new();
        for &byte in bytes {
            match byte {
                b'\n' => out.push(self.take()),
                _ if self.over => {}
                _ if self.pending.len() == MAX_LINE_BYTES => {
                    self.over = true;
                    self.pending.clear();
                }
                _ => self.pending.push(byte),
            }
        }
        out
    }

    pub fn finish(&mut self) -> Option<Line> {
        (self.over || !self.pending.is_empty()).then(|| self.take())
    }

    fn take(&mut self) -> Line {
        let line = if self.over {
            Line::OverCap
        } else {
            let text = String::from_utf8_lossy(&self.pending);
            Line::Text(text.strip_suffix('\r').unwrap_or(&text).to_string())
        };
        self.pending.clear();
        self.over = false;
        line
    }
}

pub enum Pipe {
    Out(Vec<u8>),
    Err(Vec<u8>),
}

pub fn pump(
    mut from: impl Read + Send + 'static,
    wrap: fn(Vec<u8>) -> Pipe,
    to: mpsc::Sender<Pipe>,
) {
    std::thread::spawn(move || {
        let mut buf = [0u8; 8192];
        while let Ok(n) = from.read(&mut buf) {
            if n == 0 || to.send(wrap(buf[..n].to_vec())).is_err() {
                break;
            }
        }
    });
}
