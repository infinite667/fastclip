//! `fastclip.exe --self-test clip.mp4`: tries everything the editor needs from Windows on one clip and
//! writes what worked to self-test.txt. For finding out what a particular PC can't do.
use super::media;
use super::player::{Player, PLAYER_EVENT};
use super::util;
use super::video;
use std::fmt::Write;
use std::path::Path;
use std::sync::atomic::AtomicU32;
use std::time::{Duration, Instant};
use windows::core::w;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::UI::WindowsAndMessaging::*;

pub fn run(path: &Path) {
    media::start();
    let mut out = String::new();
    let mut say = |name: &str, r: Result<String, String>| {
        let _ = match r {
            Ok(s) => writeln!(out, "ok    {name}: {s}"),
            Err(e) => writeln!(out, "FAIL  {name}: {e}"),
        };
    };
    let secs = fastclip::mp4::duration(path).unwrap_or(0.0);
    say("length", if secs > 0.0 { Ok(format!("{secs:.1} s")) } else { Err("unreadable".into()) });
    say("sound", media::loudness(path).map(|(peak, s)| format!("peak {peak:.4}, {s:.1} s")).map_err(|e| e.message()));
    say("thumbnail", media::thumbnail(path, 480, 270).map(|p| format!("{}x{}, {}", p.w, p.h, spread(&p.px))).map_err(|e| e.message()));
    let mut frames = Vec::new();
    let t = Instant::now();
    let r = media::film_strip(path, secs, 10, 120, |_, p| {
        frames.push(spread(&p.px));
        true
    });
    say("film strip", r.map(|_| format!("{} frames in {} ms, {}", frames.len(), t.elapsed().as_millis(), frames.join(" "))).map_err(|e| e.message()));
    say("playback", playback(path));
    let dst = util::data_dir().join("self-test.mp4");
    for mb in [10.0, 1.5] {
        let limit = (mb * 1e6) as u64;
        let t = Instant::now();
        let r = media::shrink(path, &dst, secs * 0.25, secs * 0.75, limit, &AtomicU32::new(0));
        let r = r.map_err(|e| e.message()).and_then(|_| {
            let m = fastclip::mp4::read(&dst).map_err(|e| e.to_string())?;
            let v = m.tracks.iter().find(|t| t.video).unwrap();
            let len = fastclip::mp4::duration(&dst).unwrap_or(0.0);
            let size = dst.metadata().map_or(0, |m| m.len());
            Ok(format!("{size} bytes, {len:.1} s, {}x{}, {} frames, {} tracks, in {} ms", v.width, v.height, v.samples.len(), m.tracks.len(), t.elapsed().as_millis()))
        });
        say(&format!("shrink half to {mb} MB"), r);
        let _ = std::fs::remove_file(&dst);
    }
    let _ = std::fs::write(util::data_dir().join("self-test.txt"), out);
}

/// Darkest and brightest channel values: enough to tell a picture from a blank.
fn spread(px: &[u8]) -> String {
    let v = px.chunks_exact(4).flat_map(|p| &p[..3]);
    format!("{}-{}", v.clone().min().unwrap_or(&0), v.max().unwrap_or(&0))
}

