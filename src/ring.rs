//! The replay buffer.
//!
//! Encoded packets go into short segments, on disk or in memory. Old segments are dropped whole,
//! so holding thirty minutes costs the same RAM as holding thirty seconds when the disk is used.
//! Saving takes `Arc`s to the segments, so recording never has to wait for a save.
use std::collections::VecDeque;
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

/// 100 ns units, as used by Windows media APIs.
pub const SEC: i64 = 10_000_000;
const SEGMENT: i64 = 4 * SEC;

pub const VIDEO: u8 = 0;
pub const AUDIO: u8 = 1;

#[derive(Clone, Copy, Debug)]
pub struct Packet {
    pub pts: i64,
    pub off: u32,
    pub len: u32,
    pub track: u8,
    pub key: bool,
}

pub enum Store {
    Mem(RwLock<Vec<u8>>),
    File(File),
}

impl Store {
    fn on_disk(path: &Path) -> io::Result<Store> {
        let mut o = std::fs::OpenOptions::new();
        o.read(true).write(true).create(true).truncate(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            // TEMPORARY asks Windows to keep the data in its cache and avoid needless disk writes.
            o.attributes(0x100).custom_flags(0x0400_0000).share_mode(7);
        }
        let f = o.open(path)?;
        #[cfg(not(windows))]
        let _ = std::fs::remove_file(path);
        Ok(Store::File(f))
    }

    fn write_at(&self, data: &[u8], off: u32) -> io::Result<()> {
        match self {
            Store::Mem(m) => {
                m.write().unwrap().extend_from_slice(data);
                Ok(())
            }
            #[cfg(windows)]
            Store::File(f) => {
                use std::os::windows::fs::FileExt;
                let (mut data, mut off) = (data, off as u64);
                while !data.is_empty() {
                    let n = f.seek_write(data, off)?;
                    if n == 0 {
                        return Err(io::ErrorKind::WriteZero.into());
                    }
                    data = &data[n..];
                    off += n as u64;
                }
                Ok(())
            }
            #[cfg(unix)]
            Store::File(f) => std::os::unix::fs::FileExt::write_all_at(f, data, off as u64),
        }
    }

    /// Appends `len` bytes at `off` to `out`.
    pub fn read_into(&self, off: u32, len: u32, out: &mut Vec<u8>) -> io::Result<()> {
        let (off, len) = (off as usize, len as usize);
        match self {
            Store::Mem(m) => {
                out.extend_from_slice(&m.read().unwrap()[off..off + len]);
                Ok(())
            }
            Store::File(f) => {
                let at = out.len();
                out.resize(at + len, 0);
                #[cfg(windows)]
                {
                    use std::os::windows::fs::FileExt;
                    let mut got = 0;
                    while got < len {
                        let n = f.seek_read(&mut out[at + got..], (off + got) as u64)?;
                        if n == 0 {
                            return Err(io::ErrorKind::UnexpectedEof.into());
                        }
                        got += n;
                    }
                    Ok(())
                }
                #[cfg(unix)]
                std::os::unix::fs::FileExt::read_exact_at(f, &mut out[at..], off as u64)
            }
        }
    }
}

struct Segment {
    store: Arc<Store>,
    pkts: Vec<Packet>,
    start: i64,
    size: u32,
}

pub struct Ring {
    segs: VecDeque<Segment>,
    keep: i64,
    pin: Option<i64>,
    /// Start of the match being recorded.
    game: Option<i64>,
    /// Footage a pending highlight still needs.
    hold: Option<i64>,
    dir: PathBuf,
    in_memory: bool,
    seq: u64,
    newest: i64,
}

/// A frozen view of part of the buffer, ready to be written out.
pub struct Snapshot {
    pub video: Vec<(Arc<Store>, Packet)>,
    pub audio: Vec<(Arc<Store>, Packet)>,
}

impl Ring {
    pub fn new(dir: PathBuf, keep: i64, in_memory: bool) -> Ring {
        Ring { segs: VecDeque::new(), keep, pin: None, game: None, hold: None, dir, in_memory, seq: 0, newest: 0 }
    }

