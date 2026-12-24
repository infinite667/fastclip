//! The FastClip window: the clip library, the editor and settings.
//!
//! Everything is drawn in one pass from the current state. Each control registers its area as it is
//! drawn, so a click just looks up the last area under the pointer.
use super::draw::{font, ink, r, Draw, R};
use super::media::{self, Picture};
use super::{feeds, games};
use super::player::{Player, PLAYER_EVENT};
use super::recorder::{self, State, Status};
use super::util;
use fastclip::config::{self, clock, Config};
use fastclip::highlights::{Game, Rule, GAMES};
use fastclip::{matches, mp4};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::{mpsc, Arc, Mutex};
use std::time::SystemTime;
use windows::core::w;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::D2D_SIZE_U;
use windows::Win32::Graphics::Direct2D::ID2D1Bitmap;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

const NEWS: u32 = WM_APP + 30;
const TOP: f32 = 64.0;
const SIDE: f32 = 208.0;
const PANEL: f32 = 288.0;

#[derive(Clone)]
struct Clip {
    path: PathBuf,
    name: String,
    game: String,
    size: u64,
    secs: f64,
    when: SYSTEMTIME,
    sort: SystemTime,
}

/// Results from worker threads.
enum News {
    Library(Vec<Clip>),
    Thumb(PathBuf, Option<Picture>),
    Film(PathBuf, usize, Picture),
    Job(std::result::Result<String, String>),
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum View {
    Clips,
    Edit,
    Highlights,
    Settings,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Key {
    Clip,
    Quick,
    Record,
}

#[derive(Clone, PartialEq, Debug)]
enum Do {
    Go(View),
    SaveNow,
    Record,
    Pause,
    Game(Option<String>),
    OpenFolder,
    OpenClip(PathBuf),
    Play,
    Mute,
    Seek,
    DragIn,
    DragOut,
    ResetTrim,
    Rename,
    Size(u64),
    Copy,
    SaveTrim,
    Show,
    Delete,
    Length(u32),
    QuickLength(u32),
    Height(u32),
    Fps(u32),
    Mbps(u32),
    Display(u32),
    Mic,
    Chime,
    GamesOnly,
    InMemory(bool),
    Matches(u32),
    Autostart,
    Folder,
    /// New highlight rule for a game.
    Rule(usize, Rule),
    Listen(Key),
    ScrollBar,
}

struct Edit {
    clip: Clip,
    player: Option<Player>,
    start: f64,
    end: f64,
    at: f64,
    film: Vec<Option<ID2D1Bitmap>>,
    limit: u64,
    rename: Option<String>,
    muted: bool,
    ready: bool,
}

struct Ui {
    hwnd: HWND,
    screen: HWND,
    d: Option<Draw>,
    scale: f32,
    view: View,
    cfg: Config,
    status: Status,
    engine: String,
    autostart: bool,
    displays: usize,
    clips: Vec<Clip>,
    loaded: bool,
    game: Option<String>,
    scroll: f32,
    content: f32,
    edit: Option<Edit>,
    job: Option<Arc<AtomicU32>>,
    note: Option<(String, bool)>,
    /// The game that couldn't be set up, which the note is about.
    failed: Option<Game>,
    /// Installed games without automatic highlights, once looked up.
    found: Option<Vec<String>>,
    listening: Option<Key>,
    hits: Vec<(R, Do)>,
    mouse: (f32, f32),
    hover: Option<Do>,
    drag: Option<Do>,
    thumbs: HashMap<PathBuf, Option<ID2D1Bitmap>>,
    asked: HashSet<PathBuf>,
    thumb_tx: mpsc::Sender<PathBuf>,
    news: Arc<Mutex<Vec<News>>>,
}

thread_local!(static UI: std::cell::RefCell<Option<Ui>> = const { std::cell::RefCell::new(None) });

fn with<T: Default>(f: impl FnOnce(&mut Ui) -> T) -> T {
    UI.with(|u| u.try_borrow_mut().ok().and_then(|mut u| u.as_mut().map(f)).unwrap_or_default())
}

struct Post(isize, Arc<Mutex<Vec<News>>>);
impl Post {
    fn send(&self, n: News) {
        self.1.lock().unwrap().push(n);
        unsafe {
            let _ = PostMessageW(Some(HWND(self.0 as _)), NEWS, WPARAM(0), LPARAM(0));
        }
    }
}

pub fn run() {
    unsafe {
        if let Ok(old) = FindWindowW(util::UI_CLASS, None) {
            if IsIconic(old).as_bool() {
                let _ = ShowWindow(old, SW_RESTORE);
            }
            let _ = SetForegroundWindow(old);
            return;
        }
        media::start();
        std::panic::set_hook(Box::new(|p| util::log(&format!("window crashed: {p}"))));
        let inst: HINSTANCE = GetModuleHandleW(None).unwrap().into();
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: inst,
            lpszClassName: util::UI_CLASS,
            hIcon: recorder::app_icon(GetSystemMetrics(SM_CXICON)),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: CreateSolidBrush(util::rgb(ink::BASE)),
            ..Default::default()
        };
        RegisterClassW(&wc);
        let sc = WNDCLASSW {
            lpfnWndProc: Some(screen_proc),
            hInstance: inst,
            lpszClassName: w!("FastClipScreen"),
            hCursor: LoadCursorW(None, IDC_HAND).unwrap_or_default(),
            hbrBackground: CreateSolidBrush(util::rgb(ink::DEEP)),
            ..Default::default()
        };
        RegisterClassW(&sc);
        let Ok(hwnd) = CreateWindowExW(WINDOW_EX_STYLE(0), util::UI_CLASS, w!("FastClip"), WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN, CW_USEDEFAULT, CW_USEDEFAULT, 1180, 760, None, None, Some(inst), None) else {
            return;
        };
        let Ok(screen) = CreateWindowExW(WINDOW_EX_STYLE(0), w!("FastClipScreen"), None, WS_CHILD, 0, 0, 10, 10, Some(hwnd), None, Some(inst), None) else { return };
        let dark: windows::core::BOOL = true.into();
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &dark as *const _ as _, 4);
        for (what, c) in [(DWMWA_CAPTION_COLOR, ink::BASE), (DWMWA_TEXT_COLOR, ink::SOFT), (DWMWA_BORDER_COLOR, ink::LINE)] {
            let c = util::rgb(c);
            let _ = DwmSetWindowAttribute(hwnd, what, &c as *const _ as _, 4);
        }
        let scale = GetDpiForWindow(hwnd).max(96) as f32 / 96.0;
        let news = Arc::new(Mutex::new(Vec::new()));
        let (thumb_tx, rx) = mpsc::channel::<PathBuf>();
        let post = Post(hwnd.0 as isize, news.clone());
        std::thread::spawn(move || {
            media::start_worker();
            for p in rx {
                let t = media::thumbnail(&p, 480, 270).ok();
                post.send(News::Thumb(p, t));
            }
        });
        let ui = Ui {
            hwnd,
            screen,
            d: None,
            scale,
            view: View::Clips,
            cfg: util::load_config(),
            status: Status::ask(),
            engine: String::new(),
            autostart: util::starts_with_windows(),
            displays: util::displays().len(),
            clips: Vec::new(),
            loaded: false,
            game: None,
            scroll: 0.0,
            content: 0.0,
            edit: None,
            job: None,
            note: None,
            failed: None,
            found: None,
            listening: None,
            hits: Vec::new(),
            mouse: (-1.0, -1.0),
            hover: None,
            drag: None,
            thumbs: HashMap::new(),
            asked: HashSet::new(),
            thumb_tx,
            news,
        };
        UI.with(|u| *u.borrow_mut() = Some(ui));
        with(|u| u.scan());
        std::thread::spawn(tidy_shares);
        let s = |v: f32| (v * scale) as i32;
        let _ = SetWindowPos(hwnd, None, 0, 0, s(1180.0), s(760.0), SWP_NOMOVE | SWP_NOZORDER);
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
        SetTimer(Some(hwnd), 1, 500, None);
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        UI.with(|u| u.borrow_mut().take());
    }
}

/// Where trimmed and shrunk copies wait to be pasted.
fn share_dir() -> PathBuf {
    util::data_dir().join("share")
}

fn tidy_shares() {
    for f in std::fs::read_dir(share_dir()).into_iter().flatten().flatten() {
        let old = f.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok());
        if old.is_some_and(|d| d.as_secs() > 86_400) {
            let _ = std::fs::remove_file(f.path());
        }
    }
}

fn local(t: SystemTime) -> SYSTEMTIME {
    let ticks = t.duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_nanos() as u64 / 100) + 116_444_736_000_000_000;
    let ft = FILETIME { dwLowDateTime: ticks as u32, dwHighDateTime: (ticks >> 32) as u32 };
    let (mut utc, mut out) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    unsafe {
        let _ = FileTimeToSystemTime(&ft, &mut utc);
        let _ = SystemTimeToTzSpecificLocalTime(None, &utc, &mut out);
    }
    out
}

fn read_clip(p: &Path, game: &str) -> Option<Clip> {
    if !p.extension()?.eq_ignore_ascii_case("mp4") || p.to_string_lossy().ends_with(".part.mp4") {
        return None;
    }
    let m = p.metadata().ok()?;
    let sort = m.modified().ok()?;
    Some(Clip {
        name: p.file_stem()?.to_string_lossy().into(),
        game: game.into(),
        size: m.len(),
        secs: mp4::duration(p).ok()?,
        when: local(sort),
        sort,
        path: p.into(),
    })
}

