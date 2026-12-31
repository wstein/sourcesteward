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
