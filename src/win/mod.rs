mod audio;
mod draw;
mod feeds;
mod games;
mod media;
mod player;
mod recorder;
mod selftest;
mod ui;
mod update;
mod util;
mod video;

pub fn start() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let has = |a: &str| args.iter().any(|x| x == a);
    util::set_dpi_aware();
    util::adopt_nab();
    if has("--quit") {
        recorder::ask_to_quit();
    } else if has("--recorder") {
        recorder::run();
    } else if has("--adopt") {
        // The installer runs this before it removes the app's earlier version.
    } else if has("--disconnect") {
        feeds::disconnect_all();
    } else if let Some(i) = args.iter().position(|a| a == "--self-test") {
        selftest::run(std::path::Path::new(args.get(i + 1).map_or("", |s| s)));
    } else if let Some(i) = args.iter().position(|a| a == "--test-capture") {
        selftest::capture(std::path::Path::new(args.get(i + 1).map_or(".", |s| s)));
    } else {
        recorder::ensure_running();
        ui::run();
    }
}
