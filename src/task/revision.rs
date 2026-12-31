//! Decisions about numbering saved Task occurrences.

use crate::task_storage::Id;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Saved {
    pub number: u64,
    pub occurrence: Id,
    pub digest: [u8; 32],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Choice {
    Existing(Saved),
    New { number: u64, previous: Option<Id> },
}

pub(crate) fn choose(current: Option<Saved>, digest: [u8; 32]) -> Result<Choice, &'static str> {
    match current {
        Some(last) if last.digest == digest => Ok(Choice::Existing(last)),
        Some(last) => Ok(Choice::New {
            number: last
                .number
                .checked_add(1)
                .ok_or("revision number exhausted")?,
            previous: Some(last.occurrence),
        }),
        None => Ok(Choice::New {
            number: 1,
            previous: None,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_current_content_is_idempotent_but_returning_to_a_is_new() {
        let a = [1; 32];
        let b = [2; 32];
        let one = Saved {
            number: 1,
            occurrence: Id([1; 13]),
            digest: a,
        };
        let two = Saved {
            number: 2,
            occurrence: Id([2; 13]),
            digest: b,
        };
        assert_eq!(choose(Some(one), a), Ok(Choice::Existing(one)));
        assert_eq!(
            choose(Some(one), b),
            Ok(Choice::New {
                number: 2,
                previous: Some(one.occurrence)
            })
        );
        assert_eq!(
            choose(Some(two), a),
            Ok(Choice::New {
                number: 3,
                previous: Some(two.occurrence)
            })
        );
        assert_eq!(
            choose(None, a),
            Ok(Choice::New {
                number: 1,
                previous: None
            })
        );
    }

    #[test]
    fn numbering_does_not_wrap() {
        let last = Saved {
            number: u64::MAX,
            occurrence: Id([1; 13]),
            digest: [1; 32],
        };
        assert!(choose(Some(last), [2; 32]).is_err());
    }
}
