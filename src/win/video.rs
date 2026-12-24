//! Screen capture to H.264, on the graphics card the whole way.
//!
//! Windows.Graphics.Capture hands over a texture, the video processor scales it and converts it to
//! NV12, and the card's encoder turns it into packets for the ring. Pixels never reach the CPU
//! unless there is no hardware encoder at all.
use super::recorder::Shared;
use super::util::{self, now};
use fastclip::h264;
use fastclip::ring::{SEC, VIDEO};
use std::collections::VecDeque;
use std::mem::ManuallyDrop;
use std::sync::atomic::{AtomicBool, Ordering};
use windows::core::{Error, Interface, Result, GUID, HRESULT};
use windows::Graphics::Capture::*;
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Graphics::SizeInt32;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Threading::*;
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::System::WinRT::Direct3D11::*;
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;

pub fn fail(msg: &str) -> Error {
    Error::new(E_FAIL, msg)
}

pub fn pack(a: u32, b: u32) -> u64 {
    (a as u64) << 32 | b as u64
}

pub fn video_type(sub: &GUID, w: u32, h: u32, fps: u32) -> Result<IMFMediaType> {
    unsafe {
        let t = MFCreateMediaType()?;
        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        t.SetGUID(&MF_MT_SUBTYPE, sub)?;
        t.SetUINT64(&MF_MT_FRAME_SIZE, pack(w, h))?;
        t.SetUINT64(&MF_MT_FRAME_RATE, pack(fps, 1))?;
        t.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack(1, 1))?;
        t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        t.SetUINT32(&MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT709.0 as u32)?;
        t.SetUINT32(&MF_MT_TRANSFER_FUNCTION, MFVideoTransFunc_709.0 as u32)?;
        t.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0 as u32)?;
        t.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32)?;
        Ok(t)
    }
}

struct Gpu {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    manager: IMFDXGIDeviceManager,
    luid: LUID,
    name: String,
}

pub fn d3d_device(adapter: Option<&IDXGIAdapter1>) -> Result<(ID3D11Device, ID3D11DeviceContext, IMFDXGIDeviceManager)> {
    unsafe {
        let (mut device, mut context) = (None, None);
        let base: Option<IDXGIAdapter> = adapter.map(|a| a.cast()).transpose()?;
        D3D11CreateDevice(
            base.as_ref(),
            if adapter.is_some() { D3D_DRIVER_TYPE_UNKNOWN } else { D3D_DRIVER_TYPE_HARDWARE },
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )?;
        let device: ID3D11Device = device.unwrap();
        let _ = device.cast::<ID3D11Multithread>()?.SetMultithreadProtected(true);
        // Our slice of GPU time is tiny; without this a game at full load can starve it.
        let _ = device.cast::<IDXGIDevice>()?.SetGPUThreadPriority(7);
        let (mut token, mut manager) = (0, None);
        MFCreateDXGIDeviceManager(&mut token, &mut manager)?;
        let manager = manager.unwrap();
        manager.ResetDevice(&device, token)?;
        Ok((device, context.unwrap(), manager))
    }
}

/// Every real graphics card, starting with the one that drives `display`: capturing and encoding
/// where the picture already is saves a copy between cards.
fn adapters(display: windows::Win32::Graphics::Gdi::HMONITOR) -> Result<Vec<IDXGIAdapter1>> {
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
        let mut list = Vec::new();
        for i in 0.. {
            let Ok(a) = factory.EnumAdapters1(i) else { break };
            let mut owns = false;
            for o in 0.. {
                let Ok(out) = a.EnumOutputs(o) else { break };
                owns |= out.GetDesc().is_ok_and(|d| d.Monitor == display);
            }
            let software = a.GetDesc1()?.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0;
            list.push((software, !owns, a));
        }
        list.sort_by_key(|(s, o, _)| (*s, *o));
        Ok(list.into_iter().map(|(_, _, a)| a).collect())
    }
}

struct Encoder {
    mft: IMFTransform,
    events: Option<IMFMediaEventGenerator>,
    codec: Option<ICodecAPI>,
    name: String,
    room: u32,
    ps: h264::ParamSets,
    buf: Vec<u8>,
}

