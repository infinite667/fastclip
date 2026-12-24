//! Listens to the games that openly report what happens in them.
//!
//! Counter-Strike 2 and Dota 2 post their state to a local address named in a small config file.
//! League answers questions on a local port of its own, and Rocket League streams its events from
//! one. Nothing is read out of any game's memory.
use super::games;
use super::recorder::Shared;
use super::util::{self, h, log, now};
use fastclip::highlights::{cs2_scene, dota_scene, ini_set, league_scene, Cs2Feed, DotaFeed, Game, LeagueFeed, RocketFeed, Splitter, GAMES};
use fastclip::json::Json;
use fastclip::ring::SEC;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use windows::core::{w, Result, PCWSTR};
use windows::Win32::Networking::WinHttp::*;
use windows::Win32::UI::WindowsAndMessaging::FindWindowW;

const PORT: u16 = 38_473;
const CFG: &str = "gamestate_integration_fastclip.cfg";

pub fn start(shared: &Arc<Shared>) {
    // Reinstalling or updating a game can undo its setup.
    let c = shared.config();
    for g in GAMES.into_iter().filter(|g| c.rule(*g).on) {
        if let Err(e) = connect(g, true) {
            log(&e);
        }
    }
    let s = shared.clone();
    std::thread::spawn(move || valve(&s));
    let s = shared.clone();
    std::thread::spawn(move || rocket_league(&s));
    let s = shared.clone();
    std::thread::spawn(move || league(&s));
}

/// Prepares a game to report to FastClip, or undoes that. Games that need no setup always succeed.
pub fn connect(game: Game, on: bool) -> std::result::Result<(), String> {
    match game {
        Game::Cs2 | Game::Dota if on => connect_valve(game),
        Game::Cs2 | Game::Dota => {
            if let Some(d) = cfg_folder(game) {
                let _ = std::fs::remove_file(d.join(CFG));
            }
            Ok(())
        }
        Game::RocketLeague if on => connect_rocket(),
        Game::RocketLeague => {
            disconnect_rocket();
            Ok(())
        }
        Game::League => Ok(()),
    }
}

pub fn disconnect_all() {
    for g in GAMES {
        let _ = connect(g, false);
    }
}

// ---- Counter-Strike 2 and Dota 2 ----

/// Shared with the game through its config file, so other programs can't feed FastClip made-up kills.
fn token() -> String {
    let path = util::data_dir().join("cs2-token.txt");
    if let Ok(t) = std::fs::read_to_string(&path) {
        if t.len() == 32 {
            return t;
        }
    }
    use std::hash::{BuildHasher, Hasher};
    let part = || std::collections::hash_map::RandomState::new().build_hasher().finish();
    let t = format!("{:016x}{:016x}", part(), part());
    let _ = std::fs::create_dir_all(util::data_dir());
    let _ = std::fs::write(path, &t);
    t
}

/// Finds a game's folder in whichever Steam library it is installed.
fn steam_folder(inside: &str) -> Option<PathBuf> {
    games::steam_libraries().into_iter().map(|p| p.join("common").join(inside)).find(|p| p.is_dir())
}

fn cfg_folder(game: Game) -> Option<PathBuf> {
    match game {
        Game::Dota => steam_folder("dota 2 beta/game/dota/cfg").map(|p| p.join("gamestate_integration")),
        _ => steam_folder("Counter-Strike Global Offensive/game/csgo/cfg"),
    }
}

/// Asks the game to report to FastClip. It reads the file the next time it starts.
fn connect_valve(game: Game) -> std::result::Result<(), String> {
    let dir = cfg_folder(game).ok_or(format!("Couldn't find {} on this PC.", game.name()))?;
    let data = match game {
        Game::Dota => &["provider", "map", "player", "hero"][..],
        _ => &["provider", "map", "round", "player_id", "player_state", "player_match_stats"],
    };
    let data: String = data.iter().map(|d| format!("    \"{d}\" \"1\"\n")).collect();
    let text = format!(
        "\"FastClip\"\n{{\n  \"uri\" \"http://127.0.0.1:{PORT}\"\n  \"timeout\" \"2.0\"\n  \"buffer\" \"0.1\"\n  \"throttle\" \"0.1\"\n  \"heartbeat\" \"30.0\"\n  \"auth\" {{ \"token\" \"{}\" }}\n  \"data\"\n  {{\n{data}  }}\n}}\n",
        token()
    );
    let _ = std::fs::create_dir(&dir); // Dota 2 has no such folder at first
    if std::fs::read_to_string(dir.join(CFG)).is_ok_and(|old| old == text) {
        return Ok(());
    }
    std::fs::write(dir.join(CFG), text).map_err(|e| format!("Couldn't write to the {} folder: {e}", game.name()))
}

