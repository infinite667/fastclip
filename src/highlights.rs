//! Turns kills, assists and deaths into clips.
//!
//! Events that belong together become one highlight: from `before` seconds ahead of the first to
//! `after` seconds past the last. In games with rounds, everything in one round belongs together.
//! Elsewhere, events do while they follow each other closely, as they would in one fight.
use crate::json::Json;
use crate::ring::SEC;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Game {
    Cs2,
    League,
    Dota,
    RocketLeague,
}

pub const GAMES: [Game; 4] = [Game::Cs2, Game::League, Game::RocketLeague, Game::Dota];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Kill,
    Assist,
    Death,
    /// Something named, such as "Baron steal".
    Objective(&'static str),
    Goal,
    Save,
    Demo,
    /// The game itself announced a multikill of this size.
    Streak(u32),
}

impl Kind {
    /// Its name in the settings file.
    fn key(self) -> &'static str {
        match self {
            Kind::Kill => "kill",
            Kind::Assist => "assist",
            Kind::Death => "death",
            Kind::Objective(_) => "objective",
            Kind::Goal => "goal",
            Kind::Save => "save",
            Kind::Demo => "demo",
            Kind::Streak(_) => "",
        }
    }
    fn slot(self) -> usize {
        KEYS.iter().position(|k| *k == self.key()).unwrap_or(0)
    }
    pub fn bit(self) -> u32 {
        1 << self.slot()
    }
}

const KEYS: [&str; 7] = ["kill", "assist", "death", "objective", "goal", "save", "demo"];

impl Game {
    pub fn name(self) -> &'static str {
        match self {
            Game::Cs2 => "Counter-Strike 2",
            Game::League => "League of Legends",
            Game::Dota => "Dota 2",
            Game::RocketLeague => "Rocket League",
        }
    }
    /// Its name in the settings file.
    pub fn key(self) -> &'static str {
        match self {
            Game::Cs2 => "cs2",
            Game::League => "league",
            Game::Dota => "dota",
            Game::RocketLeague => "rocketleague",
        }
    }
    /// What this game can report. The first is the main one, which the minimum applies to.
    pub fn events(self) -> &'static [(Kind, &'static str)] {
        match self {
            Game::League => &[(Kind::Kill, "Kills"), (Kind::Assist, "Assists"), (Kind::Death, "Deaths"), (Kind::Objective(""), "Objectives")],
            Game::RocketLeague => &[(Kind::Goal, "Goals"), (Kind::Assist, "Assists"), (Kind::Save, "Saves"), (Kind::Demo, "Demos")],
            _ => &[(Kind::Kill, "Kills"), (Kind::Assist, "Assists"), (Kind::Death, "Deaths")],
        }
    }
    fn main(self) -> Kind {
        self.events()[0].0
    }
}

/// What one game should record.
#[derive(Clone, Debug, PartialEq)]
pub struct Rule {
    pub on: bool,
    /// One bit per kind of event.
    pub events: u32,
    /// Fewer kills (or goals) than this aren't worth a clip.
    pub least: u32,
    pub before: u32,
    pub after: u32,
}

