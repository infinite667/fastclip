use fastclip::programs::helper;

#[test]
fn games_named_crash_are_games() {
    for exe in ["CrashBandicootNSaneTrilogy.exe", "CrashBandicoot4.exe", "CrashTeamRumble.exe", "eldenring.exe"] {
        assert!(!helper(&format!("D:\\Games\\{exe}")), "{exe}");
    }
    // Only the program's own name counts, not its folder's.
    assert!(!helper("D:\\Launcher\\game.exe"));
}

#[test]
fn what_comes_with_games_is_not_a_game() {
    for exe in [
        "UnityCrashHandler64.exe", "CrashReportClient.exe", "crashpad_handler.exe", "CrashSender1403.exe", "crash.exe", "EpicGamesLauncher.exe",
        "EasyAntiCheat_EOS_Setup.exe", "vc_redist.x64.exe", "steam.exe", "RiotClientServices.exe", "obs64.exe",
    ] {
        assert!(helper(&format!("D:\\Games\\{exe}")), "{exe}");
    }
}
