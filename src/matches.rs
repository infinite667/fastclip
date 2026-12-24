//! Whole-match recordings: what they are called, and how many of them are kept.
use std::path::{Path, PathBuf};

pub const LABEL: &str = "Full match";
/// The setting that never deletes any.
pub const ALL: u32 = 1000;

/// Whether FastClip made this file and nobody has renamed it since, as in
/// "VALORANT 2026-12-24 15-00-00 Full match (2).mp4".
fn ours(path: &Path) -> bool {
    let n = crate::names::of(path);
    let count = |s: &str| s.strip_prefix(" (").and_then(|s| s.strip_suffix(')')).is_some_and(|c| c.parse::<u32>().is_ok());
    path.extension().is_some_and(|e| e == "mp4") && !n.stamp.is_empty() && n.what.strip_prefix(LABEL).is_some_and(|r| r.is_empty() || count(r))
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
