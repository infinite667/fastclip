//! The settings: a menu on the left, and a page of rows for each entry.
use super::*;
use fastclip::config::QUALITIES;

type Items = Vec<(String, Do, bool)>;

/// What a row has on its right.
enum Ctl<'a> {
    Toggle(bool, Do),
    /// One of several, and how wide they are together.
    One(Items, f32),
    /// Any of several.
    Any(Items),
    Step(u32, Box<dyn Fn(u32) -> Do + 'a>),
    Button(String, Do),
    Key(Key, String, bool),
}

struct Row<'a> {
    name: String,
    about: String,
    ctl: Ctl<'a>,
}

fn row<'a>(name: &str, about: &str, ctl: Ctl<'a>) -> Row<'a> {
    Row { name: name.into(), about: about.into(), ctl }
}

fn items<T: Copy + PartialEq>(v: &[(&str, T)], now: T, make: impl Fn(T) -> Do) -> Items {
    v.iter().map(|(l, x)| (l.to_string(), make(*x), *x == now)).collect()
}

impl Ui {
    pub fn settings_menu(&mut self, d: &mut Draw, side: R) {
        self.brand(d, side);
        self.back(d, 70.0, "Back to clips");
        let mut y = 104.0;
        self.menu_title(d, &mut y, "Recording");
        for (name, p) in [("Clip button", Page::Button), ("Full matches", Page::Matches), ("Video", Page::Video), ("Sound", Page::Sound)] {
            let on = self.page == p;
            self.menu_row(d, &mut y, name, "", on, Do::Page(p));
        }
        self.menu_title(d, &mut y, "Highlights by game");
        let mut games: Vec<(String, &str)> = GAMES.iter().zip(&self.cfg.rules).map(|(g, r)| (g.name().to_string(), if r.on { "Auto" } else { "Off" })).collect();
        let mut more: Vec<String> = self.cfg.games.iter().map(|g| g.name.clone()).filter(|n| GAMES.iter().all(|g| g.name() != n)).collect();
        // A game that is only being looked at should be in the menu too.
        if let Page::Game(n) = &self.page {
            if GAMES.iter().all(|g| g.name() != n) && !more.contains(n) {
                more.push(n.clone());
            }
        }
        more.sort_by_key(|n| n.to_lowercase());
        games.extend(more.into_iter().map(|n| (n, "")));
        let mut rows: Vec<_> = games
            .into_iter()
            .map(|(name, end)| {
                let p = Page::Game(name.clone());
                (name, end.to_string(), self.page == p, Do::Page(p))
            })
            .collect();
        rows.push(("+  Add a game".into(), String::new(), self.page == Page::Add, Do::Page(Page::Add)));
        self.menu_list(d, y, side.bottom() - 60.0 - self.update_height(), rows);
        self.update_card(d, side.bottom() - 64.0);
        let mut y = side.bottom() - 52.0;
        let on = self.page == Page::General;
        self.menu_row(d, &mut y, "General", "", on, Do::Page(Page::General));
    }

    pub fn settings_view(&mut self, d: &mut Draw, a: R) {
        d.clip_begin(a);
        let w = 720.0f32.min(a.w - 64.0);
        let mut at = r(a.x + (a.w - w) / 2.0, a.y + 30.0 - self.scroll, w, 0.0);
        match self.page.clone() {
            Page::Button => self.button_page(d, &mut at),
            Page::Matches => self.matches_page(d, &mut at),
            Page::Video => self.video_page(d, &mut at),
            Page::Sound => self.sound_page(d, &mut at),
            Page::Add => self.add_page(d, &mut at),
            Page::General => self.general_page(d, &mut at),
            Page::Game(name) => match GAMES.iter().position(|g| g.name() == name) {
                Some(i) => self.known_game_page(d, &mut at, i),
                None => self.other_game_page(d, &mut at, &name),
            },
        }
        self.content = at.y + self.scroll - a.y + 20.0;
        self.scroll_bar(d, a);
        d.clip_end();
    }