impl Rule {
    pub fn new(game: Game) -> Rule {
        // A goal is followed by its own replay, so less is needed around it.
        let (before, after) = if game == Game::RocketLeague { (10, 5) } else { (20, 20) };
        // The other two need more than a file of FastClip's own to work, so they ask first.
        let on = matches!(game, Game::Cs2 | Game::League);
        Rule { on, events: game.main().bit(), least: 1, before, after }
    }
    pub fn text(&self) -> String {
        let ev: Vec<&str> = KEYS.iter().enumerate().filter(|(i, _)| self.events >> i & 1 == 1).map(|(_, k)| *k).collect();
        format!("{},{},{},{},{}", self.on, ev.join("+"), self.least, self.before, self.after)
    }
    pub fn parse(s: &str) -> Option<Rule> {
        let v: Vec<&str> = s.split(',').map(str::trim).collect();
        let (on, events, rest) = match v[..] {
            [on, ev, ..] if v.len() == 5 => (on, KEYS.iter().enumerate().filter(|(_, k)| ev.split('+').any(|e| e == **k)).map(|(i, _)| 1 << i).sum(), &v[2..]),
            // Version 0.1 had fixed columns for kills, assists and deaths.
            [on, ..] if v.len() == 7 => (on, (0..3).filter(|i| v[i + 1] == "true").map(|i| 1 << i).sum(), &v[4..]),
            _ => return None,
        };
        let secs = |s: &str| s.parse::<u32>().ok().map(|n| n.clamp(5, 120));
        Some(Rule { on: on == "true", events, least: rest[0].parse::<u32>().ok()?.clamp(1, 5), before: secs(rest[1])?, after: secs(rest[2])? })
    }
    pub fn has(&self, k: Kind) -> bool {
        self.events & k.bit() != 0
    }
    pub fn flip(&self, k: Kind) -> Rule {
        Rule { events: self.events ^ k.bit(), ..self.clone() }
    }
}

#[derive(Clone, Debug)]
struct Group {
    game: Game,
    rule: Rule,
    round: Option<u32>,
    first: i64,
    last: i64,
    count: [u32; KEYS.len()],
    /// The best multikill, and the one still going.
    streak: u32,
    chain: u32,
    last_kill: i64,
    objective: Option<&'static str>,
}

/// A finished highlight, ready to be saved.
#[derive(Clone, Debug, PartialEq)]
pub struct Highlight {
    pub game: Game,
    pub label: String,
    pub from: i64,
    pub to: i64,
}

/// Events further apart than this are separate plays.
const TOGETHER: i64 = 20 * SEC;
/// League allows this long between the fourth kill of a multikill and the fifth.
const LAST_KILL: i64 = 30 * SEC;
/// After a penta kill the story is told, so only what follows at once still belongs to it.
const ENCORE: i64 = 10 * SEC;
/// The most that one clip covers between its first event and its last.
const LONGEST: i64 = 90 * SEC;
/// Dota 2 counts kills this close together as one multikill.
const DOTA_CHAIN: i64 = 18 * SEC;

impl Group {
    fn new(game: Game, rule: &Rule, round: Option<u32>, t: i64) -> Group {
        Group { game, rule: rule.clone(), round, first: t, last: t, count: [0; KEYS.len()], streak: 0, chain: 0, last_kill: i64::MIN / 2, objective: None }
    }

    /// How long after the last event another one still joins this group.
    fn gap(&self) -> i64 {
        match (self.game, self.streak) {
            (_, 5..) => ENCORE,
            (Game::League, 4) => LAST_KILL,
            _ => TOGETHER,
        }
    }

    fn fits(&self, t: i64) -> bool {
        t - self.last <= self.gap() && (t - self.first <= LONGEST || self.streak == 4)
    }

    fn finish(self) -> Option<Highlight> {
        let main = self.count[self.game.main().slot()];
        if main < self.rule.least && main == self.count.iter().sum() {
            return None;
        }
        Some(Highlight {
            label: self.label(),
            from: self.first - self.rule.before as i64 * SEC,
            to: self.last + self.rule.after as i64 * SEC,
            game: self.game,
        })
    }