/// The library is just folders of MP4s: one folder per game.
fn read_library(root: &Path) -> Vec<Clip> {
    let mut v = Vec::new();
    for e in std::fs::read_dir(root).into_iter().flatten().flatten() {
        let p = e.path();
        if p.is_dir() {
            let game = e.file_name().to_string_lossy().into_owned();
            v.extend(std::fs::read_dir(&p).into_iter().flatten().flatten().filter_map(|f| read_clip(&f.path(), &game)));
        } else {
            v.extend(read_clip(&p, "Other"));
        }
    }
    v.sort_by(|a, b| b.sort.cmp(&a.sort));
    v
}

fn megabytes(b: u64) -> String {
    match b as f64 / 1e6 {
        m if m >= 1000.0 => format!("{:.1} GB", m / 1000.0),
        m if m >= 10.0 => format!("{m:.0} MB"),
        m => format!("{m:.1} MB"),
    }
}

const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
const DAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];

fn day_name(t: &SYSTEMTIME) -> String {
    let same = |a: &SYSTEMTIME, b: &SYSTEMTIME| (a.wYear, a.wMonth, a.wDay) == (b.wYear, b.wMonth, b.wDay);
    let today = util::local_time();
    let yesterday = local(SystemTime::now() - std::time::Duration::from_secs(86_400));
    if same(t, &today) {
        "Today".into()
    } else if same(t, &yesterday) {
        "Yesterday".into()
    } else {
        let year = if t.wYear == today.wYear { String::new() } else { format!(" {}", t.wYear) };
        format!("{} {} {}{year}", DAYS[t.wDayOfWeek as usize % 7], t.wDay, MONTHS[(t.wMonth as usize + 11) % 12])
    }
}

fn tenths(s: f64) -> String {
    let s = (s * 10.0).round() / 10.0;
    format!("{}:{:04.1}", s as u32 / 60, s % 60.0)
}

/// "45 s", "5 min", "1 h".
fn short(s: u32) -> String {
    match s {
        s if s >= 3600 && s % 3600 == 0 => format!("{} h", s / 3600),
        s if s >= 60 && s % 60 == 0 => format!("{} min", s / 60),
        s if s < 60 => format!("{s} s"),
        s => clock(s),
    }
}

/// Steps get longer as the length does, and land on round numbers.
fn step(s: u32, up: bool) -> u32 {
    let at = if up { s } else { s - 1 };
    let by = match at {
        0..60 => 5,
        60..300 => 15,
        300..900 => 60,
        900..3600 => 300,
        _ => 900,
    };
    let n = if up { (s / by + 1) * by } else { at / by * by };
    n.clamp(config::MIN_SECONDS, config::MAX_SECONDS)
}

