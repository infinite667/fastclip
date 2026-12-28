use fastclip::names::taken;

#[test]
fn a_clip_is_not_in_its_own_way() {
    let d = std::env::temp_dir().join(format!("fastclip-test-taken-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    let (ace, other) = (d.join("ace.mp4"), d.join("other.mp4"));
    std::fs::write(&ace, "x").unwrap();
    std::fs::write(&other, "y").unwrap();
    assert!(taken(&ace, &other));
    assert!(!taken(&ace, &d.join("free.mp4")));
    #[cfg(windows)]
    {
        let capital = d.join("Ace.mp4");
        assert!(capital.exists() && !taken(&ace, &capital) && taken(&other, &capital));
        std::fs::rename(&ace, &capital).unwrap();
        assert!(std::fs::read_dir(&d).unwrap().flatten().any(|f| f.file_name() == "Ace.mp4"));
    }
    std::fs::remove_dir_all(d).unwrap();
}
