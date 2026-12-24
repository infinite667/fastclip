//! Whole-match recordings: what they are called, and how many of them are kept.
use std::path::{Path, PathBuf};

pub const LABEL: &str = "Full match";
/// The setting that never deletes any.
pub const ALL: u32 = 1000;

/// Whether FastClip made this file and nobody has renamed it since, as in
/// "VALORANT 2026-12-24 15-00-00 Full match (2).mp4".
fn ours(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else { return false };
    let Some(name) = name.strip_suffix(".mp4") else { return false };
    let name = match name.rsplit_once(" (") {
        Some((n, count)) if count.strip_suffix(')').is_some_and(|c| c.parse::<u32>().is_ok()) => n,
        _ => name,
    };
    let game = path.parent().and_then(|d| d.file_name()).and_then(|n| n.to_str()).unwrap_or("");
    let stamp = name.strip_suffix(LABEL).and_then(|n| n.strip_prefix(game)).map(str::trim).unwrap_or("");
    stamp.len() == 19 && stamp.chars().enumerate().all(|(i, c)| if [4, 7, 13, 16].contains(&i) { c == '-' } else if i == 10 { c == ' ' } else { c.is_ascii_digit() })
}

/// The matches beyond the newest `keep`, over all games.
pub fn surplus(library: &Path, keep: u32) -> Vec<PathBuf> {
    if keep >= ALL {
        return Vec::new();
    }
    let games = std::fs::read_dir(library).into_iter().flatten().flatten();
    let mut all: Vec<_> = games
        .flat_map(|g| std::fs::read_dir(g.path()).into_iter().flatten().flatten())
        .filter(|f| ours(&f.path()))
        .filter_map(|f| Some((f.metadata().ok()?.modified().ok()?, f.path())))
        .collect();
    all.sort_by(|a, b| b.cmp(a));
    all.into_iter().skip(keep as usize).map(|(_, p)| p).collect()
}