impl Ui {
    fn redraw(&self) {
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd), None, false);
        }
    }

    fn post(&self) -> Post {
        Post(self.hwnd.0 as isize, self.news.clone())
    }

    fn size(&self) -> (f32, f32) {
        let mut r = RECT::default();
        unsafe {
            let _ = GetClientRect(self.hwnd, &mut r);
        }
        (r.right as f32 / self.scale, r.bottom as f32 / self.scale)
    }

    fn scan(&self) {
        let (post, dir) = (self.post(), self.cfg.folder.clone());
        std::thread::spawn(move || post.send(News::Library(read_library(&dir))));
    }

    fn save_cfg(&mut self) {
        if let Err(e) = self.cfg.save(&util::config_path()) {
            self.note = Some((format!("Couldn't save settings: {e}"), true));
        }
        recorder::tell(recorder::RELOAD, 0);
    }

    // ---- drawing ----

    fn hot(&self, a: &Do) -> bool {
        self.hover.as_ref() == Some(a)
    }

    fn hit(&mut self, a: R, what: Do) {
        self.hits.push((a, what));
    }

    fn paint(&mut self) {
        let (w, ht) = self.size();
        if self.d.is_none() {
            self.d = Draw::new(self.hwnd, (w * self.scale) as u32, (ht * self.scale) as u32, 96.0 * self.scale).ok();
            // Pictures belong to the old render target.
            self.thumbs.clear();
            self.asked.clear();
        }
        let Some(mut d) = self.d.take() else { return };
        self.hits.clear();
        unsafe {
            d.rt.BeginDraw();
        }
        d.fill(r(0.0, 0.0, w, ht), ink::BASE);
        let body = r(0.0, TOP, w, ht - TOP);
        match self.view {
            View::Clips => self.clips_view(&mut d, body),
            View::Edit => self.edit_view(&mut d, body),
            View::Highlights => self.highlights_view(&mut d, body),
            View::Settings => self.settings_view(&mut d, body),
        }
        self.header(&mut d, w);
        let ok = unsafe { d.rt.EndDraw(None, None).is_ok() };
        if ok {
            self.d = Some(d);
        } else {
            self.redraw(); // the graphics device went away: build a new one next time round
        }
    }

    fn button(&mut self, d: &mut Draw, a: R, label: &str, what: Do, main: bool) {
        let hot = self.hot(&what);
        let (bg, fg) = match (main, hot) {
            (true, false) => (ink::AMBER, ink::ON_AMBER),
            (true, true) => (ink::AMBER_HI, ink::ON_AMBER),
            (false, false) => (ink::RAISED, ink::TEXT),
            (false, true) => (ink::HOVER, ink::TEXT),
        };
        d.round(a, 7.0, bg);
        d.text(label, a, font(13.5, 600).center(), fg);
        self.hit(a, what);
    }

    fn header(&mut self, d: &mut Draw, w: f32) {
        d.fill(r(0.0, 0.0, w, TOP), ink::BASE);
        d.fill(r(0.0, TOP - 1.0, w, 1.0), ink::LINE);
        // The mark: a moment between two brackets.
        let (x, y) = (22.0, 21.0);
        for (bx, dir) in [(x, 1.0f32), (x + 22.0, -1.0)] {
            let e = |len: f32| if dir > 0.0 { bx } else { bx - len };
            d.fill(r(e(3.2), y, 3.2, 22.0), ink::AMBER);
            d.fill(r(e(7.0), y, 7.0, 3.2), ink::AMBER);
            d.fill(r(e(7.0), y + 18.8, 7.0, 3.2), ink::AMBER);
        }
        d.fill(r(x + 9.4, y + 7.0, 3.2, 8.0), ink::TEXT);
        d.text("fastclip", r(54.0, 14.0, 110.0, 34.0), font(23.0, 700), ink::TEXT);

        let mut x = 166.0;
        for (label, v) in [("Clips", View::Clips), ("Highlights", View::Highlights), ("Settings", View::Settings)] {
            let on = self.view == v || (v == View::Clips && self.view == View::Edit);
            let tw = d.width(label, font(14.5, 600));
            let a = r(x, 12.0, tw + 28.0, 40.0);
            let c = if on || self.hot(&Do::Go(v)) { ink::TEXT } else { ink::SOFT };
            d.text(label, a, font(14.5, 600).center(), c);
            if on {
                d.fill(r(x + 14.0, TOP - 3.0, tw, 3.0), ink::AMBER);
            }
            self.hit(a, Do::Go(v));
            x += tw + 28.0;
        }

        let st = self.status;
        let rec = st.recording;
        let b = r(w - 122.0, 14.0, 102.0, 36.0);
        self.button(d, b, "", Do::Record, false);
        d.text(if rec { "Stop" } else { "Record" }, r(b.x + 34.0, b.y, 66.0, b.h), font(13.5, 600), ink::TEXT);
        d.dot(b.x + 20.0, 32.0, 4.5, ink::RED);
        let label = format!("Save last {}", short(self.cfg.seconds));
        let bw = d.width(&label, font(13.5, 600)) + 32.0;
        let x = w - 132.0 - bw;
        self.button(d, r(x, 14.0, bw, 36.0), &label, Do::SaveNow, st.state == State::Holding);
        self.tape(d, r(x - 236.0, 12.0, 220.0, 40.0));
    }

    /// The replay as a strip of tape: it fills from the right, newest last, until the bracket closes.
    fn tape(&mut self, d: &mut Draw, a: R) {
        let st = self.status;
        let want = self.cfg.hold_seconds().max(1) as f32;
        let full = st.held + 1.5 >= want;
        let (text, c) = match st.state {
            _ if st.recording => (format!("Recording {}", clock(st.held as u32)), ink::RED),
            State::Holding if st.matched => ("Recording the match".into(), ink::TEXT),
            State::Holding if full => (format!("Holding the last {}", clock(want as u32)), ink::TEXT),
            State::Holding => (format!("Filling, {} of {}", clock(st.held as u32), clock(want as u32)), ink::SOFT),
            State::Starting => ("Starting".into(), ink::SOFT),
            State::Waiting => ("Waiting for a game".into(), ink::SOFT),
            State::Paused => ("Paused. Click to resume".into(), ink::SOFT),
            State::Failed => ("Can't record. Retrying".into(), ink::RED),
            State::Gone => ("Recorder is off. Click to start".into(), ink::RED),
        };
        d.text(&text, r(a.x, a.y, a.w, 20.0), font(12.5, 500).right(), c);
        const N: usize = 44;
        let lit = match st.state {
            State::Holding if st.recording => N,
            State::Holding => ((st.held / want).min(1.0) * N as f32).ceil() as usize,
            _ => 0,
        };
        let gap = a.w / N as f32;
        for i in 0..N {
            let on = i >= N - lit;
            let c = if on { if st.recording { ink::RED } else { ink::AMBER } } else { ink::HOVER };
            d.fill(r(a.x + i as f32 * gap + gap - 2.5, a.y + 25.0, 2.5, 11.0), c);
        }
        let act = Do::Pause;
        if self.hot(&act) && st.state == State::Holding && !st.recording {
            let t = r(a.x, a.y, a.w, 20.0);
            d.fill(t, ink::BASE);
            d.text("Click to pause", t, font(12.5, 500).right(), ink::TEXT);
        }
        self.hit(a, act);
    }

    fn scroll_bar(&mut self, d: &mut Draw, a: R) {
        self.scroll = self.scroll.clamp(0.0, (self.content - a.h).max(0.0));
        if self.content > a.h {
            let k = a.h / self.content;
            let hot = self.hot(&Do::ScrollBar) || self.drag == Some(Do::ScrollBar);
            d.round(r(a.right() - 9.0, a.y + 4.0 + self.scroll * k, 5.0, (a.h * k - 8.0).max(24.0)), 2.5, if hot { ink::FAINT } else { ink::HOVER });
            self.hit(r(a.right() - 14.0, a.y, 14.0, a.h), Do::ScrollBar);
        }
    }

    fn clips_view(&mut self, d: &mut Draw, a: R) {
        // Games, down the left.
        let side = r(a.x, a.y, SIDE, a.h);
        d.fill(r(side.right() - 1.0, a.y, 1.0, a.h), ink::LINE);
        let mut games: Vec<(String, usize)> = Vec::new();
        for c in &self.clips {
            match games.iter_mut().find(|g| g.0 == c.game) {
                Some(g) => g.1 += 1,
                None => games.push((c.game.clone(), 1)),
            }
        }
        games.sort_by_key(|g| g.0.to_lowercase());
        let total = self.clips.len();
        let rows = std::iter::once((None, total)).chain(games.into_iter().map(|(g, n)| (Some(g), n)));
        let mut y = a.y + 14.0;
        for (g, n) in rows {
            if y + 34.0 > a.bottom() - 84.0 {
                break;
            }
            let row = r(12.0, y, SIDE - 24.0, 34.0);
            let act = Do::Game(g.clone());
            let on = self.game == g;
            if on || self.hot(&act) {
                d.round(row, 7.0, if on { ink::RAISED } else { ink::PANEL });
            }
            let c = if on { ink::TEXT } else { ink::SOFT };
            d.text(g.as_deref().unwrap_or("All clips"), r(row.x + 12.0, y, row.w - 56.0, 34.0), font(13.5, 600), c);
            d.text(&n.to_string(), r(row.x, y, row.w - 12.0, 34.0), font(12.5, 500).right(), ink::FAINT);
            self.hit(row, act);
            y += 36.0;
        }
        let used: u64 = self.clips.iter().map(|c| c.size).sum();
        d.text(&format!("{} used", megabytes(used)), r(24.0, a.bottom() - 78.0, SIDE - 40.0, 20.0), font(12.5, 500), ink::FAINT);
        self.button(d, r(12.0, a.bottom() - 50.0, SIDE - 24.0, 36.0), "Open folder", Do::OpenFolder, false);

        // Clips by day.
        let area = r(side.right(), a.y, a.w - SIDE, a.h);
        let list: Vec<Clip> = self.clips.iter().filter(|c| self.game.as_ref().is_none_or(|g| *g == c.game)).cloned().collect();
        if list.is_empty() {
            self.content = 0.0;
            if self.loaded {
                let mid = a.y + a.h / 2.0;
                let title = if total == 0 { "No clips yet" } else { "No clips from this game" };
                d.text(title, r(area.x, mid - 44.0, area.w, 34.0), font(23.0, 700).center(), ink::TEXT);
                let tip = format!("Play something, then press {} to keep the last {}.", self.cfg.hk_clip, short(self.cfg.seconds));
                d.text(&tip, r(area.x, mid - 6.0, area.w, 24.0), font(14.5, 400).center(), ink::SOFT);
            }
            return;
        }
        d.clip_begin(area);
        let pad = 24.0;
        let gap = 16.0;
        let inner = area.w - pad * 2.0;
        let cols = ((inner + gap) / (232.0 + gap)).floor().max(1.0);
        let cw = (inner - gap * (cols - 1.0)) / cols;
        let th = cw * 9.0 / 16.0;
        let ch = th + 58.0;
        let mut y = area.y + 18.0 - self.scroll;
        let mut i = 0;
        while i < list.len() {
            let day = day_name(&list[i].when);
            let n = list[i..].iter().take_while(|c| day_name(&c.when) == day).count();
            d.text(&day, r(area.x + pad, y, inner, 30.0), font(17.0, 700), ink::TEXT);
            y += 40.0;
            for (k, c) in list[i..i + n].iter().enumerate() {
                let col = (k as f32) % cols;
                let cell = r(area.x + pad + col * (cw + gap), y + (k as f32 / cols).floor() * (ch + 12.0), cw, ch);
                if cell.bottom() > area.y && cell.y < area.bottom() {
                    self.card(d, cell, th, c, area);
                }
            }
            y += (n as f32 / cols).ceil() * (ch + 12.0) + 14.0;
            i += n;
        }
        self.content = y + self.scroll - area.y;
        self.scroll_bar(d, area);
        d.clip_end();
    }

    fn card(&mut self, d: &mut Draw, a: R, th: f32, c: &Clip, area: R) {
        let act = Do::OpenClip(c.path.clone());
        let hot = self.hot(&act);
        let pic = r(a.x, a.y, a.w, th);
        d.fill(pic, ink::PANEL);
        match self.thumbs.get(&c.path) {
            Some(Some(b)) => d.image(b, pic),
            Some(None) => d.text("No preview", pic, font(12.5, 500).center(), ink::FAINT),
            None => {
                if self.asked.insert(c.path.clone()) {
                    let _ = self.thumb_tx.send(c.path.clone());
                }
            }
        }
        let t = clock(c.secs.round() as u32);
        let tw = d.width(&t, font(12.0, 600)) + 14.0;
        let tag = r(pic.right() - tw - 8.0, pic.bottom() - 30.0, tw, 22.0);
        d.round_a(tag, 5.0, 0x0a0a0b, 0.82);
        d.text(&t, tag, font(12.0, 600).center(), ink::TEXT);
        if hot {
            d.outline(pic, 0.0, ink::AMBER, 2.0);
        }
        d.text(&title(c), r(a.x, a.y + th + 8.0, a.w, 22.0), font(14.0, 600), ink::TEXT);
        let time = format!("{:02}:{:02}", c.when.wHour, c.when.wMinute);
        let info = format!("{}, {}", if self.game.is_some() { &time } else { &c.game }, megabytes(c.size));
        d.text(&info, r(a.x, a.y + th + 29.0, a.w, 20.0), font(12.5, 400), ink::FAINT);
        let top = a.y.max(area.y);
        self.hit(r(a.x, top, a.w, a.bottom().min(area.bottom()) - top), act);
    }

    fn screen_rect(&self) -> R {
        let (w, ht) = self.size();
        r(20.0, TOP + 16.0, w - PANEL - 40.0, ht - TOP - 16.0 - 172.0)
    }

    fn strip_rect(&self) -> R {
        let (w, ht) = self.size();
        r(34.0, ht - 96.0, w - PANEL - 68.0, 60.0)
    }

    fn edit_view(&mut self, d: &mut Draw, a: R) {
        let Some(e) = self.edit.take() else { return };
        let screen = self.screen_rect();
        d.fill(screen, ink::DEEP);
        if !e.ready {
            d.text("Opening", screen, font(13.5, 500).center(), ink::FAINT);
        }

        // Transport.
        let y = screen.bottom() + 12.0;
        let play = r(20.0, y, 44.0, 40.0);
        let hot = self.hot(&Do::Play);
        d.round(play, 7.0, if hot { ink::HOVER } else { ink::RAISED });
        let (cx, cy) = (play.x + 22.0, play.y + 20.0);
        if e.player.as_ref().is_some_and(|p| p.playing()) {
            d.fill(r(cx - 6.0, cy - 7.0, 4.0, 14.0), ink::TEXT);
            d.fill(r(cx + 2.0, cy - 7.0, 4.0, 14.0), ink::TEXT);
        } else {
            d.triangle([(cx - 5.0, cy - 8.0), (cx + 8.0, cy), (cx - 5.0, cy + 8.0)], ink::TEXT);
        }
        self.hit(play, Do::Play);
        self.button(d, r(72.0, y, 74.0, 40.0), if e.muted { "Unmute" } else { "Mute" }, Do::Mute, false);
        d.text(&tenths(e.at), r(160.0, y, 80.0, 40.0), font(15.0, 600), ink::TEXT);
        let kept = e.end - e.start;
        let trimmed = is_trimmed(&e);
        let right = r(screen.x, y, screen.w, 40.0);
        if trimmed {
            self.button(d, r(right.right() - 92.0, y, 92.0, 40.0), "Undo trim", Do::ResetTrim, false);
            d.text(&format!("Keeping {} of {}", tenths(kept), tenths(e.clip.secs)), r(240.0, y, (right.right() - 104.0 - 240.0).max(0.0), 40.0), font(13.5, 500).right(), ink::AMBER);
        } else {
            d.text("Drag the ends to trim", right, font(13.5, 400).right(), ink::FAINT);
        }

        // Timeline.
        let s = self.strip_rect();
        d.fill(s, ink::PANEL);
        let n = e.film.len().max(1) as f32;
        for (i, b) in e.film.iter().enumerate() {
            if let Some(b) = b {
                d.image(b, r(s.x + s.w / n * i as f32, s.y, s.w / n, s.h));
            }
        }
        let px = |t: f64| s.x + (t / e.clip.secs.max(0.01)) as f32 * s.w;
        let (x0, x1) = (px(e.start), px(e.end));
        d.fill_a(r(s.x, s.y, x0 - s.x, s.h), ink::BASE, 0.78);
        d.fill_a(r(x1, s.y, s.right() - x1, s.h), ink::BASE, 0.78);
        d.fill(r(x0, s.y - 3.0, x1 - x0, 3.0), ink::AMBER);
        d.fill(r(x0, s.bottom(), x1 - x0, 3.0), ink::AMBER);
        self.hit(r(s.x - 14.0, s.y - 8.0, s.w + 28.0, s.h + 16.0), Do::Seek);
        for (x, left, act) in [(x0, true, Do::DragIn), (x1, false, Do::DragOut)] {
            let on = self.hot(&act) || self.drag.as_ref() == Some(&act);
            let b = r(if left { x - 12.0 } else { x }, s.y - 3.0, 12.0, s.h + 6.0);
            d.round(b, 3.0, if on { ink::AMBER_HI } else { ink::AMBER });
            d.fill(r(b.x + 5.0, b.y + 24.0, 2.0, b.h - 48.0), ink::ON_AMBER);
            self.hit(b.pad(-5.0, -5.0), act);
        }
        let p = px(e.at).clamp(s.x, s.right());
        d.fill(r(p - 1.0, s.y - 8.0, 2.0, s.h + 16.0), ink::TEXT);

        // What to do with it.
        let panel = r(a.w - PANEL, a.y, PANEL, a.h);
        d.fill(panel, ink::PANEL);
        d.fill(r(panel.x, a.y, 1.0, a.h), ink::LINE);
        let (x, w) = (panel.x + 20.0, PANEL - 40.0);
        let mut y = a.y + 20.0;
        let name = r(x - 8.0, y - 4.0, w + 16.0, 34.0);
        if let Some(t) = &e.rename {
            d.round(name, 6.0, ink::DEEP);
            d.outline(name, 6.0, ink::AMBER, 1.5);
            let tw = d.width(t, font(16.0, 600));
            let shift = (tw - w + 4.0).max(0.0);
            d.clip_begin(name.pad(6.0, 2.0));
            d.text(t, r(x - shift, y, tw + 40.0, 26.0), font(16.0, 600), ink::TEXT);
            d.fill(r(x - shift + tw + 1.0, y + 4.0, 1.5, 18.0), ink::AMBER);
            d.clip_end();
        } else {
            if self.hot(&Do::Rename) {
                d.round(name, 6.0, ink::RAISED);
            }
            d.text(&title(&e.clip), r(x, y, w, 26.0), font(16.0, 700), ink::TEXT);
        }
        self.hit(name, Do::Rename);
        y += 34.0;
        let when = &e.clip.when;
        d.text(&format!("{}, {}", e.clip.game, day_name(when)), r(x, y, w, 20.0), font(13.0, 400), ink::SOFT);
        y += 20.0;
        d.text(&format!("{}, {}", clock(e.clip.secs.round() as u32), megabytes(e.clip.size)), r(x, y, w, 20.0), font(13.0, 400), ink::SOFT);
        y += 40.0;

        d.text("Size to share", r(x, y, w, 20.0), font(13.5, 600), ink::TEXT);
        y += 28.0;
        let sizes = [(0, "Full"), (10, "10 MB"), (25, "25 MB"), (50, "50 MB")].map(|(m, l)| (l.to_string(), Do::Size(m), e.limit == m));
        self.segments(d, r(x, y, w, 34.0), &sizes);
        y += 44.0;
        let full = (e.clip.size as f64 * kept / e.clip.secs.max(0.1)) as u64;
        let says = match e.limit {
            0 => format!("About {}, at original quality.", megabytes(full)),
            m if full <= m * 1_000_000 => format!("Already fits: about {}, untouched.", megabytes(full)),
            m => format!("Re-encoded to fit in {m} MB."),
        };
        d.text(&says, r(x, y, w, 20.0), font(12.5, 400), ink::FAINT);
        y += 34.0;
        if let Some(p) = &self.job {
            let k = p.load(Relaxed).min(1000) as f32 / 1000.0;
            let b = r(x, y, w, 42.0);
            d.round(b, 7.0, ink::RAISED);
            d.clip_begin(r(b.x, b.y, b.w * k, b.h));
            d.round(b, 7.0, 0x7a5a1e);
            d.clip_end();
            d.text(&format!("Working, {:.0}%", k * 100.0), b, font(13.5, 600).center(), ink::TEXT);
        } else {
            self.button(d, r(x, y, w, 42.0), "Copy clip", Do::Copy, true);
        }
        y += 50.0;
        if trimmed {
            self.button(d, r(x, y, w, 38.0), "Save trim as new clip", Do::SaveTrim, false);
            y += 46.0;
        }
        if let Some((t, bad)) = &self.note {
            d.para(t, r(x, y + 2.0, w, 60.0), font(13.0, 500), if *bad { ink::RED } else { ink::AMBER });
        }
        let by = a.bottom() - 54.0;
        self.button(d, r(x, by, w / 2.0 - 4.0, 36.0), "Show file", Do::Show, false);
        self.button(d, r(x + w / 2.0 + 4.0, by, w / 2.0 - 4.0, 36.0), "Delete", Do::Delete, false);
        self.edit = Some(e);
    }

    fn segments(&mut self, d: &mut Draw, a: R, items: &[(String, Do, bool)]) {
        d.round(a, 7.0, ink::DEEP);
        let w = a.w / items.len() as f32;
        for (i, (label, act, on)) in items.iter().enumerate() {
            let c = r(a.x + w * i as f32, a.y, w, a.h);
            if *on {
                d.round(c.pad(3.0, 3.0), 5.0, ink::HOVER);
            }
            let fg = if *on || self.hot(act) { ink::TEXT } else { ink::SOFT };
            d.text(label, c, font(13.0, if *on { 600 } else { 500 }).center(), fg);
            self.hit(c, act.clone());
        }
    }

    fn toggle(&mut self, d: &mut Draw, right: f32, y: f32, on: bool, act: Do) {
        let a = r(right - 44.0, y, 44.0, 24.0);
        let hot = self.hot(&act);
        d.round(a, 12.0, if on { if hot { ink::AMBER_HI } else { ink::AMBER } } else if hot { ink::FAINT } else { ink::HOVER });
        d.dot(if on { a.right() - 12.0 } else { a.x + 12.0 }, y + 12.0, 8.0, if on { ink::ON_AMBER } else { ink::TEXT });
        self.hit(a.pad(-6.0, -6.0), act);
    }

    fn stepper(&mut self, d: &mut Draw, a: R, secs: u32, make: impl Fn(u32) -> Do, big: bool) {
        for (x, up) in [(a.x, false), (a.right() - a.h, true)] {
            let act = make(step(secs, up));
            let b = r(x, a.y, a.h, a.h);
            d.round(b, 7.0, if self.hot(&act) { ink::HOVER } else { ink::RAISED });
            let (cx, cy) = (b.x + a.h / 2.0, b.y + a.h / 2.0);
            d.fill(r(cx - 6.0, cy - 1.0, 12.0, 2.0), ink::TEXT);
            if up {
                d.fill(r(cx - 1.0, cy - 6.0, 2.0, 12.0), ink::TEXT);
            }
            self.hit(b, act);
        }
        d.text(&clock(secs), a, font(if big { 34.0 } else { 16.0 }, 700).center(), ink::TEXT);
    }

    fn highlights_view(&mut self, d: &mut Draw, a: R) {
        d.clip_begin(a);
        let w = 700.0f32.min(a.w - 64.0);
        let x = a.x + (a.w - w) / 2.0;
        let right = x + w;
        let mut y = a.y + 28.0 - self.scroll;
        d.text("Whole matches", r(x, y, w, 30.0), font(20.0, 700), ink::TEXT);
        let gb = self.cfg.mbps as f32 * 0.45;
        let about = format!("Starts and ends with the game. Up to {gb:.0} GB an hour. {}", match self.cfg.matches {
            0 | matches::ALL => "",
            _ => "Older ones are deleted, unless you rename them.",
        });
        d.text(&about, r(x, y + 32.0, w, 20.0), font(13.5, 400), ink::SOFT);
        y += 66.0;
        d.round(r(x, y, w, 62.0), 10.0, ink::PANEL);
        d.text("Matches to keep", r(x + 20.0, y + 14.0, 260.0, 34.0), font(14.0, 600), ink::TEXT);
        let items: Vec<_> = [("Off", 0), ("3", 3), ("10", 10), ("All", matches::ALL)].map(|(l, n)| (l.to_string(), Do::Matches(n), self.cfg.matches == n)).into();
        self.segments(d, r(right - 320.0, y + 14.0, 300.0, 34.0), &items);
        y += 92.0;
        d.text("Clips that save themselves", r(x, y, w, 30.0), font(20.0, 700), ink::TEXT);
        y += 34.0;
        d.text("Plays close together become one clip, from before the first to after the last.", r(x, y, w, 20.0), font(13.5, 400), ink::SOFT);
        y += 40.0;
        for (i, game) in GAMES.into_iter().enumerate() {
            let rule = self.cfg.rules[i].clone();
            let ht = if rule.on { 262.0 } else { 72.0 };
            let card = r(x, y, w, ht);
            d.round(card, 10.0, ink::PANEL);
            let (lx, rx) = (x + 20.0, right - 20.0);
            d.text(game.name(), r(lx, y + 13.0, w * 0.6, 24.0), font(16.0, 700), ink::TEXT);
            let failed = self.note.clone().filter(|_| self.failed == Some(game) && !rule.on);
            let about = match (game, failed) {
                (_, Some((e, _))) => (e, ink::RED),
                (Game::League, _) => ("Works on its own while a match is running.".to_string(), ink::SOFT),
                (Game::Dota, _) if rule.on => ("Now add -gamestateintegration to its launch options in Steam.".to_string(), ink::SOFT),
                (_, _) if rule.on => ("Set up. If the game is open, restart it once.".to_string(), ink::SOFT),
                (Game::RocketLeague, _) => ("Switches on the game's own Stats API.".to_string(), ink::SOFT),
                (_, _) => ("Adds a small FastClip file to the game's settings folder.".to_string(), ink::SOFT),
            };
            d.text(&about.0, r(lx, y + 37.0, w - 110.0, 20.0), font(13.0, 400), about.1);
            self.toggle(d, rx, y + 24.0, rule.on, Do::Rule(i, Rule { on: !rule.on, ..rule.clone() }));
            if rule.on {
                let mut cy = y + 78.0;
                d.text("Record", r(lx, cy, 200.0, 34.0), font(14.0, 600), ink::TEXT);
                let events = game.events();
                for (k, (kind, label)) in events.iter().enumerate() {
                    let (on, next) = (rule.has(*kind), rule.flip(*kind));
                    let b = r(rx - (events.len() - k) as f32 * 102.0 + 6.0, cy, 96.0, 34.0);
                    let act = Do::Rule(i, next);
                    d.round(b, 7.0, if on { ink::AMBER } else if self.hot(&act) { ink::HOVER } else { ink::RAISED });
                    d.text(label, b, font(13.0, 600).center(), if on { ink::ON_AMBER } else { ink::SOFT });
                    self.hit(b, act);
                }
                cy += 46.0;
                let fewest = format!("Fewest {} worth a clip", events[0].1.to_lowercase());
                d.text(&fewest, r(lx, cy, 260.0, 34.0), font(14.0, 600), ink::TEXT);
                let items: Vec<_> = (1..=5).map(|n| (n.to_string(), Do::Rule(i, Rule { least: n, ..rule.clone() }), rule.least == n)).collect();
                self.segments(d, r(rx - 300.0, cy, 300.0, 34.0), &items);
                cy += 46.0;
                d.text("Start before the first", r(lx, cy, 260.0, 34.0), font(14.0, 600), ink::TEXT);
                let base = rule.clone();
                self.stepper(d, r(rx - 170.0, cy, 170.0, 34.0), rule.before, |s| Do::Rule(i, Rule { before: s.min(120), ..base.clone() }), false);
                cy += 42.0;
                d.text("Keep going after the last", r(lx, cy, 260.0, 34.0), font(14.0, 600), ink::TEXT);
                self.stepper(d, r(rx - 170.0, cy, 170.0, 34.0), rule.after, |s| Do::Rule(i, Rule { after: s.min(120), ..base.clone() }), false);
            }
            y += ht + 12.0;
        }
        d.text("Everything else", r(x, y + 12.0, w, 26.0), font(17.0, 700), ink::TEXT);
        let tip = format!("Not automatic. Press {} right after a moment to save it, in any game or app, such as Discord.", self.cfg.hk_clip);
        d.text(&tip, r(x, y + 40.0, w, 20.0), font(13.0, 400), ink::SOFT);
        y += 74.0;
        let found = self.found.get_or_insert_with(|| {
            let mut v: Vec<String> = games::installed().into_iter().map(|g| g.name).filter(|n| GAMES.iter().all(|g| g.name() != n)).collect();
            v.sort_by_key(|n| n.to_lowercase());
            v.dedup();
            v
        });
        if !found.is_empty() {
            let rows = found.len().div_ceil(2) as f32;
            let card = r(x, y, w, 50.0 + rows * 26.0);
            d.outline(card, 10.0, ink::LINE, 1.0);
            d.text("Games found on this PC", r(x + 20.0, y + 12.0, w - 40.0, 20.0), font(13.0, 600), ink::SOFT);
            for (i, name) in found.iter().enumerate() {
                let (col, row) = ((i % 2) as f32, (i / 2) as f32);
                d.text(name, r(x + 20.0 + col * w / 2.0, y + 38.0 + row * 26.0, w / 2.0 - 36.0, 22.0), font(14.0, 500), ink::TEXT);
            }
            y += card.h + 24.0;
        }
        self.content = y + self.scroll - a.y;
        self.scroll_bar(d, a);
        d.clip_end();
    }

    fn settings_view(&mut self, d: &mut Draw, a: R) {
        d.clip_begin(a);
        let w = 700.0f32.min(a.w - 64.0);
        let x = a.x + (a.w - w) / 2.0;
        let right = x + w;
        let mut y = a.y + 28.0 - self.scroll;
        let c = self.cfg.clone();

        // How far back: the one setting that matters, so it gets the room.
        d.text("How far back should FastClip remember?", r(x, y, w, 30.0), font(20.0, 700), ink::TEXT);
        y += 44.0;
        self.stepper(d, r(x, y, 232.0, 52.0), c.seconds, Do::Length, true);
        let presets = [15, 30, 60, 120, 300, 600, 1800, 3600];
        let (px, pw) = (x + 256.0, (w - 256.0 - 24.0) / 4.0);
        for (i, s) in presets.into_iter().enumerate() {
            let b = r(px + (i % 4) as f32 * (pw + 8.0), y - 6.0 + (i / 4) as f32 * 36.0, pw, 30.0);
            let act = Do::Length(s);
            let on = c.seconds == s;
            d.round(b, 6.0, if on { ink::AMBER } else if self.hot(&act) { ink::HOVER } else { ink::RAISED });
            d.text(&short(s), b, font(13.0, 600).center(), if on { ink::ON_AMBER } else { ink::TEXT });
            self.hit(b, act);
        }
        y += 72.0;
        let mb = c.hold_seconds() as u64 * (c.mbps as u64 * 1000 + 192) * 125;
        let place = if c.in_memory { "of memory" } else { "of disk space, in a temporary file" };
        d.text(&format!("Uses about {} {place}.", megabytes(mb)), r(x, y, w, 20.0), font(13.0, 400), ink::SOFT);
        y += 40.0;

        let row = |d: &mut Draw, y: &mut f32, name: &str, about: &str| -> f32 {
            d.fill(r(x, *y, w, 1.0), ink::LINE);
            let ht = if about.is_empty() { 58.0 } else { 70.0 };
            let at = *y;
            if about.is_empty() {
                d.text(name, r(x, at, w * 0.5, ht), font(14.5, 600), ink::TEXT);
            } else {
                d.text(name, r(x, at + 13.0, w * 0.6, 22.0), font(14.5, 600), ink::TEXT);
                d.text(about, r(x, at + 35.0, w - 190.0, 20.0), font(13.0, 400), ink::SOFT);
            }
            *y += ht;
            at + (ht - 34.0) / 2.0
        };
        let heading = |d: &mut Draw, y: &mut f32, t: &str| {
            *y += 26.0;
            d.text(t, r(x, *y, w, 26.0), font(16.0, 700), ink::TEXT);
            *y += 36.0;
        };

        heading(d, &mut y, "Shortcuts");
        let (t, quick) = (self.status.taken, c.quick_seconds);
        for (i, (k, name, about, set)) in [
            (Key::Clip, "Save a clip", format!("Keeps the last {}.", short(c.seconds)), &c.hk_clip),
            (Key::Quick, "Save a short clip", format!("Keeps the last {}.", short(quick)), &c.hk_quick),
            (Key::Record, "Record", "Starts recording, and stops it again.".to_string(), &c.hk_record),
        ]
        .into_iter()
        .enumerate()
        {
            let taken = t >> i & 1 == 1;
            let about = if taken { "Another program is using this one. Pick a different key.".to_string() } else { about };
            let cy = row(d, &mut y, name, &about);
            let b = r(right - 150.0, cy, 150.0, 34.0);
            let on = self.listening == Some(k);
            d.round(b, 7.0, if self.hot(&Do::Listen(k)) { ink::HOVER } else { ink::RAISED });
            if on || taken {
                d.outline(b, 7.0, if on { ink::AMBER } else { ink::RED }, 1.5);
            }
            d.text(if on { "Press a key" } else { set }, b, font(13.5, 600).center(), if on { ink::AMBER } else { ink::TEXT });
            self.hit(b, Do::Listen(k));
        }
        let cy = row(d, &mut y, "Short clip length", "");
        self.stepper(d, r(right - 150.0, cy, 150.0, 34.0), quick, Do::QuickLength, false);

        heading(d, &mut y, "Picture");
        let seg = |v: &[(&str, Do, bool)]| -> Vec<(String, Do, bool)> { v.iter().map(|(l, a, o)| (l.to_string(), a.clone(), *o)).collect() };
        let cy = row(d, &mut y, "Resolution", "");
        self.segments(d, r(right - 340.0, cy, 340.0, 34.0), &seg(&[("720p", Do::Height(720), c.height == 720), ("1080p", Do::Height(1080), c.height == 1080), ("1440p", Do::Height(1440), c.height == 1440), ("Native", Do::Height(0), c.height == 0)]));
        let cy = row(d, &mut y, "Frames per second", "");
        self.segments(d, r(right - 240.0, cy, 240.0, 34.0), &seg(&[("30", Do::Fps(30), c.fps == 30), ("60", Do::Fps(60), c.fps == 60), ("120", Do::Fps(120), c.fps == 120)]));
        let cy = row(d, &mut y, "Quality", "");
        self.segments(d, r(right - 340.0, cy, 340.0, 34.0), &seg(&[("8 Mbps", Do::Mbps(8), c.mbps == 8), ("16 Mbps", Do::Mbps(16), c.mbps == 16), ("30 Mbps", Do::Mbps(30), c.mbps == 30), ("50 Mbps", Do::Mbps(50), c.mbps == 50)]));
        if self.displays > 1 {
            let cy = row(d, &mut y, "Screen", "");
            let n = self.displays.min(4);
            let items: Vec<_> = (0..n as u32).map(|i| (if i == 0 { "Main".into() } else { (i + 1).to_string() }, Do::Display(i), c.display == i)).collect();
            self.segments(d, r(right - 70.0 * n as f32, cy, 70.0 * n as f32, 34.0), &items);
        }

        heading(d, &mut y, "Sound");
        let cy = row(d, &mut y, "Record my microphone", "Mixed in with the game.");
        self.toggle(d, right, cy + 5.0, c.mic, Do::Mic);
        let cy = row(d, &mut y, "Play a sound when a clip is saved", "");
        self.toggle(d, right, cy + 5.0, c.chime, Do::Chime);

        heading(d, &mut y, "Running");
        let cy = row(d, &mut y, "Start with Windows", "Sits in the tray, ready before you play.");
        self.toggle(d, right, cy + 5.0, self.autostart, Do::Autostart);
        let cy = row(d, &mut y, "Only while a game is in front", "Rests the rest of the time, so your desktop isn't recorded.");
        self.toggle(d, right, cy + 5.0, c.games_only, Do::GamesOnly);
        let cy = row(d, &mut y, "Keep the replay in", "Disk keeps memory use tiny however far back you go.");
        self.segments(d, r(right - 170.0, cy, 170.0, 34.0), &seg(&[("Disk", Do::InMemory(false), !c.in_memory), ("Memory", Do::InMemory(true), c.in_memory)]));
        let cy = row(d, &mut y, "Clips folder", &c.folder.display().to_string());
        self.button(d, r(right - 110.0, cy, 110.0, 34.0), "Change", Do::Folder, false);
        d.fill(r(x, y, w, 1.0), ink::LINE);
        y += 18.0;
        let engine = self.engine.replace('\n', "   ");
        d.text(&engine, r(x, y, w, 20.0), font(12.5, 400), ink::FAINT);
        y += 44.0;
        self.content = y + self.scroll - a.y;
        self.scroll_bar(d, a);
        d.clip_end();
    }

    // ---- behaviour ----

    fn go(&mut self, v: View) {
        self.listen(None);
        self.edit = None;
        self.note = None;
        self.view = v;
        self.scroll = 0.0;
        self.place_screen();
        unsafe {
            let _ = KillTimer(Some(self.hwnd), 2);
        }
    }

    fn listen(&mut self, k: Option<Key>) {
        if self.listening != k {
            self.listening = k;
            recorder::tell(recorder::HUSH, k.is_some() as usize);
        }
    }

    /// The picture is a child window, so it has to be moved along with the layout.
    fn place_screen(&self) {
        let a = self.screen_rect();
        let s = |v: f32| (v * self.scale).round() as i32;
        let show = self.view == View::Edit && self.edit.as_ref().is_some_and(|e| e.ready);
        unsafe {
            let _ = SetWindowPos(self.screen, None, s(a.x), s(a.y), s(a.w).max(1), s(a.h).max(1), SWP_NOZORDER | SWP_NOACTIVATE);
            let _ = ShowWindow(self.screen, if show { SW_SHOWNA } else { SW_HIDE });
        }
        if let Some(p) = self.edit.as_ref().and_then(|e| e.player.as_ref()) {
            p.refit(s(a.w).max(1), s(a.h).max(1));
        }
    }

    fn open_clip(&mut self, path: &Path) {
        let Some(clip) = self.clips.iter().find(|c| c.path == path).cloned() else { return };
        self.view = View::Edit;
        self.note = None;
        let player = match Player::open(self.hwnd, self.screen, path) {
            Ok(p) => Some(p),
            Err(e) => {
                self.note = Some((format!("Can't play this here: {}", e.message()), true));
                None
            }
        };
        const FRAMES: usize = 10;
        let (post, p, secs) = (self.post(), clip.path.clone(), clip.secs);
        std::thread::spawn(move || {
            media::start_worker();
            let r = media::film_strip(&p, secs, FRAMES, 120, |i, pic| {
                post.send(News::Film(p.clone(), i, pic));
                true
            });
            if let Err(e) = r {
                util::log(&format!("no film strip: {e}"));
            }
        });
        self.edit = Some(Edit { end: clip.secs, clip, player, start: 0.0, at: 0.0, film: vec![None; FRAMES], limit: 10, rename: None, muted: false, ready: false });
        self.place_screen();
        unsafe {
            SetTimer(Some(self.hwnd), 2, 33, None);
        }
    }

    fn job(&mut self, f: impl FnOnce(&AtomicU32) -> std::result::Result<String, String> + Send + 'static) {
        if self.job.is_some() {
            return;
        }
        let p = Arc::new(AtomicU32::new(0));
        self.job = Some(p.clone());
        self.note = None;
        let post = self.post();
        std::thread::spawn(move || {
            media::start_worker();
            post.send(News::Job(f(&p)));
        });
    }

    fn copy(&mut self) {
        let Some(e) = &self.edit else { return };
        let (src, from, to, trimmed) = (e.clip.path.clone(), e.start, e.end, is_trimmed(e));
        let limit = e.limit * 1_000_000;
        let est = e.clip.size as f64 * (to - from) / e.clip.secs.max(0.1);
        let name = e.clip.name.clone();
        self.job(move |progress| {
            let say = |e: &dyn std::fmt::Display| e.to_string();
            let fits = |p: &Path| limit == 0 || p.metadata().is_ok_and(|m| m.len() <= limit);
            let mut out = src.clone();
            if trimmed || !fits(&src) {
                std::fs::create_dir_all(share_dir()).map_err(|e| say(&e))?;
                out = share_dir().join(format!("{name}.mp4"));
                // Cutting costs no quality, so only re-encode when that isn't small enough.
                let cut = trimmed && (limit == 0 || est <= limit as f64 * 1.1);
                if !(cut && mp4::trim(&src, &out, from, to).is_ok() && fits(&out)) {
                    if limit == 0 {
                        return Err("Couldn't trim this file.".into());
                    }
                    media::shrink(&src, &out, from, to, limit, progress).map_err(|e| e.message())?;
                }
            }
            media::copy_file(&out).map_err(|e| e.message())?;
            Ok(format!("Copied, {}. Paste it into a chat.", megabytes(out.metadata().map_or(0, |m| m.len()))))
        });
    }

    fn save_trim(&mut self) {
        let Some(e) = &self.edit else { return };
        let (src, from, to) = (e.clip.path.clone(), e.start, e.end);
        self.job(move |_| {
            let stem = src.file_stem().unwrap_or_default().to_string_lossy().into_owned();
            let out = (1..)
                .map(|n| src.with_file_name(if n == 1 { format!("{stem} cut.mp4") } else { format!("{stem} cut {n}.mp4") }))
                .find(|p| !p.exists())
                .unwrap();
            mp4::trim(&src, &out, from, to).map_err(|e| e.to_string())?;
            Ok("Saved as a new clip. The original is unchanged.".into())
        });
    }

    fn finish_rename(&mut self, keep: bool) {
        let Some(e) = &mut self.edit else { return };
        let Some(t) = e.rename.take() else { return };
        let t: String = t.chars().filter(|c| !"<>:\"/\\|?*".contains(*c)).collect();
        let t = t.trim().trim_end_matches('.').to_string();
        if !keep || t.is_empty() || t == e.clip.name {
            return;
        }
        let to = e.clip.path.with_file_name(format!("{t}.mp4"));
        if to.exists() {
            self.note = Some(("There's already a clip with that name.".into(), true));
            return;
        }
        // Windows won't rename a file that is being played.
        let at = e.at;
        e.player = None;
        match std::fs::rename(&e.clip.path, &to) {
            Ok(()) => {
                for c in self.clips.iter_mut().filter(|c| c.path == e.clip.path) {
                    c.path = to.clone();
                    c.name = t.clone();
                }
                e.clip.path = to;
                e.clip.name = t;
            }
            Err(err) => self.note = Some((format!("Couldn't rename it: {err}"), true)),
        }
        e.player = Player::open(self.hwnd, self.screen, &e.clip.path).ok();
        if let Some(p) = &e.player {
            p.seek(at, true);
            p.set_volume(if e.muted { 0.0 } else { 1.0 });
        }
    }

    fn act(&mut self, what: Do) {
        if !matches!(what, Do::Rename) {
            self.finish_rename(true);
        }
        if !matches!(what, Do::Listen(_)) {
            self.listen(None);
        }
        let set = |u: &mut Ui, f: &dyn Fn(&mut Config)| {
            f(&mut u.cfg);
            u.save_cfg();
        };
        match what {
            Do::Go(v) => self.go(v),
            Do::SaveNow => recorder::tell(recorder::CLIP, self.cfg.seconds as usize),
            Do::Record => recorder::tell(recorder::RECORD, 0),
            Do::Pause if self.status.state == State::Gone => recorder::ensure_running(),
            Do::Pause => recorder::tell(recorder::PAUSE, 0),
            Do::Game(g) => {
                self.game = g;
                self.scroll = 0.0;
            }
            Do::OpenFolder => media::open_folder(&self.cfg.folder),
            Do::OpenClip(p) => self.open_clip(&p),
            Do::Play => {
                if let Some(Edit { player: Some(p), start, end, .. }) = &self.edit {
                    if p.playing() {
                        p.pause();
                    } else {
                        if p.time() < *start - 0.05 || p.time() >= *end - 0.1 {
                            p.seek(*start, true);
                        }
                        p.play();
                    }
                }
            }
            Do::Mute => {
                if let Some(e) = &mut self.edit {
                    e.muted = !e.muted;
                    if let Some(p) = &e.player {
                        p.set_volume(if e.muted { 0.0 } else { 1.0 });
                    }
                }
            }
            Do::ResetTrim => {
                if let Some(e) = &mut self.edit {
                    (e.start, e.end) = (0.0, e.clip.secs);
                }
            }
            Do::Rename => {
                if let Some(e) = &mut self.edit {
                    if e.rename.is_none() {
                        let t = title(&e.clip);
                        e.rename = Some(if t.starts_with("Clip at ") { String::new() } else { t });
                    }
                }
            }
            Do::Size(m) => {
                if let Some(e) = &mut self.edit {
                    e.limit = m;
                }
                self.note = None;
            }
            Do::Copy => self.copy(),
            Do::SaveTrim => self.save_trim(),
            Do::Show => {
                if let Some(e) = &self.edit {
                    media::show_in_folder(&e.clip.path);
                }
            }
            Do::Delete => {
                if self.job.is_some() {
                    self.note = Some(("Wait for the copy to finish first.".into(), true));
                } else if let Some(mut e) = self.edit.take() {
                    e.player = None;
                    if media::recycle(&e.clip.path) {
                        self.clips.retain(|c| c.path != e.clip.path);
                        self.go(View::Clips);
                    } else {
                        let p = e.clip.path.clone();
                        self.open_clip(&p);
                        self.note = Some(("Couldn't delete it. Another program may have it open.".into(), true));
                    }
                }
            }
            Do::Length(s) => set(self, &|c| c.seconds = s),
            Do::QuickLength(s) => set(self, &|c| c.quick_seconds = s),
            Do::Height(v) => set(self, &|c| c.height = v),
            Do::Fps(v) => set(self, &|c| c.fps = v),
            Do::Mbps(v) => set(self, &|c| c.mbps = v),
            Do::Display(v) => set(self, &|c| c.display = v),
            Do::Mic => set(self, &|c| c.mic = !c.mic),
            Do::Chime => set(self, &|c| c.chime = !c.chime),
            Do::GamesOnly => set(self, &|c| c.games_only = !c.games_only),
            Do::Matches(v) => set(self, &|c| c.matches = v),
            Do::InMemory(v) => set(self, &|c| c.in_memory = v),
            Do::Autostart => {
                if util::set_start_with_windows(!self.autostart).is_ok() {
                    self.autostart = !self.autostart;
                }
            }
            Do::Rule(i, rule) => {
                self.note = None;
                self.failed = None;
                if rule.on != self.cfg.rules[i].on {
                    if let Err(e) = feeds::connect(GAMES[i], rule.on) {
                        self.note = Some((e, true));
                        self.failed = Some(GAMES[i]);
                        return;
                    }
                }
                set(self, &|c| c.rules[i] = rule.clone());
            }
            Do::Listen(k) => self.listen(if self.listening == Some(k) { None } else { Some(k) }),
            Do::Folder | Do::Seek | Do::DragIn | Do::DragOut | Do::ScrollBar => {}
        }
    }

    fn drag_to(&mut self, x: f32, y: f32) {
        if self.drag == Some(Do::ScrollBar) {
            let view = self.size().1 - TOP;
            self.scroll = ((y - TOP) / view * self.content - view / 2.0).clamp(0.0, (self.content - view).max(0.0));
            return;
        }
        let s = self.strip_rect();
        let Some(e) = &mut self.edit else { return };
        let t = ((x - s.x) / s.w).clamp(0.0, 1.0) as f64 * e.clip.secs;
        const LEAST: f64 = 0.5;
        let t = match self.drag {
            Some(Do::DragIn) => {
                e.start = t.min(e.end - LEAST).max(0.0);
                e.start
            }
            Some(Do::DragOut) => {
                e.end = t.max(e.start + LEAST).min(e.clip.secs);
                e.end
            }
            Some(Do::Seek) => t,
            _ => return,
        };
        e.at = t;
        if let Some(p) = &e.player {
            p.pause();
            p.seek(t, true);
        }
    }

    fn mouse_down(&mut self, x: f32, y: f32) {
        let what = self.hits.iter().rev().find(|(a, _)| a.has(x, y)).map(|(_, w)| w.clone());
        match what {
            Some(w @ (Do::Seek | Do::DragIn | Do::DragOut | Do::ScrollBar)) => {
                self.finish_rename(true);
                self.drag = Some(w.clone());
                unsafe {
                    SetCapture(self.hwnd);
                }
                if matches!(w, Do::Seek | Do::ScrollBar) {
                    self.drag_to(x, y);
                }
            }
            Some(w) => self.act(w),
            None => {
                self.finish_rename(true);
                self.listen(None);
            }
        }
        self.redraw();
    }

    fn mouse_move(&mut self, x: f32, y: f32) {
        self.mouse = (x, y);
        if self.drag.is_some() {
            self.drag_to(x, y);
            self.redraw();
        }
        let over = self.hits.iter().rev().find(|(a, _)| a.has(x, y)).map(|(_, w)| w.clone());
        if over != self.hover {
            self.hover = over;
            self.redraw();
        }
    }

    /// Returns false for keys FastClip has no use for.
    fn key(&mut self, vk: u32) -> bool {
        let down = |k: VIRTUAL_KEY| unsafe { GetKeyState(k.0 as i32) } < 0;
        let (ctrl, shift, alt) = (down(VK_CONTROL), down(VK_SHIFT), down(VK_MENU));
        if let Some(k) = self.listening {
            if vk == VK_ESCAPE.0 as u32 {
                self.listen(None);
            } else if let Some(name) = config::name_hotkey(alt as u32 | (ctrl as u32) << 1 | (shift as u32) << 2, vk) {
                // Two actions on one key can't work: the other one takes this one's old key.
                let c = &mut self.cfg;
                let old = match k {
                    Key::Clip => std::mem::replace(&mut c.hk_clip, name.clone()),
                    Key::Quick => std::mem::replace(&mut c.hk_quick, name.clone()),
                    Key::Record => std::mem::replace(&mut c.hk_record, name.clone()),
                };
                for (other, slot) in [(Key::Clip, &mut c.hk_clip), (Key::Quick, &mut c.hk_quick), (Key::Record, &mut c.hk_record)] {
                    if other != k && *slot == name {
                        *slot = old.clone();
                    }
                }
                self.save_cfg();
                self.listen(None);
            }
            self.redraw();
            return true;
        }
        if alt {
            return false;
        }
        let vk = VIRTUAL_KEY(vk as u16);
        if self.edit.as_ref().is_some_and(|e| e.rename.is_some()) {
            match vk {
                VK_RETURN => self.finish_rename(true),
                VK_ESCAPE => self.finish_rename(false),
                _ => return false,
            }
            self.redraw();
            return true;
        }
        if self.view == View::Edit {
            let nudge = if shift { 0.1 } else { 1.0 };
            match vk {
                VK_ESCAPE => self.go(View::Clips),
                VK_SPACE => self.act(Do::Play),
                VK_DELETE => self.act(Do::Delete),
                VK_F2 => self.act(Do::Rename),
                VIRTUAL_KEY(0x43) if ctrl => self.copy(),
                VK_LEFT | VK_RIGHT | VIRTUAL_KEY(0x49) | VIRTUAL_KEY(0x4f) => {
                    if let Some(e) = &mut self.edit {
                        match vk {
                            VIRTUAL_KEY(0x49) => e.start = e.at.min(e.end - 0.5).max(0.0),
                            VIRTUAL_KEY(0x4f) => e.end = e.at.max(e.start + 0.5).min(e.clip.secs),
                            _ => {
                                e.at = (e.at + if vk == VK_LEFT { -nudge } else { nudge }).clamp(0.0, e.clip.secs);
                                if let Some(p) = &e.player {
                                    p.seek(e.at, true);
                                }
                            }
                        }
                    }
                }
                _ => return false,
            }
            self.redraw();
            return true;
        }
        let page = self.size().1 - TOP - 60.0;
        match vk {
            VK_ESCAPE if self.view != View::Clips => self.go(View::Clips),
            VK_NEXT => self.scroll += page,
            VK_PRIOR => self.scroll -= page,
            VK_HOME => self.scroll = 0.0,
            VK_END => self.scroll = self.content,
            VK_F5 => self.scan(),
            _ => return false,
        }
        self.redraw();
        true
    }

    fn typed(&mut self, c: u32) {
        let Some(t) = self.edit.as_mut().and_then(|e| e.rename.as_mut()) else { return };
        match char::from_u32(c) {
            Some('\u{8}') => {
                t.pop();
            }
            Some(c) if !c.is_control() && t.chars().count() < 100 => t.push(c),
            _ => return,
        }
        self.redraw();
    }

    fn news(&mut self) {
        let list: Vec<News> = std::mem::take(&mut *self.news.lock().unwrap());
        for n in list {
            match n {
                News::Library(v) => {
                    self.clips = v;
                    self.loaded = true;
                    if self.game.as_ref().is_some_and(|g| !self.clips.iter().any(|c| c.game == *g)) {
                        self.game = None;
                    }
                }
                News::Thumb(p, pic) => {
                    let b = self.d.as_ref().and_then(|d| pic.and_then(|p| d.bitmap(&p)));
                    self.thumbs.insert(p, b);
                }
                News::Film(p, i, pic) => {
                    let b = self.d.as_ref().and_then(|d| d.bitmap(&pic));
                    if let Some(e) = self.edit.as_mut().filter(|e| e.clip.path == p) {
                        e.film[i] = b;
                    }
                }
                News::Job(r) => {
                    self.job = None;
                    self.note = Some(match r {
                        Ok(s) => (s, false),
                        Err(s) => (s, true),
                    });
                    self.scan();
                }
            }
        }
        self.redraw();
    }

    fn tick(&mut self, id: usize) {
        if unsafe { IsIconic(self.hwnd).as_bool() } {
            return;
        }
        if id == 1 {
            let st = Status::ask();
            if st != self.status {
                if st.state != self.status.state || self.engine.is_empty() {
                    self.engine = std::fs::read_to_string(util::data_dir().join("engine.txt")).unwrap_or_default();
                }
                self.status = st;
                self.redraw();
            }
            return;
        }
        let mut again = self.job.is_some();
        if let Some(e) = &mut self.edit {
            if let (Some(p), true) = (&e.player, self.drag.is_none()) {
                if p.playing() {
                    e.at = p.time();
                    if e.at >= e.end {
                        p.pause();
                        e.at = e.end;
                    }
                    again = true;
                }
            }
        }
        if again {
            self.redraw();
        }
    }

    fn player_event(&mut self, event: i32) {
        use windows::Win32::Media::MediaFoundation::*;
        let Some(e) = &mut self.edit else { return };
        match MF_MEDIA_ENGINE_EVENT(event) {
            MF_MEDIA_ENGINE_EVENT_LOADEDDATA => {
                e.ready = true;
                self.place_screen();
            }
            MF_MEDIA_ENGINE_EVENT_ERROR => {
                e.player = None;
                self.note = Some(("Windows couldn't play this clip.".into(), true));
            }
            MF_MEDIA_ENGINE_EVENT_ENDED => e.at = e.end,
            _ => {}
        }
        self.redraw();
    }
}

