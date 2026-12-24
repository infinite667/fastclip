#![windows_subsystem = "windows"]
//! FastClip: hold the last few moments of your screen, keep them with a key press.
//!
//! The same exe plays two parts. `--recorder` is the small process that captures and holds the
//! replay; the window is a second process, so closing it gives back all of its memory.

#[cfg(windows)]
mod win;

fn main() {
    #[cfg(windows)]
    win::start();
    #[cfg(not(windows))]
    eprintln!("FastClip runs on Windows 10 and 11.");
}
