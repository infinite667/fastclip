//! `fastclip.exe --self-test clip.mp4`: tries everything the editor needs from Windows on one clip and
//! writes what worked to self-test.txt. For finding out what a particular PC can't do.
use super::media;
use super::player::{Player, PLAYER_EVENT};
use super::util;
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
