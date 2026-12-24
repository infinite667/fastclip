//! What the newest version is, as `download/latest.txt` in the repository tells it.

#[derive(Clone, Debug, PartialEq)]
pub struct Release {
    pub version: String,
    /// The commit that holds its installer, so that the file can't change under the checksum.
    pub commit: String,
    pub sha256: String,
    /// What's new, in one line.
    pub news: String,
}

impl Release {
    pub fn parse(text: &str) -> Option<Release> {
        let get = |key: &str| text.lines().filter_map(|l| l.split_once('=')).find(|(k, _)| k.trim() == key).map(|(_, v)| v.trim().to_string());
        let hex = |s: String, n: usize| (s.len() == n && s.bytes().all(|b| b.is_ascii_hexdigit())).then(|| s.to_ascii_lowercase());
        let version = get("version")?;
        number(&version)?;
        Some(Release { version, commit: hex(get("commit")?, 40)?, sha256: hex(get("sha256")?, 64)?, news: get("news").unwrap_or_default() })
    }

    pub fn is_newer_than(&self, version: &str) -> bool {
        number(&self.version) > number(version)
    }
}

/// "0.10.2" as numbers, so that it comes after "0.9".
fn number(v: &str) -> Option<[u32; 3]> {
    let mut n = [0; 3];
    for (i, p) in v.split('.').enumerate() {
        *n.get_mut(i)? = p.parse().ok()?;
    }
    Some(n)
}