fn activates(flags: MFT_ENUM_FLAG, luid: Option<LUID>) -> Result<Vec<IMFActivate>> {
    unsafe {
        let mut attrs = None;
        if let Some(l) = luid {
            MFCreateAttributes(&mut attrs, 1)?;
            let raw = std::slice::from_raw_parts(&l as *const LUID as *const u8, size_of::<LUID>());
            attrs.as_ref().unwrap().SetBlob(&MFT_ENUM_ADAPTER_LUID, raw)?;
        }
        let out = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: MFVideoFormat_H264 };
        let (mut list, mut n) = (std::ptr::null_mut(), 0);
        MFTEnum2(MFT_CATEGORY_VIDEO_ENCODER, flags, None, Some(&out), attrs.as_ref(), &mut list, &mut n)?;
        let v = (0..n as usize).filter_map(|i| (*list.add(i)).take()).collect();
        windows::Win32::System::Com::CoTaskMemFree(Some(list as _));
        Ok(v)
    }
}

impl Encoder {
    fn open(a: &IMFActivate, gpu: Option<&Gpu>, w: u32, h: u32, fps: u32, mbps: u32) -> Result<Encoder> {
        unsafe {
            let mut name = windows::core::PWSTR::null();
            let mut len = 0;
            let mut label = String::from("H.264 encoder");
            if a.GetAllocatedString(&MFT_FRIENDLY_NAME_Attribute, &mut name, &mut len).is_ok() {
                label = name.to_string().unwrap_or(label);
                windows::Win32::System::Com::CoTaskMemFree(Some(name.0 as _));
            }
            let mft: IMFTransform = a.ActivateObject()?;
            if let Ok(at) = mft.GetAttributes() {
                let _ = at.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1);
                let _ = at.SetUINT32(&MF_LOW_LATENCY, 1);
            }
            if let Some(g) = gpu {
                mft.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, g.manager.as_raw() as usize)?;
            }
            let codec = mft.cast::<ICodecAPI>().ok();
            let set = |k: &GUID, v: VARIANT| codec.as_ref().is_some_and(|c| c.SetValue(k, &v).is_ok());
            let bps = mbps * 1_000_000;
            // Quiet scenes use less than the target; busy ones may go half as high again.
            if !set(&CODECAPI_AVEncCommonRateControlMode, (eAVEncCommonRateControlMode_PeakConstrainedVBR.0 as u32).into()) {
                set(&CODECAPI_AVEncCommonRateControlMode, (eAVEncCommonRateControlMode_CBR.0 as u32).into());
            }
            set(&CODECAPI_AVEncCommonMeanBitRate, bps.into());
            set(&CODECAPI_AVEncCommonMaxBitRate, (bps / 2 * 3).into());
            set(&CODECAPI_AVLowLatencyMode, true.into());
            set(&CODECAPI_AVEncMPVDefaultBPictureCount, 0u32.into());
            // One keyframe a second, so a clip can start within a second of where it was asked to.
            set(&CODECAPI_AVEncMPVGOPSize, fps.into());

