//! Which programs are games, and what they are called.
//!
//! Games added by hand come first. Steam and Epic keep lists of what is installed, other stores and
//! publishers have a folder of their own, and Windows notes down the games it recognises for its
//! own Game Bar.
use super::feeds::epic_games;
use super::util;
use fastclip::config::Config;
use std::path::{Path, PathBuf};
use windows::core::{w, HSTRING, PWSTR};
use windows::Win32::System::Registry::*;

pub struct Installed {
    pub name: String,
    /// The game's folder, or its program if that is all there is to go by.
    path: String,
}

/// Every Steam library on this PC, up to and including "steamapps".
pub fn steam_libraries() -> Vec<PathBuf> {
    let Some(steam) = util::registry_text(w!("Software\\Valve\\Steam"), w!("SteamPath")) else { return Vec::new() };
    let text = std::fs::read_to_string(Path::new(&steam).join("steamapps/libraryfolders.vdf")).unwrap_or_default();
    let mut all = vec![Path::new(&steam).join("steamapps")];
    for p in text.lines().filter_map(|l| vdf(l, "path")) {
        let p = Path::new(&p.replace("\\\\", "\\")).join("steamapps");
        if plain(&p) != plain(&all[0]) {
            all.push(p);
        }
    }
    all
}

/// Reads `"key"    "value"`, as Steam writes it.
fn vdf(line: &str, key: &str) -> Option<String> {
    let mut q = line.split('"').skip(1).step_by(2);
    (q.next()? == key).then(|| q.next().map(String::from))?
}

/// Paths come with either slash and in any case.
fn plain(p: &Path) -> String {
    p.to_string_lossy().replace('/', "\\").trim_end_matches('\\').to_lowercase()
}

fn steam_games() -> Vec<Installed> {
    let mut v = Vec::new();
    for lib in steam_libraries() {
        for f in std::fs::read_dir(&lib).into_iter().flatten().flatten() {
            if f.path().extension().is_none_or(|e| e != "acf") {
                continue;
            }
            let text = std::fs::read_to_string(f.path()).unwrap_or_default();
            let get = |k| text.lines().find_map(|l| vdf(l, k));
            let (Some(name), Some(dir)) = (get("name"), get("installdir")) else { continue };
            // Steam installs its own runtimes like games.
            if !tool(&name) {
                v.push(Installed { path: plain(&lib.join("common").join(dir)), name });
            }
        }
    }
    v
}

/// The programs Windows itself treats as games.
fn windows_games() -> Vec<String> {
    let mut v = Vec::new();
    unsafe {
        let mut root = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, w!("System\\GameConfigStore\\Children"), None, KEY_READ, &mut root).is_err() {
            return v;
        }
        for i in 0.. {
            let (mut b, mut n) = ([0u16; 256], 256);
            if RegEnumKeyExW(root, i, Some(PWSTR(b.as_mut_ptr())), &mut n, None, None, None, None).is_err() {
                break;
            }
            let key = format!("System\\GameConfigStore\\Children\\{}", String::from_utf16_lossy(&b[..n as usize]));
            v.extend(util::registry_text(windows::core::PCWSTR(HSTRING::from(key).as_ptr()), w!("MatchedExeFullPath")));
        }
        let _ = RegCloseKey(root);
    }
    v
}

/// Games whose files don't say their proper name.
const KNOWN: [(&str, &str); 5] = [
    ("cs2", "Counter-Strike 2"),
    ("League of Legends", "League of Legends"),
    ("dota2", "Dota 2"),
    ("RocketLeague", "Rocket League"),
    ("VALORANT-Win64-Shipping", "VALORANT"),
];

pub fn known(exe: &str) -> Option<&'static str> {
    let stem = Path::new(exe).file_stem()?.to_string_lossy().into_owned();
    KNOWN.iter().find(|(e, _)| e.eq_ignore_ascii_case(&stem)).map(|(_, name)| *name)
}

/// Programs that come with games without being one: launchers, helpers and tools.
fn helper(exe: &str) -> bool {
    let stem = Path::new(exe).file_stem().map(|s| s.to_string_lossy().to_lowercase()).unwrap_or_default();
    ["launcher", "crash", "setup", "install", "updater", "redist", "easyanticheat", "battleye", "helper", "webview"].iter().any(|p| stem.contains(p))
        || ["leagueclient", "leagueclientux", "leagueclientuxrender", "riotclientservices", "riotclientux", "riot client", "steam", "steamwebhelper", "wallpaper32", "wallpaper64", "ui32", "obs64"].contains(&stem.as_str())
}

