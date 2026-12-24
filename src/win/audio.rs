//! Desktop sound, plus the microphone if wanted, mixed on the same clock as the video and encoded
//! to AAC.
use super::recorder::Shared;
use super::util::now;
use fastclip::mp4::AUDIO_RATE;
use fastclip::ring::{AUDIO, SEC};
use std::collections::VecDeque;
use std::mem::ManuallyDrop;
use std::sync::atomic::{AtomicBool, Ordering};
use windows::core::Result;
use windows::Win32::Media::Audio::*;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::*;

const RATE: i64 = AUDIO_RATE as i64;
const BLOCK: usize = 1024;
/// How far behind the present the mix is closed, so that late packets still make it in.
const LAG: i64 = RATE / 10;

struct Source {
    flow: EDataFlow,
    client: IAudioClient,
    capture: IAudioCaptureClient,
    id: String,
    /// Mix position where the next packet is expected.
    next: Option<i64>,
}

fn default_id(list: &IMMDeviceEnumerator, flow: EDataFlow) -> Result<(IMMDevice, String)> {
    unsafe {
        let d = list.GetDefaultAudioEndpoint(flow, eConsole)?;
        let id = d.GetId()?;
        let s = id.to_string().unwrap_or_default();
        CoTaskMemFree(Some(id.0 as _));
        Ok((d, s))
    }
}

impl Source {
    fn open(list: &IMMDeviceEnumerator, flow: EDataFlow) -> Result<Source> {
        unsafe {
            let (dev, id) = default_id(list, flow)?;
            let client: IAudioClient = dev.Activate(CLSCTX_ALL, None)?;
            // 32-bit float stereo; Windows converts from whatever the device uses.
            let fmt = WAVEFORMATEX {
                wFormatTag: 3,
                nChannels: 2,
                nSamplesPerSec: AUDIO_RATE,
                nAvgBytesPerSec: AUDIO_RATE * 8,
                nBlockAlign: 8,
                wBitsPerSample: 32,
                cbSize: 0,
            };
            let mut flags = AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
            if flow == eRender {
                flags |= AUDCLNT_STREAMFLAGS_LOOPBACK;
            }
            client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, SEC / 5, 0, &fmt, None)?;
            let capture = client.GetService()?;
            client.Start()?;
            Ok(Source { flow, client, capture, id, next: None })
        }
    }

    /// Adds everything waiting into the mix.
    fn drain(&mut self, mix: &mut Mix) -> Result<()> {
        unsafe {
            while self.capture.GetNextPacketSize()? > 0 {
                let (mut p, mut n, mut flags, mut qpc) = (std::ptr::null_mut(), 0, 0, 0);
                self.capture.GetBuffer(&mut p, &mut n, &mut flags, None, Some(&mut qpc))?;
                let stamped = (qpc as i64 - mix.origin) * RATE / SEC;
                // Follow the sample count, which has no jitter, unless it has drifted from the clock.
                let at = self.next.filter(|x| (x - stamped).abs() < RATE / 25).unwrap_or(stamped);
                self.next = Some(at + n as i64);
                if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 == 0 {
                    mix.add(at, std::slice::from_raw_parts(p as *const [f32; 2], n as usize));
                }
                self.capture.ReleaseBuffer(n)?;
            }
        }
        Ok(())
    }
}

impl Drop for Source {
    fn drop(&mut self) {
        unsafe {
            let _ = self.client.Stop();
        }
    }
}

struct Mix {
    /// Clock time of frame 0.
    origin: i64,
    /// Frame number of the front of `buf`.
    head: i64,
    buf: VecDeque<[f32; 2]>,
}

impl Mix {
    fn add(&mut self, at: i64, frames: &[[f32; 2]]) {
        for (i, f) in frames.iter().enumerate() {
            let k = at + i as i64 - self.head;
            if !(0..RATE * 2).contains(&k) {
                continue;
            }
            let k = k as usize;
            if k >= self.buf.len() {
                self.buf.resize(k + 1, [0.0; 2]);
            }
            self.buf[k][0] += f[0];
            self.buf[k][1] += f[1];
        }
    }
}

struct Aac {
    mft: IMFTransform,
    out: IMFSample,
}

