//! Finds, fetches and starts new versions. They come from the public repository and nowhere else,
//! and nothing about this PC is sent along.
use super::util::{self, h};
use fastclip::release::Release;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use windows::core::{w, PCWSTR};
use windows::Win32::Networking::WinHttp::*;
use windows::Win32::Security::Cryptography::{BCryptHash, BCRYPT_SHA256_ALG_HANDLE};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Tests build with another address.
const SOURCE: &str = match option_env!("FASTCLIP_UPDATES") {
    Some(s) => s,
    None => "https://raw.githubusercontent.com/infinite667/fastclip",
};

/// The newest version, if it is newer than this one.
pub fn look() -> Result<Option<Release>, String> {
    let text = fetch(&format!("{SOURCE}/main/download/latest.txt"), 64 << 10, |_| {})?;
    let r = Release::parse(&String::from_utf8_lossy(&text)).ok_or("GitHub sent something else")?;
    Ok(r.is_newer_than(VERSION).then_some(r))
}

fn dir() -> PathBuf {
    util::data_dir().join("update")
}

/// Fetches the installer and checks that it arrived whole. `done` counts up to 100.
pub fn download(r: &Release, done: &AtomicU32) -> Result<PathBuf, String> {
    let url = format!("{SOURCE}/{}/download/FastClip-Setup.exe", r.commit);
    let file = fetch(&url, 64 << 20, |p| done.store(p, Relaxed))?;
    if sha256(&file)? != r.sha256 {
        return Err("The download was damaged. Try again.".into());
    }
    let to = dir().join("FastClip Setup.exe");
    std::fs::create_dir_all(dir()).and_then(|_| std::fs::write(&to, file)).map_err(|e| format!("Couldn't store the update: {e}"))?;
    Ok(to)
}

/// The installer closes FastClip, which saves what is being recorded, and opens the new version.
pub fn install(setup: &std::path::Path) -> Result<(), String> {
    std::process::Command::new(setup).args(["/S", "/reopen"]).spawn().map(|_| ()).map_err(|e| format!("Couldn't start the update: {e}"))
}

/// Removes the installer that brought this version.
pub fn tidy() {
    let _ = std::fs::remove_dir_all(dir());
}

fn sha256(data: &[u8]) -> Result<String, String> {
    let mut out = [0u8; 32];
    unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, data, &mut out) }.ok().map_err(|e| e.message())?;
    Ok(out.iter().map(|b| format!("{b:02x}")).collect())
}

struct Handle(*mut core::ffi::c_void);

impl Drop for Handle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
        }
    }
}

fn fetch(url: &str, most: usize, done: impl Fn(u32)) -> Result<Vec<u8>, String> {
    let (scheme, rest) = url.split_once("://").ok_or("bad address")?;
    let (host, path) = rest.split_once('/').ok_or("bad address")?;
    let secure = scheme == "https";
    let (host, port) = host.split_once(':').map_or((host, if secure { 443 } else { 80 }), |(h, p)| (h, p.parse().unwrap_or(80)));
    let go = || -> windows::core::Result<(u32, Vec<u8>)> {
        let some = |p: *mut core::ffi::c_void| if p.is_null() { Err(windows::core::Error::from_thread()) } else { Ok(Handle(p)) };
        unsafe {
            let session = some(WinHttpOpen(w!("FastClip"), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, PCWSTR::null(), PCWSTR::null(), 0))?;
            WinHttpSetTimeouts(session.0, 10_000, 10_000, 15_000, 15_000)?;
            let server = some(WinHttpConnect(session.0, &h(host), port, 0))?;
            let flags = if secure { WINHTTP_FLAG_SECURE } else { WINHTTP_OPEN_REQUEST_FLAGS(0) };
            let r = some(WinHttpOpenRequest(server.0, w!("GET"), &h(&format!("/{path}")), PCWSTR::null(), PCWSTR::null(), std::ptr::null(), flags))?;
            WinHttpSendRequest(r.0, None, None, 0, 0, 0)?;
            WinHttpReceiveResponse(r.0, std::ptr::null_mut())?;
            let number = |what: u32| {
                let (mut v, mut n) = (0u32, 4u32);
                WinHttpQueryHeaders(r.0, what | WINHTTP_QUERY_FLAG_NUMBER, PCWSTR::null(), Some(&mut v as *mut _ as _), &mut n, std::ptr::null_mut()).map(|_| v)
            };
            let status = number(WINHTTP_QUERY_STATUS_CODE)?;
            let size = number(WINHTTP_QUERY_CONTENT_LENGTH).unwrap_or(0) as usize;
            let (mut body, mut b) = (Vec::new(), [0u8; 16384]);
            loop {
                let mut got = 0;
                WinHttpReadData(r.0, b.as_mut_ptr() as _, b.len() as u32, &mut got)?;
                if got == 0 || body.len() > most {
                    return Ok((status, body));
                }
                body.extend(&b[..got as usize]);
                done((body.len() * 100 / size.max(body.len())) as u32);
            }
        }
    };
    match go() {
        Ok((200, body)) if body.len() <= most => Ok(body),
        Ok((status, _)) => Err(format!("GitHub answered with error {status}. Try again later.")),
        Err(e) => {
            util::log(&format!("no answer from {host}: {e}"));
            Err("Couldn't reach GitHub. Are you online?".into())
        }
    }
}