    fn label(&self) -> String {
        let n = |k: Kind| self.count[k.slot()];
        let many = |n: u32, one: &str| if n == 1 { one.to_string() } else { format!("{n} {}s", one.to_lowercase()) };
        let kills = n(Kind::Kill);
        // One round makes a multikill in Counter-Strike; the other games have rules of their own.
        let streak = if self.round.is_some() { kills } else { self.streak };
        if let Some(o) = self.objective.filter(|o| streak < 3 || o.contains("steal")) {
            return o.into();
        }
        if self.game == Game::RocketLeague {
            return match (n(Kind::Goal), n(Kind::Save), n(Kind::Assist)) {
                (3.., ..) => "Hat trick".into(),
                (g @ 1.., ..) => many(g, "Goal"),
                (_, s @ 1.., _) => many(s, "Save"),
                (_, _, a @ 1..) => many(a, "Assist"),
                _ => many(n(Kind::Demo), "Demo"),
            };
        }
        match (kills, streak) {
            (0, _) if n(Kind::Assist) > 0 => many(n(Kind::Assist), "Assist"),
            (0, _) => many(n(Kind::Death), "Death"),
            (5.., 5..) if self.round.is_some() => "Ace".into(),
            (k, s) if s >= k || s >= 3 => match (s, self.game) {
                (0 | 1, _) => "Kill",
                (2, _) => "Double kill",
                (3, _) => "Triple kill",
                (4, Game::Dota) => "Ultra kill",
                (4, _) => "Quadra kill",
                (_, Game::Dota) => "Rampage",
                _ => "Penta kill",
            }
            .into(),
            (k, _) => many(k, "Kill"),
        }
    }
}

#[derive(Default)]
pub struct Highlights {
    group: Option<Group>,
    /// Complete, but the time after the last event has yet to pass.
    ending: Vec<Highlight>,
    /// The round being played, for games that have them.
    live: Option<u32>,
}

impl Highlights {
    /// Adds an event at clock time `t`.
    pub fn add(&mut self, game: Game, rule: &Rule, kind: Kind, t: i64, round: Option<u32>) {
        if let Kind::Streak(n) = kind {
            if let Some(g) = self.group.as_mut().filter(|g| g.game == game && g.count[0] > 0) {
                g.streak = g.streak.max(n);
            }
            return;
        }
        if !rule.on || !rule.has(kind) {
            return;
        }
        let joins = self.group.as_ref().is_some_and(|g| {
            g.game == game
                && match (g.round, round) {
                    (Some(a), Some(b)) => a == b,
                    _ => g.fits(t),
                }
        });
        if !joins {
            self.ending.extend(self.group.take().and_then(Group::finish));
        }
        let g = self.group.get_or_insert_with(|| Group::new(game, rule, round, t));
        g.first = g.first.min(t);
        g.last = g.last.max(t);
        g.count[kind.slot()] += 1;
        if kind == Kind::Kill && game == Game::Dota {
            g.chain = if t - g.last_kill <= DOTA_CHAIN { g.chain + 1 } else { 1 };
            g.streak = g.streak.max(g.chain);
            g.last_kill = t;
        }
        if let Kind::Objective(name) = kind {
            // A steal is the better story.
            if g.objective.is_none_or(|o| !o.contains("steal")) {
                g.objective = Some(name);
            }
        }
    }

    pub fn round_is(&mut self, live: Option<u32>) {
        self.live = live;
    }

    /// Call regularly: hands over each highlight once nothing more can join it.
    pub fn poll(&mut self, now: i64) -> Vec<Highlight> {
        let over = self.group.as_ref().is_some_and(|g| match g.round {
            // The feed stops if the game is closed mid-round, hence the limit.
            Some(r) => self.live != Some(r) || now - g.last > 180 * SEC,
            None => now - g.last > g.gap(),
        });
        if over {
            self.ending.extend(self.group.take().and_then(Group::finish));
        }
        let (done, wait) = self.ending.drain(..).partition(|h| now >= h.to);
        self.ending = wait;
        done
    }

    /// Hands over whatever there is, for when FastClip closes.
    pub fn take(&mut self) -> Vec<Highlight> {
        let mut v = std::mem::take(&mut self.ending);
        v.extend(self.group.take().and_then(Group::finish));
        v
    }

    /// The oldest footage still needed.
    pub fn needs(&self) -> Option<i64> {
        let growing = self.group.as_ref().map(|g| g.first - g.rule.before as i64 * SEC);
        self.ending.iter().map(|h| h.from).chain(growing).min()
    }
}

/// What is being played, for a clip's name.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Scene {
    /// "Swiftplay", "Competitive", "2v2".
    pub mode: String,
    /// The champion, hero or map.
    pub who: String,
}

