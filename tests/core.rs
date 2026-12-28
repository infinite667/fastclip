use fastclip::{config, h264, mp4, ring::*};
use std::path::{Path, PathBuf};
use std::process::Command;

fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("fastclip-test-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn run(cmd: &str, args: &[&str]) -> String {
    let o = Command::new(cmd).args(args).output().unwrap();
    assert!(o.status.success(), "{cmd}: {}", String::from_utf8_lossy(&o.stderr));
    String::from_utf8_lossy(&o.stdout).into_owned() + &String::from_utf8_lossy(&o.stderr)
}

/// 20 s of real H.264 and AAC, split into packets the way the encoders deliver them.
fn media(dir: &Path) -> (Vec<Vec<u8>>, Vec<Vec<u8>>) {
    let (v, a) = (dir.join("v.h264"), dir.join("a.aac"));
    run("ffmpeg", &["-v", "error", "-y", "-f", "lavfi", "-i", "testsrc2=s=320x180:r=60:d=20", "-c:v", "libx264", "-preset",
        "ultrafast", "-pix_fmt", "yuv420p", "-g", "60", "-bf", "0", "-x264-params", "aud=1:repeat-headers=1", v.to_str().unwrap()]);
    run("ffmpeg", &["-v", "error", "-y", "-f", "lavfi", "-i", "sine=440:r=48000:d=20", "-ac", "2", "-c:a", "aac", a.to_str().unwrap()]);
    let v = std::fs::read(v).unwrap();
    let mut cuts: Vec<usize> = v.windows(5).enumerate().filter(|(_, w)| w == &[0, 0, 0, 1, 9]).map(|(i, _)| i).collect();
    cuts.push(v.len());
    let video = cuts.windows(2).map(|w| v[w[0]..w[1]].to_vec()).collect();
    let a = std::fs::read(a).unwrap();
    let (mut at, mut audio) = (0, Vec::new());
    while at + 7 < a.len() {
        let n = ((a[at + 3] as usize & 3) << 11) | (a[at + 4] as usize) << 3 | a[at + 5] as usize >> 5;
        audio.push(a[at + 7..at + n].to_vec());
        at += n;
    }
    (video, audio)
}

fn feed(ring: &mut Ring, video: &[Vec<u8>], audio: &[Vec<u8>]) -> h264::ParamSets {
    let (mut ps, mut buf, mut ai) = (h264::ParamSets::default(), Vec::new(), 0);
    for (i, au) in video.iter().enumerate() {
        let pts = 1_000 * SEC + i as i64 * SEC / 60;
        let key = h264::to_length_prefixed(au, &mut buf, &mut ps);
        ring.push(VIDEO, key, pts, &buf).unwrap();
        // Sound trails the picture, as it does live.
        while ai < audio.len() && ai as i64 * 1024 * SEC / 48_000 < (i as i64 - 6) * SEC / 60 {
            ring.push(AUDIO, true, 1_000 * SEC + ai as i64 * 1024 * SEC / 48_000, &audio[ai]).unwrap();
            ai += 1;
        }
    }
    ps
}

fn probe(p: &Path, what: &str) -> f64 {
    run("ffprobe", &["-v", "error", "-select_streams", &what[..1], "-show_entries", &format!("stream={}", &what[2..]),
        "-of", "csv=p=0", p.to_str().unwrap()]).trim().parse().unwrap()
}

/// Decoding the whole file must not print a single warning.
fn decodes(p: &Path) {
    let log = run("ffmpeg", &["-v", "warning", "-xerror", "-i", p.to_str().unwrap(), "-f", "null", "-"]);
    assert_eq!(log.trim(), "");
}

