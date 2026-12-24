//! The background process: hotkeys, tray icon, and the engine that keeps the replay going.
use super::update;
use super::util::{self, h, log, now};
use super::{audio, feeds, games, video};
use fastclip::config::{self, Config};
use fastclip::h264::ParamSets;
use fastclip::highlights::{Game, Highlight, Highlights, Scene, Seen};
use fastclip::{matches, mp4};
use fastclip::ring::{Ring, Snapshot, SEC};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::{Relaxed, SeqCst}};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::Duration;
use windows::core::{w, PCWSTR, PWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_MEMORY, SND_NODEFAULT};
use windows::Win32::Media::MediaFoundation::{MFStartup, MFSTARTUP_LITE, MF_VERSION};
use windows::Win32::Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

// Messages other FastClip processes send to the recorder window.
pub const STATUS: u32 = WM_APP + 1;
pub const RELOAD: u32 = WM_APP + 2;
pub const CLIP: u32 = WM_APP + 3;
pub const RECORD: u32 = WM_APP + 4;
pub const PAUSE: u32 = WM_APP + 6;
/// Turns the hotkeys off (1) while the settings page listens for a new one, and back on (0).
pub const HUSH: u32 = WM_APP + 7;
const TRAY: u32 = WM_APP + 8;
const TOAST: u32 = WM_APP + 9;
/// Sent to the FastClip window after a clip lands in the library.
pub const LIBRARY_CHANGED: u32 = WM_APP + 20;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum State {
    Starting = 0,
    Holding = 1,
    /// Waiting for a full-screen game.
    Waiting = 2,
    Paused = 3,
    Failed = 4,
    /// The recorder process isn't there.
    Gone = 5,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Status {
    pub state: State,
    pub recording: bool,
    /// A whole match is being recorded.
    pub matched: bool,
    /// One bit per hotkey that another program already owns: clip, quick, record.
    pub taken: u8,
    /// Seconds held. While recording, how long the recording is.
    pub held: f32,
}

impl Status {
    fn pack(self) -> isize {
        (self.state as isize) | (self.recording as isize) << 4 | (self.taken as isize) << 5 | (self.matched as isize) << 8 | ((self.held * 10.0) as isize) << 16
    }

    fn unpack(v: isize) -> Status {
        use State::*;
        let state = [Starting, Holding, Waiting, Paused, Failed].get(v as usize & 15).copied().unwrap_or(Gone);
        Status { state, recording: v >> 4 & 1 == 1, matched: v >> 8 & 1 == 1, taken: (v >> 5 & 7) as u8, held: (v >> 16) as f32 / 10.0 }
    }

    pub fn ask() -> Status {
        let mut out = 0usize;
        let ok = window().is_some_and(|w| unsafe {
            SendMessageTimeoutW(w, STATUS, WPARAM(0), LPARAM(0), SMTO_ABORTIFHUNG, 300, Some(&mut out)).0 != 0
        });
        if ok { Status::unpack(out as isize) } else { Status { state: Gone, recording: false, matched: false, taken: 0, held: 0.0 } }
    }
}
use State::Gone;

pub fn window() -> Option<HWND> {
    unsafe { FindWindowW(util::RECORDER_CLASS, None).ok() }
}

pub fn tell(msg: u32, w: usize) {
    if let Some(hwnd) = window() {
        unsafe {
            let _ = PostMessageW(Some(hwnd), msg, WPARAM(w), LPARAM(0));
        }
    }
}

pub fn ask_to_quit() {
    for class in [util::UI_CLASS, util::RECORDER_CLASS] {
        // Saving a long match on the way out can take a while.
        unsafe {
            let Ok(hwnd) = FindWindowW(class, None) else { continue };
            let mut pid = 0;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
            // The window goes first, and the program once everything is saved.
            if let Ok(p) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) {
                WaitForSingleObject(p, 600_000);
                let _ = CloseHandle(p);
            }
        }
    }
}

pub fn ensure_running() {
    if window().is_none() {
        let _ = std::process::Command::new(util::exe()).arg("--recorder").spawn();
    }
}

/// What the engine threads and the window share.
pub struct Shared {
    cfg: Mutex<Config>,
    ring: Mutex<Ring>,
    info: Mutex<Option<mp4::VideoInfo>>,
    state: AtomicU32,
    /// Ends the current capture run.
    stop: AtomicBool,
    quit: AtomicBool,
    want: AtomicBool,
    noted: Mutex<Vec<String>>,
    highlights: Mutex<Highlights>,
    /// The game whose match is being recorded.
    game: Mutex<String>,
    /// What each connected game last said was being played, and whether a match is on.
    scenes: Mutex<Vec<(Game, Scene, bool)>>,
    /// Saves still being written.
    saving: AtomicU32,
    hwnd: isize,
}

impl Shared {
    fn new(cfg: Config, ring: Ring, hwnd: isize) -> Shared {
        Shared {
            game: Mutex::default(),
            scenes: Mutex::default(),
            saving: AtomicU32::new(0),
            cfg: Mutex::new(cfg),
            ring: Mutex::new(ring),
            info: Mutex::new(None),
            state: AtomicU32::new(0),
            stop: AtomicBool::new(false),
            quit: AtomicBool::new(false),
            want: AtomicBool::new(false),
            noted: Mutex::default(),
            highlights: Mutex::default(),
            hwnd,
        }
    }

