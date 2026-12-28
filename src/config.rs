//! Settings, kept in a small text file.
use crate::highlights::{Game, Rule, GAMES};
use std::io::Write;
use std::path::{Path, PathBuf};

pub const MIN_SECONDS: u32 = 5;
pub const MAX_SECONDS: u32 = 4 * 3600;

/// How good the picture is. The encoder aims for even quality rather than an even size, so a quiet
/// scene takes far less than the ceiling.
pub const QUALITIES: [Quality; 4] = [
    Quality { key: "small", name: "Small", qp: 29, mbps: 8 },
    Quality { key: "balanced", name: "Balanced", qp: 25, mbps: 16 },
    Quality { key: "high", name: "High", qp: 22, mbps: 28 },
    Quality { key: "max", name: "Max", qp: 19, mbps: 50 },
];

#[derive(Debug, PartialEq)]
pub struct Quality {
    pub key: &'static str,
    pub name: &'static str,
    /// The encoder's quantiser: lower is finer.
    pub qp: u32,
    /// The ceiling at 1080p and 60 frames a second.
    mbps: u32,
}

/// What someone chose for one particular game.
#[derive(Clone, Debug, PartialEq)]
pub struct Choice {
    pub name: String,
    /// The program, for a game that was added by hand.
    pub exe: String,
    /// Its own length for the clip button; 0 follows the general one.
    pub seconds: u32,
    /// Whether to record whole matches of it.
    pub matches: bool,
}

impl Choice {
    pub fn new(name: &str) -> Choice {
        Choice { name: name.into(), exe: String::new(), seconds: 0, matches: true }
    }
    fn text(&self) -> String {
        // The name goes last because it can hold anything.
        format!("{}|{}|{}|{}", self.seconds, self.matches, self.exe, self.name)
    }
    fn parse(s: &str) -> Option<Choice> {
        let mut v = s.splitn(4, '|');
        let seconds = v.next()?.parse::<u32>().ok()?;
        let seconds = if seconds == 0 { 0 } else { seconds.clamp(MIN_SECONDS, MAX_SECONDS) };
        let (matches, exe, name) = (v.next()? == "true", v.next()?.to_string(), v.next()?.trim().to_string());
        (!name.is_empty()).then_some(Choice { name, exe, seconds, matches })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    /// Replay length, in seconds.
    pub seconds: u32,
    pub quick_seconds: u32,
    pub hk_clip: String,
    pub hk_quick: String,
    pub hk_record: String,
    /// Output height; 0 keeps the display's own.
    pub height: u32,
    pub fps: u32,
    /// An index into `QUALITIES`.
    pub quality: usize,
    /// Puts FastClip's mark in the bottom left corner.
    pub watermark: bool,
    /// 0 is the primary display, then the others in order.
    pub display: u32,
    pub mic: bool,
    pub chime: bool,
    pub games_only: bool,
    pub in_memory: bool,
    /// How many whole-match recordings to keep; 0 doesn't make them.
    pub matches: u32,
    /// Says when there is a new version.
    pub updates: bool,
    pub folder: PathBuf,
    /// Automatic highlights, in the order of `GAMES`.
    pub rules: [Rule; GAMES.len()],
    /// Games with settings of their own, and those added by hand.
    pub games: Vec<Choice>,
}

impl Config {
    pub fn new(folder: PathBuf) -> Config {
        Config {
            seconds: 30,
            quick_seconds: 15,
            hk_clip: "Alt+F8".into(),
            hk_quick: "Alt+F7".into(),
            hk_record: "Alt+F6".into(),
            height: 1080,
            fps: 60,
            quality: 1,
            watermark: true,
            display: 0,
            mic: false,
            chime: true,
            games_only: false,
            in_memory: false,
            matches: 3,
            updates: true,
            folder,
            rules: GAMES.map(Rule::new),
            games: Vec::new(),
        }
    }

