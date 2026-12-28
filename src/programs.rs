//! Tells games apart from the programs that come with them, by their file names.

/// Parts of a name that give away a launcher, helper or tool. "crash" alone isn't enough: it is
/// also how Crash Bandicoot's programs begin.
const PARTS: [&str; 17] = [
    "launcher", "crashhandler", "crashreport", "crashpad", "crashsender", "crashdump", "crashservice", "crashupload", "crash_",
    "setup", "install", "updater", "redist", "easyanticheat", "battleye", "helper", "webview",
];

const WHOLE: [&str; 13] = [
    "crash", "leagueclient", "leagueclientux", "leagueclientuxrender", "riotclientservices", "riotclientux", "riot client",
    "steam", "steamwebhelper", "wallpaper32", "wallpaper64", "ui32", "obs64",
];

/// Programs that come with games without being one: launchers, helpers and tools.
pub fn helper(exe: &str) -> bool {
    let file = exe.rsplit(['\\', '/']).next().unwrap_or(exe).to_lowercase();
    let stem = file.strip_suffix(".exe").unwrap_or(&file);
    PARTS.iter().any(|p| stem.contains(p)) || WHOLE.contains(&stem)
}
