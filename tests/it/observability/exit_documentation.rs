#[test]
fn documented_exit_codes_match_constants() {
    let doc = include_str!("../../../docs/status-and-sync.md");
    let section = doc
        .split_once("## Exit codes\n")
        .unwrap()
        .1
        .split_once("\n## ")
        .unwrap()
        .0;
    let actual: Vec<u8> = section
        .lines()
        .filter_map(|line| line.strip_prefix("| ")?.split_once(" |")?.0.parse().ok())
        .collect();
    assert_eq!(
        actual,
        vec![
            stw::error::exit::OK,
            stw::error::exit::FAILED,
            stw::error::exit::USAGE,
            stw::watch::command::EXIT_LOCKED,
            stw::watch::command::EXIT_TIMEOUT,
            stw::watch::command::EXIT_STALE,
            (128 + libc::SIGHUP) as u8,
            stw::error::exit::INTERRUPTED,
            (128 + libc::SIGTERM) as u8,
        ]
    );
}