/// Reads one HTTP POST and answers it. The game keeps the connection open for the next one.
fn receive(s: &mut TcpStream) -> Option<String> {
    let mut b = Vec::new();
    let mut chunk = [0; 4096];
    let (head, len) = loop {
        let n = s.read(&mut chunk).ok().filter(|n| *n > 0)?;
        b.extend(&chunk[..n]);
        if let Some(p) = b.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&b[..p]).to_lowercase();
            let len = head.lines().find_map(|l| l.strip_prefix("content-length:")?.trim().parse::<usize>().ok())?;
            break (p + 4, len);
        }
        if b.len() > 16 * 1024 {
            return None;
        }
    };
    if len > 1 << 20 {
        return None;
    }
    while b.len() < head + len {
        let n = s.read(&mut chunk).ok().filter(|n| *n > 0)?;
        b.extend(&chunk[..n]);
    }
    s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n").ok()?;
    String::from_utf8(b[head..head + len].to_vec()).ok()
}

fn valve(shared: &Arc<Shared>) {
    while !shared.config().rule(Game::Cs2).on && !shared.config().rule(Game::Dota).on {
        std::thread::sleep(Duration::from_secs(1));
    }
    let listener = match TcpListener::bind((Ipv4Addr::LOCALHOST, PORT)) {
        Ok(l) => l,
        Err(e) => return log(&format!("can't listen for Counter-Strike 2 and Dota 2: {e}")),
    };
    let token = token();
    let (mut cs2, mut dota) = (Cs2Feed::default(), DotaFeed::default());
    for s in listener.incoming() {
        let Ok(mut s) = s else { continue };
        let _ = s.set_read_timeout(Some(Duration::from_secs(40)));
        while let Some(text) = receive(&mut s) {
            let Some(j) = Json::parse(&text) else { continue };
            if j.str("auth.token") != Some(&token) {
                break;
            }
            if j.num("provider.appid") == Some(570.0) {
                shared.note_once("Dota 2 is connected");
                shared.scene(Game::Dota, dota_scene(&j));
                shared.happened(Game::Dota, &dota.read(&j), None, now());
            } else {
                shared.note_once("Counter-Strike 2 is connected");
                shared.scene(Game::Cs2, cs2_scene(&j));
                let seen = cs2.read(&j);
                shared.happened(Game::Cs2, &seen, cs2.live, now());
            }
        }
    }
}

// ---- League of Legends ----

struct Http {
    session: *mut core::ffi::c_void,
    host: *mut core::ffi::c_void,
}

impl Http {
    fn new() -> Option<Http> {
        unsafe {
            let session = WinHttpOpen(w!("FastClip"), WINHTTP_ACCESS_TYPE_NO_PROXY, PCWSTR::null(), PCWSTR::null(), 0);
            if session.is_null() {
                return None;
            }
            let _ = WinHttpSetTimeouts(session, 500, 500, 1000, 1000);
            let host = WinHttpConnect(session, w!("127.0.0.1"), 2999, 0);
            Some(Http { session, host })
        }
    }