            let out = video_type(&MFVideoFormat_H264, w, h, fps)?;
            out.SetUINT32(&MF_MT_AVG_BITRATE, bps)?;
            out.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_High.0 as u32)?;
            mft.SetOutputType(0, &out, 0)?;
            mft.SetInputType(0, &video_type(&MFVideoFormat_NV12, w, h, fps)?, 0)?;
            set(&CODECAPI_AVEncMPVGOPSize, fps.into());

            let mut ps = h264::ParamSets::default();
            absorb_header(&mft, &mut ps);
            mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
            let events = if gpu.is_some() { Some(mft.cast()?) } else { None };
            Ok(Encoder { mft, events, codec, name: label, room: 0, ps, buf: Vec::new() })
        }
    }

    /// Handles whatever the encoder has to say, without waiting for it.
    fn pump(&mut self, sink: &mut dyn FnMut(bool, i64, &[u8], &h264::ParamSets)) -> Result<()> {
        let Some(events) = self.events.clone() else {
            while self.take(sink)? {}
            self.room = 1;
            return Ok(());
        };
        loop {
            let e = match unsafe { events.GetEvent(MF_EVENT_FLAG_NO_WAIT) } {
                Ok(e) => e,
                Err(e) if e.code() == MF_E_NO_EVENTS_AVAILABLE => return Ok(()),
                Err(e) => return Err(e),
            };
            let kind = MF_EVENT_TYPE(unsafe { e.GetType()? } as i32);
            if kind == METransformNeedInput {
                self.room += 1;
            } else if kind == METransformHaveOutput {
                self.take(sink)?;
            } else if kind == MEError {
                return Err(unsafe { e.GetStatus()? }.into());
            }
        }
    }

    fn take(&mut self, sink: &mut dyn FnMut(bool, i64, &[u8], &h264::ParamSets)) -> Result<bool> {
        unsafe {
            let info = self.mft.GetOutputStreamInfo(0)?;
            let own = info.dwFlags & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0) as u32 != 0;
            let mut sample = None;
            if !own {
                let s = MFCreateSample()?;
                s.AddBuffer(&MFCreateMemoryBuffer(info.cbSize.max(1 << 20))?)?;
                sample = Some(s);
            }
            let mut out = [MFT_OUTPUT_DATA_BUFFER { pSample: ManuallyDrop::new(sample), ..Default::default() }];
            let mut status = 0;
            let r = self.mft.ProcessOutput(0, &mut out, &mut status);
            let sample = ManuallyDrop::take(&mut out[0].pSample);
            drop(ManuallyDrop::take(&mut out[0].pEvents));
            match r {
                Ok(()) => {}
                Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(false),
                Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                    let t = self.mft.GetOutputAvailableType(0, 0)?;
                    self.mft.SetOutputType(0, &t, 0)?;
                    absorb_header(&self.mft, &mut self.ps);
                    return Ok(true);
                }
                Err(e) => return Err(e),
            }
            let Some(sample) = sample else { return Ok(false) };
            let pts = sample.GetSampleTime()?;
            let data = sample.ConvertToContiguousBuffer()?;
            let (mut p, mut n) = (std::ptr::null_mut(), 0);
            data.Lock(&mut p, None, Some(&mut n))?;
            let key = h264::to_length_prefixed(std::slice::from_raw_parts(p, n as usize), &mut self.buf, &mut self.ps);
            data.Unlock()?;
            if !self.buf.is_empty() {
                sink(key, pts, &self.buf, &self.ps);
            }
            Ok(true)
        }
    }

    fn force_key(&self) {
        if let Some(c) = &self.codec {
            unsafe {
                let _ = c.SetValue(&CODECAPI_AVEncVideoForceKeyFrame, &1u32.into());
            }
        }
    }
}

fn absorb_header(mft: &IMFTransform, ps: &mut h264::ParamSets) {
    unsafe {
        let Ok(t) = mft.GetOutputCurrentType(0) else { return };
        let Ok(n) = t.GetBlobSize(&MF_MT_MPEG_SEQUENCE_HEADER) else { return };
        let mut b = vec![0; n as usize];
        if t.GetBlob(&MF_MT_MPEG_SEQUENCE_HEADER, &mut b, None).is_ok() {
            ps.absorb(&b);
        }
    }
}

/// Tries each card's own encoder first, then Microsoft's software one.
fn open_encoder(display: windows::Win32::Graphics::Gdi::HMONITOR, w: u32, h: u32, fps: u32, mbps: u32) -> Result<(Gpu, Encoder)> {
    let mut why = fail("No graphics card found");
    let list = adapters(display)?;
    let mut fallback = None;
    for a in &list {
        let gpu = match gpu_for(a) {
            Ok(g) => g,
            Err(e) => {
                why = e;
                continue;
            }
        };
        for act in activates(MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER, Some(gpu.luid)).unwrap_or_default() {
            match Encoder::open(&act, Some(&gpu), w, h, fps, mbps) {
                Ok(e) => return Ok((gpu, e)),
                Err(e) => {
                    util::log(&format!("{}: encoder refused: {e}", gpu.name));
                    why = e;
                }
            }
        }
        fallback.get_or_insert(gpu);
    }
    let gpu = fallback.ok_or(why)?;
    let mut why = fail("Windows has no H.264 encoder. On an N edition, install the Media Feature Pack.");
    for act in activates(MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER, None)? {
        match Encoder::open(&act, None, w, h, fps, mbps) {
            Ok(e) => return Ok((gpu, e)),
            Err(e) => why = e,
        }
    }
    Err(why)
}

