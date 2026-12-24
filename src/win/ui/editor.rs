//! The editor: pick the parts worth keeping, then save, join or share them.
use super::*;
use std::time::Instant;

/// The shortest part.
const LEAST: f64 = 0.5;

impl Edit {
    pub fn part_at(&self, t: f64) -> Option<usize> {
        self.parts.iter().position(|p| t >= p.0 - 0.02 && t < p.1)
    }

    pub fn trimmed(&self) -> bool {
        self.parts.len() > 1 || self.parts[0].0 > 0.05 || self.parts[0].1 < self.clip.secs - 0.05
    }

    pub fn kept(&self) -> f64 {
        self.parts.iter().map(|p| p.1 - p.0).sum()
    }

    /// Joined parts can only begin at certain pictures, about one a second, so they are shown to.
    fn snap(&self, t: f64, lo: f64, hi: f64) -> f64 {
        if self.parts.len() < 2 {
            return t;
        }
        let near = self.keys.iter().copied().filter(|k| *k >= lo - 0.001 && *k <= hi);
        near.min_by(|a, b| (a - t).abs().total_cmp(&(b - t).abs())).unwrap_or(t)
    }

    pub fn set_start(&mut self, i: usize, t: f64) -> f64 {
        let lo = if i > 0 { self.parts[i - 1].1 } else { 0.0 };
        let hi = self.parts[i].1 - LEAST;
        let t = self.snap(t.min(hi).max(lo), lo, hi);
        self.parts[i].0 = t;
        self.part = i;
        t
    }

    pub fn set_end(&mut self, i: usize, t: f64) -> f64 {
        let hi = self.parts.get(i + 1).map_or(self.clip.secs, |p| p.0);
        let t = t.max(self.parts[i].0 + LEAST).min(hi);
        self.parts[i].1 = t;
        self.part = i;
        t
    }

    /// Where a new part would go, if there is room for one at the playhead.
    fn gap(&self) -> Option<(f64, f64)> {
        let next = self.parts.iter().map(|p| p.0).find(|s| *s > self.at).unwrap_or(self.clip.secs);
        (self.part_at(self.at).is_none() && next - self.at >= LEAST).then(|| (self.at, next.min(self.at + 5.0)))
    }

    pub fn can_split(&self) -> bool {
        self.gap().is_some() || self.part_at(self.at).is_some_and(|i| self.at - self.parts[i].0 >= LEAST && self.parts[i].1 - self.at >= LEAST)
    }

    pub fn split(&mut self) {
        if let Some(new) = self.gap() {
            let i = self.parts.iter().filter(|p| p.0 < new.0).count();
            self.parts.insert(i, new);
            self.part = i;
            self.set_start(i, new.0);
        } else if let Some(i) = self.part_at(self.at).filter(|_| self.can_split()) {
            let (from, to) = self.parts[i];
            self.parts[i].1 = self.at;
            self.parts.insert(i + 1, (self.at, to));
            // Both sides meet where the second one can begin.
            let cut = self.snap(self.at, from + LEAST, to - LEAST);
            (self.parts[i].1, self.parts[i + 1].0) = (cut, cut);
            (self.part, self.at) = (i + 1, cut);
        }
    }

    pub fn remove_part(&mut self) {
        if self.parts.len() > 1 {
            self.parts.remove(self.part);
            self.part = self.part.min(self.parts.len() - 1);
        }
    }

    pub fn toggle_play(&mut self) {
        let Some(p) = &self.player else { return };
        if p.playing() {
            return p.pause();
        }
        let ends = self.part_at(p.time()).is_none_or(|i| self.parts[i].1 - p.time() < 0.1);
        if ends {
            // On to the next part, or back to the first.
            let next = self.parts.iter().map(|q| q.0).find(|s| *s > p.time()).unwrap_or(self.parts[0].0);
            p.seek(next, true);
            self.jump = Some((next, Instant::now()));
        }
        p.play();
    }

    /// Keeps up with playback, and skips what is between the parts. Returns whether anything moved.
    pub fn follow(&mut self) -> bool {
        let Some(p) = self.player.as_ref().filter(|p| p.playing()) else { return false };
        let t = p.time();
        if let Some((to, since)) = self.jump {
            // The player still tells the old time for a moment.
            if (t - to).abs() > 0.5 && since.elapsed().as_millis() < 1500 {
                return false;
            }
            self.jump = None;
        }
        self.at = t;
        if self.part_at(t).is_none() {
            match self.parts.iter().map(|q| q.0).find(|s| *s > t) {
                Some(next) => {
                    p.seek(next, true);
                    self.jump = Some((next, Instant::now()));
                    self.at = next;
                }
                None => {
                    p.pause();
                    self.at = self.parts.last().unwrap().1.min(t);
                }
            }
        }
        true
    }
}