impl Scene {
    /// "Swiftplay, Ahri, Penta kill": each part that is known, for the file's name.
    pub fn tell(&self, what: &str) -> String {
        // Commas separate the parts, so none may hold one.
        let plain = |s: &str| s.replace(',', "").trim().to_string();
        [plain(&self.mode), plain(&self.who), what.to_string()].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(", ")
    }
}

/// "npc_dota_hero_crystal_maiden" and "de_dust2" to "Crystal Maiden" and "Dust2".
fn words(s: &str) -> String {
    let cap = |w: &str| w.chars().take(1).flat_map(char::to_uppercase).chain(w.chars().skip(1)).collect::<String>();
    s.split('_').filter(|w| !w.is_empty()).map(cap).collect::<Vec<_>>().join(" ")
}

/// Names a match of Counter-Strike 2, or `None` in the menus.
pub fn cs2_scene(j: &Json) -> Option<Scene> {
    let map = j.str("map.name")?;
    let mode = match j.str("map.mode").unwrap_or("") {
        "scrimcomp2v2" => "Wingman".into(),
        "gungameprogressive" => "Arms Race".into(),
        "gungametrbomb" => "Demolition".into(),
        m => words(m),
    };
    // Workshop maps come with their folders.
    let map = map.rsplit('/').next().unwrap_or(map);
    let map = ["de_", "cs_", "ar_", "dz_", "gd_"].iter().find_map(|p| map.strip_prefix(p)).unwrap_or(map);
    Some(Scene { mode, who: words(map) })
}

/// Names a match of Dota 2, or `None` in the menus. The game doesn't tell its mode.
pub fn dota_scene(j: &Json) -> Option<Scene> {
    j.str("map.matchid").or(j.str("map.name"))?;
    let hero = j.str("hero.name").and_then(|h| h.strip_prefix("npc_dota_hero_")).unwrap_or("");
    let who = match hero {
        // Those whose old names stuck in the files.
        "nevermore" => "Shadow Fiend".into(),
        "zuus" => "Zeus".into(),
        "windrunner" => "Windranger".into(),
        "obsidian_destroyer" => "Outworld Destroyer".into(),
        "skeleton_king" => "Wraith King".into(),
        "rattletrap" => "Clockwerk".into(),
        "furion" => "Nature's Prophet".into(),
        "doom_bringer" => "Doom".into(),
        "wisp" => "Io".into(),
        "shredder" => "Timbersaw".into(),
        "magnataur" => "Magnus".into(),
        "treant" => "Treant Protector".into(),
        "centaur" => "Centaur Warrunner".into(),
        "abyssal_underlord" => "Underlord".into(),
        "necrolyte" => "Necrophos".into(),
        "queenofpain" => "Queen of Pain".into(),
        "antimage" => "Anti-Mage".into(),
        "vengefulspirit" => "Vengeful Spirit".into(),
        "life_stealer" => "Lifestealer".into(),
        h => words(h),
    };
    Some(Scene { mode: String::new(), who })
}

/// Names a match of League from its Live Client Data. That doesn't tell ranked, draft and normal
/// games apart: they all are "CLASSIC".
pub fn league_scene(mode: &str, players: &Json, me: &str) -> Scene {
    let mode = match mode {
        "CLASSIC" => "Summoner's Rift".into(),
        "PRACTICETOOL" => "Practice Tool".into(),
        "ARAM" => "ARAM".into(),
        "KIWI" => "ARAM Mayhem".into(),
        "CHERRY" => "Arena".into(),
        "URF" | "ARURF" => "URF".into(),
        "ULTBOOK" => "Ultimate Spellbook".into(),
        "ONEFORALL" => "One for All".into(),
        "NEXUSBLITZ" | "GAMEMODEX" => "Nexus Blitz".into(),
        "KINGPORO" => "Poro King".into(),
        "STRAWBERRY" => "Swarm".into(),
        m if m.starts_with("TUTORIAL") => "Tutorial".into(),
        m => words(&m.to_lowercase()),
    };
    let same = |s: Option<&str>| s.is_some_and(|s| plain(s) == plain(me));
    let list = if let Json::List(l) = players { &l[..] } else { &[] };
    let mine = list.iter().find(|p| ["riotId", "summonerName", "riotIdGameName"].iter().any(|k| same(p.str(k))));
    Scene { mode, who: mine.and_then(|p| p.str("championName")).unwrap_or("").into() }
}