#[test]
fn saves_and_trims_real_media() {
    for in_memory in [true, false] {
        let d = tmp(&format!("save{in_memory}"));
        let (v, a) = media(&d);
        let mut ring = Ring::new(d.clone(), 8 * SEC, in_memory);
        let ps = feed(&mut ring, &v, &a);
        assert_eq!(ring.held(), 8 * SEC);
        let snap = ring.snapshot(ring.newest() - 8 * SEC, i64::MAX).unwrap();
        let info = mp4::VideoInfo { width: 320, height: 180, avcc: ps.avcc(), fps: 60 };
        // Keep recording after the snapshot: the save must not notice.
        feed(&mut ring, &v, &a);
        let clip = d.join("clip.mp4");
        let len = mp4::save_snapshot(&clip, &snap, &info).unwrap() as f64 / SEC as f64;
        assert!((8.0..9.1).contains(&len), "{len}");
        decodes(&clip);
        assert!((probe(&clip, "v:duration") - len).abs() < 0.03);
        assert!((probe(&clip, "a:duration") - len).abs() < 0.2);
        assert!((mp4::duration(&clip).unwrap() - len).abs() < 0.03);

        let cut = d.join("cut.mp4");
        mp4::trim(&clip, &cut, 2.5, 5.25).unwrap();
        decodes(&cut);
        assert!((probe(&cut, "v:duration") - 2.75).abs() < 0.05);
        assert!((probe(&cut, "a:duration") - 2.75).abs() < 0.05);
        // The first shown frame is the one at 2.5 s, not the keyframe before it.
        let frame = |p: &Path, at: &str| {
            let o = Command::new("ffmpeg").args(["-v", "error", "-i", p.to_str().unwrap(), "-ss", at, "-frames:v", "1", "-f", "rawvideo", "-"]).output().unwrap();
            o.stdout
        };
        assert_eq!(frame(&cut, "0"), frame(&clip, "2.5"));
        // Trimming a trim works too.
        let again = d.join("again.mp4");
        mp4::trim(&cut, &again, 1.0, 2.0).unwrap();
        assert_eq!(frame(&again, "0"), frame(&clip, "3.5"));

        // Three parts in one: each starts at its nearest keyframe, and sound keeps up.
        let keys = mp4::keyframes(&clip).unwrap();
        assert!(keys.len() >= 8 && keys[0] == 0.0 && (keys[3] - 3.0).abs() < 0.01, "{keys:?}");
        let joined = d.join("joined.mp4");
        mp4::join(&clip, &joined, &[(1.1, 2.0), (3.9, 4.5), (6.0, 7.75)]).unwrap();
        decodes(&joined);
        assert!((probe(&joined, "v:duration") - 3.25).abs() < 0.02, "{}", probe(&joined, "v:duration"));
        assert!((probe(&joined, "a:duration") - 3.25).abs() < 0.03, "{}", probe(&joined, "a:duration"));
        for (at, was) in [("0", "1"), ("1", "4"), ("1.5", "6"), ("3", "7.5")] {
            assert_eq!(frame(&joined, at), frame(&clip, was), "{at}");
        }
        assert!(mp4::join(&clip, &joined, &[(50.0, 60.0)]).is_err());
        std::fs::remove_dir_all(d).unwrap();
    }
}

#[test]
fn pin_keeps_a_long_recording() {
    let d = tmp("pin");
    let mut r = Ring::new(d.clone(), 5 * SEC, true);
    let go = |r: &mut Ring, a: i64, b: i64| (a * 10..b * 10).for_each(|i| r.push(VIDEO, i % 10 == 0, i * SEC / 10, &[7; 100]).unwrap());
    go(&mut r, 0, 20);
    r.pin();
    go(&mut r, 20, 80);
    let from = r.unpin().unwrap();
    let s = r.snapshot(from, i64::MAX).unwrap();
    assert_eq!(s.video[0].1.pts, 19 * SEC);
    assert_eq!(s.video.len(), 610);
    go(&mut r, 80, 90);
    assert!(r.snapshot(0, i64::MAX).unwrap().video.len() < 110);
    let mut b = Vec::new();
    s.video[300].0.read_into(s.video[300].1.off, 100, &mut b).unwrap();
    assert_eq!(b, [7; 100]);
    std::fs::remove_dir_all(d).unwrap();
}

#[test]
fn nothing_to_save_yet() {
    let mut r = Ring::new(PathBuf::new(), SEC, true);
    assert!(r.snapshot(0, i64::MAX).is_none());
    r.push(VIDEO, false, 1, &[1]).unwrap();
    assert!(r.snapshot(0, i64::MAX).is_none());
}

#[test]
fn broken_files_are_errors_not_crashes() {
    let d = tmp("broken");
    let (v, a) = media(&d);
    let mut ring = Ring::new(d.clone(), 3 * SEC, true);
    let ps = feed(&mut ring, &v, &a);
    let p = d.join("c.mp4");
    let info = mp4::VideoInfo { width: 320, height: 180, avcc: ps.avcc(), fps: 60 };
    mp4::save_snapshot(&p, &ring.snapshot(0, i64::MAX).unwrap(), &info).unwrap();
    let good = std::fs::read(&p).unwrap();
    for i in (0..6000).step_by(3) {
        let mut b = good.clone();
        b[i] ^= 0xff;
        std::fs::write(&p, &b).unwrap();
        let _ = mp4::duration(&p);
        let _ = mp4::read(&p);
    }
    std::fs::write(&p, &good[..200]).unwrap();
    assert!(mp4::read(&p).is_err());
    std::fs::remove_dir_all(d).unwrap();
}

