//! A small JSON reader: the games' feeds are simple, and this keeps FastClip light.
#[derive(Debug, Clone, PartialEq)]
pub enum Json {
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    List(Vec<Json>),
    Map(Vec<(String, Json)>),
}

impl Json {
    pub fn parse(s: &str) -> Option<Json> {
        let mut p = Parser { b: s.trim_start_matches('\u{feff}').as_bytes(), at: 0 };
        let v = p.value(0)?;
        p.space();
        (p.at == p.b.len()).then_some(v)
    }

    /// Looks up a path such as "player.match_stats.kills".
    pub fn at(&self, path: &str) -> Option<&Json> {
        path.split('.').try_fold(self, |v, k| match v {
            Json::Map(m) => m.iter().find(|(n, _)| n == k).map(|(_, v)| v),
            _ => None,
        })
    }
    pub fn str(&self, path: &str) -> Option<&str> {
        match self.at(path)? {
            Json::Str(s) => Some(s),
            _ => None,
        }
    }
    pub fn num(&self, path: &str) -> Option<f64> {
        match self.at(path)? {
            Json::Num(n) => Some(*n),
            _ => None,
        }
    }
    pub fn list(&self, path: &str) -> &[Json] {
        match self.at(path) {
            Some(Json::List(l)) => l,
            _ => &[],
        }
    }
}

struct Parser<'a> {
    b: &'a [u8],
    at: usize,
}

impl Parser<'_> {
    fn space(&mut self) {
        while self.b.get(self.at).is_some_and(|c| c.is_ascii_whitespace()) {
            self.at += 1;
        }
    }
    fn eat(&mut self, s: &str) -> Option<()> {
        self.b[self.at..].starts_with(s.as_bytes()).then(|| self.at += s.len())
    }
    fn value(&mut self, depth: u32) -> Option<Json> {
        if depth > 64 {
            return None;
        }
        self.space();
        match self.b.get(self.at)? {
            b'n' => self.eat("null").map(|_| Json::Null),
            b't' => self.eat("true").map(|_| Json::Bool(true)),
            b'f' => self.eat("false").map(|_| Json::Bool(false)),
            b'"' => self.string().map(Json::Str),
            b'[' => {
                self.at += 1;
                let mut v = Vec::new();
                loop {
                    self.space();
                    if self.eat("]").is_some() {
                        return Some(Json::List(v));
                    }
                    if !v.is_empty() {
                        self.eat(",")?;
                    }
                    v.push(self.value(depth + 1)?);
                }
            }
            b'{' => {
                self.at += 1;
                let mut v = Vec::new();
                loop {
                    self.space();
                    if self.eat("}").is_some() {
                        return Some(Json::Map(v));
                    }
                    if !v.is_empty() {
                        self.eat(",")?;
                        self.space();
                    }
                    let k = self.string()?;
                    self.space();
                    self.eat(":")?;
                    v.push((k, self.value(depth + 1)?));
                }
            }
            _ => {
                let start = self.at;
                while self.b.get(self.at).is_some_and(|c| c.is_ascii_digit() || b"+-.eE".contains(c)) {
                    self.at += 1;
                }
                std::str::from_utf8(&self.b[start..self.at]).ok()?.parse().ok().map(Json::Num)
            }
        }
    }
    fn hex(&mut self) -> Option<u32> {
        let h = std::str::from_utf8(self.b.get(self.at..self.at + 4)?).ok()?;
        self.at += 4;
        u32::from_str_radix(h, 16).ok()
    }
    fn string(&mut self) -> Option<String> {
        self.eat("\"")?;
        let mut out = Vec::new();
        loop {
            let c = *self.b.get(self.at)?;
            self.at += 1;
            match c {
                b'"' => return String::from_utf8(out).ok(),
                b'\\' => {
                    let e = *self.b.get(self.at)?;
                    self.at += 1;
                    let ch = match e {
                        b'n' => '\n',
                        b't' => '\t',
                        b'r' => '\r',
                        b'b' => '\u{8}',
                        b'f' => '\u{c}',
                        b'u' => {
                            let mut n = self.hex()?;
                            if (0xd800..0xdc00).contains(&n) && self.eat("\\u").is_some() {
                                let low = self.hex()?;
                                n = 0x10000 + ((n - 0xd800) << 10) + low.checked_sub(0xdc00)?;
                            }
                            char::from_u32(n).unwrap_or('\u{fffd}')
                        }
                        c => c as char,
                    };
                    out.extend(ch.encode_utf8(&mut [0; 4]).as_bytes());
                }
                c => out.push(c),
            }
        }
    }
}