fn gpu_for(a: &IDXGIAdapter1) -> Result<Gpu> {
    let d = unsafe { a.GetDesc1()? };
    let (device, context, manager) = d3d_device(Some(a))?;
    let name = String::from_utf16_lossy(&d.Description).trim_end_matches('\0').to_string();
    Ok(Gpu { device, context, manager, luid: d.AdapterLuid, name })
}

/// Scales and converts captured frames to NV12.
struct Converter {
    device: ID3D11VideoDevice,
    context: ID3D11VideoContext1,
    en: ID3D11VideoProcessorEnumerator,
    vp: ID3D11VideoProcessor,
}

impl Converter {
    fn new(gpu: &Gpu, src: SizeInt32, w: u32, h: u32, fps: u32) -> Result<Converter> {
        unsafe {
            let device: ID3D11VideoDevice = gpu.device.cast()?;
            let context: ID3D11VideoContext1 = gpu.context.cast()?;
            let rate = DXGI_RATIONAL { Numerator: fps, Denominator: 1 };
            let en = device.CreateVideoProcessorEnumerator(&D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
                InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
                InputFrameRate: rate,
                InputWidth: src.Width as u32,
                InputHeight: src.Height as u32,
                OutputFrameRate: rate,
                OutputWidth: w,
                OutputHeight: h,
                Usage: D3D11_VIDEO_USAGE_OPTIMAL_SPEED,
            })?;
            let vp = device.CreateVideoProcessor(&en, 0)?;
            context.VideoProcessorSetStreamColorSpace1(&vp, 0, DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709);
            context.VideoProcessorSetOutputColorSpace1(&vp, DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709);
            // Keep the shape of the picture if a game changes the display mode.
            let (sw, sh) = (src.Width as f64, src.Height as f64);
            let k = (w as f64 / sw).min(h as f64 / sh);
            let (dw, dh) = ((sw * k).round() as i32, (sh * k).round() as i32);
            let (x, y) = ((w as i32 - dw) / 2, (h as i32 - dh) / 2);
            let dst = RECT { left: x, top: y, right: x + dw, bottom: y + dh };
            context.VideoProcessorSetStreamDestRect(&vp, 0, true, Some(&dst));
            context.VideoProcessorSetStreamSourceRect(&vp, 0, true, Some(&RECT { left: 0, top: 0, right: src.Width, bottom: src.Height }));
            context.VideoProcessorSetStreamAutoProcessingMode(&vp, 0, false);
            Ok(Converter { device, context, en, vp })
        }
    }

    fn run(&self, src: &ID3D11Texture2D, dst: &ID3D11Texture2D, slice: u32) -> Result<()> {
        unsafe {
            let mut iv = None;
            let id = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC { ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D, ..Default::default() };
            self.device.CreateVideoProcessorInputView(src, &self.en, &id, Some(&mut iv))?;
            let mut ov = None;
            let mut od = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC { ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D, ..Default::default() };
            if slice > 0 {
                od.ViewDimension = D3D11_VPOV_DIMENSION_TEXTURE2DARRAY;
                od.Anonymous.Texture2DArray = D3D11_TEX2D_ARRAY_VPOV { MipSlice: 0, FirstArraySlice: slice, ArraySize: 1 };
            }
            self.device.CreateVideoProcessorOutputView(dst, &self.en, &od, Some(&mut ov))?;
            let mut s = [D3D11_VIDEO_PROCESSOR_STREAM { Enable: true.into(), pInputSurface: ManuallyDrop::new(iv), ..Default::default() }];
            let r = self.context.VideoProcessorBlt(&self.vp, ov.as_ref(), 0, &s);
            ManuallyDrop::drop(&mut s[0].pInputSurface);
            r
        }
    }
}

