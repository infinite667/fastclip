//! Reading clips back: thumbnails, the film strip, and making a copy that fits a size limit.
use super::util::h;
use super::video::{d3d_device, fail, pack, video_type};
use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use windows::core::{Result, GUID};
use windows::Win32::Foundation::SIZE;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::*;
use windows::Win32::UI::Shell::*;

const VIDEO: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
const AUDIO: u32 = MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32;
const ALL: u32 = MF_SOURCE_READER_ALL_STREAMS.0 as u32;
const ENDED: u32 = MF_SOURCE_READERF_ENDOFSTREAM.0 as u32;

/// BGRA pixels, top row first.
#[derive(Clone)]
pub struct Picture {
    pub w: u32,
    pub h: u32,
    pub px: Vec<u8>,
}

/// Asks Windows, which keeps its own thumbnail cache, so this is only slow once per clip.
pub fn thumbnail(path: &Path, w: i32, ht: i32) -> Result<Picture> {
    unsafe {
        let item: IShellItemImageFactory = SHCreateItemFromParsingName(&h(&path.to_string_lossy()), None)?;
        let bmp = item.GetImage(SIZE { cx: w, cy: ht }, SIIGBF_THUMBNAILONLY | SIIGBF_BIGGERSIZEOK)?;
        let mut b = BITMAP::default();
        GetObjectW(bmp.into(), size_of::<BITMAP>() as i32, Some(&mut b as *mut _ as _));
        let (w, h) = (b.bmWidth, b.bmHeight.abs());
        let mut px = vec![0; (w * h * 4) as usize];
        let mut bi = BITMAPINFO::default();
        bi.bmiHeader = BITMAPINFOHEADER { biSize: 40, biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32, ..Default::default() };
        let dc = GetDC(None);
        let n = GetDIBits(dc, bmp, 0, h as u32, Some(px.as_mut_ptr() as _), &mut bi, DIB_RGB_COLORS);
        ReleaseDC(None, dc);
        let _ = DeleteObject(bmp.into());
        if n == 0 { Err(fail("no thumbnail")) } else { Ok(Picture { w: w as u32, h: h as u32, px }) }
    }
}

fn attributes(set: impl Fn(&IMFAttributes) -> Result<()>) -> Result<IMFAttributes> {
    unsafe {
        let mut a = None;
        MFCreateAttributes(&mut a, 4)?;
        let a = a.unwrap();
        set(&a)?;
        Ok(a)
    }
}

fn seek(r: &IMFSourceReader, secs: f64) -> Result<()> {
    unsafe { r.SetCurrentPosition(&GUID::zeroed(), &PROPVARIANT::from((secs * 1e7) as i64)) }
}

/// Evenly spaced small frames for the timeline. Each goes to `each` as soon as it is ready;
/// returning false stops early.
pub fn film_strip(path: &Path, secs: f64, count: usize, height: u32, mut each: impl FnMut(usize, Picture) -> bool) -> Result<()> {
    unsafe {
        let at = attributes(|a| a.SetUINT32(&MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, 1))?;
        let r = MFCreateSourceReaderFromURL(&h(&path.to_string_lossy()), &at)?;
        r.SetStreamSelection(ALL, false)?;
        r.SetStreamSelection(VIDEO, true)?;
        let size = r.GetNativeMediaType(VIDEO, 0)?.GetUINT64(&MF_MT_FRAME_SIZE)?;
        let (sw, sh) = ((size >> 32) as u32, size as u32);
        let (w, ht) = ((height * sw / sh.max(1)).max(2) & !1, height & !1);
        let t = MFCreateMediaType()?;
        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        t.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)?;
        t.SetUINT64(&MF_MT_FRAME_SIZE, pack(w, ht))?;
        r.SetCurrentMediaType(VIDEO, None, &t)?;
        for i in 0..count {
            seek(&r, secs * (i as f64 + 0.5) / count as f64)?;
            let (mut flags, mut s) = (0, None);
            r.ReadSample(VIDEO, 0, None, Some(&mut flags), None, Some(&mut s))?;
            let Some(s) = s else { continue };
            let b = s.ConvertToContiguousBuffer()?;
            let (mut p, mut n) = (std::ptr::null_mut(), 0);
            b.Lock(&mut p, None, Some(&mut n))?;
            let mut px = std::slice::from_raw_parts(p, n as usize).to_vec();
            b.Unlock()?;
            px.chunks_exact_mut(4).for_each(|p| p[3] = 255);
            if px.len() < (w * ht * 4) as usize {
                return Err(fail("short frame"));
            }
            if !each(i, Picture { w, h: ht, px }) {
                break;
            }
        }
        Ok(())
    }
}