#[test]
fn settings_and_hotkeys() {
    let mut c = config::Config::new("/clips".into());
    c.seconds = 600;
    c.mic = true;
    c.folder = "D:\\My = clips".into();
    assert_eq!(config::Config::parse(&c.text(), "/x".into()), c);
    assert_eq!(config::Config::parse("seconds=0\nfps=x", "/x".into()).seconds, 5);
    for k in ["Alt+F8", "Ctrl+Shift+K", "F13", "Num0", "Ctrl+Alt+PageUp"] {
        let (m, v) = config::parse_hotkey(k).unwrap();
        assert_eq!(config::name_hotkey(m, v).unwrap(), k);
    }
    assert_eq!(config::parse_hotkey("Alt+"), None);
    assert_eq!(config::name_hotkey(0, 0x41), None);
    assert_eq!(config::clock(3725), "1:02:05");
}

#[test]
fn a_match_runs_alongside_clips_and_recordings() {
    let d = tmp("match");
    let mut r = Ring::new(d.clone(), 5 * SEC, false);
    let go = |r: &mut Ring, a: i64, b: i64| (a * 10..b * 10).for_each(|i| r.push(VIDEO, i % 10 == 0, i * SEC / 10, &[7; 100]).unwrap());
    go(&mut r, 0, 20);
    r.match_begins();
    go(&mut r, 20, 40);
    r.pin();
    go(&mut r, 40, 3000);
    // A clip, and then a recording, in the middle of it.
    let clip = r.snapshot(r.newest() - 5 * SEC, i64::MAX).unwrap();
    assert!((50..=70).contains(&clip.video.len()));
    let from = r.unpin().unwrap();
    assert_eq!(r.snapshot(from, i64::MAX).unwrap().video.len(), 29_610);
    assert!(r.held() <= 5 * SEC && r.in_match());
    let from = r.match_ends().unwrap();
    let whole = r.snapshot(from, i64::MAX).unwrap();
    assert_eq!(whole.video.len(), 29_810);
    go(&mut r, 3000, 3001);
    assert!(r.size() < 11_000);
    std::fs::remove_dir_all(d).unwrap();
}

#[test]
fn only_surplus_matches_are_deleted() {
    let d = tmp("surplus");
    let put = |game: &str, name: &str| {
        std::fs::create_dir_all(d.join(game)).unwrap();
        std::fs::write(d.join(game).join(name), "x").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(15));
    };
    put("Dota 2", "Dota 2 2026-12-24 10-00-00 Axe, Full match.mp4");
    put("VALORANT", "VALORANT 2026-12-24 11-00-00 Full match (2).mp4");
    put("VALORANT", "My best Full match.mp4");
    put("VALORANT", "VALORANT 2026-12-24 11-00-00 Full match cut.mp4");
    put("VALORANT", "VALORANT 2026-12-24 11-30-00 Ace.mp4");
    put("VALORANT", "VALORANT 2026-12-24 11-40-00 Ranked, Jett, Not a full match.mp4");
    put("VALORANT", "VALORANT 2026-12-24 12-00-00 Full match.mp4");
    let old = |n| fastclip::matches::surplus(&d, n).iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect::<Vec<_>>();
    assert_eq!(old(1), ["VALORANT 2026-12-24 11-00-00 Full match (2).mp4", "Dota 2 2026-12-24 10-00-00 Axe, Full match.mp4"]);
    assert_eq!(old(2), ["Dota 2 2026-12-24 10-00-00 Axe, Full match.mp4"]);
    assert!(old(3).is_empty() && old(fastclip::matches::ALL).is_empty());
    std::fs::remove_dir_all(d).unwrap();
}