    pub fn config(&self) -> Config {
        self.cfg.lock().unwrap().clone()
    }

    pub fn ring(&self) -> MutexGuard<'_, Ring> {
        self.ring.lock().unwrap()
    }

    pub fn started(&self, width: u16, height: u16, fps: u32, encoder: &str, gpu: &str) {
        *self.info.lock().unwrap() = Some(mp4::VideoInfo { width, height, avcc: Vec::new(), fps });
        self.set_state(State::Holding);
        let _ = std::fs::write(util::data_dir().join("engine.txt"), format!("{width} × {height}, {fps} fps\n{encoder}\n{gpu}"));
    }

    pub fn set_params(&self, ps: &ParamSets) {
        if let Some(i) = self.info.lock().unwrap().as_mut() {
            if ps.ready() {
                i.avcc = ps.avcc();
            }
        }
    }

    pub fn note_once(&self, msg: &str) {
        let mut n = self.noted.lock().unwrap();
        if !n.iter().any(|m| m == msg) {
            log(msg);
            n.push(msg.into());
        }
    }

    fn state(&self) -> State {
        Status::unpack(self.state.load(Relaxed) as isize).state
    }

    fn set_state(&self, s: State) {
        self.state.store(s as u32, Relaxed);
    }

    fn toast(&self, title: &str, body: &str) {
        let b = Box::new((title.to_string(), body.to_string()));
        unsafe {
            let _ = PostMessageW(Some(HWND(self.hwnd as _)), TOAST, WPARAM(0), LPARAM(Box::into_raw(b) as isize));
        }
    }

    /// A game reported something. `t`, on the recorder's clock, is when the report came in.
    pub fn happened(self: &Arc<Self>, game: Game, seen: &[Seen], live: Option<u32>, t: i64) {
        let rule = self.config().rule(game).clone();
        let mut h = self.highlights.lock().unwrap();
        for s in seen {
            log(&format!("{}: {:?}", game.name(), s.kind));
            h.add(game, &rule, s.kind, feeds::ago(t, s.ago), s.round);
        }
        // Only the game that has rounds may say which one is on.
        if game == Game::Cs2 {
            h.round_is(live);
        }
        self.ring().hold(h.needs());
    }

    /// A game told what is being played, or that it is back in the menus.
    pub fn scene(&self, game: Game, scene: Option<Scene>) {
        let mut all = self.scenes.lock().unwrap();
        let i = all.iter().position(|s| s.0 == game).unwrap_or_else(|| {
            all.push((game, Scene::default(), false));
            all.len() - 1
        });
        all[i].2 = scene.is_some();
        // The last one stays: the match's own recording is saved after it has ended.
        if let Some(s) = scene {
            all[i].1 = s;
        }
    }

    /// Whether a match is on, from games that say so.
    fn in_match(&self, name: &str) -> Option<bool> {
        self.scenes.lock().unwrap().iter().find(|s| s.0.name() == name).map(|s| s.2)
    }

    /// A clip's description, with the mode and the character where they are known.
    fn tell(&self, game: &str, what: &str) -> String {
        let all = self.scenes.lock().unwrap();
        all.iter().find(|s| s.0.name() == game).map_or(what.to_string(), |s| s.1.tell(what))
    }

    /// Saves each highlight once it is complete.
    fn check_highlights(self: &Arc<Self>) {
        let mut h = self.highlights.lock().unwrap();
        // The last moment of sound trails by about 0.1 s.
        for d in h.poll(now() - SEC / 5) {
            // Take the footage before letting go of it.
            self.save_highlight(d);
        }
        self.ring().hold(h.needs());
    }

    fn save_highlight(self: &Arc<Self>, d: Highlight) {
        let Some(snap) = self.ring().snapshot(d.from, d.to) else { return };
        let s = self.clone();
        let what = self.tell(d.game.name(), &d.label);
        self.saving.fetch_add(1, SeqCst);
        std::thread::spawn(move || {
            gently();
            s.write(Some(snap), &format!("{},", d.label), d.game.name(), &what);
            s.saving.fetch_sub(1, SeqCst);
        });
    }

    /// Writes the buffer from `from` onwards to the library.
    fn save(&self, from: i64, label: &str, what: &str) {
        let snap = self.ring().snapshot(from, i64::MAX);
        let game = foreground_app(&self.config());
        let what = if self.in_match(&game) == Some(true) { self.tell(&game, what) } else { what.to_string() };
        self.write(snap, label, &game, &what);
    }

    fn write(&self, snap: Option<Snapshot>, label: &str, game: &str, what: &str) {
        let cfg = self.config();
        let info = self.info.lock().unwrap().as_ref().filter(|i| !i.avcc.is_empty()).map(|i| mp4::VideoInfo { avcc: i.avcc.clone(), ..*i });
        let (Some(snap), Some(info)) = (snap, info) else {
            self.toast("Nothing to save yet", "Give the replay a few seconds to fill.");
            return;
        };
        let t0 = now();
        let dir = cfg.folder.join(game);
        let t = util::local_time();
        let stamp = format!("{game} {:04}-{:02}-{:02} {:02}-{:02}-{:02} {}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond, clean(what));
        let mut path = dir.join(format!("{stamp}.mp4"));
        let mut n = 2;
        while path.exists() {
            path = dir.join(format!("{stamp} ({n}).mp4"));
            n += 1;
        }
        match std::fs::create_dir_all(&dir).and_then(|_| mp4::save_snapshot(&path, &snap, &info)) {
            Ok(len) => {
                let mb = path.metadata().map_or(0, |m| m.len()) as f64 / 1e6;
                log(&format!("saved {:.1} s, {mb:.0} MB, in {} ms: {}", len as f64 / SEC as f64, (now() - t0) / 10_000, clean(what)));
                self.toast(&format!("{label} {}", config::clock((len as f64 / SEC as f64).round() as u32)), &if what == label.trim_end_matches(',') { game.to_string() } else { what.to_string() });
                unsafe {
                    if let Ok(ui) = FindWindowW(util::UI_CLASS, None) {
                        let _ = PostMessageW(Some(ui), LIBRARY_CHANGED, WPARAM(0), LPARAM(0));
                    }
                }
            }
            Err(e) => {
                log(&format!("couldn't save {}: {e}", path.display()));
                self.toast("Couldn't save the clip", &e.to_string());
            }
        }
    }

    fn finish_recording(&self) {
        let from = self.ring().unpin();
        if let Some(from) = from {
            self.save(from, "Recording saved,", "Recording");
        }
    }

    /// Saves the whole match, up to `to`, then drops the oldest ones.
    fn finish_match(&self, to: i64) {
        let snap = {
            let mut ring = self.ring();
            let Some(from) = ring.match_ends() else { return };
            // A launcher or a quick look at the menu isn't a match.
            if ring.newest().min(to) - from < 120 * SEC {
                return;
            }
            ring.snapshot(from, to)
        };
        let game = self.game.lock().unwrap().clone();
        let what = self.tell(&game, matches::LABEL);
        self.write(snap, "Full match saved,", &game, &what);
        let cfg = self.config();
        for old in matches::surplus(&cfg.folder, cfg.matches) {
            log(&format!("removing an older match: {}", old.display()));
            let _ = std::fs::remove_file(old);
        }
    }

    fn finish_match_soon(self: &Arc<Self>, to: i64) {
        let s = self.clone();
        self.saving.fetch_add(1, SeqCst);
        std::thread::spawn(move || {
            gently();
            s.finish_match(to);
            s.saving.fetch_sub(1, SeqCst);
        });
    }

    /// FastClip or Windows is closing: keeps what would otherwise be lost.
    fn finish(&self) {
        self.finish_recording();
        self.finish_match(i64::MAX);
        let last = self.highlights.lock().unwrap().take();
        for d in last {
            let snap = self.ring().snapshot(d.from, d.to);
            self.write(snap, &format!("{},", d.label), d.game.name(), &self.tell(d.game.name(), &d.label));
        }
        while self.saving.load(SeqCst) > 0 {
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

/// For threads that write clips: a game that is loading or streaming from the same disk goes first.
fn gently() {
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_BEGIN);
    }
}

/// Keeps capture running, and starts it again after settings changes and driver resets.
fn engine(shared: Arc<Shared>) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL);
        if let Err(e) = MFStartup(MF_VERSION, MFSTARTUP_LITE) {
            log(&format!("Media Foundation is missing: {e}"));
            shared.set_state(State::Failed);
            return;
        }
    }
    while !shared.quit.load(Relaxed) {
        if !shared.want.load(Relaxed) {
            std::thread::sleep(Duration::from_millis(200));
            continue;
        }
        shared.stop.store(false, Relaxed);
        shared.set_state(State::Starting);
        let s = shared.clone();
        let sound = std::thread::spawn(move || {
            unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
                let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL);
            }
            while !s.stop.load(Relaxed) {
                if let Err(e) = audio::run(&s, &s.stop) {
                    s.note_once(&format!("sound failed: {e}"));
                    std::thread::sleep(Duration::from_secs(1));
                }
            }
        });
        let r = video::run(&shared, &shared.stop);
        shared.stop.store(true, Relaxed);
        let _ = sound.join();
        // Don't lose a recording because the screen or its settings changed halfway.
        shared.finish_recording();
        shared.finish_match(i64::MAX);
        shared.ring().clear();
        if let Err(e) = r {
            shared.set_state(State::Failed);
            log(&format!("capture stopped: {e}"));
            std::thread::sleep(Duration::from_secs(2));
        }
    }
}