/// Things that stores sell next to games.
fn tool(name: &str) -> bool {
    ["Steamworks", "Proton", "Steam Linux", "Wallpaper Engine", "SteamVR", "Soundpad", "Blender", "OBS Studio", "3DMark", "Lossless Scaling", "Aseprite", "RPG Maker"]
        .iter()
        .any(|t| name.starts_with(t))
}

/// Folders in which every subfolder is a game.
const SHELVES: [&str; 9] = [
    "\\xboxgames\\", "\\riot games\\", "\\ubisoft game launcher\\games\\", "\\ea games\\", "\\origin games\\",
    "\\gog galaxy\\games\\", "\\gog games\\", "\\amazon games\\library\\", "\\rockstar games\\",
];

fn on_shelf(exe: &str) -> Option<String> {
    let low = exe.to_lowercase();
    // Lowering the case can change a path's length in some languages.
    let from = SHELVES.iter().find_map(|s| low.find(s).map(|i| i + s.len())).filter(|_| low.len() == exe.len())?;
    let (name, _) = exe.get(from..)?.split_once('\\')?;
    (!name.to_lowercase().contains("client") && !tool(name)).then(|| name.to_string())
}

/// Programs that many things run on, so only the window's title tells what it is.
pub fn shared_runtime(exe: &str) -> bool {
    let stem = Path::new(exe).file_stem().map(|s| s.to_string_lossy().to_lowercase()).unwrap_or_default();
    ["javaw", "java"].contains(&stem.as_str())
}

/// The name of the game a running program belongs to, if it is one.
pub fn name(cfg: &Config, exe: &str, title: &str) -> Option<String> {
    if exe.is_empty() {
        return None;
    }
    let same = |a: &str| plain(Path::new(a)) == plain(Path::new(exe));
    if let Some(g) = cfg.games.iter().find(|g| !g.exe.is_empty() && same(&g.exe)) {
        return Some(g.name.clone());
    }
    if let Some(n) = known(exe) {
        return Some(n.into());
    }
    if title.starts_with("Minecraft") {
        return Some("Minecraft".into());
    }
    if helper(exe) {
        return None;
    }
    find(&installed(), exe).map(|g| g.name.clone()).or_else(|| on_shelf(exe))
}

/// Programs with a window of their own right now, for adding one as a game: name and path.
pub fn running() -> Vec<(String, String)> {
    use super::recorder::{program_name, program_path, window_title};
    use windows::Win32::Foundation::*;
    use windows::Win32::UI::WindowsAndMessaging::*;
    unsafe extern "system" fn add(w: HWND, list: LPARAM) -> windows::core::BOOL {
        unsafe {
            let list = &mut *(list.0 as *mut Vec<(String, String)>);
            let tool = GetWindowLongW(w, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW.0 != 0;
            let title = window_title(w);
            if IsWindowVisible(w).as_bool() && !tool && !title.is_empty() && GetWindow(w, GW_OWNER).is_err() {
                let mut pid = 0;
                GetWindowThreadProcessId(w, Some(&mut pid));
                let exe = program_path(pid);
                let low = exe.to_lowercase();
                // Windows' own settings and shell windows are always there.
                if !low.is_empty() && !low.contains("\\windows\\") && !list.iter().any(|p| p.1 == exe) {
                    let name = if shared_runtime(&exe) { super::recorder::clean(&title) } else { program_name(&exe, &title) };
                    if name != "Desktop" && !name.is_empty() {
                        list.push((name, exe));
                    }
                }
            }
        }
        true.into()
    }
    let mut v = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(add), LPARAM(&mut v as *mut _ as isize));
    }
    v.sort_by_key(|p: &(String, String)| p.0.to_lowercase());
    v
}

pub fn installed() -> Vec<Installed> {
    let mut v = steam_games();
    v.extend(epic_games().into_iter().map(|(name, dir)| Installed { name, path: plain(&dir) }));
    for exe in windows_games() {
        let path = PathBuf::from(&exe);
        if find(&v, &exe).is_none() && !helper(&exe) && path.is_file() {
            v.push(Installed { name: super::recorder::program_name(&exe, ""), path: plain(&path) });
        }
    }
    v.retain(|g| !g.name.is_empty());
    v
}

/// The game that a running program belongs to.
fn find<'a>(all: &'a [Installed], exe: &str) -> Option<&'a Installed> {
    let exe = plain(Path::new(exe));
    all.iter().find(|g| exe.strip_prefix(&g.path).is_some_and(|rest| rest.is_empty() || rest.starts_with('\\')))
}
