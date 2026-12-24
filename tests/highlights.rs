use fastclip::highlights::*;
use fastclip::json::Json;
use fastclip::ring::{Ring, SEC, VIDEO};
use Kind::*;

fn rule() -> Rule {
    Rule { on: true, ..Rule::new(Game::Cs2) }
}

/// Plays events (seconds, kind, round) with a poll every second; returns (label, from, to).
fn play(rule: &Rule, game: Game, events: &[(i64, Kind, Option<u32>)], live: impl Fn(i64) -> Option<u32>) -> Vec<(String, i64, i64)> {
    let mut h = Highlights::default();
    let mut out = Vec::new();
    for t in 0..900 {
        h.round_is(live(t));
        out.extend(h.poll(t * SEC));
        for (_, k, r) in events.iter().filter(|e| e.0 == t) {
            h.add(game, rule, *k, t * SEC, *r);
        }
    }
    assert!(h.needs().is_none());
    out.into_iter().map(|h| (h.label, h.from / SEC, h.to / SEC)).collect()
}

#[test]
fn four_kills_in_a_round_are_one_clip() {
    // Gaps far longer than before + after: the round is what holds them together.
    let r = Some(1);
    let ev = [(100, Kill, r), (110, Kill, r), (170, Kill, r), (175, Kill, r)];
    let live = |t| (80..180).contains(&t).then_some(1);
    assert_eq!(play(&rule(), Game::Cs2, &ev, live), [("Quadra kill".into(), 80, 195)]);
    let five = [ev[0], ev[1], ev[2], ev[3], (178, Kill, r)];
    assert_eq!(play(&rule(), Game::Cs2, &five, live)[0].0, "Ace");
}

#[test]
fn rounds_are_kept_apart() {
    let ev = [(100, Kill, Some(1)), (125, Kill, Some(2)), (130, Kill, Some(2))];
    let live = |t| if t < 105 { Some(1) } else { (t > 120 && t < 140).then_some(2) };
    assert_eq!(play(&rule(), Game::Cs2, &ev, live), [("Kill".into(), 80, 120), ("Double kill".into(), 105, 150)]);
}

#[test]
fn without_rounds_one_fight_is_one_clip() {
    let ev = [(100, Kill, None), (119, Kill, None), (140, Kill, None), (300, Kill, None)];
    assert_eq!(play(&rule(), Game::League, &ev, |_| None), [("2 kills".into(), 80, 139), ("Kill".into(), 120, 160), ("Kill".into(), 280, 320)]);
    let ev = [(100, Kill, None), (105, Kill, None), (105, Streak(2), None), (112, Kill, None), (112, Streak(3), None)];
    assert_eq!(play(&rule(), Game::League, &ev, |_| None), [("Triple kill".into(), 80, 132)]);
}

#[test]
fn settings_decide_what_counts() {
    let ev = [(100, Kill, None), (105, Kill, None), (110, Death, None), (300, Assist, None)];
    let r = Rule { least: 3, ..rule() };
    assert!(play(&r, Game::League, &ev, |_| None).is_empty());
    let r = Rule { events: Assist.bit() | Death.bit(), before: 5, after: 10, ..rule() };
    assert_eq!(play(&r, Game::League, &ev, |_| None), [("Death".into(), 105, 120), ("Assist".into(), 295, 310)]);
    assert!(play(&Rule { on: false, ..rule() }, Game::League, &ev, |_| None).is_empty());
    let mut c = fastclip::config::Config::new("/x".into());
    c.rules[1] = Rule { before: 45, least: 4, ..r };
    assert_eq!(fastclip::config::Config::parse(&c.text(), "/x".into()), c);
    assert_eq!(c.hold_seconds(), 50);
    // The previous version's format still loads.
    let old = Rule::parse("true,true,false,true,2,15,30").unwrap();
    assert_eq!(old, Rule { on: true, events: Kill.bit() | Death.bit(), least: 2, before: 15, after: 30 });
}