/// Records the screen for a while without the rest of the recorder, for the self-test.
pub fn try_out(cfg: Config, dst: &std::path::Path, secs: u64) -> Result<(), String> {
    let ring = Ring::new(PathBuf::new(), 60 * SEC, true);
    let shared = Arc::new(Shared::new(cfg, ring, 0));
    let s = shared.clone();
    let t = std::thread::spawn(move || unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let _ = MFStartup(MF_VERSION, MFSTARTUP_LITE);
        video::run(&s, &s.stop)
    });
    std::thread::sleep(Duration::from_secs(secs));
    shared.stop.store(true, Relaxed);
    t.join().map_err(|_| "crashed")?.map_err(|e| e.message())?;
    let snap = shared.ring().snapshot(0, i64::MAX).ok_or("nothing recorded")?;
    let info = shared.info.lock().unwrap().take().ok_or("no picture")?;
    mp4::save_snapshot(dst, &snap, &info).map(|_| ()).map_err(|e| e.to_string())
}

struct App {
    shared: Arc<Shared>,
    paused: bool,
    hushed: bool,
    taken: u8,
    not_full: u32,
    /// The game being played, whether its match is recorded or not.
    playing: Option<u32>,
    /// When that game was last in front.
    seen: i64,
    /// The disk was too full for this game's match.
    no_room: bool,
    taskbar_created: u32,
}