fn playback(path: &Path) -> Result<String, String> {
    unsafe {
        let hwnd = CreateWindowExW(WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW, w!("STATIC"), None, WS_POPUP | WS_VISIBLE, 0, 0, 320, 180, None, None, None, None)
            .map_err(|e| e.message())?;
        let p = Player::open(hwnd, hwnd, path).map_err(|e| e.message())?;
        p.set_volume(0.0);
        let t = Instant::now();
        let mut ready = None;
        let mut result = Err("never became ready".to_string());
        while t.elapsed() < Duration::from_secs(6) {
            let mut m = MSG::default();
            while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                if m.message == PLAYER_EVENT {
                    match MF_MEDIA_ENGINE_EVENT(m.wParam.0 as i32) {
                        MF_MEDIA_ENGINE_EVENT_LOADEDDATA => {
                            ready = Some(t.elapsed().as_millis());
                            p.seek(1.0, true);
                            p.play();
                        }
                        MF_MEDIA_ENGINE_EVENT_ERROR => return Err(format!("error {}", m.lParam.0)),
                        _ => {}
                    }
                }
                DispatchMessageW(&m);
            }
            if let Some(ms) = ready {
                result = Err(format!("stuck at {:.2} s", p.time()));
                if p.time() > 2.0 {
                    result = Ok(format!("ready in {ms} ms, played from 1 s to {:.1} s", p.time()));
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        drop(p);
        let _ = DestroyWindow(hwnd);
        result
    }
}

/// `fastclip.exe --test-capture folder`: records a small moving picture in the corner of the screen,
/// first calm and then busy. Writes how large that gets and what it costs to capture.txt, and what
/// the corner looks like to corner.bmp. Runs next to a FastClip that is already recording.
pub fn capture(dir: &Path) {
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
    static DONE: AtomicBool = AtomicBool::new(false);
    static BUSY: AtomicBool = AtomicBool::new(false);
    /// What drawing the test picture itself takes, in microseconds.
    static DRAWN: AtomicU64 = AtomicU64::new(0);
    let _ = std::fs::create_dir_all(dir);
    let corner = std::thread::spawn(|| moving_corner(&DONE, &BUSY, &DRAWN));
    std::thread::sleep(Duration::from_millis(500));
    media::start();
    let mut out = String::new();
    let (small, high) = (0, 2);
    for (quality, best, watermark) in [(small, 1, true), (high, 1, true), (high, 1, false), (small, 2, true), (high, 2, true), (high, 3, true)] {
        video::BEST.store(best, Relaxed);
        BUSY.store(false, Relaxed);
        let cfg = fastclip::config::Config { quality, watermark, ..util::load_config() };
        let file = dir.join("test.mp4");
        let (cpu, drawn, t) = (cpu_time(), DRAWN.load(Relaxed), Instant::now());
        let busy = std::thread::spawn(|| {
            std::thread::sleep(Duration::from_secs(4));
            BUSY.store(true, Relaxed);
        });
        let r = super::recorder::try_out(cfg, &file, 8).and_then(|_| {
            let used = cpu_time() - cpu - (DRAWN.load(Relaxed) - drawn) as f64 / 1e6;
            let core = used / t.elapsed().as_secs_f64() * 100.0;
            let m = fastclip::mp4::read(&file).map_err(|e| e.to_string())?;
            let v = m.tracks.iter().find(|t| t.video).unwrap();
            // Megabits in each second.
            let (mut secs, mut at) = (vec![0.0], 0);
            for s in &v.samples {
                let i = (at / v.timescale as u64) as usize;
                secs.resize(secs.len().max(i + 1), 0.0);
                secs[i] += s.len as f64 * 8.0 / 1e6;
                at += s.dur as u64;
            }
            let secs: Vec<String> = secs.iter().map(|m| format!("{m:.1}")).collect();
            Ok(format!("{} Mbps, {} frames, {core:.1}% of a core", secs.join(" "), v.samples.len()))
        });
        let _ = busy.join();
        let _ = writeln!(out, "quality {quality}, way {best}, mark {watermark}: {}", r.unwrap_or_else(|e| format!("FAIL {e}")));
        if quality == high && best == 1 && watermark {
            let len = fastclip::mp4::duration(&file).unwrap_or(1.0);
            let r = media::film_strip(&file, len, 1, 1080, |_, p| {
                let _ = std::fs::write(dir.join("corner.bmp"), bmp(&p, 480, 270));
                false
            });
            if let Err(e) = r {
                let _ = writeln!(out, "no picture: {e}");
            }
        }
        let _ = std::fs::remove_file(&file);
    }
    DONE.store(true, Relaxed);
    let _ = corner.join();
    let _ = std::fs::write(dir.join("capture.txt"), out);
}

fn cpu_time() -> f64 {
    use windows::Win32::Foundation::FILETIME;
    use windows::Win32::System::Threading::*;
    let mut t = [FILETIME::default(); 4];
    let [a, b, k, u] = &mut t;
    unsafe {
        let _ = GetProcessTimes(GetCurrentProcess(), a, b, k, u);
    }
    let secs = |f: FILETIME| ((f.dwHighDateTime as u64) << 32 | f.dwLowDateTime as u64) as f64 / 1e7;
    secs(t[2]) + secs(t[3])
}

/// The bottom left `w` by `h` pixels, as a picture file.
fn bmp(p: &media::Picture, w: u32, h: u32) -> Vec<u8> {
    let (w, h) = (w.min(p.w), h.min(p.h));
    let mut v = b"BM".to_vec();
    for n in [54 + w * h * 4, 0, 54, 40, w, h, 1 | 32 << 16, 0, w * h * 4, 0, 0, 0, 0] {
        v.extend(n.to_le_bytes());
    }
    for y in 0..h {
        let at = ((p.h - 1 - y) * p.w * 4) as usize;
        v.extend(&p.px[at..at + w as usize * 4]);
    }
    v
}

/// A window over the bottom left corner, so that nothing private is in the test. It shows blocks
/// that drift, and adds noise when it is to be busy.
fn moving_corner(done: &std::sync::atomic::AtomicBool, busy: &std::sync::atomic::AtomicBool, drawn: &std::sync::atomic::AtomicU64) {
    use std::sync::atomic::Ordering::Relaxed;
    use windows::Win32::Graphics::Gdi::*;
    unsafe {
        let bottom = GetSystemMetrics(SM_CYSCREEN);
        let (w, h) = (480usize, 270usize);
        let ex = WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST;
        let Ok(hwnd) = CreateWindowExW(ex, w!("STATIC"), None, WS_POPUP | WS_VISIBLE, 0, bottom - h as i32, w as i32, h as i32, None, None, None, None) else { return };
        let mut bi = BITMAPINFO::default();
        bi.bmiHeader = BITMAPINFOHEADER { biSize: 40, biWidth: w as i32, biHeight: -(h as i32), biPlanes: 1, biBitCount: 32, ..Default::default() };
        let mut px = vec![0u32; w * h];
        let (mut n, mut seed) = (0usize, 1u32);
        while !done.load(Relaxed) {
            let t = Instant::now();
            let mut m = MSG::default();
            while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&m);
            }
            let noise = busy.load(Relaxed);
            for y in 0..h {
                for x in 0..w {
                    let c = (((x + n) / 30 * 37 + y / 30 * 53) % 200 + 20) as u32;
                    let mut v = c << 16 | (220 - c) << 8 | (c * 7 % 256);
                    if noise {
                        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                        v = v & 0xf0f0f0 | (seed >> 27) * 0x010101 & 0x0f0f0f;
                    }
                    px[y * w + x] = v;
                }
            }
            let dc = GetDC(Some(hwnd));
            SetDIBitsToDevice(dc, 0, 0, w as u32, h as u32, 0, 0, 0, h as u32, px.as_ptr() as _, &bi, DIB_RGB_COLORS);
            ReleaseDC(Some(hwnd), dc);
            n += 2;
            drawn.fetch_add(t.elapsed().as_micros() as u64, Relaxed);
            std::thread::sleep(Duration::from_millis(15));
        }
        let _ = DestroyWindow(hwnd);
    }
}
