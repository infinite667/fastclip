//! Plays a clip in a child window. Media Foundation does the decoding, on the graphics card.
use super::util::h;
use super::video::fail;
use std::path::Path;
use windows::core::{implement, Interface, Result, BSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_ALL};
use windows::Win32::UI::WindowsAndMessaging::*;

/// Posted to the owner when the player has news: ready, paused, ended.
pub const PLAYER_EVENT: u32 = WM_APP + 21;

#[implement(IMFMediaEngineNotify)]
struct Notify(isize);

impl IMFMediaEngineNotify_Impl for Notify_Impl {
    fn EventNotify(&self, event: u32, a: usize, _: u32) -> Result<()> {
        unsafe {
            let _ = PostMessageW(Some(HWND(self.0 as _)), PLAYER_EVENT, WPARAM(event as usize), LPARAM(a as isize));
        }
        Ok(())
    }
}

pub struct Player {
    engine: IMFMediaEngine,
}

impl Player {
    pub fn open(owner: HWND, screen: HWND, path: &Path) -> Result<Player> {
        unsafe {
            let factory: IMFMediaEngineClassFactory = CoCreateInstance(&CLSID_MFMediaEngineClassFactory, None, CLSCTX_ALL)?;
            let mut at = None;
            MFCreateAttributes(&mut at, 3)?;
            let at = at.ok_or_else(|| fail("no attributes"))?;
            let notify: IMFMediaEngineNotify = Notify(owner.0 as isize).into();
            at.SetUnknown(&MF_MEDIA_ENGINE_CALLBACK, &notify)?;
            at.SetUINT64(&MF_MEDIA_ENGINE_PLAYBACK_HWND, screen.0 as u64)?;
            let engine = factory.CreateInstance(0, &at)?;
            engine.SetPreload(MF_MEDIA_ENGINE_PRELOAD_AUTOMATIC)?;
            engine.SetSource(&BSTR::from_wide(&h(&path.to_string_lossy())))?;
            Ok(Player { engine })
        }
    }

    pub fn playing(&self) -> bool {
        unsafe { !self.engine.IsPaused().as_bool() && !self.engine.IsEnded().as_bool() }
    }
    pub fn play(&self) {
        unsafe {
            let _ = self.engine.Play();
        }
    }
    pub fn pause(&self) {
        unsafe {
            let _ = self.engine.Pause();
        }
    }
    pub fn time(&self) -> f64 {
        unsafe { self.engine.GetCurrentTime() }
    }
    /// `exact` lands on the frame; otherwise the nearest keyframe, which is quicker while dragging.
    pub fn seek(&self, t: f64, exact: bool) {
        unsafe {
            let mode = if exact { MF_MEDIA_ENGINE_SEEK_MODE_NORMAL } else { MF_MEDIA_ENGINE_SEEK_MODE_APPROXIMATE };
            if self.engine.cast::<IMFMediaEngineEx>().and_then(|e| e.SetCurrentTimeEx(t, mode)).is_err() {
                let _ = self.engine.SetCurrentTime(t);
            }
        }
    }
    pub fn set_volume(&self, v: f64) {
        unsafe {
            let _ = self.engine.SetVolume(v);
        }
    }
    /// Fits the picture to the child window after it has been resized.
    pub fn refit(&self, w: i32, ht: i32) {
        unsafe {
            if let Ok(e) = self.engine.cast::<IMFMediaEngineEx>() {
                let border = MFARGB { rgbBlue: 0x0f, rgbGreen: 0x0e, rgbRed: 0x0d, rgbAlpha: 255 };
                let r = RECT { left: 0, top: 0, right: w, bottom: ht };
                let _ = e.UpdateVideoStream(None, Some(&r), Some(&border));
            }
        }
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        unsafe {
            let _ = self.engine.Shutdown();
        }
    }
}