/// A player's name without the tag line, which only some of League's data carries.
fn plain(s: &str) -> String {
    s.split('#').next().unwrap_or("").trim().to_lowercase()
}

/// What a feed reported.
#[derive(Clone, Debug, PartialEq)]
pub struct Seen {
    pub kind: Kind,
    /// Seconds ago.
    pub ago: f64,
    pub round: Option<u32>,
}

/// Follows Counter-Strike 2's Game State Integration: totals for the match, sent when they change.
#[derive(Default)]
pub struct Cs2Feed {
    last: Option<[u32; 3]>,
    round: u32,
    freeze: bool,
    pub live: Option<u32>,
}

impl Cs2Feed {
    pub fn read(&mut self, j: &Json) -> Vec<Seen> {
        let rounds = matches!(j.str("map.mode"), Some("competitive" | "casual" | "scrimcomp2v2"));
        let phase = j.str("round.phase");
        let freeze = phase == Some("freezetime");
        if freeze && !self.freeze {
            self.round += 1;
        }
        self.freeze = freeze;
        self.live = (rounds && phase == Some("live")).then_some(self.round);
        if j.at("map").is_none() {
            self.last = None; // back in the menu
            return Vec::new();
        }
        // After dying the feed follows whoever is being watched.
        let me = j.str("provider.steamid");
        if me.is_none() || me != j.str("player.steamid") {
            return Vec::new();
        }
        let get = |k: &str| j.num(&format!("player.match_stats.{k}")).map(|n| n.max(0.0) as u32);
        let (Some(k), Some(a), Some(d)) = (get("kills"), get("assists"), get("deaths")) else { return Vec::new() };
        let new = [k, a, d];
        let old = self.last.replace(new);
        // Totals that show up between rounds happened at some earlier, unknown time.
        let skip = freeze || matches!(j.str("map.phase"), Some("warmup"));
        let Some(old) = old.filter(|o| !skip && new.iter().zip(o).all(|(n, o)| n >= o)) else { return Vec::new() };
        let round = rounds.then_some(self.round);
        let mut v = Vec::new();
        for (i, kind) in [Kind::Kill, Kind::Assist, Kind::Death].into_iter().enumerate() {
            for _ in 0..(new[i] - old[i]).min(5) {
                v.push(Seen { kind, ago: 0.0, round });
            }
        }
        v
    }
}

/// Follows League's Live Client Data: a growing list of everything that happened in the match.
#[derive(Default)]
pub struct LeagueFeed {
    next: f64,
}

impl LeagueFeed {
    /// `me` is the player's name, `clock` the game's own time in seconds.
    pub fn read(&mut self, events: &Json, me: &str, clock: f64) -> Vec<Seen> {
        let list = events.list("Events");
        let top = list.iter().filter_map(|e| e.num("EventID")).fold(-1.0, f64::max);
        if top + 1.0 < self.next {
            self.next = 0.0; // a new match
        }
        let me = plain(me);
        let is_me = |s: Option<&str>| !me.is_empty() && s.is_some_and(|s| plain(s) == me);
        let mut v = Vec::new();
        for e in list {
            if e.num("EventID").is_none_or(|id| id < self.next) {
                continue;
            }
            let ago = (clock - e.num("EventTime").unwrap_or(clock)).max(0.0);
            // FastClip may have been started halfway through a match.
            if ago > 15.0 {
                continue;
            }
            let mut add = |kind| v.push(Seen { kind, ago, round: None });
            match e.str("EventName") {
                Some("ChampionKill") => {
                    if is_me(e.str("KillerName")) {
                        add(Kind::Kill);
                    } else if is_me(e.str("VictimName")) {
                        add(Kind::Death);
                    } else if e.list("Assisters").iter().any(|a| matches!(a, Json::Str(s) if is_me(Some(s)))) {
                        add(Kind::Assist);
                    }
                }
                Some(what @ ("DragonKill" | "BaronKill" | "HeraldKill")) if is_me(e.str("KillerName")) => {
                    let stolen = e.str("Stolen").is_some_and(|s| s.eq_ignore_ascii_case("true"));
                    add(Kind::Objective(match (what, stolen) {
                        ("DragonKill", false) => "Dragon",
                        ("DragonKill", true) => "Dragon steal",
                        ("BaronKill", false) => "Baron",
                        ("BaronKill", true) => "Baron steal",
                        (_, false) => "Herald",
                        (_, true) => "Herald steal",
                    }));
                }
                Some("Multikill") if is_me(e.str("KillerName")) => add(Kind::Streak(e.num("KillStreak").unwrap_or(0.0) as u32)),
                _ => {}
            }
        }
        self.next = top + 1.0;
        v
    }

