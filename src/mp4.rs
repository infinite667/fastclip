//! Just enough MP4: write clips with the index up front, read them back, trim without re-encoding.
use crate::ring::Snapshot;
use std::fs::File;
use std::io::{self, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::Path;

#[derive(Clone, Copy, Debug)]
pub struct Sample {
    /// Where the bytes are; meaning is up to whoever reads them.
    pub src: u64,
    pub len: u32,
    pub dur: u32,
    pub cts: i32,
    pub key: bool,
}

#[derive(Clone, Debug)]
pub struct Track {
    pub video: bool,
    pub width: u16,
    pub height: u16,
    pub timescale: u32,
    /// Contents of the `stsd` box, after its header.
    pub stsd: Vec<u8>,
    pub samples: Vec<Sample>,
    /// Edit list: where presentation begins, in media time, and for how long.
    pub edit_start: u64,
    pub edit_dur: u64,
}

fn bad(m: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, m)
}

fn boxed(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(body.len() + 8);
    v.extend((body.len() as u32 + 8).to_be_bytes());
    v.extend(kind);
    v.extend(body);
    v
}

fn parent(kind: &[u8; 4], kids: &[Vec<u8>]) -> Vec<u8> {
    boxed(kind, &kids.concat())
}

struct B(Vec<u8>);
impl B {
    fn full(flags: u32) -> B {
        B(flags.to_be_bytes().to_vec())
    }
    fn u16(mut self, v: u16) -> B {
        self.0.extend(v.to_be_bytes());
        self
    }
    fn u32(mut self, v: u32) -> B {
        self.0.extend(v.to_be_bytes());
        self
    }
    fn u64(mut self, v: u64) -> B {
        self.0.extend(v.to_be_bytes());
        self
    }
    fn raw(mut self, v: &[u8]) -> B {
        self.0.extend(v);
        self
    }
    fn matrix(self) -> B {
        [0x10000, 0, 0, 0, 0x10000, 0, 0, 0, 0x4000_0000].iter().fold(self, |b, v| b.u32(*v))
    }
}

pub fn avc_stsd(w: u16, h: u16, avcc: &[u8]) -> Vec<u8> {
    let entry = B(vec![0; 6])
        .u16(1)
        .raw(&[0; 16])
        .u16(w)
        .u16(h)
        .u32(0x0048_0000)
        .u32(0x0048_0000)
        .u32(0)
        .u16(1)
        .raw(&[0; 32])
        .u16(24)
        .u16(0xffff)
        .raw(&boxed(b"avcC", avcc))
        // BT.709, limited range: what the colour converter is told to produce.
        .raw(&boxed(b"colr", b"nclx\x00\x01\x00\x01\x00\x01\x00"));
    B::full(0).u32(1).raw(&boxed(b"avc1", &entry.0)).0
}

pub fn aac_stsd(rate: u32, channels: u16, bitrate: u32, asc: &[u8]) -> Vec<u8> {
    let n = asc.len() as u8;
    let esds = B::full(0)
        .raw(&[3, 23 + n, 0, 1, 0, 4, 15 + n, 0x40, 0x15, 0, 0, 0])
        .u32(bitrate)
        .u32(bitrate)
        .raw(&[5, n])
        .raw(asc)
        .raw(&[6, 1, 2]);
    let entry = B(vec![0; 6])
        .u16(1)
        .raw(&[0; 8])
        .u16(channels)
        .u16(16)
        .u32(0)
        .u32(rate << 16)
        .raw(&boxed(b"esds", &esds.0));
    B::full(0).u32(1).raw(&boxed(b"mp4a", &entry.0)).0
}

/// Run-length pairs for `stts` and `ctts`.
fn runs(vals: impl Iterator<Item = u32>) -> Vec<u8> {
    let mut r: Vec<(u32, u32)> = Vec::new();
    for v in vals {
        match r.last_mut() {
            Some((n, x)) if *x == v => *n += 1,
            _ => r.push((1, v)),
        }
    }
    r.iter().fold(B::full(0).u32(r.len() as u32), |b, (n, v)| b.u32(*n).u32(*v)).0
}