    fn page_title(&mut self, d: &mut Draw, at: &mut R, title: &str, about: &str) {
        d.text(title, r(at.x, at.y, at.w, 34.0), font(24.0, 700), ink::TEXT);
        d.para(about, r(at.x, at.y + 40.0, at.w, 44.0), font(14.0, 400), ink::SOFT);
        at.y += if d.width(about, font(14.0, 400)) > at.w { 98.0 } else { 78.0 };
    }

    fn group_title(&mut self, d: &mut Draw, at: &mut R, t: &str) {
        d.text(t, r(at.x, at.y + 8.0, at.w, 24.0), font(15.0, 700), ink::TEXT);
        at.y += 42.0;
    }

    fn rows(&mut self, d: &mut Draw, at: &mut R, rows: Vec<Row>) {
        let ht = |r: &Row| if r.about.is_empty() { 56.0 } else { 68.0 };
        let total: f32 = rows.iter().map(ht).sum();
        d.round(r(at.x, at.y, at.w, total), 12.0, ink::PANEL);
        let (x, right) = (at.x + 20.0, at.right() - 20.0);
        for (i, row) in rows.into_iter().enumerate() {
            let h = ht(&row);
            if i > 0 {
                d.fill(r(x, at.y, right - x, 1.0), ink::LINE);
            }
            let cy = at.y + (h - 34.0) / 2.0;
            let used = match row.ctl {
                Ctl::Toggle(on, act) => {
                    self.toggle(d, right, cy + 5.0, on, act);
                    44.0
                }
                Ctl::One(v, w) => {
                    self.segments(d, r(right - w, cy, w, 34.0), &v);
                    w
                }
                Ctl::Any(v) => {
                    let n = v.len() as f32;
                    for (k, (label, act, on)) in v.into_iter().enumerate() {
                        let b = r(right - (n - k as f32) * 98.0 + 6.0, cy, 92.0, 34.0);
                        d.round(b, 8.0, if on { ink::AMBER } else if self.hot(&act) { ink::HOVER } else { ink::RAISED });
                        d.text(&label, b, font(13.0, 600).center(), if on { ink::ON_AMBER } else { ink::SOFT });
                        self.hit(b, act);
                    }
                    n * 98.0
                }
                Ctl::Step(secs, make) => {
                    self.stepper(d, r(right - 164.0, cy, 164.0, 34.0), secs, make, false);
                    164.0
                }
                Ctl::Button(label, act) => {
                    let w = d.width(&label, font(13.5, 600)) + 32.0;
                    self.button(d, r(right - w, cy, w, 34.0), &label, act, false);
                    w
                }
                Ctl::Key(k, set, taken) => {
                    let b = r(right - 164.0, cy, 164.0, 34.0);
                    let on = self.listening == Some(k);
                    d.round(b, 8.0, if self.hot(&Do::Listen(k)) { ink::HOVER } else { ink::RAISED });
                    if on || taken {
                        d.outline(b, 8.0, if on { ink::AMBER } else { ink::RED }, 1.5);
                    }
                    d.text(if on { "Press a key" } else { &set }, b, font(13.5, 600).center(), if on { ink::AMBER } else { ink::TEXT });
                    self.hit(b, Do::Listen(k));
                    164.0
                }
            };
            let room = right - x - used - 16.0;
            if row.about.is_empty() {
                d.text(&row.name, r(x, at.y, room, h), font(14.5, 600), ink::TEXT);
            } else {
                d.text(&row.name, r(x, at.y + 12.0, room, 22.0), font(14.5, 600), ink::TEXT);
                d.text(&row.about, r(x, at.y + 34.0, room, 20.0), font(13.0, 400), ink::SOFT);
            }
            at.y += h;
        }
        at.y += 22.0;
    }

