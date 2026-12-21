//! The version `stw` reports: the package version plus, when the build knows it, the git hash as SemVer build metadata
//! (`0.7.0-dev+ab12cd34`, `0.7.0-dev+ab12cd34.dirty` with unsaved work). `build.rs` sets `STW_BUILD_REV`; this file is
//! also compiled into `build.rs`, so the pure parts below are tested here.

/// Build revision of this binary (set by `build.rs`), `None` when it was built without one.
pub const BUILD_REV: Option<&str> = option_env!("STW_BUILD_REV");

/// `pkg` alone, or `pkg+rev`. An empty `rev` counts as none.
pub fn format_version(pkg: &str, rev: Option<&str>) -> String {
    match rev {
        Some(rev) if !rev.is_empty() => format!("{pkg}+{rev}"),
        _ => pkg.to_string(),
    }
}

/// Version of this binary with the build revision, for `--version` and the journal.
pub fn full() -> String {
    format_version(env!("CARGO_PKG_VERSION"), BUILD_REV)
}

/// `--version` text after the program name: version and the pinned gix.
pub fn long() -> String {
    format!("{} (gitoxide {})", full(), crate::output::GIX_VERSION)
}

/// User agent of every HTTP request: the package version only, never the build revision.
pub const USER_AGENT: &str = concat!("stw/", env!("CARGO_PKG_VERSION"));

/// A build revision as `build.rs` accepts it: 1 to 40 lowercase hex digits, then optionally `.dirty`.
pub fn valid_rev(rev: &str) -> bool {
    let hex = rev.strip_suffix(".dirty").unwrap_or(rev);
    (1..=40).contains(&hex.len())
        && hex
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Revision from the output of `git rev-parse --short=8 HEAD` and whether the work tree has changes.
pub fn rev_from_git(head: &str, dirty: bool) -> Option<String> {
    let head = head.trim();
    if !valid_rev(head) || head.ends_with(".dirty") {
        return None;
    }
    Some(if dirty {
        format!("{head}.dirty")
    } else {
        head.to_string()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_revision_gives_the_package_version() {
        assert_eq!(format_version("0.7.0-dev", None), "0.7.0-dev");
    }

    #[test]
    fn an_empty_revision_counts_as_none() {
        assert_eq!(format_version("0.7.0-dev", Some("")), "0.7.0-dev");
    }

    #[test]
    fn a_revision_is_build_metadata() {
        assert_eq!(
            format_version("0.7.0-dev", Some("ab12cd34")),
            "0.7.0-dev+ab12cd34"
        );
    }

    #[test]
    fn a_dirty_revision_keeps_its_suffix() {
        assert_eq!(
            format_version("0.7.0-dev", Some("ab12cd34.dirty")),
            "0.7.0-dev+ab12cd34.dirty"
        );
    }

    #[test]
    fn unknown_is_shown_only_when_given() {
        assert_eq!(format_version("1.0.0", Some("unknown")), "1.0.0+unknown");
        assert!(!valid_rev("unknown"));
    }

    #[test]
    fn valid_revisions_are_lowercase_hex_with_an_optional_dirty_suffix() {
        for ok in ["ab12cd34", "0", "ab12cd34.dirty", &"f".repeat(40)] {
            assert!(valid_rev(ok), "{ok}");
        }
        for bad in [
            "",
            ".dirty",
            "AB12CD34",
            "ab12 cd",
            "ab12\n",
            "xyz",
            "ab12cd34.Dirty",
            "ab12cd34.dirty.dirty",
            "ab12cd34+x",
            &"f".repeat(41),
            "ab12cd34.dirt",
            "../x",
        ] {
            assert!(!valid_rev(bad), "{bad:?}");
        }
    }

    #[test]
    fn git_output_becomes_a_revision() {
        assert_eq!(
            rev_from_git("ab12cd34\n", false).as_deref(),
            Some("ab12cd34")
        );
        assert_eq!(
            rev_from_git("ab12cd34\n", true).as_deref(),
            Some("ab12cd34.dirty")
        );
        assert_eq!(rev_from_git("", false), None);
        assert_eq!(rev_from_git("fatal: not a git repository", false), None);
        assert_eq!(rev_from_git("ab12cd34.dirty", false), None);
    }

    #[test]
    fn the_user_agent_has_no_build_revision() {
        assert_eq!(USER_AGENT, format!("stw/{}", env!("CARGO_PKG_VERSION")));
    }
}
