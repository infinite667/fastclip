//! The library: every clip by day, and what the recorder is doing.
use super::*;

/// The strip above the clips.
const HEAD: f32 = 84.0;

impl Show {
    fn has(&self, c: &Clip) -> bool {
        let n = &c.named;
        let whole = n.what.starts_with(matches::LABEL);
        // The button's clips, and those that someone named.
        let own = n.stamp.is_empty() || n.what.starts_with("Clip") || n.what.starts_with("Recording");
        match self {
            Show::All => true,
            Show::Matches => whole,
            Show::Button => own,
            Show::Highlights => !whole && !own,
            Show::Game(g) => *g == c.game,
        }
    }
    fn name(&self) -> &str {
        match self {
            Show::All => "All clips",
            Show::Highlights => "Highlights",
            Show::Button => "Saved by hand",
            Show::Matches => "Full matches",
            Show::Game(g) => g,
        }
    }
}

impl Ui {
    /// The top of either menu.
    pub fn brand(&mut self, d: &mut Draw, side: R) {
        d.fill(side, ink::SIDE);
        d.logo(20.0, 20.0, 32.0);
        d.text("FastClip", r(62.0, 20.0, 150.0, 32.0), font(19.0, 700), ink::TEXT);
    }

    /// The way back to the library.
    pub fn back(&mut self, d: &mut Draw, y: f32, label: &str) {
        let b = r(12.0, y, d.width(label, font(13.5, 600)) + 50.0, 34.0);
        let act = Do::Go(View::Clips);
        let hot = self.hot(&act);
        if hot {
            d.round(b, 8.0, ink::PANEL);
        }
        d.line(&[(34.0, y + 11.0), (28.0, y + 17.0), (34.0, y + 23.0)], ink::SOFT, 2.0);
        d.text(label, r(46.0, y, 150.0, 34.0), font(13.5, 600), if hot { ink::TEXT } else { ink::SOFT });
        self.hit(b, act);
    }

    pub fn menu_title(&mut self, d: &mut Draw, y: &mut f32, t: &str) {
        d.text(t, r(24.0, *y + 14.0, SIDE - 48.0, 20.0), font(12.0, 600), ink::FAINT);
        *y += 40.0;
    }

    pub fn menu_row(&mut self, d: &mut Draw, y: &mut f32, label: &str, end: &str, on: bool, act: Do) {
        let row = r(12.0, *y, SIDE - 24.0, 34.0);
        if on || self.hot(&act) {
            d.round(row, 8.0, if on { ink::RAISED } else { ink::PANEL });
        }
        if on {
            d.round(r(12.0, *y + 9.0, 3.0, 16.0), 1.5, ink::AMBER);
        }
        d.text(label, r(26.0, *y, row.w - 54.0, 34.0), font(13.5, if on { 600 } else { 500 }), if on { ink::TEXT } else { ink::SOFT });
        d.text(end, r(row.x, *y, row.w - 12.0, 34.0), font(12.5, 500).right(), ink::FAINT);
        self.hit(row, act);
        *y += 36.0;
    }

    /// Rows of games from `y` down to `bottom`, which scroll when there are more than fit.
    pub fn menu_list(&mut self, d: &mut Draw, y: f32, bottom: f32, rows: Vec<(String, String, bool, Do)>) {
        let a = r(0.0, y, SIDE, (bottom - y).max(0.0));
        self.menu_port = a;
        self.menu_content = rows.len() as f32 * 36.0;
        self.menu_scroll = self.menu_scroll.clamp(0.0, (self.menu_content - a.h).max(0.0));
        d.clip_begin(a);
        let mut at = y - self.menu_scroll;
        for (label, end, on, act) in rows {
            if at + 34.0 <= a.y || at >= a.bottom() {
                at += 36.0;
                continue;
            }
            self.menu_row(d, &mut at, &label, &end, on, act);
            // A row that is partly out of sight can only be clicked where it shows.
            if let Some((hit, _)) = self.hits.last_mut() {
                let top = hit.y.max(a.y);
                *hit = r(hit.x, top, hit.w, hit.bottom().min(a.bottom()) - top);
            }
        }
        if self.menu_content > a.h {
            let k = a.h / self.menu_content;
            d.round(r(SIDE - 8.0, a.y + self.menu_scroll * k, 4.0, (a.h * k).max(24.0)), 2.0, ink::HOVER);
        }
        d.clip_end();
    }

