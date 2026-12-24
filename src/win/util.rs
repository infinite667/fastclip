use fastclip::config::Config;
use std::path::PathBuf;
use windows::core::{Result, GUID, HSTRING, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Shell::*;

pub const APP: &str = "FastClip";
pub const RECORDER_CLASS: PCWSTR = windows::core::w!("FastClipRecorder");
pub const UI_CLASS: PCWSTR = windows::core::w!("FastClipWindow");

pub fn set_dpi_aware() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}

fn known(id: &GUID) -> PathBuf {
    unsafe {
        let Ok(p) = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None) else { return std::env::temp_dir() };
        let s = p.to_string().unwrap_or_default();
        CoTaskMemFree(Some(p.0 as _));
        s.into()
    }
}

pub fn config_path() -> PathBuf {
    known(&FOLDERID_RoamingAppData).join(APP).join("settings.txt")
}

pub fn data_dir() -> PathBuf {
    known(&FOLDERID_LocalAppData).join(APP)
}

pub fn load_config() -> Config {
    Config::load(&config_path(), known(&FOLDERID_Videos).join(APP))
}

/// Version 0.1 was called Nab. Takes over its settings and clips, once.
pub fn adopt_nab() {
    let (new, videos) = (config_path(), known(&FOLDERID_Videos));
    let old = known(&FOLDERID_RoamingAppData).join("Nab").join("settings.txt");
    if new.exists() || !old.exists() {
        return;
    }
    let mut c = Config::load(&old, videos.join("Nab"));
    if c.folder == videos.join("Nab") {
        let to = videos.join(APP);
        // Not if there is a folder with the new name already.
        if !c.folder.exists() || (!to.exists() && std::fs::rename(&c.folder, &to).is_ok()) {
            c.folder = to;
        }
    }
    let _ = c.save(&new);
    if registry_text(RUN_KEY, windows::core::w!("Nab")).is_some() {
        let _ = set_start_with_windows(true);
    }
}

/// Milliseconds are enough here: this is a diagnostic trail, not a trace.
pub fn log(msg: &str) {
    use std::io::Write;
    let path = data_dir().join("log.txt");
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > 256 * 1024) {
        let _ = std::fs::rename(&path, path.with_extension("old.txt"));
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let t = local_time();
        let _ = writeln!(f, "{:04}-{:02}-{:02} {:02}:{:02}:{:02} {msg}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond);
    }
}

pub fn local_time() -> SYSTEMTIME {
    unsafe { windows::Win32::System::SystemInformation::GetLocalTime() }
}

/// The performance counter in 100 ns units: the clock that video and audio share.
pub fn now() -> i64 {
    static FREQ: std::sync::OnceLock<i64> = std::sync::OnceLock::new();
    unsafe {
        let f = *FREQ.get_or_init(|| {
            let mut f = 0;
            let _ = QueryPerformanceFrequency(&mut f);
            f.max(1)
        });
        let mut c = 0;
        let _ = QueryPerformanceCounter(&mut c);
        (c as i128 * 10_000_000 / f as i128) as i64
    }
}

#[derive(Clone, Copy)]
pub struct Display {
    pub handle: HMONITOR,
    pub w: i32,
    pub h: i32,
    pub primary: bool,
}

/// All displays, primary first, then left to right.
pub fn displays() -> Vec<Display> {
    unsafe extern "system" fn add(h: HMONITOR, _: HDC, _: *mut RECT, list: LPARAM) -> windows::core::BOOL {
        let list = unsafe { &mut *(list.0 as *mut Vec<(i32, Display)>) };
        let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        if unsafe { GetMonitorInfoW(h, &mut mi) }.as_bool() {
            let r = mi.rcMonitor;
            list.push((r.left, Display { handle: h, w: r.right - r.left, h: r.bottom - r.top, primary: mi.dwFlags & 1 != 0 }));
        }
        true.into()
    }
    let mut v: Vec<(i32, Display)> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(add), LPARAM(&mut v as *mut _ as isize));
    }
    v.sort_by_key(|(x, d)| (!d.primary, *x));
    v.into_iter().map(|(_, d)| d).collect()
}

/// Win32 colour from 0xRRGGBB.
pub fn rgb(c: u32) -> COLORREF {
    COLORREF((c & 0xff) << 16 | (c & 0xff00) | c >> 16)
}

pub fn h(s: &str) -> HSTRING {
    HSTRING::from(s)
}

pub fn exe() -> PathBuf {
    std::env::current_exe().unwrap_or_default()
}

/// A string from the current user's registry.
pub fn registry_text(key: PCWSTR, name: PCWSTR) -> Option<String> {
    use windows::Win32::System::Registry::*;
    let mut b = [0u16; 1024];
    let mut n = size_of_val(&b) as u32;
    unsafe {
        RegGetValueW(HKEY_CURRENT_USER, key, name, RRF_RT_REG_SZ, None, Some(b.as_mut_ptr() as _), Some(&mut n)).ok().ok()?;
    }
    Some(String::from_utf16_lossy(&b[..(n as usize / 2).saturating_sub(1)]))
}

/// A number from the current user's registry.
pub fn registry_number(key: PCWSTR, name: PCWSTR) -> Option<u32> {
    use windows::Win32::System::Registry::*;
    let (mut v, mut n) = (0u32, 4u32);
    unsafe { RegGetValueW(HKEY_CURRENT_USER, key, name, RRF_RT_REG_DWORD, None, Some(&mut v as *mut _ as _), Some(&mut n)).ok().ok()? };
    Some(v)
}

const RUN_KEY: PCWSTR = windows::core::w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");

pub fn starts_with_windows() -> bool {
    use windows::Win32::System::Registry::*;
    unsafe { RegGetValueW(HKEY_CURRENT_USER, RUN_KEY, windows::core::w!("FastClip"), RRF_RT_REG_SZ, None, None, None).is_ok() }
}

pub fn set_start_with_windows(on: bool) -> Result<()> {
    use windows::Win32::System::Registry::*;
    unsafe {
        if on {
            let v: Vec<u16> = format!("\"{}\" --recorder\0", exe().display()).encode_utf16().collect();
            RegSetKeyValueW(HKEY_CURRENT_USER, RUN_KEY, windows::core::w!("FastClip"), REG_SZ.0, Some(v.as_ptr() as _), v.len() as u32 * 2).ok()
        } else {
            RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN_KEY, windows::core::w!("FastClip")).ok()
        }
    }
}