/// Loudest sample (0 to 1) and seconds of sound in a file.
pub fn loudness(path: &Path) -> Result<(f32, f64)> {
    unsafe {
        let r = MFCreateSourceReaderFromURL(&h(&path.to_string_lossy()), None)?;
        r.SetStreamSelection(ALL, false)?;
        r.SetStreamSelection(AUDIO, true)?;
        let t = MFCreateMediaType()?;
        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
        t.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_Float)?;
        r.SetCurrentMediaType(AUDIO, None, &t)?;
        let t = r.GetCurrentMediaType(AUDIO)?;
        let rate = t.GetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND)?.max(1);
        let (mut peak, mut bytes) = (0f32, 0u64);
        loop {
            let (mut flags, mut s) = (0, None);
            r.ReadSample(AUDIO, 0, None, Some(&mut flags), None, Some(&mut s))?;
            if let Some(s) = s {
                let b = s.ConvertToContiguousBuffer()?;
                let (mut p, mut n) = (std::ptr::null_mut(), 0);
                b.Lock(&mut p, None, Some(&mut n))?;
                let v = std::slice::from_raw_parts(p as *const f32, n as usize / 4);
                peak = v.iter().fold(peak, |m, x| m.max(x.abs()));
                bytes += n as u64;
                b.Unlock()?;
            }
            if flags & ENDED != 0 {
                return Ok((peak, bytes as f64 / rate as f64));
            }
        }
    }
}

/// Re-encodes `from..to` seconds of `src` to at most `limit` bytes. `progress` runs 0 to 1000.
pub fn shrink(src: &Path, dst: &Path, from: f64, to: f64, limit: u64, progress: &AtomicU32) -> Result<()> {
    let secs = (to - from).max(0.1);
    let mut aim = 0.94;
    for attempt in 0..4 {
        let total = limit as f64 * 8.0 * aim / secs;
        let audio = if total > 600_000.0 { 128_000.0 } else { 96_000.0 };
        let bits = total - audio;
        if bits < 100_000.0 {
            return Err(fail("Too long for that size. Trim it, or pick a bigger one."));
        }
        progress.store(0, Relaxed);
        let part = dst.with_extension("part.mp4");
        let r = transcode(src, &part, from, to, bits as u32, audio as u32, progress);
        if let Err(e) = r {
            let _ = std::fs::remove_file(&part);
            return Err(e);
        }
        let got = std::fs::metadata(&part).map_or(u64::MAX, |m| m.len());
        if got <= limit {
            return std::fs::rename(&part, dst).map_err(|e| fail(&e.to_string()));
        }
        let _ = std::fs::remove_file(&part);
        super::util::log(&format!("shrink attempt {}: {got} bytes, limit {limit}", attempt + 1));
        aim *= limit as f64 / got as f64 * 0.95;
    }
    Err(fail("This graphics card couldn't hit that size. Pick a bigger one."))
}