fn gs(phase: &str, k: u32, a: u32, d: u32, watching: &str) -> Json {
    Json::parse(&format!(
        r#"{{"provider":{{"name":"Counter-Strike 2","appid":730,"steamid":"76561"}},"map":{{"mode":"competitive","phase":"live","round":3}},
        "round":{{"phase":"{phase}"}},"player":{{"steamid":"{watching}","state":{{"health":100,"round_kills":1}},"match_stats":{{"kills":{k},"assists":{a},"deaths":{d},"mvps":0,"score":0}}}}}}"#
    ))
    .unwrap()
}

#[test]
fn counter_strike_feed() {
    let mut f = Cs2Feed::default();
    let kinds = |v: Vec<Seen>| v.into_iter().map(|s| s.kind).collect::<Vec<_>>();
    assert!(f.read(&gs("live", 7, 2, 3, "76561")).is_empty()); // joined halfway: a starting point only
    assert!(f.read(&gs("freezetime", 7, 2, 3, "76561")).is_empty());
    assert_eq!(f.live, None);
    let k = f.read(&gs("live", 8, 2, 3, "76561"));
    assert_eq!((k.len(), k[0].kind, k[0].round), (1, Kill, f.live));
    assert_eq!(kinds(f.read(&gs("live", 10, 3, 3, "76561"))), [Kill, Kill, Assist]);
    assert_eq!(kinds(f.read(&gs("live", 10, 3, 4, "76561"))), [Death]);
    assert!(f.read(&gs("live", 25, 9, 1, "999")).is_empty()); // watching a teammate
    assert!(f.read(&gs("freezetime", 11, 3, 4, "76561")).is_empty());
    assert!(f.read(&gs("live", 0, 0, 0, "76561")).is_empty()); // new match
    assert_eq!(kinds(f.read(&gs("live", 1, 0, 0, "76561"))), [Kill]);
    assert!(f.read(&Json::parse(r#"{"provider":{"steamid":"76561"},"player":{"steamid":"76561"}}"#).unwrap()).is_empty());
}

#[test]
fn league_feed() {
    let ev = |s: &str| Json::parse(&format!(r#"{{"Events":[{{"EventID":0,"EventName":"GameStart","EventTime":0.02}}{s}]}}"#)).unwrap();
    let a = r#",{"EventID":1,"EventName":"ChampionKill","EventTime":100.5,"KillerName":"Alex","VictimName":"Bot","Assisters":[]}"#;
    let b = r#",{"EventID":2,"EventName":"ChampionKill","EventTime":104,"KillerName":"Alex#EUW","VictimName":"B","Assisters":["C"]},
        {"EventID":3,"EventName":"Multikill","EventTime":104,"KillerName":"Alex","KillStreak":2},
        {"EventID":4,"EventName":"ChampionKill","EventTime":105,"KillerName":"C","VictimName":"D","Assisters":["alex"]},
        {"EventID":5,"EventName":"ChampionKill","EventTime":106,"KillerName":"Turret_T2","VictimName":"Alex","Assisters":[]}"#;
    let mut f = LeagueFeed::default();
    let v = f.read(&ev(a), "Alex#EUW", 101.0);
    assert_eq!((v.len(), v[0].kind, v[0].ago), (1, Kill, 0.5));
    assert!(!f.has_news(&ev(a)));
    let all = ev(&(a.to_string() + b));
    assert!(f.has_news(&all));
    assert_eq!(f.read(&all, "Alex#EUW", 106.0).iter().map(|s| s.kind).collect::<Vec<_>>(), [Kill, Streak(2), Assist, Death]);
    assert!(f.read(&ev(""), "Alex#EUW", 1.0).is_empty()); // next match
    assert_eq!(f.read(&ev(a), "Alex#EUW", 101.0).len(), 1);
    assert!(LeagueFeed::default().read(&all, "Alex", 900.0).is_empty()); // started late
}

#[test]
fn json_handles_the_odd_and_the_broken() {
    let j = Json::parse("{\"a\":{\"b\":[1,-2.5e1,true,null,\"x\\u00e9\\ud83d\\ude00\\n\"]}}").unwrap();
    assert_eq!(j.list("a.b")[4], Json::Str("xé😀\n".into()));
    assert_eq!(j.list("a.b")[1], Json::Num(-25.0));
    for bad in ["", "{", "[1,", "{\"a\"}", "\"\\u12", "[1 2]", "nul", &"[".repeat(5000)] {
        assert_eq!(Json::parse(bad), None);
    }
}

#[test]
fn footage_is_held_until_the_highlight_is_done() {
    let mut r = Ring::new(std::env::temp_dir(), 10 * SEC, true);
    let push = |r: &mut Ring, a: i64, b: i64| (a..b).for_each(|t| r.push(VIDEO, true, t * SEC, &[1]).unwrap());
    push(&mut r, 0, 30);
    r.hold(Some(22 * SEC));
    push(&mut r, 30, 100);
    let s = r.snapshot(22 * SEC, 60 * SEC).unwrap();
    assert_eq!((s.video[0].1.pts / SEC, s.video.last().unwrap().1.pts / SEC), (22, 60));
    r.hold(None);
    push(&mut r, 100, 101);
    assert!(r.snapshot(0, i64::MAX).unwrap().video[0].1.pts >= 86 * SEC);
}

#[test]
fn dota_multikills() {
    let ev = |ts: &[i64]| ts.iter().map(|t| (*t, Kill, None)).collect::<Vec<_>>();
    let label = |ts: &[i64]| play(&rule(), Game::Dota, &ev(ts), |_| None)[0].0.clone();
    assert_eq!(label(&[100, 117, 130, 140, 158]), "Rampage");
    assert_eq!(label(&[100, 110, 120, 130]), "Ultra kill");
    assert_eq!(label(&[100, 119]), "2 kills"); // one clip, but too far apart for a double
    let mut f = DotaFeed::default();
    let j = |m: &str, k: u32| Json::parse(&format!(r#"{{"map":{{"matchid":"{m}"}},"player":{{"steamid":"1","kills":{k},"assists":0,"deaths":0}}}}"#)).unwrap();
    assert!(f.read(&j("a", 4)).is_empty());
    assert_eq!(f.read(&j("a", 6)).len(), 2);
    assert!(f.read(&j("b", 9)).is_empty());
    assert!(f.read(&Json::parse(r#"{"player":{"team2":{"player0":{"kills":3}}}}"#).unwrap()).is_empty());
}

#[test]
fn league_objectives() {
    let j = Json::parse(r#"{"Events":[{"EventID":1,"EventName":"BaronKill","EventTime":10,"KillerName":"Alex","Stolen":"True","Assisters":[]}]}"#).unwrap();
    let seen = LeagueFeed::default().read(&j, "Alex#EUW", 10.0);
    assert_eq!(seen[0].kind, Objective("Baron steal"));
    let r = Rule { events: Kill.bit() | Objective("").bit(), ..rule() };
    let ev = [(100, Kill, None), (104, seen[0].kind, None)];
    assert_eq!(play(&r, Game::League, &ev, |_| None), [("Baron steal".into(), 80, 124)]);
}

fn rl(event: &str, data: &str) -> Json {
    Json::parse(&format!(r#"{{"Event":"{event}","Data":{data}}}"#)).unwrap()
}

#[test]
fn rocket_league_feed() {
    // Players whose id starts with + are on the player's own team.
    let state = |ids: &[&str]| {
        let p: Vec<String> = ids.iter().map(|i| {
            let id = i.trim_start_matches('+');
            format!(r#"{{"Name":"n{id}","PrimaryId":"{id}|0"{}}}"#, if *i == id { "" } else { r#","Boost":33"# })
        }).collect();
        rl("UpdateState", &format!(r#"{{"Players":[{}]}}"#, p.join(",")))
    };
    let goal = |who: &str| rl("GoalScored", &format!(r#"{{"Scorer":{{"Name":"n{who}"}},"Assister":{{"Name":"nEpic|2"}}}}"#));
    let feed = |n: &str, who: &str| rl("StatfeedEvent", &format!(r#"{{"EventName":"{n}","MainTarget":{{"Name":"n{who}"}}}}"#));
    // Steam knows who is playing.
    let mut f = RocketFeed::new(Some("Steam|7".into()), Vec::new());
    f.read(&state(&["+Steam|7", "+Epic|3", "Steam|77", "Epic|9"]));
    f.read(&state(&["Steam|7", "+Epic|3", "Steam|77", "Epic|9"])); // demolished
    assert_eq!(f.read(&goal("Steam|7")).0[0].kind, Goal);
    assert!(f.read(&goal("Epic|3")).0.is_empty() && f.read(&goal("Steam|77")).0.is_empty());
    assert_eq!(f.read(&feed("EpicSave", "Steam|7")).0[0].kind, Save);
    assert_eq!(f.read(&feed("Demolish", "Steam|7")).0[0].kind, Demo);
    assert!(f.read(&feed("Goal", "Steam|7")).0.is_empty()); // GoalScored already said so
    // Alone against one other, there is no doubt either.
    let mut f = RocketFeed::new(None, Vec::new());
    f.read(&state(&["+Epic|2", "Epic|5"]));
    assert_eq!(f.read(&goal("Epic|2")).0[0].kind, Goal);
    assert_eq!(f.read(&goal("Epic|5")).0[0].kind, Assist); // the test's assister is Epic|2
    // With team mates, it is whoever was there the match before too.
    let mut f = RocketFeed::new(None, Vec::new());
    f.read(&state(&["+Epic|2", "+Epic|3", "Epic|8", "Epic|9"]));
    assert!(f.read(&goal("Epic|2")).0.is_empty());
    assert!(f.read(&rl("MatchEnded", "{}")).1);
    f.read(&rl("MatchDestroyed", "{}"));
    f.read(&state(&["+Epic|2", "+Epic|4", "Epic|3", "Epic|9"]));
    assert_eq!(f.read(&goal("Epic|2")).0[0].kind, Goal);
    assert!(f.read(&feed("Save", "Epic|4")).0.is_empty());
    assert!(f.read(&rl("MatchEnded", "{}")).1);
    assert_eq!(f.always, ["Epic|2|0"]);
    // Watching someone else's match.
    f.read(&rl("MatchDestroyed", "{}"));
    f.read(&state(&["+Epic|2", "+Epic|4"]));
    assert!(f.read(&goal("Epic|2")).0.is_empty());
    // The payload can also arrive as text.
    let j = Json::parse(r#"{"Event":"UpdateState","Data":"{\"Players\":[{\"Name\":\"a\",\"PrimaryId\":\"E|1|0\",\"Boost\":1},{\"Name\":\"b\",\"PrimaryId\":\"E|2|0\"}]}"}"#).unwrap();
    let mut f = RocketFeed::default();
    f.read(&j);
    assert_eq!(f.read(&rl("GoalScored", r#"{"Scorer":{"Name":"a"}}"#)).0.len(), 1);
    let r = Rule { on: true, ..Rule::new(Game::RocketLeague) };
    let ev = [(100, Goal, None), (112, Goal, None), (125, Goal, None)];
    assert_eq!(play(&r, Game::RocketLeague, &ev, |_| None), [("Hat trick".into(), 90, 130)]);
}

#[test]
fn json_stream_is_cut_up() {
    let mut s = Splitter::default();
    let mut got = Vec::new();
    for part in ["\r\n{\"a\":{\"b\":\"}\\\"{\"}", "}{\"c\":1}\n{\"d\"", ":2}"] {
        s.feed(part.as_bytes(), |j| got.push(j.to_string()));
    }
    assert_eq!(got.len(), 3);
    assert!(got.iter().all(|j| Json::parse(j).is_some()));
}

#[test]
fn ini_changes_one_value() {
    let t = "[TAGame.MatchStatsExporter_TA]\r\nPort=49123\r\nPacketSendRate=0\r\n";
    let (new, old) = ini_set(t, "packetsendrate", "2").unwrap();
    assert_eq!((new.as_str(), old.as_str()), ("[TAGame.MatchStatsExporter_TA]\r\nPort=49123\r\nPacketSendRate=2\r\n", "0"));
    assert!(ini_set(t, "Other", "1").is_none());
}

#[test]
fn closing_keeps_the_highlight() {
    let mut h = Highlights::default();
    h.round_is(Some(1));
    h.add(Game::Cs2, &rule(), Kill, 100 * SEC, Some(1));
    assert!(h.poll(130 * SEC).is_empty()); // the round isn't over
    assert_eq!(h.take()[0].from, 80 * SEC);
    assert!(h.take().is_empty());
}

/// A real practice-tool session: 90 seconds of fighting used to pull in five minutes of kills.
#[test]
fn a_kill_every_half_minute_is_not_one_long_clip() {
    let s = |m: i64, s: i64| m * 60 + s;
    let mut ev = Vec::new();
    let mut kill = |t: i64, streak: u32| {
        ev.push((t, Kill, None));
        if streak > 1 {
            ev.push((t, Streak(streak), None));
        }
    };
    for (m, sec, n) in [
        (0, 37, 1), (0, 50, 1), (1, 0, 1), (1, 4, 2), (1, 13, 3), (1, 21, 4), (1, 28, 5), (2, 10, 1), (2, 50, 1), (3, 12, 1), (3, 18, 2),
        (3, 27, 3), (3, 38, 1), (3, 44, 2), (3, 52, 3), (4, 7, 1), (4, 14, 2), (4, 20, 3), (4, 37, 1), (5, 8, 1), (5, 15, 2), (5, 18, 3),
        (5, 22, 4), (5, 30, 5), (6, 4, 1), (6, 23, 1), (6, 53, 1), (6, 59, 2), (7, 10, 1), (7, 15, 2),
    ] {
        kill(s(m, sec), n);
    }
    let v = play(&rule(), Game::League, &ev, |_| None);
    assert_eq!(v[0], ("Penta kill".into(), 17, 108));
    assert!(v.iter().all(|(_, a, b)| b - a <= 130), "{v:?}");
    let pentas: Vec<_> = v.iter().filter(|c| c.0 == "Penta kill").collect();
    assert_eq!(pentas[1], &("Penta kill".into(), s(5, 8) - 20, s(5, 30) + 20));
    assert_eq!(v.len(), 7, "{v:?}");
}

#[test]
fn a_late_fifth_kill_still_counts() {
    let mut ev = Vec::new();
    for (t, n) in [(100, 1), (108, 2), (116, 3), (124, 4), (152, 5), (158, 5), (175, 1)] {
        ev.extend([(t, Kill, None), (t, Streak(n), None)]);
    }
    assert_eq!(play(&rule(), Game::League, &ev, |_| None), [("Penta kill".into(), 80, 178), ("Kill".into(), 155, 195)]);
}

#[test]
fn clips_say_what_was_played() {
    let players = Json::parse(r#"[{"championName":"Lux","summonerName":"Bo"},{"championName":"Kai'Sa","riotId":"Alex#EUW","summonerName":"Alex"}]"#).unwrap();
    let s = league_scene("SWIFTPLAY", &players, "Alex#EUW");
    assert_eq!(s.tell("Penta kill"), "Swiftplay, Kai'Sa, Penta kill");
    assert_eq!(league_scene("PRACTICETOOL", &Json::Null, "x").tell("Kill"), "Practice Tool, Kill");
    let j = Json::parse(r#"{"map":{"mode":"scrimcomp2v2","name":"de_dust2"}}"#).unwrap();
    assert_eq!(cs2_scene(&j).unwrap().tell("Ace"), "Wingman, Dust2, Ace");
    assert_eq!(cs2_scene(&gs("live", 0, 0, 0, "1")), None); // this one has no map name
    let j = Json::parse(r#"{"map":{"matchid":"7"},"hero":{"name":"npc_dota_hero_crystal_maiden"}}"#).unwrap();
    assert_eq!(dota_scene(&j).unwrap().who, "Crystal Maiden");
}