    pub fn clear(&mut self) {
        self.segs.clear();
        self.pin = None;
        self.game = None;
        self.hold = None;
        self.newest = 0;
    }

    /// Changes how much is kept without losing what is already held.
    pub fn set_keep(&mut self, keep: i64) {
        self.keep = keep;
    }

    pub fn push(&mut self, track: u8, key: bool, pts: i64, data: &[u8]) -> io::Result<()> {
        if track == VIDEO && key {
            let full = self.segs.back().is_none_or(|s| pts - s.start >= SEGMENT);
            if full {
                // While a recording or highlight is growing, new segments always go to disk.
                let store = if self.in_memory && self.pin.is_none() && self.game.is_none() && self.hold.is_none() {
                    Store::Mem(RwLock::new(Vec::new()))
                } else {
                    self.seq += 1;
                    let name = format!("{}-{}.seg", std::process::id(), self.seq);
                    Store::on_disk(&self.dir.join(name))?
                };
                if let Some(s) = self.segs.back_mut() {
                    s.pkts.shrink_to_fit();
                }
                self.segs.push_back(Segment { store: Arc::new(store), pkts: Vec::new(), start: pts, size: 0 });
            }
        }
        // Nothing can be decoded before the first keyframe.
        let Some(seg) = self.segs.back_mut() else { return Ok(()) };
        seg.store.write_at(data, seg.size)?;
        seg.pkts.push(Packet { pts, off: seg.size, len: data.len() as u32, track, key });
        seg.size += data.len() as u32;
        if track == VIDEO {
            self.newest = pts;
        }
        self.prune();
        Ok(())
    }

    fn prune(&mut self) {
        let mut limit = self.newest - self.keep;
        for t in [self.pin, self.game, self.hold].into_iter().flatten() {
            limit = limit.min(t);
        }
        while self.segs.len() > 1 && self.segs[1].start <= limit {
            self.segs.pop_front();
        }
    }

    /// How much is held right now, capped at the replay length.
    pub fn held(&self) -> i64 {
        self.segs.front().map_or(0, |s| (self.newest - s.start).clamp(0, self.keep))
    }

    pub fn newest(&self) -> i64 {
        self.newest
    }

    /// Keeps everything from now on until `unpin`, for start/stop recording.
    pub fn pin(&mut self) {
        self.pin = Some(self.newest);
    }

    pub fn unpin(&mut self) -> Option<i64> {
        self.pin.take()
    }

    /// The same for a whole match, which runs alongside clips and recordings.
    pub fn match_begins(&mut self) {
        self.game = Some(self.newest);
    }

    pub fn match_ends(&mut self) -> Option<i64> {
        self.game.take()
    }

    pub fn in_match(&self) -> bool {
        self.game.is_some()
    }

    /// Bytes held right now.
    pub fn size(&self) -> u64 {
        self.segs.iter().map(|s| s.size as u64).sum()
    }

    /// Keeps footage from `from` on, for a highlight that may still grow.
    pub fn hold(&mut self, from: Option<i64>) {
        self.hold = from;
    }

    pub fn pinned(&self) -> Option<i64> {
        self.pin
    }

    /// From the last keyframe at or before `from`, up to `to`.
    pub fn snapshot(&self, from: i64, to: i64) -> Option<Snapshot> {
        let mut start = None;
        for p in self.segs.iter().flat_map(|s| &s.pkts) {
            if p.track == VIDEO && p.key && (start.is_none() || p.pts <= from) {
                start = Some(p.pts);
            }
        }
        let start = start?;
        let mut snap = Snapshot { video: Vec::new(), audio: Vec::new() };
        for s in &self.segs {
            for p in &s.pkts {
                let list = if p.track == VIDEO { &mut snap.video } else { &mut snap.audio };
                // One AAC frame of slack so that sound covers the first picture.
                let slack = if p.track == VIDEO { 0 } else { 213_333 };
                if p.pts > to {
                    continue;
                }
                if p.pts + slack > start || (p.track == VIDEO && p.pts == start) {
                    list.push((s.store.clone(), *p));
                }
            }
        }
        (snap.video.len() > 1).then_some(snap)
    }
}