impl Ui {
    pub fn screen_rect(&self) -> R {
        let (w, ht) = self.size();
        r(20.0, TOP + 4.0, w - PANEL - 40.0, ht - TOP - 4.0 - 172.0)
    }

    pub fn strip_rect(&self) -> R {
        let (w, ht) = self.size();
        r(20.0, ht - 92.0, w - PANEL - 40.0, 64.0)
    }

    pub fn edit_view(&mut self, d: &mut Draw, a: R) {
        let Some(e) = self.edit.take() else { return };
        self.back(d, 10.0, "Clips");
        let screen = self.screen_rect();
        d.fill(screen, ink::DEEP);
        if !e.ready {
            d.text("Opening", screen, font(13.5, 500).center(), ink::FAINT);
        }
        self.transport(d, screen, &e);
        self.timeline(d, &e);
        self.edit_panel(d, r(a.w - PANEL, 0.0, PANEL, a.bottom()), &e);
        self.edit = Some(e);
    }

    fn transport(&mut self, d: &mut Draw, screen: R, e: &Edit) {
        let y = screen.bottom() + 12.0;
        let play = r(20.0, y, 44.0, 38.0);
        d.round(play, 8.0, if self.hot(&Do::Play) { ink::HOVER } else { ink::RAISED });
        let (cx, cy) = (play.x + 22.0, play.y + 19.0);
        if e.player.as_ref().is_some_and(|p| p.playing()) {
            d.round(r(cx - 6.0, cy - 7.0, 4.0, 14.0), 1.0, ink::TEXT);
            d.round(r(cx + 2.0, cy - 7.0, 4.0, 14.0), 1.0, ink::TEXT);
        } else {
            d.shape(&[(cx - 5.0, cy - 8.0), (cx + 8.0, cy), (cx - 5.0, cy + 8.0)], ink::TEXT);
        }
        self.hit(play, Do::Play);
        self.button(d, r(72.0, y, 74.0, 38.0), if e.muted { "Unmute" } else { "Mute" }, Do::Mute, false);
        d.text(&tenths(e.at), r(158.0, y, 66.0, 38.0), font(15.0, 600), ink::TEXT);

        let mut x = screen.right();
        let fits = |d: &mut Draw, s: &str| d.width(s, font(13.5, 600)) + 28.0;
        let label = if e.part_at(e.at).is_some() { "Split here" } else { "Add a part here" };
        let w = fits(d, label);
        x -= w;
        let b = r(x, y, w, 38.0);
        if e.can_split() {
            self.button(d, b, label, Do::Split, true);
        } else {
            d.round(b, 8.0, ink::PANEL);
            d.text(label, b, font(13.5, 600).center(), ink::FAINT);
        }
        if e.parts.len() > 1 {
            let label = format!("Remove part {}", e.part + 1);
            let w = fits(d, &label);
            x -= w + 8.0;
            self.button(d, r(x, y, w, 38.0), &label, Do::RemovePart, false);
        }
        if e.trimmed() {
            x -= 98.0;
            self.button(d, r(x, y, 90.0, 38.0), "Start over", Do::ResetTrim, false);
        }
        let tip = match e.parts.len() {
            1 if e.trimmed() => format!("Keeping {} of {}", tenths(e.kept()), tenths(e.clip.secs)),
            1 => "Drag the ends to trim, or split it into parts".into(),
            n => format!("{n} parts, {}", tenths(e.kept())),
        };
        d.text(&tip, r(228.0, y, (x - 12.0 - 228.0).max(0.0), 38.0), font(13.0, 500).right(), if e.trimmed() { ink::AMBER } else { ink::FAINT });
    }

