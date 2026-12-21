//! Short ids of changes (D-31): the prefix of an id that names it among the changes of a repository.
//!
//! - Input: a prefix of at least [`id::PREFIX_MIN`] characters names the change it fits. When it fits
//!   several, an open change comes first: exactly one open match wins over any number of closed or
//!   landed ones, and the caller says so in a note. Several open matches stay `ambiguous-id`.
//! - Display: an open change shows the shortest prefix (at least [`id::PREFIX_MIN`]) that no other open
//!   change shares. A closed or landed change shows the shortest prefix that no open change starts
//!   with and no other closed change shares. So the short id of an open change always resolves to it,
//!   and the short id of a closed one never fits an open change.
//!
//! The display is a function of the set of ids and their phases alone. It depends on no id length: ids
//! of different lengths may be mixed, and an id that is the prefix of another one is shown in full.
use std::cell::RefCell;
use std::collections::BTreeSet;

use super::store::{Ctx, CLOSED, LIVE};
use super::{id, Result};

/// The ids of a repository and their phases: open (live) or closed (landed, abandoned).
pub(super) struct Index {
    open: BTreeSet<String>,
    /// Closed ids that are not open as well.
    closed: BTreeSet<String>,
}

/// What a typed prefix names.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Found {
    None,
    One(String),
    /// Exactly one open change fits, and these closed ones fit as well.
    OpenFirst {
        open: String,
        closed: Vec<String>,
    },
    /// Several fit and no single open one wins; open ones first.
    Ambiguous(Vec<String>),
}

impl Index {
    pub(super) fn new(
        open: impl IntoIterator<Item = String>,
        closed: impl IntoIterator<Item = String>,
    ) -> Index {
        let open: BTreeSet<String> = open.into_iter().collect();
        let closed = closed.into_iter().filter(|c| !open.contains(c)).collect();
        Index { open, closed }
    }

    pub(super) fn load(ctx: &Ctx) -> Result<Index> {
        Ok(Index::new(ctx.ids(LIVE)?, ctx.ids(CLOSED)?))
    }

    /// The short id of `cid`: a prefix of it, the whole id when no shorter prefix is its own.
    pub(super) fn short<'a>(&self, cid: &'a str) -> &'a str {
        let open = self.open.contains(cid);
        for n in id::PREFIX_MIN..cid.len() {
            let Some(prefix) = cid.get(..n) else { continue };
            let shared = |set: &BTreeSet<String>| {
                set.iter()
                    .any(|other| other != cid && other.starts_with(prefix))
            };
            let taken = if open {
                shared(&self.open)
            } else {
                shared(&self.open) || shared(&self.closed)
            };
            if !taken {
                return prefix;
            }
        }
        cid
    }

    /// The change that `wanted` (normalized, a prefix or a full id) names. A full id names itself.
    pub(super) fn find(&self, wanted: &str) -> Found {
        if self.open.contains(wanted) || self.closed.contains(wanted) {
            return Found::One(wanted.to_string());
        }
        let fits = |set: &BTreeSet<String>| -> Vec<String> {
            set.iter()
                .filter(|c| c.starts_with(wanted))
                .cloned()
                .collect()
        };
        let mut open = fits(&self.open);
        let closed = fits(&self.closed);
        match (open.len(), closed.len()) {
            (0, 0) => Found::None,
            (1, 0) => Found::One(open.remove(0)),
            (1, _) => Found::OpenFirst {
                open: open.remove(0),
                closed,
            },
            (0, 1) => Found::One(closed.into_iter().next().unwrap_or_default()),
            _ => {
                open.extend(closed);
                Found::Ambiguous(open)
            }
        }
    }
}