    fn button_page(&mut self, d: &mut Draw, at: &mut R) {
        let c = self.cfg.clone();
        self.page_title(d, at, "Clip button", "FastClip always holds the last moments of your screen. Press the button to keep them, in a game or anywhere else.");
        let card = r(at.x, at.y, at.w, 156.0);
        d.round(card, 12.0, ink::PANEL);
        d.text("How far back should it go?", r(at.x + 20.0, at.y + 16.0, at.w - 40.0, 24.0), font(14.5, 600), ink::TEXT);
        self.stepper(d, r(at.x + 20.0, at.y + 56.0, 236.0, 52.0), c.seconds, Do::Length, true);
        let (px, pw) = (at.x + 280.0, (at.w - 300.0 - 24.0) / 4.0);
        for (i, s) in [15, 30, 60, 120, 300, 600, 1800, 3600].into_iter().enumerate() {
            let b = r(px + (i % 4) as f32 * (pw + 8.0), at.y + 50.0 + (i / 4) as f32 * 36.0, pw, 30.0);
            let act = Do::Length(s);
            let on = c.seconds == s;
            d.round(b, 7.0, if on { ink::AMBER } else if self.hot(&act) { ink::HOVER } else { ink::RAISED });
            d.text(&short(s), b, font(13.0, 600).center(), if on { ink::ON_AMBER } else { ink::TEXT });
            self.hit(b, act);
        }
        let mb = c.hold_seconds() as u64 * (c.usual_ceiling() as u64 + 192_000) / 8;
        let place = if c.in_memory { "of memory" } else { "of disk space, which is reused over and over" };
        d.text(&format!("Takes up to {} {place}.", megabytes(mb)), r(at.x + 20.0, at.y + 124.0, at.w - 40.0, 20.0), font(13.0, 400), ink::FAINT);
        at.y += card.h + 22.0;
        let t = self.status.taken;
        let key = |i: u32, k: Key, name: &str, about: String, set: &str| {
            let taken = t >> i & 1 == 1;
            let about = if taken { "Another program uses this key. Pick a different one.".to_string() } else { about };
            row(name, &about, Ctl::Key(k, set.to_string(), taken))
        };
        let v = vec![
            key(0, Key::Clip, "Save a clip", format!("Keeps the last {}.", short(c.seconds)), &c.hk_clip),
            key(1, Key::Quick, "Save a short clip", format!("Keeps the last {}.", short(c.quick_seconds)), &c.hk_quick),
            row("Short clip length", "", Ctl::Step(c.quick_seconds, Box::new(Do::QuickLength))),
            key(2, Key::Record, "Record", "Starts recording, and stops it again.".to_string(), &c.hk_record),
        ];
        self.rows(d, at, v);
    }

    fn matches_page(&mut self, d: &mut Draw, at: &mut R) {
        self.page_title(d, at, "Full matches", "A copy of the whole match, next to its highlights. It ends when the match or the game does, or when you've been away from the game for two minutes.");
        let keep = items(&[("Off", 0), ("3", 3), ("10", 10), ("All", matches::ALL)], self.cfg.matches, Do::Matches);
        let about = if matches!(self.cfg.matches, 0 | matches::ALL) { "" } else { "Older ones are deleted, unless you rename them." };
        self.rows(d, at, vec![row("How many to keep", about, Ctl::One(keep, 300.0))]);
        let gb = self.cfg.usual_ceiling() as f32 / 1e6 * 0.45;
        d.text(&format!("Up to {gb:.0} GB an hour at the current video quality, and usually less."), r(at.x, at.y - 8.0, at.w, 20.0), font(13.0, 400), ink::FAINT);
        at.y += 20.0;
    }