    fn timeline(&mut self, d: &mut Draw, e: &Edit) {
        let s = self.strip_rect();
        d.fill(s, ink::PANEL);
        let n = e.film.len().max(1) as f32;
        for (i, b) in e.film.iter().enumerate() {
            if let Some(b) = b {
                d.image(b, r(s.x + s.w / n * i as f32, s.y, s.w / n, s.h));
            }
        }
        let px = |t: f64| s.x + (t / e.clip.secs.max(0.01)) as f32 * s.w;
        // Everything outside the parts goes dark.
        let mut from = s.x;
        for x in e.parts.iter().map(|p| (px(p.0), px(p.1))).chain([(s.right(), s.right())]) {
            d.fill_a(r(from, s.y, (x.0 - from).max(0.0), s.h), ink::BASE, 0.8);
            from = x.1;
        }
        self.hit(r(s.x - 8.0, s.y - 8.0, s.w + 16.0, s.h + 16.0), Do::Seek);
        for (i, p) in e.parts.iter().enumerate() {
            let (x0, x1) = (px(p.0), px(p.1));
            let c = if i == e.part || e.parts.len() == 1 { ink::AMBER } else { 0xb8842a };
            d.fill(r(x0, s.y - 3.0, x1 - x0, 3.0), c);
            d.fill(r(x0, s.bottom(), x1 - x0, 3.0), c);
            for (left, act) in [(true, Do::DragIn(i)), (false, Do::DragOut(i))] {
                let on = self.hot(&act) || self.drag.as_ref() == Some(&act);
                let b = r(if left { x0 } else { x1 - 9.0 }, s.y - 3.0, 9.0, s.h + 6.0);
                d.round(b, 3.0, if on { ink::AMBER_HI } else { c });
                d.fill(r(b.x + 3.5, b.y + 26.0, 2.0, b.h - 52.0), ink::ON_AMBER);
                self.hit(r(b.x - if left { 6.0 } else { 0.0 }, b.y - 5.0, b.w + 6.0, b.h + 10.0), act);
            }
            if e.parts.len() > 1 && x1 - x0 > 52.0 {
                let tag = r(x0 + 14.0, s.y + 6.0, 20.0, 20.0);
                d.round(tag, 6.0, c);
                d.text(&(i + 1).to_string(), tag, font(12.0, 700).center(), ink::ON_AMBER);
            }
        }
        let p = px(e.at).clamp(s.x, s.right());
        d.fill(r(p - 1.0, s.y - 9.0, 2.0, s.h + 18.0), ink::TEXT);
        d.dot(p, s.y - 10.0, 4.0, ink::TEXT);
    }

    fn edit_panel(&mut self, d: &mut Draw, panel: R, e: &Edit) {
        d.fill(panel, ink::SIDE);
        let (x, w) = (panel.x + 20.0, PANEL - 40.0);
        let mut y = 20.0;
        let name = r(x - 8.0, y - 4.0, w + 16.0, 34.0);
        if let Some(t) = &e.rename {
            d.round(name, 8.0, ink::DEEP);
            d.outline(name, 8.0, ink::AMBER, 1.5);
            let tw = d.width(t, font(16.0, 600));
            let shift = (tw - w + 4.0).max(0.0);
            d.clip_begin(name.pad(6.0, 2.0));
            d.text(t, r(x - shift, y, tw + 40.0, 26.0), font(16.0, 600), ink::TEXT);
            d.fill(r(x - shift + tw + 1.0, y + 4.0, 1.5, 18.0), ink::AMBER);
            d.clip_end();
        } else {
            let hot = self.hot(&Do::Rename);
            if hot {
                d.round(name, 8.0, ink::RAISED);
            }
            d.text(&title(&e.clip), r(x, y, w - 60.0, 26.0), font(16.0, 700), ink::TEXT);
            d.text("Rename", r(x, y, w, 26.0), font(12.5, 500).right(), if hot { ink::TEXT } else { ink::FAINT });
        }
        self.hit(name, Do::Rename);
        y += 38.0;
        let when = &e.clip.when;
        let game = if e.clip.named.mode.is_empty() { e.clip.game.clone() } else { format!("{}, {}", e.clip.game, e.clip.named.mode) };
        for line in [game, format!("{} at {:02}:{:02}", day_name(when), when.wHour, when.wMinute), format!("{}, {}", clock(e.clip.secs.round() as u32), megabytes(e.clip.size))] {
            d.text(&line, r(x, y, w, 20.0), font(13.0, 400), ink::SOFT);
            y += 21.0;
        }
        y += 18.0;
        d.fill(r(x, y, w, 1.0), ink::LINE);
        y += 18.0;

        if e.trimmed() {
            let n = e.parts.len();
            d.text("Save", r(x, y, w, 20.0), font(13.5, 600), ink::TEXT);
            y += 28.0;
            let one = if n > 1 { "Join into one clip" } else { "Save as a new clip" };
            self.button(d, r(x, y, w, 40.0), one, Do::SaveParts(true), true);
            y += 48.0;
            if n > 1 {
                self.button(d, r(x, y, w, 40.0), &format!("Save {n} separate clips"), Do::SaveParts(false), false);
                y += 48.0;
            }
            d.text("The original stays as it is.", r(x, y, w, 18.0), font(12.5, 400), ink::FAINT);
            y += 36.0;
        }

        d.text("Share", r(x, y, w, 20.0), font(13.5, 600), ink::TEXT);
        y += 28.0;
        let sizes = [(0, "Full"), (10, "10 MB"), (25, "25 MB"), (50, "50 MB")].map(|(m, l)| (l.to_string(), Do::Size(m), e.limit == m));
        self.segments(d, r(x, y, w, 34.0), &sizes);
        y += 40.0;
        let full = (e.clip.size as f64 * e.kept() / e.clip.secs.max(0.1)) as u64;
        let says = match e.limit {
            0 => format!("About {}, at original quality.", megabytes(full)),
            m if full <= m * 1_000_000 => format!("Already fits: about {}, untouched.", megabytes(full)),
            m => format!("Re-encoded to fit in {m} MB."),
        };
        d.text(&says, r(x, y, w, 20.0), font(12.5, 400), ink::FAINT);
        y += 30.0;
        if let Some(p) = &self.job {
            let k = p.load(Relaxed).min(1000) as f32 / 1000.0;
            let b = r(x, y, w, 40.0);
            d.round(b, 8.0, ink::RAISED);
            d.clip_begin(r(b.x, b.y, b.w * k, b.h));
            d.round(b, 8.0, 0x7a5a1e);
            d.clip_end();
            d.text(&format!("Working, {:.0}%", k * 100.0), b, font(13.5, 600).center(), ink::TEXT);
        } else {
            self.button(d, r(x, y, w, 40.0), "Copy, to paste in a chat", Do::Copy, !e.trimmed());
        }
        y += 50.0;
        if let Some((t, bad)) = &self.note {
            d.para(t, r(x, y, w, 60.0), font(13.0, 500), if *bad { ink::RED } else { ink::AMBER });
        }
        let by = panel.bottom() - 54.0;
        self.button(d, r(x, by, w / 2.0 - 4.0, 36.0), "Show file", Do::Show, false);
        self.button(d, r(x + w / 2.0 + 4.0, by, w / 2.0 - 4.0, 36.0), "Delete", Do::Delete, false);
    }