    pub fn has_news(&self, events: &Json) -> bool {
        let top = events.list("Events").iter().filter_map(|e| e.num("EventID")).fold(-1.0, f64::max);
        top + 1.0 != self.next
    }
}

/// Follows Dota 2's Game State Integration.
#[derive(Default)]
pub struct DotaFeed {
    last: Option<[u32; 3]>,
    game: String,
}

impl DotaFeed {
    pub fn read(&mut self, j: &Json) -> Vec<Seen> {
        // Someone watching a match gets every player's numbers, in another shape, and no "kills" here.
        let get = |k: &str| j.num(&format!("player.{k}")).map(|n| n.max(0.0) as u32);
        let (Some(k), Some(a), Some(d)) = (get("kills"), get("assists"), get("deaths")) else {
            self.last = None;
            return Vec::new();
        };
        let id = j.str("map.matchid").unwrap_or("");
        if id != self.game {
            self.game = id.into();
            self.last = None;
        }
        let new = [k, a, d];
        let Some(old) = self.last.replace(new) else { return Vec::new() };
        let mut v = Vec::new();
        for (i, kind) in [Kind::Kill, Kind::Assist, Kind::Death].into_iter().enumerate() {
            for _ in 0..new[i].saturating_sub(old[i]).min(5) {
                v.push(Seen { kind, ago: 0.0, round: None });
            }
        }
        v
    }
}

/// Follows Rocket League's Stats API.
///
/// It reports on everyone in the match without saying who is playing on this PC, but it gives
/// details such as boost only for the player's own team. If that leaves several, the Steam
/// account settles it, or else who was on the team in earlier matches too.
#[derive(Default)]
pub struct RocketFeed {
    /// "Steam|7656...", when known.
    pub account: Option<String>,
    /// Those who were on the team in every match so far.
    pub always: Vec<String>,
    /// Everyone in this match: id, name, and whether they are on the player's team.
    players: Vec<(String, String, bool)>,
}

impl RocketFeed {
    pub fn new(account: Option<String>, always: Vec<String>) -> RocketFeed {
        RocketFeed { account, always, ..Default::default() }
    }

    fn team(&self) -> Vec<&(String, String, bool)> {
        let team: Vec<_> = self.players.iter().filter(|p| p.2).collect();
        // Spectators get the details of both teams, and aren't playing.
        if team.len() == self.players.len() { Vec::new() } else { team }
    }

    fn is_me(&self, name: Option<&str>) -> bool {
        let team = self.team();
        let steam = |id: &str| self.account.as_ref().is_some_and(|a| id.split('|').take(2).eq(a.split('|')));
        let me = team.iter().copied().find(|p| steam(&p.0)).or_else(|| {
            let known: Vec<_> = team.iter().copied().filter(|p| self.always.contains(&p.0)).collect();
            match (&team[..], &known[..]) {
                ([one], _) | (_, [one]) => Some(*one),
                _ => None,
            }
        });
        me.is_some_and(|p| Some(p.1.as_str()) == name)
    }

