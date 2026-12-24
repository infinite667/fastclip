//! Keeps the picture's quality even, and its size below a ceiling.
//!
//! The encoder works at a fixed quality, so a quiet scene costs little. When a busy one would go
//! over the ceiling, quality gives way a step at a time and comes back afterwards.
use crate::ring::SEC;

const COARSEST: u32 = 40;

pub struct Rate {
    base: u32,
    qp: u32,
    ceiling: f64,
    began: Option<i64>,
    bits: f64,
    /// Seconds in a row that stayed far too large however coarse the picture was.
    ignored: u32,
}

impl Rate {
    pub fn new(qp: u32, ceiling: u32) -> Rate {
        Rate { base: qp, qp, ceiling: ceiling as f64, began: None, bits: 0.0, ignored: 0 }
    }

    /// Counts one encoded picture. Returns the new setting when it should change.
    pub fn add(&mut self, t: i64, bytes: usize) -> Option<u32> {
        let began = *self.began.get_or_insert(t);
        self.bits += bytes as f64 * 8.0;
        let secs = (t - began) as f64 / SEC as f64;
        // A second holds one keyframe, which is much larger than the rest.
        if secs < 1.0 {
            return None;
        }
        let load = self.bits / secs / self.ceiling;
        (self.began, self.bits) = (Some(t), 0.0);
        self.ignored = if load > 1.5 && self.qp == COARSEST { self.ignored + 1 } else { 0 };
        let next = match load {
            l if l > 1.5 => self.qp + 4,
            l if l > 1.0 => self.qp + 2,
            // Six steps make about twice the size, so this can't tip it over again.
            l if l < 0.75 && self.qp > self.base => self.qp - 1,
            _ => self.qp,
        }
        .min(COARSEST);
        (next != self.qp).then(|| {
            self.qp = next;
            next
        })
    }

    /// The encoder takes no notice of the setting.
    pub fn broken(&self) -> bool {
        self.ignored >= 5
    }
}