impl Aac {
    fn new() -> Result<Aac> {
        unsafe {
            let mft: IMFTransform = CoCreateInstance(&AACMFTEncoder, None, CLSCTX_INPROC_SERVER)?;
            let kind = |sub| -> Result<IMFMediaType> {
                let t = MFCreateMediaType()?;
                t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
                t.SetGUID(&MF_MT_SUBTYPE, sub)?;
                t.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
                t.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, AUDIO_RATE)?;
                t.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2)?;
                Ok(t)
            };
            let pcm = kind(&MFAudioFormat_PCM)?;
            pcm.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, 4)?;
            pcm.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, AUDIO_RATE * 4)?;
            let aac = kind(&MFAudioFormat_AAC)?;
            aac.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 24_000)?;
            mft.SetInputType(0, &pcm, 0)?;
            mft.SetOutputType(0, &aac, 0)?;
            mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            let hold = |n| -> Result<IMFSample> {
                let s = MFCreateSample()?;
                s.AddBuffer(&MFCreateMemoryBuffer(n)?)?;
                Ok(s)
            };
            let size = mft.GetOutputStreamInfo(0)?.cbSize.max(8192);
            Ok(Aac { mft, out: hold(size)? })
        }
    }

    fn encode(&self, frames: &[[i16; 2]; BLOCK], pts: i64, mut sink: impl FnMut(i64, &[u8])) -> Result<()> {
        unsafe {
            // The encoder may hold on to its input, so each block gets a fresh buffer.
            let b = MFCreateMemoryBuffer(BLOCK as u32 * 4)?;
            let mut p = std::ptr::null_mut();
            b.Lock(&mut p, None, None)?;
            std::ptr::copy_nonoverlapping(frames.as_ptr() as *const u8, p, BLOCK * 4);
            b.Unlock()?;
            b.SetCurrentLength(BLOCK as u32 * 4)?;
            let s = MFCreateSample()?;
            s.AddBuffer(&b)?;
            s.SetSampleTime(pts)?;
            s.SetSampleDuration(BLOCK as i64 * SEC / RATE)?;
            self.mft.ProcessInput(0, &s, 0)?;
            loop {
                let buf = self.out.GetBufferByIndex(0)?;
                buf.SetCurrentLength(0)?;
                let mut o = [MFT_OUTPUT_DATA_BUFFER { pSample: ManuallyDrop::new(Some(self.out.clone())), ..Default::default() }];
                let mut st = 0;
                let r = self.mft.ProcessOutput(0, &mut o, &mut st);
                ManuallyDrop::drop(&mut o[0].pSample);
                ManuallyDrop::drop(&mut o[0].pEvents);
                match r {
                    Ok(()) => {
                        let (mut p, mut n) = (std::ptr::null_mut(), 0);
                        buf.Lock(&mut p, None, Some(&mut n))?;
                        if n > 0 {
                            sink(self.out.GetSampleTime().unwrap_or(pts), std::slice::from_raw_parts(p, n as usize));
                        }
                        buf.Unlock()?;
                    }
                    Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(()),
                    Err(e) => return Err(e),
                }
            }
        }
    }
}

fn to_i16(x: f32) -> i16 {
    // Leave normal levels alone and bend only what would clip when two sources add up.
    let a = x.abs();
    let y = if a <= 0.9 { a } else { 0.9 + 0.1 * (1.0 - (-(a - 0.9) * 10.0).exp()) };
    (y.copysign(x) * 32767.0) as i16
}

pub fn run(shared: &Shared, stop: &AtomicBool) -> Result<()> {
    let list: IMMDeviceEnumerator = unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)? };
    let aac = Aac::new()?;
    let mut flows = vec![eRender];
    if shared.config().mic {
        flows.push(eCapture);
    }
    let mut sources: Vec<Source> = Vec::new();
    let mut mix = Mix { origin: now(), head: 0, buf: VecDeque::new() };
    let mut check = 0;
    let mut block = [[0i16; 2]; BLOCK];
    while !stop.load(Ordering::Relaxed) {
        std::thread::sleep(std::time::Duration::from_millis(20));
        let t = now();
        // Every two seconds: pick up new devices, and follow the default one when it changes.
        if t >= check {
            check = t + 2 * SEC;
            sources.retain(|s| default_id(&list, s.flow).is_ok_and(|(_, id)| id == s.id));
            for f in &flows {
                if !sources.iter().any(|s| s.flow == *f) {
                    match Source::open(&list, *f) {
                        Ok(s) => sources.push(s),
                        Err(e) => shared.note_once(&format!("{} unavailable: {e}", if *f == eRender { "Sound" } else { "Microphone" })),
                    }
                }
            }
        }
        sources.retain_mut(|s| s.drain(&mut mix).is_ok());
        let closed = (t - mix.origin) * RATE / SEC - LAG;
        if closed - mix.head > RATE * 2 {
            mix.buf.clear(); // the PC slept: start again from the present
            mix.head = closed;
        }
        while mix.head + BLOCK as i64 <= closed {
            for slot in &mut block {
                let f = mix.buf.pop_front().unwrap_or_default();
                *slot = [to_i16(f[0]), to_i16(f[1])];
            }
            let pts = mix.origin + mix.head * SEC / RATE;
            mix.head += BLOCK as i64;
            aac.encode(&block, pts, |pts, data| {
                let _ = shared.ring().push(AUDIO, true, pts, data);
            })?;
        }
    }
    Ok(())
}