    /// How much room the card about a new version takes.
    pub fn update_height(&self) -> f32 {
        if matches!(self.update, Update::Out(_) | Update::Coming(..) | Update::Installing) { 96.0 } else { 0.0 }
    }

    /// Says that there is a new version, above `bottom`.
    pub fn update_card(&mut self, d: &mut Draw, bottom: f32) {
        let ht = self.update_height();
        if ht == 0.0 {
            return;
        }
        let a = r(12.0, bottom - ht, SIDE - 24.0, ht - 12.0);
        d.round(a, 10.0, ink::PANEL);
        let (line, b) = (r(a.x + 14.0, a.y + 10.0, a.w - 28.0, 20.0), r(a.x + 12.0, a.y + 40.0, a.w - 24.0, 32.0));
        let busy = self.status.matched || self.status.recording;
        let (title, wait) = match &self.update {
            Update::Out(v) => (format!("FastClip {} is out", v.version), busy.then(|| if self.status.matched { "After your match" } else { "After the recording" }.to_string())),
            Update::Coming(v, p) => {
                let p = p.load(Relaxed);
                d.round(r(b.x, b.y, b.w, b.h), 8.0, ink::RAISED);
                d.round(r(b.x, b.y, (b.w * p as f32 / 100.0).max(16.0), b.h), 8.0, ink::HOVER);
                (format!("Getting {}", v.version), Some(format!("{p}%")))
            }
            _ => ("Installing".into(), Some("FastClip will reopen".into())),
        };
        d.text(&title, line, font(13.5, 600), ink::TEXT);
        match wait {
            Some(t) => d.text(&t, b, font(13.0, 500).center(), ink::SOFT),
            None => self.button(d, b, "Update", Do::Update, true),
        }
    }

    pub fn clips_menu(&mut self, d: &mut Draw, side: R) {
        self.brand(d, side);
        let mut y = 70.0;
        for s in [Show::All, Show::Highlights, Show::Matches, Show::Button] {
            let n = self.clips.iter().filter(|c| s.has(c)).count();
            let on = self.show == s;
            self.menu_row(d, &mut y, s.name(), &n.to_string(), on, Do::List(s.clone()));
        }
        let mut games: Vec<(String, usize)> = Vec::new();
        for c in &self.clips {
            match games.iter_mut().find(|g| g.0 == c.game) {
                Some(g) => g.1 += 1,
                None => games.push((c.game.clone(), 1)),
            }
        }
        games.sort_by_key(|g| g.0.to_lowercase());
        if !games.is_empty() {
            self.menu_title(d, &mut y, "Games");
        }
        let rows = games
            .into_iter()
            .map(|(g, n)| {
                let show = Show::Game(g.clone());
                (g, n.to_string(), self.show == show, Do::List(show))
            })
            .collect();
        self.menu_list(d, y, side.bottom() - 156.0 - self.update_height(), rows);
        self.update_card(d, side.bottom() - 148.0);
        let card = r(12.0, side.bottom() - 148.0, SIDE - 24.0, 84.0);
        d.round(card, 10.0, ink::PANEL);
        self.tape(d, card.pad(14.0, 12.0));
        let mut y = side.bottom() - 52.0;
        self.menu_row(d, &mut y, "Settings", "", false, Do::Go(View::Settings));
    }

