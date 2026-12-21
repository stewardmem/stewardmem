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

    #[cfg(not(feature = "mas"))]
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
