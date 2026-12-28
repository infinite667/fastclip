//! The FastClip window: the clip library, the editor and settings.
//!
//! Everything is drawn in one pass from the current state. Each control registers its area as it is
//! drawn, so a click just looks up the last area under the pointer.
use super::draw::{font, ink, r, Draw, R};
use super::media::{self, Picture};
use super::{feeds, games};
use super::player::{Player, PLAYER_EVENT};
use super::recorder::{self, State, Status};
use super::{update, util};
use fastclip::config::{self, clock, Config};
use fastclip::config::Choice;
use fastclip::highlights::{Game, Rule, GAMES};
use fastclip::release::Release;
use fastclip::{matches, mp4, names};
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

mod clips;
mod editor;
mod settings;

const NEWS: u32 = WM_APP + 30;
/// The bar above the editor.
const TOP: f32 = 56.0;
const SIDE: f32 = 236.0;
const PANEL: f32 = 288.0;

#[derive(Clone)]
struct Clip {
    path: PathBuf,
    name: String,
    named: names::Named,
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
    Keys(PathBuf, Vec<f64>),
    Job(std::result::Result<String, String>),
    Release(std::result::Result<Option<Release>, String>),
    Fetched(std::result::Result<PathBuf, String>),
}

/// Where a new version stands.
enum Update {
    Unknown,
    Looking,
    Newest,
    Failed(String),
    Out(Release),
    /// On its way, with how far it is.
    Coming(Release, Arc<AtomicU32>),
    Installing,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum View {
    Clips,
    Edit,
    Settings,
}

/// The pages of the settings.
#[derive(Clone, PartialEq, Debug)]
enum Page {
    Button,
    Matches,
    Video,
    Sound,
    Game(String),
    Add,
    General,
}

/// Which clips the library shows.
#[derive(Clone, PartialEq, Debug)]
enum Show {
    All,
    Highlights,
    Button,
    Matches,
    Game(String),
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
    Page(Page),
    SaveNow,
    Record,
    Pause,
    List(Show),
    OpenFolder,
    OpenClip(PathBuf),
    Play,
    Mute,
    Seek,
    DragIn(usize),
    DragOut(usize),
    /// Splits the part under the playhead, or adds one where there is none.
    Split,
    RemovePart,
    ResetTrim,
    Rename,
    Size(u64),
    Copy,
    /// Saves the parts: as one clip, or each on its own.
    SaveParts(bool),
    Show,
    Delete,
    Length(u32),
    QuickLength(u32),
    Height(u32),
    Fps(u32),
    Quality(usize),
    Watermark,
    Display(u32),
    Mic,
    Chime,
    GamesOnly,
    TellUpdates,
    Look,
    Update,
    InMemory(bool),
    Matches(u32),
    Autostart,
    Folder,
    /// New highlight rule for a game.
    Rule(usize, Rule),
    Choose(Choice),
    AddGame(String, String),
    PickGame,
    Forget(String),
    Listen(Key),
    ScrollBar,
}

struct Edit {
    clip: Clip,
    player: Option<Player>,
    /// The parts to keep, in order: from and to, in seconds.
    parts: Vec<(f64, f64)>,
    /// The part that was touched last.
    part: usize,
    /// Where a joined part can begin.
    keys: Vec<f64>,
    at: f64,
    /// Where playback is on its way to, between two parts.
    jump: Option<(f64, std::time::Instant)>,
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
    page: Page,
    cfg: Config,
    status: Status,
    engine: String,
    autostart: bool,
    displays: usize,
    clips: Vec<Clip>,
    loaded: bool,
    show: Show,
    scroll: f32,
    content: f32,
    /// The area that scrolls.
    port: R,
    /// The same for the list of games in the menu on the left.
    menu_scroll: f32,
    menu_content: f32,
    menu_port: R,
    edit: Option<Edit>,
    job: Option<Arc<AtomicU32>>,
    note: Option<(String, bool)>,
    /// The game that couldn't be set up, which the note is about.
    failed: Option<Game>,
    update: Update,
    /// Installed games, and programs running now, once looked up.
    found: Option<(Vec<String>, Vec<(String, String)>)>,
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
        let Ok(hwnd) = CreateWindowExW(WINDOW_EX_STYLE(0), util::UI_CLASS, w!("FastClip"), WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN, CW_USEDEFAULT, CW_USEDEFAULT, 1240, 800, None, None, Some(inst), None) else {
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
            page: Page::Button,
            cfg: util::load_config(),
            status: Status::ask(),
            engine: String::new(),
            autostart: util::starts_with_windows(),
            displays: util::displays().len(),
            clips: Vec::new(),
            loaded: false,
            show: Show::All,
            scroll: 0.0,
            content: 0.0,
            port: R::default(),
            menu_scroll: 0.0,
            menu_content: 0.0,
            menu_port: R::default(),
            edit: None,
            job: None,
            note: None,
            failed: None,
            update: Update::Unknown,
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
        with(|u| {
            u.scan();
            if u.cfg.updates {
                u.look();
            }
        });
        std::thread::spawn(update::tidy);
        std::thread::spawn(tidy_shares);
        let s = |v: f32| (v * scale) as i32;
        let _ = SetWindowPos(hwnd, None, 0, 0, s(1240.0), s(800.0), SWP_NOMOVE | SWP_NOZORDER);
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
    let name: String = p.file_stem()?.to_string_lossy().into();
    Some(Clip {
        named: names::read(&name, game),
        name,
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

    fn look(&mut self) {
        self.update = Update::Looking;
        let post = self.post();
        std::thread::spawn(move || post.send(News::Release(update::look())));
    }

    fn update(&mut self) {
        let Update::Out(r) = &self.update else { return };
        if self.status.matched || self.status.recording {
            return;
        }
        let (r, p) = (r.clone(), Arc::new(AtomicU32::new(0)));
        self.update = Update::Coming(r.clone(), p.clone());
        let post = self.post();
        std::thread::spawn(move || post.send(News::Fetched(update::download(&r, &p))));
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
        let body = r(SIDE, 0.0, w - SIDE, ht);
        match self.view {
            View::Clips => {
                self.clips_view(&mut d, body);
                self.clips_menu(&mut d, r(0.0, 0.0, SIDE, ht));
            }
            View::Edit => self.edit_view(&mut d, r(0.0, TOP, w, ht - TOP)),
            View::Settings => {
                self.settings_view(&mut d, body);
                self.settings_menu(&mut d, r(0.0, 0.0, SIDE, ht));
            }
        }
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
        d.round(a, 8.0, bg);
        d.text(label, a, font(13.5, 600).center(), fg);
        self.hit(a, what);
    }

    // ---- behaviour ----

    fn go(&mut self, v: View) {
        self.listen(None);
        self.edit = None;
        self.note = None;
        self.view = v;
        self.failed = None;
        self.found = None;
        self.scroll = 0.0;
        self.menu_scroll = 0.0;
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
        const FRAMES: usize = 12;
        let (post, p, secs) = (self.post(), clip.path.clone(), clip.secs);
        std::thread::spawn(move || {
            media::start_worker();
            post.send(News::Keys(p.clone(), mp4::keyframes(&p).unwrap_or_default()));
            let r = media::film_strip(&p, secs, FRAMES, 120, |i, pic| {
                post.send(News::Film(p.clone(), i, pic));
                true
            });
            if let Err(e) = r {
                util::log(&format!("no film strip: {e}"));
            }
        });
        self.edit = Some(Edit { parts: vec![(0.0, clip.secs)], part: 0, keys: Vec::new(), jump: None, clip, player, at: 0.0, film: vec![None; FRAMES], limit: 10, rename: None, muted: false, ready: false });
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
                    c.named = names::read(&t, &c.game);
                }
                e.clip.path = to;
                e.clip.named = names::read(&t, &e.clip.game);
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
            Do::Page(p) => {
                if self.view != View::Settings {
                    self.go(View::Settings);
                }
                self.note = None;
                self.failed = None;
                self.found = None;
                self.page = p;
                self.scroll = 0.0;
            }
            Do::List(g) => {
                self.show = g;
                self.scroll = 0.0;
            }
            Do::OpenFolder => media::open_folder(&self.cfg.folder),
            Do::OpenClip(p) => self.open_clip(&p),
            Do::Play => {
                if let Some(e) = &mut self.edit {
                    e.toggle_play();
                }
            }
            Do::Split => {
                if let Some(e) = &mut self.edit {
                    e.split();
                }
            }
            Do::RemovePart => {
                if let Some(e) = &mut self.edit {
                    e.remove_part();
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
                    (e.parts, e.part) = (vec![(0.0, e.clip.secs)], 0);
                }
            }
            Do::Rename => {
                if let Some(e) = &mut self.edit {
                    if e.rename.is_none() {
                        let t = title(&e.clip);
                        e.rename = Some(if e.clip.named.what == "Clip" { String::new() } else { t });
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
            Do::SaveParts(one) => self.save_parts(one),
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
            Do::Quality(v) => set(self, &|c| c.quality = v),
            Do::Watermark => set(self, &|c| c.watermark = !c.watermark),
            Do::Display(v) => set(self, &|c| c.display = v),
            Do::Mic => set(self, &|c| c.mic = !c.mic),
            Do::Chime => set(self, &|c| c.chime = !c.chime),
            Do::GamesOnly => set(self, &|c| c.games_only = !c.games_only),
            Do::TellUpdates => set(self, &|c| c.updates = !c.updates),
            Do::Look if matches!(self.update, Update::Coming(..) | Update::Installing) => {}
            Do::Look => self.look(),
            Do::Update => self.update(),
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
            Do::Choose(g) => set(self, &|c| c.choose(g.clone())),
            Do::AddGame(name, exe) => {
                let g = Choice { exe, ..self.cfg.choice(&name) };
                set(self, &|c| c.choose(g.clone()));
                self.act(Do::Page(Page::Game(name)));
            }
            Do::Forget(name) => {
                set(self, &|c| c.games.retain(|g| g.name != name));
                self.act(Do::Page(Page::Add));
            }
            Do::Folder | Do::PickGame | Do::Seek | Do::DragIn(_) | Do::DragOut(_) | Do::ScrollBar => {}
        }
    }

    fn drag_to(&mut self, x: f32, y: f32) {
        if self.drag == Some(Do::ScrollBar) {
            let p = self.port;
            self.scroll = ((y - p.y) / p.h * self.content - p.h / 2.0).clamp(0.0, (self.content - p.h).max(0.0));
            return;
        }
        let s = self.strip_rect();
        let Some(e) = &mut self.edit else { return };
        let t = ((x - s.x) / s.w).clamp(0.0, 1.0) as f64 * e.clip.secs;
        let t = match self.drag {
            Some(Do::DragIn(i)) => e.set_start(i, t),
            Some(Do::DragOut(i)) => e.set_end(i, t),
            Some(Do::Seek) => {
                if let Some(i) = e.part_at(t) {
                    e.part = i;
                }
                t
            }
            _ => return,
        };
        e.at = t;
        e.jump = None;
        if let Some(p) = &e.player {
            p.pause();
            p.seek(t, true);
        }
    }

    fn mouse_down(&mut self, x: f32, y: f32) {
        let what = self.hits.iter().rev().find(|(a, _)| a.has(x, y)).map(|(_, w)| w.clone());
        match what {
            Some(w @ (Do::Seek | Do::DragIn(_) | Do::DragOut(_) | Do::ScrollBar)) => {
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
                VK_DELETE if self.edit.as_ref().is_some_and(|e| e.parts.len() > 1) => self.act(Do::RemovePart),
                VK_DELETE => self.act(Do::Delete),
                VIRTUAL_KEY(0x53) => self.act(Do::Split),
                VK_F2 => self.act(Do::Rename),
                VIRTUAL_KEY(0x43) if ctrl => self.copy(),
                VK_LEFT | VK_RIGHT | VIRTUAL_KEY(0x49) | VIRTUAL_KEY(0x4f) => {
                    if let Some(e) = &mut self.edit {
                        match vk {
                            VIRTUAL_KEY(0x49) => {
                                e.set_start(e.part, e.at);
                            }
                            VIRTUAL_KEY(0x4f) => {
                                e.set_end(e.part, e.at);
                            }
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
        let page = self.port.h - 60.0;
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
                    if matches!(&self.show, Show::Game(g) if !self.clips.iter().any(|c| c.game == *g)) {
                        self.show = Show::All;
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
                News::Keys(p, k) => {
                    if let Some(e) = self.edit.as_mut().filter(|e| e.clip.path == p) {
                        e.keys = k;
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
                News::Release(r) => {
                    self.update = match r {
                        Ok(Some(r)) => Update::Out(r),
                        Ok(None) => Update::Newest,
                        Err(e) => Update::Failed(e),
                    }
                }
                News::Fetched(r) => match r.and_then(|p| update::install(&p)) {
                    Ok(()) => self.update = Update::Installing,
                    Err(e) => {
                        self.update = Update::Failed(e);
                        if self.view != View::Edit {
                            self.act(Do::Page(Page::General)); // it says why there
                        }
                    }
                },
            }
        }
        self.redraw();
    }

    fn tick(&mut self, id: usize) {
        if unsafe { IsIconic(self.hwnd).as_bool() } {
            return;
        }
        if id == 1 {
            if matches!(self.update, Update::Coming(..)) {
                self.redraw();
            }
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
            again |= self.drag.is_none() && e.follow();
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
            MF_MEDIA_ENGINE_EVENT_ENDED => e.at = e.parts.last().map_or(0.0, |p| p.1),
            _ => {}
        }
        self.redraw();
    }
}

/// What to call a clip in the library.
fn title(c: &Clip) -> String {
    c.named.title()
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
                m.ptMinTrackSize = POINT { x: (980.0 * k) as i32, y: (640.0 * k) as i32 };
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
                    // These dialogs run their own message loop, so open them outside this borrow.
                    u.hits.iter().rev().find(|(a, _)| a.has(x, y)).map(|(_, w)| w.clone())
                });
                if pick == Some(Do::PickGame) {
                    if let Some(p) = media::pick_program(hwnd) {
                        let exe = p.to_string_lossy().into_owned();
                        with(|u| {
                            u.act(Do::AddGame(recorder::program_name(&exe, ""), exe));
                            u.redraw();
                        });
                    }
                }
                if pick == Some(Do::Folder) {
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
                let by = (w.0 >> 16) as i16 as f32 / 120.0 * 84.0;
                // Over a list of games that doesn't fit, the wheel moves that instead of the page.
                let (x, y) = u.mouse;
                if u.view != View::Edit && u.menu_port.has(x, y) && u.menu_content > u.menu_port.h {
                    u.menu_scroll -= by;
                } else {
                    u.scroll -= by;
                }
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
