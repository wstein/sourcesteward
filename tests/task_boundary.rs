//! Task rules compile independently of Git, storage, and the CLI.
#[path = "../src/task/domain.rs"]
mod domain;

#[test]
fn explicit_default_or_sole_stream_and_no_guessing() {
    let streams = [("one", 1), ("two", 2)];
    assert_eq!(domain::choose(&streams, Some("two"), Some(1)).unwrap(), 2);
    assert_eq!(domain::choose(&streams, None, Some(1)).unwrap(), 1);
    assert_eq!(domain::choose(&streams[..1], None, None).unwrap(), 1);
    assert!(domain::choose(&streams, None, None).is_err());
    assert!(domain::choose(&streams, None, Some(3)).is_err());
    assert!(domain::choose(&[("one", 1), ("one", 2)], Some("one"), None).is_err());
    assert!(domain::choose(&streams, Some("unknown"), None)
        .unwrap_err()
        .contains("one, two"));
    assert_eq!(domain::title("  example  ").unwrap(), "example");
    for bad in ["   ", "a\nb", "\tbad", "a\u{7f}"] {
        assert!(domain::title(bad).is_err());
    }
}

#[test]
fn start_requires_open_unbased_unclaimed_work_and_one_matching_stream() {
    let streams = [(1, "main"), (2, "topic")];
    assert_eq!(
        domain::start(true, false, false, 2, &streams).unwrap(),
        "topic"
    );
    assert!(domain::start(false, false, false, 1, &streams).is_err());
    assert!(domain::start(true, true, false, 1, &streams).is_err());
    assert!(domain::start(true, false, true, 1, &streams).is_err());
    assert!(domain::start(true, false, false, 3, &streams).is_err());
    assert!(domain::start(true, false, false, 1, &[(1, "a"), (1, "b")]).is_err());
}

#[test]
fn the_state_follows_the_end_then_claim_and_local_checkout() {
    use domain::{state, Life, State};
    assert_eq!(state(Life::Open, false, None), State::Created);
    assert_eq!(state(Life::Open, true, Some(true)), State::Active);
    assert_eq!(state(Life::Open, true, Some(false)), State::Elsewhere);
    assert_eq!(state(Life::Landed, true, Some(true)), State::Landed);
    assert_eq!(state(Life::Abandoned, false, None), State::Abandoned);
    // No command writes these: they are not guessed.
    assert_eq!(state(Life::Open, true, None), State::Unknown);
    assert_eq!(state(Life::Open, false, Some(true)), State::Unknown);
}
