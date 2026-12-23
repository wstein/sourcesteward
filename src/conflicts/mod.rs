//! Signed path and block formulas inspired by Jujutsu's alternating terms and
//! cancellation algorithm (Apache-2.0). Independently implemented from its
//! algorithm description; no jj source code is used. Marker text is not a term.
use std::fmt;

use serde::{Deserialize, Deserializer, Serialize};

pub mod record;
/// Public for its tests, which are in the integration suite: they run Git.
#[doc(hidden)]
pub mod replay;
pub mod text;

/// One more positive term than negative terms, alternating `[+, -, +, ...]`.
/// The order identifies the initial side and the subsequent remove/add pairs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct Merge<T>(Vec<T>);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidMerge;
impl fmt::Display for InvalidMerge {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a conflict formula needs a nonempty odd number of terms")
    }
}
impl std::error::Error for InvalidMerge {}

impl<T> Merge<T> {
    pub fn new(terms: Vec<T>) -> Result<Self, InvalidMerge> {
        if terms.len() % 2 == 0 {
            Err(InvalidMerge)
        } else {
            Ok(Self(terms))
        }
    }
    pub fn resolved(term: T) -> Self {
        Self(vec![term])
    }
    pub fn terms(&self) -> &[T] {
        &self.0
    }
    pub fn into_terms(self) -> Vec<T> {
        self.0
    }
    pub fn is_resolved(&self) -> bool {
        self.0.len() == 1
    }
    /// Map every side without altering the formula's signs or cardinality.
    pub fn map<U>(&self, convert: impl FnMut(&T) -> U) -> Merge<U> {
        Merge(self.0.iter().map(convert).collect())
    }
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Merge<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Self::new(Vec::deserialize(deserializer)?).map_err(serde::de::Error::custom)
    }
}

impl<T> Merge<Merge<T>> {
    /// Multiplication of the outer and inner signs is encoded by concatenation:
    /// each child has odd length, so the next child begins with the opposite sign.
    pub fn flatten(self) -> Merge<T> {
        Merge(self.0.into_iter().flat_map(Merge::into_terms).collect())
    }
}

impl<T: Eq> Merge<T> {
    /// Cancel each equal opposing pair once and keep the surviving terms in
    /// stable order within each sign. Mapping entries refer to the original
    /// signed index, so independent text gaps can reduce their own formulas
    /// without losing the provenance of surviving sides.
    pub fn simplify_with_mapping(self) -> (Self, Vec<usize>) {
        let mut remaining: Vec<Option<T>> = self.0.into_iter().map(Some).collect();
        for positive in (0..remaining.len()).step_by(2) {
            let negative = (1..remaining.len()).step_by(2).find(|&negative| {
                remaining[negative].is_some() && remaining[negative] == remaining[positive]
            });
            if let Some(negative) = negative {
                remaining[positive] = None;
                remaining[negative] = None;
            }
        }
        let (positive, negative): (Vec<_>, Vec<_>) = remaining
            .into_iter()
            .enumerate()
            .filter_map(|(index, term)| term.map(|term| (index, term)))
            .partition(|(index, _)| index % 2 == 0);
        let mut negative = negative.into_iter();
        let mut terms = Vec::with_capacity(positive.len() + negative.len());
        let mut mapping = Vec::with_capacity(terms.capacity());
        for (index, term) in positive {
            terms.push(term);
            mapping.push(index);
            if let Some((index, term)) = negative.next() {
                terms.push(term);
                mapping.push(index);
            }
        }
        (Self(terms), mapping)
    }

    pub fn simplify(self) -> Self {
        self.simplify_with_mapping().0
    }

    /// Identical added sides represent the same change; as in Git, accept it.
    pub fn resolve_trivial(self) -> Self {
        let mut reduced = self.simplify();
        if reduced
            .0
            .iter()
            .step_by(2)
            .all(|term| term == &reduced.0[0])
        {
            reduced.0.truncate(1);
        }
        reduced
    }
}

impl<T: Clone + Eq> Merge<T> {
    /// Recompute from symbolic inputs: new parent - original parent + original
    /// commit. Unchanged paths inherit the new parent as-is.
    pub fn replay(new_parent: &Self, old_parent: &Self, original: &Self) -> Self {
        if old_parent == original {
            return new_parent.clone();
        }
        Merge(vec![
            new_parent.clone(),
            old_parent.clone(),
            original.clone(),
        ])
        .flatten()
        .resolve_trivial()
    }
}

#[cfg(test)]
mod tests;