struct Capture {
    pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    winrt: IDirect3DDevice,
    size: SizeInt32,
}

impl Capture {
    fn new(gpu: &Gpu, display: windows::Win32::Graphics::Gdi::HMONITOR, fps: u32) -> Result<Capture> {
        unsafe {
            let dxgi: IDXGIDevice = gpu.device.cast()?;
            let winrt: IDirect3DDevice = CreateDirect3D11DeviceFromDXGIDevice(&dxgi)?.cast()?;
            let interop = windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
            let item: GraphicsCaptureItem = interop.CreateForMonitor(display)?;
            let size = item.Size()?;
            let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(&winrt, DirectXPixelFormat::B8G8R8A8UIntNormalized, 2, size)?;
            let session = pool.CreateCaptureSession(&item)?;
            // Newer Windows only: no yellow border, and no more frames than we will use.
            let _ = session.SetIsBorderRequired(false);
            let _ = session.SetMinUpdateInterval(windows::Foundation::TimeSpan { Duration: SEC / fps as i64 * 9 / 10 });
            session.StartCapture()?;
            Ok(Capture { pool, session, winrt, size })
        }
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        let _ = self.session.Close();
        let _ = self.pool.Close();
    }
}

/// Wakes at a steady rate without raising the system timer resolution.
struct Ticker {
    timer: HANDLE,
    next: i64,
    step: i64,
}

impl Ticker {
    fn new(fps: u32) -> Result<Ticker> {
        let all = TIMER_ALL_ACCESS.0;
        let timer = unsafe {
            CreateWaitableTimerExW(None, None, CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, all)
                .or_else(|_| CreateWaitableTimerExW(None, None, 0, all))?
        };
        Ok(Ticker { timer, next: now(), step: SEC / fps as i64 })
    }

    fn wait(&mut self) {
        self.next += self.step;
        let left = self.next - now();
        if left < -SEC / 4 {
            self.next = now(); // we fell well behind: skip ahead rather than race to catch up
        } else if left > 0 {
            unsafe {
                if SetWaitableTimer(self.timer, &-left, 0, None, None, false).is_ok() {
                    WaitForSingleObject(self.timer, 1000);
                }
            }
        }
    }
}

impl Drop for Ticker {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.timer);
        }
    }
}

/// Output size for a display of `sw` by `sh`: never larger than the display, always even.
fn output_size(sw: u32, sh: u32, height: u32) -> (u32, u32) {
    let h = if height == 0 { sh } else { height.min(sh) };
    let mut w = (sw as u64 * h as u64 / sh.max(1) as u64) as u32;
    let mut h = h;
    // Most H.264 hardware stops at 4096 across.
    if w > 4096 {
        h = (h as u64 * 4096 / w as u64) as u32;
        w = 4096;
    }
    (w & !1, h & !1)
}