thread_local!(static APP: std::cell::RefCell<Option<App>> = const { std::cell::RefCell::new(None) });

fn buffer_dir() -> PathBuf {
    util::data_dir().join("buffer")
}

pub fn run() {
    unsafe {
        let Ok(_mutex) = CreateMutexW(None, true, w!("Local\\FastClipRecorder")) else { return };
        if GetLastError() == ERROR_ALREADY_EXISTS {
            return;
        }
        let _ = std::fs::remove_dir_all(buffer_dir());
        let _ = std::fs::create_dir_all(buffer_dir());
        std::panic::set_hook(Box::new(|p| log(&format!("crashed: {p}"))));

        let inst: HINSTANCE = GetModuleHandleW(None).unwrap().into();
        let wc = WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: inst, lpszClassName: util::RECORDER_CLASS, ..Default::default() };
        RegisterClassW(&wc);
        let tc = WNDCLASSW { lpfnWndProc: Some(toast_proc), hInstance: inst, lpszClassName: w!("FastClipToast"), ..Default::default() };
        RegisterClassW(&tc);
        // A real, hidden window: message-only ones miss display and power broadcasts.
        let Ok(hwnd) = CreateWindowExW(WS_EX_TOOLWINDOW, util::RECORDER_CLASS, w!("FastClip recorder"), WS_POPUP, 0, 0, 0, 0, None, None, Some(inst), None) else {
            return;
        };
        let cfg = util::load_config();
        if !util::config_path().exists() {
            let _ = cfg.save(&util::config_path());
        }
        let ring = Ring::new(buffer_dir(), cfg.hold_seconds() as i64 * SEC, cfg.in_memory);
        let shared = Arc::new(Shared::new(cfg, ring, hwnd.0 as isize));
        let app = App { shared: shared.clone(), paused: false, hushed: false, taken: 0, not_full: 0, playing: None, seen: 0, no_room: false, taskbar_created: RegisterWindowMessageW(w!("TaskbarCreated")) };
        APP.with(|a| *a.borrow_mut() = Some(app));
        with(|a| {
            a.hotkeys(hwnd);
            a.watch_foreground();
        });
        tray(hwnd, NIM_ADD);
        SetTimer(Some(hwnd), 1, 1000, None);
        feeds::start(&shared);
        let s = shared.clone();
        std::thread::spawn(move || watch_updates(&s));
        let s = shared.clone();
        let engine = std::thread::Builder::new().name("engine".into()).spawn(move || engine(s)).unwrap();

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            DispatchMessageW(&msg);
        }
        tray(hwnd, NIM_DELETE);
        shared.finish();
        shared.quit.store(true, Relaxed);
        shared.want.store(false, Relaxed);
        shared.stop.store(true, Relaxed);
        let _ = engine.join();
        let _ = std::fs::remove_dir_all(buffer_dir());
    }
}

/// The new version that was found, for the tray menu.
static NEWER: Mutex<Option<String>> = Mutex::new(None);

/// Looks for a new version twice a day and says so once, but never during a match.
fn watch_updates(s: &Shared) {
    let told = util::data_dir().join("told.txt");
    std::thread::sleep(Duration::from_secs(60));
    loop {
        if s.config().updates {
            if let Ok(Some(r)) = update::look() {
                *NEWER.lock().unwrap() = Some(r.version.clone());
                if std::fs::read_to_string(&told).unwrap_or_default() != r.version {
                    while s.ring().in_match() || s.ring().pinned().is_some() {
                        std::thread::sleep(Duration::from_secs(60));
                    }
                    s.toast(&format!("FastClip {} is out", r.version), "Open FastClip to update.");
                    let _ = std::fs::write(&told, &r.version);
                }
            }
        }
        std::thread::sleep(Duration::from_secs(12 * 3600));
    }
}

fn with<R: Default>(f: impl FnOnce(&mut App) -> R) -> R {
    APP.with(|a| a.try_borrow_mut().ok().and_then(|mut a| a.as_mut().map(f)).unwrap_or_default())
}

impl App {
    fn hotkeys(&mut self, hwnd: HWND) {
        let c = self.shared.config();
        self.taken = 0;
        for (i, k) in [&c.hk_clip, &c.hk_quick, &c.hk_record].into_iter().enumerate() {
            unsafe {
                let _ = UnregisterHotKey(Some(hwnd), i as i32 + 1);
                if self.hushed {
                    continue;
                }
                if let Some((m, vk)) = config::parse_hotkey(k) {
                    if RegisterHotKey(Some(hwnd), i as i32 + 1, HOT_KEY_MODIFIERS(m) | MOD_NOREPEAT, vk).is_err() {
                        self.taken |= 1 << i;
                    }
                }
            }
        }
    }