struct Chunk {
    track: usize,
    first: usize,
    count: usize,
    off: u64,
}

fn moov(tracks: &[Track], chunks: &[Chunk], base: u64, wide: bool) -> Vec<u8> {
    const MS: u64 = 1000;
    let ms = |t: &Track| (t.edit_dur * MS).div_ceil(t.timescale as u64) as u32;
    let total = tracks.iter().map(ms).max().unwrap_or(0);
    let mvhd = B::full(0).u32(0).u32(0).u32(MS as u32).u32(total).u32(0x10000).u16(0x100).raw(&[0; 10]).matrix();
    let mvhd = mvhd.raw(&[0; 24]).u32(tracks.len() as u32 + 1);
    let mut kids = vec![boxed(b"mvhd", &mvhd.0)];
    for (i, t) in tracks.iter().enumerate() {
        let id = i as u32 + 1;
        let vol = if t.video { 0 } else { 0x100 };
        let tkhd = B::full(3).u32(0).u32(0).u32(id).u32(0).u32(ms(t)).raw(&[0; 8]).u16(0).u16(!t.video as u16);
        let tkhd = tkhd.u16(vol).u16(0).matrix().u32((t.width as u32) << 16).u32((t.height as u32) << 16);
        let elst = B::full(0x0100_0000).u32(1).u64(ms(t) as u64).u64(t.edit_start).u32(0x10000);
        let media: u64 = t.samples.iter().map(|s| s.dur as u64).sum();
        let mdhd = B::full(0x0100_0000).u64(0).u64(0).u32(t.timescale).u64(media).u16(0x55c4).u16(0);
        let (kind, name): (&[u8], &[u8]) = if t.video { (b"vide", b"Video\0") } else { (b"soun", b"Sound\0") };
        let hdlr = B::full(0).u32(0).raw(kind).raw(&[0; 12]).raw(name);
        let head = if t.video { boxed(b"vmhd", &[0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0]) } else { boxed(b"smhd", &[0; 8]) };
        let dref = B::full(0).u32(1).raw(&boxed(b"url ", &[0, 0, 0, 1]));
        let mut stbl = vec![boxed(b"stsd", &t.stsd), boxed(b"stts", &runs(t.samples.iter().map(|s| s.dur)))];
        if t.samples.iter().any(|s| s.cts != 0) {
            let mut c = runs(t.samples.iter().map(|s| s.cts as u32));
            c[0] = 1; // signed offsets
            stbl.push(boxed(b"ctts", &c));
        }
        if t.video {
            let keys: Vec<u32> = (1..).zip(&t.samples).filter(|(_, s)| s.key).map(|(n, _)| n).collect();
            stbl.push(boxed(b"stss", &keys.iter().fold(B::full(0).u32(keys.len() as u32), |b, k| b.u32(*k)).0));
        }
        let mine: Vec<&Chunk> = chunks.iter().filter(|c| c.track == i).collect();
        let mut stsc: Vec<(u32, u32)> = Vec::new();
        for (n, c) in mine.iter().enumerate() {
            if stsc.last().is_none_or(|l| l.1 != c.count as u32) {
                stsc.push((n as u32 + 1, c.count as u32));
            }
        }
        let b = stsc.iter().fold(B::full(0).u32(stsc.len() as u32), |b, (f, n)| b.u32(*f).u32(*n).u32(1));
        stbl.push(boxed(b"stsc", &b.0));
        let b = B::full(0).u32(0).u32(t.samples.len() as u32);
        stbl.push(boxed(b"stsz", &t.samples.iter().fold(b, |b, s| b.u32(s.len)).0));
        let b = B::full(0).u32(mine.len() as u32);
        stbl.push(if wide {
            boxed(b"co64", &mine.iter().fold(b, |b, c| b.u64(base + c.off)).0)
        } else {
            boxed(b"stco", &mine.iter().fold(b, |b, c| b.u32((base + c.off) as u32)).0)
        });
        let minf = parent(b"minf", &[head, parent(b"dinf", &[boxed(b"dref", &dref.0)]), parent(b"stbl", &stbl)]);
        let mdia = parent(b"mdia", &[boxed(b"mdhd", &mdhd.0), boxed(b"hdlr", &hdlr.0), minf]);
        kids.push(parent(b"trak", &[boxed(b"tkhd", &tkhd.0), parent(b"edts", &[boxed(b"elst", &elst.0)]), mdia]));
    }
    parent(b"moov", &kids)
}