    /// The replay as a strip of tape: it fills from the right, newest last.
    fn tape(&mut self, d: &mut Draw, a: R) {
        let st = self.status;
        let want = self.cfg.hold_seconds().max(1) as f32;
        let full = st.held + 1.5 >= want;
        let (text, more, c) = match st.state {
            _ if st.recording => (format!("Recording {}", clock(st.held as u32)), format!("{} stops it", self.cfg.hk_record), ink::RED),
            State::Holding if st.matched => ("Recording the match".into(), "Highlights save themselves".into(), ink::TEXT),
            State::Holding if full => ("Ready".into(), format!("Holding the last {}", clock(want as u32)), ink::TEXT),
            State::Holding => ("Ready".into(), format!("Filling, {} of {}", clock(st.held as u32), clock(want as u32)), ink::TEXT),
            State::Starting => ("Starting".into(), String::new(), ink::SOFT),
            State::Waiting => ("Waiting for a game".into(), "Starts by itself".into(), ink::SOFT),
            State::Paused => ("Paused".into(), "Click to resume".into(), ink::SOFT),
            State::Failed => ("Can't record".into(), "Trying again".into(), ink::RED),
            State::Gone => ("Recorder is off".into(), "Click to start".into(), ink::RED),
        };
        let act = Do::Pause;
        let card = a.pad(-14.0, -12.0);
        let hint = self.hot(&act) && st.state == State::Holding && !st.recording;
        if self.hot(&act) {
            d.outline(card, 10.0, ink::HOVER, 1.0);
        }
        d.dot(a.x + 4.0, a.y + 10.0, 4.0, if st.recording || matches!(st.state, State::Failed | State::Gone) { ink::RED } else if st.state == State::Holding { ink::AMBER } else { ink::FAINT });
        d.text(&text, r(a.x + 16.0, a.y, a.w - 16.0, 20.0), font(13.5, 600), c);
        d.text(if hint { "Click to pause" } else { &more }, r(a.x, a.y + 21.0, a.w, 18.0), font(12.0, 500), ink::FAINT);
        const N: usize = 38;
        let lit = match st.state {
            State::Holding if st.recording => N,
            State::Holding => ((st.held / want).min(1.0) * N as f32).ceil() as usize,
            _ => 0,
        };
        let gap = a.w / N as f32;
        for i in 0..N {
            let c = if i < N - lit { ink::HOVER } else if st.recording { ink::RED } else { ink::AMBER };
            d.fill(r(a.x + i as f32 * gap, a.bottom() - 11.0, 2.5, 11.0), c);
        }
        self.hit(card, act);
    }

    fn clips_head(&mut self, d: &mut Draw, a: R, list: &[Clip]) {
        d.fill(a, ink::BASE);
        let rec = self.status.recording;
        let mut x = a.right() - 24.0;
        let label = format!("Save last {}", short(self.cfg.seconds));
        let bw = d.width(&label, font(13.5, 600)) + 34.0;
        x -= bw;
        self.button(d, r(x, a.y + 24.0, bw, 38.0), &label, Do::SaveNow, self.status.state == State::Holding);
        x -= 116.0;
        let b = r(x, a.y + 24.0, 106.0, 38.0);
        self.button(d, b, "", Do::Record, false);
        d.dot(b.x + 21.0, b.y + 19.0, 4.5, ink::RED);
        d.text(if rec { "Stop" } else { "Record" }, r(b.x + 35.0, b.y, 66.0, b.h), font(13.5, 600), ink::TEXT);
        x -= 122.0;
        self.button(d, r(x, a.y + 24.0, 112.0, 38.0), "Open folder", Do::OpenFolder, false);
        let w = x - a.x - 40.0;
        let name = self.show.name().to_string();
        d.text(&name, r(a.x + 24.0, a.y + 18.0, w, 30.0), font(23.0, 700), ink::TEXT);
        let used: u64 = list.iter().map(|c| c.size).sum();
        let n = list.len();
        d.text(&format!("{n} {}, {}", if n == 1 { "clip" } else { "clips" }, megabytes(used)), r(a.x + 24.0, a.y + 48.0, w, 20.0), font(13.0, 400), ink::FAINT);
    }

    pub fn clips_view(&mut self, d: &mut Draw, a: R) {
        let list: Vec<Clip> = self.clips.iter().filter(|c| self.show.has(c)).cloned().collect();
        let area = r(a.x, a.y + HEAD, a.w, a.h - HEAD);
        if list.is_empty() {
            self.content = 0.0;
            if self.loaded {
                let mid = area.y + area.h / 2.0 - 30.0;
                let (title, tip) = match self.show {
                    Show::Matches => ("No full matches yet", "A match is saved here when its game closes or the match ends.".to_string()),
                    Show::Highlights => ("No highlights yet", "Kills, aces and goals save themselves in the games that report them.".to_string()),
                    _ => ("No clips yet", format!("Play something, then press {} to keep the last {}.", self.cfg.hk_clip, short(self.cfg.seconds))),
                };
                d.logo(area.x + area.w / 2.0 - 32.0, mid - 122.0, 64.0);
                d.text(title, r(area.x, mid - 38.0, area.w, 34.0), font(23.0, 700).center(), ink::TEXT);
                d.text(&tip, r(area.x, mid, area.w, 24.0), font(14.5, 400).center(), ink::SOFT);
            }
            return self.clips_head(d, r(a.x, a.y, a.w, HEAD), &list);
        }
        d.clip_begin(area);
        let (pad, gap) = (24.0, 16.0);
        let inner = area.w - pad * 2.0;
        let cols = ((inner + gap) / (240.0 + gap)).floor().max(1.0);
        let cw = (inner - gap * (cols - 1.0)) / cols;
        let th = (cw - 12.0) * 9.0 / 16.0;
        let ch = th + 72.0;
        let mut y = area.y + 6.0 - self.scroll;
        let mut i = 0;
        while i < list.len() {
            let day = day_name(&list[i].when);
            let n = list[i..].iter().take_while(|c| day_name(&c.when) == day).count();
            d.text(&day, r(area.x + pad, y, inner, 30.0), font(15.0, 600), ink::SOFT);
            y += 38.0;
            for (k, c) in list[i..i + n].iter().enumerate() {
                let col = (k as f32) % cols;
                let cell = r(area.x + pad + col * (cw + gap), y + (k as f32 / cols).floor() * (ch + gap), cw, ch);
                if cell.bottom() > area.y && cell.y < area.bottom() {
                    self.card(d, cell, th, c, area);
                }
            }
            y += (n as f32 / cols).ceil() * (ch + gap) + 10.0;
            i += n;
        }
        self.content = y + self.scroll - area.y;
        self.scroll_bar(d, area);
        d.clip_end();
        self.clips_head(d, r(a.x, a.y, a.w, HEAD), &list);
    }