    fn reload(&mut self, hwnd: HWND) {
        let new = util::load_config();
        let old = std::mem::replace(&mut *self.shared.cfg.lock().unwrap(), new.clone());
        self.hotkeys(hwnd);
        let engine = |c: &Config| (c.height, c.fps, c.quality, c.display, c.mic, c.in_memory, c.watermark);
        if engine(&old) != engine(&new) {
            // The buffer is emptied anyway when the engine starts over.
            self.shared.stop.store(true, Relaxed);
            let keep = new.hold_seconds() as i64 * SEC;
            if old.in_memory != new.in_memory && self.shared.ring().pinned().is_none() {
                *self.shared.ring() = Ring::new(buffer_dir(), keep, new.in_memory);
            }
        }
        self.shared.ring().set_keep(new.hold_seconds() as i64 * SEC);
        self.watch_foreground();
    }

    fn clip(&self, secs: u32) {
        let s = self.shared.clone();
        std::thread::spawn(move || {
            // Let the sound for the last instant arrive: it trails the picture by about 0.1 s.
            let from = s.ring().newest() - secs as i64 * SEC;
            std::thread::sleep(Duration::from_millis(150));
            gently();
            s.save(from, "Clip saved,", "Clip");
        });
    }

    fn record(&self) {
        let pinned = self.shared.ring().pinned().is_some();
        if pinned {
            let s = self.shared.clone();
            std::thread::spawn(move || {
                gently();
                s.finish_recording();
            });
        } else if self.shared.state() == State::Holding && self.shared.ring().held() > 0 {
            self.shared.ring().pin();
            self.shared.toast("Recording", &format!("Press {} to stop.", self.shared.config().hk_record));
        } else {
            self.shared.toast("Not recording yet", "The replay is still starting.");
        }
    }

    /// In games-only mode, runs the engine just while something fills the screen.
    fn watch_foreground(&mut self) {
        let games_only = self.shared.config().games_only;
        let full = !games_only || foreground_is_full_screen() || foreground_game(&self.shared.config()).is_some();
        self.not_full = if full { 0 } else { self.not_full + 1 };
        let on = self.shared.want.load(Relaxed);
        // One lock at a time: the feeds take these two in the other order.
        let growing = self.shared.highlights.lock().unwrap().needs().is_some();
        let busy = growing || self.shared.ring().pinned().is_some() || self.shared.ring().in_match();
        // A short Alt-Tab shouldn't throw the replay away.
        let want = !self.paused && (full || busy || (on && self.not_full < 30));
        if want != on {
            self.shared.want.store(want, Relaxed);
            if !want {
                self.shared.stop.store(true, Relaxed);
            }
        }
    }

    /// Records a match from when its game comes to the front until the game closes, is left for a
    /// while, or says that the match is over.
    fn watch_match(&mut self) {
        let s = &self.shared;
        let cfg = s.config();
        if self.playing.is_some_and(|pid| !is_running(pid)) {
            self.playing = None;
            self.no_room = false;
            s.finish_match_soon(i64::MAX);
        }
        let name = foreground_game(&cfg);
        let front = foreground_pid();
        if self.playing == Some(front) {
            self.seen = now();
        }
        if cfg.matches == 0 || self.paused {
            if s.ring().in_match() {
                s.finish_match_soon(i64::MAX);
            }
            return;
        }
        const SPARE: u64 = 10 << 30;
        if s.ring().in_match() {
            // Whatever is on the desktop meanwhile isn't part of the match.
            const AWAY: i64 = 120 * SEC;
            let game = s.game.lock().unwrap().clone();
            if now() - self.seen > AWAY || s.in_match(&game) == Some(false) {
                log("the match is over");
                s.finish_match_soon(self.seen + SEC);
                return;
            }
            // Saving needs as much room again.
            let size = s.ring().size();
            if free_space(&cfg.folder) < size + SPARE / 2 || free_space(&buffer_dir()) < SPARE / 2 {
                self.no_room = true;
                s.toast("Disk almost full", "Saving the match so far.");
                s.finish_match_soon(i64::MAX);
            }
            return;
        }
        if self.no_room || s.state() != State::Holding || s.ring().held() == 0 {
            return;
        }
        // The game stays the same after a restart of the engine, so this also picks up a match again.
        let Some(name) = name else { return };
        if self.playing.is_none() {
            self.playing = Some(front);
            self.seen = now();
        }
        if self.playing != Some(front) || !cfg.choice(&name).matches || s.in_match(&name) == Some(false) {
            return;
        }
        if free_space(&cfg.folder).min(free_space(&buffer_dir())) < SPARE {
            self.no_room = true;
            s.toast("Match not recorded", "It needs at least 10 GB of free disk space.");
            return;
        }
        log(&format!("recording a match of {name}"));
        *s.game.lock().unwrap() = name;
        s.ring().match_begins();
    }