fn transcode(src: &Path, dst: &Path, from: f64, to: f64, bits: u32, audio_bits: u32, progress: &AtomicU32) -> Result<()> {
    unsafe {
        let (_dev, _ctx, manager) = d3d_device(None)?;
        let ra = attributes(|a| {
            a.SetUINT32(&MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, 1)?;
            a.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1)?;
            a.SetUnknown(&MF_SOURCE_READER_D3D_MANAGER, &manager)
        })?;
        let r = MFCreateSourceReaderFromURL(&h(&src.to_string_lossy()), &ra)?;
        let native = r.GetNativeMediaType(VIDEO, 0)?;
        let size = native.GetUINT64(&MF_MT_FRAME_SIZE)?;
        let rate = native.GetUINT64(&MF_MT_FRAME_RATE).unwrap_or(pack(60, 1));
        let (sw, sh) = ((size >> 32) as u32, size as u32);
        let fps = ((rate >> 32) as f64 / (rate as u32).max(1) as f64).round().clamp(1.0, 240.0) as u32;
        // Fewer, better pixels when there isn't much to go round.
        let height = [1440u32, 1080, 720, 540, 360]
            .into_iter()
            .find(|h| bits as f64 >= (*h as f64).powi(2) * 16.0 / 9.0 * 60.0 * 0.03)
            .unwrap_or(360)
            .min(sh);
        let (w, ht) = ((sw * height / sh.max(1)) & !1, height & !1);
        let fps = fps.min(60);

        let wa = attributes(|a| {
            a.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1)?;
            a.SetUINT32(&MF_SINK_WRITER_DISABLE_THROTTLING, 1)?;
            a.SetUnknown(&MF_SINK_WRITER_D3D_MANAGER, &manager)
        })?;
        let out = MFCreateSinkWriterFromURL(&h(&dst.to_string_lossy()), None, &wa)?;
        let vt = video_type(&MFVideoFormat_H264, w, ht, fps)?;
        vt.SetUINT32(&MF_MT_AVG_BITRATE, bits)?;
        vt.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_High.0 as u32)?;
        let v_out = out.AddStream(&vt)?;
        let nv12 = video_type(&MFVideoFormat_NV12, w, ht, fps)?;
        r.SetStreamSelection(ALL, false)?;
        r.SetStreamSelection(VIDEO, true)?;
        r.SetCurrentMediaType(VIDEO, None, &nv12)?;
        out.SetInputMediaType(v_out, &nv12, None)?;

        let mut a_out = None;
        if r.GetNativeMediaType(AUDIO, 0).is_ok() {
            let kind = |sub| -> Result<IMFMediaType> {
                let t = MFCreateMediaType()?;
                t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
                t.SetGUID(&MF_MT_SUBTYPE, sub)?;
                t.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
                t.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, 48_000)?;
                t.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2)?;
                Ok(t)
            };
            let pcm = kind(&MFAudioFormat_PCM)?;
            pcm.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, 4)?;
            pcm.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 192_000)?;
            let aac = kind(&MFAudioFormat_AAC)?;
            aac.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, audio_bits / 8)?;
            r.SetStreamSelection(AUDIO, true)?;
            r.SetCurrentMediaType(AUDIO, None, &pcm)?;
            let s = out.AddStream(&aac)?;
            out.SetInputMediaType(s, &pcm, None)?;
            a_out = Some(s);
        }
        out.BeginWriting()?;
        seek(&r, from)?;
        let (t0, t1) = ((from * 1e7) as i64, (to * 1e7) as i64);
        // Alternate between the two streams by time so that neither piles up in memory.
        let (mut vt, mut at) = (Some(t0), a_out.map(|_| t0));
        while vt.is_some() || at.is_some() {
            let video = match (vt, at) {
                (Some(v), Some(a)) => v <= a,
                (v, _) => v.is_some(),
            };
            let (pos, to_stream, from_stream) = if video { (&mut vt, v_out, VIDEO) } else { (&mut at, a_out.unwrap(), AUDIO) };
            let (mut flags, mut time, mut s) = (0, 0, None);
            r.ReadSample(from_stream, 0, None, Some(&mut flags), Some(&mut time), Some(&mut s))?;
            if flags & ENDED != 0 || time >= t1 {
                *pos = None;
                continue;
            }
            *pos = Some(time);
            let Some(s) = s else { continue };
            if time + s.GetSampleDuration().unwrap_or(0) / 2 < t0 {
                continue; // between the keyframe and the cut
            }
            s.SetSampleTime((time - t0).max(0))?;
            out.WriteSample(to_stream, &s)?;
            if video {
                progress.store(((time - t0) as f64 / (t1 - t0) as f64 * 1000.0) as u32, Relaxed);
            }
        }
        out.Finalize()
    }
}