/// Captures until `stop` is set. An error means "start over", for example after a driver reset.
pub fn run(shared: &Shared, stop: &AtomicBool) -> Result<()> {
    let cfg = shared.config();
    let list = util::displays();
    let display = *list.get(cfg.display as usize).or(list.first()).ok_or_else(|| fail("No display"))?;
    let (w, h) = output_size(display.w as u32, display.h as u32, cfg.height);
    let fps = cfg.fps;
    let (gpu, mut enc) = open_encoder(display.handle, w, h, fps, cfg.mbps)?;
    util::log(&format!("recording {w}x{h} at {fps} fps, {} Mbps, with {} on {}", cfg.mbps, enc.name, gpu.name));
    let mut cap = Capture::new(&gpu, display.handle, fps)?;
    let mut conv = Converter::new(&gpu, cap.size, w, h, fps)?;

    let alloc: IMFVideoSampleAllocatorEx = unsafe {
        let mut p = std::ptr::null_mut();
        MFCreateVideoSampleAllocatorEx(&IMFVideoSampleAllocatorEx::IID, &mut p)?;
        let a = IMFVideoSampleAllocatorEx::from_raw(p);
        a.SetDirectXManager(&gpu.manager)?;
        let mut at = None;
        MFCreateAttributes(&mut at, 2)?;
        let at = at.unwrap();
        at.SetUINT32(&MF_SA_D3D11_BINDFLAGS, (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_VIDEO_ENCODER.0) as u32)?;
        let kind = video_type(&MFVideoFormat_NV12, w, h, fps)?;
        if a.InitializeSampleAllocatorEx(4, 12, &at, &kind).is_err() {
            at.SetUINT32(&MF_SA_D3D11_BINDFLAGS, D3D11_BIND_RENDER_TARGET.0 as u32)?;
            a.InitializeSampleAllocatorEx(4, 12, &at, &kind)?;
        }
        a
    };

    shared.started(w as u16, h as u16, fps, &enc.name, &gpu.name);
    let mut tick = Ticker::new(fps)?;
    let mut recent: VecDeque<IMFSample> = VecDeque::new();
    let mut last_key = 0;
    let mut write_error = None;
    while !stop.load(Ordering::Relaxed) {
        tick.wait();
        let t = now();
        let mut sink = |key: bool, pts: i64, data: &[u8], ps: &h264::ParamSets| {
            if key {
                last_key = pts;
                shared.set_params(ps);
            }
            if let Err(e) = shared.ring().push(VIDEO, key, pts, data) {
                write_error = Some(e);
            }
        };
        enc.pump(&mut sink)?;
        if let Some(e) = write_error.take() {
            return Err(fail(&format!("Couldn't write the replay buffer: {e}")));
        }

        // Only the newest frame matters; older ones waiting in the pool are let go.
        let mut frame = None;
        while let Ok(f) = cap.pool.TryGetNextFrame() {
            frame = Some(f);
        }
        if let Some(f) = frame {
            let size = f.ContentSize()?;
            if size != cap.size && size.Width > 0 && size.Height > 0 {
                drop(f);
                cap.pool.Recreate(&cap.winrt, DirectXPixelFormat::B8G8R8A8UIntNormalized, 2, size)?;
                cap.size = size;
                conv = Converter::new(&gpu, size, w, h, fps)?;
            } else if enc.room > 0 {
                match unsafe { alloc.AllocateSample() } {
                    Ok(s) => unsafe {
                        let access: IDirect3DDxgiInterfaceAccess = f.Surface()?.cast()?;
                        let src: ID3D11Texture2D = access.GetInterface()?;
                        let b: IMFDXGIBuffer = s.GetBufferByIndex(0)?.cast()?;
                        let mut p = std::ptr::null_mut();
                        b.GetResource(&ID3D11Texture2D::IID, &mut p)?;
                        let dst = ID3D11Texture2D::from_raw(p);
                        conv.run(&src, &dst, b.GetSubresourceIndex()?)?;
                        recent.push_back(s);
                        // The encoder may still be reading the last few.
                        if recent.len() > 4 {
                            recent.pop_front();
                        }
                    },
                    Err(e) if e.code() == MF_E_SAMPLEALLOCATOR_EMPTY => {}
                    Err(e) => return Err(e),
                }
            }
        }
        // A still screen sends no new frames, so the last one is repeated to keep time moving.
        if let (Some(s), true) = (recent.back(), enc.room > 0) {
            unsafe {
                if t - last_key > SEC * 3 / 2 {
                    enc.force_key(); // this encoder ignores the GOP setting
                }
                let again = MFCreateSample()?;
                again.AddBuffer(&s.GetBufferByIndex(0)?)?;
                again.SetSampleTime(t)?;
                again.SetSampleDuration(SEC / fps as i64)?;
                match enc.mft.ProcessInput(0, &again, 0) {
                    Ok(()) => enc.room -= 1,
                    Err(e) if e.code() == MF_E_NOTACCEPTING => {}
                    Err(e) => return Err(e),
                }
            }
        }
        unsafe {
            let gone = gpu.device.GetDeviceRemovedReason();
            if gone.is_err() {
                return Err(HRESULT::from(gone.unwrap_err()).into());
            }
        }
    }
    unsafe {
        let _ = enc.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
        let _ = enc.mft.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0);
        if let Ok(s) = enc.mft.cast::<IMFShutdown>() {
            let _ = s.Shutdown();
        }
    }
    Ok(())
}