/// Writes a complete file. `fetch(track, sample index, out)` appends that sample's bytes to `out`.
pub fn write(
    out: &mut impl Write,
    tracks: &[Track],
    mut fetch: impl FnMut(usize, usize, &mut Vec<u8>) -> io::Result<()>,
) -> io::Result<()> {
    // Half-second chunks, interleaved by time.
    let mut order: Vec<(u64, Chunk)> = Vec::new();
    for (ti, t) in tracks.iter().enumerate() {
        let (mut first, mut at, mut begun) = (0, 0u64, 0u64);
        for (i, s) in t.samples.iter().enumerate() {
            at += s.dur as u64;
            if at - begun >= t.timescale as u64 / 2 || i + 1 == t.samples.len() {
                let us = begun * 1_000_000 / t.timescale as u64;
                order.push((us, Chunk { track: ti, first, count: i + 1 - first, off: 0 }));
                (first, begun) = (i + 1, at);
            }
        }
    }
    order.sort_by_key(|(us, c)| (*us, c.track));
    let mut chunks: Vec<Chunk> = order.into_iter().map(|(_, c)| c).collect();
    let mut size = 0u64;
    for c in &mut chunks {
        c.off = size;
        size += tracks[c.track].samples[c.first..c.first + c.count].iter().map(|s| s.len as u64).sum::<u64>();
    }
    let wide = size > 0xf000_0000;
    let ftyp = boxed(b"ftyp", b"isom\0\0\x02\0isomiso2avc1mp41");
    let index = moov(tracks, &chunks, 0, wide).len();
    let base = (ftyp.len() + index + 16) as u64;
    out.write_all(&ftyp)?;
    out.write_all(&moov(tracks, &chunks, base, wide))?;
    out.write_all(&1u32.to_be_bytes())?;
    out.write_all(b"mdat")?;
    out.write_all(&(size + 16).to_be_bytes())?;
    let mut buf = Vec::new();
    for c in &chunks {
        for i in c.first..c.first + c.count {
            buf.clear();
            fetch(c.track, i, &mut buf)?;
            if buf.len() != tracks[c.track].samples[i].len as usize {
                return Err(bad("sample size changed"));
            }
            out.write_all(&buf)?;
        }
    }
    Ok(())
}

/// Writes through a `.part` file so a half-written clip never shows up in the library.
fn write_file(
    path: &Path,
    tracks: &[Track],
    fetch: impl FnMut(usize, usize, &mut Vec<u8>) -> io::Result<()>,
) -> io::Result<()> {
    let part = path.with_extension("part");
    let done = (|| {
        let mut w = BufWriter::with_capacity(1 << 18, File::create(&part)?);
        write(&mut w, tracks, fetch)?;
        w.into_inner().map_err(|e| e.into_error())?.sync_all()?;
        std::fs::rename(&part, path)
    })();
    if done.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    done
}

pub struct VideoInfo {
    pub width: u16,
    pub height: u16,
    pub avcc: Vec<u8>,
    pub fps: u32,
}

pub const AUDIO_RATE: u32 = 48_000;