    pub fn copy(&mut self) {
        let Some(e) = &self.edit else { return };
        let (src, parts, trimmed) = (e.clip.path.clone(), e.parts.clone(), e.trimmed());
        let limit = e.limit * 1_000_000;
        let est = e.clip.size as f64 * e.kept() / e.clip.secs.max(0.1);
        let name = e.clip.name.clone();
        self.job(move |progress| {
            let fits = |p: &Path| limit == 0 || p.metadata().is_ok_and(|m| m.len() <= limit);
            let mut out = src.clone();
            if trimmed || !fits(&src) {
                std::fs::create_dir_all(share_dir()).map_err(|e| e.to_string())?;
                out = share_dir().join(format!("{name}.mp4"));
                let (mut from, mut to) = parts[0];
                let mut whole = src.clone();
                if parts.len() > 1 {
                    whole = share_dir().join(format!("{name} joined.mp4"));
                    mp4::join(&src, &whole, &parts).map_err(|e| e.to_string())?;
                    (from, to) = (0.0, mp4::duration(&whole).map_err(|e| e.to_string())?);
                }
                // Cutting costs no quality, so only re-encode when that isn't small enough.
                let cut = trimmed && (limit == 0 || est <= limit as f64 * 1.1);
                let done = cut && mp4::trim(&whole, &out, from, to).is_ok() && fits(&out);
                let r = if done {
                    Ok(())
                } else if limit == 0 {
                    Err("Couldn't trim this file.".into())
                } else {
                    media::shrink(&whole, &out, from, to, limit, progress).map_err(|e| e.message())
                };
                if whole != src {
                    let _ = std::fs::remove_file(&whole);
                }
                r?;
            }
            media::copy_file(&out).map_err(|e| e.message())?;
            Ok(format!("Copied, {}. Paste it into a chat.", megabytes(out.metadata().map_or(0, |m| m.len()))))
        });
    }

    pub fn save_parts(&mut self, one: bool) {
        let Some(e) = &self.edit else { return };
        let (src, parts) = (e.clip.path.clone(), e.parts.clone());
        // "Clip" is only understood, not written, in names from before version 0.4.
        let mut stem = src.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        if e.clip.named.what == "Clip" && !stem.ends_with("Clip") {
            stem += " Clip";
        }
        self.job(move |progress| {
            let free = |what: &str| {
                let name = |n: u32| src.with_file_name(if n == 1 { format!("{stem} {what}.mp4") } else { format!("{stem} {what} ({n}).mp4") });
                (1..).map(name).find(|p| !p.exists()).unwrap()
            };
            let say = |e: std::io::Error| format!("Couldn't save it: {e}");
            if parts.len() > 1 && one {
                mp4::join(&src, &free("cut"), &parts).map_err(say)?;
            } else {
                for (i, (from, to)) in parts.iter().enumerate() {
                    let what = if parts.len() > 1 { format!("part {}", i + 1) } else { "cut".into() };
                    mp4::trim(&src, &free(&what), *from, *to).map_err(say)?;
                    progress.store((i as u32 + 1) * 1000 / parts.len() as u32, Relaxed);
                }
            }
            Ok(if one { "Saved as a new clip.".into() } else { format!("Saved {} new clips.", parts.len()) })
        });
    }
}