    fn status(&self) -> Status {
        let ring = self.shared.ring();
        let (pin, matched) = (ring.pinned(), ring.in_match());
        let held = pin.map_or(ring.held(), |p| ring.newest() - p) as f32 / SEC as f32;
        drop(ring);
        let state = if self.paused {
            State::Paused
        } else if !self.shared.want.load(Relaxed) {
            State::Waiting
        } else {
            self.shared.state()
        };
        Status { state, recording: pin.is_some(), matched, taken: self.taken, held }
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            STATUS => return LRESULT(with(|a| a.status().pack())),
            RELOAD => with(|a| a.reload(hwnd)),
            CLIP => with(|a| a.clip(w.0 as u32)),
            RECORD => with(|a| a.record()),
            HUSH => with(|a| {
                a.hushed = w.0 == 1;
                a.hotkeys(hwnd);
            }),
            PAUSE => with(|a| {
                a.paused = !a.paused;
                a.watch_foreground();
            }),
            WM_HOTKEY => with(|a| {
                let c = a.shared.config();
                match w.0 {
                    1 => a.clip(c.seconds_for(&foreground_app(&c))),
                    2 => a.clip(c.quick_seconds),
                    _ => a.record(),
                }
            }),
            WM_TIMER => with(|a| {
                a.shared.check_highlights();
                a.watch_match();
                a.watch_foreground();
            }),
            // Captures don't reliably survive sleep, so begin afresh.
            WM_POWERBROADCAST if w.0 as u32 == PBT_APMRESUMEAUTOMATIC => with(|a| a.shared.stop.store(true, Relaxed)),
            WM_DISPLAYCHANGE => with(|a| {
                // The capture itself follows size changes; this covers displays coming and going.
                let n = util::displays().len();
                static LAST: AtomicU32 = AtomicU32::new(0);
                let old = LAST.swap(n as u32, Relaxed);
                if old != 0 && old != n as u32 {
                    a.shared.stop.store(true, Relaxed);
                }
            }),
            TRAY => match l.0 as u32 {
                WM_LBUTTONUP => open_ui(),
                WM_RBUTTONUP => menu(hwnd),
                _ => {}
            },
            TOAST => {
                let b = Box::from_raw(l.0 as *mut (String, String));
                let chime = with(|a| a.shared.config().chime);
                show_toast(b.0, b.1, chime);
            }
            WM_CLOSE => {
                let _ = DestroyWindow(hwnd);
            }
            WM_ENDSESSION if w.0 != 0 => with(|a| a.shared.finish()),
            WM_DESTROY => PostQuitMessage(0),
            m if m == with(|a| a.taskbar_created) && m != 0 => tray(hwnd, NIM_ADD),
            _ => return DefWindowProcW(hwnd, msg, w, l),
        }
        LRESULT(0)
    }
}

fn open_ui() {
    let _ = std::process::Command::new(util::exe()).spawn();
}

pub fn app_icon(size: i32) -> HICON {
    unsafe {
        let inst: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
        LoadImageW(Some(inst), PCWSTR(1 as _), IMAGE_ICON, size, size, LR_DEFAULTCOLOR).map(|i| HICON(i.0)).unwrap_or_default()
    }
}

fn tray(hwnd: HWND, what: NOTIFY_ICON_MESSAGE) {
    unsafe {
        let mut d = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: 1,
            uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
            uCallbackMessage: TRAY,
            hIcon: app_icon(GetSystemMetrics(SM_CXSMICON)),
            ..Default::default()
        };
        for (d, s) in d.szTip.iter_mut().zip("FastClip".encode_utf16()) {
            *d = s;
        }
        let _ = Shell_NotifyIconW(what, &d);
    }
}

fn menu(hwnd: HWND) {
    unsafe {
        let (cfg, st) = APP.with(|a| {
            let a = a.borrow();
            let a = a.as_ref().unwrap();
            (a.shared.config(), a.status())
        });
        let Ok(m) = CreatePopupMenu() else { return };
        let add = |id: usize, s: &str| {
            let _ = AppendMenuW(m, MF_STRING, id, &h(s));
        };
        add(1, "Open FastClip");
        if let Some(v) = NEWER.lock().unwrap().as_ref() {
            add(1, &format!("Update to {v}..."));
        }
        let _ = AppendMenuW(m, MF_SEPARATOR, 0, None);
        add(2, &format!("Save last {}\t{}", config::clock(cfg.seconds), cfg.hk_clip));
        add(3, &format!("{} recording\t{}", if st.recording { "Stop" } else { "Start" }, cfg.hk_record));
        add(4, if st.state == State::Paused { "Resume replay" } else { "Pause replay" });
        let _ = AppendMenuW(m, MF_SEPARATOR, 0, None);
        add(5, "Quit");
        let mut p = POINT::default();
        let _ = GetCursorPos(&mut p);
        let _ = SetForegroundWindow(hwnd);
        let id = TrackPopupMenu(m, TPM_RETURNCMD | TPM_RIGHTBUTTON, p.x, p.y, None, hwnd, None);
        let _ = DestroyMenu(m);
        let post = |msg, w| {
            let _ = PostMessageW(Some(hwnd), msg, WPARAM(w), LPARAM(0));
        };
        match id.0 {
            1 => open_ui(),
            2 => post(CLIP, cfg.seconds as usize),
            3 => post(RECORD, 0),
            4 => post(PAUSE, 0),
            5 => ask_ui_then_quit(hwnd),
            _ => {}
        }
    }
}