#[test]
fn names_read_back() {
    let game = "League of Legends";
    let n = fastclip::names::read("League of Legends 2026-12-24 15-21-08 Swiftplay, Kai'Sa, Penta kill", game);
    assert_eq!((n.mode.as_str(), n.who.as_str(), n.what.as_str(), n.stamp.as_str()), ("Swiftplay", "Kai'Sa", "Penta kill", "2026-12-24 15-21-08"));
    assert_eq!(n.title(), "Penta kill, Kai'Sa");
    let title = |s: &str| fastclip::names::read(s, game).title();
    assert_eq!(title("League of Legends 2026-12-24 15-21-08 Penta kill"), "Penta kill");
    assert_eq!(title("League of Legends 2026-12-24 15-21-08"), "Clip");
    assert_eq!(title("League of Legends 2026-12-24 15-21-08 (2)"), "Clip (2)");
    assert_eq!(title("My best game, ever"), "My best game, ever");
    assert_eq!(title("League of Legends"), "League of Legends");
    assert_eq!(title("árvíztűrő tükörfúrógép"), "árvíztűrő tükörfúrógép");
}

#[test]
fn games_keep_their_own_settings() {
    let mut c = config::Config::new("/x".into());
    c.choose(config::Choice { exe: "C:\\Java\\javaw.exe".into(), seconds: 90, ..config::Choice::new("Mine|craft = fun") });
    c.choose(config::Choice { matches: false, ..config::Choice::new("VALORANT") });
    let mut d = config::Config::parse(&c.text(), "/x".into());
    assert_eq!(d, c);
    assert_eq!((d.seconds_for("Mine|craft = fun"), d.seconds_for("VALORANT"), d.hold_seconds()), (90, 30, 90));
    d.choose(config::Choice::new("VALORANT"));
    assert_eq!(d.games.len(), 1);
    // Smaller pictures need less, though not in proportion.
    assert_eq!(d.ceiling(1920, 1080), 16_000_000);
    assert!((8_000_000..10_000_000).contains(&d.ceiling(1280, 720)));
}

#[test]
fn a_failed_save_keeps_the_old_settings() {
    let d = tmp("settings");
    let path = d.join("new folder").join("settings.txt");
    let mut c = config::Config::new("/clips".into());
    c.seconds = 45;
    c.save(&path).unwrap();
    assert_eq!(config::Config::load(&path, "/clips".into()), c);
    c.seconds = 90;
    c.save(&path).unwrap();
    assert_eq!(config::Config::load(&path, "/clips".into()).seconds, 90);
    assert_eq!(std::fs::read_dir(path.parent().unwrap()).unwrap().count(), 1, "nothing is left behind");
    // A folder in the way stands in for a disk that can't be written to.
    std::fs::create_dir(path.with_extension("part")).unwrap();
    assert!(config::Config::new("/clips".into()).save(&path).is_err());
    assert_eq!(config::Config::load(&path, "/clips".into()).seconds, 90);
    std::fs::remove_dir_all(d).unwrap();
}

#[test]
fn busy_scenes_stay_below_the_ceiling() {
    let mut r = fastclip::rate::Rate::new(25, 16_000_000);
    let (mut qp, mut t) = (25u32, 0);
    // How large a second gets at a setting: six steps halve it.
    let mut play = |secs: i64, mbps: f64, listens: bool| {
        let mut last = 0.0;
        for _ in 0..secs * 60 {
            let rate = mbps * if listens { 2f64.powf((25.0 - qp as f64) / 6.0) } else { 1.0 };
            last = rate;
            t += SEC / 60;
            qp = r.add(t, (rate * 1e6 / 8.0 / 60.0) as usize).unwrap_or(qp);
        }
        (qp, last, r.broken())
    };
    assert_eq!(play(20, 6.0, true), (25, 6.0, false)); // calm: full quality, small size
    let (q, rate, _) = play(10, 40.0, true);
    assert!(q > 25 && rate <= 16.0, "{q} {rate}");
    assert_eq!(play(20, 6.0, true).0, 25); // and back
    assert!(play(20, 60.0, false).2); // an encoder that doesn't listen
}

#[test]
fn new_versions_are_recognised() {
    use fastclip::release::Release;
    let text = format!("version=0.10.0\ncommit={}\nsha256={}\nnews=Faster = better\n", "a".repeat(40), "B".repeat(64));
    let r = Release::parse(&text).unwrap();
    assert!(r.is_newer_than("0.9.3") && !r.is_newer_than("0.10.0") && !r.is_newer_than("1.0"));
    assert_eq!((r.news.as_str(), r.sha256), ("Faster = better", "b".repeat(64)));
    for bad in ["", "404: Not Found", &text.replace("0.10.0", "0.x"), &text.replace("aaaa", "../a"), &text.replace("BB", "")] {
        assert_eq!(Release::parse(bad), None);
    }
}