/// Saves part of the replay buffer as a clip. Returns its length in 100 ns units.
pub fn save_snapshot(path: &Path, snap: &Snapshot, info: &VideoInfo) -> io::Result<i64> {
    let start = snap.video[0].1.pts;
    let end = snap.video.last().unwrap().1.pts + crate::ring::SEC / info.fps as i64;
    let to90k = |t: i64| ((t - start) * 9 + 500) / 1000;
    let mut v = Vec::with_capacity(snap.video.len());
    for (i, (_, p)) in snap.video.iter().enumerate() {
        let next = snap.video.get(i + 1).map_or(end, |n| n.1.pts);
        let dur = (to90k(next) - to90k(p.pts)).max(1) as u32;
        v.push(Sample { src: 0, len: p.len, dur, cts: 0, key: p.key });
    }
    let mut tracks = vec![Track {
        video: true,
        width: info.width,
        height: info.height,
        timescale: 90_000,
        stsd: avc_stsd(info.width, info.height, &info.avcc),
        edit_start: 0,
        edit_dur: to90k(end) as u64,
        samples: v,
    }];
    if let Some((_, first)) = snap.audio.first() {
        let lead = ((start - first.pts).max(0) * AUDIO_RATE as i64 / crate::ring::SEC) as u64;
        let samples: Vec<_> =
            snap.audio.iter().map(|(_, p)| Sample { src: 0, len: p.len, dur: 1024, cts: 0, key: true }).collect();
        let total = samples.len() as u64 * 1024;
        tracks.push(Track {
            video: false,
            width: 0,
            height: 0,
            timescale: AUDIO_RATE,
            // AAC-LC, 48 kHz, stereo.
            stsd: aac_stsd(AUDIO_RATE, 2, 192_000, &[0x11, 0x90]),
            edit_start: lead,
            edit_dur: total.saturating_sub(lead),
            samples,
        });
    }
    write_file(path, &tracks, |t, i, out| {
        let (store, p) = if t == 0 { &snap.video[i] } else { &snap.audio[i] };
        store.read_into(p.off, p.len, out)
    })?;
    Ok(end - start)
}

// ---- reading ----

pub struct Movie {
    pub tracks: Vec<Track>,
}

fn be32(b: &[u8], at: usize) -> io::Result<u32> {
    b.get(at..at + 4).map(|s| u32::from_be_bytes(s.try_into().unwrap())).ok_or_else(|| bad("short box"))
}
fn be64(b: &[u8], at: usize) -> io::Result<u64> {
    Ok((be32(b, at)? as u64) << 32 | be32(b, at + 4)? as u64)
}

fn children(mut b: &[u8]) -> Vec<([u8; 4], &[u8])> {
    let mut v = Vec::new();
    while b.len() >= 8 {
        let n = u32::from_be_bytes(b[..4].try_into().unwrap()) as usize;
        if n < 8 || n > b.len() {
            break;
        }
        v.push((b[4..8].try_into().unwrap(), &b[8..n]));
        b = &b[n..];
    }
    v
}

fn find<'a>(b: &'a [u8], path: &[&[u8; 4]]) -> Option<&'a [u8]> {
    path.iter().try_fold(b, |b, k| children(b).into_iter().find(|(n, _)| n == *k).map(|(_, d)| d))
}

fn load_moov(f: &mut File) -> io::Result<Vec<u8>> {
    let end = f.metadata()?.len();
    let mut at = 0;
    while at + 8 <= end {
        f.seek(SeekFrom::Start(at))?;
        let mut h = [0; 16];
        f.read_exact(&mut h[..8])?;
        let mut head = 8;
        let mut n = be32(&h, 0)? as u64;
        if n == 1 {
            f.read_exact(&mut h[8..])?;
            head = 16;
            n = be64(&h, 8)?;
        } else if n == 0 {
            n = end - at;
        }
        if n < head || at + n > end {
            return Err(bad("broken box"));
        }
        if &h[4..8] == b"moov" {
            if n > 256 << 20 {
                return Err(bad("index too large"));
            }
            let mut v = vec![0; (n - head) as usize];
            f.read_exact(&mut v)?;
            return Ok(v);
        }
        at += n;
    }
    Err(bad("no index"))
}