thread_local! {
    static NOTES: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

/// A line for the person at the terminal; the command that printed the report prints it too.
pub(super) fn note(line: String) {
    NOTES.with(|notes| {
        let mut notes = notes.borrow_mut();
        if !notes.contains(&line) {
            notes.push(line);
        }
    });
}

/// The notes since the last call, each once.
pub(crate) fn take_notes() -> Vec<String> {
    NOTES.with(|notes| std::mem::take(&mut *notes.borrow_mut()))
}

/// The note for a prefix that named an open change although closed ones fit as well.
pub(super) fn open_first_note(typed: &str, open: &str, closed: &[String]) -> String {
    format!(
        "note: {typed} names the open change {open}; closed changes fit too ({})",
        closed.join(", ")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn index(open: &[&str], closed: &[&str]) -> Index {
        Index::new(
            open.iter().map(|s| s.to_string()),
            closed.iter().map(|s| s.to_string()),
        )
    }

    const A: &str = "GGGG1234567AB";
    const B: &str = "GGGG1299999XY";
    const C: &str = "GGGG1300000CD";
    const D: &str = "GGGG1234999ZZ";

    #[test]
    fn an_open_change_is_short_among_the_open_and_a_landed_one_avoids_the_open() {
        let idx = index(&[A], &[C]);
        assert_eq!(idx.short(A), "GGGG");
        assert_eq!(idx.short(C), "GGGG13");
    }

    #[test]
    fn two_open_changes_with_the_same_start_get_longer_prefixes() {
        let idx = index(&[A, B], &[C, D]);
        assert_eq!(idx.short(A), "GGGG123");
        assert_eq!(idx.short(B), "GGGG129");
        assert_eq!(idx.short(C), "GGGG13");
        assert_eq!(idx.short(D), "GGGG12349");
    }

    #[test]
    fn the_display_ignores_order_and_a_phase_changes_it() {
        let one = index(&[A, B], &[C, D]);
        let two = Index::new([B, A].map(String::from), [D, C, D].map(String::from));
        for cid in [A, B, C, D] {
            assert_eq!(one.short(cid), two.short(cid), "{cid}");
        }
        // an id that is open and closed counts as open
        let both = index(&[A], &[A, C]);
        assert_eq!(both.short(A), "GGGG");
        // the phase decides: the same id is shorter open than closed
        assert_eq!(index(&[], &[A, C]).short(A), "GGGG12");
        assert_eq!(index(&[A], &[C]).short(A), "GGGG");
    }

    #[test]
    fn an_id_that_is_the_prefix_of_another_is_shown_in_full_and_named_by_it() {
        let short = "GGGG12345678";
        let long = "GGGG123456789";
        let idx = index(&[short, long], &[]);
        assert_eq!(idx.short(short), short);
        assert_eq!(idx.short(long), long);
        assert_eq!(idx.find(short), Found::One(short.into()));
        assert_eq!(
            idx.find("GGGG1234567"),
            Found::Ambiguous(vec![short.into(), long.into()])
        );
        // ids of 12 and of 14 characters, no length is assumed
        let idx = index(&["HHHH12345678", "HHHH1999999999"], &[]);
        assert_eq!(idx.short("HHHH12345678"), "HHHH12");
        assert_eq!(idx.short("HHHH1999999999"), "HHHH19");
    }

    #[test]
    fn a_short_id_always_resolves_to_its_change() {
        let idx = index(&[A, B], &[C, D, "GGGG1234567AC"]);
        for cid in [A, B, C, D, "GGGG1234567AC"] {
            let found = idx.find(idx.short(cid));
            let got = match found {
                Found::One(c) => c,
                Found::OpenFirst { open, .. } => open,
                other => panic!("{cid}: {other:?}"),
            };
            assert_eq!(got, cid);
        }
    }

    #[test]
    fn one_open_match_wins_over_closed_ones_and_two_open_ones_do_not() {
        let idx = index(&[A], &[C, D]);
        assert_eq!(
            idx.find("GGGG"),
            Found::OpenFirst {
                open: A.into(),
                closed: vec![D.into(), C.into()]
            }
        );
        assert_eq!(idx.find("GGGG13"), Found::One(C.into()));
        assert_eq!(idx.find("GGGG2"), Found::None);
        let idx = index(&[A, B], &[C]);
        assert_eq!(
            idx.find("GGGG12"),
            Found::Ambiguous(vec![A.into(), B.into()])
        );
        assert_eq!(
            idx.find("GGGG1"),
            Found::Ambiguous(vec![A.into(), B.into(), C.into()])
        );
        // no open match: the closed ones are as ambiguous as before
        let idx = index(&[], &[C, D]);
        assert_eq!(
            idx.find("GGGG1"),
            Found::Ambiguous(vec![D.into(), C.into()])
        );
        assert_eq!(idx.find("GGGG13"), Found::One(C.into()));
    }

    #[test]
    fn notes_are_taken_once() {
        note("one".into());
        note("two".into());
        assert_eq!(take_notes(), ["one", "two"]);
        assert!(take_notes().is_empty());
        note("same".into());
        note("same".into());
        assert_eq!(take_notes(), ["same"]);
    }
}