    pub fn parse(text: &str, folder: PathBuf) -> Config {
        let mut c = Config::new(folder);
        for line in text.lines() {
            let Some((k, v)) = line.split_once('=') else { continue };
            let (k, v) = (k.trim(), v.trim());
            let num = |old: u32, lo: u32, hi: u32| v.parse::<u32>().map_or(old, |n| n.clamp(lo, hi));
            let yes = v == "true";
            match k {
                "seconds" => c.seconds = num(c.seconds, MIN_SECONDS, MAX_SECONDS),
                "quick_seconds" => c.quick_seconds = num(c.quick_seconds, MIN_SECONDS, MAX_SECONDS),
                "hk_clip" => c.hk_clip = v.into(),
                "hk_quick" => c.hk_quick = v.into(),
                "hk_record" => c.hk_record = v.into(),
                "height" => c.height = num(c.height, 0, 4320),
                "fps" => c.fps = num(c.fps, 15, 240),
                "quality" => c.quality = QUALITIES.iter().position(|q| q.key == v).unwrap_or(c.quality),
                "watermark" => c.watermark = yes,
                "game" => c.games.extend(Choice::parse(v)),
                "display" => c.display = num(c.display, 0, 32),
                "mic" => c.mic = yes,
                "chime" => c.chime = yes,
                "games_only" => c.games_only = yes,
                "matches" => c.matches = num(c.matches, 0, crate::matches::ALL),
                "updates" => c.updates = yes,
                "in_memory" => c.in_memory = yes,
                "folder" if !v.is_empty() => c.folder = v.into(),
                _ => {
                    if let (Some(i), Some(r)) = (GAMES.iter().position(|g| g.key() == k), Rule::parse(v)) {
                        c.rules[i] = r;
                    }
                }
            }
        }
        c
    }

    pub fn text(&self) -> String {
        let mut s = format!(
            "seconds={}\nquick_seconds={}\nhk_clip={}\nhk_quick={}\nhk_record={}\nheight={}\nfps={}\nquality={}\nwatermark={}\ndisplay={}\nmic={}\nchime={}\ngames_only={}\nin_memory={}\nmatches={}\nupdates={}\nfolder={}\n",
            self.seconds, self.quick_seconds, self.hk_clip, self.hk_quick, self.hk_record, self.height, self.fps,
            QUALITIES[self.quality].key, self.watermark, self.display, self.mic, self.chime, self.games_only, self.in_memory, self.matches, self.updates, self.folder.display()
        );
        for (g, r) in GAMES.iter().zip(&self.rules) {
            s += &format!("{}={}\n", g.key(), r.text());
        }
        for g in &self.games {
            s += &format!("game={}\n", g.text());
        }
        s
    }

    pub fn load(path: &Path, folder: PathBuf) -> Config {
        Config::parse(&std::fs::read_to_string(path).unwrap_or_default(), folder)
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(d) = path.parent() {
            std::fs::create_dir_all(d)?;
        }
        // Through a second file, so that a crash or a power cut halfway leaves the old settings whole.
        let part = path.with_extension("part");
        let done = (|| {
            let mut f = std::fs::File::create(&part)?;
            f.write_all(self.text().as_bytes())?;
            f.sync_all()?;
            drop(f);
            std::fs::rename(&part, path)
        })();
        if done.is_err() {
            let _ = std::fs::remove_file(&part);
        }
        done
    }

    pub fn rule(&self, g: Game) -> &Rule {
        &self.rules[GAMES.iter().position(|x| *x == g).unwrap_or(0)]
    }

    pub fn choice(&self, name: &str) -> Choice {
        self.games.iter().find(|g| g.name == name).cloned().unwrap_or_else(|| Choice::new(name))
    }

    /// Stores a choice, or drops it when there is nothing left to remember.
    pub fn choose(&mut self, c: Choice) {
        self.games.retain(|g| g.name != c.name);
        if c != Choice::new(&c.name) {
            self.games.push(c);
        }
    }

    /// How far back the clip button goes in a game.
    pub fn seconds_for(&self, game: &str) -> u32 {
        match self.choice(game).seconds {
            0 => self.seconds,
            s => s,
        }
    }