fn ask_ui_then_quit(hwnd: HWND) {
    unsafe {
        if let Ok(ui) = FindWindowW(util::UI_CLASS, None) {
            let _ = PostMessageW(Some(ui), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
        with(|a| a.shared.finish_recording());
        let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
    }
}

fn foreground_is_full_screen() -> bool {
    unsafe {
        let w = GetForegroundWindow();
        if w.is_invalid() {
            return false;
        }
        let mut class = [0u16; 64];
        let n = GetClassNameW(w, &mut class) as usize;
        if matches!(String::from_utf16_lossy(&class[..n]).as_str(), "Progman" | "WorkerW" | "Shell_TrayWnd" | "FastClipWindow") {
            return false;
        }
        let mut r = RECT::default();
        let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(MonitorFromWindow(w, MONITOR_DEFAULTTONEAREST), &mut mi);
        let m = mi.rcMonitor;
        GetWindowRect(w, &mut r).is_ok() && r.left <= m.left && r.top <= m.top && r.right >= m.right && r.bottom >= m.bottom
            // A maximised window with a caption also overhangs the screen edges.
            && GetWindowLongW(w, GWL_STYLE) as u32 & WS_CAPTION.0 != WS_CAPTION.0
    }
}

/// The path of a running program.
pub fn program_path(pid: u32) -> String {
    unsafe {
        let mut path = String::new();
        if let Ok(p) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
            let (mut b, mut n) = ([0u16; 1024], 1024);
            if QueryFullProcessImageNameW(p, PROCESS_NAME_WIN32, PWSTR(b.as_mut_ptr()), &mut n).is_ok() {
                path = String::from_utf16_lossy(&b[..n as usize]);
            }
            let _ = CloseHandle(p);
        }
        path
    }
}

pub fn window_title(w: HWND) -> String {
    let mut t = [0u16; 128];
    let n = unsafe { GetWindowTextW(w, &mut t) } as usize;
    String::from_utf16_lossy(&t[..n])
}

fn foreground_title() -> String {
    window_title(unsafe { GetForegroundWindow() })
}

/// The game in front, if it is one.
fn foreground_game(cfg: &Config) -> Option<String> {
    // Reading the lists takes a moment, so only when another program comes to the front.
    static LAST: Mutex<(String, Option<String>)> = Mutex::new((String::new(), None));
    let exe = program_path(foreground_pid());
    let title = if games::shared_runtime(&exe) { foreground_title() } else { String::new() };
    let added: String = cfg.games.iter().filter(|g| !g.exe.is_empty()).map(|g| format!("|{}|{}", g.exe, g.name)).collect();
    let key = format!("{exe}|{title}{added}");
    let mut last = LAST.lock().unwrap();
    if last.0 != key {
        *last = (key, games::name(cfg, &exe, &title).map(|n| clean(&n)));
    }
    last.1.clone()
}

fn foreground_pid() -> u32 {
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(GetForegroundWindow(), Some(&mut pid)) };
    pid
}

fn is_running(pid: u32) -> bool {
    unsafe {
        let Ok(p) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return false };
        let mut code = 0;
        let ok = GetExitCodeProcess(p, &mut code).is_ok() && code == STILL_ACTIVE.0 as u32;
        let _ = CloseHandle(p);
        ok
    }
}

fn free_space(dir: &std::path::Path) -> u64 {
    let mut n = u64::MAX;
    let dir = dir.ancestors().find(|d| d.is_dir()).unwrap_or(dir);
    unsafe {
        let _ = windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(&h(&dir.to_string_lossy()), Some(&mut n), None, None);
    }
    n
}

/// A folder-safe name for whatever is in front, such as "Counter-Strike 2".
fn foreground_app(cfg: &Config) -> String {
    foreground_game(cfg).unwrap_or_else(|| program_name(&program_path(foreground_pid()), &foreground_title()))
}

pub fn program_name(path: &str, title: &str) -> String {
    let stem = std::path::Path::new(path).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    if let Some(name) = games::known(path) {
        return name.into();
    }
    if stem.is_empty() || stem.eq_ignore_ascii_case("explorer") || stem.eq_ignore_ascii_case("fastclip") {
        return "Desktop".into();
    }
    let title = clean(title);
    let about = clean(&description(path).unwrap_or_default());
    // Engines and runtimes put their own name here instead of the game's.
    let low = about.to_lowercase();
    let vague = low.is_empty() || ["unreal", "bootstrap", "unity", "openjdk", "java", "launcher", "electron", "game"].iter().any(|v| low.contains(v));
    match (vague, title.is_empty()) {
        (false, _) => about,
        (true, false) => title,
        _ => clean(&stem),
    }
}

pub fn clean(s: &str) -> String {
    let s: String = s.chars().filter(|c| !c.is_control() && !"<>:\"/\\|?*®™".contains(*c)).take(60).collect();
    let s = s.trim().trim_end_matches('.').trim().to_string();
    // Names Windows reserves for devices.
    if ["con", "prn", "aux", "nul"].contains(&s.to_lowercase().as_str()) { s + "_" } else { s }
}