fn is_trimmed(e: &Edit) -> bool {
    e.start > 0.05 || e.end < e.clip.secs - 0.05
}

/// What to call a clip: its own name, or the time for one that hasn't been named.
fn title(c: &Clip) -> String {
    let t = c.name.strip_prefix(&c.game).map(str::trim).filter(|s| !s.is_empty()).unwrap_or(&c.name);
    // "2026-12-24 13-45-10", as the recorder writes it.
    let shape: String = t.chars().take(19).map(|c| if c.is_ascii_digit() { '0' } else { c }).collect();
    if shape == "0000-00-00 00-00-00" {
        // A highlight says what it was: "2026-12-24 13-45-10 Quadra kill".
        match t[19..].trim() {
            s if s.starts_with(|c: char| c.is_alphabetic() && c.is_uppercase()) || s.starts_with(|c: char| c.is_ascii_digit()) => s.into(),
            s => format!("Clip at {} {s}", t[11..16].replace('-', ":")).trim_end().into(),
        }
    } else {
        t.into()
    }
}

unsafe extern "system" fn screen_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        if msg == WM_LBUTTONDOWN {
            with(|u| {
                u.act(Do::Play);
                u.redraw();
            });
            return LRESULT(0);
        }
        DefWindowProcW(hwnd, msg, w, l)
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let at = |u: &Ui| ((l.0 as i16) as f32 / u.scale, ((l.0 >> 16) as i16) as f32 / u.scale);
    unsafe {
        match msg {
            WM_PAINT => {
                let _ = ValidateRect(Some(hwnd), None);
                with(|u| u.paint());
                // Painting may have moved things under a still pointer.
                with(|u| {
                    let (x, y) = u.mouse;
                    u.mouse_move(x, y)
                });
            }
            WM_ERASEBKGND => return LRESULT(1),
            WM_SIZE => with(|u| {
                let (pw, ph) = ((l.0 & 0xffff) as u32, (l.0 >> 16 & 0xffff) as u32);
                if pw > 0 && ph > 0 {
                    if let Some(d) = &u.d {
                        let _ = d.rt.Resize(&D2D_SIZE_U { width: pw, height: ph });
                    }
                    u.place_screen();
                    u.redraw();
                }
            }),
            WM_GETMINMAXINFO => {
                let k = GetDpiForWindow(hwnd).max(96) as f32 / 96.0;
                let m = &mut *(l.0 as *mut MINMAXINFO);
                m.ptMinTrackSize = POINT { x: (900.0 * k) as i32, y: (600.0 * k) as i32 };
            }
            WM_DPICHANGED => {
                with(|u| {
                    u.scale = (w.0 & 0xffff) as f32 / 96.0;
                    u.d = None;
                });
                let r = &*(l.0 as *const RECT);
                let _ = SetWindowPos(hwnd, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
            }
            WM_LBUTTONDOWN => {
                let pick = with(|u| {
                    let (x, y) = at(u);
                    u.mouse_down(x, y);
                    // The folder dialog runs its own message loop, so open it outside this borrow.
                    u.hits.iter().rev().find(|(a, _)| a.has(x, y)).is_some_and(|(_, w)| *w == Do::Folder)
                });
                if pick {
                    if let Some(p) = media::pick_folder(hwnd) {
                        with(|u| {
                            u.cfg.folder = p;
                            u.save_cfg();
                            u.scan();
                            u.redraw();
                        });
                    }
                }
            }
            WM_LBUTTONUP => {
                with(|u| u.drag = None);
                let _ = ReleaseCapture();
            }
            WM_CAPTURECHANGED => with(|u| u.drag = None),
            WM_MOUSEMOVE => {
                let mut t = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
                let _ = TrackMouseEvent(&mut t);
                with(|u| {
                    let (x, y) = at(u);
                    u.mouse_move(x, y)
                });
            }
            WM_MOUSELEAVE => with(|u| u.mouse_move(-1.0, -1.0)),
            WM_MOUSEWHEEL => with(|u| {
                u.scroll -= (w.0 >> 16) as i16 as f32 / 120.0 * 84.0;
                u.redraw();
            }),
            WM_KEYDOWN | WM_SYSKEYDOWN => {
                if !with(|u| u.key(w.0 as u32)) {
                    return DefWindowProcW(hwnd, msg, w, l);
                }
            }
            WM_CHAR => with(|u| u.typed(w.0 as u32)),
            WM_KILLFOCUS => with(|u| {
                u.listen(None);
                u.redraw();
            }),
            WM_TIMER => with(|u| u.tick(w.0)),
            NEWS => with(|u| u.news()),
            PLAYER_EVENT => with(|u| u.player_event(w.0 as i32)),
            recorder::LIBRARY_CHANGED => with(|u| u.scan()),
            WM_DESTROY => {
                with(|u| {
                    u.listen(None);
                    u.edit = None;
                });
                PostQuitMessage(0);
            }
            _ => return DefWindowProcW(hwnd, msg, w, l),
        }
        LRESULT(0)
    }
}
