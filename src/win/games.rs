//! Which programs are games, and what they are called.
//!
//! Steam and Epic keep lists of what is installed. For the rest, Windows notes down the games it
//! recognises for its own Game Bar.
use super::feeds::epic_games;
use super::util;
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
            if !["Steamworks", "Proton", "Steam Linux"].iter().any(|t| name.starts_with(t)) {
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

/// The name of the game a running program belongs to, if it is one.
pub fn name(exe: &str) -> Option<String> {
    known(exe).map(String::from).or_else(|| find(&installed(), exe).map(|g| g.name.clone()))
}

pub fn installed() -> Vec<Installed> {
    let mut v = steam_games();
    v.extend(epic_games().into_iter().map(|(name, dir)| Installed { name, path: plain(&dir) }));
    for exe in windows_games() {
        let path = PathBuf::from(&exe);
        if find(&v, &exe).is_none() && path.is_file() {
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