/// Puts the file itself on the clipboard, ready to paste into a chat.
pub fn copy_file(path: &Path) -> Result<()> {
    use windows::Win32::System::DataExchange::*;
    use windows::Win32::System::Memory::*;
    unsafe {
        let name: Vec<u16> = path.to_string_lossy().encode_utf16().chain([0, 0]).collect();
        let head = size_of::<DROPFILES>();
        let g = GlobalAlloc(GMEM_MOVEABLE, head + name.len() * 2)?;
        let p = GlobalLock(g) as *mut u8;
        (p as *mut DROPFILES).write_unaligned(DROPFILES { pFiles: head as u32, fWide: true.into(), ..Default::default() });
        std::ptr::copy_nonoverlapping(name.as_ptr() as *const u8, p.add(head), name.len() * 2);
        let _ = GlobalUnlock(g);
        OpenClipboard(None)?;
        let r = EmptyClipboard().and_then(|_| SetClipboardData(15, Some(windows::Win32::Foundation::HANDLE(g.0)))); // CF_HDROP
        CloseClipboard()?;
        r.map(|_| ())
    }
}

/// To the Recycle Bin, so a wrong click can be undone.
pub fn recycle(path: &Path) -> bool {
    unsafe {
        let from: Vec<u16> = path.to_string_lossy().encode_utf16().chain([0, 0]).collect();
        let mut op = SHFILEOPSTRUCTW {
            wFunc: FO_DELETE,
            pFrom: windows::core::PCWSTR(from.as_ptr()),
            fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI).0 as u16,
            ..Default::default()
        };
        SHFileOperationW(&mut op) == 0 && !op.fAnyOperationsAborted.as_bool()
    }
}

pub fn show_in_folder(path: &Path) {
    unsafe {
        if let Ok(id) = item_id(path) {
            let _ = SHOpenFolderAndSelectItems(id, None, 0);
            CoTaskMemFree(Some(id as _));
        }
    }
}

unsafe fn item_id(path: &Path) -> Result<*mut Common::ITEMIDLIST> {
    unsafe {
        let mut id = std::ptr::null_mut();
        SHParseDisplayName(&h(&path.to_string_lossy()), None, &mut id, 0, None)?;
        Ok(id)
    }
}

pub fn open_folder(path: &Path) {
    let _ = std::fs::create_dir_all(path);
    let _ = std::process::Command::new("explorer").arg(path).spawn();
}

pub fn pick_folder(owner: windows::Win32::Foundation::HWND) -> Option<std::path::PathBuf> {
    pick(owner, FOS_PICKFOLDERS)
}

pub fn pick_program(owner: windows::Win32::Foundation::HWND) -> Option<std::path::PathBuf> {
    pick(owner, FOS_FILEMUSTEXIST)
}

fn pick(owner: windows::Win32::Foundation::HWND, how: FILEOPENDIALOGOPTIONS) -> Option<std::path::PathBuf> {
    unsafe {
        let d: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        d.SetOptions(d.GetOptions().ok()? | how | FOS_FORCEFILESYSTEM).ok()?;
        if how == FOS_FILEMUSTEXIST {
            let kinds = [windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC { pszName: windows::core::w!("Programs"), pszSpec: windows::core::w!("*.exe") }];
            d.SetFileTypes(&kinds).ok()?;
        }
        d.Show(Some(owner)).ok()?;
        let p = d.GetResult().ok()?.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as _));
        s.map(Into::into)
    }
}

pub fn start() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let _ = MFStartup(MF_VERSION, MFSTARTUP_LITE);
    }
}

pub fn start_worker() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
}