    /// The most that a picture of this size may take, in bits a second.
    pub fn ceiling(&self, w: u32, h: u32) -> u32 {
        let k = (w as f64 * h as f64 * self.fps as f64) / (1920.0 * 1080.0 * 60.0);
        // Larger pictures are smoother up close, so they need less for each pixel.
        ((QUALITIES[self.quality].mbps as f64 * k.powf(0.75)).max(1.5) * 1e6) as u32
    }

    /// The same, for a picture as these settings would make it on a 16:9 screen.
    pub fn usual_ceiling(&self) -> u32 {
        let h = if self.height == 0 { 1080 } else { self.height };
        self.ceiling(h * 16 / 9, h)
    }

    /// The buffer has to cover the longer of the two clip lengths, and the run-up to a highlight,
    /// with a little to spare because games report events late.
    pub fn hold_seconds(&self) -> u32 {
        let lead = self.rules.iter().filter(|r| r.on).map(|r| r.before + 5).max().unwrap_or(0);
        let own = self.games.iter().map(|g| g.seconds).max().unwrap_or(0);
        self.seconds.max(self.quick_seconds).max(lead).max(own)
    }
}

/// "0:30", "12:05", "1:02:00".
pub fn clock(secs: u32) -> String {
    let (h, m, s) = (secs / 3600, secs / 60 % 60, secs % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// Parses "Ctrl+Alt+F8" into (modifier bits, virtual key). Bits match Win32: 1 Alt, 2 Ctrl, 4 Shift.
pub fn parse_hotkey(s: &str) -> Option<(u32, u32)> {
    let mut mods = 0;
    let mut key = None;
    for part in s.split('+').map(str::trim) {
        match part.to_ascii_lowercase().as_str() {
            "alt" => mods |= 1,
            "ctrl" => mods |= 2,
            "shift" => mods |= 4,
            p => key = KEYS.iter().find(|(n, _)| n.eq_ignore_ascii_case(p)).map(|k| k.1).or_else(|| single(p)),
        }
    }
    key.map(|k| (mods, k))
}

fn single(p: &str) -> Option<u32> {
    if let Some(n) = p.strip_prefix('f').and_then(|n| n.parse::<u32>().ok()) {
        return (1..=24).contains(&n).then_some(0x6f + n);
    }
    let mut c = p.chars();
    match (c.next(), c.next()) {
        (Some(c), None) if c.is_ascii_alphanumeric() => Some(c.to_ascii_uppercase() as u32),
        _ => None,
    }
}

const KEYS: &[(&str, u32)] = &[
    ("Insert", 0x2d), ("Delete", 0x2e), ("Home", 0x24), ("End", 0x23), ("PageUp", 0x21), ("PageDown", 0x22),
    ("Pause", 0x13), ("ScrollLock", 0x91), ("Num0", 0x60), ("Num1", 0x61), ("Num2", 0x62), ("Num3", 0x63),
    ("Num4", 0x64), ("Num5", 0x65), ("Num6", 0x66), ("Num7", 0x67), ("Num8", 0x68), ("Num9", 0x69),
    ("NumTimes", 0x6a), ("NumPlus", 0x6b), ("NumMinus", 0x6d), ("NumDot", 0x6e), ("NumSlash", 0x6f),
];

/// The other way round. `None` when the key can't be a shortcut, or needs a modifier it lacks.
pub fn name_hotkey(mods: u32, vk: u32) -> Option<String> {
    let key = match vk {
        0x70..=0x87 => format!("F{}", vk - 0x6f),
        0x30..=0x39 | 0x41..=0x5a if mods & 3 != 0 => char::from_u32(vk)?.to_string(),
        _ => KEYS.iter().find(|k| k.1 == vk)?.0.to_string(),
    };
    let mut s = String::new();
    for (bit, name) in [(2, "Ctrl+"), (1, "Alt+"), (4, "Shift+")] {
        if mods & bit != 0 {
            s += name;
        }
    }
    Some(s + &key)
}