fn description(path: &str) -> Option<String> {
    unsafe {
        let p = h(path);
        let n = GetFileVersionInfoSizeW(&p, None);
        if n == 0 {
            return None;
        }
        let mut b = vec![0u8; n as usize];
        GetFileVersionInfoW(&p, None, n, b.as_mut_ptr() as _).ok()?;
        let (mut v, mut len) = (std::ptr::null_mut(), 0);
        if !VerQueryValueW(b.as_ptr() as _, w!("\\VarFileInfo\\Translation"), &mut v, &mut len).as_bool() || len < 4 {
            return None;
        }
        let (lang, page) = (*(v as *const u16), *(v as *const u16).add(1));
        let key = h(&format!("\\StringFileInfo\\{lang:04x}{page:04x}\\FileDescription"));
        if !VerQueryValueW(b.as_ptr() as _, &key, &mut v, &mut len).as_bool() || len == 0 {
            return None;
        }
        PCWSTR(v as _).to_string().ok()
    }
}

// ---- the little note in the corner ----

static NOTE: Mutex<(String, String)> = Mutex::new((String::new(), String::new()));

/// Drawn with GDI so that the recorder never has to load a graphics stack for it.
fn show_toast(title: String, body: String, chime: bool) {
    unsafe {
        if let Ok(old) = FindWindowW(w!("FastClipToast"), None) {
            let _ = DestroyWindow(old);
        }
        *NOTE.lock().unwrap() = (title, body);
        let mon = MonitorFromWindow(GetForegroundWindow(), MONITOR_DEFAULTTOPRIMARY);
        let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(mon, &mut mi);
        let (mut dx, mut dy) = (96, 96);
        let _ = windows::Win32::UI::HiDpi::GetDpiForMonitor(mon, windows::Win32::UI::HiDpi::MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
        let s = |v: i32| v * dx as i32 / 96;
        let (w, ht) = (s(280), s(64));
        let r = mi.rcWork;
        let ex = WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT | WS_EX_LAYERED;
        let inst: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
        let Ok(hwnd) = CreateWindowExW(ex, w!("FastClipToast"), None, WS_POPUP, r.right - w - s(20), r.top + s(20), w, ht, None, None, Some(inst), None) else {
            return;
        };
        let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 245, LWA_ALPHA);
        // Keep the note out of the clips themselves.
        let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
        let round = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &round as *const _ as _, 4);
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        SetTimer(Some(hwnd), 1, 2600, None);
        if chime {
            let wav = chime_wav();
            let _ = PlaySoundW(PCWSTR(wav.as_ptr() as _), None, SND_MEMORY | SND_ASYNC | SND_NODEFAULT);
        }
    }
}

unsafe extern "system" fn toast_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_TIMER => {
                let _ = DestroyWindow(hwnd);
            }
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(hwnd, &mut ps);
                let mut r = RECT::default();
                let _ = GetClientRect(hwnd, &mut r);
                let k = r.bottom as f32 / 64.0;
                let s = |v: f32| (v * k) as i32;
                let fill = |r: RECT, c: u32| {
                    let b = CreateSolidBrush(util::rgb(c));
                    FillRect(dc, &r, b);
                    let _ = DeleteObject(b.into());
                };
                fill(r, 0x1b1c20);
                fill(RECT { right: s(3.0), ..r }, 0xffb224);
                SetBkMode(dc, TRANSPARENT);
                let (title, body) = NOTE.lock().unwrap().clone();
                for (text, size, weight, color, y) in [(title, 15.0, 600, 0xf1efe9, 11.0), (body, 13.0, 400, 0xa5a39c, 33.0)] {
                    let f = CreateFontW(-s(size), 0, 0, 0, weight, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, CLEARTYPE_QUALITY, 0, w!("Segoe UI"));
                    let old = SelectObject(dc, f.into());
                    SetTextColor(dc, util::rgb(color));
                    let mut t: Vec<u16> = text.encode_utf16().collect();
                    let mut tr = RECT { left: s(20.0), top: s(y), right: r.right - s(14.0), bottom: s(y + 22.0) };
                    DrawTextW(dc, &mut t, &mut tr, DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX);
                    SelectObject(dc, old);
                    let _ = DeleteObject(f.into());
                }
                let _ = EndPaint(hwnd, &ps);
            }
            _ => return DefWindowProcW(hwnd, msg, w, l),
        }
        LRESULT(0)
    }
}

/// Two short, soft notes, made on the spot.
fn chime_wav() -> &'static [u8] {
    static WAV: OnceLock<Vec<u8>> = OnceLock::new();
    WAV.get_or_init(|| {
        const R: usize = 22_050;
        let mut pcm = vec![0i16; R / 4];
        for (start, freq) in [(0, 660.0f32), (R / 14, 990.0)] {
            for (i, s) in pcm[start..].iter_mut().enumerate() {
                let t = i as f32 / R as f32;
                let v = (t * freq * std::f32::consts::TAU).sin() * (-t * 28.0).exp() * (t * 400.0).min(1.0);
                *s = s.saturating_add((v * 5000.0) as i16);
            }
        }
        let n = pcm.len() as u32 * 2;
        let mut w = Vec::with_capacity(44 + n as usize);
        w.extend(b"RIFF");
        w.extend((36 + n).to_le_bytes());
        w.extend(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
        w.extend((R as u32).to_le_bytes());
        w.extend((R as u32 * 2).to_le_bytes());
        w.extend(b"\x02\0\x10\0data");
        w.extend(n.to_le_bytes());
        pcm.iter().for_each(|s| w.extend(s.to_le_bytes()));
        w
    })
}