    fn get(&self, what: &str) -> Option<String> {
        unsafe {
            let path = h(&format!("/liveclientdata/{what}"));
            let r = WinHttpOpenRequest(self.host, w!("GET"), &path, PCWSTR::null(), PCWSTR::null(), std::ptr::null(), WINHTTP_FLAG_SECURE);
            if r.is_null() {
                return None;
            }
            let ask = || -> Result<String> {
                // The game signs its own certificate. This address never leaves the PC.
                let skip = SECURITY_FLAG_IGNORE_UNKNOWN_CA | SECURITY_FLAG_IGNORE_CERT_CN_INVALID | SECURITY_FLAG_IGNORE_CERT_DATE_INVALID | SECURITY_FLAG_IGNORE_CERT_WRONG_USAGE;
                WinHttpSetOption(Some(r), WINHTTP_OPTION_SECURITY_FLAGS, Some(&skip.to_ne_bytes()))?;
                WinHttpSendRequest(r, None, None, 0, 0, 0)?;
                WinHttpReceiveResponse(r, std::ptr::null_mut())?;
                let (mut status, mut n) = (0u32, 4u32);
                WinHttpQueryHeaders(r, WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER, PCWSTR::null(), Some(&mut status as *mut _ as _), &mut n, std::ptr::null_mut())?;
                let mut body = Vec::new();
                loop {
                    let mut b = [0u8; 8192];
                    let mut got = 0;
                    WinHttpReadData(r, b.as_mut_ptr() as _, b.len() as u32, &mut got)?;
                    if got == 0 || body.len() > 8 << 20 {
                        break;
                    }
                    body.extend(&b[..got as usize]);
                }
                if status != 200 {
                    return Err(super::video::fail("not ready"));
                }
                Ok(String::from_utf8_lossy(&body).into_owned())
            };
            let out = ask().ok();
            let _ = WinHttpCloseHandle(r);
            out
        }
    }
}

impl Drop for Http {
    fn drop(&mut self) {
        unsafe {
            let _ = WinHttpCloseHandle(self.host);
            let _ = WinHttpCloseHandle(self.session);
        }
    }
}

fn league(shared: &Arc<Shared>) {
    let mut http = None;
    let mut feed = LeagueFeed::default();
    let mut last = f64::MAX; // the match's clock when it was last read
    loop {
        std::thread::sleep(Duration::from_secs(1));
        let playing = || unsafe { FindWindowW(None, w!("League of Legends (TM) Client")).is_ok() };
        if !shared.config().rule(Game::League).on || !playing() {
            if http.take().is_some() {
                // Its window is all there is to go by.
                shared.scene(Game::League, None);
                last = f64::MAX;
            }
            continue;
        }
        if http.is_none() {
            http = Http::new();
        }
        let Some(net) = &http else { continue };
        let Some(events) = net.get("eventdata").and_then(|t| Json::parse(&t)) else { continue };
        if !feed.has_news(&events) {
            continue;
        }
        let t = now();
        let stats = net.get("gamestats").and_then(|t| Json::parse(&t));
        let clock = stats.as_ref().and_then(|j| j.num("gameTime"));
        let me = net.get("activeplayername").and_then(|t| Json::parse(&t));
        let (Some(clock), Some(Json::Str(me))) = (clock, me) else { continue };
        shared.note_once("League of Legends is connected");
        // Once a match is enough: champions don't change, and the list is long.
        if clock < last {
            let players = net.get("playerlist").and_then(|t| Json::parse(&t)).unwrap_or(Json::Null);
            let mode = stats.as_ref().and_then(|j| j.str("gameMode")).unwrap_or("");
            let scene = league_scene(mode, &players, &me);
            last = if scene.who.is_empty() { f64::MAX } else { clock };
            shared.scene(Game::League, Some(scene));
        }
        let seen = feed.read(&events, &me, clock);
        shared.happened(Game::League, &seen, None, t);
    }
}

// ---- Rocket League ----

/// The games installed through Epic, and their folders.
pub fn epic_games() -> Vec<(String, PathBuf)> {
    let data = std::env::var("ProgramData").unwrap_or_default();
    let list = std::fs::read_dir(Path::new(&data).join("Epic/EpicGamesLauncher/Data/Manifests"));
    let read = |f: std::fs::DirEntry| {
        let j = Json::parse(&std::fs::read_to_string(f.path()).ok()?)?;
        Some((j.str("DisplayName")?.to_string(), PathBuf::from(j.str("InstallLocation")?)))
    };
    list.into_iter().flatten().flatten().filter_map(read).collect()
}