/// Length in seconds, from the movie header only.
pub fn duration(path: &Path) -> io::Result<f64> {
    let m = load_moov(&mut File::open(path)?)?;
    let h = find(&m, &[b"mvhd"]).ok_or_else(|| bad("no mvhd"))?;
    let (scale, dur) =
        if h.first() == Some(&1) { (be32(h, 20)?, be64(h, 24)?) } else { (be32(h, 12)?, be32(h, 16)? as u64) };
    Ok(dur as f64 / scale.max(1) as f64)
}

pub fn read(path: &Path) -> io::Result<Movie> {
    let mut f = File::open(path)?;
    let size = f.metadata()?.len();
    let m = load_moov(&mut f)?;
    let movie_scale = find(&m, &[b"mvhd"]).map_or(Ok(1000), |h| be32(h, if h.first() == Some(&1) { 20 } else { 12 }))?;
    let mut tracks = Vec::new();
    for (_, trak) in children(&m).into_iter().filter(|(k, _)| k == b"trak") {
        let need = |p: &[&[u8; 4]]| find(trak, p).ok_or_else(|| bad("missing box"));
        let kind = need(&[b"mdia", b"hdlr"])?.get(8..12).ok_or_else(|| bad("hdlr"))?;
        if kind != b"vide" && kind != b"soun" {
            continue;
        }
        let mdhd = need(&[b"mdia", b"mdhd"])?;
        let timescale = be32(mdhd, if mdhd.first() == Some(&1) { 20 } else { 12 })?.max(1);
        let stbl = need(&[b"mdia", b"minf", b"stbl"])?;
        let get = |k: &[u8; 4]| find(stbl, &[k]).ok_or_else(|| bad("missing table"));
        let stsz = get(b"stsz")?;
        let (fixed, count) = (be32(stsz, 4)?, be32(stsz, 8)? as usize);
        // Every sample takes at least one byte of the file, so this bounds what a broken file can ask for.
        if count as u64 > size {
            return Err(bad("sample count"));
        }
        let mut samples = Vec::with_capacity(count);
        for i in 0..count {
            let len = if fixed != 0 { fixed } else { be32(stsz, 12 + i * 4)? };
            samples.push(Sample { src: 0, len, dur: 0, cts: 0, key: false });
        }
        let expand = |b: &[u8], set: &mut dyn FnMut(usize, u32)| -> io::Result<()> {
            let mut at = 0;
            for e in 0..be32(b, 4)? as usize {
                let (n, v) = (be32(b, 8 + e * 8)? as usize, be32(b, 12 + e * 8)?);
                for _ in 0..n.min(count - at) {
                    set(at, v);
                    at += 1;
                }
            }
            Ok(())
        };
        expand(get(b"stts")?, &mut |i, v| samples[i].dur = v)?;
        if let Some(c) = find(stbl, &[b"ctts"]) {
            expand(c, &mut |i, v| samples[i].cts = v as i32)?;
        }
        match find(stbl, &[b"stss"]) {
            Some(b) => {
                for e in 0..be32(b, 4)? as usize {
                    if let Some(s) = samples.get_mut((be32(b, 8 + e * 4)? as usize).wrapping_sub(1)) {
                        s.key = true;
                    }
                }
            }
            None => samples.iter_mut().for_each(|s| s.key = true),
        }
        let (offs, wide) = match find(stbl, &[b"co64"]) {
            Some(b) => (b, true),
            None => (get(b"stco")?, false),
        };
        let stsc = get(b"stsc")?;
        let rows = be32(stsc, 4)? as usize;
        let (mut row, mut i) = (0, 0);
        for c in 0..be32(offs, 4)? as usize {
            while row + 1 < rows && be32(stsc, 8 + (row + 1) * 12)? as usize <= c + 1 {
                row += 1;
            }
            let mut at = if wide { be64(offs, 8 + c * 8)? } else { be32(offs, 8 + c * 4)? as u64 };
            for _ in 0..be32(stsc, 12 + row * 12)? {
                let Some(s) = samples.get_mut(i) else { break };
                s.src = at;
                at += s.len as u64;
                i += 1;
            }
        }
        let media: u64 = samples.iter().map(|s| s.dur as u64).sum();
        let (mut edit_start, mut edit_dur) = (0, media);
        if let Some(e) = find(trak, &[b"edts", b"elst"]) {
            let v1 = e.first() == Some(&1);
            for n in 0..be32(e, 4)? as usize {
                let at = 8 + n * if v1 { 20 } else { 12 };
                let (d, t) = if v1 { (be64(e, at)?, be64(e, at + 8)? as i64) } else { (be32(e, at)? as u64, be32(e, at + 4)? as i32 as i64) };
                if t >= 0 {
                    edit_start = (t as u64).min(media);
                    let d = (d as u128 * timescale as u128 / movie_scale.max(1) as u128) as u64;
                    edit_dur = if d == 0 { media - edit_start } else { d.min(media - edit_start) };
                    break;
                }
            }
        }
        let dim = |at| be32(find(trak, &[b"tkhd"]).unwrap_or(&[]), at).unwrap_or(0) >> 16;
        let v1 = find(trak, &[b"tkhd"]).and_then(|t| t.first()) == Some(&1);
        let at = if v1 { 88 } else { 76 };
        tracks.push(Track {
            video: kind == b"vide",
            width: dim(at) as u16,
            height: dim(at + 4) as u16,
            timescale,
            stsd: get(b"stsd")?.to_vec(),
            samples,
            edit_start,
            edit_dur,
        });
    }
    if !tracks.iter().any(|t| t.video && !t.samples.is_empty()) {
        return Err(bad("no video"));
    }
    Ok(Movie { tracks })
}