    fn video_page(&mut self, d: &mut Draw, at: &mut R) {
        let c = self.cfg.clone();
        self.page_title(d, at, "Video", "The graphics card's own video chip does the work. If a game still runs slower, 720p or 30 frames a second is lighter.");
        let quality: Items = QUALITIES.iter().enumerate().map(|(i, q)| (q.name.to_string(), Do::Quality(i), c.quality == i)).collect();
        let most = c.usual_ceiling() as u64 * 60 / 8;
        let mut v = vec![
            row("Quality", &format!("At most {} a minute. Calm scenes take less.", megabytes(most)), Ctl::One(quality, 340.0)),
            row("Resolution", "", Ctl::One(items(&[("720p", 720), ("1080p", 1080), ("1440p", 1440), ("Native", 0)], c.height, Do::Height), 340.0)),
            row("Frames per second", "", Ctl::One(items(&[("30", 30), ("60", 60), ("120", 120)], c.fps, Do::Fps), 240.0)),
        ];
        if self.displays > 1 {
            let n = self.displays.min(4) as u32;
            let v2: Items = (0..n).map(|i| (if i == 0 { "Main".into() } else { (i + 1).to_string() }, Do::Display(i), c.display == i)).collect();
            v.push(row("Screen", "", Ctl::One(v2, 70.0 * n as f32)));
        }
        v.push(row("Watermark", "A small FastClip mark in the bottom left corner.", Ctl::Toggle(c.watermark, Do::Watermark)));
        self.rows(d, at, v);
    }

    fn sound_page(&mut self, d: &mut Draw, at: &mut R) {
        self.page_title(d, at, "Sound", "Everything you hear is recorded along with the picture.");
        let v = vec![
            row("Record my microphone", "Mixed in with the game.", Ctl::Toggle(self.cfg.mic, Do::Mic)),
            row("Play a sound when a clip is saved", "", Ctl::Toggle(self.cfg.chime, Do::Chime)),
        ];
        self.rows(d, at, v);
    }

    fn general_page(&mut self, d: &mut Draw, at: &mut R) {
        let c = self.cfg.clone();
        self.page_title(d, at, "General", "How FastClip runs, and where your clips go.");
        let place = items(&[("Disk", false), ("Memory", true)], c.in_memory, Do::InMemory);
        let folder = c.folder.display().to_string();
        let v = vec![
            row("Start with Windows", "Sits in the tray, ready before you play.", Ctl::Toggle(self.autostart, Do::Autostart)),
            row("Only while a game is in front", "Rests the rest of the time, so your desktop isn't recorded.", Ctl::Toggle(c.games_only, Do::GamesOnly)),
            row("Hold the last moments in", "Disk keeps memory use tiny however far back you go.", Ctl::One(place, 170.0)),
            row("Clips folder", &folder, Ctl::Button("Change".into(), Do::Folder)),
        ];
        self.rows(d, at, v);
        self.group_title(d, at, "Updates");
        let busy = self.status.matched || self.status.recording;
        let look = || Ctl::Button("Check now".into(), Do::Look);
        let (name, about, ctl) = match &self.update {
            Update::Out(v) if busy => (format!("FastClip {} is out", v.version), "You can update when this recording is over.".into(), look()),
            Update::Out(v) => (format!("FastClip {} is out", v.version), v.news.clone(), Ctl::Button("Update".into(), Do::Update)),
            Update::Coming(v, p) => (format!("Getting FastClip {}", v.version), format!("{}%", p.load(Relaxed)), look()),
            Update::Installing => ("Installing".into(), "FastClip will reopen by itself.".into(), look()),
            Update::Looking => (format!("FastClip {}", update::VERSION), "Looking for a new version...".into(), look()),
            Update::Newest => (format!("FastClip {}", update::VERSION), "This is the newest version.".into(), look()),
            Update::Failed(e) => (format!("FastClip {}", update::VERSION), e.clone(), look()),
            Update::Unknown => (format!("FastClip {}", update::VERSION), "Updates come from FastClip's page on GitHub.".into(), look()),
        };
        let v = vec![
            row(&name, &about, ctl),
            row("Tell me about new versions", "Looks on GitHub twice a day. Nothing about you or your clips is sent.", Ctl::Toggle(c.updates, Do::TellUpdates)),
        ];
        self.rows(d, at, v);
        let engine = self.engine.trim().replace('\n', "  ·  ");
        d.text(&format!("FastClip {}  ·  {engine}", env!("CARGO_PKG_VERSION")), r(at.x, at.y - 8.0, at.w, 20.0), font(12.5, 400), ink::FAINT);
        at.y += 20.0;
    }