/// The settings file of the game's own Stats API, from Steam's or Epic's copy of the game.
fn rocket_ini() -> Option<PathBuf> {
    let epic = epic_games().into_iter().find(|(name, _)| name.starts_with("Rocket League")).map(|(_, dir)| dir);
    let dir = steam_folder("rocketleague").into_iter().chain(epic).map(|d| d.join("TAGame/Config")).find(|d| d.is_dir())?;
    // The game ignores the second file if the first exists.
    ["TAStatsAPI.ini", "DefaultStatsAPI.ini"].iter().map(|f| dir.join(f)).find(|p| p.is_file())
}

/// Remembers that FastClip was the one who switched the Stats API on.
fn rocket_mark() -> PathBuf {
    util::data_dir().join("rocketleague-was.txt")
}

fn connect_rocket() -> std::result::Result<(), String> {
    let path = rocket_ini().ok_or("Couldn't find Rocket League's Stats API settings on this PC.")?;
    let bad = |e: std::io::Error| format!("Couldn't change Rocket League's settings: {e}");
    let text = std::fs::read_to_string(&path).map_err(bad)?;
    let (new, old) = ini_set(&text, "PacketSendRate", "2").ok_or("Rocket League's Stats API settings look different than expected.")?;
    if old.parse::<f32>().is_ok_and(|n| n > 0.0) {
        return Ok(()); // on already, for some other program
    }
    std::fs::write(&path, new).map_err(bad)?;
    let _ = std::fs::write(rocket_mark(), old);
    Ok(())
}

fn disconnect_rocket() {
    let Ok(old) = std::fs::read_to_string(rocket_mark()) else { return };
    let Some(path) = rocket_ini() else { return };
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    if let Some((new, _)) = ini_set(&text, "PacketSendRate", old.trim()) {
        if std::fs::write(&path, new).is_ok() {
            let _ = std::fs::remove_file(rocket_mark());
        }
    }
}

fn rocket_league(shared: &Arc<Shared>) {
    let on = || shared.config().rule(Game::RocketLeague).on;
    let known = util::data_dir().join("rocketleague-player.txt");
    loop {
        std::thread::sleep(Duration::from_secs(3));
        if !on() {
            continue;
        }
        let ini = rocket_ini().and_then(|p| std::fs::read_to_string(p).ok()).unwrap_or_default();
        let port = ini_set(&ini, "Port", "").and_then(|(_, p)| p.parse().ok()).unwrap_or(49_123u16);
        let Ok(mut s) = TcpStream::connect_timeout(&(Ipv4Addr::LOCALHOST, port).into(), Duration::from_millis(500)) else { continue };
        let _ = s.set_read_timeout(Some(Duration::from_secs(5)));
        let account = util::registry_number(w!("Software\\Valve\\Steam\\ActiveProcess"), w!("ActiveUser"));
        let account = account.filter(|n| *n != 0).map(|n| format!("Steam|{}", 76_561_197_960_265_728 + n as u64));
        let always = std::fs::read_to_string(&known).unwrap_or_default().lines().map(String::from).collect();
        let mut feed = RocketFeed::new(account, always);
        let mut cut = Splitter::default();
        let mut b = [0u8; 16 * 1024];
        while on() {
            let n = match s.read(&mut b) {
                Ok(0) => break,
                Ok(n) => n,
                // Quiet, as in the menus.
                Err(e) if matches!(e.kind(), std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock) => continue,
                Err(_) => break,
            };
            cut.feed(&b[..n], |text| {
                let Some(j) = Json::parse(text) else { return };
                shared.note_once("Rocket League is connected");
                let (seen, news) = feed.read(&j);
                if news {
                    let _ = std::fs::write(&known, feed.always.join("\n"));
                }
                let on = !matches!(j.str("Event"), Some("MatchDestroyed"));
                shared.scene(Game::RocketLeague, on.then(|| feed.scene()).filter(|s| !s.mode.is_empty()));
                if !seen.is_empty() {
                    shared.happened(Game::RocketLeague, &seen, None, now());
                }
            });
        }
    }
}

pub fn ago(t: i64, secs: f64) -> i64 {
    t - (secs * SEC as f64) as i64
}