    /// "2v2", from who is there. The playlist comes as a number that nobody explains.
    pub fn scene(&self) -> Scene {
        let n = self.players.len().div_ceil(2);
        Scene { mode: if (1..=4).contains(&n) { format!("{n}v{n}") } else { String::new() }, who: String::new() }
    }

    /// Returns what happened, and whether `always` changed and is worth storing.
    pub fn read(&mut self, j: &Json) -> (Vec<Seen>, bool) {
        let inner = j.str("Data").and_then(Json::parse);
        let empty = Json::Null;
        let d = inner.as_ref().or(j.at("Data")).unwrap_or(&empty);
        let one = |kind| (vec![Seen { kind, ago: 0.0, round: None }], false);
        match j.str("Event").unwrap_or("") {
            "UpdateState" => {
                for p in d.list("Players") {
                    let (Some(id), Some(name)) = (p.str("PrimaryId"), p.str("Name")) else { continue };
                    let mate = p.at("Boost").is_some();
                    match self.players.iter_mut().find(|p| p.0 == id) {
                        // A demolished car has no details for a moment.
                        Some(p) => p.2 |= mate,
                        None => self.players.push((id.into(), name.into(), mate)),
                    }
                }
            }
            "MatchEnded" => {
                let team: Vec<String> = self.team().iter().map(|p| p.0.clone()).collect();
                if team.is_empty() {
                    return (Vec::new(), false);
                }
                let both: Vec<String> = self.always.iter().filter(|id| team.contains(id)).cloned().collect();
                // Nobody in common means that someone else is playing now.
                let next = if both.is_empty() { team } else { both };
                let news = next != self.always;
                self.always = next;
                return (Vec::new(), news);
            }
            "MatchCreated" | "MatchDestroyed" => self.players.clear(),
            "GoalScored" if self.is_me(d.str("Scorer.Name")) => return one(Kind::Goal),
            "GoalScored" if self.is_me(d.str("Assister.Name")) => return one(Kind::Assist),
            "StatfeedEvent" if self.is_me(d.str("MainTarget.Name")) => match d.str("EventName").unwrap_or("").to_lowercase().as_str() {
                "save" | "epicsave" => return one(Kind::Save),
                "demolish" => return one(Kind::Demo),
                _ => {}
            },
            _ => {}
        }
        (Vec::new(), false)
    }
}

/// Cuts a stream of JSON objects into single ones, whatever is between them.
#[derive(Default)]
pub struct Splitter {
    buf: Vec<u8>,
    depth: u32,
    quoted: bool,
    escaped: bool,
}

impl Splitter {
    pub fn feed(&mut self, data: &[u8], mut each: impl FnMut(&str)) {
        for &c in data {
            if self.depth == 0 && c != b'{' {
                continue;
            }
            self.buf.push(c);
            if self.quoted {
                match c {
                    _ if self.escaped => self.escaped = false,
                    b'\\' => self.escaped = true,
                    b'"' => self.quoted = false,
                    _ => {}
                }
                continue;
            }
            match c {
                b'"' => self.quoted = true,
                b'{' => self.depth += 1,
                b'}' => self.depth -= 1,
                _ => {}
            }
            if self.depth == 0 {
                if let Ok(s) = std::str::from_utf8(&self.buf) {
                    each(s);
                }
                self.buf.clear();
            }
            if self.buf.len() > 4 << 20 {
                *self = Splitter::default();
            }
        }
    }
}

/// Changes `key=value` in an ini file, and returns the new text and the old value.
pub fn ini_set(text: &str, key: &str, value: &str) -> Option<(String, String)> {
    let mut old = None;
    let lines: Vec<String> = text
        .split('\n')
        .map(|l| match l.split_once('=') {
            Some((k, v)) if old.is_none() && k.trim().eq_ignore_ascii_case(key) => {
                old = Some(v.trim().to_string());
                format!("{k}={value}{}", if l.ends_with('\r') { "\r" } else { "" })
            }
            _ => l.to_string(),
        })
        .collect();
    Some((lines.join("\n"), old?))
}
