//! What clips are called: "League of Legends 2026-12-24 15-21-08 Swiftplay, Ahri, Penta kill.mp4".
use std::path::Path;

/// A clip's name, taken apart again.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Named {
    /// "Penta kill".
    pub what: String,
    /// "Ahri", or whatever else is known.
    pub who: String,
    /// "Swiftplay".
    pub mode: String,
    /// "2026-12-24 15-21-08", for names that FastClip gave.
    pub stamp: String,
}

/// Looks like "2026-12-24 15-21-08".
fn is_stamp(s: &str) -> bool {
    s.len() == 19 && s.chars().enumerate().all(|(i, c)| match i {
        4 | 7 | 13 | 16 => c == '-',
        10 => c == ' ',
        _ => c.is_ascii_digit(),
    })
}

/// Reads a file's name, without its ending. A name that someone typed is kept as it is.
pub fn read(stem: &str, game: &str) -> Named {
    let t = stem.strip_prefix(game).map(str::trim).filter(|s| !s.is_empty()).unwrap_or(stem);
    let (Some(stamp), Some(rest)) = (t.get(..19).filter(|s| is_stamp(s)), t.get(19..)) else {
        return Named { what: t.into(), ..Named::default() };
    };
    let mut parts = rest.trim().rsplitn(3, ", ");
    let mut next = || parts.next().unwrap_or("").to_string();
    let (what, who, mode) = (next(), next(), next());
    // Clips from the button had no word for it before version 0.4.
    let what = match what.as_str() {
        "" => "Clip".into(),
        w if w.starts_with("cut") || w.starts_with('(') => format!("Clip {w}"),
        _ => what,
    };
    Named { what, who, mode, stamp: stamp.into() }
}

impl Named {
    /// "Penta kill, Ahri".
    pub fn title(&self) -> String {
        if self.who.is_empty() { self.what.clone() } else { format!("{}, {}", self.what, self.who) }
    }
}

/// The same for a file in its game's folder.
pub fn of(path: &Path) -> Named {
    let game = path.parent().and_then(|d| d.file_name()).and_then(|n| n.to_str()).unwrap_or("");
    read(path.file_stem().and_then(|n| n.to_str()).unwrap_or(""), game)
}

/// Whether renaming `from` to `to` would run into another file. Windows ignores capitals, so
/// "ace.mp4" is there already when it is about to become "Ace.mp4", but that is the same file.
pub fn taken(from: &Path, to: &Path) -> bool {
    let same = || Some(from.canonicalize().ok()? == to.canonicalize().ok()?);
    to.exists() && same() != Some(true)
}