    fn card(&mut self, d: &mut Draw, a: R, th: f32, c: &Clip, area: R) {
        let act = Do::OpenClip(c.path.clone());
        let hot = self.hot(&act);
        d.round(a, 12.0, if hot { ink::RAISED } else { ink::PANEL });
        let pic = r(a.x + 6.0, a.y + 6.0, a.w - 12.0, th);
        match self.thumbs.get(&c.path) {
            Some(Some(b)) => d.image_round(b, pic, 8.0),
            known => {
                let none = known.is_some();
                d.round(pic, 8.0, ink::DEEP);
                if none {
                    d.text("No preview", pic, font(12.5, 500).center(), ink::FAINT);
                } else if self.asked.insert(c.path.clone()) {
                    let _ = self.thumb_tx.send(c.path.clone());
                }
            }
        }
        let t = clock(c.secs.round() as u32);
        let tw = d.width(&t, font(12.0, 600)) + 14.0;
        let tag = r(pic.right() - tw - 8.0, pic.bottom() - 30.0, tw, 22.0);
        d.round_a(tag, 6.0, 0x0a0a0b, 0.82);
        d.text(&t, tag, font(12.0, 600).center(), ink::TEXT);
        if hot {
            let (x, y) = (pic.x + pic.w / 2.0, pic.y + pic.h / 2.0);
            d.dot(x, y, 22.0, ink::AMBER);
            d.shape(&[(x - 6.0, y - 9.0), (x + 10.0, y), (x - 6.0, y + 9.0)], ink::ON_AMBER);
        }
        let (tx, w) = (a.x + 14.0, a.w - 28.0);
        d.text(&title(c), r(tx, pic.bottom() + 9.0, w, 22.0), font(14.5, 600), ink::TEXT);
        let game = if matches!(self.show, Show::Game(_)) { "" } else { c.game.as_str() };
        let first = [c.named.mode.as_str(), game];
        let first = first.into_iter().find(|s| !s.is_empty());
        let when = format!("{:02}:{:02}", c.when.wHour, c.when.wMinute);
        let info: Vec<String> = first.map(String::from).into_iter().chain([when, megabytes(c.size)]).collect();
        d.text(&info.join("  ·  "), r(tx, pic.bottom() + 32.0, w, 20.0), font(12.5, 400), ink::FAINT);
        let top = a.y.max(area.y);
        self.hit(r(a.x, top, a.w, a.bottom().min(area.bottom()) - top), act);
    }

    pub fn scroll_bar(&mut self, d: &mut Draw, a: R) {
        self.port = a;
        self.scroll = self.scroll.clamp(0.0, (self.content - a.h).max(0.0));
        if self.content > a.h {
            let k = a.h / self.content;
            let hot = self.hot(&Do::ScrollBar) || self.drag == Some(Do::ScrollBar);
            d.round(r(a.right() - 9.0, a.y + 4.0 + self.scroll * k, 5.0, (a.h * k - 8.0).max(24.0)), 2.5, if hot { ink::FAINT } else { ink::HOVER });
            self.hit(r(a.right() - 14.0, a.y, 14.0, a.h), Do::ScrollBar);
        }
    }
}