    /// The clip button and match rows that every game has.
    fn own_rows(&self, name: &str) -> Vec<Row<'static>> {
        let g = self.cfg.choice(name);
        let set = |g: Choice| Do::Choose(g);
        let own = g.seconds != 0;
        let general = self.cfg.seconds;
        let about = if own { "Used in this game only.".to_string() } else { format!("Follows the clip button: {}.", short(general)) };
        let mut v = vec![row("Its own clip length", &about, Ctl::Toggle(own, set(Choice { seconds: if own { 0 } else { general }, ..g.clone() })))];
        if own {
            let base = g.clone();
            v.push(row("How far back the button goes", "", Ctl::Step(g.seconds, Box::new(move |s| Do::Choose(Choice { seconds: s, ..base.clone() })))));
        }
        let about = if self.cfg.matches == 0 { "Off for all games, under Full matches." } else { "" };
        v.push(row("Record full matches", about, Ctl::Toggle(g.matches && self.cfg.matches > 0, if self.cfg.matches == 0 { Do::Page(Page::Matches) } else { set(Choice { matches: !g.matches, ..g }) })));
        v
    }

    fn known_game_page(&mut self, d: &mut Draw, at: &mut R, i: usize) {
        let game = GAMES[i];
        let rule = self.cfg.rules[i].clone();
        self.page_title(d, at, game.name(), match game {
            Game::League => "Highlights are found through the game's own data. Clips are named by mode, champion and play.",
            Game::Cs2 => "Highlights are found through the game's own data. Clips are named by mode, map and play.",
            Game::Dota => "Highlights are found through the game's own data. Clips are named by hero and play.",
            Game::RocketLeague => "Highlights are found through the game's own data. Clips are named by team size and play.",
        });
        let failed = self.note.clone().filter(|_| self.failed == Some(game) && !rule.on);
        let about = match (game, failed) {
            (_, Some((e, _))) => e,
            (Game::League, _) => "Works on its own while a match is running.".into(),
            (Game::Dota, _) if rule.on => "Now add -gamestateintegration to its launch options in Steam.".into(),
            (_, _) if rule.on => "Set up. If the game is open, restart it once.".into(),
            (Game::RocketLeague, _) => "Switches on the game's own Stats API.".into(),
            _ => "Adds a small FastClip file to the game's settings folder.".to_string(),
        };
        let mut v = vec![row("Save highlights by themselves", &about, Ctl::Toggle(rule.on, Do::Rule(i, Rule { on: !rule.on, ..rule.clone() })))];
        if rule.on {
            let events: Items = game.events().iter().map(|(k, l)| (l.to_string(), Do::Rule(i, rule.flip(*k)), rule.has(*k))).collect();
            v.push(row("What to save", "", Ctl::Any(events)));
            let least: Items = (1..=5).map(|n| (n.to_string(), Do::Rule(i, Rule { least: n, ..rule.clone() }), rule.least == n)).collect();
            v.push(row(&format!("Fewest {} worth a clip", game.events()[0].1.to_lowercase()), "", Ctl::One(least, 240.0)));
            let (a, b) = (rule.clone(), rule.clone());
            v.push(row("Start before the first", "", Ctl::Step(rule.before, Box::new(move |s| Do::Rule(i, Rule { before: s.min(120), ..a.clone() })))));
            v.push(row("Keep going after the last", "", Ctl::Step(rule.after, Box::new(move |s| Do::Rule(i, Rule { after: s.min(120), ..b.clone() })))));
        }
        self.rows(d, at, v);
        self.group_title(d, at, "Clip button and matches");
        let v = self.own_rows(game.name());
        self.rows(d, at, v);
    }

    fn other_game_page(&mut self, d: &mut Draw, at: &mut R, name: &str) {
        let tip = format!("This game doesn't report kills to other programs, so highlights aren't automatic. Press {} right after a good moment.", self.cfg.hk_clip);
        self.page_title(d, at, name, &tip);
        let v = self.own_rows(name);
        self.rows(d, at, v);
        let g = self.cfg.choice(name);
        if !g.exe.is_empty() {
            self.rows(d, at, vec![row("Added by you", &g.exe, Ctl::Button("Remove".into(), Do::Forget(name.into())))]);
        }
    }

    fn add_page(&mut self, d: &mut Draw, at: &mut R) {
        self.page_title(d, at, "Add a game", "Steam, Epic, Xbox, Riot and most other games are found by themselves. If one isn't, start it and pick it here.");
        let (found, running) = self
            .found
            .get_or_insert_with(|| {
                let mut v: Vec<String> = games::installed().into_iter().map(|g| g.name).filter(|n| GAMES.iter().all(|g| g.name() != n)).collect();
                v.sort_by_key(|n| n.to_lowercase());
                v.dedup();
                (v, games::running())
            })
            .clone();
        self.group_title(d, at, "Running now");
        let mut v: Vec<Row> = running
            .into_iter()
            // FastClip's own window is always there.
            .filter(|(_, exe)| !Path::new(exe).ends_with(util::exe().file_name().unwrap_or_default()))
            .filter(|(_, exe)| !self.cfg.games.iter().any(|g| g.exe.eq_ignore_ascii_case(exe)))
            .take(12)
            .map(|(name, exe)| row(&name, &exe.clone(), Ctl::Button("Add".into(), Do::AddGame(name.clone(), exe))))
            .collect();
        v.push(row("Something else", "Pick the program's .exe file.", Ctl::Button("Browse".into(), Do::PickGame)));
        self.rows(d, at, v);
        if !found.is_empty() {
            self.group_title(d, at, "Found on this PC");
            let v = found.iter().map(|n| row(n, "", Ctl::Button("Settings".into(), Do::Page(Page::Game(n.clone()))))).collect();
            self.rows(d, at, v);
        }
    }

    pub fn segments(&mut self, d: &mut Draw, a: R, items: &[(String, Do, bool)]) {
        d.round(a, 8.0, ink::DEEP);
        let w = a.w / items.len() as f32;
        for (i, (label, act, on)) in items.iter().enumerate() {
            let c = r(a.x + w * i as f32, a.y, w, a.h);
            if *on {
                d.round(c.pad(3.0, 3.0), 6.0, ink::AMBER);
            }
            let fg = if *on { ink::ON_AMBER } else if self.hot(act) { ink::TEXT } else { ink::SOFT };
            d.text(label, c, font(13.0, if *on { 600 } else { 500 }).center(), fg);
            self.hit(c, act.clone());
        }
    }

    fn toggle(&mut self, d: &mut Draw, right: f32, y: f32, on: bool, act: Do) {
        let a = r(right - 44.0, y, 44.0, 24.0);
        let hot = self.hot(&act);
        d.round(a, 12.0, if on { if hot { ink::AMBER_HI } else { ink::AMBER } } else if hot { ink::FAINT } else { ink::HOVER });
        d.dot(if on { a.right() - 12.0 } else { a.x + 12.0 }, y + 12.0, 8.0, if on { ink::ON_AMBER } else { ink::TEXT });
        self.hit(a.pad(-6.0, -6.0), act);
    }

    fn stepper(&mut self, d: &mut Draw, a: R, secs: u32, make: impl Fn(u32) -> Do, big: bool) {
        for (x, up) in [(a.x, false), (a.right() - a.h, true)] {
            let act = make(step(secs, up));
            let b = r(x, a.y, a.h, a.h);
            d.round(b, 8.0, if self.hot(&act) { ink::HOVER } else { ink::RAISED });
            let (cx, cy) = (b.x + a.h / 2.0, b.y + a.h / 2.0);
            d.fill(r(cx - 6.0, cy - 1.0, 12.0, 2.0), ink::TEXT);
            if up {
                d.fill(r(cx - 1.0, cy - 6.0, 2.0, 12.0), ink::TEXT);
            }
            self.hit(b, act);
        }
        d.text(&clock(secs), a, font(if big { 34.0 } else { 16.0 }, 700).center(), ink::TEXT);
    }
}