/// Copies `from..to` seconds into a new file. No re-encoding: the cut starts at the keyframe before
/// `from`, and an edit list hides the run-in.
pub fn trim(src: &Path, dst: &Path, from: f64, to: f64) -> io::Result<()> {
    let movie = read(src)?;
    let video = movie.tracks.iter().find(|t| t.video).unwrap();
    let want = video.edit_start as f64 + from * video.timescale as f64;
    let (mut at, mut key_at) = (0u64, 0u64);
    for s in &video.samples {
        let shown = at as i64 + s.cts as i64;
        if s.key && shown as f64 <= want + 1.0 {
            key_at = at;
        }
        at += s.dur as u64;
    }
    // Every track begins this long before `from`, so players that ignore edit lists stay in sync.
    let run_in = (want - key_at as f64) / video.timescale as f64;
    let mut tracks = Vec::new();
    for t in &movie.tracks {
        let ts = t.timescale as f64;
        let begin = t.edit_start as f64 + (from - run_in) * ts;
        let show = t.edit_start as f64 + from * ts;
        let stop = (t.edit_start as f64 + to * ts).min((t.edit_start + t.edit_dur) as f64);
        let mut kept = Vec::new();
        let (mut at, mut first_at) = (0u64, None);
        for s in &t.samples {
            let next = at + s.dur as u64;
            if next as f64 > begin + 0.5 && (at as f64) < stop {
                first_at.get_or_insert(at);
                kept.push(*s);
            }
            at = next;
        }
        let Some(first_at) = first_at else { continue };
        let edit_start = (show - first_at as f64).max(0.0).round() as u64;
        tracks.push(Track { samples: kept, edit_start, edit_dur: (stop - show).max(1.0) as u64, ..t.clone() });
    }
    if !tracks.iter().any(|t| t.video) {
        return Err(bad("nothing in that range"));
    }
    let mut f = File::open(src)?;
    write_file(dst, &tracks, |t, i, out| {
        let s = tracks[t].samples[i];
        f.seek(SeekFrom::Start(s.src))?;
        if (&f).take(s.len as u64).read_to_end(out)? != s.len as usize {
            return Err(bad("file is cut short"));
        }
        Ok(())
    })
}

