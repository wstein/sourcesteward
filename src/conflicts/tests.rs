use super::Merge;
use proptest::prelude::*;

fn terms<T>(values: Vec<T>) -> Merge<T> {
    Merge::new(values).unwrap()
}

#[test]
fn invalid_cardinality_refused() {
    assert!(Merge::<u8>::new(vec![]).is_err());
    assert!(Merge::new(vec![1, 2]).is_err());
    assert!(Merge::resolved(1).is_resolved());
}

#[test]
fn flatten_multiplies_signs_and_cancels_inverse() {
    let nested = terms(vec![
        terms(vec![1, 2, 3]),
        terms(vec![4, 5, 6]),
        terms(vec![7, 8, 9]),
    ]);
    assert_eq!(
        nested.flatten().into_terms(),
        vec![1, 2, 3, 4, 5, 6, 7, 8, 9]
    );
    let first = terms(vec![1, 2, 3]);
    assert_eq!(
        Merge::replay(&first, &Merge::resolved(3), &Merge::resolved(2)),
        Merge::resolved(1)
    );
}

#[test]
fn gap_mapping_reduces_five_to_three_with_sign_preserved() {
    let (reduced, mapping) =
        terms(vec!["target", "base", "old", "old", "edit"]).simplify_with_mapping();
    assert_eq!(reduced.terms(), &["target", "base", "edit"]);
    assert_eq!(mapping, vec![0, 1, 4]);
    assert_eq!(
        terms(vec!["same", "base", "same"]).resolve_trivial(),
        Merge::resolved("same")
    );
    assert_eq!(
        terms(vec![None, Some(1), Some(1)]).resolve_trivial(),
        Merge::resolved(None)
    );
}

#[test]
fn lower_resolution_and_recomputation_use_original_parent() {
    let first = Merge::replay(
        &Merge::resolved("onto"),
        &Merge::resolved("base"),
        &Merge::resolved("c2"),
    );
    assert_eq!(first.terms(), &["onto", "base", "c2"]);
    let later = Merge::replay(&first, &Merge::resolved("c2"), &Merge::resolved("c4"));
    assert_eq!(later.terms(), &["onto", "base", "c4"]);
    assert_eq!(
        Merge::replay(
            &Merge::resolved("r2"),
            &Merge::resolved("c2"),
            &Merge::resolved("c4")
        )
        .terms(),
        &["r2", "c2", "c4"]
    );
}

proptest! {
    #[test]
    fn simplification_preserves_signed_counts_and_is_idempotent(xs in prop::collection::vec(0u8..8, 0..50)) {
        let mut xs=xs;
        if xs.len()%2==0 { xs.push(0); }
        let formula=terms(xs.clone());
        let (reduced,mapping)=formula.clone().simplify_with_mapping();
        let signed=|input:&[u8]| {
            let mut counts=[0i32;8];
            for (i,&term) in input.iter().enumerate() { counts[term as usize]+=if i%2==0 {1}else{-1}; }
            counts
        };
        prop_assert_eq!(signed(&xs),signed(reduced.terms()));
        for (i,&original) in mapping.iter().enumerate() { prop_assert_eq!(i%2,original%2); prop_assert_eq!(reduced.terms()[i],xs[original]); }
        prop_assert_eq!(reduced.clone().simplify(),reduced);
    }
}