/// Where a cut can begin without re-encoding, in seconds.
pub fn keyframes(path: &Path) -> io::Result<Vec<f64>> {
    let movie = read(path)?;
    let v = movie.tracks.iter().find(|t| t.video).unwrap();
    let mut at = 0i64;
    let mut out = Vec::new();
    for s in &v.samples {
        if s.key {
            out.push(((at + s.cts as i64 - v.edit_start as i64) as f64 / v.timescale as f64).max(0.0));
        }
        at += s.dur as i64;
    }
    Ok(out)
}

/// Puts several parts of a clip one after the other. No re-encoding: each part begins at the
/// keyframe nearest to where it was asked to.
pub fn join(src: &Path, dst: &Path, parts: &[(f64, f64)]) -> io::Result<()> {
    let movie = read(src)?;
    let mut tracks: Vec<Track> = movie.tracks.iter().map(|t| Track { samples: Vec::new(), edit_start: 0, edit_dur: 0, ..t.clone() }).collect();
    // The picture goes first, since it decides where each part really begins and ends.
    let vi = movie.tracks.iter().position(|t| t.video).unwrap();
    let v = &movie.tracks[vi];
    let vs = v.timescale as f64;
    let mut spans = Vec::new(); // (from, to) in seconds of the source
    for (from, to) in parts {
        let mut at = 0i64;
        let mut times = Vec::with_capacity(v.samples.len());
        for s in &v.samples {
            times.push((at - v.edit_start as i64) as f64 / vs);
            at += s.dur as i64;
        }
        if *from >= (at - v.edit_start as i64) as f64 / vs {
            continue;
        }
        let near = |i: &usize| (times[*i] - from).abs();
        let first = (0..v.samples.len()).filter(|i| v.samples[*i].key).min_by(|a, b| near(a).total_cmp(&near(b)));
        let Some(first) = first else { continue };
        let last = first + times[first..].iter().take_while(|t| **t < to - 0.001).count();
        if last == first {
            continue;
        }
        let kept = &v.samples[first..last];
        tracks[vi].samples.extend(kept);
        spans.push((times[first], times[first] + kept.iter().map(|s| s.dur as f64).sum::<f64>() / vs));
    }
    if spans.is_empty() {
        return Err(bad("nothing in that range"));
    }
    for (i, t) in movie.tracks.iter().enumerate().filter(|(i, _)| *i != vi) {
        let ts = t.timescale as f64;
        let (mut want, mut have) = (0.0, 0.0); // seconds of picture and of this track so far
        for (from, to) in &spans {
            // Sound comes in small blocks. What one part is over or short, the next makes up for.
            let begin = from + have - want;
            want += to - from;
            let mut at = 0u64;
            for s in &t.samples {
                let time = (at as f64 - t.edit_start as f64) / ts;
                let half = s.dur as f64 / ts / 2.0;
                if time + half > begin && have + half <= want {
                    tracks[i].samples.push(*s);
                    have += half * 2.0;
                }
                at += s.dur as u64;
            }
        }
    }
    tracks.retain(|t| !t.samples.is_empty());
    for t in &mut tracks {
        t.edit_dur = t.samples.iter().map(|s| s.dur as u64).sum();
    }
    let mut f = File::open(src)?;
    write_file(dst, &tracks, |t, i, out| {
        let s = tracks[t].samples[i];
        f.seek(SeekFrom::Start(s.src))?;
        if (&f).take(s.len as u64).read_to_end(out)? != s.len as usize {
            return Err(bad("file is cut short"));
        }
        Ok(())
    })
}
